//! State sync (docs/state-sync.md): a scrubbed, diffable copy of bot.db pushed to a private git
//! repo. `VACUUM INTO` a temp snapshot, one JSONL file per table ordered by PK under
//! `<repo>/tables/`, commit, `git push origin HEAD`. Read-only toward the remote: a remote that
//! moved past the local branch is reported once and never overwritten. State is one SQLite file, so there is no file-tree
//! copy.

use common::config::keys::{self, IntKey, StrKey};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use common::process::{ConsoleMode, Program};
use regex::{Captures, Regex};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

use crate::loop_runs::LoopRuns;
use crate::t;
use common::process::run_captured;

pub const REPO_KEY: StrKey = keys::SAENGHARNESS_SYNC_REPO;
pub const INTERVAL_KEY: IntKey = keys::SAENGHARNESS_SYNC_INTERVAL_S;
pub const SSH_KEY_KEY: StrKey = keys::SAENGHARNESS_SYNC_GIT_SSH_KEY;
/// `loop_runs` name of the tick; divergence notices use `state_sync:diverged:<tip>`.
pub const LOOP_NAME: &str = "state_sync";
/// Directory under the repo holding the JSONL files.
pub const TABLES_DIR: &str = "tables";

const MIN_INTERVAL_S: i64 = 300;
const MAX_INTERVAL_S: i64 = 7 * 24 * 3600;
/// Not exported: its own `last_run` row would make every tick a commit.
const SKIP_TABLES: [&str; 1] = ["loop_runs"];
const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const NET_TIMEOUT: Duration = Duration::from_secs(180);
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const EMAIL_REDACTED: &str = "[redacted:email]";

/// `local@domain.tld`; `git@host` (an SSH remote, no person) stays.
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([A-Za-z0-9._%+\-]+)@[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)*\.[A-Za-z]{2,}\b")
        .expect("email pattern compiles")
});

/// Public-remote probe: `Some(true)` readable without credentials, `Some(false)` not, `None`
/// unknown (unreachable, no HTTPS form).
pub type Probe = Arc<dyn Fn(&str) -> Option<bool> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Working tree to push from; empty = off.
    pub repo: String,
    pub interval_s: i64,
    /// Private key for `GIT_SSH_COMMAND`; empty = git's own.
    pub ssh_key: String,
}

impl Settings {
    pub fn from_settings(settings: &common::config::Settings) -> Self {
        let path = |key: StrKey| settings.str(key).trim().trim_matches('"').trim().to_owned();
        Self {
            repo: path(REPO_KEY),
            interval_s: settings.int(INTERVAL_KEY, MIN_INTERVAL_S, MAX_INTERVAL_S),
            ssh_key: path(SSH_KEY_KEY),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("no database at {0}")]
    NoDatabase(String),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// What [`export_db`] wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Export {
    pub tables: usize,
    pub rows: usize,
    /// Text cells the scrubber changed.
    pub redacted: usize,
}

/// One sync tick's result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No repo configured.
    Off,
    /// A guard refused the target; sticky until restart.
    Disabled(String),
    /// Another tick is still running.
    Busy,
    NoChange,
    Pushed {
        commit: String,
        rows: usize,
    },
    /// Committed locally; the push failed (retried next tick).
    CommitOnly {
        commit: String,
    },
    /// `origin/<branch>` is not an ancestor of HEAD: nothing written. `notice` is the text to
    /// post, only on the first tick that sees `tip`.
    Diverged {
        tip: String,
        notice: Option<String>,
    },
    Error(String),
}

/// Snapshot `db` with `VACUUM INTO` and write `<root>/tables/<table>.jsonl`, rows ordered by
/// PK (rowid without one), text scrubbed, blobs as `{"$base64": ...}`. FTS/virtual/shadow,
/// `sqlite_*` and `loop_runs` are skipped; files of dropped tables are removed.
pub fn export_db(db: &Path, root: &Path) -> Result<Export, SyncError> {
    if !db.is_file() {
        return Err(SyncError::NoDatabase(db.display().to_string()));
    }
    let snapshot = snapshot_path();
    let result = export_via(db, &snapshot, &root.join(TABLES_DIR));
    for suffix in ["", "-journal", "-wal", "-shm"] {
        // silent-ok: best-effort removal of a temp snapshot file
        let _ = std::fs::remove_file(format!("{}{suffix}", snapshot.display()));
    }
    result
}

/// A temp snapshot path unique per call: pid + nanos + a process counter (two exports in one
/// process within the clock's resolution got the same name and `VACUUM INTO` collided).
pub fn snapshot_path() -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "saengharness-sync-{}-{}-{}.db",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default() // silent-ok: clock before epoch only weakens the temp name, pid + counter still unique
            .as_nanos(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

fn export_via(db: &Path, snapshot: &Path, dir: &Path) -> Result<Export, SyncError> {
    {
        let source = Connection::open_with_flags(
            db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        source.busy_timeout(Duration::from_secs(10))?;
        let target = snapshot.display().to_string().replace('\'', "''");
        source.execute_batch(&format!("VACUUM INTO '{target}'"))?;
    }
    let conn = Connection::open_with_flags(snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'table' ORDER BY name")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    std::fs::create_dir_all(dir)?;
    let mut export = Export {
        tables: 0,
        rows: 0,
        redacted: 0,
    };
    let mut written = HashSet::new();
    for table in tables
        .iter()
        .filter(|t| !t.starts_with("sqlite_") && !SKIP_TABLES.contains(&t.as_str()))
    {
        let file = format!("{}.jsonl", file_stem(table));
        let (rows, redacted) = write_table(&conn, table, &dir.join(&file))?;
        export.tables += 1;
        export.rows += rows;
        export.redacted += redacted;
        written.insert(file);
    }
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.ends_with(".jsonl") && !written.contains(&name) {
            std::fs::remove_file(dir.join(&name))?;
            tracing::info!(file = %name, "state_sync: dropped table file removed");
        }
    }
    Ok(export)
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn file_stem(table: &str) -> String {
    table
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// PK columns in key order; `rowid` when the table has none.
fn order_by(conn: &Connection, table: &str) -> Result<String, SyncError> {
    let mut pk: Vec<(i64, String)> = conn
        .prepare(&format!("PRAGMA table_info({})", quote_ident(table)))?
        .query_map([], |row| {
            Ok((row.get::<_, i64>(5)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|(index, _)| *index > 0)
        .collect();
    pk.sort();
    Ok(if pk.is_empty() {
        "rowid".to_owned()
    } else {
        pk.iter()
            .map(|(_, name)| quote_ident(name))
            .collect::<Vec<_>>()
            .join(", ")
    })
}

fn write_table(conn: &Connection, table: &str, file: &Path) -> Result<(usize, usize), SyncError> {
    let sql = format!(
        "SELECT * FROM {} ORDER BY {}",
        quote_ident(table),
        order_by(conn, table)?
    );
    let mut statement = conn.prepare(&sql)?;
    let columns: Vec<String> = statement
        .column_names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut out = String::new();
    let (mut rows, mut redacted) = (0, 0);
    let mut cursor = statement.query([])?;
    while let Some(row) = cursor.next()? {
        let mut object = serde_json::Map::new();
        for (index, column) in columns.iter().enumerate() {
            let value = match row.get_ref(index)? {
                ValueRef::Null => serde_json::Value::Null,
                ValueRef::Integer(n) => n.into(),
                ValueRef::Real(f) => serde_json::Number::from_f64(f)
                    .map_or(serde_json::Value::Null, serde_json::Value::Number),
                ValueRef::Text(bytes) => {
                    let text = String::from_utf8_lossy(bytes);
                    let clean = scrub_value(&text);
                    if clean != text {
                        redacted += 1;
                    }
                    clean.into()
                }
                ValueRef::Blob(bytes) => serde_json::json!({
                    "$base64": base64::engine::general_purpose::STANDARD.encode(bytes)
                }),
            };
            object.insert(column.clone(), value);
        }
        out.push_str(&serde_json::Value::Object(object).to_string());
        out.push('\n');
        rows += 1;
    }
    let tmp = file.with_extension("jsonl.tmp");
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, file)?;
    Ok((rows, redacted))
}

/// Known secret values and secret shapes ([`common::redact`]), then emails.
pub fn scrub_value(text: &str) -> String {
    let text = common::redact::global().redact(text);
    EMAIL
        .replace_all(&text, |caps: &Captures<'_>| {
            if &caps[1] == "git" {
                caps[0].to_owned()
            } else {
                EMAIL_REDACTED.to_owned()
            }
        })
        .into_owned()
}

/// HTTPS form of a git remote (`https://`, `ssh://`, scp-like `user@host:path`); `None` for a
/// local path or an unknown shape.
pub fn https_form(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        return Some(format!("https://{rest}"));
    }
    if let Some(rest) = url.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map_or(rest, |(_, host)| host);
        let (host, path) = rest.split_once('/')?;
        let host = host.split(':').next()?;
        return Some(format!("https://{host}/{path}"));
    }
    // scp-like: `user@host:path`; a drive letter (`C:/x`) has no `@`.
    let (user_host, path) = url.split_once(':')?;
    let (_, host) = user_host.split_once('@')?;
    (!host.is_empty() && !path.is_empty() && !path.starts_with('/'))
        .then(|| format!("https://{host}/{path}"))
}

/// Smart-HTTP probe without credentials: 200 = public; 401/403/404 = private; anything else
/// (unreachable, timeout, no HTTPS form) = `None`.
pub async fn remote_is_public(client: &reqwest::Client, url: &str) -> Option<bool> {
    let base = https_form(url)?;
    let probe = format!("{base}/info/refs?service=git-upload-pack");
    let response = client
        .get(&probe)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await
        .inspect_err(|e| {
            tracing::warn!(error = %e, reason = "visibility unknown", "state_sync: remote probe failed");
        })
        .ok()?;
    match response.status().as_u16() {
        200 => Some(true),
        401 | 403 | 404 => Some(false),
        _ => None,
    }
}

/// Owner notice for a diverged remote.
pub fn diverged_text(repo: &str, branch: &str, tip: &str) -> String {
    let short: String = tip.chars().take(8).collect();
    t!(
        th: format!(
            "⚠️ state sync หยุด: `origin/{branch}` แยกทางจาก `{repo}` (tip `{short}`). \
             บอทไม่ force-push และไม่เขียนทับ remote; แก้ใน repo เอง (pull/rebase หรือ reset) แล้ว sync จะเดินต่อเอง"
        ),
        en: format!(
            "⚠️ state sync stopped: `origin/{branch}` has diverged from `{repo}` (tip `{short}`). \
             The bot never force-pushes or overwrites the remote; fix it in the repo yourself (pull/rebase or reset) and sync resumes on its own"
        )
    )
}

use common::clock::secs_i64 as now;

fn stamp() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub struct StateSync {
    settings: Settings,
    db: PathBuf,
    /// Dirs the repo must not overlap (data dir, the exe's dir).
    guard_dirs: Vec<PathBuf>,
    runs: LoopRuns,
    probe: Probe,
    running: AtomicBool,
    disabled: Mutex<Option<String>>,
    public: Mutex<HashMap<String, bool>>,
}

/// Clears the running flag when a tick ends, panics included.
struct Running<'a>(&'a AtomicBool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl StateSync {
    pub fn new(
        settings: Settings,
        db: PathBuf,
        guard_dirs: Vec<PathBuf>,
        runs: LoopRuns,
        probe: Probe,
    ) -> Self {
        Self {
            settings,
            db,
            guard_dirs,
            runs,
            probe,
            running: AtomicBool::new(false),
            disabled: Mutex::new(None),
            public: Mutex::new(HashMap::new()),
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Seconds until the next tick is due (`loop_runs`, survives restarts).
    pub fn wait_s(&self) -> i64 {
        self.runs.wait_s(LOOP_NAME, self.settings.interval_s, now())
    }

    /// One tick (blocking: git and SQLite). Holds the `sync` busy source for its span.
    pub fn sync_once(&self) -> Outcome {
        if self.settings.repo.is_empty() {
            return Outcome::Off;
        }
        if let Some(reason) = self
            .disabled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Outcome::Disabled(reason);
        }
        if self.running.swap(true, Ordering::SeqCst) {
            tracing::warn!("state_sync: previous run still active; skipped");
            return Outcome::Busy;
        }
        let _running = Running(&self.running);
        let _hold = common::busy::hold("sync");
        let outcome = self.tick();
        match &outcome {
            Outcome::Disabled(reason) => {
                tracing::error!(repo = %self.settings.repo, %reason, "state_sync: disabled");
                *self.disabled.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(reason.clone());
            }
            Outcome::NoChange => tracing::info!("state_sync: no change"),
            Outcome::Pushed { commit, rows } => {
                tracing::info!(%commit, rows, "state_sync: pushed")
            }
            Outcome::CommitOnly { commit } => {
                tracing::warn!(%commit, "state_sync: push failed; committed locally, retry next tick")
            }
            Outcome::Diverged { tip, notice } => tracing::warn!(
                %tip,
                notify = notice.is_some(),
                "state_sync: remote diverged; nothing pushed"
            ),
            Outcome::Error(error) => tracing::error!(%error, "state_sync: failed"),
            Outcome::Off | Outcome::Busy => {}
        }
        outcome
    }

    fn envs(&self) -> Vec<(&'static str, String)> {
        let mut envs = vec![("GIT_TERMINAL_PROMPT", "0".to_owned())];
        if !self.settings.ssh_key.is_empty() {
            let key = self.settings.ssh_key.replace('\\', "/");
            envs.push((
                "GIT_SSH_COMMAND",
                format!("ssh -i \"{key}\" -o IdentitiesOnly=yes -o BatchMode=yes"),
            ));
        }
        envs
    }

    /// `(exit 0, trimmed stdout)`; `None` when git could not run or timed out.
    fn git(&self, args: &[&str], timeout: Duration) -> Option<(bool, String, String)> {
        let envs = self.envs();
        let envs: Vec<(&str, &str)> = envs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let run = run_captured(
            &Program::Git,
            args,
            Path::new(&self.settings.repo),
            ConsoleMode::NoWindow,
            timeout,
            &envs,
        )
        .inspect_err(|e| {
            tracing::warn!(error = %e, reason = "git step treated as failed", "state_sync: git run failed");
        })
        .ok()?;
        run.exit_code.map(|code| {
            (
                code == 0,
                run.stdout.trim().to_owned(),
                run.stderr.trim().to_owned(),
            )
        })
    }

    fn git_ok(&self, args: &[&str]) -> Option<String> {
        self.git(args, GIT_TIMEOUT)
            .and_then(|(ok, out, _)| ok.then_some(out))
    }

    fn check_target(&self) -> Result<(), String> {
        let repo = Path::new(&self.settings.repo);
        if !repo.is_dir() {
            return Err(format!("{} is not a directory", repo.display()));
        }
        if !repo.join(".git").exists() {
            return Err(format!("{} is not a git working tree", repo.display()));
        }
        let repo = canonical(repo);
        for guard in &self.guard_dirs {
            let guard = canonical(guard);
            if repo.starts_with(&guard) || guard.starts_with(&repo) {
                return Err(format!("{} overlaps {}", repo.display(), guard.display()));
            }
        }
        Ok(())
    }

    fn is_public(&self, url: &str) -> Option<bool> {
        if let Some(known) = self
            .public
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
        {
            return Some(*known);
        }
        let verdict = (self.probe)(url)?;
        self.public
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(url.to_owned(), verdict);
        Some(verdict)
    }

    fn tick(&self) -> Outcome {
        if let Err(reason) = self.check_target() {
            return Outcome::Disabled(reason);
        }
        let Some(url) = self.git_ok(&["remote", "get-url", "origin"]) else {
            return Outcome::Disabled("no `origin` remote".to_owned());
        };
        match self.is_public(&url) {
            Some(true) => {
                return Outcome::Disabled(format!(
                    "origin {url} is publicly readable; state sync needs a private repo"
                ));
            }
            Some(false) => {}
            None => tracing::warn!(%url, "state_sync: remote visibility unknown; continuing"),
        }
        match self.git(&["fetch", "--quiet", "origin"], NET_TIMEOUT) {
            Some((true, _, _)) => {}
            Some((false, _, error)) => {
                let error = common::redact::global().redact(&error);
                tracing::warn!(%error, "state_sync: fetch failed; using the last known origin tip")
            }
            None => tracing::warn!("state_sync: fetch timed out; using the last known origin tip"),
        }
        let Some(branch) = self.git_ok(&["symbolic-ref", "--short", "HEAD"]) else {
            return Outcome::Error("HEAD is detached".to_owned());
        };
        let remote_ref = format!("refs/remotes/origin/{branch}");
        let tip = self
            .git_ok(&["rev-parse", "--verify", "--quiet", &remote_ref])
            .filter(|t| !t.is_empty());
        let head = self
            .git_ok(&["rev-parse", "--verify", "--quiet", "HEAD"])
            .filter(|h| !h.is_empty());
        if let Some(tip) = &tip {
            let behind = match &head {
                None => true,
                Some(head) => !matches!(
                    self.git(&["merge-base", "--is-ancestor", tip, head], GIT_TIMEOUT),
                    Some((true, _, _))
                ),
            };
            if behind {
                return self.diverged(&branch, tip);
            }
        }
        let export = match export_db(&self.db, Path::new(&self.settings.repo)) {
            Ok(export) => export,
            Err(error) => return Outcome::Error(format!("export: {error}")),
        };
        tracing::info!(
            tables = export.tables,
            rows = export.rows,
            redacted = export.redacted,
            "state_sync: exported"
        );
        if self.git_ok(&["add", "-A", "--", TABLES_DIR]).is_none() {
            return Outcome::Error("git add failed".to_owned());
        }
        let staged = !matches!(
            self.git(&["diff", "--cached", "--quiet"], GIT_TIMEOUT),
            Some((true, _, _))
        );
        if staged {
            let message = format!("chore(state): sync {}", stamp());
            match self.git(&["commit", "-q", "-m", &message], GIT_TIMEOUT) {
                Some((true, _, _)) => {}
                Some((false, _, error)) => return Outcome::Error(format!("git commit: {error}")),
                None => return Outcome::Error("git commit timed out".to_owned()),
            }
        }
        let Some(commit) = self.git_ok(&["rev-parse", "HEAD"]) else {
            // Unborn branch and nothing staged: an empty db with nothing to record.
            return Outcome::NoChange;
        };
        if !staged && tip.as_deref() == Some(commit.as_str()) {
            return Outcome::NoChange;
        }
        // Never `--force`: a remote that moved since the fetch rejects this, reported next tick.
        match self.git(&["push", "--quiet", "origin", "HEAD"], NET_TIMEOUT) {
            Some((true, _, _)) => Outcome::Pushed {
                commit,
                rows: export.rows,
            },
            Some((false, _, error)) => {
                let error = common::redact::global().redact(&error);
                tracing::warn!(%error, "state_sync: push rejected");
                Outcome::CommitOnly { commit }
            }
            None => Outcome::CommitOnly { commit },
        }
    }

    fn mark_run(&self) {
        self.runs.mark(LOOP_NAME, now());
    }

    fn diverged(&self, branch: &str, tip: &str) -> Outcome {
        let key = format!("{LOOP_NAME}:diverged:{tip}");
        let notice = self.runs.last(&key).is_none().then(|| {
            self.runs.mark(&key, now());
            diverged_text(&self.settings.repo, branch, tip)
        });
        Outcome::Diverged {
            tip: tip.to_owned(),
            notice,
        }
    }
}

/// The tick loop: waits for the `loop_runs` due time (interval, default 30 min), runs
/// [`StateSync::sync_once`] off the runtime, posts a divergence notice through `send`. Ends
/// when a guard disables the sync.
pub async fn run_loop<F, Fut>(sync: Arc<StateSync>, mut send: F)
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = ()>,
{
    tracing::info!(
        repo = %sync.settings.repo,
        interval_s = sync.settings.interval_s,
        "state_sync: loop started"
    );
    loop {
        let wait = sync.wait_s();
        tokio::time::sleep(Duration::from_secs(wait.unsigned_abs())).await;
        let tick = sync.clone();
        let outcome = match tokio::task::spawn_blocking(move || tick.sync_once()).await {
            Ok(outcome) => outcome,
            Err(error) => Outcome::Error(format!("tick panicked: {error}")),
        };
        sync.mark_run();
        match outcome {
            Outcome::Diverged {
                notice: Some(text), ..
            } => send(text).await,
            Outcome::Disabled(_) | Outcome::Off => return,
            _ => {}
        }
    }
}
