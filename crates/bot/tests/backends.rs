//! `backends::Backends::run` (`run_backend` / `_dispatch_backend` / `run_agy`)
//! through a fake spawn: retired / unknown / unwired keys, the harness turn, job phase, auth hint, agy
//! follow-up chips, the claude ping in a temp session on the effective account, old-thread
//! `--resume`, `CLAUDE_COMMAND`, and the combined run hooks. No real CLI, no network.

use crate::models_fake;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bot::backends::{AccountEnv, Backends, Both, Deps, Spawn, auth_hint, claude_command};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::memory_inject::MemoryInject;
use bot::model_resolve::ThreadStore as _;
use bot::runner::{RunEnd, RunHooks, RunOutput, Tick, Verdict};
use bot::session::SessionStore;
use bot::session::pending::{Marker, Pending};
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::process::ProgramInputs;
use common::usage::cost::Tokens;
use serde_json::{Value, json};

const CID: u64 = 77;
const JOB: &str = "job-1";

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

/// What one spawn saw.
#[derive(Clone, Debug)]
struct Seen {
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
    env: Vec<(String, String)>,
    inputs: ProgramInputs,
    stdin: Option<String>,
    kill_on_degenerate: bool,
    stdout_path: PathBuf,
}

struct FakeAccounts;

impl AccountEnv for FakeAccounts {
    fn env_for(&self, dir: &str) -> Vec<(String, String)> {
        vec![("CLAUDE_CONFIG_DIR".into(), dir.into())]
    }
    fn account_label(&self, dir: &str) -> String {
        let folder = Path::new(dir).file_name().unwrap().to_string_lossy();
        format!("someone.else@example.com - {folder}")
    }
    fn usage_limits(&self, dir: &str) -> Option<bot::claude::usage::Limits> {
        dir.ends_with(".claude-2").then_some(LIMITS)
    }
    fn login_hint(&self, _dir: &str) -> String {
        "\n\n🔑 this account needs a login (fake)".to_string()
    }
}

struct Rig {
    backends: Backends,
    seen: Arc<Mutex<Vec<Seen>>>,
    phases: Arc<JobPhases>,
    sessions: Arc<SessionStore>,
    accounts: Arc<models_fake::FakeAccounts>,
    threads: Arc<models_fake::FakeThreads>,
    pending: Arc<Pending>,
    procs: Arc<JobProcs>,
    _models_tmp: crate::scratch::Scratch,
    _tmp: tempfile::TempDir,
}

fn out(stdout: &str, stderr: &str) -> RunOutput {
    RunOutput {
        code: Some(0),
        stdout: stdout.into(),
        stderr: stderr.into(),
        end: RunEnd::Exited,
    }
}

/// Every spawn answers `stdout` / `stderr`.
fn rig_with(pairs: &[(&str, &str)], stdout: &str, stderr: &str) -> Rig {
    rig_full(pairs, stdout, stderr, false)
}

/// `degenerate` = every spawn fails as killed for a collapsed stream.
fn rig_full(pairs: &[(&str, &str)], stdout: &str, stderr: &str, degenerate: bool) -> Rig {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let canned = out(stdout, stderr);
    let spawn: Arc<Spawn> = Arc::new(move |spec, _procs, hooks| {
        hooks.on_spawn(4321, Path::new("claude.cmd"));
        log.lock().unwrap().push(Seen {
            program: format!("{:?}", spec.program),
            args: spec.args.clone(),
            cwd: spec.cwd.clone(),
            env: spec.env.clone(),
            inputs: spec.inputs.clone(),
            stdin: spec.stdin.clone(),
            kill_on_degenerate: spec.kill_on_degenerate,
            stdout_path: bot::runner::stdout_path(&spec),
        });
        if degenerate {
            return Err(bot::runner::RunError::Degenerate);
        }
        Ok(canned.clone())
    });
    rig_spawn(pairs, seen, spawn)
}

/// A rig whose every spawn goes through `spawn` (which fills `seen` itself, if it wants to).
fn rig_spawn(pairs: &[(&str, &str)], seen: Arc<Mutex<Vec<Seen>>>, spawn: Arc<Spawn>) -> Rig {
    rig_parts(pairs, seen, spawn, None)
}

/// [`rig_spawn`] with the job memory reader `inject` wired (`memory_suffix`, `held_job`).
fn rig_parts(
    pairs: &[(&str, &str)],
    seen: Arc<Mutex<Vec<Seen>>>,
    spawn: Arc<Spawn>,
    inject: Option<Arc<MemoryInject>>,
) -> Rig {
    // Log fields run only for an enabled event: the backends' tracing lines count as code.
    crate::fake::log_sink();
    let tmp = tempfile::tempdir().unwrap();
    let mut e = models_fake::blank();
    let accounts = e.accounts.clone();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db));
    let phases = Arc::new(JobPhases::new());
    let procs = Arc::new(JobProcs::default());
    let pending = Arc::new(Pending::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    let config = tmp.path().join("config.toml");
    fs::write(&config, PROFILES).unwrap();
    e.models.profiles = Some(bot::profiles::Profiles::new(&config, ""));
    let threads = e.threads.clone();
    // The `codex` backend's model store (the turn refreshes it from `model/list`).
    e.models.backends.push(bot::model_resolve::Backend {
        key: "codex".into(),
        env_default: String::new(),
        store: Arc::new(bot::codex::profile::DbStore::new(
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
            "",
        )),
    });
    // The fake `spawn` is the print transport; SDK-mode tests set `CLAUDE_TRANSPORT` = `sdk`.
    let map: HashMap<String, String> = [("CLAUDE_TRANSPORT", "print")]
        .iter()
        .chain(pairs)
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let deps = Deps {
        settings: Arc::new(common::config::load(&config, move |k| map.get(k).cloned()).unwrap()),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(FakeAccounts),
        rules: Arc::new(Rules::new(
            tmp.path().into(),
            tmp.path().join("home"),
            false,
            "",
            "",
        )),
        procs: procs.clone(),
        phases: phases.clone(),
        snapshots: Arc::new(Snapshots::default()),
        pending: pending.clone(),
        exe: tmp.path().join("saengharness.exe"),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: "http://127.0.0.1:8766/api/lounge".into(),
        spawn,
        memory: None,
        inject,
        feed: None,
    };
    Rig {
        backends: Backends::new(deps),
        seen,
        phases,
        sessions,
        accounts,
        threads,
        pending,
        procs,
        _models_tmp: e.tmp,
        _tmp: tmp,
    }
}

/// The rig's `config.toml`: one deepseek provider + profile (read on every harness turn).
const PROFILES: &str = "[provider_deepseek]\nbase_url = \"https://api.deepseek.com\"\napi_key = \"sk-test\"\n\n[profile_deepseek]\nprovider = \"deepseek\"\nmodel = \"deepseek-v4-flash\"\n";

/// Replaces the rig's `config.toml` (the profile resolver reads it per turn).
fn write_config(r: &Rig, text: &str) {
    fs::write(r._tmp.path().join("config.toml"), text).unwrap();
}

fn env_of(seen: &Seen, key: &str) -> Option<String> {
    seen.env
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

fn rig(stdout: &str) -> Rig {
    rig_with(&[], stdout, "")
}

fn claude_ok(text: &str, session: &str) -> String {
    json!({"type": "result", "is_error": false, "result": text, "session_id": session}).to_string()
}

/// What the scripted `agy acp` agent answers.
#[derive(Clone, Default)]
struct Script {
    /// The `agent_message_chunk` text of `session/prompt`.
    reply: String,
    /// `session/new` answers `authRequired`.
    auth: bool,
    /// The agent's stderr.
    stderr: String,
    /// `session/load` fails (an expired id).
    load_fails: bool,
    /// `usage` of the prompt answer.
    usage: Option<Value>,
    /// Remove the launch cwd before answering (a CLI that cleans up the ping dir).
    remove_cwd: bool,
    /// Grok: `initialize` advertises these `authMethods`.
    auth_methods: Vec<&'static str>,
    /// Grok: `_meta.usage` of the prompt answer.
    meta_usage: Option<Value>,
    /// Grok: the prompt answers `empty response from model`.
    empty: bool,
    /// The prompt never answers until `session/cancel` (a timeout).
    hang: bool,
    /// Each prompt first sends `available_commands_update` with these names.
    commands: Option<Vec<&'static str>>,
    /// Each prompt sends `usage_update` with this `used`.
    used: Option<u64>,
    /// A `/compact` prompt answers an error.
    compact_fails: bool,
}

fn agy_ok(text: &str) -> Script {
    Script {
        reply: text.into(),
        ..Script::default()
    }
}

/// One `agy acp` launch the fake saw and every request it read.
#[derive(Clone, Debug)]
struct AcpSeen {
    launch: bot::agy::acp::Launch,
    requests: Vec<Value>,
}

type AcpLog = Arc<Mutex<Vec<AcpSeen>>>;

/// The scripted ACP agent: answers on its own thread over two pipes.
fn fake_acp(script: Script, log: AcpLog) -> Arc<bot::agy::acp::Spawn> {
    use std::io::{BufRead, BufReader, Write};
    Arc::new(move |launch, _procs| {
        let (client_in, mut to_client) = std::io::pipe()?;
        let (agent_in, client_out) = std::io::pipe()?;
        let index = {
            let mut l = log.lock().unwrap();
            l.push(AcpSeen {
                launch: launch.clone(),
                requests: Vec::new(),
            });
            l.len() - 1
        };
        if script.remove_cwd {
            fs::remove_dir_all(&launch.cwd).unwrap();
        }
        let (s, log) = (script.clone(), log.clone());
        std::thread::spawn(move || {
            let mut lines = BufReader::new(agent_in).lines();
            let mut pending_prompt: Option<Value> = None;
            let mut send = |v: Value| {
                // silent-ok: the client may have closed already
                let _ = writeln!(to_client, "{v}");
            };
            while let Some(Ok(line)) = lines.next() {
                let req: Value = serde_json::from_str(&line).unwrap();
                let Some(method) = req["method"].as_str().map(str::to_owned) else {
                    continue;
                };
                log.lock().unwrap()[index].requests.push(req.clone());
                let ok = |r: Value| json!({"jsonrpc": "2.0", "id": req["id"], "result": r});
                let err = |code: i64, m: &str| json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": code, "message": m}});
                let answer = match method.as_str() {
                    "initialize" => ok(json!({"protocolVersion": 1,
                        "agentCapabilities": {"loadSession": true},
                        "authMethods": s.auth_methods.iter().map(|m| json!({"id": m})).collect::<Vec<_>>()})),
                    "authenticate" => ok(json!({})),
                    "session/cancel" => {
                        if let Some(id) = pending_prompt.take() {
                            send(
                                json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "cancelled"}}),
                            );
                        }
                        continue;
                    }
                    "session/prompt" if s.hang => {
                        pending_prompt = Some(req["id"].clone());
                        continue;
                    }
                    "session/prompt" if s.empty => {
                        err(-32603, "Internal error: empty response from model")
                    }
                    "session/new" if s.auth => err(-32000, "Authentication required"),
                    "session/new" => ok(json!({"sessionId": "acp-new", "models": {
                        "currentModelId": "Gemini 4 Argon",
                        "availableModels": [{"modelId": "Gemini 4 Argon", "name": "Argon"},
                            {"modelId": "gemini-3.8-flash", "name": "Flash"},
                            {"modelId": "gemini-9-test", "name": "Gemini 9 Test"}]}})),
                    "session/load" if s.load_fails => err(-32602, "Session not found"),
                    "session/load" | "session/set_model" | "session/set_config_option" => {
                        ok(json!({}))
                    }
                    "session/prompt"
                        if s.compact_fails && req["params"]["prompt"][0]["text"] == "/compact" =>
                    {
                        err(-32603, "compact boom")
                    }
                    "session/prompt" => {
                        let sid = req["params"]["sessionId"].clone();
                        if let Some(c) = &s.commands {
                            send(json!({"jsonrpc": "2.0", "method": "session/update",
                                "params": {"sessionId": sid, "update": {
                                "sessionUpdate": "available_commands_update",
                                "availableCommands": c.iter().map(|n| json!({"name": n})).collect::<Vec<_>>()}}}));
                        }
                        if let Some(u) = s.used {
                            send(json!({"jsonrpc": "2.0", "method": "session/update",
                                "params": {"sessionId": sid, "update": {
                                "sessionUpdate": "usage_update", "used": u, "size": 1048576}}}));
                        }
                        send(json!({"jsonrpc": "2.0", "method": "session/update",
                            "params": {"sessionId": req["params"]["sessionId"], "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": s.reply}}}}));
                        let mut r = json!({"stopReason": "end_turn"});
                        if let Some(u) = &s.usage {
                            r["usage"] = u.clone();
                        }
                        if let Some(u) = &s.meta_usage {
                            r["_meta"] = json!({"usage": u});
                        }
                        ok(r)
                    }
                    _ => err(-32601, "Method not found"),
                };
                send(answer);
            }
        });
        Ok(bot::agy::acp::Conn {
            reader: Box::new(BufReader::new(client_in)),
            writer: Box::new(client_out),
            pid: None,
            stderr: Arc::new(Mutex::new(script.stderr.clone())),
            wait: Box::new(|_| Some(0)),
            kill: Box::new(|| {}),
        })
    })
}

/// A rig whose Gemini turns talk to the scripted ACP agent.
fn agy(script: Script) -> (Rig, AcpLog) {
    agy_with(&[], script)
}

fn agy_with(pairs: &[(&str, &str)], script: Script) -> (Rig, AcpLog) {
    let mut r = rig_with(pairs, "", "");
    let log = AcpLog::default();
    r.backends = r.backends.with_acp_spawn(fake_acp(script, log.clone()));
    (r, log)
}

/// The `session/prompt` text of launch `i`.
fn prompt_of(log: &AcpLog, i: usize) -> String {
    log.lock().unwrap()[i]
        .requests
        .iter()
        .find(|r| r["method"] == "session/prompt")
        .map(|r| {
            r["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .unwrap_or_default()
}

fn methods_of(log: &AcpLog, i: usize) -> Vec<String> {
    log.lock().unwrap()[i]
        .requests
        .iter()
        .map(|r| r["method"].as_str().unwrap().to_owned())
        .collect()
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).map(String::as_str)
}

fn status(r: &Rig) -> String {
    r.phases.status_line(JOB, None, None).unwrap_or_default()
}

fn session_file(r: &Rig) -> PathBuf {
    r.sessions.dir(CID).join("claude_session_id.txt")
}

// ── keys ───────────────────────────────────────────────────────────────

#[test]
fn retired_key_gets_the_retired_reply_and_never_spawns() {
    let r = rig("");
    let reply = r.backends.run("copilot", "hi", CID, JOB);
    assert_eq!(
        reply,
        "❌ backend `copilot` ถูกถอดออกจาก Saengharness แล้ว — เหลือ anvil (Recommend) / claude / agy / grok / codex; พิมพ์ `!backend <ชื่อ>` เลือกใหม่"
    );
    assert!(r.seen.lock().unwrap().is_empty());
    assert_eq!(status(&r), "", "no backend call was recorded");
}

#[test]
fn unknown_key_names_the_key_and_the_live_backends() {
    let r = rig("");
    let reply = r.backends.run("nope", "hi", CID, JOB);
    assert!(reply.starts_with("❌ backend `nope` ถูกถอดออก"), "{reply}");
    assert!(reply.contains("anvil (Recommend) / claude"), "{reply}");
    assert!(r.seen.lock().unwrap().is_empty());
}

// ── harness ────────────────────────────────────────────────────────────

const KEY: (&str, &str) = ("DEEPSEEK_API_KEY", "sk-test");

fn harness_ok(text: &str) -> String {
    [
        json!({"type": "start", "agentId": "base3", "messageHistoryLength": 0}),
        json!({"type": "text", "text": "streamed"}),
        json!({"type": "run_result", "sessionId": "main", "output": {"type": "text", "text": text}}),
    ]
    .map(|v| v.to_string())
    .join("
")
}

#[test]
fn harness_turn_runs_this_exe_in_the_thread_session() {
    // The direct agent (`base3`): the orchestrator switch is on by default since O.M7d.
    let r = rig_with(
        &[KEY, ("ORCHESTRATOR_ENABLED", "false")],
        &harness_ok("แก้แล้ว"),
        "SAENGHARNESS_USAGE {\"input\":3,\"output\":1}",
    );
    let reply = r.backends.run("anvil", "fix it", CID, JOB);
    assert_eq!(reply, "แก้แล้ว");
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(seen.program, "SelfExe");
    assert_eq!(&seen.args[..3], ["harness", "run", "--headless"]);
    assert_eq!(flag(&seen.args, "--session-id"), Some("main"));
    let dir = r.sessions.dir(CID);
    assert_eq!(
        flag(&seen.args, "--session-dir"),
        Some(&*dir.to_string_lossy())
    );
    assert_eq!(flag(&seen.args, "--agent"), Some("base3"));
    assert!(seen.args.iter().any(|a| a == "--json"));
    assert!(!seen.args.iter().any(|a| a == "--force-new" || a == "--cwd"));
    assert_eq!(seen.cwd, dir);
    assert_eq!(seen.stdin.as_deref(), Some("fix it"));
    assert!(
        seen.env
            .contains(&("SAENGHARNESS_LLM_API_KEY".into(), "sk-test".into()))
    );
    assert!(seen.env.contains(&(
        "SAENGHARNESS_LLM_BASE_URL".into(),
        "https://api.deepseek.com".into()
    )));
    assert!(!seen.env.iter().any(|(k, _)| k == "DEEPSEEK_API_KEY"));
    // Bot skills reach the harness `skill` tool list: `<data>/skills-embedded`, `<data>/skills`.
    let skill_dirs = seen
        .env
        .iter()
        .find(|(k, _)| k == bot::harness::SKILL_DIRS_ENV)
        .map(|(_, v)| std::env::split_paths(v).collect::<Vec<_>>())
        .expect("SAENGHARNESS_SKILL_DIRS set");
    let data = r.sessions.dir(CID);
    let names: Vec<_> = skill_dirs
        .iter()
        .map(|p| p.file_name().unwrap().to_owned())
        .collect();
    assert_eq!(
        names,
        ["skills-embedded", "skills"],
        "{skill_dirs:?} vs {data:?}"
    );
    // Role rule overrides: `<data>/roles`, the skill dirs' sibling (docs/orchestrator.md#roles).
    let roles = seen
        .env
        .iter()
        .find(|(k, _)| k == bot::harness::ROLES_DIR_ENV)
        .map(|(_, v)| Path::new(v).to_path_buf())
        .expect("SAENGHARNESS_ROLES_DIR set");
    assert_eq!(
        Some(roles.as_path()),
        skill_dirs[1].parent().map(|d| d.join("roles")).as_deref()
    );
    // `[orchestrator]` defaults reach the harness (docs/orchestrator.md#seams).
    for (key, value) in [
        (bot::harness::POLICY_STRIKES_ENV, "7"),
        (bot::harness::POLICY_CHILD_STRIKES_ENV, "7"),
        (bot::harness::POLICY_SOFT_ENV, "1"),
        (bot::harness::POLICY_POST_DIFF_ENV, "per_command"),
        (bot::harness::NOTEBOOK_DIGEST_CHARS_ENV, "2000"),
        (common::worktree_gc::CLEANUP_ENV, "1"),
    ] {
        assert!(
            seen.env.contains(&(key.to_string(), value.to_string())),
            "{key}={value} in {:?}",
            seen.env
        );
    }
    let line = status(&r);
    assert!(line.starts_with("✅ backend (Anvil)"), "{line}");
}

/// The three turns of [`approval_env_reaches_the_harness_per_turn_kind`] on a rig configured with
/// `pairs`: an owner turn, a goal-loop turn and a side turn (no marker).
fn approval_turns(pairs: &[(&str, &str)]) -> Vec<Seen> {
    use bot::dispatch::TurnKind;
    let r = rig_with(pairs, &harness_ok("ok"), "");
    let mark = |kind| {
        r.pending
            .write(&Marker {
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
            .unwrap()
    };
    mark(TurnKind::Owner);
    r.backends.run("anvil", "fix it", CID, JOB);
    mark(TurnKind::GoalLoop);
    r.backends.run("anvil", "fix it", CID, JOB);
    r.backends.run("anvil", "fix it", CID, "");
    r.seen.lock().unwrap().clone()
}

/// Owner approval card env (docs/designs/anvil-soft-block-and-approval.md,
/// task-unattended-approvals.md): an orchestrator thread's owner turn is unattended while
/// `[orchestrator] bypass_approval_wait` is on (the default) and attended with it false; a Direct
/// thread's owner turn and a `!browser` turn stay attended; a goal-loop turn and a side turn (no
/// marker) are unattended; wait and ask-tier list come from `[anvil]`.
#[test]
fn approval_env_reaches_the_harness_per_turn_kind() {
    let mode = |s: &Seen| env_of(s, common::approval::APPROVAL_MODE_ENV);
    let seen = approval_turns(&[KEY, ("ANVIL_APPROVAL_TIMEOUT_S", "5")]);
    assert_eq!(mode(&seen[0]).as_deref(), Some("unattended"));
    assert_eq!(mode(&seen[1]).as_deref(), Some("unattended"));
    assert_eq!(mode(&seen[2]).as_deref(), Some("unattended"));
    let switched_off = approval_turns(&[KEY, ("ORCHESTRATOR_BYPASS_APPROVAL_WAIT", "false")]);
    assert_eq!(mode(&switched_off[0]).as_deref(), Some("attended"));
    let direct = approval_turns(&[KEY, ("ORCHESTRATOR_ENABLED", "false")]);
    assert_eq!(mode(&direct[0]).as_deref(), Some("attended"));
    let s = &seen[0];
    assert_eq!(
        env_of(s, common::approval::TOOL_GRANTS_ENV).as_deref(),
        Some("[]")
    );
    assert_eq!(
        env_of(s, common::approval::APPROVAL_TIMEOUT_ENV).as_deref(),
        Some("30"),
        "clamped to 30..=3540"
    );
    assert_eq!(
        env_of(s, bot::harness::APPROVAL_TOOLS_ENV).as_deref(),
        Some("bundle:browser,bundle:roblox")
    );
}

/// One resolver (AGENTS.md): after a session click on `bundle:browser`, the `!tool` card and the
/// next turn's `SAENGHARNESS_TOOL_GRANTS` / `SAENGHARNESS_UNLOCKED_TOOLS` agree.
#[test]
fn a_session_grant_shows_on_the_tool_card_and_in_the_next_turn_env() {
    use common::approval::{self, DecisionKind};
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    let session = r.sessions.prepare(CID).unwrap();
    let id = approval::new_id();
    approval::write_request(
        &session,
        &approval::Request {
            id: id.clone(),
            key: "bundle:browser".into(),
            tool: "request_tool".into(),
            args_preview: String::new(),
            reason: String::new(),
            role: String::new(),
            agent: "base3".into(),
            created: approval::now_ms(),
            timeout_s: 300,
            kind: "tool".into(),
            payload: None,
        },
    )
    .unwrap();
    let outcome = bot::approval_card::answer(&r.sessions, CID, &id, DecisionKind::Session, 42);
    assert!(matches!(
        outcome,
        bot::approval_card::Outcome::Written { .. }
    ));
    r.backends.run("anvil", "fix it", CID, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    let grants: Vec<String> =
        serde_json::from_str(&env_of(&seen, approval::TOOL_GRANTS_ENV).unwrap()).unwrap();
    let card = bot::tool_ui::card(CID, &r.sessions.get_tools(CID));
    let card_json = serde_json::to_value(&card.components).unwrap().to_string();
    assert!(
        card_json.contains(r#""default":true"#) && card_json.contains(r#""value":"browser""#),
        "{card_json}"
    );
    let picked: Vec<String> = r
        .sessions
        .get_tools(CID)
        .iter()
        .map(|b| format!("bundle:{b}"))
        .collect();
    assert_eq!(grants, picked);
    assert_eq!(grants, ["bundle:browser"]);
    assert_eq!(
        env_of(&seen, bot::session::UNLOCKED_TOOLS_ENV).as_deref(),
        Some("browser")
    );
}

/// The main harness turn's stdout chunks reach the approval watch: a request line split across
/// two polls gives the poster one posting for this thread.
#[test]
fn the_main_harness_turn_feeds_approval_requests_to_the_card_poster() {
    let id = common::approval::new_id();
    let line = json!({"type": "approval_request", "id": id, "key": "tool:merge_main",
        "tool": "merge_main", "timeout_s": 300})
    .to_string();
    let canned = out(&harness_ok("ok"), "");
    let spawn: Arc<Spawn> = Arc::new(move |_spec, _procs, hooks| {
        let (a, b) = line.split_at(20);
        for chunk in [a.to_string(), format!("{b}\n")] {
            hooks.on_poll(&Tick {
                chunk: &chunk,
                stdout_path: Path::new("nope"),
                finished: false,
                elapsed: std::time::Duration::ZERO,
            });
        }
        Ok(canned.clone())
    });
    let r = rig_spawn(&[KEY], Arc::new(Mutex::new(Vec::new())), spawn);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    r.backends.set_approval_sink(tx);
    r.backends.run("anvil", "fix it", CID, JOB);
    let posting = rx.try_recv().expect("one posting");
    assert!(rx.try_recv().is_err());
    assert_eq!((posting.channel, posting.id), (CID, id));
    assert_eq!(posting.session, r.sessions.dir(CID));
}

#[test]
fn soft_block_off_reaches_the_harness_as_policy_soft_zero() {
    let r = rig_with(
        &[KEY, ("ORCHESTRATOR_SOFT_BLOCK", "false")],
        &harness_ok("ok"),
        "",
    );
    r.backends.run("anvil", "fix it", CID, JOB);
    let env = r.seen.lock().unwrap()[0].env.clone();
    assert!(
        env.contains(&(bot::harness::POLICY_SOFT_ENV.to_string(), "0".to_string())),
        "{env:?}"
    );
}

#[test]
fn full_shell_and_extra_repos_max_reach_the_harness() {
    let has =
        |env: &[(String, String)], k: &str, v: &str| env.contains(&(k.to_string(), v.to_string()));
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    r.backends.run("anvil", "fix it", CID, JOB);
    let env = r.seen.lock().unwrap()[0].env.clone();
    assert!(has(&env, bot::harness::ORCH_FULL_SHELL_ENV, "1"), "{env:?}");
    assert!(
        has(&env, bot::harness::ORCH_EXTRA_REPOS_MAX_ENV, "3"),
        "{env:?}"
    );
    let r = rig_with(
        &[
            KEY,
            ("ORCHESTRATOR_FULL_SHELL", "false"),
            ("ORCHESTRATOR_EXTRA_REPOS_MAX", "500"),
        ],
        &harness_ok("ok"),
        "",
    );
    r.backends.run("anvil", "fix it", CID, JOB);
    let env = r.seen.lock().unwrap()[0].env.clone();
    assert!(has(&env, bot::harness::ORCH_FULL_SHELL_ENV, "0"), "{env:?}");
    assert!(
        has(&env, bot::harness::ORCH_EXTRA_REPOS_MAX_ENV, "100"),
        "{env:?}"
    );
}

#[test]
fn child_strikes_reaches_the_harness_clamped() {
    for (set, want) in [("7", "7"), ("0", "7"), ("500", "100")] {
        let r = rig_with(
            &[KEY, ("ORCHESTRATOR_CHILD_STRIKES", set)],
            &harness_ok("ok"),
            "",
        );
        r.backends.run("anvil", "fix it", CID, JOB);
        let env = r.seen.lock().unwrap()[0].env.clone();
        assert!(
            env.contains(&(
                bot::harness::POLICY_CHILD_STRIKES_ENV.to_string(),
                want.to_string()
            )),
            "{set}: {env:?}"
        );
    }
}

/// Owner 2026-12-02 (design orchestrator-open-shell D1): a configured count below the floor
/// reaches the harness as the floor, not as itself.
#[test]
fn strikes_before_owner_reaches_the_harness_floored() {
    for (set, want) in [("3", "7"), ("7", "7"), ("50", "50"), ("500", "100")] {
        let r = rig_with(
            &[KEY, ("ORCHESTRATOR_STRIKES_BEFORE_OWNER", set)],
            &harness_ok("ok"),
            "",
        );
        r.backends.run("anvil", "fix it", CID, JOB);
        let env = r.seen.lock().unwrap()[0].env.clone();
        assert!(
            env.contains(&(
                bot::harness::POLICY_STRIKES_ENV.to_string(),
                want.to_string()
            )),
            "{set}: {env:?}"
        );
    }
}

#[test]
fn worktree_cleanup_off_reaches_the_harness_as_cleanup_zero() {
    let r = rig_with(
        &[KEY, ("ORCHESTRATOR_WORKTREE_CLEANUP", "false")],
        &harness_ok("ok"),
        "",
    );
    r.backends.run("anvil", "fix it", CID, JOB);
    let env = r.seen.lock().unwrap()[0].env.clone();
    assert!(
        env.contains(&(
            common::worktree_gc::CLEANUP_ENV.to_string(),
            "0".to_string()
        )),
        "{env:?}"
    );
}

#[test]
fn efficiency_settings_reach_the_harness_env() {
    let r = rig_with(
        &[
            KEY,
            ("EFFICIENCY_ENABLED", "false"),
            ("EFFICIENCY_ELIDE_TOKENS", "123"),
            ("EFFICIENCY_ELIDE_HEAD_LINES", "7"),
            ("EFFICIENCY_LOOP_WARN", "2"),
            ("EFFICIENCY_COMMAND_FILTERS", "false"),
        ],
        &harness_ok("ok"),
        "",
    );
    r.backends.run("anvil", "fix it", CID, JOB);
    let env = r.seen.lock().unwrap()[0].env.clone();
    let get = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    assert_eq!(get("SAENGHARNESS_EFFICIENCY_ENABLED"), Some("0"), "{env:?}");
    assert_eq!(get("SAENGHARNESS_EFFICIENCY_COMMAND_FILTERS"), Some("0"));
    assert_eq!(get("SAENGHARNESS_EFFICIENCY_ELIDE_TOKENS"), Some("123"));
    assert_eq!(get("SAENGHARNESS_EFFICIENCY_ELIDE_HEAD_LINES"), Some("7"));
    assert_eq!(get("SAENGHARNESS_EFFICIENCY_LOOP_WARN"), Some("2"));
    assert_eq!(
        get("SAENGHARNESS_EFFICIENCY_LOOP_STOP"),
        Some("8"),
        "default"
    );
    // Defaults pass through as written in config.example.toml.
    assert_eq!(get("SAENGHARNESS_EFFICIENCY_ELIDE_TAIL_LINES"), Some("30"));
    assert_eq!(get("SAENGHARNESS_EFFICIENCY_NORMALIZE"), Some("1"));
    assert_eq!(get("SAENGHARNESS_EFFICIENCY_COLLAPSE_REPEATS"), Some("1"));
    assert_eq!(
        get("SAENGHARNESS_EFFICIENCY_READ_DEDUP"),
        Some("1"),
        "default on"
    );
}

#[test]
fn efficiency_command_filters_default_on_reaches_the_harness_env() {
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    r.backends.run("anvil", "fix it", CID, JOB);
    let env = r.seen.lock().unwrap()[0].env.clone();
    let get = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    assert_eq!(
        get("SAENGHARNESS_EFFICIENCY_COMMAND_FILTERS"),
        Some("1"),
        "{env:?}"
    );
}

#[test]
fn efficiency_read_dedup_off_reaches_the_harness_env() {
    let r = rig_with(
        &[KEY, ("EFFICIENCY_READ_DEDUP", "false")],
        &harness_ok("ok"),
        "",
    );
    r.backends.run("anvil", "fix it", CID, JOB);
    let env = r.seen.lock().unwrap()[0].env.clone();
    let get = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    assert_eq!(
        get("SAENGHARNESS_EFFICIENCY_READ_DEDUP"),
        Some("0"),
        "{env:?}"
    );
}

#[test]
fn harness_without_a_profile_names_the_missing_sections_and_never_spawns() {
    let r = rig("");
    write_config(&r, "");
    let reply = r.backends.run("anvil", "hi", CID, JOB);
    assert!(reply.starts_with("❌ ยังไม่มี profile"), "{reply}");
    assert!(
        reply.contains("[provider_<name>]") && reply.contains("[profile_<name>]"),
        "{reply}"
    );
    assert!(r.seen.lock().unwrap().is_empty());
}

#[test]
fn harness_error_result_is_an_error_reply() {
    let out = json!({"type": "run_result", "output": {"type": "error", "message": "boom"}});
    let r = rig_with(&[KEY], &out.to_string(), "");
    let reply = r.backends.run("anvil", "hi", CID, JOB);
    assert_eq!(reply, "⚠️ Anvil error: boom");
}

#[test]
fn harness_force_new_is_consumed_once_and_repo_becomes_cwd() {
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    let repo = tempfile::tempdir().unwrap();
    r.sessions
        .save_pending_repo(CID, &repo.path().to_string_lossy());
    assert!(r.sessions.arm_force_new(CID));
    r.backends.run("anvil", "a", CID, JOB);
    r.backends.run("anvil", "b", CID, JOB);
    let seen = r.seen.lock().unwrap().clone();
    assert!(seen[0].args.iter().any(|a| a == "--force-new"));
    assert!(!seen[1].args.iter().any(|a| a == "--force-new"));
    assert_eq!(
        flag(&seen[1].args, "--cwd"),
        Some(&*repo.path().to_string_lossy())
    );
}

#[test]
fn harness_ping_runs_in_a_throwaway_dir() {
    let r = rig_with(&[KEY], &harness_ok("pong"), "");
    assert_eq!(r.backends.run("anvil", "ping", CID, JOB), "pong");
    let seen = r.seen.lock().unwrap()[0].clone();
    let dir = PathBuf::from(flag(&seen.args, "--session-dir").unwrap());
    assert_ne!(dir, r.sessions.dir(CID));
    assert!(!dir.exists(), "ping dir removed");
}

/// Owner 2026-11-21: a sub-agent never sees the thread's first message, where the owner rules
/// (`backend_rules.md`) are folded, so the turn writes a payload beside the session and names
/// that file in [`bot::harness::BACKEND_RULES_FILE_ENV`]; every child the harness starts inherits
/// the var and fences the payload into its own system prompt. Owner 2026-11-23: that payload
/// is the sub-agent's own `sub_agent_rules.md`, not the main thread's file.
#[test]
fn harness_hands_the_owner_rules_file_to_its_sub_agents() {
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    // The rig reads no rules until the data-dir override exists (`<data>/prompts/`).
    let data = r
        .sessions
        .dir(CID)
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    fs::create_dir_all(data.join("prompts")).unwrap();
    fs::write(
        data.join("prompts").join("backend_rules.md"),
        "## Safety\n- main thread only\n",
    )
    .unwrap();
    fs::write(
        data.join("prompts").join("sub_agent_rules.md"),
        "## Safety\n- ask before git push\n",
    )
    .unwrap();
    r.backends.run("anvil", "fix it", CID, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    let path = seen
        .env
        .iter()
        .find(|(k, _)| k == bot::harness::BACKEND_RULES_FILE_ENV)
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| panic!("no rules env: {:?}", seen.env));
    assert_eq!(
        Path::new(&path),
        r.sessions.dir(CID).join("sub_agent_rules.md"),
        "the payload sits beside the session"
    );
    assert_eq!(
        fs::read_to_string(&path).expect("payload file"),
        "## Safety\n- ask before git push\n",
        "the sub-agent payload itself, not the main thread's and not the prime's heading"
    );
}

/// The other two arms of that write: no payload (nothing written, so no env), and a write that
/// fails (a directory sits where the file goes): the turn still runs, no env either way.
#[test]
fn harness_names_no_rules_file_without_a_payload_or_when_the_write_fails() {
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    // This rig's embedded payload is empty: nothing to write.
    r.backends.run("anvil", "fix it", CID, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert!(
        !seen
            .env
            .iter()
            .any(|(k, _)| k == bot::harness::BACKEND_RULES_FILE_ENV),
        "an empty payload names no file"
    );
    // A payload with a directory in the file's place: the atomic rename fails, the turn runs.
    let data = r
        .sessions
        .dir(CID)
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    fs::create_dir_all(data.join("prompts")).unwrap();
    fs::write(data.join("prompts").join("backend_rules.md"), "## Safety\n").unwrap();
    fs::create_dir_all(r.sessions.dir(CID).join("sub_agent_rules.md")).unwrap();
    r.backends.run("anvil", "again", CID, JOB);
    let seen = r.seen.lock().unwrap()[1].clone();
    assert!(
        !seen
            .env
            .iter()
            .any(|(k, _)| k == bot::harness::BACKEND_RULES_FILE_ENV),
        "a failed write names no file"
    );
}

/// The turn's own tracing lines really run under the test sink (`fake::captured` installs
/// `Sink`): a completed harness turn logs `harness: turn start` and `harness: turn done`.
#[test]
fn a_harness_turn_logs_its_start_and_done_lines() {
    let log = crate::fake::captured();
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    assert_eq!(r.backends.run("anvil", "fix it", CID, JOB), "ok");
    let lines: Vec<String> = log.borrow().clone();
    assert!(
        lines.iter().any(|l| l.contains("harness: turn start")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("harness: turn done")),
        "{lines:?}"
    );
}

/// The agy sub-agent is retired (2026-12-02): a harness turn never resolves the agy model.
#[test]
fn a_harness_turn_does_not_resolve_the_agy_model() {
    let log = crate::fake::captured();
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    assert_eq!(r.backends.run("anvil", "fix it", CID, JOB), "ok");
    let lines: Vec<String> = log.borrow().clone();
    // The sink keeps messages only (no `backend` field): count the anvil pick, no agy extra.
    let resolves = lines
        .iter()
        .filter(|l| l.contains("backend: model resolved"))
        .count();
    assert_eq!(resolves, 0, "{lines:?}");
}

// ── harness profiles (M10.4b) ──────────────────────────────────────────

/// Two providers: `box` (no key) runs `qwen-x` with effort and a window.
const TWO_PROFILES: &str = "[provider_deepseek]\nbase_url = \"https://api.deepseek.com\"\napi_key = \"sk-test\"\n\n[provider_box]\nbase_url = \"http://10.0.0.5:18080\"\napi_key = \"\"\n\n[profile_deepseek]\nprovider = \"deepseek\"\nmodel = \"deepseek-v4-flash\"\n\n[profile_box]\nprovider = \"box\"\nmodel = \"qwen-x\"\neffort = \"high\"\ncontext_tokens = 4096\nmax_output_tokens = 2048\n";

#[test]
fn harness_runs_the_pinned_profile_with_its_url_key_model_window_output_cap_and_effort() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(&r, TWO_PROFILES);
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "box\n").unwrap();
    assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(flag(&seen.args, "--session-id"), Some("main"));
    assert_eq!(flag(&seen.args, "--model"), Some("qwen-x"));
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_BASE_URL").as_deref(),
        Some("http://10.0.0.5:18080")
    );
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_API_KEY"),
        None,
        "blank key: no header"
    );
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_CONTEXT_TOKENS").as_deref(),
        Some("4096")
    );
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_EFFORT").as_deref(),
        Some("high")
    );
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_MAX_OUTPUT_TOKENS").as_deref(),
        Some("2048")
    );
    assert!(seen.kill_on_degenerate);
}

/// `!tool on` (owner 2026-11-06): the turn carries the resolver's bundles; `!tool off` = no env.
#[test]
fn harness_turn_carries_the_threads_unlocked_tools() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(&r, PROFILES);
    assert!(r.sessions.set_tools(CID, &["browser".into()]));
    assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
    assert!(r.sessions.set_tools(CID, &[]));
    assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(
        env_of(&seen[0], "SAENGHARNESS_UNLOCKED_TOOLS").as_deref(),
        Some("browser")
    );
    assert_eq!(env_of(&seen[1], "SAENGHARNESS_UNLOCKED_TOOLS"), None);
    // Browser alone: no Roblox server env.
    assert_eq!(env_of(&seen[0], bot::roblox::ARGV_ENV), None);
}

/// ⏰ Wakeup (owner 2026-11-09): `schedule_wakeup` is a base tool again, so the scheduler env
/// rides every harness turn once a lounge store is wired; without one there is no tool.
#[test]
fn harness_turn_carries_the_scheduler_whenever_a_lounge_store_is_wired() {
    let mut r = rig_with(&[], &harness_ok("ok"), "");
    write_config(&r, PROFILES);
    assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
    let dir = tempfile::tempdir().unwrap();
    let lounge = Arc::new(bot::lounge::Lounge::open(&dir.path().join("bot.db")).unwrap());
    r.backends = r.backends.with_lounge(lounge);
    assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(env_of(&seen[0], bot::wakeup::DB_ENV), None);
    assert!(
        env_of(&seen[1], bot::wakeup::DB_ENV).is_some_and(|p| p.ends_with("bot.db")),
        "{seen:?}"
    );
    assert_eq!(
        env_of(&seen[1], bot::wakeup::CHANNEL_ENV).as_deref(),
        Some(CID.to_string().as_str())
    );
}

/// 🎮 Roblox Studio (owner 2026-11-07): unlocked = the server's argv, direct names and catalog
/// path ride the turn env; a blank `[roblox] command` = the bundle stays named, no server env.
#[test]
fn harness_turn_carries_the_roblox_server_when_unlocked() {
    let r = rig_with(
        &[
            ("ROBLOX_COMMAND", "studio-mcp --stdio"),
            ("ROBLOX_DIRECT", "execute_luau"),
        ],
        &harness_ok("ok"),
        "",
    );
    write_config(&r, PROFILES);
    assert!(r.sessions.set_tools(CID, &["roblox".into()]));
    assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(
        env_of(&seen[0], "SAENGHARNESS_UNLOCKED_TOOLS").as_deref(),
        Some("roblox")
    );
    assert_eq!(
        env_of(&seen[0], bot::roblox::ARGV_ENV).as_deref(),
        Some(r#"["studio-mcp","--stdio"]"#)
    );
    assert_eq!(
        env_of(&seen[0], bot::roblox::DIRECT_ENV).as_deref(),
        Some("execute_luau")
    );
    assert!(
        env_of(&seen[0], bot::roblox::CATALOG_ENV)
            .is_some_and(|p| p.ends_with(bot::roblox::CATALOG_NAME))
    );
    let blank = rig_with(&[("ROBLOX_COMMAND", "")], &harness_ok("ok"), "");
    write_config(&blank, PROFILES);
    assert!(blank.sessions.set_tools(CID, &["roblox".into()]));
    blank.backends.run("anvil", "hi", CID, JOB);
    let seen = blank.seen.lock().unwrap().clone();
    assert_eq!(env_of(&seen[0], bot::roblox::ARGV_ENV), None);
}

/// 🖥️ Computer Use (owner 2026-11-10): a base tool, so the driver env rides every Anvil turn
/// with nothing unlocked; a blank command gives no env.
#[test]
fn harness_turn_carries_the_computer_driver_without_any_unlock() {
    let r = rig_with(
        &[("COMPUTER_COMMAND", "cua-driver mcp")],
        &harness_ok("ok"),
        "",
    );
    write_config(&r, PROFILES);
    assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(env_of(&seen[0], "SAENGHARNESS_UNLOCKED_TOOLS"), None);
    assert_eq!(
        env_of(&seen[0], bot::computer::ARGV_ENV).as_deref(),
        Some(r#"["cua-driver","mcp"]"#)
    );
    assert!(
        env_of(&seen[0], bot::computer::CATALOG_ENV)
            .is_some_and(|p| p.ends_with(bot::computer::CATALOG_NAME))
    );
    let blank = rig_with(&[("COMPUTER_COMMAND", "")], &harness_ok("ok"), "");
    write_config(&blank, PROFILES);
    blank.backends.run("anvil", "hi", CID, JOB);
    let seen = blank.seen.lock().unwrap().clone();
    assert_eq!(env_of(&seen[0], bot::computer::ARGV_ENV), None);
}

/// 🦀 rust-anything (owner 2026-11-18): a base tool like computer use; a blank command gives no env.
#[test]
fn harness_turn_carries_rust_anything_without_any_unlock() {
    let r = rig_with(
        &[("RUST_ANYTHING_COMMAND", "rust-anything-xyz mcp")],
        &harness_ok("ok"),
        "",
    );
    write_config(&r, PROFILES);
    assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(
        env_of(&seen[0], bot::rust_anything::ARGV_ENV).as_deref(),
        Some(r#"["rust-anything-xyz","mcp"]"#)
    );
    assert!(
        env_of(&seen[0], bot::rust_anything::CATALOG_ENV)
            .is_some_and(|p| p.ends_with(bot::rust_anything::CATALOG_NAME))
    );
    let blank = rig_with(&[("RUST_ANYTHING_COMMAND", "")], &harness_ok("ok"), "");
    write_config(&blank, PROFILES);
    blank.backends.run("anvil", "hi", CID, JOB);
    let seen = blank.seen.lock().unwrap().clone();
    assert_eq!(env_of(&seen[0], bot::rust_anything::ARGV_ENV), None);
}

#[test]
fn harness_default_profile_wins_over_the_first_and_sends_no_effort_unset() {
    let r = rig_with(&[("ANVIL_DEFAULT_PROFILE", "box")], &harness_ok("ok"), "");
    write_config(&r, TWO_PROFILES);
    r.backends.run("anvil", "hi", CID, JOB);
    write_config(&r, PROFILES);
    r.backends.run("anvil", "hi", CID, JOB);
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(flag(&seen[0].args, "--model"), Some("qwen-x"));
    // `box` gone from the file: the first profile, no effort, no window.
    assert_eq!(flag(&seen[1].args, "--model"), Some("deepseek-v4-flash"));
    assert_eq!(env_of(&seen[1], "SAENGHARNESS_LLM_EFFORT"), None);
    assert_eq!(env_of(&seen[1], "SAENGHARNESS_CONTEXT_TOKENS"), None);
    assert_eq!(env_of(&seen[1], "SAENGHARNESS_MAX_OUTPUT_TOKENS"), None);
}

/// Owner bug 2026-10-27 (thread TH02): a thread started on the default
/// `deepseek`, then the dashboard default moved to another profile, and the thread's next turn
/// ran the new default. The first real turn pins the profile it ran; a later default change only
/// reaches new threads.
#[test]
fn a_thread_keeps_the_profile_its_first_turn_ran_after_the_default_changes() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!("[anvil]\ndefault_profile = \"deepseek\"\n\n{TWO_PROFILES}"),
    );
    r.backends.run("anvil", "hi", CID, JOB);
    let pin = fs::read_to_string(r.sessions.dir(CID).join("profile.txt")).unwrap();
    assert_eq!(pin.trim(), "deepseek");
    write_config(
        &r,
        &format!("[anvil]\ndefault_profile = \"box\"\n\n{TWO_PROFILES}"),
    );
    r.backends.run("anvil", "again", CID, JOB);
    // a new thread gets the new default
    r.backends.run("anvil", "hi", CID + 1, JOB);
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(flag(&seen[1].args, "--model"), Some("deepseek-v4-flash"));
    assert_eq!(flag(&seen[2].args, "--model"), Some("qwen-x"));
}

#[test]
fn harness_colon_profile_runs_that_profile_over_the_thread_pin() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(&r, TWO_PROFILES);
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "deepseek").unwrap();
    assert_eq!(r.backends.run("anvil:box", "hi", CID, JOB), "ok");
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(flag(&seen.args, "--session-id"), Some("main"));
    assert_eq!(flag(&seen.args, "--model"), Some("qwen-x"));
}

#[test]
fn a_thread_local_ctx_overrides_the_profile_window() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(&r, TWO_PROFILES);
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "box").unwrap();
    assert!(r.sessions.set_local_ctx(CID, Some("80K")));
    r.backends.run("anvil", "a", CID, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_CONTEXT_TOKENS").as_deref(),
        Some("72000")
    );
}

// The openai-vision case: `[anvil] vision` (`ANVIL_VISION`) reaches the engine
// as `HARNESS_VISION` "true"/"false" (default true); since M10.4b on every profile. The child env
// keeps the engine's own name (owner 2026-11-05): only the config key moved to `[anvil]`.
#[test]
fn harness_forwards_the_vision_switch_on_every_profile() {
    for (pairs, expected) in [(vec![], "true"), (vec![("ANVIL_VISION", "off")], "false")] {
        let r = rig_with(&pairs, &harness_ok("ok"), "");
        assert_eq!(r.backends.run("anvil", "hi", CID, JOB), "ok");
        let seen = r.seen.lock().unwrap()[0].clone();
        let vision: Vec<&String> = seen
            .env
            .iter()
            .filter(|(k, _)| k == "HARNESS_VISION")
            .map(|(_, v)| v)
            .collect();
        assert_eq!(vision, [expected]);
    }
}

#[test]
fn degenerate_reply_arms_force_new_for_the_next_turn() {
    let r = rig_with(&[KEY], &harness_ok("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"), "");
    let reply = r.backends.run("anvil", "a", CID, JOB);
    assert!(
        reply.starts_with("⚠️ Anvil ตอบกลับมาเป็นข้อความซ้ำวน"),
        "{reply}"
    );
    assert!(reply.contains("รีเซ็ต session ให้อัตโนมัติแล้ว"), "{reply}");
    r.backends.run("anvil", "b", CID, JOB);
    let seen = r.seen.lock().unwrap().clone();
    assert!(!seen[0].args.iter().any(|a| a == "--force-new"));
    assert!(
        seen[1].args.iter().any(|a| a == "--force-new"),
        "armed by the collapse"
    );
}

#[test]
fn degenerate_stream_kill_arms_force_new_too() {
    let r = rig_full(&[], "", "", true);
    let reply = r.backends.run("anvil", "a", CID, JOB);
    assert!(
        reply.starts_with("⚠️ Anvil ตอบกลับมาเป็นข้อความซ้ำวน"),
        "{reply}"
    );
    assert!(r.sessions.consume_force_new(CID), "armed");
}

// ── job phase + auth hint ──────────────────────────────────────────────

#[test]
fn a_good_turn_marks_the_backend_finished_ok() {
    let r = rig(&claude_ok("hi", "aaaa-bbbb"));
    let reply = r.backends.run("claude", "hi", CID, JOB);
    assert_eq!(reply, "hi");
    let line = status(&r);
    assert!(line.starts_with("✅ backend (Claude)"), "{line}");
}

#[test]
fn an_auth_failure_gets_the_hint_once_and_marks_an_error() {
    let r = rig_with(&[], "", "Error: 401 Unauthorized");
    let reply = r.backends.run("claude", "hi", CID, JOB);
    assert!(reply.starts_with("⚠️ Claude"), "{reply}");
    assert_eq!(reply.matches("🔑").count(), 1, "{reply}");
    assert!(reply.contains("🔑 Claude ดูเหมือนยังไม่ได้ login"), "{reply}");
    let line = status(&r);
    assert!(line.starts_with("❌ backend (Claude)"), "{line}");
}

#[test]
fn auth_hint_only_on_error_results_and_never_twice() {
    assert_eq!(
        auth_hint("unauthorized is a word", "claude"),
        "unauthorized is a word"
    );
    assert_eq!(auth_hint("❌ boom", "claude"), "❌ boom");
    let once = auth_hint("❌ Not logged in · Please run /login\n", "claude");
    assert_eq!(
        once,
        "❌ Not logged in · Please run /login\n🔑 Claude ดูเหมือนยังไม่ได้ login หรือ API key ไม่ถูกต้อง — login ใน CLI นั้นใหม่ หรือแก้ key ใน `config.toml` แล้วค่อยลองอีกครั้ง (retry เองไม่ช่วย)"
    );
    assert_eq!(auth_hint(&once, "claude"), once);
    assert!(auth_hint("⚠️ HTTP 401", "anvil").contains("🔑 Anvil"));
    assert!(!auth_hint("⚠️ HTTP 4012", "anvil").contains("🔑"));
}

// ── agy follow-up chips ────────────────────────────────────────────────

const CHIPS: &str = "<raise>\n<suggest_followups>\n<followups>\n{\"prompt\":\"p1\",\"label\":\"L1\"}\n</followups>\n</suggest_followups>";

#[test]
fn agy_reply_is_stripped_and_its_chips_stashed() {
    let (r, _) = agy(agy_ok(&format!("คำตอบ\n{CHIPS}")));
    let reply = r.backends.run_agy_turn("hi", CID, JOB);
    assert_eq!(reply, "คำตอบ");
    let chips = r.backends.take_followups(CID);
    assert_eq!(chips.len(), 1);
    assert_eq!(
        (chips[0].prompt.as_str(), chips[0].label.as_str()),
        ("p1", "L1")
    );
    assert!(
        r.backends.take_followups(CID).is_empty(),
        "take empties the stash"
    );
}

#[test]
fn agy_reply_that_is_only_the_block_posts_chips_with_an_empty_text() {
    let (r, _) = agy(agy_ok(CHIPS));
    assert_eq!(r.backends.run_agy_turn("hi", CID, JOB), "");
    assert_eq!(r.backends.take_followups(CID).len(), 1);
}

#[test]
fn an_unread_followup_block_warns_and_a_read_one_does_not() {
    let log = crate::fake::captured();
    // prose body: the parser keeps it as text and reads no chip
    let (r, _) = agy(agy_ok(
        "answer
<suggest_followings>run the suite</suggest_followings>",
    ));
    r.backends.run_agy_turn("hi", CID, JOB);
    assert!(r.backends.take_followups(CID).is_empty());
    let warned = |log: &crate::fake::Log| {
        log.borrow()
            .iter()
            .any(|l| l.contains("followups: block not read"))
    };
    assert!(warned(&log), "{:?}", log.borrow());
    log.borrow_mut().clear();
    let (r, _) = agy(agy_ok(&format!(
        "answer
{CHIPS}"
    )));
    r.backends.run_agy_turn("hi", CID, JOB);
    assert!(!warned(&log), "{:?}", log.borrow());
}

#[test]
fn agy_prompt_carries_the_text_and_a_new_thread_opens_a_new_session() {
    let (r, log) = agy(agy_ok("ok"));
    assert_eq!(r.backends.run_agy_turn("สวัสดี", CID, JOB), "ok");
    assert!(prompt_of(&log, 0).contains("สวัสดี"));
    assert_eq!(
        methods_of(&log, 0)[..2],
        ["initialize".to_owned(), "session/new".to_owned()]
    );
    let seen = log.lock().unwrap();
    assert_eq!(seen[0].launch.args, ["acp"]);
    assert_eq!(seen[0].launch.cwd, r.sessions.dir(CID));
    assert_eq!(seen[0].launch.job_id.as_deref(), Some(JOB));
    assert!(
        seen[0]
            .launch
            .env
            .iter()
            .any(|(k, v)| k == bot::agy::LOUNGE_URL_ENV && v.ends_with("/api/lounge"))
    );
    assert_eq!(
        fs::read_to_string(r.sessions.dir(CID).join(bot::agy::acp::SESSION_FILE)).unwrap(),
        "acp-new"
    );
}

/// The `_recent_lounge` prefix: agy's prompt opens with the last lounge entries.
#[test]
fn agy_prompt_opens_with_the_recent_lounge_entries() {
    let (mut r, log) = agy(agy_ok("ok"));
    let lounge = Arc::new(bot::lounge::Lounge::open(&r._tmp.path().join("lounge.db")).unwrap());
    lounge
        .post("claude", "built the parser", None, 1.0)
        .unwrap();
    r.backends = r.backends.with_lounge(lounge);
    r.backends.run_agy_turn("next step", CID, JOB);
    let stdin = prompt_of(&log, 0);
    let block = stdin
        .find("[claude] built the parser")
        .expect("lounge block in the prompt");
    assert!(block < stdin.find("next step").unwrap(), "{stdin}");
}

/// `_update_pending_marker_pid`: the spawned CLI's pid + expected image land
/// on the job's pending marker, so boot recovery can wait the CLI out.
#[test]
fn a_spawn_records_the_cli_pid_on_the_pending_marker() {
    let r = rig(&claude_ok("hi", "aaaa-bbbb"));
    r.pending
        .write(&Marker {
            job_id: JOB.into(),
            channel_id: CID,
            backend: "claude".into(),
            prompt: "hello".into(),
            message_id: None,
            connecting_message_id: None,
            output_file: String::new(),
            error_file: String::new(),
            pid: None,
            cli_image: None,
            started_at: 1.0,
            kind: bot::dispatch::TurnKind::Owner,
        })
        .unwrap();
    r.backends.run("claude", "hello", CID, JOB);
    let marker = r.pending.load_all().pop().unwrap();
    assert_eq!(marker.pid, Some(4321));
    assert_eq!(marker.cli_image.as_deref(), Some("cmd.exe"));
}

// ── claude ─────────────────────────────────────────────────────────────

/// The ⏳ card reads `job_io_paths`; a Claude main run writing elsewhere leaves the card on
/// a bare `Thinking…` (job 52a35966).
#[test]
fn claude_main_run_writes_the_stdout_file_the_progress_card_reads() {
    let r = rig(&claude_ok("hi", "aaaa-bbbb"));
    r.sessions.prepare(CID).unwrap();
    r.backends.run("claude", "hello", CID, JOB);
    let seen = r.seen.lock().unwrap();
    let main = seen.last().unwrap();
    assert_eq!(
        main.stdout_path,
        bot::session::job_io_paths(&main.cwd, JOB).0
    );
}

#[test]
fn claude_ping_runs_in_a_temp_session_on_the_thread_account() {
    let r = rig(&claude_ok("pong", "aaaa-bbbb"));
    // Only the pre-thread ping forces the effective account; an in-thread ping
    // (session-limit probe, an owner's "ping") runs on the thread's pinned account.
    let pinned = r._tmp.path().join("pinned").display().to_string();
    r.accounts.pins.lock().unwrap().insert(CID, pinned.clone());
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), "1111-2222").unwrap();
    let reply = r.backends.run("claude", "ping", CID, JOB);
    assert!(reply.starts_with("pong"), "{reply}");
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_ne!(
        seen[0].cwd,
        r.sessions.dir(CID),
        "ping never uses the thread's session"
    );
    assert!(!seen[0].cwd.exists(), "temp session removed after the ping");
    assert!(
        !seen[0].args.iter().any(|a| a == "--resume"),
        "{:?}",
        seen[0].args
    );
    let config = seen[0].env.iter().find(|(k, _)| k == "CLAUDE_CONFIG_DIR");
    assert_eq!(config.map(|(_, v)| v.as_str()), Some(pinned.as_str()));
    assert_eq!(fs::read_to_string(session_file(&r)).unwrap(), "1111-2222");
}

#[test]
fn claude_pre_open_ping_forces_the_new_thread_account() {
    let r = rig(&claude_ok("pong", "aaaa-bbbb"));
    // `account=effective_dir()`, not the channel's pin.
    let pinned = r._tmp.path().join("pinned").display().to_string();
    r.accounts.pins.lock().unwrap().insert(CID, pinned);
    let reply = r.backends.ping_new_thread("claude", CID);
    assert!(reply.starts_with("pong"), "{reply}");
    assert!(
        !reply.contains("needs a login"),
        "a ping that answered carries no login hint: {reply}"
    );
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].args.iter().any(|a| a == "--resume"));
    let config = seen[0].env.iter().find(|(k, _)| k == "CLAUDE_CONFIG_DIR");
    assert_eq!(
        config.map(|(_, v)| v.as_str()),
        Some(r.accounts.effective.as_str())
    );
}

/// A dead token is the one failed ping the owner can fix from Discord: the reply names the
/// account and the `!login` command (`AccountEnv::login_hint`), so every failed thread open
/// carries the way out.
#[test]
fn a_failed_ping_on_a_dead_account_carries_the_login_hint() {
    let err = json!({
        "type": "result",
        "is_error": true,
        "result": "claudeAiOauth.accessToken is empty"
    })
    .to_string();
    let r = rig(&err);
    let reply = r.backends.ping_new_thread("claude", CID);
    assert!(
        reply.ends_with("this account needs a login (fake)"),
        "{reply}"
    );
    assert!(reply.contains("accessToken is empty"), "{reply}");
}

#[test]
fn claude_old_thread_resumes_and_saves_the_new_id() {
    let r = rig(&claude_ok("done", "cccc-dddd"));
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), " 1111-2222 \n").unwrap();
    let reply = r.backends.run("claude", "next step", CID, JOB);
    assert!(reply.starts_with("done"), "{reply}");
    let seen = r.seen.lock().unwrap();
    assert_eq!(flag(&seen[0].args, "--resume"), Some("1111-2222"));
    assert_eq!(seen[0].cwd, r.sessions.dir(CID));
    assert_eq!(fs::read_to_string(session_file(&r)).unwrap(), "cccc-dddd");
}

/// Feedback theme 8 (+L#54), design prompt-injections step 2: the claude turn finds the static
/// blocks `Jobs` appended (`Backends::turn_inject_blocks`) and stubs the unchanged ones on a
/// resumed session; the goal state part is sent every turn.
#[test]
fn claude_resumed_turn_stubs_the_unchanged_goal_block() {
    use bot::claude::run::INJECT_UNCHANGED_STUB;
    let mut r = rig(&claude_ok("done", "cccc-dddd"));
    let goals = Arc::new(
        bot::goal::Goals::open(&r._tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap(),
    );
    r.backends = r.backends.with_goals(Some(goals.clone()));
    let repo = r._tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    r.sessions.save_pending_repo(CID, &repo.to_string_lossy());
    let key = bot::memory_ui::project_of(Some(&repo.to_string_lossy())).unwrap();
    goals
        .propose(&key, "Ship it", &["tests pass".into()], "", None)
        .unwrap();
    let block = goals.turn_blocks(Some(&key), CID, None, None);
    assert!(block.contains("Ship it"), "{block}");
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), "1111-2222").unwrap();
    for text in ["one", "two"] {
        r.backends
            .run("claude", &format!("{text}\n\n{block}"), CID, JOB);
    }
    let seen = r.seen.lock().unwrap();
    let stdin = |i: usize| seen[i].stdin.clone().unwrap_or_default();
    assert!(stdin(0).contains(&block), "{}", stdin(0));
    assert!(
        stdin(1).contains(INJECT_UNCHANGED_STUB)
            && stdin(1).contains("Ship it")
            && !stdin(1).contains(bot::goal::GOAL_DRAFT_CONTRACT),
        "goal state kept, contracts stubbed: {}",
        stdin(1)
    );
}

#[test]
fn claude_new_thread_starts_fresh() {
    let r = rig(&claude_ok("hi", "eeee-ffff"));
    r.backends.run("claude", "hello", CID, JOB);
    let seen = r.seen.lock().unwrap();
    assert_eq!(flag(&seen[0].args, "--resume"), None);
    assert_eq!(fs::read_to_string(session_file(&r)).unwrap(), "eeee-ffff");
}

#[test]
fn claude_command_setting_reaches_the_spawn() {
    let r = rig_with(
        &[("CLAUDE_COMMAND", "  C:/tools/claude.cmd ")],
        &claude_ok("hi", "eeee-ffff"),
        "",
    );
    r.backends.run("claude", "hello", CID, JOB);
    let seen = r.seen.lock().unwrap();
    assert_eq!(
        seen[0].inputs.claude_command.as_deref(),
        Some("C:/tools/claude.cmd")
    );
}

#[test]
fn claude_command_blank_means_path_search() {
    assert_eq!(claude_command(&settings(&[])), None);
    assert_eq!(claude_command(&settings(&[("CLAUDE_COMMAND", "  ")])), None);
    assert_eq!(
        claude_command(&settings(&[("CLAUDE_COMMAND", " claude ")])).as_deref(),
        Some("claude")
    );
}

#[test]
fn claude_chips_are_stashed_and_a_dropped_session_is_reported_once() {
    let r = rig(&claude_ok(&format!("ตอบ\n{CHIPS}"), "eeee-ffff"));
    let reply = r.backends.run("claude", "hello", CID, JOB);
    assert!(reply.starts_with("ตอบ"), "{reply}");
    assert_eq!(r.backends.take_followups(CID).len(), 1);
    assert!(
        !r.backends.take_invalidated(CID),
        "a fresh thread dropped nothing"
    );
}

/// L3.7: `/clear` starts a new claude session; without the invalidation the thread-name sync
/// pins the old id back and the next turn resumes the context `!clear` should have dropped.
#[test]
fn claude_clear_invalidates_the_session_so_the_name_follows_the_new_id() {
    let r = rig(&claude_ok("", "eeee-ffff"));
    r.backends.run("claude", "/clear", CID, JOB);
    assert!(
        r.backends.take_invalidated(CID),
        "/clear must invalidate the session id"
    );
    assert!(!r.backends.take_invalidated(CID), "reported once");
}

// ── hooks ──────────────────────────────────────────────────────────────

struct Hook {
    kill: bool,
    polls: usize,
}

impl RunHooks for Hook {
    fn on_poll(&mut self, _tick: &Tick<'_>) -> Verdict {
        self.polls += 1;
        if self.kill {
            Verdict::Kill("stop".into())
        } else {
            Verdict::Continue
        }
    }
}

fn poll(hooks: &mut dyn RunHooks) -> Verdict {
    let tick = Tick {
        chunk: "",
        stdout_path: Path::new("nope"),
        finished: false,
        elapsed: std::time::Duration::ZERO,
    };
    hooks.on_poll(&tick)
}

#[test]
fn both_hooks_see_every_poll_and_either_kills() {
    let (mut a, mut b) = (
        Hook {
            kill: false,
            polls: 0,
        },
        Hook {
            kill: true,
            polls: 0,
        },
    );
    assert_eq!(
        poll(&mut Both(&mut a, &mut b)),
        Verdict::Kill("stop".into())
    );
    let (mut c, mut d) = (
        Hook {
            kill: true,
            polls: 0,
        },
        Hook {
            kill: false,
            polls: 0,
        },
    );
    assert_eq!(
        poll(&mut Both(&mut c, &mut d)),
        Verdict::Kill("stop".into())
    );
    assert_eq!((a.polls, b.polls, c.polls, d.polls), (1, 1, 1, 1));
    let (mut e, mut f) = (
        Hook {
            kill: false,
            polls: 0,
        },
        Hook {
            kill: false,
            polls: 0,
        },
    );
    assert_eq!(poll(&mut Both(&mut e, &mut f)), Verdict::Continue);
}

// ── turn usage ledger (docs/token-usage.md) ────────────────────────────

fn ledger() -> (tempfile::TempDir, Arc<bot::turn_usage::Ledger>) {
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let prices = common::usage::pricing::PricingMap::default();
    (tmp, Arc::new(bot::turn_usage::Ledger::new(db, prices)))
}

#[test]
fn ledger_records_one_row_per_turn_with_tokens_model_and_cost() {
    let (_l, l) = ledger();
    let claude = json!({"type": "result", "is_error": false, "result": "ok", "session_id": "s-1",
        "total_cost_usd": 0.25, "modelUsage": {"claude-haiku-5-5": {"costUSD": 0.25}},
        "usage": {"input_tokens": 3, "output_tokens": 40, "cache_read_input_tokens": 500,
                  "cache_creation": {"ephemeral_5m_input_tokens": 7, "ephemeral_1h_input_tokens": 9}}})
    .to_string();
    let r = rig(&claude);
    r.backends
        .with_ledger(l.clone())
        .run("claude", "p", CID, "u4-1");
    let r = rig_with(
        &[KEY],
        &harness_ok("แก้แล้ว"),
        "SAENGHARNESS_USAGE {\"input\":1000,\"output\":10,\"cache_hit\":800}\nSAENGHARNESS_USAGE {\"input\":500,\"output\":20}",
    );
    r.backends
        .with_ledger(l.clone())
        .run("anvil", "fix", CID + 1, "u4-2");
    // agy reports no usage here: the turn still counts, with zero tokens.
    agy(agy_ok("ok"))
        .0
        .backends
        .with_ledger(l.clone())
        .run("agy", "p", CID, "");

    let rows = l.rows(0);
    assert_eq!(rows.len(), 3, "{rows:#?}");
    let c = &rows[0];
    assert_eq!(
        (
            c.backend.as_str(),
            c.channel_id,
            c.job_id.as_str(),
            c.status.as_str()
        ),
        ("claude", CID, "u4-1", "ok")
    );
    assert_eq!(c.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(
        c.tokens,
        Tokens {
            input: 3,
            output: 40,
            cache_read: 500,
            cache_write_5m: 7,
            cache_write_1h: 9
        }
    );
    assert_eq!((c.calls, c.cost_usd), (1, Some(0.25)));
    let h = &rows[1];
    assert_eq!((h.backend.as_str(), h.channel_id), ("anvil", CID + 1));
    assert_eq!(h.model.as_deref(), Some("deepseek-v4-flash"));
    assert_eq!(
        (
            h.tokens.input,
            h.tokens.cache_read,
            h.tokens.output,
            h.calls
        ),
        (700, 800, 30, 2)
    );
    let want = (700.0 * 0.15 + 30.0 * 0.6 + 800.0 * 0.003) / 1e6;
    assert!((h.cost_usd.unwrap() - want).abs() < 1e-12, "{h:?}");
    let a = &rows[2];
    assert_eq!((a.backend.as_str(), a.job_id.as_str()), ("agy", ""));
    assert_eq!((a.tokens, a.calls), (Tokens::default(), 1));
}

#[test]
fn ledger_turn_leaves_its_token_record_for_the_experience_row() {
    let (_l, l) = ledger();
    let claude = json!({"type": "result", "is_error": false, "result": "ok", "session_id": "s-1",
        "usage": {"input_tokens": 3, "output_tokens": 40, "cache_read_input_tokens": 500,
                  "cache_creation": {"ephemeral_5m_input_tokens": 7, "ephemeral_1h_input_tokens": 9}}})
    .to_string();
    let r = rig(&claude);
    let b = r.backends.with_ledger(l);
    b.run("claude", "p", CID, "u5-1");
    assert_eq!(
        b.take_turn_tokens("u5-1"),
        json!({"badge": null, "billed": 559, "input": 3, "cache_read": 500, "cache_write": 16})
    );
    assert_eq!(b.take_turn_tokens("u5-1"), Value::Null, "taken once");
}

#[test]
fn ledger_marks_error_turns_and_skips_refused_ones() {
    let (_l, l) = ledger();
    let err = json!({"type": "result", "is_error": true, "result": "boom", "session_id": "s-1"})
        .to_string();
    rig(&err)
        .backends
        .with_ledger(l.clone())
        .run("claude", "p", CID, "u4-e");
    rig(&err)
        .backends
        .with_ledger(l.clone())
        .run("retired", "p", CID, "u4-r");
    let rows = l.rows(0);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0].status, "error");
}

// ── per-thread token cap (budget) ──────────────────────────────────────

fn budget(cap: i64) -> (tempfile::TempDir, Arc<bot::budget::Budget>) {
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    (tmp, Arc::new(bot::budget::Budget::new(db, cap)))
}

fn claude_billed(text: &str, billed: u64) -> String {
    json!({"type": "result", "is_error": false, "result": text, "session_id": "s-1",
        "usage": {"input_tokens": billed / 2, "output_tokens": billed - billed / 2,
                  "cache_read_input_tokens": 99_999}})
    .to_string()
}

#[test]
fn budget_sums_billed_tokens_of_claude_and_harness_turns_per_thread() {
    let (_b, b) = budget(1000);
    let c = rig(&claude_billed("ok", 300));
    let claude = c.backends.with_budget(b.clone());
    claude.run("claude", "p", CID, "b6-1");
    claude.run("claude", "p", CID, "b6-2");
    assert_eq!(b.used(CID), 600);
    assert_eq!(b.used(CID + 1), 0);
    let r = rig_with(
        &[KEY],
        &harness_ok("แก้แล้ว"),
        "SAENGHARNESS_USAGE {\"input\":30,\"output\":5}\nSAENGHARNESS_USAGE {\"input\":50,\"output\":7}",
    );
    let harness = r.backends.with_budget(b.clone());
    harness.run("anvil", "fix", CID, "b6-3");
    assert_eq!(
        b.used(CID),
        600 + 50 + 12,
        "harness bills peak input + total output"
    );
}

#[test]
fn budget_call_that_reports_nothing_adds_nothing() {
    let (_b, b) = budget(1000);
    rig(&claude_billed("ok", 400))
        .backends
        .with_budget(b.clone())
        .run("claude", "p", CID, "b6-job");
    rig(&claude_ok("ok", "s-1"))
        .backends
        .with_budget(b.clone())
        .run("claude", "p", CID, "b6-job");
    agy(agy_ok("ok"))
        .0
        .backends
        .with_budget(b.clone())
        .run("agy", "p", CID, "b6-job");
    assert_eq!(b.used(CID), 400);
}

#[test]
fn budget_at_cap_refuses_without_dispatching() {
    let (_b, b) = budget(1000);
    let r = rig(&claude_billed("ok", 1000));
    let seen = r.seen.clone();
    let backends = r.backends.with_budget(b.clone());
    assert_eq!(backends.run("claude", "p", CID, "b6-1"), "ok");
    let refusal = backends.run("claude", "p", CID, "b6-2");
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "the capped call never spawns"
    );
    assert!(bot::kill_job::is_error_result(&refusal), "{refusal}");
    assert!(bot::budget::is_budget_refusal(&refusal), "{refusal}");
    assert!(refusal.contains(bot::gate::MARKER), "{refusal}");
    assert_eq!(b.used(CID), 1000);
}

#[test]
fn budget_cap_off_counts_and_refuses_nothing() {
    let (_b, b) = budget(0);
    let r = rig(&claude_billed("ok", 5000));
    let seen = r.seen.clone();
    let backends = r.backends.with_budget(b.clone());
    backends.run("claude", "p", CID, "b6-1");
    assert_eq!(backends.run("claude", "p", CID, "b6-2"), "ok");
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(b.used(CID), 0);
}

#[test]
fn claude_badge_pick_names_the_threads_own_account_masked() {
    let r = rig("");
    r.accounts
        .pins
        .lock()
        .unwrap()
        .insert(models_fake::CID, "/h/.claude-2".into());
    let (_, _, account) = r.backends.badge_pick("claude", models_fake::CID);
    assert_eq!(
        account.as_deref(),
        Some("som...lse@example.com - .claude-2")
    );
    assert_eq!(r.backends.badge_pick("agy", models_fake::CID).2, None);
}

#[test]
fn harness_badge_pick_shows_the_threads_profile_label() {
    let r = rig("");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[profile_pro]
provider = \"deepseek\"
model = \"deepseek-v4-pro\"
"
        ),
    );
    let pick = |r: &Rig| r.backends.badge_pick("anvil", models_fake::CID).0;
    assert_eq!(
        pick(&r).as_deref(),
        Some("DeepSeek · DeepSeek-V4.1-Flash-1017")
    );
    r.threads.raw_write(models_fake::CID, "profile", "pro");
    assert_eq!(pick(&r).as_deref(), Some("DeepSeek · DeepSeek-V4-Pro-0813"));
}

const LIMITS: bot::claude::usage::Limits = bot::claude::usage::Limits {
    five_hour: Some(12),
    seven_day: Some(34),
    month: None,
    scoped: None,
    resets: bot::claude::usage::Resets {
        five_hour: None,
        seven_day: None,
        month: None,
    },
};

#[test]
fn harness_turn_leaves_its_tokens_for_the_summary_card() {
    let r = rig_with(
        &[KEY],
        &harness_ok("ok"),
        "SAENGHARNESS_USAGE {\"input\":500000,\"output\":7100,\"cache_hit\":478800}\n\
         SAENGHARNESS_USAGE {\"input\":300000,\"output\":0,\"cache_hit\":300000}",
    );
    r.backends.run("anvil", "hi", CID, JOB);
    let t = r.backends.take_turn_stats(JOB).expect("stats").tokens;
    assert_eq!((t.input, t.output, t.cache_read), (21_200, 7_100, 778_800));
    assert_eq!(r.backends.take_turn_stats(JOB), None, "taken once");
}

/// The harness per-call / per-tool stderr lines become `call_usage` / `tool_usage` rows with the
/// `turn_usage` row's ts, thread and job; `[efficiency] ledger` off writes neither (turn_usage stays).
#[test]
fn efficiency_ledger_key_gates_the_call_and_tool_rows() {
    const STDERR: &str =
        "SAENGHARNESS_USAGE {\"input\":1000,\"output\":10,\"cache_hit\":800,\"schema_tokens\":300}
        SAENGHARNESS_EFFICIENCY {\"tool\":\"read_files\",\"raw\":50,\"sent\":50,\"stages\":[]}
        SAENGHARNESS_EFFICIENCY {broken";
    let run = |pairs: &[(&str, &str)]| {
        let (_l, l) = ledger();
        let r = rig_with(pairs, &harness_ok("ok"), STDERR);
        r.backends
            .with_ledger(l.clone())
            .run("anvil", "p", CID, "e-1");
        l
    };
    let on = run(&[KEY]);
    let turn = &on.rows(0)[0];
    let (calls, tools) = (on.call_rows(0), on.tool_rows(0));
    assert_eq!((calls.len(), tools.len()), (1, 1), "{calls:#?} {tools:#?}");
    assert_eq!(
        (calls[0].ts, calls[0].channel_id, calls[0].job_id.as_str()),
        (turn.ts, CID, "e-1")
    );
    assert_eq!(calls[0].call.schema_tokens, Some(300));
    assert_eq!(
        (tools[0].ts, tools[0].tool.tool.as_str()),
        (turn.ts, "read_files")
    );

    let off = run(&[KEY, ("EFFICIENCY_LEDGER", "false")]);
    assert_eq!(off.rows(0).len(), 1, "turn_usage is unchanged");
    assert!(off.call_rows(0).is_empty() && off.tool_rows(0).is_empty());
}

#[test]
fn harness_summary_cost_carries_the_turn_and_the_thread_total() {
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let l = Arc::new(bot::turn_usage::Ledger::new(
        db,
        common::usage::pricing::PricingMap::default(),
    ));
    let r = rig_with(
        &[KEY],
        &harness_ok("ok"),
        "SAENGHARNESS_USAGE {\"input\":1000,\"output\":10,\"cache_hit\":800}",
    );
    let backends = r.backends.with_ledger(l.clone());
    backends.run("anvil", "a", CID, "c-1");
    backends.run("anvil", "b", CID, "c-2");
    // deepseek-v4-flash: 200 in x 0.15 + 10 out x 0.6 + 800 cache x 0.003 per 1M.
    let turn = (200.0 * 0.15 + 10.0 * 0.6 + 800.0 * 0.003) / 1e6;
    let cost = |job| backends.take_turn_stats(job).and_then(|s| s.cost);
    let close = |got: Option<(f64, f64)>, want: (f64, f64)| {
        let (a, b) = got.expect("priced");
        assert!(
            (a - want.0).abs() < 1e-12 && (b - want.1).abs() < 1e-12,
            "{got:?} vs {want:?}"
        );
    };
    close(cost("c-1"), (turn, turn));
    close(cost("c-2"), (turn, 2.0 * turn));
}

/// One model id, two hosts, two prices (owner 2026-11-14): the turn's row and the ⏳ meter both
/// price by the thread profile's provider, so a scoped price elsewhere never leaks in.
#[test]
fn harness_cost_uses_the_profile_providers_own_price() {
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let mut prices = common::usage::pricing::PricingMap::default();
    let rate = |input: f64| common::usage::pricing::Pricing {
        input: input / 1e6,
        ..Default::default()
    };
    prices.insert_for("opencode_go", "deepseek-v4-flash", rate(9.0));
    prices.insert_for("deepseek", "deepseek-v4-flash", rate(2.0));
    let l = Arc::new(bot::turn_usage::Ledger::new(db, prices));
    let r = rig_with(
        &[KEY],
        &harness_ok("ok"),
        "SAENGHARNESS_USAGE {\"input\":1000000,\"output\":0}",
    );
    let backends = r.backends.with_ledger(l.clone());
    let meter = backends.card_meter("anvil", CID);
    let usage = bot::live_progress::CardUsage {
        input: 1_000_000,
        ..Default::default()
    };
    assert_eq!((meter.cost)(&usage), Some(2.0), "meter: the deepseek price");
    backends.run("anvil", "a", CID, "p-1");
    let cost = backends.take_turn_stats("p-1").and_then(|s| s.cost);
    assert_eq!(cost.map(|c| c.0), Some(2.0), "row: the deepseek price");
}

const CC_URL: &str = "http://127.0.0.1:8766";

/// A `cc` profile on the bot's own cc-api (`CC_URL`) next to the deepseek one.
fn cc_rig() -> Rig {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_cc]
base_url = \"{CC_URL}/v1\"

[profile_cc]
provider = \"cc\"
model = \"claude-opus-5-5\"
"
        ),
    );
    r.accounts
        .pins
        .lock()
        .unwrap()
        .insert(models_fake::CID, "/h/.claude-2".into());
    r
}

#[test]
fn harness_cc_badge_names_the_account_the_turn_bills() {
    let r = cc_rig();
    let backends = r.backends.with_bot_url(CC_URL);
    let cid = models_fake::CID;
    // A non-cc profile: no account, no usage part.
    assert_eq!(backends.badge_pick("anvil", cid).2, None);
    assert_eq!(backends.usage_limits("anvil", cid), None);
    // The fake keeps the badge's pin (`FakeThreads`) apart from the turn's (`profile.txt`).
    r.threads.raw_write(cid, "profile", "cc");
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "cc\n").unwrap();
    assert_eq!(
        backends.badge_pick("anvil", cid).2.as_deref(),
        Some("som...lse@example.com - .claude-2")
    );
    assert_eq!(backends.usage_limits("anvil", cid), Some(LIMITS));
    // The same resolver keys the request: the turn sends the thread key to the cc-api.
    backends.run("anvil", "hi", cid, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_API_KEY"),
        Some(bot::cc_api::thread_key(cid))
    );
}

#[test]
fn harness_cc_badge_without_a_pin_shows_the_account_new_threads_get() {
    let r = cc_rig();
    r.accounts.pins.lock().unwrap().clear();
    let backends = r.backends.with_bot_url(CC_URL);
    let cid = models_fake::CID;
    r.threads.raw_write(cid, "profile", "cc");
    let account = backends.badge_pick("anvil", cid).2.unwrap();
    assert!(account.ends_with(" - .claude"), "{account}");
    assert!(
        r.accounts.pins.lock().unwrap().is_empty(),
        "the badge never pins"
    );
}

/// The ⏳ card's meter (owner, 2026-10-30): it prices by the profile's model id (not the
/// `cc · claude-opus-5-5` label, which matches no exact-only price row), adds the thread's
/// recorded total, and on the cc endpoint shows the billed account's 5h/7d.
#[test]
fn harness_cc_card_meter_prices_by_model_id_with_thread_total_and_usage() {
    let r = cc_rig();
    let (ledger_dir, ledger) = ledger();
    // The account the turn bills: its token keys the shared usage cache the cc endpoint fills.
    let account = ledger_dir.path().join(".claude-2");
    fs::create_dir_all(&account).unwrap();
    fs::write(
        account.join(".credentials.json"),
        r#"{"claudeAiOauth": {"accessToken": "tok-cc"}}"#,
    )
    .unwrap();
    let cid = models_fake::CID;
    r.accounts
        .pins
        .lock()
        .unwrap()
        .insert(cid, account.to_string_lossy().into_owned());
    let fetcher = Arc::new(bot::claude::usage::UsageFetcher::new(
        Arc::new(NoHttp),
        common::store::open(&ledger_dir.path().join("usage.db"), &[bot::MIGRATIONS]).unwrap(),
        Arc::new(|| 1_000.0),
    ));
    let backends = r
        .backends
        .with_bot_url(CC_URL)
        .with_ledger(ledger.clone())
        .with_rate_limits(fetcher.clone());
    r.threads.raw_write(cid, "profile", "cc");
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("profile.txt"),
        "cc
",
    )
    .unwrap();
    let mut earlier = bot::turn_usage::Row {
        channel_id: cid,
        job_id: "old".into(),
        backend: "anvil".into(),
        cost_usd: Some(1.5),
        ..bot::turn_usage::Row::default()
    };
    ledger.record(&earlier);
    earlier.channel_id = cid + 1;
    ledger.record(&earlier);
    let meter = backends.card_meter("anvil", cid);
    let usage = bot::live_progress::CardUsage {
        input: 1_000_000,
        ..Default::default()
    };
    let turn = (meter.cost)(&usage).expect("claude-opus-5-5 is priced");
    assert!((turn - 4.0).abs() < 1e-9, "$4 per 1M input: {turn}");
    assert!((meter.thread_before - 1.5).abs() < 1e-9, "only this thread");
    assert_eq!(
        (meter.usage)(),
        None,
        "nothing cached yet, and the card never fetches"
    );
    fetcher.record_turn(
        "tok-cc",
        &json!({"five_hour": {"utilization": 12.4}, "seven_day": {"utilization": 34.0}}),
        1_000.0,
    );
    assert_eq!(
        (meter.usage)(),
        Some(bot::claude::usage::Limits {
            five_hour: Some(12),
            seven_day: Some(34),
            month: None,
            scoped: None,
            resets: Default::default(),
        })
    );
}

/// The card's usage read never calls the usage API.
struct NoHttp;

impl bot::claude::usage::UsageHttp for NoHttp {
    fn get(&self, url: &str, _headers: &[(&str, String)]) -> bot::claude::usage::HttpReply {
        panic!("unexpected usage fetch: {url}")
    }
}

#[test]
fn a_non_cc_harness_card_meter_has_no_account_usage() {
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    let (_ledger_dir, ledger) = ledger();
    let backends = r.backends.with_ledger(ledger);
    let meter = backends.card_meter("anvil", models_fake::CID);
    let usage = bot::live_progress::CardUsage {
        input: 1_000_000,
        ..Default::default()
    };
    assert!((meter.cost)(&usage).is_some(), "deepseek is priced");
    assert_eq!(meter.thread_before, 0.0);
    assert_eq!((meter.usage)(), None);
}

/// The pre-open ping runs on the parent channel: it must bill the account new threads get
/// (`effective_dir`, no thread key), not the parent channel's own pin. 2026-10-27 incident.
#[test]
fn harness_cc_ping_sends_no_thread_key() {
    let r = cc_rig();
    let backends = r.backends.with_bot_url(CC_URL);
    let cid = models_fake::CID;
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "cc\n").unwrap();
    backends.ping_new_thread("anvil", cid);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(env_of(&seen, "SAENGHARNESS_LLM_API_KEY"), None);
}

const AGY_URL: &str = "http://127.0.0.1:8768";

/// An `agy` (Gemini) profile the way an older `config.toml` still holds one: no `/agy/v1` route
/// runs (retired 2026-12-02), so a turn on it sends no thread key.
fn agy_rig() -> Rig {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_agy]
base_url = \"{AGY_URL}/agy/v1\"

[profile_agy]
provider = \"agy\"
model = \"gemini-3.8-flash\"
"
        ),
    );
    r
}

/// The `/agy/v1` route is retired (2026-12-02): a harness turn on such a provider gets no thread
/// key, since no endpoint of the bot claims that prefix any more.
#[test]
fn harness_agy_turn_sends_no_thread_key_after_the_route_retired() {
    let r = agy_rig();
    let backends = r.backends.with_bot_url(AGY_URL);
    let cid = models_fake::CID;
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "agy\n").unwrap();
    backends.run("anvil", "hi", cid, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(env_of(&seen, "SAENGHARNESS_LLM_API_KEY"), None);
}

/// The pre-open ping sends no key either.
#[test]
fn harness_agy_ping_sends_no_thread_key() {
    let r = agy_rig();
    let backends = r.backends.with_bot_url(AGY_URL);
    let cid = models_fake::CID;
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "agy\n").unwrap();
    backends.ping_new_thread("anvil", cid);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(env_of(&seen, "SAENGHARNESS_LLM_API_KEY"), None);
}

const GROK_URL: &str = "http://127.0.0.1:8769";

/// A `grok` turn on the bot's own grok-api sends the thread key (attribution; one CLI login) and
/// the profile's effort; the pre-open ping sends none, as on cc / agy.
#[test]
fn harness_grok_turn_sends_the_thread_key_and_the_ping_none() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_grok]
base_url = \"{GROK_URL}/grok/v1\"
efforts = \"low,medium,high,xhigh\"

[profile_grok]
provider = \"grok\"
model = \"grok-4.7\"
effort = \"medium\"
"
        ),
    );
    let backends = r.backends.with_bot_url(GROK_URL);
    let cid = models_fake::CID;
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "grok\n").unwrap();
    backends.run("anvil", "hi", cid, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_API_KEY"),
        Some(bot::cc_api::thread_key(cid))
    );
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_BASE_URL").as_deref(),
        Some("http://127.0.0.1:8769/grok/v1")
    );
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_EFFORT").as_deref(),
        Some("medium")
    );
    backends.ping_new_thread("anvil", cid);
    let seen = r.seen.lock().unwrap()[1].clone();
    assert_eq!(env_of(&seen, "SAENGHARNESS_LLM_API_KEY"), None);
}

/// Owner 2026-11-19: a Grok (Subscription) thread draws `📅 7d` with its reset from the bot's
/// `/grok/v1/usage` (the billing answer), and no 5h or 1m bar; the ⏳ card meter and the summary
/// card's `usage_limits` read the same resolver; a grok thread whose route answers junk gets none.
#[test]
fn a_grok_thread_draws_the_weekly_bar_with_its_reset_on_both_cards() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, hits) = rt.block_on(async {
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        let app = axum::Router::new().route(
            "/grok/v1/usage",
            axum::routing::get(move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { include_str!("../../../tests/fixtures/grok_billing_credits.json") }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            // silent-ok: the stub dies with the test runtime
            let _ = axum::serve(listener, app).await;
        });
        (url, hits)
    });
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_grok]
base_url = \"{url}/grok/v1\"

[profile_grok]
provider = \"grok\"
model = \"grok-4.7\"
"
        ),
    );
    let backends = r.backends.with_bot_url(&url);
    let cid = models_fake::CID;
    r.threads.raw_write(cid, "profile", "grok");
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "grok\n").unwrap();

    let end = chrono::DateTime::parse_from_rfc3339("2026-11-24T06:15:13.645+00:00")
        .unwrap()
        .timestamp();
    let want = Some(bot::claude::usage::Limits {
        seven_day: Some(100),
        resets: bot::claude::usage::Resets {
            seven_day: Some(end),
            ..Default::default()
        },
        ..Default::default()
    });
    let (meter, summary) = rt.block_on(async {
        let meter = backends.card_meter("anvil", cid);
        ((meter.usage)(), backends.usage_limits("anvil", cid))
    });
    assert_eq!(meter, want, "the ⏳ card's bars");
    assert_eq!(summary, want, "the summary card's bars");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "cached for the minute"
    );
    // Not a grok thread: no call, no bar.
    assert_eq!(
        rt.block_on(async { backends.grok_limits("anvil", 9_999) }),
        None
    );
}

/// Owner 2026-11-19: a `chatgpt` turn on the bot's own chatgpt-api sends the thread key (the
/// upstream prompt-cache key) and the profile's effort; the pre-open ping sends none.
#[test]
fn harness_chatgpt_turn_sends_the_thread_key_and_the_ping_none() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_chatgpt]
base_url = \"{GROK_URL}/chatgpt/v1\"
efforts = \"low,medium,high,xhigh,max,ultra\"

[profile_chatgpt]
provider = \"chatgpt\"
model = \"gpt-6.2-sol\"
effort = \"ultra\"
"
        ),
    );
    let backends = r.backends.with_bot_url(GROK_URL);
    let cid = models_fake::CID;
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "chatgpt\n").unwrap();
    backends.run("anvil", "hi", cid, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_API_KEY"),
        Some(bot::cc_api::thread_key(cid))
    );
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_BASE_URL").as_deref(),
        Some("http://127.0.0.1:8769/chatgpt/v1")
    );
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_EFFORT").as_deref(),
        Some("ultra")
    );
    backends.ping_new_thread("anvil", cid);
    let seen = r.seen.lock().unwrap()[1].clone();
    assert_eq!(env_of(&seen, "SAENGHARNESS_LLM_API_KEY"), None);
}

/// Owner 2026-11-19: a ChatGPT (Subscription) thread draws `5h` + `📅 7d` with their resets
/// from the bot's `/chatgpt/v1/usage` (upstream `wham/usage`); the ⏳ card meter and the summary
/// card's `usage_limits` read the same resolver; a thread on another provider gets no call.
#[test]
fn a_chatgpt_thread_draws_the_5h_and_7d_bars_with_their_resets_on_both_cards() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, hits) = rt.block_on(async {
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        let app = axum::Router::new().route(
            "/chatgpt/v1/usage",
            axum::routing::get(move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { include_str!("../../../tests/fixtures/chatgpt_wham_usage.json") }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            // silent-ok: the stub dies with the test runtime
            let _ = axum::serve(listener, app).await;
        });
        (url, hits)
    });
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_chatgpt]
base_url = \"{url}/chatgpt/v1\"

[profile_chatgpt]
provider = \"chatgpt\"
model = \"gpt-6.2-sol\"
"
        ),
    );
    let backends = r.backends.with_bot_url(&url);
    let cid = models_fake::CID;
    r.threads.raw_write(cid, "profile", "chatgpt");
    let dir = r.sessions.dir(cid);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "chatgpt\n").unwrap();

    let want = Some(bot::claude::usage::Limits {
        five_hour: Some(12),
        seven_day: Some(3),
        resets: bot::claude::usage::Resets {
            five_hour: Some(1_795_087_585),
            seven_day: Some(1_795_674_385),
            ..Default::default()
        },
        ..Default::default()
    });
    let (meter, summary) = rt.block_on(async {
        let meter = backends.card_meter("anvil", cid);
        ((meter.usage)(), backends.usage_limits("anvil", cid))
    });
    assert_eq!(meter, want, "the ⏳ card's bars");
    assert_eq!(summary, want, "the summary card's bars");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "cached for the minute"
    );
    assert_eq!(
        rt.block_on(async { backends.chatgpt_limits("anvil", 9_999) }),
        None,
        "not a chatgpt thread: no call, no bar"
    );
    assert_eq!(
        backends.chatgpt_limits("anvil", cid),
        want,
        "cached: no runtime needed"
    );
}

/// Contract (docs/designs/sub-agent-model-selection.md, "Data the harness gets"): every resolving
/// profile rides `SAENGHARNESS_AGENT_PROFILES` with provider / display / tier / efforts and its OWN
/// effort env; `SAENGHARNESS_AGENT_PARENT_PROFILE` = the profile this turn runs; the retired
/// `SAENGHARNESS_AGENT_DEFAULT_PROFILE` is never sent, even with a leftover 🧩 key in the file.
#[test]
fn agent_env_sends_each_profiles_meta_at_its_own_effort_and_the_parent_profile() {
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}effort = \"high\"\ntier = 1\n\n[anvil]\nsub_agent_profile = \"deepseek\"\nsub_agent_effort = \"low\"\n\n\
             [provider_agy]\nbase_url = \"http://127.0.0.1:9/agy/v1\"\nefforts = \"low,medium,high,xhigh\"\n\n\
             [profile_agy_argon]\nprovider = \"agy\"\nmodel = \"gemini-4-argon\"\nname = \"Argon\"\neffort = \"medium\"\n"
        ),
    );
    r.backends.run("anvil", "hi", CID, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_AGENT_PARENT_PROFILE").as_deref(),
        Some("deepseek"),
        "the profile the turn resolves (the first one: no default pin)"
    );
    assert_eq!(env_of(&seen, "SAENGHARNESS_AGENT_DEFAULT_PROFILE"), None);
    let profiles: Value =
        serde_json::from_str(&env_of(&seen, "SAENGHARNESS_AGENT_PROFILES").unwrap()).unwrap();
    let ds = &profiles["deepseek"];
    assert_eq!(ds["provider"], "deepseek", "{profiles}");
    assert_eq!(ds["tier"], 1);
    assert_eq!(
        ds["env"]["SAENGHARNESS_LLM_EFFORT"], "high",
        "its own effort; the leftover sub_agent_effort is ignored"
    );
    assert_eq!(
        ds["efforts"],
        json!([]),
        "no `efforts` key = no effort dimension"
    );
    let agy = &profiles["agy_argon"];
    assert_eq!(agy["display"], "Argon");
    assert_eq!(agy["tier"], Value::Null);
    assert_eq!(agy["env"]["SAENGHARNESS_LLM_EFFORT"], "medium");
    // One source: the env's efforts are the resolver's (no per-model filter since the Gemini
    // retirement, 2026-12-02).
    let catalog = common::config::profiles::read(&r._tmp.path().join("config.toml")).unwrap();
    let argon = bot::profiles::sub_agent_profile(&catalog, "agy_argon").unwrap();
    let offered = bot::profiles::offered_efforts(&argon.provider, &argon.profile.model);
    assert_eq!(agy["efforts"], json!(offered), "{profiles}");
    assert_eq!(offered, ["low", "medium", "high", "xhigh"]);
}

/// One effort ladder (W1 review note): the display table's keys are `EFFORT_ORDER`.
#[test]
fn backend_taxonomy_efforts_keys_equal_the_effort_order() {
    let keys: Vec<&str> = bot::backend_taxonomy::EFFORTS
        .iter()
        .map(|(k, _)| *k)
        .collect();
    assert_eq!(keys, common::config::profiles::EFFORT_ORDER);
}

/// Owner 2026-11-24 + contract f: a harness sub agent's ⏳ card head = the profile it runs, from
/// the same resolver as its env (`profiles::sub_agent_profile`), at its `agent.json` `effort` when
/// present, else the profile's own (two renderers agree: the env's `SAENGHARNESS_LLM_EFFORT` and the
/// card's effort), the Anvil backend, and a meter; an unknown profile = None.
#[test]
fn a_sub_agent_head_reads_the_profile_and_the_effort_the_child_runs() {
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    write_config(&r, &format!("{PROFILES}effort = \"high\"\n"));
    let head = r
        .backends
        .sub_agent_head("deepseek", None, CID)
        .expect("deepseek resolves");
    assert_eq!(head.summary.backend, "anvil");
    let (label, _, _) = r.backends.badge_pick("anvil:deepseek", CID);
    assert!(
        label
            .as_deref()
            .is_some_and(|l| l.starts_with("DeepSeek · ")),
        "{label:?}"
    );
    assert_eq!(
        head.summary.model, label,
        "the profile's label, as a thread on it shows it"
    );
    r.backends.run("anvil", "hi", CID, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    let profiles: Value =
        serde_json::from_str(&env_of(&seen, "SAENGHARNESS_AGENT_PROFILES").unwrap()).unwrap();
    assert_eq!(
        head.summary.effort.as_deref(),
        profiles["deepseek"]["env"]["SAENGHARNESS_LLM_EFFORT"].as_str(),
        "no agent.json effort: card and env agree on the profile's own"
    );
    let low = r
        .backends
        .sub_agent_head("deepseek", Some("low"), CID)
        .unwrap();
    assert_eq!(
        low.summary.effort.as_deref(),
        Some("low"),
        "agent.json effort wins"
    );
    assert!(head.meter.is_some(), "the card prices the child's tokens");
    assert!(r.backends.sub_agent_head("gone", None, CID).is_none());
}

// ── claude SDK transport (backends/claude_sdk.rs, CLAUDE_TRANSPORT = "sdk") ──────────────

/// What the scripted SDK-mode `claude` answers.
#[derive(Clone, Default)]
struct SdkScript {
    reply: String,
    session: String,
    usage: Value,
    /// Never answer the prompt: only an `interrupt` ends the turn.
    hang: bool,
    /// The `result` is an error (`is_error: true`) carrying `reply`.
    error: bool,
    /// Ask `can_use_tool` for this (tool, input) first; the reply follows the client's answer.
    ask: Option<(String, Value)>,
}

/// One SDK-mode launch the fake saw and every line it read.
type SdkLog = Arc<Mutex<Vec<(bot::agy::acp::Launch, Vec<Value>)>>>;

/// The scripted CLI: answers `initialize` and `interrupt`, a `user` line with `system`/`init`,
/// one assistant text and the `result`, on its own thread over two pipes.
fn fake_claude_sdk(script: SdkScript, log: SdkLog) -> Arc<bot::agy::acp::Spawn> {
    use std::io::{BufRead, BufReader, Write};
    Arc::new(move |launch, _procs| {
        let (client_in, mut to_client) = std::io::pipe()?;
        let (cli_in, client_out) = std::io::pipe()?;
        let index = {
            let mut l = log.lock().unwrap();
            l.push((launch.clone(), Vec::new()));
            l.len() - 1
        };
        let (s, log) = (script.clone(), log.clone());
        std::thread::spawn(move || {
            let mut send = |v: Value| {
                // silent-ok: the client may have closed already
                let _ = writeln!(to_client, "{v}");
            };
            let result = |is_error: bool, subtype: &str| {
                json!({"type": "result", "subtype": subtype, "is_error": is_error,
                    "result": s.reply, "session_id": s.session, "usage": s.usage,
                    "total_cost_usd": 0.25, "modelUsage": {"claude-haiku-5-5": {"costUSD": 0.25}}})
            };
            for line in BufReader::new(cli_in).lines() {
                let Ok(msg) = serde_json::from_str::<Value>(&line.unwrap()) else {
                    continue;
                };
                log.lock().unwrap()[index].1.push(msg.clone());
                let answer = |r: Value| {
                    json!({"type": "control_response", "response": {"subtype": "success",
                        "request_id": msg["request_id"], "response": r}})
                };
                match (msg["type"].as_str(), msg["request"]["subtype"].as_str()) {
                    (Some("control_request"), Some("initialize")) => {
                        send(answer(json!({"models": [], "commands": []})))
                    }
                    (Some("control_request"), Some("interrupt")) => {
                        send(answer(json!({"still_queued": []})));
                        send(result(true, "error_during_execution"));
                    }
                    (Some("user"), _) if s.ask.is_some() => {
                        let (tool, input) = s.ask.clone().unwrap();
                        send(json!({"type": "control_request", "request_id": "ask-1",
                            "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input}}));
                    }
                    (Some("user" | "control_response"), _) => {
                        send(json!({"type": "system", "subtype": "init",
                            "session_id": s.session, "model": "claude-haiku-5-5", "tools": []}));
                        if !s.hang {
                            send(json!({"type": "assistant", "session_id": s.session,
                                "message": {"content": [{"type": "text", "text": s.reply}]}}));
                            send(if s.error {
                                result(true, "error_during_execution")
                            } else {
                                result(false, "success")
                            });
                        }
                    }
                    _ => {}
                }
            }
        });
        Ok(bot::agy::acp::Conn {
            reader: Box::new(BufReader::new(client_in)),
            writer: Box::new(client_out),
            pid: None,
            stderr: Arc::new(Mutex::new(String::new())),
            wait: Box::new(|_| Some(0)),
            kill: Box::new(|| {}),
        })
    })
}

/// A rig on `CLAUDE_TRANSPORT = "sdk"` whose claude runs talk to the scripted CLI; the print
/// spawn is never reached (it records into `seen`).
fn claude_sdk(pairs: &[(&str, &str)], script: SdkScript) -> (Rig, SdkLog) {
    let pairs: Vec<(&str, &str)> = [("CLAUDE_TRANSPORT", "sdk")]
        .into_iter()
        .chain(pairs.iter().copied())
        .collect();
    let mut r = rig_with(&pairs, "", "");
    let log = SdkLog::default();
    r.backends = r
        .backends
        .with_claude_sdk_spawn(fake_claude_sdk(script, log.clone()));
    (r, log)
}

fn sdk_ok(reply: &str, session: &str) -> SdkScript {
    SdkScript {
        reply: reply.into(),
        session: session.into(),
        usage: json!({"input_tokens": 3, "output_tokens": 40, "cache_read_input_tokens": 500}),
        hang: false,
        error: false,
        ask: None,
    }
}

/// CS.4: `CLAUDE_DISALLOWED_TOOLS` reaches the SDK argv as `--disallowedTools` and the SDK
/// client's `can_use_tool` deny list; `""` sends no flag.
#[test]
fn claude_sdk_disallowed_tools_reach_argv_and_the_permission_deny() {
    let script = SdkScript {
        ask: Some(("Task".into(), json!({"subagent_type": "claude"}))),
        ..sdk_ok("hi", "eeee-ffff")
    };
    let (r, log) = claude_sdk(
        &[("CLAUDE_DISALLOWED_TOOLS", "CronCreate, Agent(claude)")],
        script,
    );
    assert_eq!(r.backends.run("claude", "hello", CID, JOB), "hi");
    let log = log.lock().unwrap();
    assert_eq!(
        flag(&log[0].0.args, "--disallowedTools"),
        Some("CronCreate,Agent(claude)")
    );
    let answer = log[0]
        .1
        .iter()
        .find(|m| m["type"] == "control_response")
        .expect("can_use_tool answered");
    assert_eq!(answer["response"]["response"]["behavior"], "deny");
    drop(log);
    let (r, log) = claude_sdk(&[("CLAUDE_DISALLOWED_TOOLS", "")], sdk_ok("hi", "x"));
    r.backends.run("claude", "hello", CID, JOB);
    assert_eq!(
        flag(&log.lock().unwrap()[0].0.args, "--disallowedTools"),
        None
    );
}

/// CS.4: `AGY_DISABLED_TOOLS` reaches `session/new` as `_meta.antigravity.disabledTools`
/// (default = the OpenBot pair); `""` sends no `_meta`.
#[test]
fn agy_disabled_tools_reach_session_new_meta() {
    let new_params = |log: &AcpLog| {
        log.lock().unwrap()[0]
            .requests
            .iter()
            .find(|r| r["method"] == "session/new")
            .unwrap()["params"]
            .clone()
    };
    let (r, log) = agy(agy_ok("ok"));
    r.backends.run_agy_turn("hi", CID, JOB);
    assert_eq!(
        new_params(&log)["_meta"],
        json!({"antigravity": {"disabledTools": ["schedule", "run_workflow"]}})
    );
    let (r, log) = agy_with(&[("AGY_DISABLED_TOOLS", "")], agy_ok("ok"));
    r.backends.run_agy_turn("hi", CID, JOB);
    assert!(new_params(&log).get("_meta").is_none());
}

/// Design G6 on the SDK path: the thread's pinned account reaches the SDK process env.
#[test]
fn claude_sdk_turn_runs_on_the_threads_account() {
    let (r, log) = claude_sdk(&[], sdk_ok("hi", "eeee-ffff"));
    let pinned = r._tmp.path().join("pinned").display().to_string();
    r.accounts.pins.lock().unwrap().insert(CID, pinned.clone());
    assert_eq!(r.backends.run("claude", "hello", CID, JOB), "hi");
    let log = log.lock().unwrap();
    let env = &log[0].0.env;
    let config = env.iter().find(|(k, _)| k == "CLAUDE_CONFIG_DIR");
    assert_eq!(config.map(|(_, v)| v.as_str()), Some(pinned.as_str()));
}

/// G6: the size rollover on the SDK path: a handoff process `--resume <id> --max-turns 1` asked
/// the handoff prompt, then a fresh seeded process without `--resume`; the new id is saved.
#[test]
fn claude_sdk_size_rollover_runs_the_handoff_then_a_seeded_fresh_session() {
    let (r, log) = claude_sdk(
        &[("CLAUDE_ROLLOVER_TURNS", "1")],
        sdk_ok("handoff-sum", "new-1111"),
    );
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), "1111-2222").unwrap();
    r.sessions
        .append_transcript(CID, "claude", "earlier question", "earlier answer");
    let reply = r.backends.run("claude", "next step", CID, JOB);
    assert!(reply.starts_with("🔄 session ยาวเกิน"), "{reply}");
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 2, "handoff process + the seeded main process");
    let prompt = |i: usize| {
        log[i].1.iter().find(|l| l["type"] == "user").unwrap()["message"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(flag(&log[0].0.args, "--resume"), Some("1111-2222"));
    assert_eq!(flag(&log[0].0.args, "--max-turns"), Some("1"));
    assert_eq!(
        prompt(0),
        bot::claude::rollover::handoff_prompt(keys_default_handoff())
    );
    assert_eq!(flag(&log[1].0.args, "--resume"), None, "fresh session");
    assert!(prompt(1).contains("handoff-sum") && prompt(1).contains("next step"));
    assert!(
        r.backends.take_invalidated(CID),
        "the dropped id is reported"
    );
    assert_eq!(fs::read_to_string(session_file(&r)).unwrap(), "new-1111");
}

fn keys_default_handoff() -> usize {
    common::config::keys::CLAUDE_HANDOFF_MAX_CHARS.default as usize
}

/// G6: a session-limit `result` on the SDK path stays the error reply the job reads for the
/// limit card (`is_session_limit_error`), and the session id is still saved.
#[test]
fn claude_sdk_session_limit_result_is_the_limit_reply() {
    let script = SdkScript {
        error: true,
        ..sdk_ok(
            "Claude AI usage limit reached: session limit, resets 5pm",
            "eeee-ffff",
        )
    };
    let (r, _log) = claude_sdk(&[], script);
    let reply = r.backends.run("claude", "hello", CID, JOB);
    assert!(bot::kill_job::is_error_result(&reply), "{reply}");
    assert!(
        bot::claude::session_limit::is_session_limit_error(&reply),
        "{reply}"
    );
    assert_eq!(fs::read_to_string(session_file(&r)).unwrap(), "eeee-ffff");
}

/// G6: the SDK argv carries `--autocompact`, `CLAUDE_FLAGS`, the granted repo and the skill dir
/// as `--add-dir`, and the per-session `--mcp-config`.
#[test]
fn claude_sdk_argv_carries_autocompact_flags_add_dir_and_mcp_config() {
    let (r, log) = claude_sdk(
        &[
            ("CLAUDE_FLAGS", "--foo"),
            ("CRAFT_COMMAND", "craft-anything-cli mcp"),
        ],
        sdk_ok("hi", "eeee-ffff"),
    );
    let repo = tempfile::tempdir().unwrap();
    r.sessions
        .save_pending_repo(CID, &repo.path().to_string_lossy());
    r.backends.run("claude", "hello", CID, JOB);
    let log = log.lock().unwrap();
    let args = &log[0].0.args;
    assert_eq!(args[..8], bot::claude::sdk::SDK_ARGS.map(String::from));
    assert_eq!(flag(args, "--autocompact"), Some("300000"));
    assert!(args.iter().any(|a| a == "--foo"), "{args:?}");
    let repo_dir = repo.path().to_string_lossy().into_owned();
    let added: Vec<&str> = args
        .windows(2)
        .filter(|w| w[0] == "--add-dir")
        .map(|w| w[1].as_str())
        .collect();
    assert_eq!(added.first(), Some(&repo_dir.as_str()), "{added:?}");
    assert_eq!(added.len(), 2, "repo + the bot's skill dir: {added:?}");
    let mcp = flag(args, "--mcp-config").expect("--mcp-config");
    assert!(Path::new(mcp).is_file(), "{mcp}");
    assert!(args.iter().any(|a| a == "--strict-mcp-config"));
}

#[test]
fn claude_sdk_turn_replies_resumes_and_saves_the_new_id() {
    let (r, log) = claude_sdk(&[], sdk_ok("done", "cccc-dddd"));
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), "1111-2222").unwrap();
    let reply = r.backends.run("claude", "next step", CID, JOB);
    assert_eq!(reply, "done");
    assert!(r.seen.lock().unwrap().is_empty(), "no print-mode spawn");
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 1);
    let (launch, lines) = &log[0];
    assert_eq!(
        launch.args[..8],
        bot::claude::sdk::SDK_ARGS.map(String::from)
    );
    assert_eq!(flag(&launch.args, "--resume"), Some("1111-2222"));
    assert!(launch.args.iter().any(|a| a == "--strict-mcp-config"));
    assert_eq!(launch.cwd, r.sessions.dir(CID));
    assert_eq!(launch.job_id.as_deref(), Some(JOB));
    assert_eq!(lines[0]["request"]["subtype"], "initialize");
    assert_eq!(lines[1]["type"], "user");
    assert_eq!(lines[1]["message"]["content"][0]["text"], "next step");
    assert_eq!(fs::read_to_string(session_file(&r)).unwrap(), "cccc-dddd");
}

#[test]
fn claude_sdk_turn_records_usage_model_and_cost() {
    let (_l, l) = ledger();
    let (r, _log) = claude_sdk(&[], sdk_ok("ok", "eeee-ffff"));
    r.backends
        .with_ledger(l.clone())
        .run("claude", "p", CID, "sdk-1");
    let rows = l.rows(0);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    let c = &rows[0];
    assert_eq!(
        (c.backend.as_str(), c.job_id.as_str(), c.status.as_str()),
        ("claude", "sdk-1", "ok")
    );
    assert_eq!(c.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(
        (c.tokens.input, c.tokens.output, c.tokens.cache_read),
        (3, 40, 500)
    );
    assert_eq!(c.cost_usd, Some(0.25));
}

/// The watch cap trips on a tick: `interrupt` goes to the CLI, its error `result` ends the run,
/// the trip is kept for the notice and the turn answers an error.
#[test]
fn claude_sdk_turn_past_the_watch_cap_sends_interrupt() {
    let script = SdkScript {
        hang: true,
        ..sdk_ok("", "eeee-ffff")
    };
    // 0.0002 h = 0.72 s.
    let (r, log) = claude_sdk(&[("SAENGHARNESS_WATCH_MAX_HOURS", "0.0002")], script);
    let started = std::time::Instant::now();
    let reply = r.backends.run("claude", "count", CID, JOB);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(bot::kill_job::is_error_result(&reply), "{reply}");
    let lines = log.lock().unwrap()[0].1.clone();
    assert!(
        lines.iter().any(|l| l["request"]["subtype"] == "interrupt"),
        "{lines:?}"
    );
    assert!(
        r.backends.take_trip(JOB).is_some(),
        "trip kept for the notice"
    );
}

#[test]
fn claude_transport_print_keeps_the_one_shot_run() {
    let r = rig_with(
        &[("CLAUDE_TRANSPORT", "print")],
        &claude_ok("hi", "eeee-ffff"),
        "",
    );
    let log = SdkLog::default();
    let backends = r
        .backends
        .with_claude_sdk_spawn(fake_claude_sdk(sdk_ok("no", "x"), log.clone()));
    assert_eq!(backends.run("claude", "hello", CID, JOB), "hi");
    assert!(log.lock().unwrap().is_empty(), "no SDK spawn");
    let seen = r.seen.lock().unwrap();
    assert_eq!(
        seen[0].args[..4],
        ["-p", "--output-format", "stream-json", "--verbose"]
    );
}

// ── claude turn env (backends/claude_env.rs): session files, rollover, retry, rate limits ──

/// A repo with one committed file and an uncommitted edit (so `git diff HEAD --stat` names it).
fn dirty_repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    fs::write(repo.path().join("tracked.txt"), "one\n").unwrap();
    git(&["add", "tracked.txt"]);
    git(&["commit", "-q", "-m", "init"]);
    fs::write(repo.path().join("tracked.txt"), "one\ntwo\n").unwrap();
    repo
}

#[test]
fn claude_size_rollover_asks_a_handoff_then_starts_a_seeded_fresh_session() {
    let r = rig_with(
        &[("CLAUDE_ROLLOVER_TURNS", "1")],
        &claude_ok("handoff-sum", "new-1111"),
        "",
    );
    let repo = dirty_repo();
    r.sessions
        .save_pending_repo(CID, &repo.path().to_string_lossy());
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), "1111-2222").unwrap();
    r.sessions
        .append_transcript(CID, "claude", "earlier question", "earlier answer");
    let reply = r.backends.run("claude", "next step", CID, JOB);
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "handoff run + the seeded main run");
    assert_eq!(flag(&seen[0].args, "--resume"), Some("1111-2222"));
    assert_eq!(flag(&seen[0].args, "--max-turns"), Some("1"));
    assert_eq!(flag(&seen[1].args, "--resume"), None, "fresh session");
    let stdin = seen[1].stdin.as_deref().unwrap();
    assert!(stdin.contains("handoff-sum"), "{stdin}");
    assert!(
        stdin.contains("tracked.txt"),
        "git diff --stat in the seed: {stdin}"
    );
    assert!(stdin.contains("next step"), "{stdin}");
    assert!(reply.starts_with("🔄 session ยาวเกิน"), "{reply}");
    assert!(
        r.backends.take_invalidated(CID),
        "the dropped id is reported once"
    );
    assert_eq!(fs::read_to_string(session_file(&r)).unwrap(), "new-1111");
    let repo_dir = repo.path().to_string_lossy().into_owned();
    assert_eq!(
        flag(&seen[1].args, "--add-dir"),
        Some(repo_dir.as_str()),
        "the granted repo rides the turn"
    );
    // Then the bot's skill dir (docs/skills.md#claude-listing), synced before the run.
    let added: Vec<&String> = seen[1]
        .args
        .windows(2)
        .filter(|w| w[0] == "--add-dir")
        .map(|w| &w[1])
        .collect();
    assert_eq!(added.len(), 2, "{added:?}");
    let skills = Path::new(added[1]);
    assert!(skills.ends_with("claude-skills"), "{added:?}");
    assert!(skills.join(".claude").join("skills").is_dir());
}

#[test]
fn claude_cold_cache_restarts_with_the_condensed_history_and_drops_the_id() {
    let r = rig_with(
        &[("CLAUDE_CACHE_TTL_MIN", "0.0001")],
        &claude_ok("fresh", "new-3333"),
        "",
    );
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), "1111-2222").unwrap();
    r.sessions
        .append_transcript(CID, "claude", "earlier question", "earlier answer");
    std::thread::sleep(std::time::Duration::from_millis(50));
    let reply = r.backends.run("claude", "again", CID, JOB);
    assert!(reply.starts_with("fresh"), "{reply}");
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(flag(&seen[0].args, "--resume"), None);
    let stdin = seen[0].stdin.as_deref().unwrap();
    assert!(
        stdin.contains("# Past conversation in this thread"),
        "{stdin}"
    );
    assert!(stdin.contains("earlier answer"), "{stdin}");
    assert!(r.backends.take_invalidated(CID));
    assert_eq!(fs::read_to_string(session_file(&r)).unwrap(), "new-3333");
}

#[test]
fn claude_stale_resume_retries_once_fresh_with_a_seed_and_reports_the_drop() {
    let id = "12345678-1234-5678-1234-567812345678";
    let stale = json!({"type": "result", "is_error": true,
        "result": format!("No conversation found with session ID: {id}")})
    .to_string();
    let r = rig(&stale);
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), id).unwrap();
    r.sessions
        .append_transcript(CID, "claude", "earlier question", "earlier answer");
    let reply = r.backends.run("claude", "go on", CID, JOB);
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "the rejected resume + one fresh retry");
    assert_eq!(flag(&seen[0].args, "--resume"), Some(id));
    assert_eq!(flag(&seen[1].args, "--resume"), None);
    let stdin = seen[1].stdin.as_deref().unwrap();
    assert!(
        stdin.contains("earlier answer") && stdin.contains("go on"),
        "{stdin}"
    );
    assert!(reply.contains("No conversation found"), "{reply}");
    assert!(r.backends.take_invalidated(CID));
    assert!(!session_file(&r).exists(), "the stale id is gone");
}

#[test]
fn claude_session_id_that_cannot_be_written_does_not_fail_the_turn() {
    let r = rig(&claude_ok("hi", "aaaa-bbbb"));
    r.sessions.prepare(CID).unwrap();
    // A directory where the id file belongs: the read finds no id, the save cannot write.
    fs::create_dir(session_file(&r)).unwrap();
    let reply = r.backends.run("claude", "hello", CID, JOB);
    assert!(reply.starts_with("hi"), "{reply}");
    assert!(session_file(&r).is_dir(), "nothing replaced the directory");
    let seen = r.seen.lock().unwrap();
    assert_eq!(flag(&seen[0].args, "--resume"), None);
}

#[test]
fn claude_turn_rate_limit_windows_reach_the_account_usage_cache() {
    let rate = json!({"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows":
        {"five_hour": {"utilization": 0.04, "resetsAt": 1_900_000_000}}}})
    .to_string();
    let r = rig(&format!("{rate}\n{}", claude_ok("hi", "aaaa-bbbb")));
    // The turn's account (the effective one) holds the token that keys the cache.
    let account = PathBuf::from(&r.accounts.effective);
    fs::create_dir_all(&account).unwrap();
    fs::write(
        account.join(".credentials.json"),
        r#"{"claudeAiOauth": {"accessToken": "tok-env"}}"#,
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(bot::claude::usage::UsageFetcher::new(
        Arc::new(NoHttp),
        common::store::open(&dir.path().join("usage.db"), &[bot::MIGRATIONS]).unwrap(),
        Arc::new(|| 1_000.0),
    ));
    let backends = r.backends.with_rate_limits(fetcher.clone());
    assert_eq!(fetcher.last_known("tok-env").0, None);
    let reply = backends.run("claude", "hello", CID, JOB);
    assert!(reply.starts_with("hi"), "{reply}");
    let (data, _) = fetcher.last_known("tok-env");
    let five = data.expect("the turn's windows were recorded")["five_hour"]["utilization"]
        .as_f64()
        .unwrap();
    assert!((five - 4.0).abs() < 1e-9, "{five}");
}

#[test]
fn claude_owner_kill_during_the_handoff_stops_the_turn_and_keeps_the_session() {
    let r = rig_with(
        &[("CLAUDE_ROLLOVER_TURNS", "1")],
        &claude_ok("sum", "new-1"),
        "",
    );
    r.sessions.prepare(CID).unwrap();
    fs::write(session_file(&r), "1111-2222").unwrap();
    r.sessions
        .append_transcript(CID, "claude", "earlier question", "earlier answer");
    r.procs.children.set_job(JOB, 4242);
    let report = bot::kill_job::kill_jobs(&r.procs, &[JOB.to_string()], vec![], |_| true);
    assert_eq!(report.killed.len(), 1, "{report:?}");
    let reply = r.backends.run("claude", "next", CID, JOB);
    assert_eq!(reply, bot::kill_job::owner_killed_result());
    assert_eq!(
        r.seen.lock().unwrap().len(),
        1,
        "only the handoff run spawned"
    );
    assert_eq!(
        fs::read_to_string(session_file(&r)).unwrap(),
        "1111-2222",
        "the session stays so the next turn retries"
    );
    assert!(!r.backends.take_invalidated(CID));
}
// ── agy turn (backends/agy_turn.rs): ping dir, resume, model pick, errors, usage ──

fn agy_conversation_file(r: &Rig) -> PathBuf {
    r.sessions.dir(CID).join(bot::agy::acp::SESSION_FILE)
}

/// A liveness ping runs in a throwaway dir with no lounge context and no saved session: the
/// thread's saved session is neither reopened nor overwritten, and the dir is removed.
#[test]
fn agy_ping_runs_in_a_throwaway_dir_without_touching_the_thread_conversation() {
    let (mut r, log) = agy(agy_ok("pong"));
    let lounge = Arc::new(bot::lounge::Lounge::open(&r._tmp.path().join("lounge.db")).unwrap());
    lounge
        .post("claude", "built the parser", None, 1.0)
        .unwrap();
    r.backends = r.backends.with_lounge(lounge);
    r.sessions.prepare(CID).unwrap();
    fs::write(agy_conversation_file(&r), "saved-conv").unwrap();
    assert_eq!(r.backends.run_agy_turn(" ping ", CID, JOB), "pong");
    let stdin = prompt_of(&log, 0);
    assert!(!stdin.contains("built the parser"), "no lounge: {stdin}");
    assert!(!methods_of(&log, 0).contains(&"session/load".to_owned()));
    let seen = log.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_ne!(
        seen[0].launch.cwd,
        r.sessions.dir(CID),
        "never the thread's dir"
    );
    assert!(
        !seen[0].launch.cwd.exists(),
        "ping dir removed after the turn"
    );
    assert_eq!(
        fs::read_to_string(agy_conversation_file(&r)).unwrap(),
        "saved-conv",
        "the ping's session never reaches the thread"
    );
}

fn rollover_state(turns: i64, tokens: i64, commands: Option<&[&str]>) -> String {
    json!({"turn_base": turns, "prefix_tokens": tokens, "commands": commands}).to_string()
}

fn prompts_of(log: &AcpLog, i: usize) -> Vec<String> {
    log.lock().unwrap()[i]
        .requests
        .iter()
        .filter(|r| r["method"] == "session/prompt")
        .map(|r| {
            r["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn rollover_rig(script: Script, state: &str) -> (Rig, AcpLog, PathBuf) {
    rollover_rig_with(&[("AGY_AUTO_COMPACT", "true")], script, state)
}

fn rollover_rig_with(
    pairs: &[(&str, &str)],
    script: Script,
    state: &str,
) -> (Rig, AcpLog, PathBuf) {
    let mut all = vec![("AGY_ROLLOVER_TURNS", "5")];
    all.extend_from_slice(pairs);
    let (r, log) = agy_with(&all, script);
    r.sessions.prepare(CID).unwrap();
    fs::write(agy_conversation_file(&r), "old-acp").unwrap();
    let state_file = r.sessions.dir(CID).join(bot::agy::acp::AGY_STATE_FILE);
    fs::write(&state_file, state).unwrap();
    (r, log, state_file)
}

#[test]
fn agy_rollover_at_limit_compacts_before_the_owner_prompt_and_resets_state() {
    let (r, log, state) = rollover_rig(
        Script {
            commands: Some(vec!["compact"]),
            used: Some(20_000),
            ..agy_ok("ok")
        },
        &rollover_state(5, 1000, Some(&["compact"])),
    );
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "ok");
    let prompts = prompts_of(&log, 0);
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0], "/compact");
    assert!(prompts[1].contains("go on"));
    let s = bot::claude::rollover::load_state(&state);
    assert_eq!((s.turn_base, s.prefix_tokens), (1, Some(20_000)));
}

#[test]
fn agy_rollover_without_compact_advertised_opens_a_new_session() {
    let (r, log, _) = rollover_rig(agy_ok("ok"), &rollover_state(5, 1000, Some(&["goal"])));
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "ok");
    assert!(methods_of(&log, 0).contains(&"session/new".to_owned()));
    assert_eq!(prompts_of(&log, 0).len(), 1);
    assert_eq!(
        fs::read_to_string(agy_conversation_file(&r)).unwrap(),
        "acp-new"
    );
}

#[test]
fn agy_rollover_second_compact_failure_clears_the_session() {
    let (r, log, state) = rollover_rig(
        Script {
            compact_fails: true,
            ..agy_ok("ok")
        },
        &rollover_state(5, 1000, None),
    );
    assert_eq!(r.backends.run_agy_turn("one", CID, JOB), "ok");
    assert_eq!(
        prompts_of(&log, 0).len(),
        2,
        "compact tried, owner prompt still sent"
    );
    assert!(state.exists() && agy_conversation_file(&r).exists());
    assert_eq!(r.backends.run_agy_turn("two", CID, JOB), "ok");
    assert!(!state.exists() && !agy_conversation_file(&r).exists());
}

fn mark_kind(r: &Rig, kind: bot::dispatch::TurnKind) {
    r.pending
        .write(&Marker {
            job_id: JOB.into(),
            channel_id: CID,
            backend: "agy".into(),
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

fn compact_script() -> Script {
    Script {
        commands: Some(vec!["compact"]),
        used: Some(20_000),
        ..agy_ok("ok")
    }
}

#[test]
fn agy_auto_compact_off_owner_turn_sends_no_compact() {
    let (r, log, state) = rollover_rig_with(
        &[],
        compact_script(),
        &rollover_state(5, 1000, Some(&["compact"])),
    );
    mark_kind(&r, bot::dispatch::TurnKind::Owner);
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "ok");
    let prompts = prompts_of(&log, 0);
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert!(prompts[0].contains("go on"));
    assert!(agy_conversation_file(&r).exists() && state.exists());
}

#[test]
fn agy_auto_compact_off_unattended_turn_still_compacts() {
    let (r, log, _) = rollover_rig_with(
        &[],
        compact_script(),
        &rollover_state(5, 1000, Some(&["compact"])),
    );
    mark_kind(&r, bot::dispatch::TurnKind::GoalLoop);
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "ok");
    assert_eq!(prompts_of(&log, 0)[0], "/compact");
}

#[test]
fn agy_auto_compact_off_hard_ceiling_compacts_an_owner_turn() {
    let (r, log, _) = rollover_rig_with(
        &[("AGY_ROLLOVER_TOKENS", "1000")],
        compact_script(),
        &rollover_state(1, 2000, Some(&["compact"])),
    );
    mark_kind(&r, bot::dispatch::TurnKind::Owner);
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "ok");
    assert_eq!(prompts_of(&log, 0)[0], "/compact");
}

#[test]
fn agy_auto_compact_off_below_ceiling_owner_turn_does_not_compact() {
    let (r, log, _) = rollover_rig_with(
        &[("AGY_ROLLOVER_TOKENS", "1000")],
        compact_script(),
        &rollover_state(1, 1999, Some(&["compact"])),
    );
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "ok");
    assert_eq!(prompts_of(&log, 0).len(), 1);
}

#[test]
fn agy_armed_offer_compacts_once_below_the_threshold() {
    let (r, log, _) = rollover_rig_with(
        &[],
        compact_script(),
        &rollover_state(1, 10, Some(&["compact"])),
    );
    let dir = r.sessions.dir(CID);
    bot::compact_offer::save(
        &dir,
        &bot::compact_offer::OfferState {
            armed: true,
            last_offered: Some(5),
        },
    );
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "ok");
    assert_eq!(prompts_of(&log, 0)[0], "/compact");
    assert_eq!(
        bot::compact_offer::load(&dir),
        bot::compact_offer::OfferState::default()
    );
}

#[test]
fn agy_bang_compact_replies_sizes_and_clears_the_offer() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (r, log, state) = rollover_rig_with(
        &[],
        compact_script(),
        &rollover_state(3, 1000, Some(&["compact"])),
    );
    let dir = r.sessions.dir(CID);
    bot::compact_offer::save(
        &dir,
        &bot::compact_offer::OfferState {
            armed: false,
            last_offered: Some(900),
        },
    );
    r.sessions.set_backend(CID, "agy");
    let reply = r.backends.compact_session(CID);
    assert!(reply.contains("~1000 → ~20000"), "{reply}");
    assert_eq!(prompts_of(&log, 0), ["/compact"]);
    let s = bot::claude::rollover::load_state(&state);
    assert_eq!((s.turn_base, s.prefix_tokens), (0, Some(20_000)));
    assert_eq!(
        bot::compact_offer::load(&dir),
        bot::compact_offer::OfferState::default()
    );
}

#[test]
fn agy_bang_compact_without_a_session_spawns_nothing() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (r, log) = agy(agy_ok("ok"));
    r.sessions.prepare(CID).unwrap();
    assert_eq!(
        r.backends.agy_compact_session(CID),
        "ℹ️ This thread has no Gemini session to compact yet"
    );
    assert!(log.lock().unwrap().is_empty());
}

#[test]
fn agy_bang_compact_not_advertised_names_clear_and_keeps_the_session() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (r, log, _) =
        rollover_rig_with(&[], agy_ok("ok"), &rollover_state(3, 1000, Some(&["goal"])));
    let reply = r.backends.agy_compact_session(CID);
    assert!(reply.contains("!clear"), "{reply}");
    assert!(log.lock().unwrap().is_empty());
    assert!(agy_conversation_file(&r).exists());
}

#[test]
fn agy_bang_compact_failure_answers_the_error_and_never_clears() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (r, _log, state) = rollover_rig_with(
        &[],
        Script {
            compact_fails: true,
            ..agy_ok("ok")
        },
        &rollover_state(3, 1000, None),
    );
    for _ in 0..2 {
        let reply = r.backends.agy_compact_session(CID);
        assert!(reply.starts_with("❌ Compaction failed"), "{reply}");
    }
    assert!(state.exists() && agy_conversation_file(&r).exists());
}

/// A repo goal done clears the session files of that repo's agy threads only.
#[test]
fn agy_goal_done_clears_only_the_agy_threads_of_the_repo() {
    let (r, _log, state) = rollover_rig(agy_ok("ok"), &rollover_state(1, 1, None));
    let repo = r._tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.to_string_lossy().into_owned();
    let key = bot::memory_ui::project_of(Some(&repo)).expect("repo key");
    r.sessions.set_backend(CID, "agy");
    r.sessions.save_pending_repo(CID, &repo);
    // Another channel on the same repo but a claude thread keeps its files.
    let other = CID + 1;
    r.sessions.prepare(other).unwrap();
    r.sessions.set_backend(other, "claude");
    r.sessions.save_pending_repo(other, &repo);
    let other_file = r.sessions.dir(other).join(bot::agy::acp::SESSION_FILE);
    fs::write(&other_file, "keep").unwrap();
    assert_eq!(r.backends.clear_agy_for_repo(&key), vec![CID]);
    assert!(!state.exists() && !agy_conversation_file(&r).exists());
    assert!(other_file.exists());
}

#[test]
fn agy_below_limit_sends_no_extra_prompt_and_counts_the_turn() {
    let (r, log, state) = rollover_rig(
        Script {
            used: Some(30_000),
            ..agy_ok("ok")
        },
        &rollover_state(2, 1000, None),
    );
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "ok");
    assert_eq!(prompts_of(&log, 0).len(), 1);
    let s = bot::claude::rollover::load_state(&state);
    assert_eq!((s.turn_base, s.prefix_tokens), (3, Some(30_000)));
}

#[test]
fn agy_old_thread_reopens_its_saved_session_and_keeps_the_id() {
    let (r, log) = agy(agy_ok("next"));
    r.sessions.prepare(CID).unwrap();
    fs::write(agy_conversation_file(&r), "\u{feff} old-acp \n").unwrap();
    assert_eq!(r.backends.run_agy_turn("go on", CID, JOB), "next");
    let load = log.lock().unwrap()[0].requests[1].clone();
    assert_eq!(load["method"], "session/load");
    assert_eq!(load["params"]["sessionId"], "old-acp");
    assert!(prompt_of(&log, 0).contains("go on"));
    assert_eq!(
        fs::read_to_string(agy_conversation_file(&r)).unwrap(),
        "\u{feff} old-acp \n",
        "a reopened session keeps its file"
    );
}

/// An expired id: the reopen fails, a new session opens and its id replaces the old one.
#[test]
fn agy_expired_session_falls_back_to_a_new_one_and_saves_it() {
    let (r, log) = agy(Script {
        load_fails: true,
        ..agy_ok("fresh")
    });
    r.sessions.prepare(CID).unwrap();
    fs::write(agy_conversation_file(&r), "gone").unwrap();
    assert_eq!(r.backends.run_agy_turn("hi", CID, JOB), "fresh");
    assert_eq!(
        methods_of(&log, 0)[1..3],
        ["session/load".to_owned(), "session/new".to_owned()]
    );
    assert_eq!(
        fs::read_to_string(agy_conversation_file(&r)).unwrap(),
        "acp-new"
    );
}

/// The thread's pick goes to the CLI (`models` block shape: `session/set_model`); the effort is
/// not sent when the session offers no `thought_level` select.
#[test]
fn agy_thread_model_pick_reaches_the_session() {
    let (r, log) = agy(agy_ok("ok"));
    r.threads.raw_write(CID, "model", "gemini-3.8-flash");
    r.threads.raw_write(CID, "effort", "high");
    r.backends.run_agy_turn("hi", CID, JOB);
    let set = log.lock().unwrap()[0]
        .requests
        .iter()
        .find(|q| q["method"] == "session/set_model")
        .cloned()
        .expect("set_model sent");
    assert_eq!(
        set["params"],
        json!({"sessionId": "acp-new", "modelId": "gemini-3.8-flash"})
    );
    assert!(!methods_of(&log, 0).contains(&"session/set_config_option".to_owned()));
}

#[test]
fn agy_command_setting_reaches_the_spawn() {
    let (r, log) = agy_with(&[("AGY_COMMAND", "  C:/tools/agy.exe ")], agy_ok("ok"));
    r.backends.run_agy_turn("hi", CID, JOB);
    assert_eq!(
        log.lock().unwrap()[0].launch.inputs.agy_command.as_deref(),
        Some("C:/tools/agy.exe")
    );
}

/// `authRequired` replies with the sign-in steps (`!agy login`) and saves no session.
#[test]
fn agy_auth_required_replies_with_the_sign_in_steps() {
    let (r, _) = agy(Script {
        auth: true,
        ..Script::default()
    });
    let reply = r.backends.run("agy", "hi", CID, JOB);
    assert!(reply.contains("!agy login"), "{reply}");
    assert!(!agy_conversation_file(&r).exists());
}

/// `authRequired` with the CLI's own "token may still be valid" log: a network note, no sign-in.
#[test]
fn agy_auth_required_with_a_network_log_says_network() {
    let (r, _) = agy(Script {
        auth: true,
        stderr: "refresh failed: token may still be valid".into(),
        ..Script::default()
    });
    let reply = r.backends.run_agy_turn("hi", CID, JOB);
    assert!(!reply.contains("!agy login <code>"), "{reply}");
    assert!(reply.contains("Google"), "{reply}");
}

#[test]
fn agy_session_dir_failure_is_the_reply_and_never_spawns() {
    let (r, log) = agy(agy_ok("never"));
    // A file where the thread's session dir must go.
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    fs::write(dir, "not a dir").unwrap();
    let reply = r.backends.run_agy_turn("hi", CID, JOB);
    assert!(
        reply.starts_with("❌ เกิดข้อผิดพลาดขณะสร้างโฟลเดอร์เซสชัน"),
        "{reply}"
    );
    assert!(log.lock().unwrap().is_empty());
}

#[test]
fn agy_spawn_failure_is_the_reply_and_saves_no_conversation() {
    let mut r = rig("");
    r.backends = r.backends.with_acp_spawn(Arc::new(|_launch, _procs| {
        Err(std::io::Error::other("spawn refused"))
    }));
    let reply = r.backends.run_agy_turn("hi", CID, JOB);
    assert!(reply.contains("spawn refused"), "{reply}");
    assert!(!agy_conversation_file(&r).exists());
}

/// The prompt answer's `usage` lands on the ledger row and the turn's token record.
#[test]
fn agy_turn_usage_lands_on_the_ledger_row_and_the_token_record() {
    let (_l, l) = ledger();
    let (r, _) = agy(Script {
        usage: Some(
            json!({"inputTokens": 100, "outputTokens": 20, "thoughtTokens": 5,
            "cachedReadTokens": 40, "totalTokens": 165}),
        ),
        ..agy_ok("hi")
    });
    let b = r.backends.with_ledger(l.clone());
    assert_eq!(b.run("agy", "p", CID, "a1-1"), "hi");
    let rows = l.rows(0);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(
        (
            rows[0].tokens.input,
            rows[0].tokens.output,
            rows[0].tokens.cache_read
        ),
        (100, 20, 40)
    );
    assert_eq!(rows[0].calls, 1);
}

// ── grok (the Grok CLI over ACP, docs/grok-cli.md) ─────────────────────

/// A rig whose Grok turns talk to the scripted ACP agent (Grok flavor: `authenticate`).
fn grok_with(pairs: &[(&str, &str)], script: Script) -> (Rig, AcpLog) {
    let mut r = rig_with(pairs, "", "");
    let log = AcpLog::default();
    r.backends = r.backends.with_grok_spawn(fake_acp(script, log.clone()));
    (r, log)
}

fn grok_ok(text: &str) -> Script {
    Script {
        auth_methods: vec!["cached_token", "grok.com"],
        ..agy_ok(text)
    }
}

fn grok_session_file(r: &Rig) -> PathBuf {
    r.sessions.dir(CID).join(bot::agy::acp::GROK_SESSION_FILE)
}

/// The shipped `GROK_DENY_TOOLS` default (docs/designs/cli-tool-trimming.md round 2).
const GROK_DEFAULT_DENY: [&str; 9] = [
    "send_feedback",
    "scheduler_create",
    "scheduler_delete",
    "scheduler_list",
    "workflow",
    "image_gen",
    "image_edit",
    "image_to_video",
    "reference_to_video",
];

/// The shipped default gives one `--deny <tool>` pair per entry, in order, all global flags
/// before the `agent` subcommand.
#[test]
fn grok_default_deny_list_gives_one_deny_pair_per_tool_before_agent() {
    let (r, log) = grok_with(&[], grok_ok("ok"));
    r.backends.run_grok_turn("hi", CID, JOB);
    let args = log.lock().unwrap()[0].launch.args.clone();
    let want: Vec<String> = GROK_DEFAULT_DENY
        .iter()
        .flat_map(|t| ["--deny".to_owned(), (*t).to_owned()])
        .collect();
    assert_eq!(args[3..3 + want.len()], want[..]);
    assert_eq!(
        args.iter().filter(|a| *a == "--deny").count(),
        GROK_DEFAULT_DENY.len()
    );
    assert_eq!(args[3 + want.len()..], ["agent", "stdio"].map(String::from));
}

/// Backend `grok` routes to the Grok turn: `grok --no-auto-update --permission-mode default
/// [--deny <tool>]... agent stdio`, `authenticate` with `cached_token`, the reply, the session
/// saved in its own file (never agy's).
#[test]
fn grok_turn_spawns_the_cli_authenticates_and_saves_its_session() {
    let (r, log) = grok_with(&[], grok_ok("สวัสดี grok"));
    assert_eq!(r.backends.run("grok", "hi", CID, JOB), "สวัสดี grok");
    let seen = log.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let args = &seen[0].launch.args;
    assert_eq!(
        args[..3],
        ["--no-auto-update", "--permission-mode", "default"].map(String::from)
    );
    assert_eq!(args[args.len() - 2..], ["agent", "stdio"].map(String::from));
    assert_eq!(seen[0].launch.cwd, r.sessions.dir(CID));
    assert_eq!(seen[0].launch.job_id.as_deref(), Some(JOB));
    let methods: Vec<_> = seen[0]
        .requests
        .iter()
        .map(|q| q["method"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        methods[..3],
        ["initialize", "authenticate", "session/new"].map(String::from)
    );
    assert_eq!(seen[0].requests[1]["params"]["methodId"], "cached_token");
    assert!(
        seen[0].requests[2]["params"].get("_meta").is_none(),
        "grok sends no _meta"
    );
    drop(seen);
    assert_eq!(
        fs::read_to_string(grok_session_file(&r)).unwrap(),
        "acp-new"
    );
    assert!(!agy_conversation_file(&r).exists());
}

/// The next turn reopens the saved session; the file keeps the id.
#[test]
fn grok_turn_reopens_the_saved_session() {
    let (r, log) = grok_with(&[], grok_ok("next"));
    r.sessions.prepare(CID).unwrap();
    fs::write(grok_session_file(&r), "old-grok").unwrap();
    assert_eq!(r.backends.run_grok_turn("go on", CID, JOB), "next");
    let load = log.lock().unwrap()[0]
        .requests
        .iter()
        .find(|q| q["method"] == "session/load")
        .cloned()
        .expect("reopen sent");
    assert_eq!(load["params"]["sessionId"], "old-grok");
    assert!(!methods_of(&log, 0).contains(&"session/new".to_owned()));
    assert_eq!(
        fs::read_to_string(grok_session_file(&r)).unwrap(),
        "old-grok"
    );
}

/// `GROK_DENY_TOOLS` becomes one `--deny` each before `agent`; `GROK_COMMAND` reaches the spawn.
#[test]
fn grok_deny_tools_and_command_reach_the_spawn() {
    let (r, log) = grok_with(
        &[
            ("GROK_DENY_TOOLS", "web_search, send_feedback"),
            ("GROK_COMMAND", " C:/tools/grok.exe "),
        ],
        grok_ok("ok"),
    );
    r.backends.run_grok_turn("hi", CID, JOB);
    let seen = log.lock().unwrap();
    let args = &seen[0].launch.args;
    assert_eq!(
        args[3..7],
        ["--deny", "web_search", "--deny", "send_feedback"].map(String::from)
    );
    assert_eq!(args[7..], ["agent", "stdio"].map(String::from));
    assert_eq!(
        seen[0].launch.inputs.grok_command.as_deref(),
        Some("C:/tools/grok.exe")
    );
}

/// An empty `GROK_DENY_TOOLS` denies nothing.
#[test]
fn grok_empty_deny_list_adds_no_deny_flag() {
    let (r, log) = grok_with(&[("GROK_DENY_TOOLS", "")], grok_ok("ok"));
    r.backends.run_grok_turn("hi", CID, JOB);
    assert!(
        !log.lock().unwrap()[0]
            .launch
            .args
            .contains(&"--deny".to_owned())
    );
}

/// The child env carries the Grok feature switches (`grok::feature_env`) and the lounge URL.
#[test]
fn grok_child_env_carries_the_feature_switches() {
    let (r, log) = grok_with(&[], grok_ok("ok"));
    r.backends.run_grok_turn("hi", CID, JOB);
    let env = log.lock().unwrap()[0].launch.env.clone();
    for pair in bot::grok::feature_env() {
        assert!(env.contains(&pair), "{pair:?} missing");
    }
    assert!(
        env.iter()
            .any(|(k, v)| k == bot::agy::LOUNGE_URL_ENV && v.ends_with("/api/lounge"))
    );
}

/// `authRequired` replies with the `!grok login` hint and saves no session.
#[test]
fn grok_auth_required_replies_with_the_login_hint() {
    let (r, _) = grok_with(
        &[],
        Script {
            auth: true,
            ..grok_ok("")
        },
    );
    let reply = r.backends.run("grok", "hi", CID, JOB);
    assert!(reply.contains("!grok login"), "{reply}");
    assert!(!reply.contains("!agy"), "{reply}");
    assert!(!grok_session_file(&r).exists());
}

/// `empty response from model` is the owner-readable empty-answer note, an error result.
#[test]
fn grok_empty_answer_is_a_readable_note() {
    let (r, _) = grok_with(
        &[],
        Script {
            empty: true,
            ..grok_ok("")
        },
    );
    let reply = r.backends.run_grok_turn("hi", CID, JOB);
    assert_eq!(reply, "⚠️ Grok ไม่ตอบอะไรกลับมา ลองส่งใหม่");
}

/// Past `GROK_TIMEOUT_MS` the turn sends `session/cancel` and replies with the timeout note.
#[test]
fn grok_timeout_cancels_and_names_the_setting() {
    let (r, log) = grok_with(
        &[("GROK_TIMEOUT_MS", "1000")],
        Script {
            hang: true,
            ..grok_ok("")
        },
    );
    let reply = r.backends.run_grok_turn("hi", CID, JOB);
    assert!(
        reply.starts_with("⏱️") && reply.contains("GROK_TIMEOUT_MS"),
        "{reply}"
    );
    assert!(methods_of(&log, 0).contains(&"session/cancel".to_owned()));
}

/// Usage from `_meta.usage` lands on the ledger row under backend `grok`.
#[test]
fn grok_turn_usage_lands_on_the_ledger_row() {
    let (_l, l) = ledger();
    let (r, _) = grok_with(
        &[],
        Script {
            meta_usage: Some(json!({"inputTokens": 140, "outputTokens": 20,
                "cachedReadTokens": 40, "modelCalls": 2})),
            ..grok_ok("hi")
        },
    );
    let b = r.backends.with_ledger(l.clone());
    assert_eq!(b.run("grok", "p", CID, "g1-1"), "hi");
    let rows = l.rows(0);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0].backend, "grok");
    assert_eq!(
        (
            rows[0].tokens.input,
            rows[0].tokens.output,
            rows[0].tokens.cache_read
        ),
        (100, 20, 40)
    );
}

/// A missing `grok` exe names the backend and the install hint.
#[test]
fn grok_spawn_not_found_names_the_install_hint() {
    let mut r = rig("");
    r.backends = r.backends.with_grok_spawn(Arc::new(|_launch, _procs| {
        Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no grok"))
    }));
    let reply = r.backends.run_grok_turn("hi", CID, JOB);
    assert!(
        reply.contains("Grok") && reply.contains("GROK_COMMAND"),
        "{reply}"
    );
    assert!(!grok_session_file(&r).exists());
}

/// A ping runs in a throwaway dir, removed after the turn.
#[test]
fn grok_ping_runs_in_a_throwaway_dir() {
    let (r, log) = grok_with(&[], grok_ok("pong"));
    assert_eq!(r.backends.run_grok_turn("ping", CID, JOB), "pong");
    let seen = log.lock().unwrap();
    assert_ne!(seen[0].launch.cwd, r.sessions.dir(CID));
    assert!(!seen[0].launch.cwd.exists());
}

// ── codex (ChatGPT through `codex app-server`, docs/codex-cli.md) ─────────────

/// What the scripted `codex app-server` answers.
#[derive(Clone, Default)]
struct CodexScript {
    reply: String,
    /// `thread/start` answers a sign-in error.
    auth: bool,
    /// `turn/start` never completes until `turn/interrupt`.
    hang: bool,
    /// The turn ends with a `usageLimitExceeded` error.
    usage_limit: bool,
    /// `account/rateLimits/read` primary / secondary `usedPercent`.
    used: (f64, f64),
}

fn codex_ok(text: &str) -> CodexScript {
    CodexScript {
        reply: text.into(),
        used: (12.4, 40.0),
        ..CodexScript::default()
    }
}

const CODEX_RESET_5H: i64 = 1_796_468_324;
const CODEX_RESET_7D: i64 = 1_797_055_124;

/// The scripted app-server: one JSON object per line, no `jsonrpc` field.
fn fake_codex(script: CodexScript, log: AcpLog) -> Arc<bot::agy::acp::Spawn> {
    use std::io::{BufRead, BufReader, Write};
    Arc::new(move |launch, _procs| {
        let (client_in, mut to_client) = std::io::pipe()?;
        let (server_in, client_out) = std::io::pipe()?;
        let index = {
            let mut l = log.lock().unwrap();
            l.push(AcpSeen {
                launch: launch.clone(),
                requests: Vec::new(),
            });
            l.len() - 1
        };
        let (s, log) = (script.clone(), log.clone());
        std::thread::spawn(move || {
            let mut lines = BufReader::new(server_in).lines();
            let mut send = |v: Value| {
                // silent-ok: the client may have closed already
                let _ = writeln!(to_client, "{v}");
            };
            let done = |status: &str, error: Value| {
                json!({"method": "turn/completed", "params": {"threadId": "th-new",
                    "turn": {"id": "t-1", "status": status, "items": [], "error": error}}})
            };
            while let Some(Ok(line)) = lines.next() {
                let req: Value = serde_json::from_str(&line).unwrap();
                let Some(method) = req["method"].as_str().map(str::to_owned) else {
                    continue;
                };
                log.lock().unwrap()[index].requests.push(req.clone());
                if req.get("id").is_none() {
                    continue;
                }
                let ok = |r: Value| json!({"id": req["id"], "result": r});
                let err = |code: i64, m: &str| json!({"id": req["id"], "error": {"code": code, "message": m}});
                match method.as_str() {
                    "initialize" => send(ok(
                        json!({"userAgent": "codex/0.173.0", "platformOs": "windows"}),
                    )),
                    "model/list" => send(ok(json!({"data": [
                        {"id": "gpt-6.2-sol", "displayName": "GPT-6.2-Sol", "isDefault": true,
                            "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "high"}]},
                        {"id": "gpt-9-test", "displayName": "GPT-9 Test",
                            "supportedReasoningEfforts": [{"reasoningEffort": "low"}]}],
                        "nextCursor": null}))),
                    "thread/start" if s.auth => send(err(-32600, "Not logged in: run codex login")),
                    "thread/start" => send(ok(json!({"thread": {"id": "th-new"}}))),
                    "thread/resume" => {
                        send(ok(json!({"thread": {"id": req["params"]["threadId"]}})))
                    }
                    "turn/start" => {
                        let thread = req["params"]["threadId"].clone();
                        send(ok(json!({"turn": {"id": "t-1", "status": "inProgress"}})));
                        if s.hang {
                            continue;
                        }
                        let note = |m: &str, p: Value| {
                            let mut p = p;
                            p["threadId"] = thread.clone();
                            json!({"method": m, "params": p})
                        };
                        if s.usage_limit {
                            send(note(
                                "error",
                                json!({"willRetry": false, "error": {
                                "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded"}}),
                            ));
                        } else {
                            send(note(
                                "item/agentMessage/delta",
                                json!({"itemId": "m1", "delta": s.reply}),
                            ));
                            send(note(
                                "item/completed",
                                json!({"item": {"type": "agentMessage",
                                "id": "m1", "phase": "final_answer", "text": s.reply}}),
                            ));
                            send(note(
                                "thread/tokenUsage/updated",
                                json!({"tokenUsage": {"last": {
                                "inputTokens": 140, "cachedInputTokens": 40, "cacheWriteInputTokens": 0,
                                "outputTokens": 20, "reasoningOutputTokens": 5}}}),
                            ));
                        }
                        let mut d = done(
                            if s.usage_limit { "failed" } else { "completed" },
                            Value::Null,
                        );
                        d["params"]["threadId"] = thread;
                        send(d);
                    }
                    "turn/interrupt" => {
                        send(ok(json!({})));
                        send(done("interrupted", Value::Null));
                    }
                    "account/rateLimits/read" => send(ok(json!({"rateLimits": {
                        "primary": {"usedPercent": s.used.0, "windowDurationMins": 300, "resetsAt": CODEX_RESET_5H},
                        "secondary": {"usedPercent": s.used.1, "windowDurationMins": 10080, "resetsAt": CODEX_RESET_7D}}}))),
                    _ => send(err(-32601, "Method not found")),
                }
            }
        });
        Ok(bot::agy::acp::Conn {
            reader: Box::new(BufReader::new(client_in)),
            writer: Box::new(client_out),
            pid: None,
            stderr: Arc::new(Mutex::new(String::new())),
            wait: Box::new(|_| Some(0)),
            kill: Box::new(|| {}),
        })
    })
}

fn codex_with(pairs: &[(&str, &str)], script: CodexScript) -> (Rig, AcpLog) {
    let mut r = rig_with(pairs, "", "");
    let log = AcpLog::default();
    r.backends = r.backends.with_codex_spawn(fake_codex(script, log.clone()));
    (r, log)
}

fn codex_thread_file(r: &Rig) -> PathBuf {
    r.sessions
        .dir(CID)
        .join(bot::codex::app_server::THREAD_FILE)
}

fn request_of(log: &AcpLog, method: &str) -> Option<Value> {
    log.lock().unwrap()[0]
        .requests
        .iter()
        .find(|q| q["method"] == method)
        .cloned()
}

/// Backend `codex` routes to the codex turn: `codex app-server`, handshake, `model/list`, a new
/// thread saved, the reply, then `account/rateLimits/read` on the same process.
#[test]
fn codex_turn_replies_and_saves_its_thread() {
    let (r, log) = codex_with(&[], codex_ok("สวัสดี codex"));
    assert_eq!(r.backends.run("codex", "hi", CID, JOB), "สวัสดี codex");
    assert_eq!(
        methods_of(&log, 0),
        [
            "initialize",
            "initialized",
            "model/list",
            "thread/start",
            "turn/start",
            "account/rateLimits/read"
        ]
        .map(String::from)
    );
    let seen = log.lock().unwrap();
    assert_eq!(seen[0].launch.args, ["app-server"]);
    assert_eq!(seen[0].launch.cwd, r.sessions.dir(CID));
    assert_eq!(seen[0].launch.job_id.as_deref(), Some(JOB));
    drop(seen);
    assert_eq!(fs::read_to_string(codex_thread_file(&r)).unwrap(), "th-new");
}

/// The next turn resumes the saved thread; no `thread/start`, the file keeps the id.
#[test]
fn codex_turn_resumes_the_saved_thread() {
    let (r, log) = codex_with(&[], codex_ok("next"));
    r.sessions.prepare(CID).unwrap();
    fs::write(codex_thread_file(&r), "th-old").unwrap();
    assert_eq!(r.backends.run_codex_turn("go on", CID, JOB), "next");
    let resume = request_of(&log, "thread/resume").expect("resume sent");
    assert_eq!(resume["params"]["threadId"], "th-old");
    assert!(!methods_of(&log, 0).contains(&"thread/start".to_owned()));
    assert_eq!(
        request_of(&log, "turn/start").unwrap()["params"]["threadId"],
        "th-old"
    );
    assert_eq!(fs::read_to_string(codex_thread_file(&r)).unwrap(), "th-old");
}

/// `CODEX_CONFIG_OVERRIDES` become `-c` args before `app-server`; sandbox, approval policy, web
/// search and disabled features reach the thread `config`; `CODEX_COMMAND` reaches the spawn.
#[test]
fn codex_overrides_and_thread_config_reach_the_spawn() {
    let (r, log) = codex_with(
        &[
            (
                "CODEX_CONFIG_OVERRIDES",
                "model_verbosity=\"low\", hide_agent_reasoning=true",
            ),
            ("CODEX_DISABLED_FEATURES", "image_generation"),
            ("CODEX_WEB_SEARCH", "disabled"),
            ("CODEX_SANDBOX", "read-only"),
            ("CODEX_COMMAND", " C:/tools/codex.cmd "),
        ],
        codex_ok("ok"),
    );
    r.backends.run_codex_turn("hi", CID, JOB);
    let seen = log.lock().unwrap();
    assert_eq!(
        seen[0].launch.args,
        [
            "-c",
            "model_verbosity=\"low\"",
            "-c",
            "hide_agent_reasoning=true",
            "app-server"
        ]
    );
    assert_eq!(
        seen[0].launch.inputs.codex_command.as_deref(),
        Some("C:/tools/codex.cmd")
    );
    drop(seen);
    let start = request_of(&log, "thread/start").unwrap();
    let p = &start["params"];
    assert_eq!(p["sandbox"], "read-only");
    assert_eq!(p["approvalPolicy"], "never");
    assert_eq!(p["cwd"], r.sessions.dir(CID).to_string_lossy().as_ref());
    assert_eq!(p["config"]["web_search"], "disabled");
    assert_eq!(p["config"]["features"]["image_generation"], false);
    assert_eq!(p["config"]["features"]["goals"], false);
}

/// The child env never carries `CODEX_WINDOWS_REGISTERED_CORE` (any case); the lounge URL does.
#[test]
fn codex_child_env_drops_the_windows_core_var() {
    let env = bot::codex::child_env(vec![
        ("codex_windows_registered_core".into(), "1".into()),
        ("CODEX_WINDOWS_REGISTERED_CORE".into(), "1".into()),
        ("CODEX_HOME".into(), "C:/example/.codex".into()),
    ]);
    assert_eq!(
        env,
        [("CODEX_HOME".to_owned(), "C:/example/.codex".to_owned())]
    );
    let (r, log) = codex_with(&[], codex_ok("ok"));
    r.backends.run_codex_turn("hi", CID, JOB);
    let env = log.lock().unwrap()[0].launch.env.clone();
    assert!(
        !env.iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("CODEX_WINDOWS_REGISTERED_CORE"))
    );
    assert!(
        env.iter()
            .any(|(k, v)| k == bot::agy::LOUNGE_URL_ENV && v.ends_with("/api/lounge"))
    );
}

/// The dashboard pick (model + listed effort) reaches `thread/start` and `turn/start`.
#[test]
fn codex_pick_reaches_the_thread_and_the_turn() {
    use bot::model_resolve::ModelStore;
    let (r, log) = codex_with(&[], codex_ok("ok"));
    let store = bot::codex::profile::DbStore::new(
        common::store::open(&r._tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        "",
    );
    store.set(Some("gpt-6-luna"), Some("max")).unwrap();
    r.backends.run_codex_turn("hi", CID, JOB);
    assert_eq!(
        request_of(&log, "thread/start").unwrap()["params"]["model"],
        "gpt-6-luna"
    );
    let turn = request_of(&log, "turn/start").unwrap();
    assert_eq!(turn["params"]["model"], "gpt-6-luna");
    assert_eq!(turn["params"]["effort"], "max");
}

/// A sign-in error on `thread/start` replies with the `!codex login` hint and saves no thread.
#[test]
fn codex_auth_error_replies_with_the_login_hint() {
    let (r, _) = codex_with(
        &[],
        CodexScript {
            auth: true,
            ..codex_ok("")
        },
    );
    let reply = r.backends.run("codex", "hi", CID, JOB);
    assert!(
        reply.starts_with("❌") && reply.contains("!codex login"),
        "{reply}"
    );
    assert!(!codex_thread_file(&r).exists());
}

/// Past `CODEX_TIMEOUT_MS` the turn sends `turn/interrupt` and replies with the timeout note.
#[test]
fn codex_timeout_interrupts_and_names_the_setting() {
    let (r, log) = codex_with(
        &[("CODEX_TIMEOUT_MS", "1000")],
        CodexScript {
            hang: true,
            ..codex_ok("")
        },
    );
    let reply = r.backends.run_codex_turn("hi", CID, JOB);
    assert!(
        reply.starts_with("⏱️") && reply.contains("CODEX_TIMEOUT_MS"),
        "{reply}"
    );
    let interrupt = request_of(&log, "turn/interrupt").expect("interrupt sent");
    assert_eq!(interrupt["params"]["turnId"], "t-1");
}

/// `usageLimitExceeded` is the usage-limit reply with the spent window's reset.
#[test]
fn codex_usage_limit_names_the_reset() {
    let (r, _) = codex_with(
        &[],
        CodexScript {
            usage_limit: true,
            used: (100.0, 55.0),
            ..codex_ok("")
        },
    );
    let reply = r.backends.run_codex_turn("hi", CID, JOB);
    assert!(reply.starts_with("❌"), "{reply}");
    assert!(
        reply.contains(&format!("<t:{CODEX_RESET_5H}:R>")),
        "{reply}"
    );
}

/// The usage of the turn lands on the ledger row under backend `codex`.
#[test]
fn codex_turn_usage_lands_on_the_ledger_row() {
    let (_l, l) = ledger();
    let (r, _) = codex_with(&[], codex_ok("hi"));
    let b = r.backends.with_ledger(l.clone());
    assert_eq!(b.run("codex", "p", CID, "c1-1"), "hi");
    let rows = l.rows(0);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0].backend, "codex");
    assert_eq!(
        (
            rows[0].tokens.input,
            rows[0].tokens.output,
            rows[0].tokens.cache_read
        ),
        (100, 20, 40)
    );
}

/// The 5h / 7d bars of a codex thread come from the turn's `account/rateLimits/read`; the ⏳
/// card's meter and the summary card's `usage_limits` read the same resolver.
#[test]
fn codex_usage_bars_agree_on_both_cards() {
    let (r, _) = codex_with(&[], codex_ok("ok"));
    assert_eq!(r.backends.usage_limits("codex", CID), None, "no read yet");
    r.backends.run_codex_turn("hi", CID, JOB);
    let want = Some(bot::claude::usage::Limits {
        five_hour: Some(12),
        seven_day: Some(40),
        resets: bot::claude::usage::Resets {
            five_hour: Some(CODEX_RESET_5H),
            seven_day: Some(CODEX_RESET_7D),
            month: None,
        },
        ..Default::default()
    });
    let meter = (r.backends.card_meter("codex", CID).usage)();
    assert_eq!(meter, want, "the ⏳ card's bars");
    assert_eq!(
        r.backends.usage_limits("codex", CID),
        want,
        "the summary card's bars"
    );
    assert_eq!(
        r.backends.codex_limits("agy"),
        None,
        "other backends get none"
    );
}

/// A missing `codex` exe names the backend and the install hint.
#[test]
fn codex_spawn_not_found_names_the_install_hint() {
    let mut r = rig("");
    r.backends = r.backends.with_codex_spawn(Arc::new(|_launch, _procs| {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no codex",
        ))
    }));
    let reply = r.backends.run_codex_turn("hi", CID, JOB);
    assert!(reply.contains("CODEX_COMMAND"), "{reply}");
    assert!(!codex_thread_file(&r).exists());
}

/// A ping dir that is already gone when the turn ends is only a warning: the reply stands.
#[test]
fn agy_ping_dir_removed_by_the_cli_still_returns_the_reply() {
    let (r, log) = agy(Script {
        remove_cwd: true,
        ..agy_ok("pong")
    });
    assert_eq!(r.backends.run_agy_turn("ping", CID, JOB), "pong");
    let seen = log.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].launch.cwd.exists());
}

/// The job consumer reads `Backends` only through `RunBackend`: every hook delegates to the
/// inherent method (a fresh rig: nothing stashed, settings defaults).
#[test]
fn the_run_backend_trait_delegates_to_backends() {
    use bot::jobs::RunBackend;
    // A dead agy path: the agy usage probe must find no CLI (never the machine's real one).
    let dead = std::env::temp_dir().join("no-such-dir").join("agy");
    let r = rig_with(&[("AGY_COMMAND", dead.to_str().unwrap())], "", "");
    let b: &dyn RunBackend = &r.backends;
    assert!(!b.take_invalidated(CID));
    assert_eq!(b.rules_text(), r.backends.rules_text());
    assert_eq!(
        b.prime_sections("claude"),
        r.backends.prime_sections("claude")
    );
    assert_eq!(b.reply_language(), r.backends.reply_language());
    assert!(b.lounge().is_none() && b.ledger().is_none());
    assert_eq!(b.auto_followup(), r.backends.auto_followup());
    assert!(b.card_meter("anvil", CID).is_some());
    assert_eq!(b.take_turn_stats(JOB), None);
    assert_eq!(b.usage_limits("agy", CID), None);
    assert!(b.take_trip(JOB).is_none() && b.take_bsk_request(CID).is_none());
    assert!(b.take_followups(CID).is_empty() && b.take_asks(CID).is_empty());
    assert!(b.take_sent_files(CID).is_empty());
    assert_eq!(b.take_turn_tokens(JOB), Value::Null);
    assert!(b.take_job_logs(JOB).is_none());
}

/// Owner bug 2026-11-04 (thread TH04): a harness thread ran `cc` at medium, the
/// dashboard effort moved to max, and the thread's next turn ran max. The first turn pins the
/// effort it ran; the dashboard pick reaches new threads only, and every renderer agrees.
#[test]
fn a_harness_thread_keeps_the_effort_its_first_turn_ran_after_a_dashboard_effort_pick() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!("[anvil]\ndefault_profile = \"box\"\n\n{TWO_PROFILES}"),
    );
    let (_l, l) = ledger();
    let backends = r.backends.with_ledger(l.clone());
    let pin_file = |cid: u64| {
        fs::read_to_string(r.sessions.dir(cid).join(bot::profiles::EFFORT_FILE))
            .unwrap()
            .trim()
            .to_string()
    };
    backends.run("anvil", "hi", CID, "j-1");
    assert_eq!(pin_file(CID), "box:high");
    // Production has one store; the fake keeps the badge's pins apart from the turn's files.
    r.threads
        .raw_write(CID, bot::profiles::EFFORT_PIN, "box:high");
    r.threads.raw_write(CID, "profile", "box");
    bot::profiles::Profiles::new(&r._tmp.path().join("config.toml"), "")
        .set_effort("box", Some("max"))
        .unwrap();
    backends.run("anvil", "again", CID, "j-2");
    backends.run("anvil", "hi", CID + 1, "j-3");
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(
        env_of(&seen[1], "SAENGHARNESS_LLM_EFFORT").as_deref(),
        Some("high")
    );
    assert_eq!(
        env_of(&seen[2], "SAENGHARNESS_LLM_EFFORT").as_deref(),
        Some("max")
    );
    assert_eq!(pin_file(CID), "box:high");
    assert_eq!(pin_file(CID + 1), "box:max");
    assert_eq!(backends.badge_pick("anvil", CID).1.as_deref(), Some("high"));
    let rows = l.rows(0);
    let effort = |job: &str| {
        rows.iter()
            .find(|row| row.job_id == job)
            .unwrap_or_else(|| panic!("no ledger row {job}: {rows:#?}"))
            .effort
            .clone()
    };
    assert_eq!(effort("j-2").as_deref(), Some("high"));
    assert_eq!(effort("j-3").as_deref(), Some("max"));
}

#[test]
fn a_profile_switch_runs_the_new_profiles_effort_and_repins_it() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(&r, TWO_PROFILES);
    let pin_file = || {
        fs::read_to_string(r.sessions.dir(CID).join(bot::profiles::EFFORT_FILE))
            .unwrap()
            .trim()
            .to_string()
    };
    r.backends.run("anvil", "hi", CID, JOB);
    assert_eq!(pin_file(), "deepseek:");
    // What `!model box` writes.
    fs::write(r.sessions.dir(CID).join("profile.txt"), "box").unwrap();
    r.backends.run("anvil", "again", CID, JOB);
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(env_of(&seen[0], "SAENGHARNESS_LLM_EFFORT"), None);
    assert_eq!(
        env_of(&seen[1], "SAENGHARNESS_LLM_EFFORT").as_deref(),
        Some("high")
    );
    assert_eq!(pin_file(), "box:high");
}

#[test]
fn a_ping_or_a_named_profile_turn_neither_writes_nor_reads_the_effort_pin() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(&r, TWO_PROFILES);
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(bot::profiles::EFFORT_FILE);
    fs::write(&file, "box:low").unwrap();
    r.backends.run("anvil:box", "hi", CID, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_LLM_EFFORT").as_deref(),
        Some("high")
    );
    assert_eq!(fs::read_to_string(&file).unwrap().trim(), "box:low");
    r.backends.run("anvil", "ping", CID + 1, JOB);
    assert!(
        !r.sessions
            .dir(CID + 1)
            .join(bot::profiles::EFFORT_FILE)
            .exists()
    );
}

/// Anvil step 4: DeepSeek-V4-Pro takes no image input (DeepSeek docs: Vision "Not supported"), so
/// its turns get `HARNESS_VISION=false` while `[anvil] vision` stays on for every other profile.
#[test]
fn a_text_only_model_gets_vision_off_whatever_the_switch_says() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}\n[profile_pro]\nprovider = \"deepseek\"\nmodel = \"deepseek-v4-pro\"\n"
        ),
    );
    r.backends.run("anvil:pro", "hi", CID, JOB);
    r.backends.run("anvil:deepseek", "hi", CID + 1, JOB);
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(flag(&seen[0].args, "--model"), Some("deepseek-v4-pro"));
    assert_eq!(env_of(&seen[0], "HARNESS_VISION").as_deref(), Some("false"));
    assert_eq!(env_of(&seen[1], "HARNESS_VISION").as_deref(), Some("true"));
}

// ── OpenCode Go bars (docs/opencode-go.md#usage-bars-owner-2026-11-11) ──

/// The Go lane's bars: the gateway on a port nothing answers (so the probe falls through) and the
/// bot's own ledger over the plan's shares — one resolver, read once a minute.
#[test]
fn opencode_windows_draw_the_ledger_when_the_gateway_answers_nothing() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_opencode_go]
base_url = \"http://127.0.0.1:1/v1\"
api_key = \"sk-go\"

[profile_go]
provider = \"opencode_go\"
model = \"deepseek-v4.1-flash\"
"
        ),
    );
    let (_l, l) = ledger();
    let now = chrono::Utc::now().timestamp();
    let row = |cost: f64| bot::turn_usage::Row {
        ts: now - 60,
        channel_id: CID,
        job_id: "j-go".into(),
        backend: "anvil".into(),
        model: Some("deepseek-v4.1-flash".into()),
        status: "ok".into(),
        cost_usd: Some(cost),
        ..Default::default()
    };
    l.record(&row(4.0));
    l.record(&bot::turn_usage::Row {
        status: "error".into(),
        cost_usd: Some(9.0),
        ..row(0.0)
    });
    r.threads.raw_write(CID, "profile", "go");
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "go\n").unwrap();
    let backends = r.backends.with_ledger(l);

    // A thread without a Go profile (no profile at all, or the deepseek one) never asks.
    assert_eq!(backends.opencode_windows("anvil", 9_999), None);
    assert_eq!(backends.opencode_windows("no-such-backend", CID), None);

    let windows = backends
        .opencode_windows("anvil", CID)
        .expect("ledger bars");
    // $4 of the $20 plan: 100 % of the 5-hour share ($4), 40 % of the week's $10, 20 % of the
    // month. The error row is skipped.
    assert_eq!(windows.five_hour, Some(100));
    assert_eq!(windows.seven_day, Some(40));
    assert_eq!(windows.month, Some(20));
    // The answer is cached for the minute: a second read is the same value, no new probe.
    assert_eq!(backends.opencode_windows("anvil", CID), Some(windows));
}

/// The ⏳ card of a Go thread draws the same three bars the summary card does (owner 2026-11-12:
/// the card showed none — its meter read only the cc-api account): `card_meter` snapshots
/// `opencode_windows` once, and the summary's `usage_limits` agrees with it.
#[test]
fn an_opencode_go_card_meter_draws_the_three_bars() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_opencode_go]
base_url = \"http://127.0.0.1:1/v1\"
api_key = \"sk-go\"

[profile_go]
provider = \"opencode_go\"
model = \"deepseek-v4.1-flash\"
"
        ),
    );
    let (_l, l) = ledger();
    l.record(&bot::turn_usage::Row {
        ts: chrono::Utc::now().timestamp() - 60,
        channel_id: CID,
        job_id: "j-go".into(),
        backend: "anvil".into(),
        model: Some("deepseek-v4.1-flash".into()),
        status: "ok".into(),
        cost_usd: Some(2.0),
        ..Default::default()
    });
    r.threads.raw_write(CID, "profile", "go");
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "go\n").unwrap();
    let backends = r.backends.with_ledger(l);

    // $2 of the $20 plan: 50 % of the 5-hour share, 20 % of the week's, 10 % of the month.
    let bars = Some(bot::claude::usage::Limits {
        five_hour: Some(50),
        seven_day: Some(20),
        month: Some(10),
        scoped: None,
        resets: Default::default(),
    });
    let meter = backends.card_meter("anvil", CID);
    assert_eq!((meter.usage)(), bars, "the ⏳ card's bars");
    assert_eq!(
        backends.usage_limits("anvil", CID),
        bars,
        "the summary card reads the same resolver"
    );
}

/// The same resolver off a runtime that *is* there: the probe runs on its own thread (so a 5 s
/// gateway timeout cannot stall the card), and a Go thread with no ledger and no answer draws
/// nothing rather than guessing.
#[test]
fn opencode_windows_probe_runs_on_a_thread_and_answers_nothing_without_a_ledger() {
    let r = rig_with(&[], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_opencode_go]
base_url = \"http://127.0.0.1:1/v1\"
api_key = \"sk-go\"

[profile_go]
provider = \"opencode_go\"
model = \"deepseek-v4.1-flash\"
"
        ),
    );
    r.threads.raw_write(CID, "profile", "go");
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "go\n").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(
        rt.block_on(async { r.backends.opencode_windows("anvil", CID) }),
        None
    );
}

// ── several job ids in one prompt (owner 2026-11-15) ─────────────────────────

/// The thread's bound repo key for jobs `ids` (each with its own thread and answer), and the rig
/// whose `inject` reads them. The rig's channel is bound to a temp folder whose key is that repo.
fn job_rig(ids: &[(&str, u64, &str)]) -> (Rig, tempfile::TempDir) {
    crate::fake::log_sink();
    let mem = tempfile::tempdir().unwrap();
    let db = mem.path().join("memory.db");
    let inject = Arc::new(MemoryInject::open(&db, Arc::new(settings(&[]))).unwrap());
    let r = rig_parts(
        &[],
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(|_spec, _procs, _hooks| Err(bot::runner::RunError::Other("unused".into()))),
        Some(inject),
    );
    let repo = mem.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.to_string_lossy().into_owned();
    r.sessions.save_pending_repo(CID, &repo);
    let key = bot::memory_ui::project_of(Some(&repo)).expect("a repo key");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(bot::session::transcript::SCHEMA)
        .unwrap();
    for (id, channel, answer) in ids {
        conn.execute(
            "INSERT INTO registry_turns (job_id, channel_id, repo_key, backend, status, ts, prompt,
             result, is_new_thread, followup_attempt, repo_map_chars, carryover_chars,
             memory_chars, usable_for_instruction, signature, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'anvil', 'error', 1699963200, 'the request', ?4, 0, 0, 0, 0,
             0, 0, 's', 1, 1)",
            rusqlite::params![id, *channel as i64, key, answer],
        )
        .unwrap();
    }
    (r, mem)
}

/// Owner 2026-11-15: a prompt naming two jobs (`continue Job 06adde15 and then Job 64181672`)
/// carries BOTH jobs' memory, in the order the owner named them; a repeated id adds no second
/// block. Before: `job_ref` read the first id only, the second job reached the model blind.
#[test]
fn a_prompt_naming_two_jobs_carries_both_jobs_memory_in_order() {
    let (r, _mem) = job_rig(&[
        ("06adde15", 501, "merge answer ORCHID-1"),
        ("64181672", 502, "docs answer ORCHID-2"),
    ]);
    let prompt = "continue Job 06adde15 and then Job 64181672 (and job 06adde15 again)";
    let suffix = r.backends.memory_suffix(prompt, CID, false, JOB);
    let first = suffix.find("## Job `06adde15`").expect(&suffix);
    let second = suffix.find("## Job `64181672`").expect(&suffix);
    assert!(first < second, "named order kept: {suffix}");
    assert!(
        suffix.contains("ORCHID-1") && suffix.contains("ORCHID-2"),
        "{suffix}"
    );
    assert_eq!(suffix.matches("## Job `06adde15`").count(), 1, "{suffix}");
}

/// Owner 2026-11-15: the scope check covers every named id, not the first: this repo's job
/// first and an unknown one second still holds (on the unknown id); each foreign id is held in
/// turn, and the replay that follows the owner's ✅ on each passes once.
#[test]
fn the_job_hold_checks_every_named_id_one_card_at_a_time() {
    let (r, _mem) = job_rig(&[("06adde15", 501, "ours")]);
    let ours_then_unknown = "continue job 06adde15 then job deadbeef";
    assert_eq!(
        r.backends.held_job(ours_then_unknown, CID).as_deref(),
        Some("deadbeef"),
        "the second id is not this repo's"
    );
    // Two foreign ids: the first is held; once the owner's ✅ approves it, the replayed prompt
    // stops on the second; approving that one too lets the prompt through.
    let two_unknown = "compare job aaaa1111 with job bbbb2222";
    assert_eq!(
        r.backends.held_job(two_unknown, CID).as_deref(),
        Some("aaaa1111")
    );
    r.sessions.hold_job(CID, "aaaa1111", two_unknown).unwrap();
    assert!(r.sessions.approve_held_job(CID, "aaaa1111"));
    assert_eq!(
        r.backends.held_job(two_unknown, CID).as_deref(),
        Some("bbbb2222")
    );
    r.sessions.hold_job(CID, "bbbb2222", two_unknown).unwrap();
    assert!(r.sessions.approve_held_job(CID, "bbbb2222"));
    assert_eq!(r.backends.held_job(two_unknown, CID), None, "both approved");
    // The approvals are spent by that one run: the same prompt holds again.
    assert_eq!(
        r.backends.held_job(two_unknown, CID).as_deref(),
        Some("aaaa1111")
    );
}

/// Owner 2026-11-24 (docs/goal.md, docs/watch.md): one goal-loop turn may not outlive the loop's
/// wall-clock deadline. A `GoalLoop` job in a thread whose repo goal has its loop on gets the long
/// cap cut to the time left until `loop_until`, floored at `goal::TURN_DEADLINE_FLOOR_S`; an owner
/// turn, a loop without a deadline or a stopped loop keep their caps.
#[test]
fn a_goal_loop_turn_watchdog_ends_at_the_loop_deadline() {
    use bot::dispatch::TurnKind;
    let mut r = rig("");
    let goals = Arc::new(
        bot::goal::Goals::open(&r._tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap(),
    );
    r.backends = r.backends.with_goals(Some(goals.clone()));
    let repo = r._tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    r.sessions.save_pending_repo(CID, &repo.to_string_lossy());
    let key = bot::memory_ui::project_of(Some(&repo.to_string_lossy())).unwrap();
    goals
        .propose(&key, "Ship it", &["tests pass".into()], "", None)
        .unwrap();
    goals.activate(&key).unwrap();
    goals.start_loop(&key).unwrap().unwrap();
    let mark = |kind| {
        r.pending
            .write(&Marker {
                job_id: JOB.into(),
                channel_id: CID,
                backend: "anvil".into(),
                prompt: "loop".into(),
                message_id: None,
                connecting_message_id: None,
                output_file: String::new(),
                error_file: String::new(),
                pid: None,
                cli_image: None,
                started_at: 1.0,
                kind,
            })
            .unwrap()
    };
    let set_until = |until: i64| {
        rusqlite::Connection::open(r._tmp.path().join("bot.db"))
            .unwrap()
            .execute("UPDATE goal SET loop_until = ?1", [until])
            .unwrap()
    };
    let shipped = bot::watch::Limits::from_settings(&settings(&[]));
    let now = bot::goal::now();

    mark(TurnKind::GoalLoop);
    set_until(now + 600);
    let capped = r.backends.watch_limits(JOB, now as f64);
    assert_eq!(capped.max_total_s, 600.0, "cut to the time left");
    assert_eq!(
        (capped.silent_s, capped.tool_s),
        (shipped.silent_s, shipped.tool_s)
    );
    // Started at (or past) the deadline: the floor, never 0 (0 = no cap at all).
    set_until(now - 30);
    assert_eq!(
        r.backends.watch_limits(JOB, now as f64).max_total_s,
        bot::goal::TURN_DEADLINE_FLOOR_S
    );
    // A deadline past the long cap leaves the long cap.
    set_until(now + 400 * 3600);
    assert_eq!(
        r.backends.watch_limits(JOB, now as f64).max_total_s,
        shipped.long_total_s
    );
    // A loop that is off, or a row with no deadline, is not capped.
    set_until(now + 600);
    goals.stop_loop(&key).unwrap();
    assert_eq!(
        r.backends.watch_limits(JOB, now as f64).max_total_s,
        shipped.long_total_s
    );
    goals.start_loop(&key).unwrap().unwrap();
    set_until(0);
    assert_eq!(
        r.backends.watch_limits(JOB, now as f64).max_total_s,
        shipped.long_total_s
    );
    // An owner turn in the same thread keeps the normal caps.
    set_until(now + 600);
    mark(TurnKind::Owner);
    assert_eq!(
        r.backends.watch_limits(JOB, now as f64).max_total_s,
        shipped.max_total_s
    );
}

/// O.M7b (AGENTS.md "UI state comes from one source"): `[orchestrator] enabled` is the stored
/// value, `orchestrator::mode` the resolved one. Three renderers read it: the harness `--agent`,
/// the job card's model line (`job_head`) and the dashboard's mode line; with the switch off every
/// renderer says direct.
#[test]
fn the_agent_flag_the_job_card_and_the_dashboard_line_agree_on_the_resolved_mode() {
    use bot::orchestrator::dashboard_line;
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let on = [KEY, ("ORCHESTRATOR_ENABLED", "true")];
    let card = |r: &Rig, cid: u64| {
        bot::jobs::summary::head_lines(&bot::jobs::job_head(&r.backends, JOB, "anvil", cid))[0]
            .clone()
    };

    let r = rig_with(&on, &harness_ok("ok"), "");
    r.backends.run("anvil", "fix it", CID, JOB);
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(flag(&seen.args, "--agent"), Some("orchestrator"));
    assert!(
        card(&r, CID).starts_with("🤖 Anvil ▸ 🎼 Orchestrator ▸ "),
        "{}",
        card(&r, CID)
    );
    assert_eq!(
        dashboard_line(true, "anvil", true).as_deref(),
        Some("🎼 New thread mode: **Orchestrator**")
    );

    // Unset = the shipped default (on since O.M7d): the orchestrator.
    const { assert!(common::config::keys::ORCHESTRATOR_ENABLED.default) };
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    r.backends.run("anvil", "fix it", CID, JOB);
    assert_eq!(
        flag(&r.seen.lock().unwrap()[0].args, "--agent"),
        Some("orchestrator")
    );
    // Switch off: direct everywhere.
    let r = rig_with(
        &[KEY, ("ORCHESTRATOR_ENABLED", "false")],
        &harness_ok("ok"),
        "",
    );
    r.backends.run("anvil", "fix it", CID, JOB);
    assert_eq!(
        flag(&r.seen.lock().unwrap()[0].args, "--agent"),
        Some("base3")
    );
    assert!(!card(&r, CID).contains("🎼"));
    assert_eq!(
        dashboard_line(false, "anvil", true).as_deref(),
        Some("🎼 New thread mode: **Direct**")
    );
}

/// AGENTS.md "UI state comes from one source": a profile with `orchestrator = false` resolves
/// Direct while `[orchestrator] enabled = true`; `agent_mode` (job card, `--agent`) and the
/// dashboard line agree, and a profile without the key stays Orchestrator.
#[test]
fn an_opted_out_profile_resolves_direct_in_agent_mode_and_the_dashboard_line() {
    use bot::orchestrator::{Mode, dashboard_line};
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let on = [KEY, ("ORCHESTRATOR_ENABLED", "true")];
    let r = rig_with(&on, &harness_ok("ok"), "");
    assert_eq!(r.backends.agent_mode("anvil", CID), Mode::Orchestrator);
    write_config(
        &r,
        &format!(
            "{PROFILES}orchestrator = false
"
        ),
    );
    let mode = r.backends.agent_mode("anvil", CID);
    assert_eq!(mode, Mode::Direct);
    let opted_out = !common::config::profiles::read(&r._tmp.path().join("config.toml"))
        .unwrap()
        .profiles[0]
        .orchestrator;
    assert_eq!(
        dashboard_line(true, "anvil", !opted_out).as_deref(),
        Some(format!("🎼 New thread mode: **{}**", mode.label()).as_str())
    );
    r.backends.run("anvil", "fix it", CID, JOB);
    assert_eq!(
        flag(&r.seen.lock().unwrap()[0].args, "--agent"),
        Some("base3")
    );
}

/// AGENTS.md "UI state comes from one source" (thread-settings D2): the thread's stored pick
/// `direct` differs from config `[orchestrator] enabled = true`; the job card label and the
/// harness `--agent` both read the resolver and say Direct, the settings card shows Direct too,
/// and another thread keeps the config's Orchestrator.
#[test]
fn thread_settings_stored_direct_reaches_the_job_card_and_the_agent_flag() {
    use bot::orchestrator::Mode;
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig_with(
        &[KEY, ("ORCHESTRATOR_ENABLED", "true")],
        &harness_ok("ok"),
        "",
    );
    r.sessions
        .with_db(|c| bot::thread_settings::save(c, CID, bot::thread_settings::Choice::Direct))
        .unwrap();
    assert_eq!(r.backends.agent_mode("anvil", CID), Mode::Direct);
    assert_eq!(r.backends.agent_mode("anvil", CID + 1), Mode::Orchestrator);
    assert_eq!(r.backends.mode_lock("anvil", CID), None);
    let head = bot::jobs::summary::head_lines(&bot::jobs::job_head(&r.backends, JOB, "anvil", CID))
        [0]
    .clone();
    assert!(!head.contains("🎼"), "direct shows no mode: {head}");
    r.backends.run("anvil", "fix it", CID, JOB);
    assert_eq!(
        flag(&r.seen.lock().unwrap()[0].args, "--agent"),
        Some(Mode::Direct.agent())
    );
    // Config off: the card's select is locked to Direct with the reason.
    let off = rig_with(
        &[KEY, ("ORCHESTRATOR_ENABLED", "false")],
        &harness_ok("ok"),
        "",
    );
    assert_eq!(
        off.backends.mode_lock("anvil", CID),
        Some(bot::thread_settings::Lock::ConfigOff)
    );
}

/// AGENTS.md "UI state comes from one source" (thread-settings P10): the stored workspace differs
/// from config `[thread_settings] workspace`; the harness env `SAENGHARNESS_WORKSPACE` and the
/// per-turn prompt line both read the one resolver and agree, for either stored value.
#[test]
fn thread_settings_env_and_prompt_line_agree_with_the_stored_workspace() {
    use bot::thread_settings::{Workspace, prompt_line, save_workspace};
    let r = rig_with(
        &[
            KEY,
            ("ORCHESTRATOR_ENABLED", "true"),
            ("THREAD_SETTINGS_WORKSPACE", "in_place"),
        ],
        &harness_ok("ok"),
        "",
    );
    assert_eq!(r.backends.workspace_default(), Workspace::InPlace);
    r.sessions
        .with_db(|c| save_workspace(c, CID, Workspace::Worktree, false))
        .unwrap();
    r.sessions
        .with_db(|c| save_workspace(c, CID + 1, Workspace::InPlace, false))
        .unwrap();
    for (cid, want) in [(CID, "worktree"), (CID + 1, "in_place")] {
        r.backends.run("anvil", "fix it", cid, JOB);
        let env = env_of(
            r.seen.lock().unwrap().last().unwrap(),
            "SAENGHARNESS_WORKSPACE",
        );
        assert_eq!(env.as_deref(), Some(want), "env of {cid}");
        let ws = r.backends.workspace(cid);
        assert_eq!(ws.as_str(), want);
        let line = prompt_line(ws, Some("main"), &[]);
        assert_eq!(
            line.is_some(),
            want == "in_place",
            "prompt line of {cid}: {line:?}"
        );
    }
    // No row (an older thread): worktree in both, whatever the config default says.
    r.backends.run("anvil", "fix it", CID + 2, JOB);
    let env = env_of(
        r.seen.lock().unwrap().last().unwrap(),
        "SAENGHARNESS_WORKSPACE",
    );
    assert_eq!(env.as_deref(), Some("worktree"));
    assert_eq!(prompt_line(r.backends.workspace(CID + 2), None, &[]), None);
}

/// ge-direct-format D1-D3 + AGENTS.md "UI state comes from one source": a thread on the bot's
/// ge-web route with stored `orchestrator` + `worktree` (and a profile still saying
/// `orchestrator = true`) resolves Direct and in place in every renderer: the settings card's
/// workspace and lock, the harness env, `--agent` and the prompt line agree.
#[test]
fn a_ge_web_thread_runs_direct_and_in_place_in_every_renderer() {
    use bot::orchestrator::Mode;
    use bot::thread_settings::{Choice, Lock, Workspace, prompt_line, save, save_workspace};
    let r = rig_with(
        &[
            KEY,
            ("ORCHESTRATOR_ENABLED", "true"),
            ("THREAD_SETTINGS_WORKSPACE", "worktree"),
        ],
        &harness_ok("ok"),
        "",
    );
    write_config(
        &r,
        &format!(
            "{PROFILES}
[provider_ge_web]
base_url = \"{GROK_URL}/ge/v1\"

[profile_ge]
provider = \"ge_web\"
model = \"gemini-4-neon\"
orchestrator = true
"
        ),
    );
    let backends = r.backends.with_bot_url(GROK_URL);
    for cid in [CID, CID + 1] {
        r.sessions
            .with_db(|c| save_workspace(c, cid, Workspace::Worktree, false))
            .unwrap();
        r.sessions
            .with_db(|c| save(c, cid, Choice::Orchestrator))
            .unwrap();
    }
    let dir = r.sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("profile.txt"), "ge\n").unwrap();
    r.sessions.set_backend(CID, "anvil");

    assert!(backends.thread_on_ge_web(CID));
    assert_eq!(backends.agent_mode("anvil", CID), Mode::Direct);
    assert_eq!(backends.mode_lock("anvil", CID), Some(Lock::GeWeb));
    let ws = backends.workspace(CID);
    assert_eq!(ws, Workspace::InPlace, "card / prompt line resolver");
    assert!(prompt_line(ws, Some("main"), &[]).is_some());
    backends.run("anvil", "fix it", CID, JOB);
    let seen = r.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        env_of(&seen, "SAENGHARNESS_WORKSPACE").as_deref(),
        Some(ws.as_str()),
        "harness env agrees with the card"
    );
    assert_eq!(flag(&seen.args, "--agent"), Some(Mode::Direct.agent()));

    // Not on ge-web (default deepseek profile): the stored picks stand.
    assert!(!backends.thread_on_ge_web(CID + 1));
    assert_eq!(backends.agent_mode("anvil", CID + 1), Mode::Orchestrator);
    assert_eq!(backends.mode_lock("anvil", CID + 1), None);
    assert_eq!(backends.workspace(CID + 1), Workspace::Worktree);
}

#[test]
fn a_policy_violation_turn_leaves_its_violation_for_the_job_pipeline() {
    let stdout = [
        json!({"type": "policy_violation", "role": "orchestrator", "tool": "write_file",
            "paths": ["a.rs"], "classes": ["source"], "layer": 2, "strike": 2,
            "restored": false, "quarantined": false}),
        json!({"type": "run_result", "sessionId": "main", "output": {"type": "policy_violation",
            "message": "write_file on a.rs (class: source): x (strike 2)"}}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    let r = rig_with(
        &[KEY, ("ORCHESTRATOR_STRIKES_BEFORE_OWNER", "9")],
        &stdout,
        "",
    );
    r.backends.run("anvil", "fix it", CID, JOB);
    let v = r.backends.take_violation(CID).expect("violation stashed");
    assert_eq!((v.last().strike, v.last().of, v.hard), (2, 9, true));
    assert!(r.backends.take_violation(CID).is_none(), "taken once");
    // The next normal turn clears nothing stale.
    let ok = rig_with(&[KEY], &harness_ok("fine"), "");
    ok.backends.run("anvil", "again", CID, JOB);
    assert!(ok.backends.take_violation(CID).is_none());
}

/// A violation nobody took is dropped by the channel's next normal turn (harness_turn's
/// `None => remove`), so a later job never reads a stale strike.
#[test]
fn a_normal_turn_drops_a_violation_nobody_took() {
    let violation = [
        json!({"type": "policy_violation", "role": "orchestrator", "tool": "write_file",
            "paths": ["a.rs"], "classes": ["source"], "layer": 2, "strike": 1,
            "restored": false, "quarantined": false}),
        json!({"type": "run_result", "sessionId": "main", "output": {"type": "policy_violation",
            "message": "write_file on a.rs (class: source): x (strike 1)"}}),
    ]
    .map(|v| v.to_string())
    .join(
        "
",
    );
    let replies = Arc::new(Mutex::new(vec![harness_ok("fine"), violation]));
    let spawn: Arc<Spawn> = Arc::new(move |_spec, _procs, hooks| {
        hooks.on_spawn(4321, Path::new("claude.cmd"));
        let next = replies.lock().unwrap().pop().expect("two turns");
        Ok(out(&next, ""))
    });
    let r = rig_spawn(&[KEY], Arc::new(Mutex::new(Vec::new())), spawn);
    r.backends.run("anvil", "fix it", CID, JOB);
    r.backends.run("anvil", "again", CID, JOB);
    assert!(
        r.backends.take_violation(CID).is_none(),
        "stale violation kept"
    );
}

#[test]
fn agy_thread_limits_come_from_the_usage_probe_and_are_cached() {
    let dir = tempfile::tempdir().unwrap();
    let cli = crate::agy_usage::fake_cli(dir.path(), "ok");
    let r = rig_with(&[("AGY_COMMAND", cli.to_str().unwrap())], "", "");
    let limits = r.backends.usage_limits("agy", CID).expect("agy limits");
    assert_eq!((limits.five_hour, limits.seven_day), (Some(1), Some(10)));
    // Second read inside OPENCODE_PROBE_TTL: no second CLI run.
    assert_eq!(r.backends.usage_limits("agy", CID), Some(limits));
    let runs = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert_eq!(runs.lines().count(), 1);
}

#[test]
fn a_non_agy_thread_never_runs_the_agy_probe() {
    let dir = tempfile::tempdir().unwrap();
    let cli = crate::agy_usage::fake_cli(dir.path(), "ok");
    let r = rig_with(&[("AGY_COMMAND", cli.to_str().unwrap())], "", "");
    assert!(r.backends.agy_limits("claude", CID).is_none());
    let _ = r.backends.usage_limits("claude", CID);
    let _ = r.backends.card_meter("claude", CID);
    assert!(!dir.path().join("calls").exists());
}

const PROMPTS: &[(&str, &str)] = &[("GLM-test.md", "made-up system prompt")];

/// Design model-system-prompts D4: the first bare-anvil turn pins the config's pick (name or
/// `-`), a later config change never reaches the thread, an embedded pin hands the harness
/// `<session dir>/system_prompt.md` holding the text, a `-` or no-longer-embedded pin sets no env.
#[test]
fn harness_pins_the_system_prompt_on_the_first_turn_and_hands_its_file_to_the_run() {
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    write_config(
        &r,
        &format!("{PROFILES}\n[anvil]\nsystem_prompt = \"GLM-test.md\"\n"),
    );
    r.backends.run("anvil", "one", CID, JOB);
    assert_eq!(
        r.sessions.read_pin(CID, "system_prompt").as_deref(),
        Some("GLM-test.md")
    );
    let file = r.sessions.dir(CID).join("system_prompt.md");
    let seen = r.seen.lock().unwrap()[0].clone();
    assert_eq!(
        env_of(&seen, bot::harness::SYSTEM_PROMPT_FILE_ENV).as_deref(),
        file.to_str()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "made-up system prompt");
    // A later pick (here: none) never reaches the running thread.
    write_config(&r, &format!("{PROFILES}\n[anvil]\nsystem_prompt = \"\"\n"));
    r.backends.run("anvil", "two", CID, JOB);
    assert_eq!(
        r.sessions.read_pin(CID, "system_prompt").as_deref(),
        Some("GLM-test.md")
    );
    let seen = r.seen.lock().unwrap()[1].clone();
    assert_eq!(
        env_of(&seen, bot::harness::SYSTEM_PROMPT_FILE_ENV).as_deref(),
        file.to_str()
    );
    bot::system_prompts::set_embedded_for_thread(None);
}

#[test]
fn harness_pins_a_dash_without_a_pick_and_sets_no_env_for_a_dash_or_a_missing_file() {
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    let r = rig_with(&[KEY], &harness_ok("ok"), "");
    r.backends.run("anvil", "one", CID, JOB);
    assert_eq!(
        r.sessions.read_pin(CID, "system_prompt").as_deref(),
        Some("-")
    );
    // The pick set later does not reach this thread.
    write_config(
        &r,
        &format!("{PROFILES}\n[anvil]\nsystem_prompt = \"GLM-test.md\"\n"),
    );
    r.backends.run("anvil", "two", CID, JOB);
    assert_eq!(
        r.sessions.read_pin(CID, "system_prompt").as_deref(),
        Some("-")
    );
    for seen in r.seen.lock().unwrap().iter() {
        assert_eq!(env_of(seen, bot::harness::SYSTEM_PROMPT_FILE_ENV), None);
    }
    assert!(!r.sessions.dir(CID).join("system_prompt.md").exists());
    // A pinned name the exe no longer embeds: WARN, turn goes on, no env.
    r.sessions.set_pin(CID, "system_prompt", Some("gone.md"));
    r.backends.run("anvil", "three", CID, JOB);
    let seen = r.seen.lock().unwrap()[2].clone();
    assert_eq!(env_of(&seen, bot::harness::SYSTEM_PROMPT_FILE_ENV), None);
    bot::system_prompts::set_embedded_for_thread(None);
}
