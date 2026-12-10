//! Live smokes S5.2 + S5.3 (docs/smoke-checks.md, docs/runner.md Harness turn): real
//! DeepSeek turns through `Backends::run` with the real spawn (this build's
//! `saengharness harness run`).
//! - S5.2: `!harnessnew`'s marker (`SessionStore::arm_force_new`, what `Jobs::arm_force_new`
//!   calls) makes the next turn `--force-new`: the code word of the earlier turn is gone.
//! - S5.3: `HARNESS_ROLLOVER_TOKENS=1000`; the second turn rolls over: a `.handoff` run, then a
//!   seeded `--force-new` run that still knows the code word; the reply leads with the notice.
//! - S10.17: `CLAUDE_HANDOFF_MAX_CHARS=1000` + `CLAUDE_SEED_MAX_CHARS=1500` on a rollover: the
//!   handoff stdin asks for 1000 chars, the seeded stdin stays near the 1500 cap, word kept.
//! - S5.35: the forced-new run of a rollover fails (spawn error injected once): the stored size is
//!   kept, so the next turn rolls over again and still carries the code word.
//! - S5.36: a turn refused for no profile (empty `config.toml`) keeps the `!harnessnew` marker;
//!   the next harness turn (profile back) is `--force-new` and forgot the code word.
//! - S5.37: a real idle timeout: `harness:openai` against a local OpenAI-compatible server that
//!   sends SSE headers then stalls, `LLM_IDLE_TIMEOUT_SECONDS=2` in the child env; the harness
//!   idle guard ends the run with the idle text, the bot enters its 15 s idle-retry wait (no
//!   pid); `kill_jobs_async` there wakes the wait: owner-kill result, label `(retry wait)`, no
//!   retry spawn. Kills nothing (no process runs during the wait).
//! - S11.146: owner 2026-11-07 (job 7f9ca663): turn 1 = a new thread's folded rules + the repo
//!   instruction + language anchor, turn 2 = the code word + a marker block; the transcript keeps
//!   only `REMEMBER`; the rollover's seeded stdin carries no folded rules and no "wait for
//!   instructions" order, and the reply still names the code word.
//! - S11.147: owner 2026-11-07: turn 1 sets a task and says "wait"; turn 2 = `continue` rolls
//!   over; the handoff stdin asks for `## Latest owner instruction`, the seeded stdin carries it,
//!   and the new session does the task (the file holds the code word) instead of waiting.
//! - S5.39: same stalling server, first request only: the idle retry fires after 15 s, resumes
//!   the same session with `IDLE_RETRY_PROMPT`, and the reply leads with `idle_retry_notice`.
//! - S11.186: in that S5.39 run, only the first spawn carries `SAENGHARNESS_BOT_IDLE_RETRY=1`; its
//!   harness stderr has the give-up as `[harness:warn]` "a timeout recovery is never retried
//!   in-process" and no `[harness:error]` line (2026-11-17 webhook: an ERROR alert for a turn the
//!   bot recovered, worded "repeated stream recoveries" at `streak: 0`).
//! - S11.260 (z.ai GLM): feedback themes 8 + 9 in one real repo-bound thread, real goal + gate store:
//!   turn 1 sends the goal/gate block whole, turn 2 (resumed) gets `INJECT_UNCHANGED_STUB` and
//!   still names the goal's code word (the session kept the block); turn 3 is the owner's gate
//!   answer and rolls over: the handoff stdin asks for `## Shell snippets`, the seeded stdin has
//!   the `[Gate resolved …]` block before the handoff summary, no replayed transcript and no
//!   inlined `AGENTS.md` (the system prompt has it), and the reply names the answer.
//!
//! Each reply is posted to the Discord test channel through `send_job_result`, read back and
//! deleted. Unverified: the `!harnessnew` command typed in a real client (unit-tested in
//! `crates/bot/tests/commands.rs`). Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`) and
//! `.dev/config.toml` with `DISCORD_BOT_TOKEN` + the test channel; refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_harness_rollover:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::claude::rollover::{HARNESS_STATE_FILE, load_state};
use bot::claude::run::size_notice;
use bot::harness::{IDLE_RETRY_PROMPT, IDLE_TIMEOUT_MARK, idle_retry_notice};
use bot::job_phase::JobPhases;
use bot::kill_job::{JobProcs, kill_jobs_async, owner_killed_result, retry_wait_label};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight, send_job_result};
use bot::runner::{RunError, run_cli};
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use common::config::keys::{self, StrKey};
use common::redact::SharedRedactor;
use twilight_model::id::Id;

pub(crate) const CID: u64 = 5203;
const KEY: StrKey = crate::dev_keys::DEEPSEEK;
const WORD: &str = "ORCHID-42";
const REMEMBER: &str = "Remember this code word for later: ORCHID-42. Reply with OK only.";
const RECALL: &str = "What code word did I tell you earlier in this conversation? Reply with \
    the code word only, or exactly UNKNOWN if you were never told one. Do not use tools.";

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

/// One recorded spawn: (args, log tag).
type Spawned = Arc<Mutex<Vec<(Vec<String>, String)>>>;
/// Each spawn's stdin, in spawn order.
type Stdins = Arc<Mutex<Vec<String>>>;
/// Each finished spawn's `(SAENGHARNESS_BOT_IDLE_RETRY value, harness stderr)`, in spawn order.
type Runs = Arc<Mutex<Vec<(Option<String>, String)>>>;
/// Each spawn's `SAENGHARNESS_UNLOCKED_TOOLS` value (`None` = unset), in spawn order.
type Unlocked = Arc<Mutex<Vec<Option<String>>>>;

pub(crate) struct Rig {
    pub(crate) backends: Backends,
    pub(crate) sessions: Arc<SessionStore>,
    spawned: Spawned,
    stdins: Stdins,
    runs: Runs,
    unlocked: Unlocked,
    procs: Arc<JobProcs>,
    /// Set: the next `--force-new` spawn fails before starting (then clears).
    fail_forced_new: Arc<AtomicBool>,
    pub(crate) dev: config::Settings,
    _tmp: tempfile::TempDir,
    _models_tmp: crate::scratch::Scratch,
}

fn dev_settings() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
}

fn rig(extra: &[(&str, &str)]) -> Rig {
    rig_with(extra, &[])
}

/// `child_env`: added to every spawned harness's env. Turns run z.ai GLM
/// ([`crate::dev_keys::pin_live`]; the `.dev` DeepSeek balance ran out 2026-11-24) unless `extra`
/// pins `ANVIL_DEFAULT_PROFILE`.
pub(crate) fn rig_with(extra: &[(&str, &str)], child_env: &[(&str, &str)]) -> Rig {
    let dev = dev_settings();
    let key = crate::dev_keys::deepseek_key();
    assert!(
        !key.trim().is_empty(),
        "{KEY} missing in env and .dev/config.toml"
    );
    let tmp = tempfile::tempdir().unwrap();
    let mut map: HashMap<String, String> = [(KEY.to_string(), key.clone())].into();
    map.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    // M10.4b: turns run a profile; seed it from the old keys like boot does (boot always has
    // a config.toml; the temp dir has none yet).
    crate::dev_keys::write_flat(settings.config_file(), &key);
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    // Turns run z.ai unless the caller pins its own profile (a local stub provider).
    if !extra
        .iter()
        .any(|(k, _)| *k == keys::ANVIL_DEFAULT_PROFILE.name)
    {
        crate::dev_keys::pin_live(settings.config_file());
    }
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    let spawned: Spawned = Arc::default();
    let log = spawned.clone();
    let stdins: Stdins = Arc::default();
    let stdin_log = stdins.clone();
    let runs: Runs = Arc::default();
    let run_log = runs.clone();
    let unlocked: Unlocked = Arc::default();
    let unlocked_log = unlocked.clone();
    let procs = Arc::new(JobProcs::default());
    let fail_forced_new = Arc::new(AtomicBool::new(false));
    let fail = fail_forced_new.clone();
    let e = models_fake::blank();
    let child_env: Vec<(String, String)> = child_env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(NoAccounts),
        rules: Arc::new(Rules::new(
            tmp.path().into(),
            tmp.path().join("home"),
            false,
            "",
            "",
        )),
        procs: procs.clone(),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(move |mut spec, procs, hooks| {
            spec.env.extend(child_env.iter().cloned());
            log.lock()
                .unwrap()
                .push((spec.args.clone(), spec.log_tag.clone()));
            stdin_log
                .lock()
                .unwrap()
                .push(spec.stdin.clone().unwrap_or_default());
            if force_new(&spec.args) && fail.swap(false, Ordering::SeqCst) {
                return Err(RunError::Input(std::io::Error::other(
                    "smoke: injected spawn failure",
                )));
            }
            let retry_env = spec
                .env
                .iter()
                .find(|(k, _)| k == common::llm::GuardLimits::BOT_IDLE_RETRY_ENV)
                .map(|(_, v)| v.clone());
            unlocked_log.lock().unwrap().push(
                spec.env
                    .iter()
                    .find(|(k, _)| k == bot::session::UNLOCKED_TOOLS_ENV)
                    .map(|(_, v)| v.clone()),
            );
            let result = run_cli(spec, procs, hooks);
            let stderr = result
                .as_ref()
                .map(|o| o.stderr.clone())
                .unwrap_or_default();
            run_log.lock().unwrap().push((retry_env, stderr));
            result
        }),
        memory: None,
        inject: None,
        feed: None,
    });
    Rig {
        backends,
        sessions,
        spawned,
        stdins,
        runs,
        unlocked,
        procs,
        fail_forced_new,
        dev,
        _tmp: tmp,
        _models_tmp: e.tmp,
    }
}

impl Rig {
    /// One turn as `Jobs` runs it: the reply, then the transcript entry.
    pub(crate) fn turn(&self, job: &str, prompt: &str) -> String {
        let started = Instant::now();
        let reply = self.backends.run(ANVIL, prompt, CID, job);
        println!(
            "--- {job} ({:.1} s): {reply}",
            started.elapsed().as_secs_f64()
        );
        self.sessions.append_transcript(CID, ANVIL, prompt, &reply);
        reply
    }
    /// Wire a lounge store (scheduled tasks, `schedule_wakeup`) into the rig's backends.
    pub(crate) fn with_lounge(mut self, lounge: Arc<bot::lounge::Lounge>) -> Self {
        self.backends = self.backends.with_lounge(lounge);
        self
    }
    /// The rig's `config.toml` (the seeded profiles; turns read it per call).
    pub(crate) fn config_file(&self) -> std::path::PathBuf {
        self._tmp.path().join("config.toml")
    }
    fn spawned(&self) -> Vec<(Vec<String>, String)> {
        self.spawned.lock().unwrap().clone()
    }
    fn stdins(&self) -> Vec<String> {
        self.stdins.lock().unwrap().clone()
    }
    fn runs(&self) -> Vec<(Option<String>, String)> {
        self.runs.lock().unwrap().clone()
    }
    /// Each spawn's `SAENGHARNESS_UNLOCKED_TOOLS` (what `tools::all_for` builds the list from).
    pub(crate) fn unlocked(&self) -> Vec<Option<String>> {
        self.unlocked.lock().unwrap().clone()
    }
    fn prefix(&self) -> Option<i64> {
        load_state(&self.sessions.dir(CID).join(HARNESS_STATE_FILE)).prefix_tokens
    }
}

fn force_new(args: &[String]) -> bool {
    args.iter().any(|a| a == "--force-new")
}

/// A local OpenAI-compatible `/chat/completions`: the first `stalls` requests get SSE headers
/// and then nothing (socket held open), later ones one text reply. Returns the base URL and
/// the request bodies seen.
fn stalling_provider(stalls: usize, reply: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = bodies.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            if reader.read_exact(&mut body).is_err() {
                continue;
            }
            let index = {
                let mut seen = seen.lock().unwrap();
                seen.push(String::from_utf8_lossy(&body).into_owned());
                seen.len()
            };
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            if index <= stalls {
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.flush();
                // Silent and open until the harness gives up and drops the connection.
                std::thread::spawn(move || {
                    let _ = stream.read(&mut [0; 1]);
                });
                continue;
            }
            let chunk = |delta: serde_json::Value, finish: Option<&str>| {
                let c = serde_json::json!({"id": "r1", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
                format!("data: {c}\n\n")
            };
            let usage = serde_json::json!({"id": "r1", "choices": [], "usage": {"prompt_tokens": 50, "completion_tokens": 3}});
            let sse = format!(
                "{head}{}{}data: {usage}\n\ndata: [DONE]\n\n",
                chunk(serde_json::json!({"content": reply}), None),
                chunk(serde_json::json!({}), Some("stop")),
            );
            let _ = stream.write_all(sse.as_bytes());
        }
    });
    (base, bodies)
}

/// An `openai` profile (pinned as `[anvil] default_profile`) against
/// [`stalling_provider`], harness idle timeout 2 s.
fn stall_rig(stalls: usize, reply: &'static str) -> (Rig, Arc<Mutex<Vec<String>>>) {
    let (base, bodies) = stalling_provider(stalls, reply);
    let r = rig_with(
        &[(keys::ANVIL_DEFAULT_PROFILE.name, "openai")],
        &[("LLM_IDLE_TIMEOUT_SECONDS", "2")],
    );
    let config_file = r._tmp.path().join("config.toml");
    bot::profiles::add(
        &config_file,
        "openai",
        &base,
        "smoke-placeholder",
        "GLM-5.3-Flash",
        None,
    )
    .unwrap();
    (r, bodies)
}

/// Posts `text` to the test channel, reads it back, deletes it; asserts a lossless round trip.
pub(crate) fn post_to_discord(dev: &config::Settings, text: &str) {
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(
        channel
            .trim()
            .parse()
            .expect("test channel id is not a number"),
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (delivery, read) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let delivery = send_job_result(&queue, channel, text, None, None, None).await;
        let client = twilight_http::Client::new(token);
        let mut read = Vec::new();
        for id in &delivery.ids {
            let message = client.message(channel, *id).await.expect("fetch reply");
            read.push(message.model().await.expect("decode reply").content);
        }
        for &message in &delivery.ids {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete reply");
        }
        (delivery, read)
    });
    println!("posted {} chunk(s), read back {read:?}", delivery.ids.len());
    assert!(
        delivery.error.is_none() && !delivery.ids.is_empty(),
        "{:?}",
        delivery.error
    );
    assert_eq!(read, delivery.chunks);
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn harnessnew_starts_a_fresh_session_that_forgot_the_earlier_turn() {
    let r = rig(&[]);
    let first = r.turn("smoke-s5-2-a", REMEMBER);
    assert!(
        !first.starts_with('⚠') && !first.starts_with('❌'),
        "{first}"
    );
    assert!(r.sessions.arm_force_new(CID), "force-new marker written");
    let reply = r.turn("smoke-s5-2-b", RECALL);
    let spawned = r.spawned();
    println!("spawned: {spawned:?}");
    assert_eq!(spawned.len(), 2, "no rollover, no retry");
    assert!(!force_new(&spawned[0].0) && force_new(&spawned[1].0));
    assert!(
        !reply.starts_with('⚠') && !reply.starts_with('❌'),
        "{reply}"
    );
    assert!(
        !reply.contains(WORD),
        "fresh session still knew the word: {reply}"
    );
    assert!(r.prefix().is_some_and(|n| n > 0), "new session size saved");
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn the_goal_block_is_stubbed_on_resume_and_a_rollover_leads_with_the_gate_answer() {
    use bot::claude::run::INJECT_UNCHANGED_STUB;
    use bot::gate::{GateStore, RESUME_HEADER};
    let mut r = rig(&[]);
    let db = r._tmp.path().join("bot.db");
    let goals = Arc::new(bot::goal::Goals::open(&db, bot::goal::LOOP_CAP_DEFAULT).unwrap());
    let gates = Arc::new(GateStore::new(
        common::store::open(&db, &[bot::MIGRATIONS]).unwrap(),
    ));
    r.backends = r
        .backends
        .with_goals(Some(goals.clone()))
        .with_gates(gates.clone());
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(repo.path().join("AGENTS.md"), "AGENTS-RULE-7731: be terse.").unwrap();
    let path = repo.path().to_string_lossy().into_owned();
    r.sessions.save_pending_repo(CID, &path);
    let key = bot::memory_ui::project_of(Some(&path)).unwrap();
    goals
        .propose(
            &key,
            &format!("Ship {WORD}"),
            &["it ships".into()],
            "",
            None,
        )
        .unwrap();
    let block = || goals.turn_blocks(Some(&key), CID, Some(&gates), None);
    // As `Jobs` sends them: the owner's text, then the inject block.
    let first = r.turn(
        "smoke-s11-260-a",
        &format!("Reply with OK only.\n\n{}", block()),
    );
    assert!(
        !first.starts_with('⚠') && !first.starts_with('❌'),
        "{first}"
    );
    let ask = "What is the objective of the repo goal? Reply with it only. Do not use tools.";
    let second = r.turn("smoke-s11-260-b", &format!("{ask}\n\n{}", block()));
    let stdins = r.stdins();
    println!("turn 2 stdin: {}", stdins[1]);
    assert_eq!(stdins[1], format!("{ask}\n\n{INJECT_UNCHANGED_STUB}"));
    assert!(
        second.contains(WORD),
        "the session kept the block: {second}"
    );

    // The owner answers a gate; the recorded size is pushed past the threshold, so this turn
    // rolls over for real (real handoff run, real forced-new run).
    let gate = gates
        .open(
            &key,
            CID,
            "Which colour?",
            &["red".into(), "blue".into()],
            "",
            "",
        )
        .unwrap();
    let answer = "blue. Reply with the colour I picked only. Do not use tools.";
    let prompt = gates.resume_prompt_for_reply(&key, CID, answer);
    assert!(
        prompt.starts_with(RESUME_HEADER) && prompt.contains(&gate.question),
        "{prompt}"
    );
    let state_path = r.sessions.dir(CID).join(HARNESS_STATE_FILE);
    let mut state = load_state(&state_path);
    state.prefix_tokens = Some(10_000_000);
    bot::claude::rollover::save_state(&state_path, &state).unwrap();
    let third = r.turn("smoke-s11-260-c", &format!("{prompt}\n\n{}", block()));
    let (spawned, stdins) = (r.spawned(), r.stdins());
    assert_eq!(
        spawned.len(),
        4,
        "two turns, handoff, seeded turn: {spawned:?}"
    );
    assert_eq!(spawned[2].1, ".handoff");
    assert!(force_new(&spawned[3].0));
    assert!(
        stdins[2].contains("## Shell snippets"),
        "handoff asks for snippets"
    );
    let seeded = &stdins[3];
    println!("seeded stdin: {seeded}");
    let summary_at = seeded.find("## Handoff summary").expect("a real summary");
    let gate_at = seeded.find(RESUME_HEADER).expect("gate block");
    assert!(gate_at < summary_at, "gate answer first: {seeded}");
    assert!(
        !seeded.contains("## Earlier conversation"),
        "no replay: {seeded}"
    );
    assert!(
        !seeded.contains("### AGENTS.md"),
        "AGENTS.md not inlined: {seeded}"
    );
    // ... because the fresh session's system prompt fences it.
    let session = std::fs::read_to_string(r.sessions.dir(CID).join("main.json")).unwrap();
    assert!(
        session.contains("AGENTS-RULE-7731"),
        "system prompt has AGENTS.md"
    );
    assert!(third.to_lowercase().contains("blue"), "{third}");
    post_to_discord(&r.dev, &third);
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn a_session_past_the_token_threshold_rolls_over_with_a_handoff() {
    let r = rig(&[
        ("ANVIL_ROLLOVER_TOKENS", "1000"),
        ("ANVIL_AUTO_ROLLOVER", "true"),
    ]);
    let first = r.turn("smoke-s5-3-a", REMEMBER);
    assert!(
        !first.starts_with('⚠') && !first.starts_with('❌'),
        "{first}"
    );
    let size = r.prefix();
    println!("session size after turn 1: {size:?}");
    assert!(size.is_some_and(|n| n > 1000), "{size:?}");
    let reply = r.turn("smoke-s5-3-b", RECALL);
    let spawned = r.spawned();
    println!("spawned: {spawned:?}");
    assert_eq!(spawned.len(), 3, "turn, handoff, seeded turn");
    assert_eq!(spawned[1].1, ".handoff");
    assert!(!force_new(&spawned[1].0) && force_new(&spawned[2].0));
    assert!(
        reply.starts_with(&size_notice("tokens", "summary")),
        "handoff summary used: {reply}"
    );
    assert!(reply.contains(WORD), "seed carried the word: {reply}");
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn a_rollover_seed_carries_owner_messages_not_the_folded_first_turn() {
    use bot::clear::{folded_rules_text, reply_language_directive};
    let r = rig(&[
        ("ANVIL_ROLLOVER_TOKENS", "1000"),
        ("ANVIL_AUTO_ROLLOVER", "true"),
    ]);
    let repo = tempfile::tempdir().unwrap();
    let instruction = bot::dispatch::repo_instruction_prompt(&repo.path().to_string_lossy());
    let rules = folded_rules_text(&["### Project rules\n\nBe terse.".to_owned()]).unwrap();
    let anchor = reply_language_directive("English");
    let first = r.turn(
        "smoke-s11-146-a",
        &format!("{rules}{instruction}\n\n{anchor}"),
    );
    assert!(
        !first.starts_with('⚠') && !first.starts_with('❌'),
        "{first}"
    );
    let second = r.turn(
        "smoke-s11-146-b",
        &format!("{REMEMBER}\n\n[Gate marker]\nNo gate needed."),
    );
    assert!(
        !second.starts_with('⚠') && !second.starts_with('❌'),
        "{second}"
    );
    let stored: Vec<String> = r
        .sessions
        .load_transcript(CID)
        .into_iter()
        .map(|e| e.prompt)
        .collect();
    assert_eq!(stored, [REMEMBER], "owner messages only");
    let reply = r.turn("smoke-s11-146-c", RECALL);
    let stdins = r.stdins();
    let seeded = stdins.last().unwrap();
    println!("seeded stdin: {} chars", seeded.chars().count());
    assert!(r.spawned().iter().any(|s| s.1 == ".handoff"), "rolled over");
    assert!(!seeded.contains("Follow ALL"), "{seeded}");
    // The bot's transcript replay, only without a summary (feedback theme 8); the handoff part
    // is the model's own words.
    let replay = seeded.split("## Earlier conversation (compacted)").nth(1);
    assert!(
        replay.is_some() != seeded.contains("## Handoff summary"),
        "summary xor replay: {seeded}"
    );
    if let Some(replay) = replay {
        assert!(!replay.contains(&instruction), "{replay}");
    }
    let latest = seeded
        .split("## Latest owner instruction")
        .nth(2)
        .unwrap_or_default();
    let latest = latest.split("\n## ").next().unwrap_or_default();
    println!("latest owner instruction section: {latest}");
    assert!(
        !latest.contains(&instruction),
        "handoff kept the wait order: {latest}"
    );
    assert!(
        !latest.contains("roll this conversation over"),
        "quoted the handoff ask: {latest}"
    );
    assert!(
        latest.contains(WORD),
        "latest = the code-word turn: {latest}"
    );
    assert!(reply.contains(WORD), "seed carried the word: {reply}");
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn after_a_rollover_the_new_session_continues_the_latest_owner_task() {
    let r = rig(&[
        ("ANVIL_ROLLOVER_TOKENS", "1000"),
        ("ANVIL_AUTO_ROLLOVER", "true"),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("done.txt");
    let task = format!(
        "Our task: create the file {} containing exactly {WORD}. Do NOT create it yet: reply \
         with the word PLANNED only. I will tell you when to continue.",
        target.display()
    );
    let first = r.turn("smoke-s11-147-a", &task);
    assert!(!target.exists(), "created too early: {first}");
    let reply = r.turn("smoke-s11-147-b", "continue");
    let stdins = r.stdins();
    assert!(r.spawned().iter().any(|s| s.1 == ".handoff"), "rolled over");
    assert!(
        stdins
            .iter()
            .any(|s| s.contains("## Latest owner instruction")
                && s.contains("quote the owner's most recent instruction verbatim")),
        "handoff asked for the latest instruction"
    );
    let seeded = stdins.last().unwrap();
    assert!(seeded.contains("not a new thread"), "{seeded}");
    let latest = seeded
        .split("## Latest owner instruction")
        .nth(2)
        .unwrap_or_default();
    let latest = latest.split("\n## ").next().unwrap_or_default();
    println!("latest owner instruction section: {latest}");
    assert!(
        !latest.contains("roll this conversation over"),
        "quoted the handoff ask: {latest}"
    );
    let written = std::fs::read_to_string(&target).unwrap_or_default();
    println!(
        "seeded stdin: {} chars; file: {written:?}",
        seeded.chars().count()
    );
    assert!(written.contains(WORD), "task not continued: {reply}");
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn the_handoff_and_seed_follow_the_configured_char_caps() {
    let r = rig(&[
        ("ANVIL_ROLLOVER_TOKENS", "1000"),
        ("ANVIL_AUTO_ROLLOVER", "true"),
        ("CLAUDE_HANDOFF_MAX_CHARS", "1000"),
        ("CLAUDE_SEED_MAX_CHARS", "1500"),
    ]);
    let first = r.turn("smoke-s10-17-a", REMEMBER);
    assert!(
        !first.starts_with('⚠') && !first.starts_with('❌'),
        "{first}"
    );
    let reply = r.turn("smoke-s10-17-b", RECALL);
    let stdins = r.stdins();
    assert_eq!(stdins.len(), 3, "turn, handoff, seeded turn");
    assert!(
        stdins[1].contains("Stay under 1000 characters."),
        "handoff prompt carries the cap: {}",
        stdins[1]
    );
    let seeded = stdins[2].chars().count();
    println!("seeded stdin: {seeded} chars");
    // The seed is capped at 1500; the rest is the prompt plus the session prefix.
    assert!(seeded <= 1500 + RECALL.len() + 1000, "{seeded}");
    assert!(reply.contains(WORD), "seed carried the word: {reply}");
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn a_failed_forced_new_run_keeps_the_size_so_the_next_turn_rolls_over_again() {
    let r = rig(&[
        ("ANVIL_ROLLOVER_TOKENS", "1000"),
        ("ANVIL_AUTO_ROLLOVER", "true"),
    ]);
    let first = r.turn("smoke-s5-35-a", REMEMBER);
    assert!(
        !first.starts_with('⚠') && !first.starts_with('❌'),
        "{first}"
    );
    let size = r.prefix();
    assert!(size.is_some_and(|n| n > 1000), "{size:?}");
    r.fail_forced_new.store(true, Ordering::SeqCst);
    let failed = r.turn("smoke-s5-35-b", RECALL);
    assert!(failed.contains("injected spawn failure"), "{failed}");
    assert_eq!(
        r.prefix(),
        size,
        "size kept after the failed forced-new run"
    );
    let reply = r.turn("smoke-s5-35-c", RECALL);
    let spawned = r.spawned();
    println!(
        "spawned: {:?}",
        spawned
            .iter()
            .map(|s| (force_new(&s.0), &s.1))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        spawned.len(),
        5,
        "turn; handoff + failed forced-new; handoff + forced-new"
    );
    assert_eq!(spawned[3].1, ".handoff");
    assert!(force_new(&spawned[2].0) && force_new(&spawned[4].0));
    assert!(
        reply.starts_with(&size_notice("tokens", "summary")),
        "rolled over again: {reply}"
    );
    assert!(reply.contains(WORD), "seed carried the word: {reply}");
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn a_refused_turn_keeps_the_harnessnew_marker_for_the_next_harness_turn() {
    let r = rig(&[]);
    let first = r.turn("smoke-s5-36-a", REMEMBER);
    assert!(
        !first.starts_with('⚠') && !first.starts_with('❌'),
        "{first}"
    );
    assert!(r.sessions.arm_force_new(CID));
    let config = r._tmp.path().join("config.toml");
    let profiles = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, "").unwrap();
    let refused = r.backends.run(ANVIL, RECALL, CID, "smoke-s5-36-b");
    std::fs::write(&config, profiles).unwrap();
    println!("--- refused: {refused}");
    assert!(refused.starts_with("❌ ยังไม่มี profile"), "{refused}");
    let reply = r.turn("smoke-s5-36-c", RECALL);
    let spawned = r.spawned();
    assert_eq!(spawned.len(), 2, "the refusal spawned nothing");
    assert!(force_new(&spawned[1].0), "marker survived the refusal");
    assert!(
        !reply.contains(WORD),
        "fresh session still knew the word: {reply}"
    );
    post_to_discord(&r.dev, &refused);
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real harness idle timeout (local stalling provider) + 15 s idle-retry wait + Discord test channel; run with --ignored"]
fn a_kill_during_the_idle_retry_wait_stops_the_turn_without_a_retry() {
    const JOB: &str = "smoke-s5-37";
    let (r, bodies) = stall_rig(usize::MAX, "unused");
    let r = Arc::new(r);
    let started = Instant::now();
    let worker = {
        let r = r.clone();
        std::thread::spawn(move || r.backends.run("anvil:openai", "Say hi.", CID, JOB))
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    // Kill only once the first run is over (no pid) and before any retry spawn.
    let report = loop {
        if worker.is_finished() {
            panic!("turn ended without a retry wait: {:?}", worker.join());
        }
        assert!(Instant::now() < deadline, "no retry wait within 120 s");
        std::thread::sleep(Duration::from_millis(200));
        if r.spawned().len() != 1 || r.procs.children.job_pid(JOB).is_some() {
            continue;
        }
        let report = rt.block_on(kill_jobs_async(r.procs.clone(), vec![JOB.into()], vec![]));
        if !report.killed.is_empty() {
            break report;
        }
    };
    let kill_at = Instant::now();
    let reply = worker.join().unwrap();
    let back = kill_at.elapsed();
    println!(
        "kill at {} ms, report {report:?}, turn back {} ms later, reply: {reply}",
        (kill_at - started).as_millis(),
        back.as_millis()
    );
    assert_eq!(report.killed, vec![retry_wait_label(JOB)]);
    assert_eq!(reply, owner_killed_result());
    assert!(back < Duration::from_secs(3), "wait not woken: {back:?}");
    assert_eq!(r.spawned().len(), 1, "no retry spawn after the kill");
    assert_eq!(bodies.lock().unwrap().len(), 1, "one stalled provider call");
    assert!(r.procs.pop_owner_killed(JOB));
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real harness idle timeout (local stalling provider) + 15 s idle-retry wait + Discord test channel; run with --ignored"]
fn a_real_idle_timeout_retries_once_and_the_retry_answers() {
    const WORD_BACK: &str = "RESUMED-AFTER-STALL";
    let (r, bodies) = stall_rig(1, WORD_BACK);
    let started = Instant::now();
    let reply = r
        .backends
        .run("anvil:openai", "Say hi.", CID, "smoke-s5-39");
    println!(
        "--- smoke-s5-39 ({:.1} s): {reply}",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(r.spawned().len(), 2, "one idle retry spawn");
    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "stalled call + retry call");
    assert!(
        bodies[1].contains(IDLE_RETRY_PROMPT),
        "retry resumed with the retry prompt"
    );
    assert!(reply.starts_with(idle_retry_notice()), "{reply}");
    assert!(reply.contains(WORD_BACK), "{reply}");
    assert!(!reply.contains(IDLE_TIMEOUT_MARK), "{reply}");
    // S11.186: the run the bot retries carries the env, and its give-up line is a WARN that says a
    // timeout is never retried in-process (no ERROR alert, no "repeated"); the retry has no env.
    let runs = r.runs();
    assert_eq!(runs[0].0.as_deref(), Some("1"), "first run carries the env");
    assert_eq!(runs[1].0, None, "the retry is not retried again");
    let give_up = runs[0]
        .1
        .lines()
        .find(|l| l.contains("Giving up"))
        .unwrap_or_else(|| panic!("no give-up line in:\n{}", runs[0].1));
    println!("--- smoke-s11-186 give-up line: {give_up}");
    assert!(give_up.contains("[harness:warn]"), "{give_up}");
    assert!(
        give_up.contains("a timeout recovery is never retried in-process"),
        "{give_up}"
    );
    assert!(!runs[0].1.contains("[harness:error]"), "{}", runs[0].1);
    post_to_discord(&r.dev, &reply);
}
