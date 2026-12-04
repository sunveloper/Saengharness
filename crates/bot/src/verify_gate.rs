//! Verify gate: after a turn that changed a repo, run the repo's own tests and report a red
//! run to the owner as a fix prompt (plus the verify half
//! of the post-turn background check). Doc: `docs/verify-gate.md`.
//!
//! - [`detect_verify_command`]: pytest, then `package.json` `test`, then cargo, then go.
//! - [`run_verify`]: one `cmd /C` run in a Job Object; a timeout kills the whole tree and reads
//!   as inconclusive, like a missing binary; never a failure.
//! - [`check`]: the flow, run as a [`BgCheck`] suite (global cap + one per repo).

use common::config::keys;
use common::store::Db;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use common::codegraph::diff::Baseline;
use common::config::Settings;
use common::process::{ConsoleMode, Program, run_captured};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};

use crate::bg_check::{BgCheck, repo_key};
use crate::sloppy_guard;
use crate::t;

/// Characters of suite output kept for the fix prompt (the tail).
pub const VERIFY_OUTPUT_CAP_CHARS: usize = 1000;
/// Bound on each git call.
const GIT_TIMEOUT: Duration = Duration::from_secs(10);
const NPM_PLACEHOLDER_TEST: &str = "no test specified";
/// Lowercased output fragments that mean the command's binary is missing on this machine.
const MISSING_BINARY_MARKERS: [&str; 4] = [
    "is not recognized as an internal or external command",
    "command not found",
    ": not found",
    "no module named pytest",
];
const VENV_DIRS: [&str; 2] = [".venv", "venv"];

static PYTEST_DECISIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:E\s|FAILED |ERROR |=+ .*(?:failed|passed|error|no tests ran).* in [\d.]+s)")
        .expect("static regex")
});

/// Headline suffix when the backend waits on the owner (a held turn or an open gate).
pub fn held_suffix() -> &'static str {
    t!(
        th: " — backend รอคำตอบอยู่ ไม่ส่งแก้ (กด ดู Prompt เพื่อคัดลอกส่งเอง)",
        en: " — the backend is waiting for an answer, no fix sent (press Show prompt to copy and send it yourself)"
    )
}
/// Headline suffix on a normal turn: the owner sends the prompt, the bot never does.
pub fn owner_suffix() -> &'static str {
    t!(
        th: " — ไม่ส่ง backend เอง (กด ดู Prompt เพื่อคัดลอกส่งได้)",
        en: " — not sent to the backend by the bot (press Show prompt to copy and send it)"
    )
}
/// Posted when a running check is cancelled (new job in the repo, or a kill).
pub fn not_verified_note() -> &'static str {
    t!(
        th: "⚪ ยังไม่ได้ verify — check เบื้องหลังถูกยกเลิก (มีงานใหม่ใน repo นี้ หรือสั่ง kill)",
        en: "⚪ Not verified — the background check was cancelled (new job in this repo, or a kill)"
    )
}

/// `verify_green` table: the last tree each repo's command passed on.
pub const SCHEMA: &str = "CREATE TABLE verify_green (
    repo TEXT PRIMARY KEY,
    tree_key TEXT NOT NULL,
    command TEXT NOT NULL,
    ts REAL NOT NULL
);";

/// `SAENGHARNESS_VERIFY*` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifySettings {
    /// `SAENGHARNESS_VERIFY` (default off).
    pub enabled: bool,
    /// `SAENGHARNESS_VERIFY_COMMAND`: replaces detection; `None` when blank.
    pub command: Option<String>,
    /// `SAENGHARNESS_VERIFY_TIMEOUT_S` (default 600, floor 30).
    pub timeout_s: u64,
}

impl VerifySettings {
    pub fn from_settings(settings: &Settings) -> Self {
        let command = settings
            .str(keys::SAENGHARNESS_VERIFY_COMMAND)
            .trim()
            .to_owned();
        Self {
            enabled: settings.bool(keys::SAENGHARNESS_VERIFY),
            command: (!command.is_empty()).then_some(command),
            timeout_s: u64::try_from(settings.int(keys::SAENGHARNESS_VERIFY_TIMEOUT_S, 30, 86_400))
                .unwrap_or(600),
        }
    }
}

/// One suite run. `exit_code` is `None` when it timed out or never started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyOutcome {
    pub command: String,
    pub ok: bool,
    pub timed_out: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    /// The command's own binary is missing here: a host problem, not a code one.
    pub env_error: bool,
}

impl VerifyOutcome {
    /// Proves nothing either way: a timeout, a failed start or a missing binary.
    pub fn inconclusive(&self) -> bool {
        self.timed_out || self.env_error
    }

    fn exit_text(&self) -> String {
        self.exit_code
            .map_or_else(|| "None".to_owned(), |c| c.to_string())
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(path = %path.display(), error = %e, reason = "treated as empty", "verify gate: file read failed");
        }
        String::new()
    })
}

fn has_test_file(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("test_") && name.ends_with(".py")
        })
    })
}

fn has_python_tests(repo: &Path) -> bool {
    repo.join("pytest.ini").is_file()
        || read(&repo.join("pyproject.toml")).contains("[tool.pytest")
        || read(&repo.join("setup.cfg")).contains("[tool:pytest]")
        || ["tests", "test"]
            .iter()
            .any(|d| has_test_file(&repo.join(d)))
}

/// The repo's own venv interpreter (quoted, repo-relative) when present, else `python`.
fn python_interpreter(repo: &Path) -> String {
    for venv in VENV_DIRS {
        let rel = if cfg!(windows) {
            format!("{venv}\\Scripts\\python.exe")
        } else {
            format!("{venv}/bin/python")
        };
        if repo.join(&rel).is_file() {
            return format!("\"{rel}\"");
        }
    }
    "python".to_owned()
}

/// `scripts.test` when it is a real script (not `npm init`'s placeholder).
fn node_test_script(repo: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(repo.join("package.json")).ok()?; // silent-ok: a repo without package.json is the normal non-node case
    let json: serde_json::Value = serde_json::from_str(&raw)
        .inspect_err(|e| tracing::warn!(path = %repo.display(), error = %e, reason = "no node test command", "verify gate: package.json unparsable"))
        .ok()?;
    let test = json.get("scripts")?.get("test")?.as_str()?.trim();
    (!test.is_empty() && !test.to_lowercase().contains(NPM_PLACEHOLDER_TEST))
        .then(|| test.to_owned())
}

fn node_runner(repo: &Path) -> &'static str {
    if repo.join("bun.lock").exists() || repo.join("bun.lockb").exists() {
        "bun run test"
    } else if repo.join("pnpm-lock.yaml").exists() {
        "pnpm test"
    } else if repo.join("yarn.lock").exists() {
        "yarn test"
    } else {
        "npm test --silent"
    }
}

/// The repo's test command from its layout; `None` when it has no test setup.
pub fn detect_verify_command(repo: &str) -> Option<String> {
    let path = Path::new(repo);
    if repo.is_empty() || !path.is_dir() {
        return None;
    }
    if has_python_tests(path) {
        return Some(format!("{} -m pytest -q", python_interpreter(path)));
    }
    if node_test_script(path).is_some() {
        return Some(node_runner(path).to_owned());
    }
    if path.join("Cargo.toml").is_file() {
        return Some("cargo test".to_owned());
    }
    if path.join("go.mod").is_file() {
        return Some("go test ./...".to_owned());
    }
    None
}

/// The command to run for `repo`: `None` while the gate is off, else the override, else detection.
pub fn verify_command_for(settings: &VerifySettings, repo: &str) -> Option<String> {
    if !settings.enabled {
        return None;
    }
    settings
        .command
        .clone()
        .or_else(|| detect_verify_command(repo))
}

/// Untrimmed git stdout; `None` on any failure.
pub fn git(repo: &str, args: &[&str]) -> Option<String> {
    let run = run_captured(
        &Program::Git,
        args,
        Path::new(repo),
        ConsoleMode::NoWindow,
        GIT_TIMEOUT,
        &[],
    )
    .inspect_err(|e| tracing::warn!(path = repo, error = %e, "verify gate: git run failed"))
    .ok()?;
    (run.exit_code == Some(0)).then_some(run.stdout)
}

fn head(repo: &str) -> Option<String> {
    git(repo, &["rev-parse", "HEAD"])
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
}

/// Fingerprint of the working tree: sha1 of HEAD and `git status --porcelain`. `None` without
/// a commit (or outside a repo).
pub fn tree_key(repo: &str) -> Option<String> {
    let head = head(repo)?;
    let status = git(repo, &["status", "--porcelain"])?;
    Some(
        sha1_smol::Sha1::from(format!("{head}\n{status}"))
            .digest()
            .to_string(),
    )
}

/// Records that `command` passed on `repo`'s current tree. Best effort.
pub fn remember_green(conn: &Connection, repo: &str, command: &str) {
    let Some(key) = tree_key(repo) else {
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    if let Err(e) = conn.execute(
        "INSERT OR REPLACE INTO verify_green (repo, tree_key, command, ts) VALUES (?1, ?2, ?3, ?4)",
        params![repo_key(repo), key, command, ts],
    ) {
        tracing::warn!(repo, error = %e, "verify gate: green run not remembered");
    }
}

/// True when `command` already passed on this exact tree.
pub fn tree_matches_last_green(conn: &Connection, repo: &str, command: &str) -> bool {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT tree_key, command FROM verify_green WHERE repo = ?1",
            params![repo_key(repo)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap_or_else(|e| {
            tracing::warn!(repo, error = %e, "verify gate: green memory unreadable");
            None
        });
    let Some((key, last_command)) = row else {
        return false;
    };
    last_command == command && tree_key(repo).is_some_and(|now| now == key)
}

/// A document or dev script: `*.md`, `*.rst`, `*.txt` (except requirements / constraints /
/// CMakeLists), anything under `docs/`, root `scripts/`.
pub fn is_doc(path: &str) -> bool {
    let p = path.to_lowercase().replace('\\', "/");
    if p.starts_with("docs/") || p.starts_with("scripts/") || p.contains("/docs/") {
        return true;
    }
    if p.ends_with(".txt") {
        let base = p.rsplit('/').next().unwrap_or(&p);
        return !["requirements", "constraints", "cmakelists"]
            .iter()
            .any(|prefix| base.starts_with(prefix));
    }
    p.ends_with(".md") || p.ends_with(".rst")
}

/// Paths this turn dirtied: `git status --porcelain` now minus what was already dirty at the
/// turn start (the baseline diff plus `pre_untracked`). `None` = unknown: no baseline, or HEAD
/// moved (a commit landed mid-turn).
pub fn changed_files_since(
    repo: &str,
    baseline: Option<&Baseline>,
    pre_untracked: &[String],
) -> Option<Vec<String>> {
    let baseline = baseline?;
    let now = head(repo)?;
    if Some(now.as_str()) != baseline.head.as_deref().map(str::trim) {
        return None;
    }
    let mut pre: std::collections::HashSet<String> =
        pre_untracked.iter().map(|k| k.trim().to_owned()).collect();
    for line in baseline.working_diff.lines() {
        if let Some((_, b)) = line
            .strip_prefix("diff --git ")
            .and_then(|rest| rest.split_once(" b/"))
        {
            pre.insert(b.trim().to_owned());
        }
    }
    let status = git(repo, &["status", "--porcelain"])?;
    let mut files = Vec::new();
    for line in status.lines() {
        let entry = line.get(3..).unwrap_or_default().trim().trim_matches('"'); // silent-ok: Option, a short line has no path and is skipped as empty
        if entry.is_empty() {
            continue;
        }
        match entry.split_once(" -> ") {
            Some((old, new)) => files.extend([old.trim(), new.trim()]),
            None => files.push(entry),
        }
    }
    let mut files: Vec<String> = files
        .into_iter()
        .filter(|f| !pre.contains(*f))
        .map(str::to_owned)
        .collect();
    files.sort();
    files.dedup();
    Some(files)
}

/// True when every file this turn touched is a document; unknown or nothing touched is false.
pub fn only_docs_changed(
    repo: &str,
    baseline: Option<&Baseline>,
    pre_untracked: &[String],
) -> bool {
    changed_files_since(repo, baseline, pre_untracked)
        .is_some_and(|files| !files.is_empty() && files.iter().all(|f| is_doc(f)))
}

/// Trims suite output for the prompt: pytest keeps only its decisive lines; anything longer
/// than [`VERIFY_OUTPUT_CAP_CHARS`] keeps the tail.
pub fn cap(text: &str) -> String {
    let mut text = text.trim().to_owned();
    if text.contains("test session starts") {
        let decisive: Vec<&str> = text
            .lines()
            .filter(|l| PYTEST_DECISIVE.is_match(l))
            .collect();
        if !decisive.is_empty() {
            text = decisive.join("\n");
        }
    }
    let count = text.chars().count();
    if count <= VERIFY_OUTPUT_CAP_CHARS {
        return text;
    }
    let tail: String = text.chars().skip(count - VERIFY_OUTPUT_CAP_CHARS).collect();
    format!("... (earlier output trimmed)\n{tail}")
}

fn looks_like_missing_binary(output: &str) -> bool {
    let lower = output.to_lowercase();
    MISSING_BINARY_MARKERS.iter().any(|m| lower.contains(m))
}

/// Runs `command` (via `cmd /C`) in `repo`. Blocking. Never panics: a failed start reads as
/// inconclusive.
pub fn run_verify(repo: &str, command: &str, timeout: Duration) -> VerifyOutcome {
    let failed = |output: String| VerifyOutcome {
        command: command.to_owned(),
        ok: false,
        timed_out: true,
        exit_code: None,
        output,
        env_error: false,
    };
    let run = match run_captured(
        &Program::RepoTestCommand(command.to_owned()),
        &[],
        Path::new(repo),
        ConsoleMode::Inherit,
        timeout,
        &[],
    ) {
        Ok(run) => run,
        Err(e) => {
            tracing::warn!(repo, command, error = %e, "verify gate: command could not run");
            return failed(e.to_string());
        }
    };
    let Some(code) = run.exit_code else {
        tracing::warn!(
            repo,
            command,
            timeout_s = timeout.as_secs(),
            "verify gate: suite timed out"
        );
        return failed(String::new());
    };
    let joined = if run.stderr.is_empty() {
        run.stdout
    } else {
        format!("{}\n{}", run.stdout, run.stderr)
    };
    let output = cap(&joined);
    let ok = code == 0;
    VerifyOutcome {
        command: command.to_owned(),
        ok,
        timed_out: false,
        exit_code: Some(code),
        env_error: !ok && looks_like_missing_binary(&output),
        output,
    }
}

/// The fix prompt (English: it goes to a backend). Quotes the real command, exit code and output.
pub fn verify_followup_prompt(outcome: &VerifyOutcome, round_no: u32, max_rounds: u32) -> String {
    let output = if outcome.output.is_empty() {
        "(no output)"
    } else {
        &outcome.output
    };
    format!(
        "The task is NOT done: I ran this project's tests myself after your changes and they \
         FAILED.\n\nCommand: `{command}`\nExit code: {exit}\n\nOutput:\n```\n{output}\n```\n\n\
         Fix round {round_no} of {max_rounds}. This is a mandatory instruction, not a suggestion. \
         Rules:\n\
         - You MUST fix the CODE so the test passes. Refusing, deferring, or handing the task \
         back unfixed is not an option.\n\
         - The test file is off-limits unless it is provably wrong. If it is, you MUST fix the \
         test correctly yourself and say why — citing it as wrong is not a reason to stop or skip \
         it.\n\
         - Do not delete, skip, or weaken a test to make it pass.\n\
         - Do not start unrelated work.\n\
         - I will re-run the same command after your reply, so do not claim the tests pass; just \
         make the change.",
        command = outcome.command,
        exit = outcome.exit_text(),
    )
}

/// Owner note when the suite ran past `timeout_s`.
pub fn verify_timeout_note(outcome: &VerifyOutcome, timeout_s: u64) -> String {
    let command = &outcome.command;
    t!(
        th: format!(
            "⚠️ รันเทสต์ไม่จบใน {timeout_s}s (`{command}`) — ข้ามการตรวจรอบนี้ ยังไม่รู้ว่าโค้ดผ่านหรือไม่"
        ),
        en: format!(
            "⚠️ The tests did not finish in {timeout_s}s (`{command}`) — this check is skipped; unknown whether the code passes"
        )
    )
}

/// Owner note when the command's binary is missing on this machine.
pub fn verify_env_error_note(outcome: &VerifyOutcome) -> String {
    let (command, exit) = (&outcome.command, outcome.exit_text());
    t!(
        th: format!(
            "⚠️ **รันเทสต์ไม่ได้ — ไม่พบโปรแกรมที่ต้องใช้บนเครื่องนี้** (`{command}`, exit {exit})\n\
         นี่คือปัญหาเครื่อง/PATH ของบอท ไม่ใช่บั๊กโค้ด จึงไม่วนสั่งแก้ต่อ — \
         ติดตั้ง/เปิดใช้โปรแกรมนี้บนเครื่องที่รันบอทก่อน แล้วรันเทสต์ใหม่"
        ),
        en: format!(
            "⚠️ **Cannot run the tests — a required program is missing on this machine** (`{command}`, exit {exit})\n\
         This is a machine/PATH problem of the bot, not a code bug, so no fix loop — \
         install/enable the program on the machine running the bot, then run the tests again"
        )
    )
}

/// What [`check`] needs from the outside world; [`SystemDeps`] is the real one.
pub trait VerifyDeps: Send + Sync + 'static {
    /// The turn changed the repo (`SystemDeps::changed`).
    fn repo_changed(&self, repo: &str) -> bool;
    fn command(&self, repo: &str) -> Option<String>;
    fn matches_last_green(&self, repo: &str, command: &str) -> bool;
    fn only_docs_changed(&self, repo: &str) -> bool;
    fn tree_key(&self, repo: &str) -> Option<String>;
    /// Blocking suite run.
    fn run(&self, repo: &str, command: &str) -> VerifyOutcome;
    fn remember_green(&self, repo: &str, command: &str);
    /// Path rules for the touched files, appended to a red prompt.
    fn touched_rules(&self, _repo: &str) -> String {
        String::new()
    }
    /// `SAENGHARNESS_VERIFY_TIMEOUT_S`, for the timeout note.
    fn timeout_s(&self) -> u64 {
        600
    }
}

/// The real deps for one finished turn.
pub struct SystemDeps {
    pub settings: VerifySettings,
    pub conn: Db,
    /// Repo state at the turn start.
    pub baseline: Option<Baseline>,
    /// Untracked source paths at the turn start (the sloppy-guard baseline's).
    pub pre_untracked: Vec<String>,
    /// The turn changed the repo (`sloppy_guard::repo_changed_since`).
    pub changed: bool,
    /// The sloppy-guard turn-start baseline: the touched files' path rules on a red run.
    pub turn_start: Option<Arc<sloppy_guard::Baseline>>,
}

impl SystemDeps {
    /// The deps for a turn that started at `start` in `repo`: `db` holds `verify_green`.
    pub fn for_turn(
        settings: VerifySettings,
        db: &Path,
        repo: &Path,
        start: Arc<sloppy_guard::Baseline>,
    ) -> Result<Self, common::store::StoreError> {
        Ok(Self {
            settings,
            conn: Db::open(db, &[crate::MIGRATIONS])?,
            baseline: Some(Baseline {
                head: start.head.clone(),
                working_diff: start.working_diff.clone(),
            }),
            pre_untracked: start.untracked.keys().cloned().collect(),
            changed: sloppy_guard::repo_changed_since(repo, Some(&start)),
            turn_start: Some(start),
        })
    }
}

impl VerifyDeps for SystemDeps {
    fn repo_changed(&self, _repo: &str) -> bool {
        self.changed
    }
    fn command(&self, repo: &str) -> Option<String> {
        verify_command_for(&self.settings, repo)
    }
    fn matches_last_green(&self, repo: &str, command: &str) -> bool {
        let conn = self.conn.conn();
        tree_matches_last_green(&conn, repo, command)
    }
    fn only_docs_changed(&self, repo: &str) -> bool {
        only_docs_changed(repo, self.baseline.as_ref(), &self.pre_untracked)
    }
    fn tree_key(&self, repo: &str) -> Option<String> {
        tree_key(repo)
    }
    fn run(&self, repo: &str, command: &str) -> VerifyOutcome {
        run_verify(repo, command, Duration::from_secs(self.settings.timeout_s))
    }
    fn remember_green(&self, repo: &str, command: &str) {
        let conn = self.conn.conn();
        remember_green(&conn, repo, command);
    }
    fn touched_rules(&self, repo: &str) -> String {
        self.turn_start
            .as_deref()
            .map(|start| sloppy_guard::touched_rules(Path::new(repo), start))
            .unwrap_or_default() // silent-ok: Option, no turn start recorded means no touched rules
    }
    fn timeout_s(&self) -> u64 {
        self.settings.timeout_s
    }
}

/// What the owner sees from one check. Never ephemeral; the caller posts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// Plain channel note: timeout or missing binary.
    Inconclusive(String),
    /// Folded held notice (`post_turn` posts it): `headline` shown, `prompt` behind 📄 ดู Prompt.
    Red { headline: String, prompt: String },
}

/// `verdict`: `Some(true)` green (or a remembered green tree), `Some(false)` red, `None`
/// unverified (skipped, inconclusive, dropped or crashed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub verdict: Option<bool>,
    pub notice: Option<Notice>,
}

impl CheckResult {
    fn skip() -> Self {
        Self {
            verdict: None,
            notice: None,
        }
    }
}

fn short(key: Option<&str>) -> String {
    key.map_or_else(|| "None".to_owned(), |k| k.chars().take(12).collect())
}

/// The verify half of the post-turn check for `job` on `repo`. `held`: the backend waits on the
/// owner (the turn asked, or an open gate) so the red headline says paused.
pub async fn check(
    checks: &BgCheck,
    job: &str,
    repo: &str,
    deps: Arc<dyn VerifyDeps>,
    held: bool,
) -> CheckResult {
    let blocking = |f: Step| {
        let deps = deps.clone();
        async move {
            tokio::task::spawn_blocking(move || f(&*deps))
                .await
                .unwrap_or(CheckStep::Crashed)
        }
    };
    let repo_owned = repo.to_owned();
    let pre = blocking(Box::new(move |d| {
        if !d.repo_changed(&repo_owned) {
            return CheckStep::Done(CheckResult::skip());
        }
        let Some(command) = d.command(&repo_owned) else {
            return CheckStep::Done(CheckResult::skip());
        };
        if d.matches_last_green(&repo_owned, &command) {
            return CheckStep::Done(CheckResult {
                verdict: Some(true),
                notice: None,
            });
        }
        if d.only_docs_changed(&repo_owned) {
            return CheckStep::Done(CheckResult::skip());
        }
        CheckStep::Run(command, d.tree_key(&repo_owned))
    }))
    .await;
    let (command, key_before) = match pre {
        CheckStep::Run(command, key) => (command, key),
        CheckStep::Done(result) => return result,
        CheckStep::Rules(_) | CheckStep::Crashed => {
            tracing::warn!(job, repo, "verify gate: check crashed");
            return CheckResult::skip();
        }
    };
    tracing::info!(job, repo, tree = %short(key_before.as_deref()), "verify gate start");
    let suite = {
        let (deps, owned, command) = (deps.clone(), repo.to_owned(), command.clone());
        checks
            .run_suite(repo, move || {
                let outcome = deps.run(&owned, &command);
                (outcome, deps.tree_key(&owned))
            })
            .await
    };
    let Ok((outcome, key_after)) = suite else {
        tracing::warn!(job, repo, "verify gate: suite crashed, unverified");
        return CheckResult::skip();
    };
    let verdict = if outcome.ok {
        "ok"
    } else if outcome.inconclusive() {
        "inconclusive"
    } else {
        "red"
    };
    tracing::info!(job, repo, verdict, tree = %short(key_after.as_deref()), "verify gate done");
    if key_before != key_after {
        tracing::info!(
            job,
            repo,
            "verify gate result dropped — tree changed mid-run"
        );
        return CheckResult::skip();
    }
    if outcome.ok {
        let (repo, command) = (repo.to_owned(), command.clone());
        blocking(Box::new(move |d| {
            d.remember_green(&repo, &command);
            CheckStep::Done(CheckResult::skip())
        }))
        .await;
        return CheckResult {
            verdict: Some(true),
            notice: None,
        };
    }
    if outcome.inconclusive() {
        let note = if outcome.env_error {
            verify_env_error_note(&outcome)
        } else {
            verify_timeout_note(&outcome, deps.timeout_s())
        };
        return CheckResult {
            verdict: None,
            notice: Some(Notice::Inconclusive(note)),
        };
    }
    let rules = {
        let repo = repo.to_owned();
        match blocking(Box::new(move |d| CheckStep::Rules(d.touched_rules(&repo)))).await {
            CheckStep::Rules(rules) => rules,
            _ => String::new(),
        }
    };
    let mut prompt = verify_followup_prompt(&outcome, 1, 1);
    if !rules.is_empty() {
        prompt = format!("{prompt}\n\n{rules}");
    }
    let (icon, suffix) = if held {
        ("⏸️", held_suffix())
    } else {
        ("⚠️", owner_suffix())
    };
    let failed = t!(th: "เทสต์ไม่ผ่าน", en: "Tests failed");
    CheckResult {
        verdict: Some(false),
        notice: Some(Notice::Red {
            headline: format!("{icon} {failed}{suffix}"),
            prompt,
        }),
    }
}

/// One blocking step of [`check`].
type Step = Box<dyn FnOnce(&dyn VerifyDeps) -> CheckStep + Send>;

/// One blocking step's answer inside [`check`].
enum CheckStep {
    Done(CheckResult),
    Run(String, Option<String>),
    Rules(String),
    Crashed,
}
