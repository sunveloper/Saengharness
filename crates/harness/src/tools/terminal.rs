// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! `run_terminal_command`: one bash command (Git Bash on Windows) with a timeout, bounded
//! output and a spill file for long output.
//! Every spawn goes through `common::process` (`Program::GitBash`); timeout or a dropped call
//! kills the whole tree (`kill_process_tree`). Rules: docs/harness.md#tools.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::llm::ToolDef;
use common::process::{
    ConsoleMode, Program, ProgramInputs, SpawnSpec, kill_process_tree, tokio_command,
};
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::log;
use super::{Tool, ToolCtx, ToolError, expected, invalid, paths};
use crate::log::Level;

const TOOL: &str = "run_terminal_command";
pub const MAX_TERMINAL_TIMEOUT_SECONDS: f64 = 600.0;
pub const DEFAULT_COMMAND_OUTPUT_LIMIT: usize = 50_000;
pub const TRUNCATION_MARKER: &str = "\n[...TRUNCATED DUE TO LENGTH...]\n";
/// After the command exits, how long its pipes may still deliver output (a background child
/// can hold them open forever).
pub(super) const DRAIN_GRACE: Duration = Duration::from_millis(500);
const MAX_PENDING_COLOR_SEQUENCE_LENGTH: usize = 32;
const SPILL_PREVIEW_HEAD: usize = 1_000;
const SPILL_PREVIEW_TAIL: usize = 2_000;
/// Below read_files' 10 MiB skip size, so the model can always page the file.
pub const SPILL_CAP_BYTES: usize = 10_000_000;
const SPILL_DIR_NAME: &str = "saengharness-terminal-output";
const SPILL_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Env: lower the spill threshold (integer >= 1000), else 50 000.
pub const SPILL_LIMIT_ENV: &str = "SAENGHARNESS_SPILL_LIMIT";
/// Env: the saengharness exe whose `ctx file` the spill marker offers.
pub const CTX_EXE_ENV: &str = "SAENGHARNESS_CTX_EXE";
/// Env set in every `run_terminal_command` shell: a per-session scratch dir outside the tree
/// ([`scratch_dir`]); layer 3 lets every role write under it (docs/orchestrator.md).
pub const SCRATCH_ENV: &str = "SAENGHARNESS_SCRATCH";

/// `<temp>/saengharness-scratch/<first 12 hex of sha256 of the normalized session dir>`: one dir per
/// session, never inside a repo. Not created here ([`spawn_shell`] does).
/// ponytail: scratch dirs are not pruned; upgrade = the spill dir's 24 h prune.
pub fn scratch_dir(session_dir: &Path) -> PathBuf {
    let key = paths::posix(&paths::normalize(session_dir));
    let key = if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    };
    let hash = crate::policy_guard::sha256_hex(key.as_bytes());
    std::env::temp_dir()
        .join("saengharness-scratch")
        .join(&hash[..12])
}

/// A JSON object string with keys in the given order (serde_json maps sort keys).
pub(super) fn obj(pairs: &[(&str, Value)]) -> String {
    let body: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}:{v}", Value::from(*k)))
        .collect();
    format!("{{{}}}", body.join(","))
}

pub(super) fn error_message(text: String) -> String {
    obj(&[("errorMessage", Value::String(text))])
}

pub(super) fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// First `n` chars of `s`.
pub(super) use common::text::clip_chars as head_chars;
/// Last `n` chars of `s`.
use common::text::clip_tail as tail_chars;

/// `1234567` -> `1,234,567` (JS `toLocaleString('en-US')` for integers).
pub fn en_us(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Clamp the timeout: `-1` = no timeout; non-finite -> 600; `<= 0` -> 30; else
/// at most 600.
pub fn clamp_timeout(seconds: Option<f64>) -> Option<f64> {
    let s = seconds?;
    Some(if s == -1.0 {
        -1.0
    } else if !s.is_finite() {
        MAX_TERMINAL_TIMEOUT_SECONDS
    } else if s <= 0.0 {
        30.0
    } else {
        s.min(MAX_TERMINAL_TIMEOUT_SECONDS)
    })
}

/// Command output limit: the env value when an integer >= 1000, else 50 000.
pub fn command_output_limit(env_value: Option<&str>) -> usize {
    env_value
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|v| *v >= 1_000)
        .unwrap_or(DEFAULT_COMMAND_OUTPUT_LIMIT)
}

/// Rewrite Windows nul redirects: `/([<>]\s*)nul(?![\w.])/gi` -> `$1/dev/null`, so a cmd-style
/// `> nul` does not create a literal `nul` file under Git Bash.
pub fn rewrite_windows_nul_redirects(command: &str) -> String {
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut i = 0;
    while i < chars.len() {
        if matches!(chars[i], '<' | '>') {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let is_nul = j + 3 <= chars.len()
                && chars[j..j + 3]
                    .iter()
                    .map(|c| c.to_ascii_lowercase())
                    .eq("nul".chars());
            let boundary = chars
                .get(j + 3)
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || *c == '_' || *c == '.'));
            if is_nul && boundary {
                out.extend(&chars[i..j]);
                out.push_str("/dev/null");
                i = j + 3;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Remove `\x1B[<digits;>m` color sequences.
fn strip_colors(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find("\x1b[") {
        out.push_str(&rest[..p]);
        let after = &rest[p + 2..];
        let params = after
            .find(|c: char| !(c.is_ascii_digit() || c == ';'))
            .unwrap_or(after.len());
        if after[params..].starts_with('m') {
            rest = &after[params + 1..];
        } else {
            out.push_str("\x1b[");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Byte index where a trailing `\x1B[<digits;>` (an unfinished color sequence) starts.
fn incomplete_color_start(s: &str) -> Option<usize> {
    let p = s.rfind("\x1b[")?;
    s[p + 2..]
        .chars()
        .all(|c| c.is_ascii_digit() || c == ';')
        .then_some(p)
}

/// Where long output goes once it overflows the limit.
pub struct SpillOptions {
    /// Called once, on the first overflow; returns the file to write.
    pub path: Box<dyn FnOnce() -> PathBuf + Send>,
    pub cap_bytes: usize,
    /// `SAENGHARNESS_CTX_EXE`: the marker then offers `ctx file` on the spill file.
    pub ctx_exe: Option<String>,
}

enum SpillFile {
    NotYet(Box<dyn FnOnce() -> PathBuf + Send>),
    Failed,
    At(PathBuf),
}

struct Spill {
    file: SpillFile,
    cap: usize,
    ctx_exe: Option<String>,
    bytes: usize,
    capped: bool,
}

/// Keeps a head and a tail of a child's output (lengths in chars),
/// strips color codes, and writes the full text to a spill file once it overflows.
pub struct BoundedOutputBuffer {
    max_len: usize,
    head_limit: usize,
    tail_limit: usize,
    head: String,
    tail: String,
    truncated: bool,
    pending_color: String,
    total_len: usize,
    spill: Option<Spill>,
}

impl BoundedOutputBuffer {
    /// Panics when `max_len` cannot fit the truncation marker.
    pub fn new(max_len: usize, spill: Option<SpillOptions>) -> Self {
        let marker = char_len(TRUNCATION_MARKER);
        assert!(
            max_len >= marker,
            "Output limit must fit the truncation marker"
        );
        let retained = max_len - marker;
        Self {
            max_len,
            head_limit: retained.div_ceil(2),
            tail_limit: retained / 2,
            head: String::new(),
            tail: String::new(),
            truncated: false,
            pending_color: String::new(),
            total_len: 0,
            spill: spill.map(|o| Spill {
                file: SpillFile::NotYet(o.path),
                cap: o.cap_bytes,
                ctx_exe: o.ctx_exe,
                bytes: 0,
                capped: false,
            }),
        }
    }

    pub fn append(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        let mut normalized = std::mem::take(&mut self.pending_color) + value;
        if let Some(p) = incomplete_color_start(&normalized)
            && char_len(&normalized[p..]) <= MAX_PENDING_COLOR_SEQUENCE_LENGTH
        {
            self.pending_color = normalized.split_off(p);
        }
        let normalized = strip_colors(&normalized);
        if normalized.is_empty() {
            return;
        }
        self.total_len += char_len(&normalized);
        if !self.truncated {
            let combined = std::mem::take(&mut self.head) + &normalized;
            if char_len(&combined) <= self.max_len {
                self.head = combined;
                return;
            }
            self.truncated = true;
            self.write_spill(&combined);
            self.head = head_chars(&combined, self.head_limit).to_string();
            self.tail = tail_chars(&combined, self.tail_limit).to_string();
            return;
        }
        self.write_spill(&normalized);
        let joined = std::mem::take(&mut self.tail) + &normalized;
        self.tail = tail_chars(&joined, self.tail_limit).to_string();
    }

    fn write_spill(&mut self, text: &str) {
        let Some(spill) = self.spill.as_mut() else {
            return;
        };
        if matches!(spill.file, SpillFile::Failed) || spill.capped {
            return;
        }
        let mut bytes = text.as_bytes();
        if spill.bytes + bytes.len() > spill.cap {
            bytes = &bytes[..spill.cap - spill.bytes];
            spill.capped = true;
        }
        let file = std::mem::replace(&mut spill.file, SpillFile::Failed);
        let written = match file {
            SpillFile::NotYet(path_fn) => {
                let path = path_fn();
                let ok = path
                    .parent()
                    .is_none_or(|d| std::fs::create_dir_all(d).is_ok())
                    && std::fs::write(&path, bytes).is_ok();
                ok.then_some(path)
            }
            SpillFile::At(path) => std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .and_then(|mut f| f.write_all(bytes))
                .is_ok()
                .then_some(path),
            SpillFile::Failed => None,
        };
        match written {
            Some(path) => {
                spill.file = SpillFile::At(path);
                spill.bytes += bytes.len();
            }
            None => log(
                Level::Warn,
                "run_terminal_command: spill write failed, preview only",
                json!({}),
            ),
        }
    }

    /// Head + tail chars kept in memory.
    pub fn retained_len(&self) -> usize {
        char_len(&self.head) + char_len(&self.tail)
    }

    /// The text for the result: head, or head + marker + tail (+ spill pointer) when truncated.
    /// Secret shapes are redacted before it leaves (feedback #34): known values from the settings
    /// (`common::redact::global`) and the high-precision patterns (`scrub`).
    pub fn format(&self) -> String {
        let text = self.format_raw();
        let (scrubbed, hits) = common::redact::scrub(&common::redact::global().redact(&text));
        if hits > 0 {
            log(
                Level::Info,
                "run_terminal_command: secret shapes redacted in output",
                json!({"hits": hits}),
            );
        }
        scrubbed
    }

    fn format_raw(&self) -> String {
        if !self.truncated {
            return self.head.clone();
        }
        let Some(spill) = &self.spill else {
            return format!("{}{TRUNCATION_MARKER}{}", self.head, self.tail);
        };
        let (location, search) = match &spill.file {
            SpillFile::At(path) => {
                let file = path.display();
                let capped = if spill.capped {
                    format!(", first {} bytes only", en_us(spill.cap))
                } else {
                    String::new()
                };
                let search = spill
                    .ctx_exe
                    .as_ref()
                    .map(|exe| {
                        format!(
                            ". Or pull only what you need: \"{exe}\" ctx file {file} --intent \"what you are looking for\""
                        )
                    })
                    .unwrap_or_default(); // silent-ok: no ctx exe configured means no hint suffix; Option, no error type
                (
                    format!("Full output file: {file} (page it with read_files offset=N){capped}"),
                    search,
                )
            }
            _ => (
                "Full output file: none (the write failed)".to_string(),
                String::new(),
            ),
        };
        format!(
            "{}\n[...TRUNCATED DUE TO LENGTH: {} chars total. {location}{search}...]\n{}",
            head_chars(&self.head, SPILL_PREVIEW_HEAD),
            en_us(self.total_len),
            tail_chars(&self.tail, SPILL_PREVIEW_TAIL)
        )
    }
}

static SPILL_COUNTER: AtomicU64 = AtomicU64::new(0);
static SPILL_DIR_PRUNED: AtomicBool = AtomicBool::new(false);

/// A fresh spill file `<temp>/saengharness-terminal-output/<ms>-<pid>-<n>-<stream>.log`. The first
/// call per process deletes spill files older than a day.
pub fn terminal_output_spill_path(stream: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(SPILL_DIR_NAME);
    if !SPILL_DIR_PRUNED.swap(true, Ordering::SeqCst)
        && let Ok(entries) = std::fs::read_dir(&dir)
    {
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > SPILL_MAX_AGE);
            if old {
                let _ = std::fs::remove_file(entry.path()); // silent-ok: best-effort cleanup of an old spill file
            }
        }
    }
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let n = SPILL_COUNTER.fetch_add(1, Ordering::SeqCst) + 1;
    dir.join(format!("{ms}-{}-{n}-{stream}.log", std::process::id()))
}

/// Length of the longest prefix of `bytes` that does not end inside a UTF-8 sequence.
fn utf8_complete_prefix(bytes: &[u8]) -> usize {
    let n = bytes.len();
    for back in 1..=n.min(4) {
        let b = bytes[n - back];
        if b & 0xC0 != 0x80 {
            let need = match b {
                0xF0.. => 4,
                0xE0.. => 3,
                0xC0.. => 2,
                _ => 1,
            };
            return if need > back { n - back } else { n };
        }
    }
    n
}

/// Read `pipe` to EOF into `buf`, decoding UTF-8 across chunk borders (lossy).
async fn drain<R: AsyncRead + Unpin>(pipe: Option<R>, buf: &mut BoundedOutputBuffer) {
    drain_with(pipe, |s| buf.append(s)).await;
}

/// [`drain`] into any sink: background tasks append to a shared buffer.
pub(super) async fn drain_with<R: AsyncRead + Unpin>(pipe: Option<R>, mut sink: impl FnMut(&str)) {
    let Some(mut pipe) = pipe else {
        return;
    };
    let mut chunk = vec![0u8; 16 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) => break,
            Err(e) => {
                log(
                    Level::Warn,
                    "terminal: output pipe read failed",
                    json!({"error": e.to_string(), "reason": "output may be truncated"}),
                );
                break;
            }
            Ok(n) => {
                pending.extend_from_slice(&chunk[..n]);
                let cut = utf8_complete_prefix(&pending);
                let rest = pending.split_off(cut);
                sink(&String::from_utf8_lossy(&pending));
                pending = rest;
            }
        }
    }
    if !pending.is_empty() {
        sink(&String::from_utf8_lossy(&pending));
    }
}

/// A stdout/stderr buffer with the env spill limit and spill file.
pub(super) fn output_buffer(stream: &'static str) -> BoundedOutputBuffer {
    let limit = command_output_limit(std::env::var(SPILL_LIMIT_ENV).ok().as_deref());
    let ctx_exe = std::env::var(CTX_EXE_ENV).ok().filter(|s| !s.is_empty());
    BoundedOutputBuffer::new(
        limit,
        Some(SpillOptions {
            path: Box::new(move || terminal_output_spill_path(stream)),
            cap_bytes: SPILL_CAP_BYTES,
            ctx_exe,
        }),
    )
}

/// Spawn `command` in the process shell ([`super::shell::current`]: `bash -c`, else PowerShell
/// `-EncodedCommand`) in `cwd` with piped stdout/stderr (Windows: no tokio kill on drop, the
/// caller kills the tree; bash gets `MSYS=disable_pcon`). `stdin`: written whole then closed on
/// a task of its own (a body longer than the pipe buffer must not deadlock the exit wait); `None`
/// = null stdin. The child's env is the bot's minus [`scrub_env`]'s names.
pub(super) fn spawn_shell(
    command: &str,
    cwd: PathBuf,
    stdin: Option<&str>,
    scratch: &Path,
) -> Result<tokio::process::Child, String> {
    let shell = super::shell::current().as_ref().map_err(String::clone)?;
    let bash = shell.kind == super::shell::Kind::Bash;
    let inputs = ProgramInputs {
        git_bash_path: bash.then(|| shell.exe.to_string_lossy().into_owned()),
        ..ProgramInputs::default()
    };
    let program = if bash {
        Program::GitBash
    } else {
        Program::TerminalShell
    };
    let spec = SpawnSpec {
        program: &program,
        inputs: &inputs,
        args: super::shell::args(&shell.kind, command),
        cwd: Some(cwd),
        console: ConsoleMode::Inherit,
        show_tool_consoles: false,
    };
    let mut cmd = tokio_command(&spec).map_err(|e| e.to_string())?;
    // Windows: the tree guard kills root and descendants; tokio's kill would orphan them first.
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(!cfg!(windows));
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    }
    // The bot's namespace and secret-named vars stay out of the child (feedback theme 6): a
    // repo's tests read `SAENGHARNESS_*`/`ANVIL_*` as their own settings and fail, and a debug
    // print of the env dumped keys into the transcript (#34).
    let (env, dropped) = scrub_env(std::env::vars());
    cmd.env_clear().envs(env);
    if dropped > 0 {
        log(
            Level::Info,
            "run_terminal_command: env scrubbed",
            json!({"dropped": dropped}),
        );
    }
    // The harness never reads SCRATCH_ENV from its own env: the value is always this session's.
    if let Err(e) = std::fs::create_dir_all(scratch) {
        log(
            Level::Error,
            "run_terminal_command: scratch dir not created",
            json!({"op": TOOL, "path": scratch.display().to_string(), "error": e.to_string(),
                   "next": "the shell still starts; a write to it fails inside the command"}),
        );
    }
    cmd.env(SCRATCH_ENV, paths::posix(scratch));
    // No editor can open in a piped shell: an interactive git step (`rebase --continue`,
    // `commit` without -m) would hang until the timeout (feedback #2).
    cmd.env("GIT_EDITOR", "true");
    if cfg!(windows) {
        // Python reads/writes UTF-8 instead of cp1252: a heredoc script on a UTF-8 file no longer
        // dies with `UnicodeDecodeError: 'charmap' codec can't decode byte` (feedback L#51).
        cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    }
    if cfg!(windows) && bash {
        // Keep other MSYS options; stop Git Bash descendants from allocating a ConPTY.
        let msys = std::env::var("MSYS").unwrap_or_default(); // silent-ok: MSYS is optional, unset means no extra options
        let msys = [msys.as_str(), "disable_pcon"]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        cmd.env("MSYS", msys);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let Some(body) = stdin {
        let body = body.to_owned();
        match child.stdin.take() {
            Some(mut pipe) => {
                tokio::spawn(async move {
                    use tokio::io::AsyncWriteExt;
                    // A child that exits before reading (EPIPE) is its own result; the write
                    // error is logged, never returned: the command's exit code tells the story.
                    let written = async {
                        pipe.write_all(body.as_bytes()).await?;
                        pipe.shutdown().await
                    }
                    .await;
                    if let Err(e) = written {
                        log(
                            Level::Warn,
                            "run_terminal_command: stdin body not fully written",
                            json!({"chars": char_len(&body), "error": e.to_string(),
                                   "reason": "the child closed stdin early; its exit code is the result"}),
                        );
                    }
                });
            }
            None => {
                return Err("stdin pipe not available on the spawned process".into());
            }
        }
    }
    Ok(child)
}

/// Kills the command's whole tree on drop unless disarmed: covers the timeout and a dropped
/// (cancelled) call. Runs on a thread: `kill_process_tree` polls up to 5 s.
struct TreeGuard {
    pid: Option<u32>,
    armed: bool,
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(pid) = self.pid else { return };
        log(
            Level::Warn,
            "run_terminal_command: killing process tree",
            json!({"pid": pid}),
        );
        std::thread::spawn(move || {
            kill_process_tree(pid);
        });
    }
}

/// Parsed `run_terminal_command` input.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalArgs {
    pub command: String,
    pub background: bool,
    pub cwd: Option<String>,
    /// Clamped; `-1` = wait forever. An omitted field is the schema default 30, or
    /// [`RUNNER_DEFAULT_TIMEOUT_SECONDS`] for a build/test runner command.
    pub timeout_seconds: Option<f64>,
    /// Written to the process's stdin verbatim, then closed (feedback theme 2,
    /// docs/llm-feedback-triage.md): `python -` / `node -` / `bash -s` take a script body with no
    /// shell quoting. `None` = stdin is null, as before.
    pub stdin: Option<String>,
}

/// Lenient top-level aliases (feedback L#17, docs/llm-feedback-triage.md theme 18): `cmd` =
/// `command`, `timeout` = `timeout_seconds`; the real key wins. Listed in [`Tool::aliases`] so
/// the strict-key check lets them through.
pub const ALIASES: [&str; 2] = ["cmd", "timeout"];

/// The omitted-timeout default for a command whose program is a build/test runner (feedback
/// theme 4 / #1): the schema's 30 s killed `cargo test` and `npm run build` silently.
pub const RUNNER_DEFAULT_TIMEOUT_SECONDS: f64 = 300.0;
/// The omitted-timeout default for everything else (the schema's `default: 30`).
pub const DEFAULT_TIMEOUT_SECONDS: f64 = 30.0;
/// Programs whose first word (after `NAME=value` and `cd x &&` prefixes, path and `.exe`
/// stripped) means a build or test run. One regex, matched against the program name only: the
/// Node launchers are command words the tool classifies, never spawned here (check-runtime).
static RUNNER_PROGRAM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:cargo|npm|pnpm|yarn|bun|npx|tsc|pytest|go|gradlew?|mvn|make|dotnet)$")
        .expect("runner program regex compiles")
});

/// The default `timeout_seconds` for `command` when the model omitted it.
pub fn default_timeout_seconds(command: &str) -> f64 {
    // `cd dir && cargo test`: the runner is the first program after the chain operators.
    let runner = command.split("&&").map(str::trim).any(|segment| {
        let p = program_name(segment);
        let base = p
            .trim_matches('"')
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(p) // silent-ok: rsplit always yields at least the whole string
            .trim_end_matches(".exe");
        RUNNER_PROGRAM.is_match(base) || (base == "git" && git_runs_hooks(segment))
    });
    if runner {
        RUNNER_DEFAULT_TIMEOUT_SECONDS
    } else {
        DEFAULT_TIMEOUT_SECONDS
    }
}

/// True when a `git` segment's subcommand runs hooks (commit, merge, push, rebase; triage item
/// 22). Global options before the subcommand are skipped: `-C <dir>`, `-c <k=v>`, `--opt[=v]`.
fn git_runs_hooks(segment: &str) -> bool {
    let mut words = segment.split_whitespace().skip_while(|w| w.contains('='));
    words.next(); // the git program itself
    while let Some(w) = words.next() {
        match w {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                words.next();
            }
            _ if w.starts_with('-') => {}
            _ => return matches!(w, "commit" | "merge" | "push" | "rebase"),
        }
    }
    false
}

/// Longest `command` echoed back in a result (feedback #25): past it, the head plus the length.
const ECHOED_COMMAND_CHARS: usize = 200;

/// The `command` key of a result: the command, or its first 200 chars and the total when longer
/// (a heredoc or script body would otherwise come back twice).
pub fn echoed_command(command: &str) -> String {
    let total = char_len(command);
    if total <= ECHOED_COMMAND_CHARS {
        return command.to_owned();
    }
    let head: String = command.chars().take(ECHOED_COMMAND_CHARS).collect();
    format!("{head}… ({total} chars)")
}

/// Env var names the shell child never inherits (feedback theme 6, #16 #34): the bot's own
/// namespace and the two secrets `runner::SECRET_ENV_VARS` names; `CLAUDE_CONFIG_DIR` so a
/// `claude` run inside the shell uses its default account, not the bot's pick.
const SCRUBBED_ENV_PREFIXES: [&str; 3] = ["SAENGHARNESS_", "ANVIL_", "HARNESS_"];
const SCRUBBED_ENV_VARS: [&str; 3] = ["DISCORD_BOT_TOKEN", "AZDO_PAT", "CLAUDE_CONFIG_DIR"];
/// Bot-namespace vars the harness tools read from their own children, kept.
/// `WORKSPACE_ENV` is NOT kept (test binaries read it as in-place mode); `scrub_env` sets
/// [`HOOK_IN_PLACE_ENV`] instead when the parent is in-place (owner, 2026-12-10).
const KEPT_ENV_VARS: [&str; 4] = [
    CTX_EXE_ENV,
    "SAENGHARNESS_KEEP_URL",
    "SAENGHARNESS_KEEP_TOKEN",
    "SAENGHARNESS_KEEP_EXE",
];

/// `1` on a shell child when the parent thread is in-place. Hook-only: just the repo's
/// check-branch hook (`xtask`) reads it; no library code may.
pub const HOOK_IN_PLACE_ENV: &str = "SAENGHARNESS_HOOK_IN_PLACE";

/// `base` minus the scrubbed names, secret-named vars (`common::redact` naming: a `_` segment
/// ending in TOKEN/KEY/SECRET/PAT/PASSWORD/WEBHOOK) and the bot namespace; returns the kept
/// pairs and how many went. Names compare case-insensitively on Windows.
pub fn scrub_env(
    base: impl IntoIterator<Item = (String, String)>,
) -> (Vec<(String, String)>, usize) {
    let mut dropped = 0;
    let base: Vec<(String, String)> = base.into_iter().collect();
    let in_place = base.iter().any(|(k, v)| {
        let same = if cfg!(windows) {
            k.eq_ignore_ascii_case(common::rule_hook::WORKSPACE_ENV)
        } else {
            k == common::rule_hook::WORKSPACE_ENV
        };
        same && v.trim() == "in_place"
    });
    let mut kept: Vec<(String, String)> = base
        .into_iter()
        .filter(|(k, _)| {
            let upper = k.to_ascii_uppercase();
            let same = |s: &str| {
                if cfg!(windows) { upper == s } else { k == s }
            };
            let keep = KEPT_ENV_VARS.iter().any(|s| same(s))
                || !(SCRUBBED_ENV_PREFIXES.iter().any(|p| upper.starts_with(p))
                    || SCRUBBED_ENV_VARS.iter().any(|s| same(s))
                    || common::redact::is_secret_name(k));
            if !keep {
                dropped += 1;
            }
            keep
        })
        .collect();
    if in_place {
        kept.push((HOOK_IN_PLACE_ENV.to_owned(), "1".to_owned()));
    }
    (kept, dropped)
}

/// Zod-equivalent validation of the tool input.
pub fn parse_args(input: &Value) -> Result<TerminalArgs, ToolError> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let command = match input.get("command").or_else(|| input.get("cmd")) {
        Some(Value::String(s)) if s.is_empty() => {
            issues.push(("command".into(), "Command cannot be empty".into()));
            None
        }
        Some(Value::String(s)) => Some(s.clone()),
        other => {
            issues.push(("command".into(), expected("string", other)));
            None
        }
    };
    let background = match input.get("process_type") {
        None => false,
        Some(Value::String(s)) if s == "SYNC" => false,
        Some(Value::String(s)) if s == "BACKGROUND" => true,
        Some(_) => {
            issues.push((
                "process_type".into(),
                "Invalid option: expected one of \"SYNC\"|\"BACKGROUND\"".into(),
            ));
            false
        }
    };
    let cwd = match input.get("cwd") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        other => {
            issues.push(("cwd".into(), expected("string", other)));
            None
        }
    };
    let timeout_seconds = match input
        .get("timeout_seconds")
        .or_else(|| input.get("timeout"))
    {
        // silent-ok: a missing command is already an issue above, the default is never used
        None => Some(default_timeout_seconds(
            command.as_deref().unwrap_or_default(), // silent-ok: see above
        )),
        Some(Value::Number(n)) => n.as_f64(),
        other => {
            issues.push(("timeout_seconds".into(), expected("number", other)));
            None
        }
    };
    let stdin = match input.get("stdin") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        other => {
            issues.push(("stdin".into(), expected("string", other)));
            None
        }
    };
    if !issues.is_empty() {
        return Err(invalid(TOOL, &issues, None));
    }
    Ok(TerminalArgs {
        command: command.unwrap_or_default(), // silent-ok: command is required, issues above return Invalid when missing
        background,
        cwd,
        timeout_seconds: clamp_timeout(timeout_seconds),
        stdin,
    })
}

/// Where a command runs when the turn's root is gone (`merge_main` removes the integration
/// worktree under a live session, feedback #37 #75): `(dir, rule)`, `None` while the root exists
/// or when `cwd_arg` is absolute (a missing absolute cwd keeps failing at spawn). The nearest
/// existing ancestor `A`; `A` inside a git work tree (rule `git_ancestor`), else the main checkout
/// when `A` is its `<main>-wt` worktree root (`main_checkout`, `common::worktree_gc::wt_root`),
/// else `A` (`ancestor`). Shared with `shell_guard::command_dir`; logs nothing.
pub fn cwd_fallback(root: &Path, cwd_arg: Option<&str>) -> Option<(PathBuf, &'static str)> {
    if root.is_dir() || cwd_arg.is_some_and(|c| Path::new(c).is_absolute()) {
        return None;
    }
    let a = root.ancestors().find(|a| a.is_dir())?;
    if a.ancestors().any(|d| d.join(".git").exists()) {
        return Some((a.to_path_buf(), "git_ancestor"));
    }
    let main = a
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix("-wt"))
        .and_then(|n| a.parent().map(|p| p.join(n)))
        .filter(|m| m.is_dir());
    Some(match main {
        Some(m) => (m, "main_checkout"),
        None => (a.to_path_buf(), "ancestor"),
    })
}

/// Runs the command; when the root is gone it runs in [`cwd_fallback`]'s dir and the result
/// carries `cwd_fallback`.
pub async fn run_terminal_command(args: TerminalArgs, root: &Path) -> String {
    run_terminal_command_in(args, root, &scratch_dir(root)).await
}

/// [`run_terminal_command`] with the shell's `SAENGHARNESS_SCRATCH` dir given (the tool passes
/// `scratch_dir(ctx.session_dir)`; the plain form derives it from `root`).
pub async fn run_terminal_command_in(args: TerminalArgs, root: &Path, scratch: &Path) -> String {
    let Some((dir, rule)) = cwd_fallback(root, args.cwd.as_deref()) else {
        return run_in(args, root, scratch).await;
    };
    log(
        Level::Info,
        "run_terminal_command: root gone, fell back",
        json!({"op": TOOL, "gone_root": root.display().to_string(),
               "dir": dir.display().to_string(), "rule": rule}),
    );
    let out = run_in(args, &dir, scratch).await;
    let body = out.strip_suffix('}').unwrap_or(&out); // silent-ok: every result is an obj() ending in `}`
    let sep = if body.len() > 1 { "," } else { "" };
    format!(
        "{body}{sep}\"cwd_fallback\":{}}}",
        Value::from(dir.display().to_string())
    )
}

/// Run one command from `root` and return the result JSON.
async fn run_in(args: TerminalArgs, root: &Path, scratch: &Path) -> String {
    // `> nul` is right under PowerShell (`$null` too); only bash would create a `nul` file.
    let command = if cfg!(windows) && !super::shell::is_powershell() {
        rewrite_windows_nul_redirects(&args.command)
    } else {
        args.command.clone()
    };
    if let Some(reason) = rule_hook_denial(&command) {
        return obj(&[
            ("command", Value::String(command)),
            (
                "message",
                Value::String(format!(
                    "Command blocked by the Saengharness rule hook, not run: {reason}"
                )),
            ),
        ]);
    }
    let cwd = paths::resolve(root, args.cwd.as_deref().unwrap_or(".")).full;
    // A sub-agent's command rooted in its parent's working tree (owner 2026-11-16): refused
    // like a write there. Only a child with its own worktree is held to it: a read-only child
    // runs in the parent's tree by design.
    if args.cwd.is_some()
        && let Some(reason) = super::worktree::command_cwd_denial(root, &cwd)
    {
        return obj(&[
            ("command", Value::String(command)),
            ("cwd", Value::String(cwd.display().to_string())),
            (
                "message",
                Value::String(format!("Command not run: {reason}")),
            ),
        ]);
    }
    if args.background {
        return match super::background::global().start_in(
            &command,
            cwd,
            args.stdin.as_deref(),
            scratch,
        ) {
            Ok(id) => obj(&[
                ("command", Value::String(echoed_command(&command))),
                ("taskId", Value::String(id)),
                ("message", Value::String(BACKGROUND_STARTED.into())),
            ]),
            Err(e) => spawn_failed(e),
        };
    }
    log(
        Level::Info,
        "run_terminal_command: start",
        json!({"program": program_name(&command), "chars": char_len(&command),
               "stdin_chars": args.stdin.as_deref().map(char_len),
               "cwd": cwd.display().to_string(), "timeout_seconds": args.timeout_seconds}),
    );
    let mut child = match spawn_shell(&command, cwd, args.stdin.as_deref(), scratch) {
        Ok(child) => child,
        Err(e) => return spawn_failed(e),
    };
    let mut guard = TreeGuard {
        pid: child.id(),
        armed: true,
    };
    let started = Instant::now();
    let (stdout_pipe, stderr_pipe) = (child.stdout.take(), child.stderr.take());
    let (mut stdout, mut stderr) = (output_buffer("stdout"), output_buffer("stderr"));
    let finished = {
        let drains = async {
            tokio::join!(
                drain(stdout_pipe, &mut stdout),
                drain(stderr_pipe, &mut stderr)
            );
        };
        tokio::pin!(drains);
        // The exit ends the command, not EOF: a background child (`npm run dev &`) keeps the
        // pipes open after bash exits. Output still in flight gets DRAIN_GRACE.
        let work = async {
            let mut drained = false;
            let status = tokio::select! {
                status = child.wait() => status,
                () = &mut drains => {
                    drained = true;
                    child.wait().await
                }
            };
            if !drained
                && tokio::time::timeout(DRAIN_GRACE, &mut drains)
                    .await
                    .is_err()
            {
                log(
                    Level::Warn,
                    "run_terminal_command: pipe held open after exit, stopped reading",
                    json!({"grace_ms": DRAIN_GRACE.as_millis() as u64}),
                );
            }
            status
        };
        match args.timeout_seconds {
            Some(t) if t >= 0.0 => tokio::time::timeout(Duration::from_secs_f64(t), work)
                .await
                .ok(),
            _ => Some(work.await),
        }
    };
    let Some(status) = finished else {
        let t = args.timeout_seconds.unwrap_or_default(); // silent-ok: only reached when a timeout elapsed, so timeout_seconds is Some
        log(
            Level::Warn,
            "run_terminal_command: timed out, tree killed",
            json!({"timeout_seconds": t}),
        );
        let mut pairs = output_pairs(command, &stdout, &stderr);
        pairs.push((
            "errorMessage",
            Value::String(format!("Command timed out after {t} seconds")),
        ));
        return obj(&pairs);
    };
    guard.armed = false;
    let status = match status {
        Ok(status) => status,
        Err(e) => return error_message(format!("Terminal command process failed: {e}")),
    };
    let exit_code = status.code();
    log(
        Level::Info,
        "run_terminal_command: done",
        json!({"exitCode": exit_code, "ms": started.elapsed().as_millis() as u64}),
    );
    let piped = has_unguarded_pipe(&command);
    let mut pairs = output_pairs(command, &stdout, &stderr);
    if let Some(code) = exit_code {
        pairs.push(("exitCode", Value::from(code)));
    }
    if piped {
        pairs.push((
            "exitCode_note",
            Value::from("last command of the pipe; prefix set -o pipefail"),
        ));
    }
    obj(&pairs)
}

/// A `|` pipe outside quotes (not `||`) in a command that does not set pipefail: `exitCode` is
/// then the last pipe stage's. `rule_hook::segments` is the quote-aware splitter; a pipe is the
/// gap between two segments that is a lone `|`.
fn has_unguarded_pipe(command: &str) -> bool {
    if command.contains("pipefail") {
        return false;
    }
    let segs = common::rule_hook::segments(command);
    let mut end = 0;
    for seg in &segs {
        let Some(at) = command[end..].find(seg) else {
            return false;
        };
        let start = end + at;
        if end > 0 && command[end..start].trim() == "|" {
            return true;
        }
        end = start + seg.len();
    }
    false
}

/// A sub-agent's session (`<parent session>/agents/<name>`): its commands get evidence ids.
pub(super) fn is_child_session(session_dir: &Path) -> bool {
    session_dir
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|n| n == super::agents::AGENTS_DIR)
}

/// A child's finished command (M6): issue its system evidence id (`brief::issue_evidence`) and
/// show it as the last key, `evidenceId`, so its report can cite it. A result that is not a JSON
/// object (never, today) is returned unchanged.
fn with_evidence(out: String, command: &str, ctx: &ToolCtx, took: Duration) -> String {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&out) else {
        return out; // silent-ok: every result is an obj(); a non-object has nothing to tag
    };
    let exit = map
        .get("exitCode")
        .and_then(Value::as_i64)
        .and_then(|c| i32::try_from(c).ok());
    let stdout = map
        .get("stdout")
        .and_then(Value::as_str)
        .unwrap_or_default(); // silent-ok: an error result has no stdout
    let e = crate::brief::issue_evidence(
        &ctx.session_dir,
        command,
        &ctx.cwd.to_string_lossy(),
        exit,
        u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
        stdout,
    );
    append_evidence_id(&out, map.is_empty(), &e.id)
}

/// `out` (a JSON object) with `evidenceId` added as its last key.
pub(super) fn append_evidence_id(out: &str, empty: bool, id: &str) -> String {
    let body = out.strip_suffix('}').unwrap_or(out); // silent-ok: an object ends in `}`
    let sep = if empty { "" } else { "," };
    format!("{body}{sep}\"evidenceId\":{}}}", Value::from(id))
}

/// The `message` of a BACKGROUND start. The last sentence is feedback theme 20's S line
/// (docs/llm-feedback-triage.md): every child of the turn dies with it (the bot's job object), so
/// a run longer than the turn needs the one documented escape, the bot's keeper (docs/keeper.md).
pub const BACKGROUND_STARTED: &str = "Started in the background; the command itself is the task, so do not add `&` (a detached part exits at once and its work goes untracked). Read its output with task_output (a short wait_seconds, post progress between polls; stop: true to kill it; the running report carries elapsed_s). Background tasks end when this turn ends, detached children included (`&`, nohup, start /b). A run that must outlive the turn (a long measurement, a dev server): when `SAENGHARNESS_KEEP_EXE` is set, run `\"$SAENGHARNESS_KEEP_EXE\" keep start <name> -- <cmd>`, read its output with `keep log <name>` and stop it with `keep stop <name>`.";

/// `command` (cut past 200 chars), `stdout` and a non-empty `stderr`, in the result order.
pub(super) fn output_pairs(
    command: String,
    stdout: &BoundedOutputBuffer,
    stderr: &BoundedOutputBuffer,
) -> Vec<(&'static str, Value)> {
    let mut pairs = vec![
        ("command", Value::String(echoed_command(&command))),
        ("stdout", Value::String(stdout.format())),
    ];
    let stderr = stderr.format();
    if !stderr.is_empty() {
        pairs.push(("stderr", Value::String(stderr)));
    }
    pairs
}

/// The program a command line runs, for logs: the first word that is not a `NAME=value`
/// assignment. The rest of the line (headers, tokens, passwords) never reaches a log.
fn program_name(command: &str) -> &str {
    command
        .split_whitespace()
        .find(|w| !w.contains('='))
        .unwrap_or("")
}

/// In-process rule hook (`common::rule_hook`): the deny reason for `command` under this turn's
/// context file (env `SAENGHARNESS_RULE_HOOK`), or `None` to run. Unset env = off; an unreadable
/// context file = WARN and run (fail open).
fn rule_hook_denial(command: &str) -> Option<String> {
    let path = std::env::var_os(common::rule_hook::ENV).filter(|p| !p.is_empty())?;
    let path = PathBuf::from(path);
    let ctx = match common::rule_hook::load_context(&path) {
        Ok(ctx) => ctx,
        Err(error) => {
            log(
                Level::Warn,
                "run_terminal_command: rule hook skipped",
                json!({"path": path.display().to_string(), "error": error,
                       "reason": "context unreadable, fail open"}),
            );
            return None;
        }
    };
    let reason = common::rule_hook::deny_reason(command, &ctx)?;
    log(
        Level::Info,
        "run_terminal_command: rule hook denied",
        json!({"program": program_name(command), "reason": head_chars(&reason, 300)}),
    );
    Some(reason)
}

pub(super) fn spawn_failed(reason: String) -> String {
    log(
        Level::Warn,
        "run_terminal_command: spawn failed",
        json!({"error": reason}),
    );
    error_message(format!("Failed to spawn command: {reason}"))
}

pub struct RunTerminalCommand;

impl Tool for RunTerminalCommand {
    fn aliases(&self) -> &'static [&'static str] {
        &ALIASES
    }

    fn def(&self) -> ToolDef {
        ToolDef {
            name: TOOL.into(),
            description: Some(description(super::shell::is_powershell())),
            parameters: json!({
                "type": "object",
                "description": "Execute a CLI command from the **project root** (different from the user's cwd).",
                "properties": {
                    "command": {
                        "type": "string",
                        "minLength": 1,
                        "description": command_description()
                    },
                    "process_type": {
                        "default": "SYNC",
                        "type": "string",
                        "enum": ["SYNC", "BACKGROUND"],
                        "description": "Either SYNC (waits, returns output) or BACKGROUND (runs in background). Default SYNC"
                    },
                    "cwd": {
                        "type": "string",
                        "description": "The working directory to run the command in. Default is the project root."
                    },
                    "timeout_seconds": {
                        "default": 30,
                        "type": "number",
                        "description": "Seconds to wait. Default 30 (300 when the command runs a build/test runner: cargo, npm, pnpm, npx, tsc, pytest, go, gradle, mvn, make, dotnet, or git commit/merge/push/rebase, which run hooks); set it when the command really runs longer. Max 600; -1 waits forever (open-ended commands only). Ignored for BACKGROUND, which suits long-running processes."
                    },
                    "stdin": {
                        "type": "string",
                        "description": "Text written to the process's stdin verbatim, then closed. Use it for a script body with no shell quoting: command `python -` / `node -` / `bash -s` and the whole script here (quotes, backslashes and backticks survive as written). Omitted = no stdin."
                    }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let args = parse_args(&input)?;
            let (command, background) = (args.command.clone(), args.background);
            let started = Instant::now();
            let out = run_terminal_command_in(args, &ctx.cwd, &scratch_dir(&ctx.session_dir)).await;
            if background || !is_child_session(&ctx.session_dir) {
                return Ok(out);
            }
            Ok(with_evidence(out, &command, ctx, started.elapsed()))
        })
    }
}

const BASH_COMMAND: &str = "CLI command. Always executed with bash (Git Bash on Windows), so use POSIX syntax on every OS: `mv`/`rm`, `/dev/null`, heredocs. Never use cmd.exe syntax like `del`, `move`, or `> nul` — on Windows `> nul` creates a literal file named \"nul\" that is very hard to delete.";
const POWERSHELL_COMMAND: &str = "CLI command. Executed with PowerShell (no Git Bash on this machine), so use PowerShell syntax: `Remove-Item`, `Move-Item`, `Get-ChildItem`, `$null`, `$env:NAME`, `;` between statements. No bash heredocs or `&&` chains in Windows PowerShell 5.1; native tools (git, cargo, npm) work as usual.";

fn command_description() -> &'static str {
    if super::shell::is_powershell() {
        POWERSHELL_COMMAND
    } else {
        BASH_COMMAND
    }
}

/// The tool description for the process shell: the bash text, or its PowerShell rewrite (file
/// moves, the commit heredoc).
pub fn description(powershell: bool) -> String {
    if !powershell {
        return DESCRIPTION.into();
    }
    // The source file is CRLF, so the raw string is too: match on LF.
    DESCRIPTION
        .replace("\r\n", "\n")
        .replace(
            "Use `mv` or `rm` (commands run in bash on every OS, including Windows — do not use `move`/`del`).",
            "Use `Move-Item` or `Remove-Item` (commands run in PowerShell on this machine, not bash).",
        )
        .replace("```bash\n", "```powershell\n")
        .replace(
            "   Commands run in bash on every OS (Git Bash on Windows), so always use HEREDOC syntax to format the message:\n   ```\n   git commit -m \"$(cat <<'EOF'\n   Your commit message here.\n   EOF\n   )\"\n   ```",
            "   Commands run in PowerShell on this machine, so pass a multi-line message with a here-string:\n   ```\n   git commit -m @'\n   Your commit message here.\n   '@\n   ```",
        )
}

const DESCRIPTION: &str = r##"Use for: typecheck/build (prefer a no-emit check, e.g. `tsc --noEmit`), tests, and moving, renaming or deleting files. Use `mv` or `rm` (commands run in bash on every OS, including Windows — do not use `move`/`del`).

Any other command: ask first; show it in ``` tags instead of calling the tool, e.g.:
```bash
git branch -D foo
```

Never without explicit permission: install globally or create virtual environments, run scripts with permanent or production effects, `git push`, `git commit`/`git rebase`. Never create or edit files with this tool (`cat`, `echo`); use the file tools. Use the project's own package manager (pnpm/bun/yarn/pip...). Pass `-y`/`--yes` when available: a prompt hangs the command. A file the user names may be relative to their cwd or the project root: resolve which, then pass a project-relative path (or `cwd`). Success can print nothing.

### Committing (only when asked)
1. Run `git diff` and `git log` to see the changes and the repo's message style.
2. Stage only the files this commit is about; leave unrelated earlier changes out.
3. Write a concise one- or two-sentence message on the why; check the diff holds no secrets. Add no attribution trailer (no "Generated with" or "Co-Authored-By" lines) unless the repo's own rules give one.
4. Commit:
   Commands run in bash on every OS (Git Bash on Windows), so always use HEREDOC syntax to format the message:
   ```
   git commit -m "$(cat <<'EOF'
   Your commit message here.
   EOF
   )"
   ```
Never alter git config, push, use interactive flags (`-i`), or create an empty commit."##;
