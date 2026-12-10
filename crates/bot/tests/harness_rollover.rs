//! Harness turn extras (M5.8): tokens-only rollover with a handoff + seed, `!harnessnew`'s
//! one-shot `--force-new`, the idle-timeout retry, the ask_user stash for the ask card, and an
//! owner kill mid-turn (M5.11).
//! Fake spawn: no real CLI.
//! Doc: docs/harness.md "Bot turn extras".

use crate::models_fake;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::backends::{AccountEnv, Backends, Deps};
use bot::claude::rollover::{
    HARNESS_STATE_FILE, RolloverState, handoff_prompt, load_state, save_state,
};
use bot::claude::run::size_notice;
use bot::harness::{
    IDLE_RETRY_PROMPT, IDLE_TIMEOUT_MARK, handoff_summary, idle_retry_notice, last_call_input,
};
use bot::job_phase::JobPhases;
use bot::kill_job::{JobProcs, kill_jobs, owner_killed_result, retry_wait_label};
use bot::runner::{RunEnd, RunError, RunOutput};
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use serde_json::json;

const CID: u64 = 77;
const JOB: &str = "job-1";
const KEY: (&str, &str) = ("DEEPSEEK_API_KEY", "sk-test");
const TIMEOUT_MSG: &str =
    "Connection timed out: no data was received from the model provider for 5 minutes.";

/// One deepseek profile: every turn resolves it (M10.4b).
const PROFILES: &str = "[provider_deepseek]
base_url = \"https://api.deepseek.com\"
api_key = \"sk-test\"

[profile_deepseek]
provider = \"deepseek\"
model = \"deepseek-v4-flash\"
";

/// Settings over `dir/config.toml` (written with [`PROFILES`]) and the `pairs` env.
fn settings(dir: &std::path::Path, pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    std::fs::write(dir.join("config.toml"), PROFILES).unwrap();
    common::config::load(&dir.join("config.toml"), move |k| map.get(k).cloned()).unwrap()
}

#[derive(Clone, Debug)]
struct Seen {
    args: Vec<String>,
    stdin: String,
    tag: String,
    env: Vec<(String, String)>,
}

impl Seen {
    fn env(&self, key: &str) -> Option<&str> {
        self.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

type Reply = Result<RunOutput, RunError>;

struct Rig {
    backends: Backends,
    seen: Arc<Mutex<Vec<Seen>>>,
    queue: Arc<Mutex<VecDeque<Reply>>>,
    /// The spawn with this log tag is owner-killed mid-run (`!kill`), output empty.
    kill_tag: Arc<Mutex<Option<String>>>,
    sessions: Arc<SessionStore>,
    procs: Arc<JobProcs>,
    pending: Arc<Pending>,
    /// The claude account layer the cc-api turns ask (`caps`: a pinned thread at its cap).
    accounts: Arc<models_fake::FakeAccounts>,
    _models_tmp: crate::scratch::Scratch,
    _tmp: tempfile::TempDir,
}

const CC_URL: &str = "http://127.0.0.1:8766";

/// [`rig`] whose one profile `cc` runs on the bot's own cc-api (`CC_URL`), thread pinned to
/// `/h/.claude-2` (a `cap_hit` needs a pin).
fn cc_rig() -> Rig {
    let mut r = rig(&[], "");
    std::fs::write(
        r._tmp.path().join("config.toml"),
        format!(
            "[provider_cc]\nbase_url = \"{CC_URL}/v1\"\n\n[profile_cc]\nprovider = \"cc\"\nmodel = \"claude-opus-5-5\"\n"
        ),
    )
    .unwrap();
    r.accounts
        .pins
        .lock()
        .unwrap()
        .insert(CID, "/h/.claude-2".into());
    r.backends = r.backends.with_bot_url(CC_URL);
    r
}

fn out(stdout: &str, stderr: &str) -> Reply {
    Ok(RunOutput {
        code: Some(0),
        stdout: stdout.into(),
        stderr: stderr.into(),
        end: RunEnd::Exited,
    })
}

fn ok(text: &str) -> String {
    json!({"type": "run_result", "sessionId": "main", "output": {"type": "text", "text": text}})
        .to_string()
}

fn err(message: &str) -> String {
    json!({"type": "run_result", "output": {"type": "error", "message": message}}).to_string()
}

fn marker(input: i64) -> String {
    format!(
        "SAENGHARNESS_USAGE {}\n",
        json!({"input": input, "output": 10})
    )
}

/// Spawns answer from the queue (then `ok("done")`); the idle retry waits 0 s.
fn rig(pairs: &[(&str, &str)], rules: &str) -> Rig {
    rig_with(pairs, rules, None)
}

fn rig_with(
    pairs: &[(&str, &str)],
    rules: &str,
    memory: Option<Arc<bot::memory_ui::MemoryUi>>,
) -> Rig {
    rig_full(pairs, rules, memory, Duration::ZERO)
}

/// [`rig_with`] with the idle retry waiting `retry_delay`.
fn rig_full(
    pairs: &[(&str, &str)],
    rules: &str,
    memory: Option<Arc<bot::memory_ui::MemoryUi>>,
    retry_delay: Duration,
) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let e = models_fake::blank();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let queue: Arc<Mutex<VecDeque<Reply>>> = Arc::default();
    let kill_tag: Arc<Mutex<Option<String>>> = Arc::default();
    let (log, answers, kill_on) = (seen.clone(), queue.clone(), kill_tag.clone());
    let procs = Arc::new(JobProcs::default());
    let pending = Arc::new(Pending::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    // Auto rollover on by default here (the tests below pin today's rollover); a test passes
    // `ANVIL_AUTO_ROLLOVER=false` in `pairs` to override.
    let mut all = vec![KEY, ("ANVIL_AUTO_ROLLOVER", "true")];
    all.extend_from_slice(pairs);
    let deps = Deps {
        settings: Arc::new(settings(tmp.path(), &all)),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(NoAccounts),
        rules: Arc::new(Rules::new(
            tmp.path().join("rules-data"),
            tmp.path().join("home"),
            false,
            rules,
            "",
        )),
        procs: procs.clone(),
        pending: pending.clone(),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        exe: tmp.path().join("saengharness.exe"),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: "http://127.0.0.1:8766/api/lounge".into(),
        spawn: Arc::new(move |spec, procs, _hooks| {
            log.lock().unwrap().push(Seen {
                args: spec.args.clone(),
                stdin: spec.stdin.clone().unwrap_or_default(),
                tag: spec.log_tag.clone(),
                env: spec.env.clone(),
            });
            if kill_on.lock().unwrap().as_deref() == Some(spec.log_tag.as_str()) {
                procs.children.set_job(JOB, 4242);
                let report = kill_jobs(procs, &[JOB.to_string()], vec![], |_| true);
                assert_eq!(report.killed.len(), 1, "{report:?}");
                return Ok(RunOutput {
                    code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                    end: RunEnd::Exited,
                });
            }
            answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| out(&ok("done"), ""))
        }),
        memory,
        inject: None,
        feed: None,
    };
    Rig {
        backends: Backends::new(deps).with_idle_retry_delay(retry_delay),
        seen,
        queue,
        kill_tag,
        sessions,
        procs,
        pending,
        accounts: e.accounts,
        _models_tmp: e.tmp,
        _tmp: tmp,
    }
}

impl Rig {
    fn push(&self, reply: Reply) {
        self.queue.lock().unwrap().push_back(reply);
    }
    fn kill_during(&self, tag: &str) {
        *self.kill_tag.lock().unwrap() = Some(tag.into());
    }
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    fn state_path(&self) -> PathBuf {
        self.sessions.dir(CID).join(HARNESS_STATE_FILE)
    }
    /// A resumable session (so the turn is not "fresh") with `prefix` tokens recorded.
    fn session_at(&self, prefix: Option<i64>) {
        let dir = self.sessions.prepare(CID).unwrap();
        std::fs::write(dir.join("main.json"), "{}").unwrap();
        save_state(
            &self.state_path(),
            &RolloverState {
                prefix_tokens: prefix,
                ..Default::default()
            },
        )
        .unwrap();
    }
    fn prefix(&self) -> Option<i64> {
        load_state(&self.state_path()).prefix_tokens
    }
    fn run(&self, prompt: &str) -> String {
        self.backends.run("anvil", prompt, CID, JOB)
    }
}

fn set_kind(r: &Rig, kind: bot::dispatch::TurnKind) {
    r.pending
        .write(&bot::session::pending::Marker {
            job_id: JOB.into(),
            channel_id: CID,
            backend: "anvil".into(),
            prompt: "hi".into(),
            message_id: None,
            connecting_message_id: None,
            output_file: String::new(),
            error_file: String::new(),
            pid: None,
            cli_image: None,
            started_at: 1.0,
            kind,
        })
        .unwrap();
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

// ── pure helpers ───────────────────────────────────────────────────────

#[test]
fn the_last_positive_usage_input_is_the_session_size() {
    let stderr = format!("{}noise\n{}{}", marker(9000), marker(5000), marker(0));
    assert_eq!(last_call_input(&stderr), Some(5000));
    assert_eq!(last_call_input("no markers"), None);
    assert_eq!(last_call_input(&marker(0)), None);
}

#[test]
fn the_handoff_summary_is_the_final_reply_without_think_blocks() {
    let stdout = [
        json!({"type": "tool_call", "toolName": "read_files"}).to_string(),
        ok("<think>plan</think>\n the summary "),
    ]
    .join("\n");
    assert_eq!(
        handoff_summary(&stdout, JOB).as_deref(),
        Some("the summary")
    );
    assert_eq!(handoff_summary(&err("boom"), JOB), None);
    assert_eq!(handoff_summary("", JOB), None);
}

// ── rollover ───────────────────────────────────────────────────────────

#[test]
fn over_the_threshold_a_handoff_seeds_a_forced_new_session() {
    let r = rig(&[], "");
    r.session_at(Some(430_000));
    r.sessions
        .append_transcript(CID, "anvil", "earlier ask", "earlier answer");
    r.push(out(&ok("the summary"), &marker(120_000)));
    r.push(out(&ok("REPLY"), ""));
    let reply = r.run("do the thing");
    let seen = r.seen();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].tag, ".handoff");
    assert_eq!(seen[0].stdin, handoff_prompt(16_000));
    assert!(!has(&seen[0].args, "--force-new"), "{:?}", seen[0].args);
    assert!(has(&seen[1].args, "--force-new"), "{:?}", seen[1].args);
    assert_eq!(seen[1].tag, "");
    let stdin = &seen[1].stdin;
    assert!(
        stdin.starts_with("[Session rollover — reason: session too large (tokens)]"),
        "{stdin}"
    );
    assert!(stdin.contains("the summary"), "{stdin}");
    assert!(stdin.ends_with("\n\n---\n\ndo the thing"), "{stdin}");
    assert!(
        !stdin.contains("earlier ask"),
        "summary, not the replay: {stdin}"
    );
    let notice = size_notice("tokens", "summary");
    assert_eq!(
        reply,
        format!("{notice}\n📦 ส่งต่อ: handoff 11 ตัวอักษร\n\nREPLY")
    );
    assert_eq!(r.prefix(), None);
}

/// Feedback theme 9 (L#53): on a rollover turn the owner's gate answer comes right after the
/// rules, before the handoff it depends on (the claude rollover does the same after its reread).
#[test]
fn a_rollover_turn_reads_the_gate_answer_before_the_handoff() {
    use bot::gate::{RESUME_END, RESUME_HEADER};
    let r = rig(&[], "be terse");
    r.session_at(Some(430_000));
    r.push(out(&ok("the summary"), ""));
    let gate = format!("{RESUME_HEADER}\nQuestion: Merge now?\nOwner answer: A\n{RESUME_END}");
    r.run(&format!("{gate}\n\nA"));
    let stdin = &r.seen()[1].stdin;
    let (gate_at, rules_at, summary_at) = (
        stdin.find(RESUME_HEADER).expect(stdin),
        stdin.find("### Project rules").expect(stdin),
        stdin.find("the summary").expect(stdin),
    );
    assert!(rules_at < gate_at && gate_at < summary_at, "{stdin}");
    assert!(stdin.ends_with("\n\n---\n\nA"), "{stdin}");
}

/// Owner 2026-11-16 (jobs 948a20f6 / 85c56495: two threads pinned to a 7-day-capped account
/// "died" on `continue`): a rollover due on a cc-api thread whose pinned account is at its cap
/// spawns nothing. The handoff would answer `cap_text` (no summary), the forced-new run would
/// fail the same way, and the transcript fallback would stand in for the real history. The turn
/// answers the cap text itself (the limit card reads it), the size and the saved session stay,
/// so the next turn after the owner's pick rolls over with a real handoff.
#[test]
fn a_rollover_on_a_capped_cc_account_spawns_nothing_and_answers_the_cap() {
    let r = cc_rig();
    r.session_at(Some(430_000));
    r.sessions.append_transcript(CID, "anvil", "ask", "answer");
    let reset_at = 1_795_031_999.0;
    r.accounts.caps.lock().unwrap().insert(
        CID,
        bot::claude::profile::CapHit {
            dir: "/h/.claude-2".into(),
            reset_at: Some(reset_at),
            window: "seven_day",
        },
    );
    let reply = r.run("continue");
    assert!(r.seen().is_empty(), "nothing spawned: {:?}", r.seen());
    assert!(
        bot::claude::session_limit::is_session_limit_error(&reply),
        "the limit card reads it: {reply}"
    );
    assert!(reply.contains(".claude-2"), "{reply}");
    assert_eq!(
        r.prefix(),
        Some(430_000),
        "the size stays for the next turn"
    );
    assert!(
        r.sessions.dir(CID).join("main.json").is_file(),
        "the saved session is kept"
    );
    // The account freed (the owner's card pick or the reset): the rollover runs as usual.
    r.accounts.caps.lock().unwrap().clear();
    r.push(out(&ok("the summary"), &marker(120_000)));
    r.push(out(&ok("REPLY"), ""));
    let reply = r.run("continue");
    let seen = r.seen();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].tag, ".handoff");
    assert!(has(&seen[1].args, "--force-new"));
    assert!(seen[1].stdin.contains("the summary"), "{}", seen[1].stdin);
    assert!(reply.ends_with("REPLY"), "{reply}");
}

/// The cap check is only for a rollover on the bot's own cc-api: a non-cc profile and a turn
/// under the threshold never ask the account layer.
#[test]
fn a_capped_account_does_not_stop_a_turn_under_the_threshold_or_another_provider() {
    let r = cc_rig();
    r.accounts.caps.lock().unwrap().insert(
        CID,
        bot::claude::profile::CapHit {
            dir: "/h/.claude-2".into(),
            reset_at: None,
            window: "seven_day",
        },
    );
    r.session_at(Some(1_000));
    r.push(out(&ok("REPLY"), ""));
    assert!(r.run("go").ends_with("REPLY"), "under the threshold: runs");
    assert_eq!(r.seen().len(), 1);
    // The same rollover on the deepseek profile: no cc account involved.
    let r = rig(&[], "");
    r.accounts.caps.lock().unwrap().insert(
        CID,
        bot::claude::profile::CapHit {
            dir: "/h/.claude-2".into(),
            reset_at: None,
            window: "seven_day",
        },
    );
    r.session_at(Some(430_000));
    r.push(out(&ok("sum"), ""));
    r.push(out(&ok("REPLY"), ""));
    assert!(r.run("go").ends_with("REPLY"));
    assert_eq!(r.seen().len(), 2, "handoff + forced new");
}

#[test]
fn under_the_threshold_the_turn_runs_once() {
    let r = rig(&[], "");
    r.session_at(Some(90_000));
    r.push(out(&ok("REPLY"), ""));
    assert_eq!(r.run("do the thing"), "REPLY");
    let seen = r.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].stdin, "do the thing");
    assert!(!has(&seen[0].args, "--force-new"));
}

#[test]
fn the_threshold_is_the_harness_rollover_tokens_setting() {
    let r = rig(&[("ANVIL_ROLLOVER_TOKENS", "1000")], "");
    r.session_at(Some(5000));
    r.push(out(&ok("sum"), ""));
    r.push(out(&ok("REPLY"), ""));
    r.run("go");
    assert_eq!(r.seen().len(), 2);
}

/// Owner 2026-11-03: `rollover_tokens = 0` (the default) = 80% of the profile's
/// `context_tokens`, so a 256000 window rolls over at 205000, before the old 400000 could ever
/// be reached.
#[test]
fn the_default_threshold_is_80_percent_of_the_profile_window() {
    let roll = |prefix: i64| {
        let r = rig(&[], "");
        let config = r._tmp.path().join("config.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{text}context_tokens = 256000\n")).unwrap();
        r.session_at(Some(prefix));
        r.run("go");
        r.seen().len()
    };
    assert_eq!(roll(206_000), 2, "handoff + turn");
    assert_eq!(roll(204_000), 1);
    assert_eq!(
        bot::harness::rollover_threshold(0, None),
        320_000,
        "no context_tokens = the harness default 400000"
    );
    assert_eq!(bot::harness::rollover_threshold(1000, Some(256_000)), 1000);
    assert_eq!(bot::harness::rollover_threshold(-1, Some(256_000)), -1);
}

#[test]
fn the_last_usage_marker_is_saved_as_the_next_prefix() {
    let r = rig(&[], "");
    r.session_at(None);
    r.push(out(
        &ok("REPLY"),
        &format!("{}{}", marker(9000), marker(5000)),
    ));
    r.run("go");
    assert_eq!(r.prefix(), Some(5000));
}

#[test]
fn harnessnew_skips_the_handoff_and_resets_the_size() {
    let r = rig(&[], "");
    r.session_at(Some(430_000));
    assert!(r.sessions.arm_force_new(CID));
    r.push(out(&ok("REPLY"), ""));
    assert_eq!(r.run("go"), "REPLY");
    let seen = r.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(has(&seen[0].args, "--force-new"));
    assert_eq!(r.prefix(), None);
    r.run("again");
    assert!(!has(&r.seen()[1].args, "--force-new"));
}

#[test]
fn a_rollover_resends_the_rules_then_the_repo_rules_before_the_seed() {
    let r = rig(&[], "be terse");
    let repo = tempfile::tempdir().unwrap();
    // The harness system prompt fences AGENTS.md: only CLAUDE.md is inlined (feedback theme 8).
    std::fs::write(repo.path().join("AGENTS.md"), "agents rule").unwrap();
    std::fs::write(repo.path().join("CLAUDE.md"), "claude rule").unwrap();
    r.session_at(Some(430_000));
    r.sessions
        .save_pending_repo(CID, &repo.path().display().to_string());
    r.push(out(&ok("sum"), ""));
    r.run("go");
    let stdin = &r.seen()[1].stdin;
    let rules = stdin.find("### Project rules\n\n").expect(stdin);
    assert!(stdin[rules..].contains("be terse"), "{stdin}");
    let directive = stdin.find(&repo.path().display().to_string()).expect(stdin);
    let seed = stdin.find("[Session rollover").expect(stdin);
    assert!(rules < directive && directive < seed, "{stdin}");
    let claude = stdin.find("### CLAUDE.md\n\nclaude rule").expect(stdin);
    assert!(directive < claude && claude < seed, "{stdin}");
    assert!(!stdin.contains("agents rule"), "{stdin}");

    // A CLAUDE.md that is a copy of AGENTS.md is not inlined either.
    std::fs::write(repo.path().join("CLAUDE.md"), "agents rule\n").unwrap();
    r.session_at(Some(430_000));
    r.push(out(&ok("sum"), ""));
    r.run("go");
    let stdin = &r.seen()[3].stdin;
    assert!(!stdin.contains("agents rule"), "{stdin}");
    assert!(!stdin.contains("### CLAUDE.md"), "{stdin}");
}

/// The goal / gates / preferences block (feedback theme 8, +L#54): a resumed Anvil session that
/// got it in full gets the one-line stub while it is unchanged; a change, a fresh session, a
/// compaction or a cold session (cache-expiry gap) sends it whole again.
#[test]
fn a_resumed_session_gets_the_unchanged_inject_block_as_a_stub() {
    use bot::claude::run::INJECT_UNCHANGED_STUB;
    let mut r = rig(&[], "");
    let db = r._tmp.path().join("bot.db");
    let goals = Arc::new(bot::goal::Goals::open(&db, bot::goal::LOOP_CAP_DEFAULT).unwrap());
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&db, &[bot::MIGRATIONS]).unwrap(),
    ));
    r.backends = r
        .backends
        .with_goals(Some(goals.clone()))
        .with_gates(gates.clone());
    let repo = r._tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    r.sessions.save_pending_repo(CID, &repo.to_string_lossy());
    let key = bot::memory_ui::project_of(Some(&repo.to_string_lossy())).unwrap();
    goals
        .propose(&key, "Ship it", &["tests pass".into()], "", None)
        .unwrap();
    let block = || goals.turn_blocks(Some(&key), CID, Some(&gates), None);
    assert!(block().contains(bot::gate::GATE_CONTRACT), "{}", block());
    // Design prompt-injections step 2: only the contracts part is stubbed; the goal / gates
    // state goes every turn.
    let state = || goals.turn_parts(Some(&key), CID, Some(&gates), None).0;
    let stubbed = |text: &str| format!("{text}\n\n{}\n\n{INJECT_UNCHANGED_STUB}", state());
    let turn = |r: &Rig, text: &str| {
        r.run(&format!("{text}\n\n{}", block()));
        r.seen().last().unwrap().stdin.clone()
    };
    // No saved session yet: fresh, sent whole, hash recorded after the run.
    assert!(turn(&r, "one").contains(&block()));
    r.session_at(None);
    let full = turn(&r, "two");
    assert!(full.contains(&block()), "state reset: whole again");
    assert_eq!(turn(&r, "three"), stubbed("three"));
    // A new gate changes the state only: sent with it, the unchanged contracts stay stubbed.
    gates.open(&key, CID, "Merge?", &[], "", "").unwrap();
    assert_eq!(turn(&r, "four"), stubbed("four"));
    assert!(state().contains("Merge?"), "{}", state());
    assert_eq!(turn(&r, "five"), stubbed("five"));
    // A compaction during the turn: the next turn gets it whole.
    r.push(out(&ok("done"), &compaction_line()));
    assert!(turn(&r, "six").ends_with(INJECT_UNCHANGED_STUB));
    assert!(
        turn(&r, "seven").contains(&block()),
        "compacted: whole again"
    );
    // A session idle past the cache-expiry gap may be compacted first: whole.
    let main = r.sessions.dir(CID).join("main.json");
    let old = std::time::SystemTime::now() - Duration::from_secs(31 * 60);
    std::fs::File::options()
        .write(true)
        .open(&main)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert!(turn(&r, "eight").contains(&block()), "cold: whole");
}

fn compaction_line() -> String {
    r#"[2026-11-24T08:48:46.364Z] [harness:info] Context compaction completed {"axiomEvent":"context_compaction_completed","trigger_reason":"context_limit","context_token_count":9000,"max_context_length":100000}"#.to_string()
}

#[test]
fn a_failed_handoff_seeds_from_the_transcript() {
    let r = rig(&[], "");
    r.session_at(Some(430_000));
    r.sessions.append_transcript(CID, "anvil", "ask", "answer");
    r.push(Err(RunError::Other("boom".into())));
    r.push(out(&ok("REPLY"), ""));
    let reply = r.run("go");
    assert!(
        reply.starts_with(&size_notice("tokens", "transcript")),
        "{reply}"
    );
    assert!(has(&r.seen()[1].args, "--force-new"));
}

/// A forced-new run that fails keeps the old size: the next turn rolls over again instead of
/// resuming the oversized session with no size on record (review M5.12s).
#[test]
fn a_failed_forced_new_run_keeps_the_size_so_the_next_turn_rolls_over_again() {
    let r = rig(&[], "");
    r.session_at(Some(430_000));
    r.push(out(&ok("sum"), ""));
    r.push(Err(RunError::Other("boom".into())));
    r.run("go");
    assert_eq!(r.prefix(), Some(430_000));
    r.push(out(&ok("sum"), ""));
    r.push(out(&ok("REPLY"), ""));
    r.run("again");
    let seen = r.seen();
    assert_eq!(seen.len(), 4, "{seen:?}");
    assert_eq!(seen[2].tag, ".handoff");
    assert!(has(&seen[3].args, "--force-new"), "{:?}", seen[3].args);
}

#[test]
fn a_failed_harnessnew_run_keeps_the_size() {
    let r = rig(&[], "");
    r.session_at(Some(430_000));
    assert!(r.sessions.arm_force_new(CID));
    r.push(Err(RunError::Other("boom".into())));
    r.run("go");
    assert_eq!(r.prefix(), Some(430_000));
}

/// The "no profile" refusal spawns nothing, so an armed `!harnessnew` waits for the next turn.
#[test]
fn a_no_profile_refusal_keeps_the_force_new_marker() {
    let r = rig(&[], "");
    std::fs::write(r._tmp.path().join("config.toml"), "").unwrap();
    assert!(r.sessions.arm_force_new(CID));
    let reply = r.run("go");
    assert!(reply.starts_with("❌ ยังไม่มี profile"), "{reply}");
    assert!(r.seen().is_empty());
    assert!(
        r.sessions.consume_force_new(CID),
        "marker lost by a refused turn"
    );
}

// ── idle retry ─────────────────────────────────────────────────────────

#[test]
fn an_idle_timeout_retries_once_on_the_same_session() {
    let r = rig(&[], "");
    assert!(r.sessions.arm_force_new(CID));
    r.push(out(&err(TIMEOUT_MSG), &marker(4000)));
    r.push(out(&ok("finished"), &marker(6000)));
    let reply = r.run("do the task");
    let seen = r.seen();
    assert_eq!(seen.len(), 2);
    assert!(has(&seen[0].args, "--force-new"));
    assert!(!has(&seen[1].args, "--force-new"));
    assert_eq!(seen[1].stdin, IDLE_RETRY_PROMPT);
    assert_eq!(reply, format!("{}\n\nfinished", idle_retry_notice()));
    assert!(TIMEOUT_MSG.contains(IDLE_TIMEOUT_MARK));
    assert_eq!(r.prefix(), Some(6000));
}

/// Only the run the bot will retry carries `SAENGHARNESS_BOT_IDLE_RETRY=1` (its idle trip logs WARN);
/// the retry itself, which nothing retries, does not (its trip stays an ERROR alert).
#[test]
fn only_the_retried_run_carries_the_idle_retry_env() {
    let r = rig(&[], "");
    r.push(out(&err(TIMEOUT_MSG), ""));
    r.push(out(&ok("finished"), ""));
    r.run("go");
    let seen = r.seen();
    assert_eq!(
        seen[0].env(common::llm::GuardLimits::BOT_IDLE_RETRY_ENV),
        Some("1")
    );
    assert_eq!(
        seen[1].env(common::llm::GuardLimits::BOT_IDLE_RETRY_ENV),
        None
    );
}

#[test]
fn a_second_timeout_is_not_retried_again() {
    let r = rig(&[], "");
    r.push(out(&err(TIMEOUT_MSG), ""));
    r.push(out(&err(TIMEOUT_MSG), ""));
    let reply = r.run("go");
    assert_eq!(r.seen().len(), 2);
    assert!(
        reply.starts_with("⚠️ Anvil error: Connection timed out"),
        "{reply}"
    );
    assert!(reply.contains(idle_retry_notice()), "{reply}");
}

#[test]
fn other_errors_are_not_retried() {
    let r = rig(&[], "");
    r.push(out(&err("rate limited"), ""));
    assert_eq!(r.run("go"), "⚠️ Anvil error: rate limited");
    assert_eq!(r.seen().len(), 1);
}

#[test]
fn a_failed_retry_run_is_reported_with_the_log_pointer() {
    let r = rig(&[], "");
    r.push(out(&err(TIMEOUT_MSG), ""));
    r.push(Err(RunError::Other("boom".into())));
    let reply = r.run("go");
    assert!(
        reply.starts_with("⚠️ connection ค้าง — retry ล้มเหลว\n"),
        "{reply}"
    );
    assert!(reply.contains("boom"), "{reply}");
    assert!(reply.contains("ลองส่งข้อความใหม่อีกครั้ง"), "{reply}");
    assert!(
        reply.contains(&format!("saengharness diag job {JOB}")),
        "{reply}"
    );
}

#[test]
fn a_spawn_error_is_not_retried() {
    let r = rig(&[], "");
    r.push(Err(RunError::Other(TIMEOUT_MSG.into())));
    r.run("go");
    assert_eq!(r.seen().len(), 1);
}

// ── ask-back ───────────────────────────────────────────────────────────

#[test]
fn ask_user_events_are_stashed_once_for_the_ask_card() {
    let r = rig(&[], "");
    let ask = json!({"type": "ask_user", "questions": [{"question": "Which?", "options": [{"label": "A"}]}]});
    let stdout = [ask.to_string(), ok("pick one")].join("\n");
    r.push(out(&stdout, ""));
    let reply = r.run("go");
    assert!(reply.contains("Which?"), "{reply}");
    assert_eq!(r.backends.take_asks(CID), vec![ask]);
    assert!(r.backends.take_asks(CID).is_empty());
    r.run("plain");
    assert!(r.backends.take_asks(CID).is_empty());
}

/// The turn env names the session's bsk request file; a request the turn left there is taken
/// once as the reason, and the file is gone (docs/browser.md#install).
#[test]
fn a_bsk_install_request_file_is_stashed_once() {
    let r = rig(&[], "");
    let dir = r.sessions.prepare(CID).unwrap();
    let request = dir.join(bot::bsk_setup::REQUEST_FILE);
    std::fs::write(&request, r#"{"reason":"need bsk"}"#).unwrap();
    r.push(out(&ok("asked"), ""));
    r.run("go");
    let path = r.seen()[0]
        .env(bot::bsk_setup::REQUEST_ENV)
        .map(str::to_owned);
    assert_eq!(path.as_deref(), Some(request.to_string_lossy().as_ref()));
    assert_eq!(
        r.backends.take_bsk_request(CID),
        Some(("need bsk".to_owned(), String::new()))
    );
    assert_eq!(r.backends.take_bsk_request(CID), None);
    assert!(!request.exists());
    r.push(out(&ok("plain"), ""));
    r.run("again");
    assert_eq!(r.backends.take_bsk_request(CID), None);
}

#[test]
fn a_suggest_followups_block_in_the_reply_is_stashed_as_chips() {
    let r = rig(&[], "");
    let block = json!({"followups": [{"prompt": "Add tests", "label": " Tests "}, {"label": "no prompt"}, {"prompt": "Ship it"}]});
    let reply = format!(
        "done
<suggest_followups>{block}</suggest_followups>"
    );
    r.push(out(&ok(&reply), ""));
    assert_eq!(r.run("go"), "done");
    let chips: Vec<(String, String)> = r
        .backends
        .take_followups(CID)
        .into_iter()
        .map(|c| (c.prompt, c.label))
        .collect();
    assert_eq!(
        chips,
        [
            ("Add tests".to_string(), "Tests".to_string()),
            ("Ship it".to_string(), "Ship it".to_string())
        ]
    );
    assert!(r.backends.take_followups(CID).is_empty());
}

#[test]
fn send_file_events_are_stashed_for_upload() {
    let r = rig(&[], "");
    let sent = |path: &str, caption: &str| {
        json!({"type": "send_file", "path": path, "caption": caption, "bytes": 12}).to_string()
    };
    let stdout = [
        sent("C:/w/report.md", "weekly"),
        json!({"type": "send_file", "path": "C:/w/no-bytes.md"}).to_string(),
        sent("C:/w/report.md", "again"),
        ok("sent"),
    ]
    .join(
        "
",
    );
    r.push(out(&stdout, ""));
    assert_eq!(r.run("go"), "sent");
    assert_eq!(
        r.backends.take_sent_files(CID),
        vec![("C:/w/report.md".to_string(), "weekly".to_string())]
    );
    assert!(r.backends.take_sent_files(CID).is_empty());
    let many: Vec<String> = (0..12).map(|i| sent(&format!("C:/f{i}"), "")).collect();
    assert_eq!(
        bot::harness::sent_files(&many.join(
            "
"
        ))
        .len(),
        bot::harness::MAX_SENT_FILES
    );
}

// ── owner kill (M5.11) ─────────────────────────────────────────────────

#[test]
fn an_owner_kill_during_the_handoff_spawns_nothing_more_and_keeps_the_size() {
    let r = rig(&[], "");
    r.session_at(Some(430_000));
    r.kill_during(".handoff");
    let reply = r.run("do the thing");
    let seen = r.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(reply, owner_killed_result());
    // No seed: the next turn still sees the big session and retries the rollover.
    assert_eq!(r.prefix(), Some(430_000));
}

#[test]
fn an_owner_kill_of_the_main_run_is_not_retried() {
    let r = rig(&[], "");
    r.session_at(Some(1_000));
    r.kill_during("");
    let reply = r.run("do the thing");
    assert_eq!(r.seen().len(), 1);
    assert_eq!(reply, owner_killed_result());
}

/// `!kill` while the idle retry waits: no pid is registered then, yet the kill must land, wake
/// the wait and stop the retry (review M5.12s).
#[test]
fn an_owner_kill_during_the_idle_retry_wait_spawns_no_retry() {
    let r = rig_full(&[], "", None, Duration::from_secs(8));
    r.push(out(&err(TIMEOUT_MSG), &marker(4000)));
    let killer = {
        let procs = r.procs.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let report = kill_jobs(&procs, &[JOB.to_string()], vec![], |_| true);
                if !report.killed.is_empty() || Instant::now() >= deadline {
                    return report;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    };
    let started = Instant::now();
    let reply = r.run("go");
    let report = killer.join().unwrap();
    assert_eq!(reply, owner_killed_result(), "{report:?}");
    assert_eq!(report.killed, vec![retry_wait_label(JOB)]);
    assert_eq!(r.seen().len(), 1, "no retry spawned");
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "the wait was not woken"
    );
    // The main run did finish: its size counts.
    assert_eq!(r.prefix(), Some(4000));
}

#[test]
fn an_owner_kill_of_the_idle_retry_run_arms_nothing_and_says_killed() {
    let r = rig(&[], "");
    r.push(out(&err(TIMEOUT_MSG), ""));
    r.kill_during(".retry");
    let reply = r.run("go");
    assert_eq!(r.seen().len(), 2);
    assert_eq!(reply, owner_killed_result());
    assert!(
        !r.sessions.consume_force_new(CID),
        "a killed retry is no degenerate reply"
    );
}

// ── rule hook env ──────────────────────────────────────────────────────

#[test]
fn the_rule_hook_context_reaches_the_harness_env_unless_the_check_is_off() {
    let r = rig(&[], "");
    let dir = r.sessions.prepare(CID).unwrap();
    let ctx = common::rule_hook::write_context(&dir, "แก้ bug", None).unwrap();
    r.run("hi");
    let seen = r.seen();
    assert_eq!(
        seen[0].env(common::rule_hook::ENV),
        Some(ctx.to_string_lossy().as_ref())
    );

    let off = rig(&[("SAENGHARNESS_RULE_CHECK", "false")], "");
    let dir = off.sessions.prepare(CID).unwrap();
    common::rule_hook::write_context(&dir, "แก้ bug", None).unwrap();
    off.run("hi");
    assert_eq!(off.seen()[0].env(common::rule_hook::ENV), None);

    // No context file written: no env (the hook never installs).
    let none = rig(&[], "");
    none.run("hi");
    assert_eq!(none.seen()[0].env(common::rule_hook::ENV), None);
}

#[test]
fn the_read_gate_context_reaches_the_harness_env_only_with_a_repo_and_the_setting_on() {
    let repo = tempfile::tempdir().unwrap();
    let r = rig(&[("MEMORY_READ_GATE", "true")], "");
    r.sessions
        .save_pending_repo(CID, &repo.path().to_string_lossy());
    r.run("hi");
    let dir = r.sessions.prepare(CID).unwrap();
    let ctx = dir.join(bot::read_gate::CONTEXT_NAME);
    assert_eq!(
        r.seen()[0].env(bot::read_gate::HARNESS_ENV),
        Some(ctx.to_string_lossy().as_ref())
    );
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ctx).unwrap()).unwrap();
    assert_eq!(written["repo_root"], repo.path().to_string_lossy().as_ref());

    // The default is off (owner 2026-11-16, file guards off): a repo alone gets no gate — even
    // when this process inherited a host thread's context (a test or a bot started from a
    // Saengharness session): `cli_env` drops `TURN_ENV_VARS` from the inherited env.
    let off = rig(&[], "");
    off.sessions
        .save_pending_repo(CID, &repo.path().to_string_lossy());
    off.run("hi");
    assert_eq!(off.seen()[0].env(bot::read_gate::HARNESS_ENV), None);
    assert_eq!(off.seen()[0].env(common::rule_hook::ENV), None);

    // No granted repo: nothing to gate, no env, even when on.
    let none = rig(&[("MEMORY_READ_GATE", "true")], "");
    none.run("hi");
    assert_eq!(none.seen()[0].env(bot::read_gate::HARNESS_ENV), None);
}

#[test]
fn the_subagent_env_reaches_the_harness_env() {
    let r = rig(&[("AGY_SUBAGENT_TIMEOUT_S", "45")], "");
    r.run("hi");
    let dir = r.sessions.prepare(CID).unwrap();
    let seen = &r.seen()[0];
    assert_eq!(
        seen.env(bot::mcp_subagent::SESSION_DIR_ENV),
        Some(dir.to_string_lossy().as_ref())
    );
    assert_eq!(seen.env("AGY_SUBAGENT_TIMEOUT_S"), Some("45"));
    assert!(seen.env("AGY_COMMAND").is_some_and(|c| !c.is_empty()));
}

/// The in-process `memory` tool's env: the bot DB, the thread's project and the resolved
/// approval switch (`MemoryUi::approval`, not the stored setting). No memory UI, no env.
#[test]
fn the_memory_tool_env_reaches_the_harness_env() {
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("saengharness.db");
    let ui = Arc::new(
        bot::memory_ui::MemoryUi::open(&db, memory::curated::CuratedSettings::default()).unwrap(),
    );
    ui.command(None, "approval on");
    let r = rig_with(&[], "", Some(ui));
    r.run("hi");
    let seen = &r.seen()[0];
    assert_eq!(
        seen.env(bot::memory_tool::DB_ENV),
        Some(db.to_string_lossy().as_ref())
    );
    assert_eq!(seen.env(bot::memory_tool::APPROVAL_ENV), Some("1"));
    assert_eq!(seen.env(bot::memory_tool::PROJECT_ENV), Some(""));

    // No memory UI: none of the host's inherited `SAENGHARNESS_MEMORY_*` either (`cli_env` drops
    // the prefix; a test or bot started from a Saengharness-hosted session carries them).
    let none = rig(&[], "");
    none.run("hi");
    assert_eq!(none.seen()[0].env(bot::memory_tool::DB_ENV), None);
    assert_eq!(none.seen()[0].env(bot::memory_tool::APPROVAL_ENV), None);
}

/// `!compact` (owner 2026-11-23): `Backends::compact_session` spawns `saengharness harness compact`
/// on the thread's session (no prompt, no model call), answers the before/after counts and
/// clears the stored size so the next turn does not roll over on the pre-compaction number.
/// No session = nothing spawned; a failed or garbled run = the error, size kept.
#[test]
fn compact_session_spawns_harness_compact_and_reports_the_counts() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&[], "");
    let none = r.backends.compact_session(CID);
    assert!(none.contains("no Anvil session"), "{none}");
    assert!(r.seen().is_empty(), "no session = no spawn");

    r.session_at(Some(430_000));
    let line = json!({"type": "compact_result", "status": "compacted", "tokens_before": 52000,
        "tokens_after": 9100, "messages_before": 60, "messages_after": 13});
    r.push(out(&format!("{line}\n"), ""));
    let reply = r.backends.compact_session(CID);
    assert!(
        reply.contains("52,000") && reply.contains("9,100"),
        "{reply}"
    );
    assert!(reply.contains("60") && reply.contains("13"), "{reply}");
    let seen = r.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(&seen[0].args[..2], ["harness", "compact"]);
    assert!(has(&seen[0].args, "--session-dir"), "{:?}", seen[0].args);
    let id = seen[0]
        .args
        .iter()
        .position(|a| a == "--session-id")
        .unwrap();
    assert_eq!(seen[0].args[id + 1], "main");
    assert!(seen[0].stdin.is_empty(), "no prompt");
    assert!(
        !seen[0]
            .env
            .iter()
            .any(|(k, _)| k == "SAENGHARNESS_LLM_API_KEY"),
        "the compactor gets no key"
    );
    assert_eq!(r.prefix(), None, "stale size cleared");

    r.session_at(Some(1000));
    let same = json!({"type": "compact_result", "status": "unchanged", "tokens_before": 800,
        "tokens_after": 800, "messages_before": 2, "messages_after": 2});
    r.push(out(&format!("{same}\n"), ""));
    let reply = r.backends.compact_session(CID);
    assert!(
        reply.contains("already small") && reply.contains("800"),
        "{reply}"
    );
    assert_eq!(r.prefix(), Some(1000), "nothing compacted, size kept");

    r.push(Ok(RunOutput {
        code: Some(3),
        stdout: String::new(),
        stderr: "error: Session file x is corrupted (invalid JSON)".into(),
        end: RunEnd::Exited,
    }));
    let reply = r.backends.compact_session(CID);
    assert!(
        reply.starts_with('❌') && reply.contains("corrupted"),
        "{reply}"
    );
    r.push(Err(RunError::Other("spawn boom".into())));
    let reply = r.backends.compact_session(CID);
    assert!(
        reply.starts_with('❌') && reply.contains("spawn boom"),
        "{reply}"
    );
    r.push(out("not json\n", ""));
    let reply = r.backends.compact_session(CID);
    assert!(reply.starts_with('❌'), "{reply}");
    assert_eq!(r.prefix(), Some(1000));
}

// ── manual compact (docs/designs/manual-compact.md) ────────────────────

const AUTO_OFF: (&str, &str) = ("ANVIL_AUTO_ROLLOVER", "false");

#[test]
fn auto_off_an_owner_turn_over_the_threshold_spawns_no_handoff() {
    let r = rig(&[AUTO_OFF], "");
    r.session_at(Some(430_000));
    set_kind(&r, bot::dispatch::TurnKind::Owner);
    r.push(out(&ok("REPLY"), ""));
    assert_eq!(r.run("go"), "REPLY");
    let seen = r.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(!has(&seen[0].args, "--force-new"));
}

#[test]
fn auto_off_a_loop_turn_still_rolls_over() {
    let r = rig(&[AUTO_OFF], "");
    r.session_at(Some(430_000));
    set_kind(&r, bot::dispatch::TurnKind::GoalLoop);
    r.run("go");
    let seen = r.seen();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].tag, ".handoff");
    assert!(has(&seen[1].args, "--force-new"));
}

#[test]
fn auto_off_the_hard_ceiling_rolls_over_an_owner_turn() {
    let r = rig(&[AUTO_OFF], "");
    r.session_at(Some(700_000));
    r.run("go");
    let seen = r.seen();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].tag, ".handoff");
}

#[test]
fn an_armed_offer_runs_the_deterministic_compact_then_the_prompt_and_clears_the_state() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&[AUTO_OFF], "");
    r.session_at(Some(1_000));
    let dir = r.sessions.dir(CID);
    assert!(bot::compact_offer::save(
        &dir,
        &bot::compact_offer::OfferState {
            armed: true,
            last_offered: Some(1_000),
        }
    ));
    let line = json!({"type": "compact_result", "status": "compacted", "tokens_before": 52000,
        "tokens_after": 9100, "messages_before": 60, "messages_after": 13});
    r.push(out(&format!("{line}\n"), ""));
    r.push(out(&ok("REPLY"), ""));
    let reply = r.run("go");
    let seen = r.seen();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(&seen[0].args[..2], ["harness", "compact"]);
    assert_eq!(seen[1].stdin, "go");
    assert!(
        reply.contains("52,000") && reply.ends_with("REPLY"),
        "{reply}"
    );
    assert_eq!(
        bot::compact_offer::load(&dir),
        bot::compact_offer::OfferState::default()
    );
}

#[test]
fn a_failed_armed_compact_still_runs_the_prompt_and_clears_the_state() {
    let r = rig(&[AUTO_OFF], "");
    r.session_at(Some(1_000));
    let dir = r.sessions.dir(CID);
    bot::compact_offer::save(
        &dir,
        &bot::compact_offer::OfferState {
            armed: true,
            last_offered: None,
        },
    );
    r.push(Err(RunError::Other("boom".into())));
    r.push(out(&ok("REPLY"), ""));
    let reply = r.run("go");
    assert_eq!(r.seen().len(), 2);
    assert!(
        reply.contains("boom") && reply.ends_with("REPLY"),
        "{reply}"
    );
    assert!(!bot::compact_offer::load(&dir).armed);
}
