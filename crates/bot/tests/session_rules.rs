//! `bot::session::rules` (rules payload text, load, global target, settings merge and sync, rules sections).

use std::fs;

use bot::session::rules::{
    BACKEND_RULES, GLOBAL_RULES_MARKER, RULES_VIA_GLOBAL_FILE, RULES_VIA_PRIME, Rules,
    SUB_AGENT_RULES, global_rules_sync, merge_settings, sync_claude_settings,
};
use serde_json::json;
use tempfile::TempDir;

const PAYLOAD: &str = "<!-- PAYLOAD v1 -->\nRule one.\n";
const EVAL: &str = "  Judge strictly.  \n";
const SUB_AGENT: &str = "<!-- PAYLOAD sub v1 -->\nChild rule one.\n";

struct Env {
    tmp: TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            tmp: TempDir::new().expect("tempdir"),
        }
    }
    fn data(&self) -> std::path::PathBuf {
        self.tmp.path().join("data")
    }
    fn home(&self) -> std::path::PathBuf {
        self.tmp.path().join("home")
    }
    fn rules(&self, sync: bool) -> Rules {
        Rules::new(self.data(), self.home(), sync, PAYLOAD, EVAL)
    }
}

#[test]
fn payload_is_the_embedded_text_trimmed_unless_the_data_dir_overrides_it() {
    let env = Env::new();
    let rules = env.rules(false);
    assert_eq!(rules.payload_text(), "<!-- PAYLOAD v1 -->\nRule one.");
    assert_eq!(
        rules.load_rules_text(),
        "## AGENTS.md\n<!-- PAYLOAD v1 -->\nRule one."
    );
    let prompts = env.data().join("prompts");
    fs::create_dir_all(&prompts).expect("mkdir");
    fs::write(prompts.join("backend_rules.md"), "\nOperator rules\n").expect("write");
    assert_eq!(rules.payload_text(), "Operator rules");
    fs::write(prompts.join("eval_rules.md"), "Own eval").expect("write");
    assert_eq!(rules.eval_rules_text(), "Own eval");
}

/// Boot passed `""` as the embedded payload, so `!clear` re-prime and new-thread priming never
/// ran (L3, 2026-10-22). The shipped copy must be a real payload the global sync recognises.
#[test]
fn shipped_payload_is_a_real_payload() {
    let env = Env::new();
    let rules = Rules::new(env.data(), env.home(), false, BACKEND_RULES, "");
    let text = rules.payload_text();
    assert!(
        text.starts_with(GLOBAL_RULES_MARKER),
        "marker missing: {:.60}",
        text
    );
    assert!(text.contains("\"/clear\" means reset conversation memory."));
    assert!(text.contains("SAENGHARNESS_CTX_EXE"));
    // Owner, 2026-10-30: repo rules win; a rejecting git hook is fixed, never bypassed.
    assert!(
        text.contains("a rule here wins: follow the repo's rule"),
        "precedence rule"
    );
    assert!(
        text.contains("Never bypass a hook in any case"),
        "git hook rule"
    );
    // Feedback theme 18 (docs/llm-feedback-triage.md, 2026-11-24): L#29 the turn's message beats
    // both rule layers; #21 a no-emit typecheck is an allowed read-only check; #39 no class line
    // on a one-command turn.
    assert!(
        text.contains("The owner's message in this turn beats both"),
        "L#29 precedence line"
    );
    assert!(
        text.contains(
            "Read-only checks are allowed too: a no-emit typecheck (`tsc --noEmit`, `cargo check`)"
        ),
        "#21 typecheck allowed"
    );
    assert!(
        text.contains("skip the class line for a one-command turn"),
        "#39 one-command exemption"
    );
}

#[test]
fn empty_payload_gives_no_rules_section() {
    let env = Env::new();
    let rules = Rules::new(env.data(), env.home(), true, "  \n", "");
    assert_eq!(rules.load_rules_text(), "");
    assert_eq!(rules.rules_section("claude"), (String::new(), None));
    assert!(!env.home().exists(), "no payload, nothing synced");
}

#[test]
fn sync_off_primes_every_backend_and_writes_nothing() {
    let env = Env::new();
    let rules = env.rules(false);
    for backend in ["claude", "agy", "anvil"] {
        let (section, via) = rules.rules_section(backend);
        assert_eq!(
            section,
            "### Project rules\n\n## AGENTS.md\n<!-- PAYLOAD v1 -->\nRule one."
        );
        assert_eq!(via, Some(RULES_VIA_PRIME));
    }
    assert!(!rules.sync_global_rules("claude", None));
    assert!(!env.home().exists(), "gate off: home untouched");
}

/// Owner 2026-11-21: a sub-agent never sees the thread's first message, where the rules fold
/// (see [`payload_is_the_embedded_text_trimmed_unless_the_data_dir_overrides_it`]), so the bot
/// writes a payload beside the session for the child's system prompt
/// (`SAENGHARNESS_BACKEND_RULES_FILE`). Owner 2026-11-23: that payload is the sub-agent's OWN
/// (`sub_agent_rules.md`, embedded or `<data>/prompts/` override), never the main thread's;
/// only a bot built with an empty sub-agent text falls back to the main payload. An empty
/// result writes nothing: no file, no env.
#[test]
fn write_payload_puts_the_sub_agent_rules_in_the_sub_agents_file_and_an_empty_one_writes_nothing() {
    let env = Env::new();
    let rules = env.rules(false).with_sub_agent(SUB_AGENT);
    let path = env
        .tmp
        .path()
        .join("sessions")
        .join("77")
        .join("sub_agent_rules.md");
    assert!(
        rules.write_payload(&path).expect("write"),
        "the payload landed"
    );
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "<!-- PAYLOAD sub v1 -->\nChild rule one.\n"
    );
    assert_eq!(
        rules.sub_agent_text(),
        "<!-- PAYLOAD sub v1 -->\nChild rule one."
    );
    // The same text again: still true, still one payload (no duplicate block).
    assert!(rules.write_payload(&path).expect("rewrite"));
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "<!-- PAYLOAD sub v1 -->\nChild rule one.\n"
    );
    // The main-thread override does not leak into the child; its own override does.
    let prompts = env.data().join("prompts");
    fs::create_dir_all(&prompts).expect("mkdir");
    fs::write(prompts.join("backend_rules.md"), "Operator rules\n").expect("write");
    assert!(rules.write_payload(&path).expect("main override"));
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "<!-- PAYLOAD sub v1 -->\nChild rule one.\n"
    );
    fs::write(prompts.join("sub_agent_rules.md"), "Child operator rules\n").expect("write");
    assert!(rules.write_payload(&path).expect("override"));
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "Child operator rules\n"
    );
    // No sub-agent text at all (a `Rules` built without one): the main payload, so a child is
    // never left without rules.
    let fallback_env = Env::new();
    let fallback = fallback_env.rules(false);
    assert_eq!(fallback.sub_agent_text(), "<!-- PAYLOAD v1 -->\nRule one.");
    let empty_env = Env::new();
    let empty = Rules::new(empty_env.data(), empty_env.home(), false, "  \n", "");
    let none = empty_env
        .tmp
        .path()
        .join("sessions")
        .join("78")
        .join("sub_agent_rules.md");
    assert!(!empty.write_payload(&none).expect("empty"), "no payload");
    assert!(!none.exists(), "nothing written for an empty payload");
}

/// The shipped sub-agent payload is a real payload of its own: marker first, child-specific
/// (no Thai-chat rule, no multi-item triage, no DEFAULT_SKILLS approval gate), and it still
/// carries the rules a child must never lose (hooks, worktree, no push).
#[test]
fn shipped_sub_agent_payload_is_a_real_child_payload() {
    let env = Env::new();
    let rules = Rules::new(env.data(), env.home(), false, BACKEND_RULES, "")
        .with_sub_agent(SUB_AGENT_RULES);
    let text = rules.sub_agent_text();
    assert!(
        text.starts_with(GLOBAL_RULES_MARKER),
        "marker missing: {:.60}",
        text
    );
    assert_ne!(
        text,
        rules.payload_text(),
        "the child payload is its own file"
    );
    for must in [
        "## Your role",
        "Never start another sub-agent",
        "Never bypass a hook",
        "Never push",
        "switching branches belong to your caller",
        "means commit only",
        "owner's order to commit overrides the Commits gate",
        "Unless a repo rule or the owner's order stated in the brief calls for a commit",
        "## Report to your caller",
    ] {
        assert!(text.contains(must), "missing {must:?}");
    }
    for never in [
        "Multi-item requests",
        "DEFAULT_SKILLS",
        "always Thai",
        "leanrea",
        "/clear",
    ] {
        assert!(!text.contains(never), "main-thread text leaked: {never:?}");
    }
}

/// Token budget (docs/designs/token-efficiency.md P0.5): the always-sent main payload stays under
/// its size cap (20,613 B at the 2026-11-29 refresh, rounded up to the next 1,000 B), and the
/// on-demand reverse-engineering block lives in the `leanrea` skill, not in the payload.
/// Size counts bytes without `\r`: `* text=auto` gives a CRLF checkout on Windows, LF elsewhere.
#[test]
fn main_payload_stays_in_budget_and_has_no_leanrea_block() {
    const BUDGET_BYTES: usize = 21_000;
    let size = BACKEND_RULES.bytes().filter(|&b| b != b'\r').count();
    assert!(
        size <= BUDGET_BYTES,
        "backend_rules.md is {size} B (LF), budget {BUDGET_BYTES} B"
    );
    assert!(
        !BACKEND_RULES.contains("# leanrea"),
        "leanrea heading is back in backend_rules.md"
    );
}

#[test]
fn global_rules_target_per_backend() {
    let env = Env::new();
    let rules = env.rules(true);
    assert_eq!(
        rules.global_rules_target("claude", None),
        Some(env.home().join(".claude").join("CLAUDE.md"))
    );
    assert_eq!(
        rules.global_rules_target("agy", None),
        Some(env.home().join(".gemini").join("GEMINI.md"))
    );
    let account = env.tmp.path().join("acct2");
    assert_eq!(
        rules.global_rules_target("claude", Some(&account)),
        Some(account.join("CLAUDE.md"))
    );
    assert_eq!(
        rules.global_rules_target("agy", Some(&account)),
        Some(env.home().join(".gemini").join("GEMINI.md")),
        "config_dir is claude-only"
    );
    assert_eq!(rules.global_rules_target("anvil", None), None);
}

#[test]
fn sync_on_writes_the_payload_and_the_claude_settings() {
    let env = Env::new();
    let rules = env.rules(true);
    let (section, via) = rules.rules_section("claude");
    assert_eq!((section.as_str(), via), ("", Some(RULES_VIA_GLOBAL_FILE)));
    let target = env.home().join(".claude").join("CLAUDE.md");
    assert_eq!(
        fs::read_to_string(&target).expect("target"),
        "<!-- PAYLOAD v1 -->\nRule one.\n"
    );
    assert!(
        !target.with_extension("md.tmp").exists(),
        "tmp renamed away"
    );
    let settings: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(env.home().join(".claude").join("settings.json")).expect("settings"),
    )
    .expect("json");
    assert_eq!(
        settings,
        json!({"includeCoAuthoredBy": false, "attribution": {"commit": "", "pr": ""}})
    );
    // A backend with no global file still gets the prime.
    assert_eq!(rules.rules_section("anvil").1, Some(RULES_VIA_PRIME));
}

#[test]
fn sync_backs_up_a_foreign_file_once_and_never_backs_up_its_own() {
    let env = Env::new();
    let rules = env.rules(true);
    let target = env.home().join(".gemini").join("GEMINI.md");
    let backup = env.home().join(".gemini").join("GEMINI.md.bak");
    fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
    fs::write(&target, "owner's own notes").expect("write");
    assert!(rules.sync_global_rules("agy", None));
    assert_eq!(
        fs::read_to_string(&backup).expect("bak"),
        "owner's own notes"
    );
    // Second foreign edit: the first backup is kept.
    fs::write(&target, "second edit").expect("write");
    assert!(rules.sync_global_rules("agy", None));
    assert_eq!(
        fs::read_to_string(&backup).expect("bak"),
        "owner's own notes"
    );
    // A file we wrote (starts with the marker) is replaced without a backup.
    fs::remove_file(&backup).expect("rm");
    fs::write(&target, format!("  {GLOBAL_RULES_MARKER} old -->\nold")).expect("write");
    assert!(rules.sync_global_rules("agy", None));
    assert!(!backup.exists());
    assert_eq!(
        fs::read_to_string(&target).expect("target"),
        "<!-- PAYLOAD v1 -->\nRule one.\n"
    );
}

#[test]
fn merge_settings_is_recursive_and_keeps_other_keys() {
    let base = json!({"model": "opus", "attribution": {"commit": "x", "keep": 1}, "n": 2});
    let patch = json!({"attribution": {"commit": ""}, "n": {"deep": true}});
    assert_eq!(
        merge_settings(&base, &patch),
        json!({"model": "opus", "attribution": {"commit": "", "keep": 1}, "n": {"deep": true}})
    );
}

#[test]
fn claude_settings_keep_other_keys_and_leave_bad_json_alone() {
    let tmp = TempDir::new().expect("tempdir");
    let path = tmp.path().join("settings.json");
    fs::write(
        &path,
        r#"{"model":"opus","attribution":{"commit":"Co-Authored"}}"#,
    )
    .expect("w");
    assert!(sync_claude_settings(&path));
    let value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
    assert_eq!(
        value,
        json!({"model": "opus", "includeCoAuthoredBy": false,
               "attribution": {"commit": "", "pr": ""}})
    );
    for bad in ["{not json", "[1, 2]"] {
        fs::write(&path, bad).expect("write");
        assert!(!sync_claude_settings(&path), "{bad}");
        assert_eq!(fs::read_to_string(&path).expect("read"), bad, "untouched");
    }
}

#[test]
fn eval_section_carries_the_sha1_of_the_eval_text() {
    let env = Env::new();
    let (section, via, sha) = env.rules(false).eval_rules_section("claude");
    assert_eq!(section, "### Evaluation rules\n\nJudge strictly.");
    assert_eq!(via.as_deref(), Some("prime"));
    // SHA-1 hex digest of "Judge strictly.".
    assert_eq!(
        sha.as_deref(),
        Some("4a350780af1a9b693c830a49e5cad92037f18c5e")
    );
    let (_, via, _) = env.rules(true).eval_rules_section("claude");
    assert_eq!(via.as_deref(), Some("prime+global_file"));
    let none = Rules::new(env.data(), env.home(), false, PAYLOAD, "");
    assert_eq!(
        none.eval_rules_section("claude"),
        (String::new(), None, None)
    );
    let none_synced = Rules::new(env.data(), env.home(), true, PAYLOAD, "");
    assert_eq!(
        none_synced.eval_rules_section("agy"),
        (String::new(), Some("global_file".to_owned()), None)
    );
}

#[test]
fn the_sync_gate_reads_saengharness_global_rules_sync() {
    let settings = |value: Option<&'static str>| {
        let dir = TempDir::new().expect("tempdir");
        common::config::load(&dir.path().join("config.toml"), move |key: &str| {
            (key == "SAENGHARNESS_GLOBAL_RULES_SYNC")
                .then(|| value.map(str::to_owned))
                .flatten()
        })
        .expect("load")
    };
    assert!(global_rules_sync(&settings(None)), "default on");
    assert!(!global_rules_sync(&settings(Some(""))));
    assert!(global_rules_sync(&settings(Some("true"))));
}
