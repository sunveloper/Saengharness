//! ACP (Agent Client Protocol) client for `agy acp`: JSON-RPC 2.0, one JSON object per line.
//!
//! One process per turn (design `docs/designs/agy-acp-backend.md`): `initialize`, open or reopen
//! a session, one `session/prompt`, then the caller drops the process. The client is generic over
//! the reader/writer so tests drive it with a scripted in-memory agent. Behaviour follows
//! nightly-labs/openbot's Antigravity flavor, re-implemented here. Terms guard: talk to the
//! unmodified CLI over ACP only; this module never reads the CLI's sign-in files and never calls
//! Google endpoints. Doc: `docs/agy.md#acp-client-agyacprs`.
//!
//! [`Flavor::Grok`] drives `grok agent stdio` (design `docs/designs/grok-cli-backend.md`) with the
//! same client: `authenticate` after `initialize`, usage from `result._meta.usage`, an empty answer
//! as [`Failure::EmptyAnswer`], log prefix `grok: acp`. The bot never reads `~/.grok/auth.json`.

use regex::Regex;
use serde_json::{Value, json};
use std::fmt;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::turn_usage::TurnUsage;

/// ACP protocol version sent in `initialize`.
pub const PROTOCOL_VERSION: u64 = 1;
/// `clientInfo.name`: CLI 1.5 offers its full model list to any named client.
pub const CLIENT_NAME: &str = "saengharness";
/// ACP `authRequired` error code.
pub const AUTH_REQUIRED: i64 = -32000;
/// JSON-RPC "method not found".
pub const METHOD_NOT_FOUND: i64 = -32601;
/// Per-thread file (session dir) holding the ACP session id.
pub const SESSION_FILE: &str = "agy_acp_session.txt";
/// Per-thread rollover state of the agy session (docs/designs/agy-rollover.md), next to [`SESSION_FILE`].
pub const AGY_STATE_FILE: &str = "agy_rollover.json";
/// [`SESSION_FILE`] of the Grok flavor (`grok agent stdio`).
pub const GROK_SESSION_FILE: &str = "grok_acp_session.txt";
/// Wait for the prompt answer after `session/cancel` before giving up.
pub const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// argv after the exe for a turn: the CLI's ACP server, its own sign-in shared with the terminal.
pub const ARGS: [&str; 1] = ["acp"];
/// Grok `authenticate` method for an API key in env `XAI_API_KEY`.
pub const GROK_AUTH_API_KEY: &str = "xai.api_key";
/// Grok `authenticate` method for the CLI's own cached sign-in.
pub const GROK_AUTH_CACHED: &str = "cached_token";

/// Which CLI the client talks to: the few points where `agy acp` and `grok agent stdio` differ.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Flavor {
    #[default]
    Agy,
    Grok,
}

/// One `AcpClient` log line under the flavor's prefix: `agy: acp <event>` / `grok: acp <event>`.
macro_rules! acp_log {
    ($flavor:expr, $level:ident, $event:literal, $($field:tt)*) => {
        match $flavor {
            Flavor::Agy => tracing::$level!($($field)* concat!("agy: acp ", $event)),
            Flavor::Grok => tracing::$level!($($field)* concat!("grok: acp ", $event)),
        }
    };
}

/// Grok `authenticate` method: `xai.api_key` when env `XAI_API_KEY` is set and advertised, else
/// `cached_token` when advertised, else none (skip `authenticate`). No sign-in file is checked.
pub fn grok_auth_method(
    advertised: &[String],
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<&'static str> {
    let offered = |id: &str| advertised.iter().any(|m| m == id);
    let key_set = env("XAI_API_KEY").is_some_and(|v| !v.trim().is_empty());
    if key_set && offered(GROK_AUTH_API_KEY) {
        Some(GROK_AUTH_API_KEY)
    } else if offered(GROK_AUTH_CACHED) {
        Some(GROK_AUTH_CACHED)
    } else {
        None
    }
}

/// What one `agy acp` process needs.
#[derive(Debug, Clone)]
pub struct Launch {
    pub inputs: common::process::ProgramInputs,
    /// argv after the exe: [`ARGS`] for a turn, plus `--login` for the sign-in.
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// The child's full environment (`runner::cli_env`).
    pub env: Vec<(String, String)>,
    pub show_tool_consoles: bool,
    /// `!kill` target; `None` = a side turn.
    pub job_id: Option<String>,
}

/// A running agent: its stdout/stdin, its stderr so far, and a tree kill.
pub struct Conn {
    pub reader: Box<dyn BufRead + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Registered on `JobProcs` by the spawn; the caller unregisters it after [`Conn::kill`].
    pub pid: Option<u32>,
    /// stderr captured so far (whole once [`Conn::kill`] ran).
    pub stderr: Arc<Mutex<String>>,
    /// Waits up to the limit for the process to exit by itself: `Some(code)`, else `None`.
    pub wait: Box<dyn FnMut(Duration) -> Option<i32>>,
    /// Ends the process tree and reaps it; idempotent.
    pub kill: Box<dyn FnMut()>,
}

/// The saved ACP session id of a thread (BOM-tolerant, blank = `None`); unreadable = `None` (WARN).
pub fn read_session(dir: &std::path::Path) -> Option<String> {
    read_flavor_session(dir, Flavor::Agy)
}

/// The per-thread session file of `flavor`.
pub fn session_file(flavor: Flavor) -> &'static str {
    match flavor {
        Flavor::Agy => SESSION_FILE,
        Flavor::Grok => GROK_SESSION_FILE,
    }
}

/// [`read_session`] from `flavor`'s own file ([`session_file`]).
pub fn read_flavor_session(dir: &std::path::Path, flavor: Flavor) -> Option<String> {
    let path = dir.join(session_file(flavor));
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            Some(raw.trim_start_matches('\u{feff}').trim().to_string()).filter(|s| !s.is_empty())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            acp_log!(flavor, warn, "session read failed", path = %path.display(), error = %e, next = "new session",);
            None
        }
    }
}

/// Forget the thread's agy session: delete [`SESSION_FILE`] and [`AGY_STATE_FILE`] so the next turn
/// opens `session/new`. A missing file is fine; any other failure logs ERROR and returns false.
pub fn clear_session(dir: &std::path::Path) -> bool {
    let mut ok = true;
    for name in [SESSION_FILE, AGY_STATE_FILE] {
        let path = dir.join(name);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                ok = false;
                tracing::error!(op = "agy.rollover", event = "clear_failed", path = %path.display(), error = %e, next = "stale session file stays", "agy: session clear failed");
            }
        }
    }
    ok
}

/// Save the thread's ACP session id (no BOM, no newline).
pub fn save_session(dir: &std::path::Path, id: &str) -> std::io::Result<()> {
    save_flavor_session(dir, Flavor::Agy, id)
}

/// [`save_session`] to `flavor`'s own file.
pub fn save_flavor_session(dir: &std::path::Path, flavor: Flavor, id: &str) -> std::io::Result<()> {
    std::fs::write(dir.join(session_file(flavor)), id)
}

/// Tree-kills `pid` at `deadline` unless the returned guard drops first: bounds a handshake that
/// never answers (requests before the prompt carry no limit).
pub struct Watchdog(Option<std::sync::mpsc::Sender<()>>);

impl Watchdog {
    pub fn arm(pid: Option<u32>, limit: Duration) -> Self {
        let Some(pid) = pid else { return Self(None) };
        let (tx, rx) = channel::<()>();
        let spawned = std::thread::Builder::new()
            .name("agy-acp-watchdog".into())
            .spawn(move || {
                if let Err(RecvTimeoutError::Timeout) = rx.recv_timeout(limit) {
                    tracing::warn!(
                        pid,
                        ms = limit.as_millis() as u64,
                        "agy: acp watchdog killed the agent"
                    );
                    common::process::kill_process_tree(pid);
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(pid, error = %e, "agy: acp watchdog not started");
        }
        Self(Some(tx))
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            // silent-ok: the watchdog thread may have fired already
            let _ = tx.send(());
        }
    }
}

impl Conn {
    pub fn stderr_text(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Starts one agent process; production = [`real_spawn`], tests pass a scripted agent.
pub type Spawn = dyn Fn(&Launch, &crate::kill_job::JobProcs) -> std::io::Result<Conn> + Send + Sync;

/// `agy acp` through `Program::Agy` with piped stdio, in a kill-on-close job, registered on the
/// job's pid map so `!kill` reaches it. stderr is drained on its own thread.
pub fn real_spawn() -> Arc<Spawn> {
    spawn_program(common::process::Program::Agy)
}

/// Which backend's prefix a spawn logs under.
#[derive(Clone, Copy)]
enum SpawnPrefix {
    Agy,
    Claude,
    Grok,
    Codex,
}

/// One log line under the spawning backend's prefix: `agy: acp <event>` for `Program::Agy`,
/// `claude: sdk <event>` for `Program::Claude` (the SDK transport, `claude::sdk::real_spawn`),
/// `grok: acp <event>` for `Program::Grok` (`grok agent stdio`), `codex: app-server <event>` for
/// `Program::Codex` (`codex app-server`).
macro_rules! spawn_log {
    ($who:expr, $level:ident, $event:literal, $($field:tt)*) => {
        match $who {
            SpawnPrefix::Claude => tracing::$level!($($field)* concat!("claude: sdk ", $event)),
            SpawnPrefix::Grok => tracing::$level!($($field)* concat!("grok: acp ", $event)),
            SpawnPrefix::Codex => tracing::$level!($($field)* concat!("codex: app-server ", $event)),
            SpawnPrefix::Agy => tracing::$level!($($field)* concat!("agy: acp ", $event)),
        }
    };
}

/// [`real_spawn`] for any stdio agent `program` (`Program::Agy`, `Program::Grok`, or
/// `Program::Claude` for the claude SDK transport); log lines carry that backend's prefix.
pub fn spawn_program(program: common::process::Program) -> Arc<Spawn> {
    let who = match program {
        common::process::Program::Claude => SpawnPrefix::Claude,
        common::process::Program::Grok => SpawnPrefix::Grok,
        common::process::Program::Codex => SpawnPrefix::Codex,
        _ => SpawnPrefix::Agy,
    };
    Arc::new(move |launch, procs| {
        use common::process::{ConsoleMode, JobObject, SpawnSpec, kill_process_tree, std_command};
        use std::process::Stdio;
        let mut cmd = std_command(&SpawnSpec {
            program: &program,
            inputs: &launch.inputs,
            args: launch.args.iter().map(Into::into).collect(),
            cwd: Some(launch.cwd.clone()),
            console: ConsoleMode::Inherit,
            show_tool_consoles: launch.show_tool_consoles,
        })
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::NotFound, e.to_string()))?;
        cmd.env_clear()
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let pid = child.id();
        let mut job = JobObject::new();
        job.assign(pid);
        procs.children.add(pid);
        if let Some(id) = &launch.job_id {
            procs.children.set_job(id, pid);
            procs.clear_turn_finished(id);
        }
        let job_label = launch.job_id.as_deref().unwrap_or("-");
        spawn_log!(who, info, "spawned", pid, job = job_label, cwd = %launch.cwd.display(),);
        let (Some(stdin), Some(stdout), Some(mut err)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            kill_process_tree(pid);
            return Err(std::io::Error::other("agy acp: stdio not piped"));
        };
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = stderr.clone();
        let drain = std::thread::Builder::new()
            .name("agy-acp-stderr".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = err.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    sink.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            })
            .inspect_err(|e| spawn_log!(who, warn, "stderr drain not started", error = %e,))
            // silent-ok: logged by `spawn_log!` (WARN `<prefix> stderr drain not started`) just above
            .ok();
        let mut drain = drain;
        let mut done = false;
        let child = Arc::new(Mutex::new(child));
        let waited = child.clone();
        let wait = move |limit: Duration| {
            let end = Instant::now() + limit;
            loop {
                let polled = waited
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .try_wait();
                match polled {
                    Ok(Some(status)) => return Some(status.code().unwrap_or(-1)),
                    Ok(None) if Instant::now() < end => {
                        std::thread::sleep(Duration::from_millis(100))
                    }
                    Ok(None) => return None,
                    Err(e) => {
                        spawn_log!(who, warn, "exit poll failed", pid, error = %e,);
                        return None;
                    }
                }
            }
        };
        let kill = move || {
            if std::mem::replace(&mut done, true) {
                return;
            }
            job.kill();
            kill_process_tree(pid);
            // silent-ok: best-effort reap after the tree kill
            let _ = child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .wait();
            if let Some(h) = drain.take() {
                // silent-ok: the drain thread only appends to a buffer
                let _ = h.join();
            }
            spawn_log!(who, info, "process ended", pid,);
        };
        Ok(Conn {
            reader: Box::new(std::io::BufReader::new(stdout)),
            writer: Box::new(stdin),
            pid: Some(pid),
            stderr,
            wait: Box::new(wait),
            kill: Box::new(kill),
        })
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum AcpError {
    /// JSON-RPC error answer other than `authRequired`.
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    /// `authRequired` (-32000): the CLI is signed out, or (seen with 1.5.19) cannot reach Google.
    AuthRequired { message: String },
    /// No answer within the limit; for `session/prompt` a `session/cancel` was sent.
    Timeout { method: String, ms: u64 },
    /// The agent's stdout closed before the answer.
    Closed,
    /// Writing to the agent failed.
    Io(String),
    /// The answer was not the shape ACP specifies.
    Protocol(String),
}

impl AcpError {
    /// The CLI wants a sign-in: the reply should name the sign-in steps.
    pub fn is_signed_out(&self) -> bool {
        matches!(self, AcpError::AuthRequired { .. })
    }
}

impl fmt::Display for AcpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AcpError::Rpc { code, message, .. } => write!(f, "acp error {code}: {message}"),
            AcpError::AuthRequired { message } => write!(f, "acp auth required: {message}"),
            AcpError::Timeout { method, ms } => write!(f, "acp {method} timed out after {ms} ms"),
            AcpError::Closed => write!(f, "acp agent closed its output"),
            AcpError::Io(e) => write!(f, "acp write failed: {e}"),
            AcpError::Protocol(e) => write!(f, "acp protocol: {e}"),
        }
    }
}

impl std::error::Error for AcpError {}

/// What `initialize` advertised.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InitInfo {
    /// `agentCapabilities.loadSession`.
    pub load_session: bool,
    /// `agentCapabilities.sessionCapabilities.resume` present.
    pub resume: bool,
    /// `authMethods[].id`.
    pub auth_methods: Vec<String>,
    /// `agentInfo.version`.
    pub agent_version: Option<String>,
}

/// One model the session offers, in the CLI's own order (best first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpModel {
    pub id: String,
    pub name: String,
}

/// Session opened by [`AcpClient::open_session`].
#[derive(Debug, Clone, PartialEq)]
pub struct AcpSession {
    pub id: String,
    /// True when the saved id was reopened; false = a new session (save `id`).
    pub reopened: bool,
    pub models: Vec<AcpModel>,
    pub current_model: Option<String>,
    /// `configOptions[].id` of the model select when the CLI offers one (else `session/set_model`).
    pub model_config_id: Option<String>,
    /// Values of the `thought_level` select (the effort ladder), CLI order; empty = none offered.
    pub efforts: Vec<String>,
    /// `configOptions[].id` of the `thought_level` select; `None` = effort cannot be set.
    pub effort_config_id: Option<String>,
}

/// Live progress of a turn.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// `tool_call` / `tool_call_update`: title (empty when an update omits it) and status.
    Tool {
        id: String,
        title: String,
        status: String,
    },
    /// `usage_update`: context tokens used of `size`.
    Context { used: u64, size: u64 },
    /// `agent_message_chunk` text delta.
    Message(String),
    /// `agent_thought_chunk` text delta (the model's thinking).
    Thought(String),
}

/// Result of one `session/prompt`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnOutcome {
    /// Joined `agent_message_chunk` text.
    pub text: String,
    /// `stopReason` (`end_turn`, `cancelled`, `refusal`, ...).
    pub stop_reason: String,
    pub usage: TurnUsage,
    /// The reply text is a CLI failure notice, not an answer.
    pub failure: Option<Failure>,
}

/// A CLI failure recognised in answer or error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// "Usage Limit Reached" with a timed per-user quota (`resets in ...`).
    QuotaLocked,
    QuotaReached,
    /// The account must be verified in a browser.
    Verification,
    RateLimited,
    ModelAtCapacity,
    ModelUnavailable,
    ServiceFailure,
    LocationUnsupported,
    LicenseRefused,
    SignInRefused,
    ToolFormatRefused,
    Network,
    McpLoadFailed(String),
    /// Grok: `empty response from model`, or `end_turn` with no text and no tool/plan update.
    EmptyAnswer,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("static acp regex")
}

static QUOTA_CHUNK: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\s*(?:\x{26A0} )?Usage Limit Reached\n\n([\s\S]*)$"));
static TIMED_QUOTA: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(?:individual|third-party) quota reached\b[\s\S]{0,200}?\bresets? in \d")
});
const VERIFY_PROMPT: &str = r"Verification required\. Please complete verification in your browser\b|Please verify your account in your browser to continue\b|Verify your account to continue\.";
static VERIFICATION: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^\s*(?:\x{{26A0}}\x{{FE0F}}?\s*)?Verification Required\b|{VERIFY_PROMPT}|\bVALIDATION_REQUIRED\b"
    ))
});
/// Verification demand as the whole answer (start of the text only).
static VERIFICATION_ANSWER: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^\s*(?:\x{{26A0}}\x{{FE0F}}?\s*)?(?:Verification Required\b|{VERIFY_PROMPT})"
    ))
});
/// Answer text that is a CLI notice rather than a reply (execution error, lost link, warning).
static FAILURE_ANSWER: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^\s*Agent execution error: |^\s*Agent connection was lost and could not be re-established: |^\n\x{26A0} ",
    )
});
static MCP_LOAD: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        re(
            r"^\s*(?:\x{26A0} )?The MCP server '([A-Za-z0-9_-]+)' failed to initialize(?::[\s\S]*?)?\.? Fix the MCP server\b",
        ),
        re(r"\bMCP load failed for ([A-Za-z0-9_-]+): "),
    ]
});
/// Ordered: the first match names the failure (Google's status texts, undocumented).
static REQUEST_FAILURES: LazyLock<Vec<(Failure, Regex)>> = LazyLock::new(|| {
    use Failure::*;
    let status = r"\b(?:status|code|HTTP(?:/[\d.]+)?)\W{0,4}";
    vec![
        (
            LocationUnsupported,
            re(r"(?i)\bUser location is not supported\b"),
        ),
        (
            LicenseRefused,
            re(r"(?i)\b(?:do(?:es)? not|don't) have a valid license\b"),
        ),
        (
            ModelAtCapacity,
            re(r"\bMODEL_CAPACITY_EX(?:HAUSTED|CEEDED)\b|\b[Nn]o capacity available for model\b"),
        ),
        (QuotaLocked, TIMED_QUOTA.clone()),
        (QuotaReached, re(r"(?i)\bquota\b.{0,40}\breached\b")),
        (RateLimited, re(r"\bRESOURCE_EXHAUSTED\b")),
        (
            RateLimited,
            re(&format!(
                r"(?i){status}429\b|\bresource has been exhausted\b|\brate[ _-]?limit|\btoo many requests\b|\bquota\b.{{0,40}}\b(?:exceeded|exhausted)\b"
            )),
        ),
        (
            ModelUnavailable,
            re(&format!(
                r"(?i)\bmodel\b.{{0,60}}\b(?:not found|not supported|does not exist|is unavailable|retired|is no longer (?:available|supported))\b|\bunknown model\b|\bmodels/\S+ is not found\b|{status}410\b"
            )),
        ),
        (ServiceFailure, re(r"\b(?:UNAVAILABLE|DEADLINE_EXCEEDED)\b")),
        (
            ServiceFailure,
            re(&format!(
                r"(?i){status}50[0-4]\b|\bservice unavailable\b|\boverloaded\b|\bdeadline exceeded\b|\binternal server error\b"
            )),
        ),
        (
            SignInRefused,
            re(r"(?i)\bRequest had invalid authentication credentials\b"),
        ),
        (
            ToolFormatRefused,
            re(
                r"\bGenerateContentRequest\.tools\[\d+\]\.function_declarations\[\d+\]\.parameters\b|`[^`]+` functionDeclaration\b",
            ),
        ),
        (Network, NETWORK.clone()),
    ]
});
/// Grok's JSON-RPC error text for a model turn that produced nothing.
static EMPTY_RESPONSE: LazyLock<Regex> = LazyLock::new(|| re(r"\bempty response from model\b"));
static NETWORK: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\bconnection reset by peer\b|\bunexpected EOF\b|\bforcibly closed by the remote host\b")
});

/// Classify error text (a JSON-RPC error message, stderr line): verification, then the request
/// failures in order. None = unknown failure.
pub fn classify_failure(text: &str) -> Option<Failure> {
    if VERIFICATION.is_match(text) {
        return Some(Failure::Verification);
    }
    REQUEST_FAILURES
        .iter()
        .find(|(_, r)| r.is_match(text))
        .map(|(f, _)| f.clone())
}

/// Classify reply text: the CLI reports a spent quota, a verification demand, an MCP start
/// failure or a request failure as answer text. None = a real answer. Request failures are
/// matched only after a notice prefix, so an answer that talks about rate limits stays an answer.
pub fn classify_answer(text: &str) -> Option<Failure> {
    if let Some(c) = QUOTA_CHUNK.captures(text) {
        let detail = c.get(1).map_or("", |m| m.as_str());
        return Some(if TIMED_QUOTA.is_match(detail) {
            Failure::QuotaLocked
        } else {
            Failure::QuotaReached
        });
    }
    if VERIFICATION_ANSWER.is_match(text) {
        return Some(Failure::Verification);
    }
    if let Some(name) = MCP_LOAD
        .iter()
        .find_map(|r| r.captures(text).and_then(|c| c.get(1)))
    {
        return Some(Failure::McpLoadFailed(name.as_str().to_string()));
    }
    if FAILURE_ANSWER.is_match(text) {
        return classify_failure(text);
    }
    None
}

/// `authRequired` may be a network failure, not a sign-out (CLI 1.5.19 logs
/// `token may still be valid`): true when the CLI's stderr says so; the caller re-checks before
/// telling the owner to sign in.
pub fn auth_required_maybe_network(stderr: &str) -> bool {
    stderr.contains("token may still be valid") || NETWORK.is_match(stderr)
}

/// Pick the permission option: first `allow_always`, else `allow_once`, else `reject_once`.
pub fn permission_answer(params: &Value) -> Value {
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        // silent-ok: Option options: none offered answers cancelled below
        .unwrap_or_default();
    let by_kind = |kind: &str| {
        options
            .iter()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some(kind))
            .and_then(|o| o.get("optionId").cloned())
    };
    match by_kind("allow_always")
        .or_else(|| by_kind("allow_once"))
        .or_else(|| by_kind("reject_once"))
    {
        Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

/// Models from a `session/new|load|resume` answer: `configOptions` model select first, else the
/// `models` block. Order kept as the CLI sends it.
fn session_models(result: &Value) -> (Vec<AcpModel>, Option<String>, Option<String>) {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let select = result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|opts| {
            opts.iter()
                .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
        });
    if let Some(opt) = select {
        let models = opt
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|o| {
                let id = s(o, "value")?;
                let name = s(o, "name").unwrap_or_else(|| id.clone());
                Some(AcpModel { id, name })
            })
            .collect();
        return (models, s(opt, "currentValue"), s(opt, "id"));
    }
    let block = result.get("models").unwrap_or(&Value::Null);
    let models = block
        .get("availableModels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = s(m, "modelId")?;
            let name = s(m, "name").unwrap_or_else(|| id.clone());
            Some(AcpModel { id, name })
        })
        .collect();
    (models, s(block, "currentModelId"), None)
}

/// The `thought_level` select of a session answer: (values, config id).
fn session_efforts(result: &Value) -> (Vec<String>, Option<String>) {
    let Some(opt) = result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|opts| {
            opts.iter()
                .find(|o| o.get("category").and_then(Value::as_str) == Some("thought_level"))
        })
    else {
        return (Vec::new(), None);
    };
    let values = opt
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|o| o.get("value").and_then(Value::as_str).map(str::to_string))
        .collect();
    let id = opt.get("id").and_then(Value::as_str).map(str::to_string);
    (values, id)
}

/// An [`AcpSession`] from a `session/new|load|resume` answer.
fn session_from(id: String, reopened: bool, result: &Value) -> AcpSession {
    let (models, current_model, model_config_id) = session_models(result);
    let (efforts, effort_config_id) = session_efforts(result);
    AcpSession {
        id,
        reopened,
        models,
        current_model,
        model_config_id,
        efforts,
        effort_config_id,
    }
}

/// JSON-RPC client talking to one agent process.
pub struct AcpClient<W: Write> {
    writer: W,
    lines: Receiver<String>,
    next_id: u64,
    /// Set by [`AcpClient::initialize`].
    pub init: InitInfo,
    /// Wait after `session/cancel`; [`CANCEL_GRACE`] by default.
    pub cancel_grace: Duration,
    /// `AGY_DISABLED_TOOLS`: sent as `_meta.antigravity.disabledTools` when opening a session;
    /// empty = no `_meta`. Agy only: the Grok flavor sends no `_meta`.
    pub disabled_tools: Vec<String>,
    /// ACP `mcpServers` sent on every session open (agy-fast, `agy::fast::server`); empty = none.
    pub mcp_servers: Vec<Value>,
    /// Set by [`AcpClient::with_flavor`]; [`Flavor::Agy`] for [`AcpClient::new`].
    pub flavor: Flavor,
    /// Slash-command names of the last `available_commands_update` (arrives during a prompt);
    /// `None` = none seen yet.
    pub commands: Option<Vec<String>>,
    /// Env lookup for the Grok `authenticate` choice (`XAI_API_KEY`); the process env by default.
    pub env: Box<dyn Fn(&str) -> Option<String> + Send>,
}

/// Collects the turn while `session/prompt` waits.
struct Turn<'a> {
    session: &'a str,
    text: String,
    usage: TurnUsage,
    /// A tool, plan or compaction update arrived: an empty reply is not an empty answer.
    worked: bool,
    commands: Option<Vec<String>>,
    on_progress: &'a mut dyn FnMut(&Progress),
}

impl<W: Write> AcpClient<W> {
    /// `reader` = the agent's stdout, read line by line on its own thread so a turn can time out.
    pub fn new<R: BufRead + Send + 'static>(reader: R, writer: W) -> Self {
        Self::with_flavor(reader, writer, Flavor::Agy)
    }

    /// [`AcpClient::new`] for the CLI `flavor`.
    pub fn with_flavor<R: BufRead + Send + 'static>(reader: R, writer: W, flavor: Flavor) -> Self {
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("agy-acp-reader".into())
            .spawn(move || {
                for line in reader.lines() {
                    match line {
                        Ok(l) => {
                            if tx.send(l).is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            acp_log!(flavor, warn, "read failed", error = %e,);
                            return;
                        }
                    }
                }
            });
        if let Err(e) = spawned {
            // The receiver sees a closed channel: every request ends with AcpError::Closed.
            acp_log!(flavor, error, "reader spawn failed", error = %e,);
        }
        Self {
            writer,
            lines: rx,
            next_id: 1,
            init: InitInfo::default(),
            cancel_grace: CANCEL_GRACE,
            disabled_tools: Vec::new(),
            mcp_servers: Vec::new(),
            flavor,
            commands: None,
            // silent-ok: unset or non-unicode env var = no API key
            env: Box::new(|k| std::env::var(k).ok()),
        }
    }

    fn send(&mut self, msg: &Value) -> Result<(), AcpError> {
        let mut line = msg.to_string();
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .and_then(|()| self.writer.flush())
            .map_err(|e| {
                acp_log!(self.flavor, error, "write failed", error = %e,);
                AcpError::Io(e.to_string())
            })
    }

    /// Answer a request the agent sent while we wait.
    fn answer_agent(&mut self, id: Value, method: &str, params: &Value) -> Result<(), AcpError> {
        if method == "session/request_permission" {
            let result = permission_answer(params);
            let option = result
                .pointer("/outcome/optionId")
                .and_then(Value::as_str)
                // silent-ok: Option optionId: a cancelled outcome logs an empty option
                .unwrap_or_default();
            let tool = params
                .pointer("/toolCall/toolCallId")
                .and_then(Value::as_str)
                // silent-ok: Option toolCallId: logged empty when the request omits it
                .unwrap_or_default();
            acp_log!(self.flavor, info, "permission answered", id = %id, option, tool,);
            return self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
        acp_log!(self.flavor, warn, "agent request refused", id = %id, method, code = METHOD_NOT_FOUND,);
        self.send(&json!({"jsonrpc": "2.0", "id": id,
            "error": {"code": METHOD_NOT_FOUND, "message": format!("Method not found: {method}")}}))
    }

    fn on_update(turn: &mut Turn<'_>, params: &Value) {
        if params.get("sessionId").and_then(Value::as_str) != Some(turn.session) {
            return;
        }
        let Some(update) = params.get("update") else {
            return;
        };
        let s = |k: &str| {
            update
                .get(k)
                .and_then(Value::as_str)
                // silent-ok: Option update field: an update may omit title or status
                .unwrap_or_default()
                .to_string()
        };
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk") => {
                if update.pointer("/content/type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = update.pointer("/content/text").and_then(Value::as_str)
                {
                    turn.text.push_str(t);
                    (turn.on_progress)(&Progress::Message(t.to_string()));
                }
            }
            Some("agent_thought_chunk") => {
                if update.pointer("/content/type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = update.pointer("/content/text").and_then(Value::as_str)
                {
                    (turn.on_progress)(&Progress::Thought(t.to_string()));
                }
            }
            Some("tool_call" | "tool_call_update") => {
                turn.worked = true;
                (turn.on_progress)(&Progress::Tool {
                    id: s("toolCallId"),
                    title: s("title"),
                    status: s("status"),
                })
            }
            Some("available_commands_update") => {
                turn.commands = Some(
                    update
                        .get("availableCommands")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|c| c.get("name").and_then(Value::as_str))
                                .map(str::to_string)
                                .collect()
                        })
                        // silent-ok: a list without `availableCommands` = no commands
                        .unwrap_or_default(),
                );
            }
            Some(kind) if kind == "plan" || kind.contains("compact") => turn.worked = true,
            Some("usage_update") => {
                let n = |k: &str| update.get(k).and_then(Value::as_u64).unwrap_or(0);
                if update.pointer("/cost/currency").and_then(Value::as_str) == Some("USD")
                    && let Some(amount) = update.pointer("/cost/amount").and_then(Value::as_f64)
                    && amount >= 0.0
                {
                    turn.usage.reported_cost = Some(amount);
                }
                (turn.on_progress)(&Progress::Context {
                    used: n("used"),
                    size: n("size"),
                });
            }
            _ => {}
        }
    }

    /// Read lines until the answer to `id`; serve agent requests and feed `session/update` to
    /// `turn`. `deadline` passed = `Err(None)`.
    fn wait(
        &mut self,
        id: u64,
        deadline: Option<Instant>,
        mut turn: Option<&mut Turn<'_>>,
    ) -> Result<Value, Option<AcpError>> {
        loop {
            let line = match deadline {
                Some(d) => match self
                    .lines
                    .recv_timeout(d.saturating_duration_since(Instant::now()))
                {
                    Ok(l) => l,
                    Err(RecvTimeoutError::Timeout) => return Err(None),
                    Err(RecvTimeoutError::Disconnected) => return Err(Some(AcpError::Closed)),
                },
                None => self.lines.recv().map_err(|_| Some(AcpError::Closed))?,
            };
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                acp_log!(
                    self.flavor,
                    debug,
                    "non-json line skipped",
                    len = line.len(),
                );
                continue;
            };
            match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
                (Some(method), Some(req_id)) => {
                    let params = msg.get("params").cloned().unwrap_or(Value::Null);
                    self.answer_agent(req_id.clone(), method, &params)
                        .map_err(Some)?;
                }
                (Some("session/update"), None) => {
                    if let (Some(t), Some(p)) = (turn.as_deref_mut(), msg.get("params")) {
                        Self::on_update(t, p);
                    }
                }
                (Some("_x.ai/session_notification"), None) => {
                    self.on_x_notification(msg.get("params").unwrap_or(&Value::Null))
                }
                (Some(_), None) => {}
                (None, Some(got)) if got.as_u64() == Some(id) => {
                    if let Some(err) = msg.get("error") {
                        let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                        let message = err
                            .get("message")
                            .and_then(Value::as_str)
                            // silent-ok: Option message: an error without one keeps the code
                            .unwrap_or_default()
                            .to_string();
                        return Err(Some(if code == AUTH_REQUIRED {
                            AcpError::AuthRequired { message }
                        } else {
                            AcpError::Rpc {
                                code,
                                message,
                                data: err.get("data").cloned(),
                            }
                        }));
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
                (None, _) => {}
            }
        }
    }

    fn call(
        &mut self,
        method: &str,
        params: Value,
        deadline: Option<Instant>,
        turn: Option<&mut Turn<'_>>,
    ) -> Result<Value, Option<AcpError>> {
        let id = self.next_id;
        self.next_id += 1;
        let started = Instant::now();
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .map_err(Some)?;
        let out = self.wait(id, deadline, turn);
        let ms = started.elapsed().as_millis() as u64;
        let f = self.flavor;
        match &out {
            Ok(_) => acp_log!(f, info, "request done", method, id, ms, outcome = "ok",),
            Err(Some(AcpError::Rpc { code, message, .. })) => {
                acp_log!(f, warn, "request failed", method, id, ms, code, error = %message,)
            }
            Err(Some(e)) => acp_log!(f, warn, "request failed", method, id, ms, error = %e,),
            Err(None) => acp_log!(
                f,
                warn,
                "request failed",
                method,
                id,
                ms,
                outcome = "timeout",
            ),
        }
        out
    }

    /// Grok `_x.ai/session_notification`: a `retry_state` notice is logged (INFO); the rest of the
    /// extension's notices are ignored (DEBUG).
    fn on_x_notification(&self, params: &Value) {
        let update = params.get("update").unwrap_or(&Value::Null);
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        if kind != Some("retry_state") {
            acp_log!(self.flavor, debug, "notification ignored", kind = ?kind,);
            return;
        }
        let field = |a: &str, b: &str| {
            update
                .get(a)
                .or_else(|| update.get(b))
                .map_or_else(String::new, Value::to_string)
        };
        let (state, attempt) = (field("type", "type"), field("attempt", "retry_attempt"));
        let (max, error_type) = (
            field("max_attempts", "maxAttempts"),
            field("error_type", "errorType"),
        );
        acp_log!(
            self.flavor,
            info,
            "retrying",
            state,
            attempt,
            max,
            error_type,
        );
    }

    /// Send a request and wait for its answer with no limit.
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, AcpError> {
        self.call(method, params, None, None)
            .map_err(|e| e.unwrap_or(AcpError::Closed))
    }

    /// Handshake; fills [`AcpClient::init`].
    pub fn initialize(&mut self) -> Result<&InitInfo, AcpError> {
        let r = self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientInfo": {"name": CLIENT_NAME, "version": env!("CARGO_PKG_VERSION")},
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
            }),
        )?;
        let caps = r.get("agentCapabilities").unwrap_or(&Value::Null);
        self.init = InitInfo {
            load_session: caps.get("loadSession").and_then(Value::as_bool) == Some(true),
            resume: caps.pointer("/sessionCapabilities/resume").is_some(),
            auth_methods: r
                .get("authMethods")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                .collect(),
            // Grok sends no agentInfo: its version is `_meta.agentVersion`.
            agent_version: r
                .pointer("/agentInfo/version")
                .or_else(|| r.pointer("/_meta/agentVersion"))
                .and_then(Value::as_str)
                .map(str::to_string),
        };
        acp_log!(
            self.flavor,
            info,
            "initialized",
            load = self.init.load_session,
            resume = self.init.resume,
            // silent-ok: Option version: logged empty when agentInfo omits it
            version = self.init.agent_version.as_deref().unwrap_or_default(),
        );
        if self.flavor == Flavor::Grok {
            match grok_auth_method(&self.init.auth_methods, &*self.env) {
                Some(method) => {
                    self.request("authenticate", json!({"methodId": method}))?;
                    acp_log!(self.flavor, info, "authenticated", method,);
                }
                None => acp_log!(
                    self.flavor,
                    info,
                    "authenticate skipped",
                    offered = %self.init.auth_methods.join(","),
                    next = "session/new",
                ),
            }
        }
        Ok(&self.init)
    }

    /// Reopen `saved` (`session/resume` when advertised, it replays no history; else
    /// `session/load`), else open a new session. A failed reopen falls back to `session/new`,
    /// except `authRequired`, which a new session would hit too.
    pub fn open_session(&mut self, cwd: &str, saved: Option<&str>) -> Result<AcpSession, AcpError> {
        let reopen = if self.init.resume {
            Some("session/resume")
        } else if self.init.load_session {
            Some("session/load")
        } else {
            None
        };
        if let (Some(id), Some(method)) = (saved.filter(|s| !s.is_empty()), reopen) {
            let params = self
                .with_meta(json!({"sessionId": id, "cwd": cwd, "mcpServers": self.mcp_servers}));
            match self.request(method, params) {
                Ok(r) => {
                    acp_log!(self.flavor, info, "session reopened", session = id, method,);
                    return Ok(session_from(id.to_string(), true, &r));
                }
                Err(e @ AcpError::AuthRequired { .. }) => return Err(e),
                Err(e) => {
                    // Grok answers -32603 `data.code = FS_NOT_FOUND` for a session it no longer has.
                    let gone = matches!(&e, AcpError::Rpc { data: Some(d), .. }
                        if d.get("code").and_then(Value::as_str) == Some("FS_NOT_FOUND"));
                    acp_log!(self.flavor, warn, "reopen failed", session = id, method, gone, error = %e, next = "session/new",)
                }
            }
        }
        let params = self.with_meta(json!({"cwd": cwd, "mcpServers": self.mcp_servers}));
        let r = self.request("session/new", params)?;
        let id = r
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| AcpError::Protocol("session/new without sessionId".into()))?
            .to_string();
        let session = session_from(id, false, &r);
        acp_log!(self.flavor, info, "session opened", session = %session.id, models = session.models.len(),);
        Ok(session)
    }

    /// `params` plus `_meta.antigravity.disabledTools` (the CLI's own session field) when
    /// [`AcpClient::disabled_tools`] is set.
    fn with_meta(&self, mut params: Value) -> Value {
        if self.flavor == Flavor::Agy && !self.disabled_tools.is_empty() {
            tracing::info!(tools = %self.disabled_tools.join(","), "agy: acp tools disabled");
            params["_meta"] = json!({"antigravity": {"disabledTools": self.disabled_tools}});
        }
        params
    }

    /// Send the thread's model / effort pick before the prompt. Model: `session/set_config_option`
    /// on the CLI's model select, else `session/set_model`; skipped when the session already runs
    /// it or lists models without it. Effort: only through a `thought_level` select that offers
    /// the value. An error is returned for the caller to log; the turn may still run.
    pub fn apply_pick(
        &mut self,
        session: &AcpSession,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), AcpError> {
        let sid = session.id.as_str();
        let f = self.flavor;
        if let Some(m) = model.filter(|m| !m.is_empty()) {
            if session.current_model.as_deref() == Some(m) {
                acp_log!(f, debug, "model already current", session = sid, model = m,);
            } else if !session.models.is_empty() && !session.models.iter().any(|x| x.id == m) {
                acp_log!(
                    f,
                    warn,
                    "model not offered",
                    session = sid,
                    model = m,
                    offered = session.models.len(),
                    next = "CLI default model",
                );
            } else {
                let method = match &session.model_config_id {
                    Some(cfg) => {
                        self.request(
                            "session/set_config_option",
                            json!({"sessionId": sid, "configId": cfg, "value": m}),
                        )?;
                        "session/set_config_option"
                    }
                    None => {
                        self.request("session/set_model", json!({"sessionId": sid, "modelId": m}))?;
                        "session/set_model"
                    }
                };
                acp_log!(f, info, "model set", session = sid, model = m, method,);
            }
        }
        if let (Some(e), Some(cfg)) = (effort.filter(|e| !e.is_empty()), &session.effort_config_id)
            && session.efforts.iter().any(|x| x == e)
        {
            self.request(
                "session/set_config_option",
                json!({"sessionId": sid, "configId": cfg, "value": e}),
            )?;
            acp_log!(f, info, "effort set", session = sid, effort = e,);
        }
        Ok(())
    }

    /// One prompt turn. Past `timeout`: send `session/cancel`, wait [`AcpClient::cancel_grace`]
    /// for the answer, then `Err(Timeout)` (the caller kills the process).
    pub fn prompt(
        &mut self,
        session: &str,
        text: &str,
        timeout: Duration,
        on_progress: &mut dyn FnMut(&Progress),
    ) -> Result<TurnOutcome, AcpError> {
        let started = Instant::now();
        let mut turn = Turn {
            session,
            text: String::new(),
            usage: TurnUsage {
                calls: 1,
                ..TurnUsage::default()
            },
            worked: false,
            commands: None,
            on_progress,
        };
        let f = self.flavor;
        let id = self.next_id;
        let params = json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
        let result = match self.call(
            "session/prompt",
            params,
            Some(started + timeout),
            Some(&mut turn),
        ) {
            Ok(r) => r,
            Err(Some(AcpError::Rpc { code, message, .. }))
                if f == Flavor::Grok && EMPTY_RESPONSE.is_match(&message) =>
            {
                acp_log!(f, warn, "empty answer", session, id, code, error = %message,);
                return Ok(TurnOutcome {
                    text: turn.text,
                    stop_reason: "error".into(),
                    usage: turn.usage,
                    failure: Some(Failure::EmptyAnswer),
                });
            }
            Err(Some(e)) => return Err(e),
            Err(None) => {
                let ms = started.elapsed().as_millis() as u64;
                acp_log!(f, warn, "turn timed out, cancel sent", session, id, ms,);
                self.send(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}))?;
                let grace = Some(Instant::now() + self.cancel_grace);
                let after = self.wait(id, grace, Some(&mut turn));
                acp_log!(
                    f,
                    info,
                    "cancel done",
                    session,
                    id,
                    answered = after.is_ok(),
                );
                return Err(AcpError::Timeout {
                    method: "session/prompt".into(),
                    ms,
                });
            }
        };
        if turn.commands.is_some() {
            self.commands = turn.commands.take();
        }
        let stop_reason = result
            .get("stopReason")
            .and_then(Value::as_str)
            .ok_or_else(|| AcpError::Protocol("session/prompt without stopReason".into()))?
            .to_string();
        let usage = match f {
            Flavor::Agy => result.get("usage"),
            Flavor::Grok => result
                .pointer("/_meta/usage")
                .or_else(|| result.get("usage")),
        };
        if let Some(u) = usage {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            match f {
                Flavor::Agy => {
                    turn.usage.tokens.input = n("inputTokens");
                    turn.usage.tokens.output = n("outputTokens");
                    turn.usage.tokens.cache_read = n("cachedReadTokens");
                    turn.usage.tokens.cache_write_5m = n("cachedWriteTokens");
                    turn.usage.reasoning = n("thoughtTokens");
                }
                Flavor::Grok => {
                    // `inputTokens` includes the cached reads (spike 2026-12-05: 16877 uncached +
                    // 1664 cached = 18541); `TurnUsage` input is the uncached part.
                    turn.usage.tokens.input =
                        n("inputTokens").saturating_sub(n("cachedReadTokens"));
                    turn.usage.tokens.output = n("outputTokens");
                    turn.usage.tokens.cache_read = n("cachedReadTokens");
                    turn.usage.tokens.cache_write_5m = n("cacheCreationTokens");
                    turn.usage.reasoning = n("reasoningTokens");
                    turn.usage.calls = n("modelCalls").max(1);
                    // 1 tick = 1e-10 USD (spike 2026-12-05: tokens x published price matched).
                    if let Some(ticks) = u.get("costUsdTicks").and_then(Value::as_u64) {
                        turn.usage.reported_cost = Some(ticks as f64 / 1e10);
                    }
                }
            }
        }
        let mut failure = classify_answer(&turn.text);
        if f == Flavor::Grok
            && failure.is_none()
            && stop_reason == "end_turn"
            && turn.text.trim().is_empty()
            && !turn.worked
        {
            failure = Some(Failure::EmptyAnswer);
        }
        acp_log!(
            f,
            info,
            "turn done",
            session,
            ms = started.elapsed().as_millis() as u64,
            stop = %stop_reason,
            len = turn.text.len(),
            failure = ?failure,
        );
        Ok(TurnOutcome {
            text: turn.text,
            stop_reason,
            usage: turn.usage,
            failure,
        })
    }
}
