//! The `run_claude` rollover wiring cases and the profile pin cases. Every side effect goes through a recording
//! `TurnEnv`; the rollover state file is real, in a temp dir. The real stream parsers run on
//! scripted stream-json stdout instead of a monkeypatched parse.

use crate::models_fake;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bot::claude::rollover::{
    CLAUDE_STATE_FILE, Limits, RolloverState, handoff_prompt, load_state, repo_reread_directive,
};
use bot::claude::run::{
    ClaudeSettings, CliOutput, INJECT_UNCHANGED_STUB, TurnEnv, git_diff_stat, rollover_notice_push,
    rollover_notice_resume, rollover_seed, run_turn, seed_from, size_notice, with_plan_hint,
};
use bot::claude::stream::{compact_notice, is_error_result};
use bot::kill_job::owner_killed_result;
use bot::model_resolve::ThreadStore;
use common::config;
use models_fake::{CID, Env, blank};

const UUID: &str = "12345678-1234-5678-1234-567812345678";
const STALE: &str = "No conversation found with session ID: 12345678-1234-5678-1234-567812345678";
const BLOCK: &str = "Repo goal — OBJ\n\n[Goal marker]\nCONTRACT";
const COMPACTED: &str = "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"compact_metadata\":{\"trigger\":\"auto\",\"pre_tokens\":90000}}\n";

fn result_line(text: &str) -> String {
    serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": text})
        .to_string()
}

fn error_line(text: &str) -> String {
    serde_json::json!({"type": "result", "subtype": "error", "is_error": true, "result": text})
        .to_string()
}

fn res() -> String {
    result_line("RESULT")
}

fn summary() -> String {
    result_line("SUMMARY")
}

/// stream-json of one turn that ran `command` through Bash, with an optional usage prefix.
fn tool_turn(command: &str, prefix: Option<i64>) -> String {
    let usage = prefix.map_or(
        serde_json::json!({}),
        |p| serde_json::json!({"input_tokens": p}),
    );
    [
        serde_json::json!({"type": "assistant", "message": {"usage": usage, "content": [
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": command}}]}}),
        serde_json::json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "is_error": false, "content": "ok"}]}}),
    ]
    .iter()
    .map(ToString::to_string)
    .chain([res()])
    .collect::<Vec<_>>()
    .join("\n")
}

struct Call {
    args: Vec<String>,
    stdin: String,
    tag: String,
}

/// `_wire`: every input of the turn, plus a recorder of every effect.
struct Fake {
    dir: PathBuf,
    session: Option<String>,
    idle_s: f64,
    entries: usize,
    transcript: String,
    repo: Option<PathBuf>,
    diff: String,
    memory: bool,
    block: String,
    /// More static blocks after `block` (`inject_blocks`).
    extra: Vec<(&'static str, String)>,
    /// (stdout, stderr) per call; the last one repeats.
    outs: Vec<(String, String)>,
    /// The first call fails with a runner error.
    fail_first: bool,
    /// The owner kill lands during call N (0-based): `owner_killed` holds from then on.
    killed_at: Option<usize>,
    calls: Vec<Call>,
    cleared: usize,
    saved: Vec<String>,
    ended: usize,
    compact_contexts: Vec<String>,
    accounts: Vec<Option<String>>,
}

impl Fake {
    /// `_wire` defaults: a stored resume id, a warm cache, one transcript entry, every call
    /// rejected as a stale resume (`resume_rejected=True`) and answering `RESULT`.
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            session: Some(UUID.into()),
            idle_s: 0.0,
            entries: 1,
            transcript: "TRANSCRIPT".into(),
            repo: None,
            diff: String::new(),
            memory: false,
            block: String::new(),
            extra: Vec::new(),
            outs: vec![(res(), STALE.into())],
            fail_first: false,
            killed_at: None,
            calls: Vec::new(),
            cleared: 0,
            saved: Vec::new(),
            ended: 0,
            compact_contexts: Vec::new(),
            accounts: Vec::new(),
        }
    }

    /// `resume_rejected=False`.
    fn accepted(dir: &Path) -> Self {
        Self {
            outs: vec![(res(), String::new())],
            ..Self::new(dir)
        }
    }

    fn stdouts(mut self, outs: &[String]) -> Self {
        self.outs = outs.iter().map(|o| (o.clone(), String::new())).collect();
        self
    }

    fn stdins(&self) -> Vec<&str> {
        self.calls.iter().map(|c| c.stdin.as_str()).collect()
    }

    fn args(&self, i: usize) -> &[String] {
        &self.calls[i].args
    }

    fn state(&self) -> RolloverState {
        load_state(&self.dir.join(CLAUDE_STATE_FILE))
    }
}

impl TurnEnv for Fake {
    fn session_dir(&mut self) -> Result<PathBuf, String> {
        Ok(self.dir.clone())
    }
    fn use_account(&mut self, account: Option<&str>) {
        self.accounts.push(account.map(Into::into));
    }
    fn account_label(&self, dir: &str) -> String {
        format!("label:{dir}")
    }
    fn session_id(&self) -> Option<String> {
        self.session.clone()
    }
    fn save_session_id(&mut self, id: &str) {
        self.saved.push(id.into());
    }
    fn drop_session_id(&mut self) {
        self.cleared += 1;
    }
    fn last_turn_age_s(&self) -> Option<f64> {
        Some(self.idle_s)
    }
    fn transcript_len(&self) -> usize {
        self.entries
    }
    fn transcript_compacted(&self, _verbatim_turns: usize) -> String {
        self.transcript.clone()
    }
    fn granted_repo(&self) -> Option<PathBuf> {
        self.repo.clone()
    }
    fn with_session_memory(&mut self, prompt: &str) -> String {
        if self.memory {
            format!("MEM|{prompt}")
        } else {
            prompt.into()
        }
    }
    fn end_memory_session(&mut self) {
        self.ended += 1;
    }
    fn inject_blocks(&self, _repo: Option<&Path>) -> Vec<(&'static str, String)> {
        let mut blocks = vec![("goal_contracts", self.block.clone())];
        blocks.extend(self.extra.iter().map(|(n, t)| (*n, t.clone())));
        blocks
    }
    fn git_diff_stat(&self, _repo: &Path) -> String {
        self.diff.clone()
    }
    fn mcp_args(&mut self, _session_dir: &Path) -> Vec<String> {
        Vec::new()
    }
    fn skill_dirs(&mut self) -> Vec<PathBuf> {
        vec![PathBuf::from("SKILLDIR")]
    }
    fn settings_args(
        &mut self,
        _session_dir: &Path,
        _repo: Option<&Path>,
        compact_context: &str,
    ) -> Vec<String> {
        self.compact_contexts.push(compact_context.into());
        Vec::new()
    }
    fn run(&mut self, args: Vec<String>, stdin: String, tag: &str) -> Result<CliOutput, String> {
        let idx = self.calls.len();
        self.calls.push(Call {
            args,
            stdin,
            tag: tag.into(),
        });
        if self.fail_first {
            self.fail_first = false;
            return Err("handoff died".into());
        }
        let (stdout, stderr) = self.outs[idx.min(self.outs.len() - 1)].clone();
        Ok(CliOutput { stdout, stderr })
    }
    fn owner_killed(&self, _stage: &str) -> bool {
        self.killed_at.is_some_and(|n| self.calls.len() > n)
    }
}

fn settings() -> ClaudeSettings {
    ClaudeSettings::default()
}

fn with_turns(turns: i64) -> ClaudeSettings {
    ClaudeSettings {
        limits: Limits {
            max_turns: turns,
            ..settings().limits
        },
        ..settings()
    }
}

fn cold() -> ClaudeSettings {
    ClaudeSettings {
        cache_ttl_min: 5.0,
        ..settings()
    }
}

fn turn_with(e: &Env, s: &ClaudeSettings, f: &mut Fake, prompt: &str) -> String {
    run_turn(&e.models, s, f, CID, prompt, None).result.reply
}

fn turn(e: &Env, f: &mut Fake, prompt: &str) -> String {
    turn_with(e, &settings(), f, prompt)
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).map(String::as_str)
}

fn state(turn_base: i64, prefix_tokens: Option<i64>) -> RolloverState {
    RolloverState {
        turn_base,
        prefix_tokens,
        ..Default::default()
    }
}

fn entries(f: Fake, n: usize) -> Fake {
    Fake { entries: n, ..f }
}

// ── stale-resume seeding ───────────────────────────────────────────────

#[test]
fn resume_failure_retry_is_seeded() {
    let e = blank();
    let mut f = Fake::new(e.tmp.path());
    turn(&e, &mut f, "do the thing");
    assert_eq!(f.calls.len(), 2, "warm resume attempt + seeded fresh retry");
    let (seed, prompt) = f.calls[1].stdin.split_once("\n\n---\n\n").unwrap();
    assert_eq!(prompt, "do the thing");
    assert!(seed.starts_with("[Session rollover — reason: resume failed]"));
    assert!(seed.contains("## Earlier conversation (compacted)"));
    assert!(seed.contains("TRANSCRIPT"));
    assert!(has(f.args(0), "--resume"));
    assert!(!has(f.args(1), "--resume") && !has(f.args(1), UUID));
}

#[test]
fn resume_failure_result_has_notice() {
    let e = blank();
    let mut f = Fake::new(e.tmp.path());
    let result = turn(&e, &mut f, "do the thing");
    assert_eq!(
        result,
        format!(
            "{}\n📦 ส่งต่อ: transcript 1 เทิร์น\n\nRESULT",
            rollover_notice_resume()
        )
    );
    assert_eq!(
        f.ended, 1,
        "a rollover seed ends the thread's memory session"
    );
}

#[test]
fn resume_failure_without_context_sends_bare_prompt() {
    let e = blank();
    let mut f = Fake {
        transcript: String::new(),
        ..entries(Fake::new(e.tmp.path()), 0)
    };
    let result = turn(&e, &mut f, "do the thing");
    assert_eq!(f.stdins(), ["do the thing", "do the thing"]);
    assert_eq!(result, "RESULT", "no notice when no seed was used");
}

#[test]
fn rollover_seed_without_a_diff_has_no_diff_section() {
    let e = blank();
    let mut f = Fake {
        repo: Some(e.tmp.path().to_path_buf()),
        ..Fake::new(e.tmp.path())
    };
    let (seed, _) = rollover_seed(&mut f, &settings(), "resume failed", None);
    assert!(seed.starts_with("[Session rollover — reason: resume failed]"));
    assert!(seed.contains("TRANSCRIPT"));
    assert!(!seed.contains("## Uncommitted changes"));
}

#[test]
fn git_diff_stat_outside_a_repo_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(git_diff_stat(dir.path()), "");
    assert_eq!(git_diff_stat(&dir.path().join("nope")), "");
}

#[test]
fn rollover_digest_covers_summary_transcript_and_diff() {
    let e = blank();
    let mut f = Fake {
        repo: Some(e.tmp.path().to_path_buf()),
        diff: "a.py | 2 +-\nb.py | 1 +\n 2 files changed\n".into(),
        ..entries(Fake::new(e.tmp.path()), 3)
    };
    let (seed, digest) = rollover_seed(&mut f, &settings(), "resume failed", Some("SUMMARY"));
    assert!(seed.contains("## Handoff summary"));
    // The summary replaces the replayed turns (feedback theme 8).
    assert!(!seed.contains("TRANSCRIPT"), "{seed}");
    assert_eq!(digest, "📦 ส่งต่อ: handoff 7 ตัวอักษร · diff 2 ไฟล์");
    let (_, digest) = rollover_seed(&mut f, &settings(), "resume failed", None);
    assert_eq!(digest, "📦 ส่งต่อ: transcript 3 เทิร์น · diff 2 ไฟล์");
    f.repo = None;
    f.transcript.clear();
    assert_eq!(
        rollover_seed(&mut f, &settings(), "resume failed", None),
        (String::new(), String::new())
    );
}

#[test]
fn successful_resume_is_not_seeded() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    let result = turn(&e, &mut f, "do the thing");
    assert_eq!(f.stdins(), ["do the thing"]);
    assert_eq!(flag(f.args(0), "--resume"), Some(UUID));
    assert_eq!(result, "RESULT");
    assert_eq!(
        f.cleared, 0,
        "a normal resume never invalidates the session"
    );
}

#[test]
fn a_confirmed_resume_never_retries_even_with_stale_text() {
    let e = blank();
    let confirmed = serde_json::json!(
        {"type": "result", "is_error": false, "result": "RESULT", "session_id": UUID})
    .to_string();
    let mut f = Fake {
        outs: vec![(confirmed, STALE.into())],
        ..Fake::new(e.tmp.path())
    };
    turn(&e, &mut f, "p");
    assert_eq!(f.calls.len(), 1);
    assert_eq!(f.saved, [UUID]);
}

// ── argv ───────────────────────────────────────────────────────────────

#[test]
fn argv_has_the_stream_flags_autocompact_and_strict_mcp() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    turn(&e, &mut f, "p");
    let args = f.args(0);
    assert_eq!(
        args[..8],
        bot::claude::sdk::SDK_ARGS,
        "default transport: sdk"
    );
    assert_eq!(flag(args, "--autocompact"), Some("300000"));
    assert!(has(args, "--strict-mcp-config"));
    let mut f = Fake::accepted(e.tmp.path());
    let print = ClaudeSettings {
        sdk: false,
        ..settings()
    };
    turn_with(&e, &print, &mut f, "p");
    let args = f.args(0);
    assert_eq!(
        args[..4],
        ["-p", "--output-format", "stream-json", "--verbose"]
    );
    assert!(!has(args, "--input-format"));
    assert_eq!(flag(args, "--autocompact"), Some("300000"));
    assert!(has(args, "--strict-mcp-config"));
    let mut f = Fake::accepted(e.tmp.path());
    let s = ClaudeSettings {
        autocompact: 0,
        flags: "--foo  --bar".into(),
        ..settings()
    };
    turn_with(&e, &s, &mut f, "p");
    assert!(!has(f.args(0), "--autocompact"));
    assert!(has(f.args(0), "--foo") && has(f.args(0), "--bar"));
}

#[test]
fn settings_clamp_autocompact_and_use_defaults() {
    let load = |pairs: &[(&str, &str)]| {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let s = config::load(&dir.path().join("config.toml"), move |k: &str| {
            map.get(k).cloned()
        })
        .unwrap();
        ClaudeSettings::from_settings(&s)
    };
    let d = load(&[]);
    assert_eq!(d, ClaudeSettings::default());
    assert_eq!(
        (d.autocompact, d.cache_ttl_min, d.cold_verbatim_turns),
        (300_000, 0.0, 10)
    );
    assert_eq!((d.handoff_max_chars, d.seed_max_chars), (16_000, 32_000));
    assert!(d.sdk, "CLAUDE_TRANSPORT default: sdk");
    for (raw, sdk) in [
        ("print", false),
        (" PRINT ", false),
        ("", true),
        ("bogus", true),
    ] {
        assert_eq!(load(&[("CLAUDE_TRANSPORT", raw)]).sdk, sdk, "{raw:?}");
    }
    assert_eq!(
        load(&[("CLAUDE_SEED_MAX_CHARS", "0")]).seed_max_chars,
        1_000
    );
    assert_eq!(
        load(&[("CLAUDE_HANDOFF_MAX_CHARS", "7")]).handoff_max_chars,
        1_000
    );
    assert_eq!(
        (
            d.limits.max_turns,
            d.limits.max_tokens,
            d.limits.push_min_tokens
        ),
        (100, 256_000, 120_000)
    );
    assert_eq!(load(&[("CLAUDE_AUTOCOMPACT", "5")]).autocompact, 100_000);
    assert_eq!(
        load(&[("CLAUDE_AUTOCOMPACT", "9000000")]).autocompact,
        1_000_000
    );
    assert_eq!(load(&[("CLAUDE_AUTOCOMPACT", "0")]).autocompact, 0);
    assert_eq!(load(&[("CLAUDE_AUTOCOMPACT", "-3")]).autocompact, 0);
    assert_eq!(
        load(&[("CLAUDE_COLD_VERBATIM_TURNS", "0")]).cold_verbatim_turns,
        1
    );
    assert_eq!(load(&[("CLAUDE_ROLLOVER_TURNS", "7")]).limits.max_turns, 7);
}

// ── size-triggered rollover ────────────────────────────────────────────

#[test]
fn size_rollover_below_limit_resumes_normally() {
    let e = blank();
    let mut f = entries(Fake::accepted(e.tmp.path()), 2);
    let result = turn(&e, &mut f, "p");
    assert_eq!(f.stdins(), ["p"]);
    assert!(has(f.args(0), "--resume"));
    assert_eq!(result, "RESULT");
}

#[test]
fn size_rollover_turns_runs_handoff_then_fresh_seeded() {
    let e = blank();
    let mut f = entries(Fake::new(e.tmp.path()), 5).stdouts(&[summary(), res()]);
    let result = turn_with(&e, &with_turns(5), &mut f, "do it");
    assert_eq!(f.calls.len(), 2);
    let (handoff, main) = (&f.calls[0], &f.calls[1]);
    assert_eq!(handoff.stdin, handoff_prompt(16_000));
    assert_eq!(handoff.tag, ".handoff");
    assert_eq!(flag(&handoff.args, "--resume"), Some(UUID));
    assert_eq!(flag(&handoff.args, "--max-turns"), Some("1"));
    assert!(!has(&main.args, "--resume") && !has(&main.args, "--max-turns"));
    let (seed, prompt) = main.stdin.split_once("\n\n---\n\n").unwrap();
    assert_eq!(prompt, "do it");
    assert!(seed.starts_with("[Session rollover — reason: session too large (turns)]"));
    assert!(seed.contains("## Handoff summary") && seed.contains("SUMMARY"));
    assert!(
        !seed.contains("TRANSCRIPT"),
        "summary, not the replayed turns: {seed}"
    );
    let notice = size_notice("turns", "summary") + "\n📦 ส่งต่อ: handoff 7 ตัวอักษร";
    assert_eq!(result, format!("{notice}\n\nRESULT"));
    assert!(
        !result.contains(rollover_notice_resume()),
        "at most one notice"
    );
    assert_eq!(f.cleared, 1, "size rollover invalidates the session");
}

#[test]
fn size_rollover_failed_handoff_uses_transcript_seed() {
    let e = blank();
    let mut f = Fake {
        fail_first: true,
        ..entries(Fake::new(e.tmp.path()), 5).stdouts(&[summary()])
    };
    let result = turn_with(&e, &with_turns(5), &mut f, "do it");
    assert_eq!(f.calls.len(), 2, "the failed handoff still rolls over");
    assert_eq!(f.calls[0].stdin, handoff_prompt(16_000));
    let (seed, _) = f.calls[1].stdin.split_once("\n\n---\n\n").unwrap();
    assert!(!seed.contains("## Handoff summary"));
    assert!(seed.contains("## Earlier conversation (compacted)") && seed.contains("TRANSCRIPT"));
    assert_eq!(f.cleared, 1);
    // the main call answered SUMMARY too: no usage, so the state stays as reset
    assert_eq!(f.state(), state(5, None));
    let notice = size_notice("turns", "transcript") + "\n📦 ส่งต่อ: transcript 5 เทิร์น";
    assert_eq!(result, format!("{notice}\n\nSUMMARY"));
}

#[test]
fn owner_kill_during_the_handoff_starts_no_seeded_run() {
    let e = blank();
    let mut f = Fake {
        killed_at: Some(0),
        ..entries(Fake::accepted(e.tmp.path()), 5).stdouts(&[summary(), res()])
    };
    let result = turn_with(&e, &with_turns(5), &mut f, "do it");
    assert_eq!(f.calls.len(), 1, "only the handoff ran");
    assert_eq!(f.calls[0].tag, ".handoff");
    assert_eq!(result, owner_killed_result());
    // No seed: the session and the state stay, so the next turn retries the rollover.
    assert_eq!(f.cleared, 0);
    assert_eq!(f.state(), RolloverState::default());
}

#[test]
fn owner_kill_during_the_main_run_skips_the_stale_resume_retry() {
    let e = blank();
    let mut f = Fake {
        killed_at: Some(0),
        ..Fake::new(e.tmp.path())
    };
    turn(&e, &mut f, "p");
    assert_eq!(f.calls.len(), 1, "no fresh retry after a kill");
    assert_eq!(f.cleared, 0);
}

#[test]
fn size_rollover_resets_turn_base() {
    let e = blank();
    let mut f = entries(Fake::accepted(e.tmp.path()), 5).stdouts(&[summary(), res()]);
    let s = with_turns(5);
    turn_with(&e, &s, &mut f, "p");
    assert_eq!(f.state(), state(5, None));
    assert_eq!(f.cleared, 1);
    turn_with(&e, &s, &mut f, "p2"); // 5 - 5 = 0 turns: normal resume
    assert_eq!(f.calls.len(), 3);
    assert!(has(f.args(2), "--resume"));
}

#[test]
fn prefix_tokens_saved_from_last_assistant_event() {
    let e = blank();
    let stdout = [
        serde_json::json!({"type": "assistant", "message": {"usage": {
            "input_tokens": 11, "cache_read_input_tokens": 22}}}),
        serde_json::json!({"type": "assistant", "message": {"usage": {
            "input_tokens": 100, "cache_read_input_tokens": 30,
            "cache_creation_input_tokens": 5}}}),
        serde_json::json!({"type": "result", "result": "RESULT", "usage": {"input_tokens": 55555}}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    let mut f = entries(Fake::accepted(e.tmp.path()), 3).stdouts(&[stdout]);
    assert_eq!(turn(&e, &mut f, "p"), "RESULT");
    assert_eq!(f.state(), state(0, Some(135)));
}

#[test]
fn prefix_tokens_saved_then_tokens_trigger() {
    let e = blank();
    let with_usage = [
        serde_json::json!({"type": "assistant", "message": {"usage": {
            "input_tokens": 30, "cache_read_input_tokens": 40,
            "cache_creation_input_tokens": 0}}}),
        serde_json::json!({"type": "result", "result": "RESULT", "usage": {"input_tokens": 55555}}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    let mut f =
        entries(Fake::accepted(e.tmp.path()), 2).stdouts(&[with_usage, String::new(), res()]);
    let s = ClaudeSettings {
        limits: Limits {
            max_turns: 10_000,
            max_tokens: 50,
            push_min_tokens: 0,
        },
        ..settings()
    };
    turn_with(&e, &s, &mut f, "p");
    assert_eq!(f.state(), state(0, Some(70)));
    let result = turn_with(&e, &s, &mut f, "p2"); // 70 >= 50: tokens rollover
    assert_eq!(f.calls.len(), 3);
    assert_eq!(f.calls[1].stdin, handoff_prompt(16_000));
    assert!(!has(f.args(2), "--resume"));
    let (seed, prompt) = f.calls[2].stdin.split_once("\n\n---\n\n").unwrap();
    assert_eq!(prompt, "p2");
    assert!(!seed.contains("## Handoff summary") && seed.contains("TRANSCRIPT"));
    let notice = size_notice("tokens", "transcript") + "\n📦 ส่งต่อ: transcript 2 เทิร์น";
    assert_eq!(result, format!("{notice}\n\nRESULT"));
    assert_eq!(f.state(), state(2, None));
}

#[test]
fn cold_cache_resets_turn_base() {
    let e = blank();
    let mut f = Fake {
        idle_s: 6.0 * 60.0,
        ..entries(Fake::accepted(e.tmp.path()), 7)
    };
    let result = turn_with(&e, &cold(), &mut f, "p");
    assert!(!has(f.args(0), "--resume"), "cold: fresh session");
    assert_eq!(f.stdins(), ["TRANSCRIPT\n\n---\n\np"]);
    assert_eq!(result, "RESULT");
    assert_eq!(f.state(), state(7, None));
    assert_eq!(f.cleared, 1);
}

#[test]
fn resume_failure_resets_turn_base() {
    let e = blank();
    let mut f = entries(Fake::new(e.tmp.path()), 9);
    let result = turn(&e, &mut f, "p");
    assert_eq!(f.calls.len(), 2);
    assert_eq!(f.state(), state(9, None));
    assert!(result.starts_with(rollover_notice_resume()));
}

#[test]
fn size_rollover_disabled_when_limits_zero() {
    let e = blank();
    let mut f = entries(Fake::accepted(e.tmp.path()), 500);
    let s = ClaudeSettings {
        limits: Limits {
            max_turns: 0,
            max_tokens: 0,
            push_min_tokens: 80_000,
        },
        ..settings()
    };
    assert_eq!(turn_with(&e, &s, &mut f, "p"), "RESULT");
    assert_eq!(f.calls.len(), 1);
    assert!(has(f.args(0), "--resume"));
}

#[test]
fn size_rollover_error_keeps_the_error_prefix_first() {
    let e = blank();
    let error = "You've hit your session limit · resets 1:40pm (Asia/Bangkok)";
    let mut f = entries(Fake::new(e.tmp.path()), 5).stdouts(&[summary(), error_line(error)]);
    let result = turn_with(&e, &with_turns(5), &mut f, "do it");
    assert!(
        result.starts_with(&format!("⚠️ Claude error: {error}")),
        "{result}"
    );
    assert!(result.ends_with(&(size_notice("turns", "summary") + "\n📦 ส่งต่อ: handoff 7 ตัวอักษร")));
    assert!(is_error_result(&result));
}

#[test]
fn resume_failure_error_keeps_the_error_prefix_first() {
    let e = blank();
    let mut f = Fake {
        outs: vec![(error_line("backend died"), STALE.into())],
        ..Fake::new(e.tmp.path())
    };
    let result = turn(&e, &mut f, "do the thing");
    assert!(
        result.starts_with("⚠️ Claude error: backend died"),
        "{result}"
    );
    assert!(result.ends_with(&format!(
        "{}\n📦 ส่งต่อ: transcript 1 เทิร์น",
        rollover_notice_resume()
    )));
    assert!(is_error_result(&result));
}

// ── curated memory: snapshot on fresh sessions only ───────────────────

fn memory(f: Fake) -> Fake {
    Fake { memory: true, ..f }
}

#[test]
fn warm_resume_gets_no_memory_snapshot() {
    let e = blank();
    let mut f = memory(Fake::accepted(e.tmp.path()));
    turn(&e, &mut f, "p");
    assert_eq!(f.stdins(), ["p"]);
}

#[test]
fn new_session_gets_memory_snapshot() {
    let e = blank();
    let mut f = memory(Fake {
        session: None,
        ..Fake::accepted(e.tmp.path())
    });
    turn(&e, &mut f, "p");
    assert_eq!(f.stdins(), ["MEM|p"]);
    assert!(!has(f.args(0), "--resume"));
}

#[test]
fn an_invalid_session_id_is_a_new_session() {
    let e = blank();
    let mut f = Fake {
        session: Some("not a uuid!".into()),
        ..Fake::accepted(e.tmp.path())
    };
    turn(&e, &mut f, "p");
    assert!(!has(f.args(0), "--resume"));
}

#[test]
fn cold_cache_gets_memory_snapshot() {
    let e = blank();
    let mut f = memory(Fake {
        idle_s: 6.0 * 60.0,
        ..Fake::accepted(e.tmp.path())
    });
    turn_with(&e, &cold(), &mut f, "p");
    assert_eq!(f.stdins(), ["MEM|TRANSCRIPT\n\n---\n\np"]);
}

#[test]
fn size_rollover_gets_memory_snapshot() {
    let e = blank();
    let mut f = memory(entries(Fake::accepted(e.tmp.path()), 5).stdouts(&[summary(), res()]));
    turn_with(&e, &with_turns(5), &mut f, "p");
    assert_eq!(f.calls[0].stdin, handoff_prompt(16_000));
    assert!(f.calls[1].stdin.starts_with("MEM|[Session rollover"));
}

#[test]
fn stale_resume_retry_gets_memory_snapshot() {
    let e = blank();
    let mut f = memory(Fake::new(e.tmp.path()));
    turn(&e, &mut f, "p");
    assert_eq!(f.calls[0].stdin, "p");
    assert!(
        f.calls[1]
            .stdin
            .starts_with("MEM|[Session rollover — reason: resume failed]")
    );
}

// ── rollover: the owner's gate answer leads the fresh session ────────────

/// Feedback theme 9 (L#53): the `[Gate resolved …]` block sat after the whole handoff, so the
/// fresh session read the summary before the decision it depended on. It now leads the seed.
#[test]
fn a_rollover_puts_the_resolved_gate_block_before_the_seed() {
    use bot::gate::{RESUME_END, RESUME_HEADER};
    let gate = format!("{RESUME_HEADER}\nQuestion: Which DB?\nOwner answer: B\n{RESUME_END}");
    let e = blank();
    let mut f = entries(Fake::new(e.tmp.path()), 5).stdouts(&[summary(), res()]);
    turn_with(&e, &with_turns(5), &mut f, &format!("{gate}\n\nB"));
    let main = &f.calls[1].stdin;
    assert!(main.starts_with(&gate), "{main}");
    let seed_at = main.find("[Session rollover").expect(main);
    assert!(main[gate.len()..seed_at].ends_with("\n\n---\n\n"), "{main}");
    assert!(main.ends_with("\n\n---\n\nB"), "{main}");
    assert_eq!(main.matches(RESUME_HEADER).count(), 1, "{main}");
}

#[test]
fn seed_then_prompt_lifts_only_a_complete_gate_block() {
    use bot::claude::run::seed_then_prompt;
    use bot::gate::{RESUME_END, RESUME_HEADER};
    assert_eq!(seed_then_prompt("", "p"), "p");
    assert_eq!(seed_then_prompt("S", "p"), "S\n\n---\n\np");
    let gate = format!("{RESUME_HEADER}\nOwner answer: A\n{RESUME_END}");
    assert_eq!(
        seed_then_prompt("S", &format!("LEAD\n\n{gate}\n\nA")),
        format!("{gate}\n\n---\n\nS\n\n---\n\nLEAD\n\nA")
    );
    // A card click: the answer is the whole prompt after the block.
    assert_eq!(seed_then_prompt("S", &gate), format!("{gate}\n\n---\n\nS"));
    // A quoted header with no end line stays where it is.
    let quoted = format!("see {RESUME_HEADER} in the log");
    assert_eq!(
        seed_then_prompt("S", &quoted),
        format!("S\n\n---\n\n{quoted}")
    );
}

// ── per-turn injected blocks: dedupe on --resume ──────────────────────

fn inject(f: Fake) -> Fake {
    Fake {
        block: BLOCK.into(),
        ..f
    }
}

#[test]
fn resumed_turn_strips_unchanged_injected_blocks() {
    let e = blank();
    let mut f = inject(Fake::accepted(e.tmp.path()));
    turn(&e, &mut f, &format!("one\n\n{BLOCK}"));
    assert!(
        f.calls[0].stdin.contains(BLOCK),
        "nothing recorded yet: sent in full"
    );
    turn(&e, &mut f, &format!("two\n\n{BLOCK}"));
    assert_eq!(f.calls[1].stdin, format!("two\n\n{INJECT_UNCHANGED_STUB}"));
}

/// Design prompt-injections step 2: each static block is stubbed alone with a stub naming it;
/// a changed one goes whole while the unchanged ones stay stubbed.
#[test]
fn dedupe_inject_stubs_each_unchanged_static_block_and_sends_a_changed_one() {
    use bot::claude::run::{dedupe_inject, inject_stub};
    let blocks = |keeper: &str| {
        vec![
            ("goal_contracts", "[Goal marker]\nC".to_string()),
            ("owner_emails", "[Owner emails: a@example.com]".to_string()),
            ("keeper", keeper.to_string()),
        ]
    };
    let prompt = |b: &[(&str, String)]| {
        let texts: Vec<&str> = b.iter().map(|(_, t)| t.as_str()).collect();
        format!("[Task]\ndo\n\nGoal state\n\n{}", texts.join("\n\n"))
    };
    let first = blocks("KEEP");
    let (sent, hashes) = dedupe_inject(prompt(&first), &first, false, None, "claude");
    assert_eq!(sent, prompt(&first), "not resumed: whole");
    let hashes = hashes.expect("three hashes recorded");
    assert_eq!(hashes.split(';').count(), 3, "{hashes}");
    let (sent, _) = dedupe_inject(prompt(&first), &first, true, Some(&hashes), "claude");
    assert_eq!(
        sent,
        format!(
            "[Task]\ndo\n\nGoal state\n\n{INJECT_UNCHANGED_STUB}\n\n{}\n\n{}",
            inject_stub("owner_emails"),
            inject_stub("keeper")
        )
    );
    assert!(inject_stub("keeper").contains("Keeper"));
    let changed = blocks("KEEP v2");
    let (sent, _) = dedupe_inject(prompt(&changed), &changed, true, Some(&hashes), "claude");
    assert!(
        sent.contains("KEEP v2") && !sent.contains("[Owner emails"),
        "{sent}"
    );
    // Not resumed: everything whole even with matching hashes.
    let (sent, _) = dedupe_inject(prompt(&first), &first, false, Some(&hashes), "claude");
    assert_eq!(sent, prompt(&first));
}

/// A state file from before step 2 holds one bare `inject_hash`: it parses, matches no block,
/// so the next resumed turn sends every block whole and records the per-block hashes.
#[test]
fn old_single_inject_hash_state_parses_and_sends_blocks_whole() {
    use sha2::{Digest, Sha256};
    let e = blank();
    let mut f = inject(Fake::accepted(e.tmp.path()));
    let old = format!("{:x}", Sha256::digest(BLOCK.as_bytes()));
    std::fs::write(
        e.tmp.path().join(CLAUDE_STATE_FILE),
        format!(r#"{{"turn_base": 0, "prefix_tokens": null, "inject_hash": "{old}"}}"#),
    )
    .unwrap();
    assert_eq!(f.state().inject_hash.as_deref(), Some(old.as_str()));
    turn(&e, &mut f, &format!("one\n\n{BLOCK}"));
    assert!(f.calls[0].stdin.contains(BLOCK), "{}", f.calls[0].stdin);
    turn(&e, &mut f, &format!("two\n\n{BLOCK}"));
    assert_eq!(f.calls[1].stdin, format!("two\n\n{INJECT_UNCHANGED_STUB}"));
}

/// Several static blocks through a real claude turn: all stubbed on resume, a compaction turn
/// records nothing, so the next turn sends them whole.
#[test]
fn inject_static_blocks_stubbed_on_resume_and_whole_after_compaction() {
    let e = blank();
    let mut f = inject(Fake::accepted(e.tmp.path())).stdouts(&[
        res(),
        COMPACTED.to_string() + &res(),
        res(),
    ]);
    f.extra = vec![("keeper", "KEEPER LINE".into())];
    let p = |t: &str| format!("{t}\n\n{BLOCK}\n\nKEEPER LINE");
    turn(&e, &mut f, &p("one"));
    assert_eq!(f.calls[0].stdin, p("one"));
    turn(&e, &mut f, &p("two"));
    assert_eq!(
        f.calls[1].stdin,
        format!(
            "two\n\n{INJECT_UNCHANGED_STUB}\n\n{}",
            bot::claude::run::inject_stub("keeper")
        )
    );
    assert_eq!(f.state().inject_hash, None, "compacted: nothing recorded");
    turn(&e, &mut f, &p("three"));
    assert_eq!(f.calls[2].stdin, p("three"), "after compaction: whole");
}

#[test]
fn changed_injected_blocks_are_sent_in_full() {
    let e = blank();
    let mut f = inject(Fake::accepted(e.tmp.path()));
    turn(&e, &mut f, &format!("one\n\n{BLOCK}"));
    f.block = format!("{BLOCK}\nnew gate");
    let prompt = format!("two\n\n{}", f.block);
    turn(&e, &mut f, &prompt);
    assert!(f.calls[1].stdin.contains(&f.block));
}

#[test]
fn compaction_reinjects_blocks_next_turn() {
    let e = blank();
    let mut f =
        inject(Fake::accepted(e.tmp.path())).stdouts(&[COMPACTED.to_string() + &res(), res()]);
    turn(&e, &mut f, &format!("one\n\n{BLOCK}"));
    turn(&e, &mut f, &format!("two\n\n{BLOCK}"));
    assert!(f.calls[1].stdin.contains(BLOCK));
    turn(&e, &mut f, &format!("three\n\n{BLOCK}"));
    assert!(
        !f.calls[2].stdin.contains(BLOCK),
        "the full re-send is recorded again"
    );
}

#[test]
fn compaction_tells_the_owner() {
    let e = blank();
    let compacted = COMPACTED.to_string() + &res();
    let mut f = inject(Fake::accepted(e.tmp.path())).stdouts(&[compacted.clone(), res()]);
    assert_eq!(
        turn(&e, &mut f, "one"),
        format!("{}\n\nRESULT", compact_notice(&compacted))
    );
    assert!(compact_notice(&compacted).contains("~90k"));
    assert_eq!(turn(&e, &mut f, "two"), "RESULT");
}

#[test]
fn fresh_paths_send_blocks_in_full() {
    let e = blank();
    let mut f = inject(Fake::accepted(e.tmp.path()));
    turn(&e, &mut f, &format!("one\n\n{BLOCK}"));
    f.idle_s = 6.0 * 60.0;
    turn_with(&e, &cold(), &mut f, &format!("two\n\n{BLOCK}"));
    assert!(f.calls[1].stdin.contains(BLOCK));
}

#[test]
fn resume_rejected_retry_sends_blocks_in_full() {
    let e = blank();
    let mut f = inject(Fake::accepted(e.tmp.path()));
    turn(&e, &mut f, &format!("one\n\n{BLOCK}"));
    f.outs = vec![(res(), STALE.into())];
    turn(&e, &mut f, &format!("two\n\n{BLOCK}"));
    assert!(
        !f.calls[1].stdin.contains(BLOCK),
        "the resume attempt was deduped"
    );
    assert!(
        f.calls[2].stdin.contains(BLOCK),
        "the fresh retry never saw it: full"
    );
}

// ── repo re-read directive on fresh sessions ──────────────────────────

fn grant(f: Fake, e: &Env) -> (Fake, String) {
    let repo = e.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let shown = repo.display().to_string();
    (
        Fake {
            repo: Some(repo),
            ..f
        },
        shown,
    )
}

#[test]
fn cold_cache_tells_fresh_session_to_reread_repo_docs() {
    let e = blank();
    let (mut f, repo) = grant(
        Fake {
            idle_s: 6.0 * 60.0,
            ..Fake::new(e.tmp.path())
        },
        &e,
    );
    turn_with(&e, &cold(), &mut f, "p");
    let stdin = &f.calls[0].stdin;
    assert!(stdin.starts_with(&format!("{}\n\n---\n\n", repo_reread_directive(&repo))));
    assert!(stdin.ends_with("TRANSCRIPT\n\n---\n\np"));
    assert_eq!(flag(f.args(0), "--add-dir"), Some(repo.as_str()));
    let added: Vec<&str> = f
        .args(0)
        .windows(2)
        .filter(|w| w[0] == "--add-dir")
        .map(|w| w[1].as_str())
        .collect();
    assert_eq!(
        added,
        [repo.as_str(), "SKILLDIR"],
        "repo first, then the bot skills"
    );
}

#[test]
fn size_rollover_tells_fresh_session_to_reread_repo_docs() {
    let e = blank();
    let (mut f, repo) = grant(
        entries(Fake::accepted(e.tmp.path()), 5).stdouts(&[summary(), res()]),
        &e,
    );
    turn_with(&e, &with_turns(5), &mut f, "p");
    assert!(f.calls[1].stdin.starts_with(&format!(
        "{}\n\n---\n\n[Session rollover",
        repo_reread_directive(&repo)
    )));
}

#[test]
fn resume_failure_retry_tells_fresh_session_to_reread_repo_docs() {
    let e = blank();
    let (mut f, repo) = grant(Fake::new(e.tmp.path()), &e);
    turn(&e, &mut f, "p");
    let directive = repo_reread_directive(&repo);
    assert!(
        !f.calls[0].stdin.contains(&directive),
        "warm resume still has its reads"
    );
    assert!(
        f.calls[1]
            .stdin
            .starts_with(&format!("{directive}\n\n---\n\n[Session rollover"))
    );
}

#[test]
fn no_granted_repo_means_no_reread_directive() {
    let e = blank();
    let mut f = Fake {
        idle_s: 6.0 * 60.0,
        ..Fake::new(e.tmp.path())
    };
    turn_with(&e, &cold(), &mut f, "p");
    assert_eq!(f.stdins(), ["TRANSCRIPT\n\n---\n\np"]);
    assert_eq!(f.compact_contexts, [""]);
}

#[test]
fn compact_hook_gets_the_directive_and_the_inlined_repo_rules() {
    let e = blank();
    let (mut f, repo) = grant(Fake::new(e.tmp.path()), &e);
    std::fs::write(
        e.tmp.path().join("repo").join("AGENTS.md"),
        "Never run rebuild.",
    )
    .unwrap();
    // CLAUDE.md identical to AGENTS.md is sent once
    std::fs::write(
        e.tmp.path().join("repo").join("CLAUDE.md"),
        "Never run rebuild.\n",
    )
    .unwrap();
    turn(&e, &mut f, "p");
    assert_eq!(
        f.compact_contexts[0],
        format!(
            "{}\n\n### AGENTS.md\n\nNever run rebuild.",
            repo_reread_directive(&repo)
        )
    );
}

// ── push-triggered rollover ────────────────────────────────────────────

fn push_limits() -> ClaudeSettings {
    ClaudeSettings {
        limits: Limits {
            max_turns: 10_000,
            max_tokens: 1_000_000_000,
            push_min_tokens: 20_000,
        },
        ..settings()
    }
}

#[test]
fn pushed_turn_rolls_over_next_turn() {
    let e = blank();
    let mut f = entries(Fake::accepted(e.tmp.path()), 2).stdouts(&[
        tool_turn("git push", Some(30_000)),
        String::new(),
        res(),
    ]);
    turn_with(&e, &push_limits(), &mut f, "p");
    assert_eq!(
        f.state(),
        RolloverState {
            pushed: true,
            ..state(0, Some(30_000))
        }
    );
    let result = turn_with(&e, &push_limits(), &mut f, "p2");
    assert_eq!(f.calls[1].stdin, handoff_prompt(16_000));
    assert!(!has(f.args(2), "--resume"));
    assert!(result.starts_with(&rollover_notice_push().replace("{summary}", "transcript")));
    assert_eq!(f.state(), state(2, None));
}

#[test]
fn pushed_turn_below_floor_resumes() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path()).stdouts(&[tool_turn("git push", Some(5_000))]);
    turn_with(&e, &push_limits(), &mut f, "p");
    turn_with(&e, &push_limits(), &mut f, "p2");
    assert_eq!(f.calls.len(), 2);
    assert!(has(f.args(1), "--resume"));
}

#[test]
fn unpushed_turn_clears_pushed_flag() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path()).stdouts(&[
        tool_turn("git push", Some(5_000)),
        tool_turn("git status", Some(6_000)),
    ]);
    turn_with(&e, &push_limits(), &mut f, "p");
    turn_with(&e, &push_limits(), &mut f, "p2");
    assert_eq!(f.state(), state(0, Some(6_000)));
}

// ── the pre-thread ping never touches the channel's session ───────────

#[test]
fn ping_never_resumes_and_never_saves_a_session() {
    let e = blank();
    let pong = serde_json::json!(
        {"type": "result", "is_error": false, "result": "pong", "session_id": "aaaa-bbbb"})
    .to_string();
    let mut f = Fake::new(e.tmp.path()).stdouts(std::slice::from_ref(&pong));
    let out = run_turn(
        &e.models,
        &settings(),
        &mut f,
        CID,
        " ping\n",
        Some(e.d1.as_str()),
    );
    assert_eq!(out.result.reply, "pong");
    assert_eq!(f.calls.len(), 1);
    assert!(!has(f.args(0), "--resume"));
    assert_eq!(f.calls[0].stdin, " ping\n");
    assert!(f.saved.is_empty(), "the probe's id is never saved");
    assert!(f.compact_contexts.is_empty(), "no settings hooks on a ping");
    assert_eq!(f.accounts, [Some(e.d1.clone())]);
    assert!(!f.dir.join(CLAUDE_STATE_FILE).exists());
    // a real turn does save the id it got
    turn(&e, &mut f, "p");
    assert_eq!(f.saved, ["aaaa-bbbb"]);
}

// ── per-thread pin of the dashboard profile (test_claude_profile_pin) ──

fn dashboard(e: &Env, model: &str, effort: &str) {
    let d1 = Some(e.d1.as_str());
    if model.is_empty() {
        return;
    }
    e.models.claude.set_claude_model(model, d1).unwrap();
    e.models
        .claude
        .set_claude_effort(effort, Some(model), d1)
        .unwrap();
}

fn assert_profile(f: &Fake, model: &str, effort: &str) {
    for call in &f.calls {
        assert_eq!(flag(&call.args, "--model"), Some(model));
        assert_eq!(flag(&call.args, "--effort"), Some(effort));
    }
}

#[test]
fn dashboard_change_does_not_move_a_pinned_thread() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    dashboard(&e, "opus", "high");
    turn(&e, &mut f, "one");
    dashboard(&e, "sonnet", "low");
    turn(&e, &mut f, "two");
    assert_profile(&f, "opus", "high");
}

#[test]
fn rollover_keeps_the_pinned_profile() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    dashboard(&e, "opus", "high");
    turn_with(&e, &with_turns(1), &mut f, "one");
    dashboard(&e, "sonnet", "low");
    turn_with(&e, &with_turns(1), &mut f, "two");
    assert!(f.calls.len() >= 3);
    assert_profile(&f, "opus", "high");
}

#[test]
fn bang_model_and_thread_effort_outrank_the_pin() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    dashboard(&e, "opus", "high");
    turn(&e, &mut f, "one");
    e.threads.set_thread_model(CID, Some("haiku"));
    e.threads.set_thread_effort(CID, Some("low"));
    turn(&e, &mut f, "two");
    let last = f.calls.last().unwrap();
    assert_eq!(flag(&last.args, "--model"), Some("haiku"));
    assert_eq!(flag(&last.args, "--effort"), Some("low"));
}

#[test]
fn empty_dashboard_model_pins_nothing() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    dashboard(&e, "", "");
    let out = run_turn(&e.models, &settings(), &mut f, CID, "one", None);
    assert!(!has(f.args(0), "--model"));
    assert!(e.threads.file(CID, "claude_model").is_none());
    assert_eq!(out.pick.account.as_deref(), Some(e.d1.as_str()));
    assert_eq!(f.accounts, [Some(e.d1.clone())]);
}

#[test]
fn a_thread_whose_pinned_account_is_gone_runs_nothing_and_says_open_a_new_thread() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    let gone = e
        .tmp
        .path()
        .join("home")
        .join(".claude-3")
        .display()
        .to_string();
    e.accounts.lost.lock().unwrap().insert(CID, gone.clone());
    let out = run_turn(&e.models, &settings(), &mut f, CID, "hello", None);
    assert!(f.calls.is_empty(), "no CLI run, no fallback account");
    assert!(is_error_result(&out.result.reply), "{}", out.result.reply);
    assert!(
        out.result.reply.contains("`.claude-3`"),
        "{}",
        out.result.reply
    );
    assert!(
        out.result.reply.contains("เปิด thread ใหม่"),
        "{}",
        out.result.reply
    );
    assert_eq!(out.pick.account.as_deref(), Some(gone.as_str()));
    assert!(
        e.accounts.pins.lock().unwrap().is_empty(),
        "nothing re-pinned"
    );
}

#[test]
fn a_failback_notice_says_the_thread_went_home() {
    let back = bot::claude::profile::Failover {
        from: "/h/.claude-2".to_owned(),
        to: "/h/.claude".to_owned(),
        resumed: true,
        back: true,
    };
    assert_eq!(
        bot::claude::run::failover_text(&back),
        "🔙 Claude account `.claude` พ้น cap แล้ว — ย้าย thread กลับจาก `.claude-2` (ต่อ session เดิม)"
    );
}

#[test]
fn a_thread_failed_back_home_runs_there_and_says_so() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    let spare = e.tmp.path().join("c2").display().to_string();
    e.accounts.pins.lock().unwrap().insert(CID, spare.clone());
    e.accounts.failbacks.lock().unwrap().insert(
        CID,
        bot::claude::profile::Failover {
            from: spare.clone(),
            to: e.d1.clone(),
            resumed: true,
            back: true,
        },
    );
    let out = run_turn(&e.models, &settings(), &mut f, CID, "hello", None);
    assert_eq!(f.accounts, [Some(e.d1.clone())]);
    assert!(!is_error_result(&out.result.reply), "{}", out.result.reply);
    assert!(
        out.result.reply.ends_with(
            "🔙 Claude account `.claude` พ้น cap แล้ว — ย้าย thread กลับจาก `c2` (ต่อ session เดิม)"
        ),
        "{}",
        out.result.reply
    );
    run_turn(&e.models, &settings(), &mut f, CID, "ping", Some(&e.d1));
    assert_eq!(
        *e.accounts.failback_calls.lock().unwrap(),
        [CID],
        "forced account: no failback"
    );
}

#[test]
fn a_thread_whose_account_is_at_its_cap_runs_nothing_and_answers_a_limit_the_card_reads() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path());
    e.accounts.pins.lock().unwrap().insert(CID, e.d1.clone());
    let reset_at = 1_793_788_200.0;
    e.accounts.caps.lock().unwrap().insert(
        CID,
        bot::claude::profile::CapHit {
            dir: e.d1.clone(),
            reset_at: Some(reset_at),
            window: "five_hour",
        },
    );
    let out = run_turn(&e.models, &settings(), &mut f, CID, "hello", None);
    assert!(f.accounts.is_empty(), "no CLI call");
    let reply = &out.result.reply;
    assert!(is_error_result(reply), "{reply}");
    assert!(
        bot::claude::session_limit::is_session_limit_error(reply),
        "the job posts the limit card on it: {reply}"
    );
    let parsed = bot::quota::parse_reset_time(reply, reset_at - 600.0);
    assert_eq!(parsed, Some(reset_at), "{reply}");
}

/// Owner 2026-11-16 (two threads on a 7-day-capped account read `resets 02:59` every morning):
/// the cap text names the window and, for a reset not today, the local date too; the limit
/// card still parses the clock out of it.
#[test]
fn the_cap_text_names_the_window_and_a_far_reset_date() {
    use bot::claude::profile::CapHit;
    use bot::claude::run::cap_text;
    use bot::claude::session_limit::hhmm;
    use chrono::{Local, TimeZone};
    let local_date = |ts: f64| {
        Local
            .timestamp_opt(ts as i64, 0)
            .single()
            .unwrap()
            .format("%Y-%m-%d")
            .to_string()
    };
    let now = 1_794_800_000.0; // 2026-11-16 02:33 +07:00
    let reset = 1_795_031_999.0; // 2026-11-22 02:59 +07:00: six days out
    let week = CapHit {
        dir: "/h/.claude-2".into(),
        reset_at: Some(reset),
        window: "seven_day",
    };
    let text = cap_text(&week, now);
    assert!(text.contains("7-day") || text.contains("7 วัน"), "{text}");
    assert!(
        text.contains(&format!("resets {} ({})", hhmm(reset), local_date(reset))),
        "{text}"
    );
    assert!(bot::claude::session_limit::is_session_limit_error(&text));
    assert_eq!(
        bot::quota::parse_reset_time(&text, now).map(hhmm),
        Some(hhmm(reset)),
        "the card still reads the clock, not the date's digits: {text}"
    );
    let hour = CapHit {
        dir: "/h/.claude-2".into(),
        reset_at: Some(now + 3_600.0),
        window: "five_hour",
    };
    let text = cap_text(&hour, now);
    assert!(text.contains("5-hour") || text.contains("5 ชม."), "{text}");
    assert!(
        text.contains(&format!("resets {} —", hhmm(now + 3_600.0))),
        "same local day: no date: {text}"
    );
    let none = CapHit {
        dir: "/h/.claude-2".into(),
        reset_at: None,
        window: "seven_day",
    };
    assert!(!cap_text(&none, now).contains("resets"));
}

// ── plan hint (`_with_plan_hint`) ──────────────────────────────────────

#[test]
fn plan_hint_only_on_an_error_the_plan_explains() {
    let error = "⚠️ Claude error: model not available";
    let hint = with_plan_hint(error, "fable", "work", "team");
    assert_eq!(
        hint,
        format!(
            "{error}\n🔒 `fable` ต้องใช้ plan `max` — account `work` เป็น `team`: \
             เปลี่ยน model (ดรอปดาวน์ `Claude Model` / `!model`) หรือ account (`!account`)"
        )
    );
    assert_eq!(
        with_plan_hint("ok", "fable", "work", "team"),
        "ok",
        "not an error"
    );
    assert_eq!(
        with_plan_hint(error, "fable", "work", "max"),
        error,
        "plan allows it"
    );
    assert_eq!(
        with_plan_hint(error, "opus", "work", "team"),
        error,
        "any plan"
    );
    assert_eq!(with_plan_hint(error, "", "work", "team"), error, "no model");
    let locked = format!("{error} 🔒");
    assert_eq!(
        with_plan_hint(&locked, "fable", "work", "team"),
        locked,
        "one lock line"
    );
}

#[test]
fn run_turn_appends_the_plan_hint_for_the_threads_account() {
    let e = blank();
    let mut f = Fake::accepted(e.tmp.path()).stdouts(&[error_line("model not available")]);
    dashboard(&e, "fable", "high");
    e.accounts
        .plans
        .lock()
        .unwrap()
        .insert(bot::claude::profile::account_key(&e.d1), "team".into());
    e.threads.set_thread_model(CID, Some("fable"));
    let reply = turn(&e, &mut f, "p");
    assert!(reply.contains("🔒 `fable` ต้องใช้ plan `max`"), "{reply}");
    assert!(
        reply.contains(&format!("account `label:{}`", e.d1)),
        "{reply}"
    );
}

#[test]
fn rollover_seed_fits_the_configured_seed_size() {
    let summary = "x".repeat(5_000);
    let small = seed_from("r", Some(&summary), 1, "", "", 2_000).0;
    assert!(small.chars().count() <= 2_000, "{}", small.chars().count());
    let big = seed_from("r", Some(&summary), 1, "", "", 32_000).0;
    assert!(big.contains(&summary));
}
