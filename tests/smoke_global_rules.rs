//! Live smoke S8.13 (docs/smoke-checks.md, docs/tray.md "Global rules sync"):
//! `global_rules_sync_writes_the_payload_once_on_a_temp_home`: the real embedded
//! `assets/prompts/backend_rules.md` synced through `bot::session::rules::Rules` into a TEMP home
//! (never the real `~/.claude` / `~/.gemini`): both global files start with the `<!-- PAYLOAD`
//! marker, claude's `settings.json` is patched, and a second pass rewrites nothing; an empty
//! config turns the sync on (default on, owner 2026-11-06). No Discord.
//! Run: `cargo test --test all -- --ignored --exact smoke_global_rules::global_rules_sync_writes_the_payload_once_on_a_temp_home`.

use std::fs;

use bot::session::rules::{BACKEND_RULES, EVAL_RULES, GLOBAL_RULES_MARKER, Rules};

#[test]
#[ignore = "live: writes the real payload into a temp home"]
fn global_rules_sync_writes_the_payload_once_on_a_temp_home() {
    let data = tempfile::tempdir().expect("data dir");
    let fresh = common::config::load(&data.path().join("config.toml"), |_| None).expect("load");
    assert!(
        bot::session::rules::global_rules_sync(&fresh),
        "an empty config must sync the global rules"
    );
    let home = tempfile::tempdir().expect("home dir");
    let rules = Rules::new(
        data.path().to_path_buf(),
        home.path().to_path_buf(),
        true,
        BACKEND_RULES,
        EVAL_RULES,
    );
    let claude = home.path().join(".claude").join("CLAUDE.md");
    let gemini = home.path().join(".gemini").join("GEMINI.md");
    let settings = home.path().join(".claude").join("settings.json");
    assert!(rules.sync_global_rules("claude", None));
    assert!(rules.sync_global_rules("agy", None));
    let mut before = Vec::new();
    for path in [&claude, &gemini] {
        let text = fs::read_to_string(path).expect("global file");
        assert!(text.starts_with(GLOBAL_RULES_MARKER), "{}", path.display());
        assert_eq!(text, format!("{}\n", BACKEND_RULES.trim()));
        assert!(
            text.contains("Never bypass a hook in any case"),
            "git hook rule"
        );
        // Feedback theme 18 pack lines (docs/llm-feedback-triage.md, 2026-11-24) reach the real
        // global files: L#29 turn message beats both, #21 typecheck allowed, #39 one-command turns.
        assert!(
            text.contains("The owner's message in this turn beats both")
                && text.contains("a no-emit typecheck (`tsc --noEmit`, `cargo check`)")
                && text.contains("skip the class line for a one-command turn"),
            "{}",
            path.display()
        );
        before.push(fs::metadata(path).expect("meta").modified().expect("mtime"));
    }
    let patched: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings).expect("settings")).expect("json");
    assert_eq!(patched["includeCoAuthoredBy"], serde_json::json!(false));
    let settings_bytes = fs::read(&settings).expect("settings bytes");
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(rules.sync_global_rules("claude", None));
    assert!(rules.sync_global_rules("agy", None));
    for (path, mtime) in [&claude, &gemini].into_iter().zip(before) {
        let now = fs::metadata(path).expect("meta").modified().expect("mtime");
        assert_eq!(now, mtime, "rewritten: {}", path.display());
    }
    assert_eq!(fs::read(&settings).expect("settings bytes"), settings_bytes);
    assert!(!home.path().join(".claude").join("CLAUDE.md.bak").exists());
    println!(
        "global rules: {} chars written to claude + gemini, second pass unchanged",
        BACKEND_RULES.trim().chars().count()
    );
}
