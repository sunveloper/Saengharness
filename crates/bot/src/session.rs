//! Session dirs, pending markers, per-thread pins, rules payload (M3). Doc: `docs/session.md`.
//!
//! Every helper is best-effort: an I/O failure logs at debug/warn and the
//! caller gets the "nothing stored" answer, never an error card.

pub mod pending;
pub mod rules;
pub mod transcript;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use crate::profiles::PROFILE_PIN;
use crate::t;
use crate::thread_naming;

/// The degenerate-text check: one copy, owned by the runner's streaming check.
pub use crate::runner::{DEGENERATE_DOMINANCE, DEGENERATE_MIN_LEN, looks_degenerate};
/// Preserved job logs kept per session dir (stdout and stderr each count).
pub const PRESERVED_LOG_KEEP: usize = 20;
/// Every effort any selectable Claude model accepts.
pub const THREAD_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// The tool bundles `!tool on` offers an Anvil thread: one key each, several harness tools
/// behind it (`harness::tools::UNLOCKABLE`, pinned equal by `src/harness_builtins.rs` tests).
pub const UNLOCKABLE_TOOLS: &[&str] = &["browser", crate::roblox::BUNDLE];
/// Env carrying [`SessionStore::get_tools`] to the harness (`harness::tools::UNLOCKED_ENV`).
pub const UNLOCKED_TOOLS_ENV: &str = "SAENGHARNESS_UNLOCKED_TOOLS";

/// The known [`UNLOCKABLE_TOOLS`] keys in `csv`, lowercased, deduped, in table order.
pub fn unlockable(csv: &str) -> Vec<String> {
    let picked: Vec<String> = csv
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    UNLOCKABLE_TOOLS
        .iter()
        .filter(|u| picked.iter().any(|p| p == *u))
        .map(|u| u.to_string())
        .collect()
}

/// `<session>/.gitignore`: bot bookkeeping hidden from the backend AI's
/// file tree. Rewritten on every [`SessionStore::prepare`].
pub const GITIGNORE: &str = "\
# Saengharness bookkeeping — hidden from the backend AI's file tree.
.job_*
*.stdout
*.stderr
*.stdin
discord_message_*
_inbox/
_attachments/
backend.txt
model.txt
effort.txt
local_ctx.txt
skill.txt
live_progress.txt
main*.json
pending_ask.json
message.md
*_force_new
.agents/
claude_*.txt
*_session_id.txt
*_conversation_id.txt
pending_repo.txt
logs/
";

/// One local context profile .
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalCtxProfile {
    pub name: &'static str,
    /// Compact budget handed to the local harness CLI.
    pub budget: u32,
    /// Local rollover threshold.
    pub rollover: u32,
}

/// Owner 2026-11-03: llama-server `--ctx-size` 131072 (was 262144), so the big profile is
/// `128K` = 100000 / 80000 (was `256K` = 160000 / 100000).
pub const LOCAL_CTX_PROFILES: [LocalCtxProfile; 2] = [
    LocalCtxProfile {
        name: "128K",
        budget: 100_000,
        rollover: 80_000,
    },
    LocalCtxProfile {
        name: "80K",
        budget: 72_000,
        rollover: 32_000,
    },
];

/// The profile named exactly `name` (case-sensitive).
pub fn local_ctx_profile(name: &str) -> Option<&'static LocalCtxProfile> {
    LOCAL_CTX_PROFILES.iter().find(|p| p.name == name)
}

/// One-shot marker armed by `!harnessnew`.
pub const FORCE_NEW_FILE: &str = "harness_force_new";
/// The thread's sub-agent model mapping the harness writes (`set_sub_agent_models`); the bot
/// only deletes it ([`SessionStore::forget_sub_agent_models`]).
pub const SUB_AGENTS_FILE: &str = "sub_agents.json";

/// `<data>/sessions`, the parent of every [`SessionStore::dir`].
pub fn sessions_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("sessions")
}

/// The job's stdout and stderr file paths.
pub fn job_io_paths(session_dir: &Path, job_id: &str) -> (PathBuf, PathBuf) {
    (
        session_dir.join(format!(".job_{job_id}.stdout")),
        session_dir.join(format!(".job_{job_id}.stderr")),
    )
}

/// A backend's captured output, bad UTF-8 replaced;
/// unreadable = `""`.
pub fn read_text_lossy(path: &Path) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_else(|err| {
            if err.kind() != io::ErrorKind::NotFound {
                tracing::warn!(path = %path.display(), error = %err, reason = "output unreadable, empty text", "session: read output failed");
            }
            String::new()
        })
}

/// Messages of the `{"type":"error"}` JSONL events in a backend's stdout
/// (`message`, else `part.error`, `part.message`, `error`; else the whole line).
pub fn backend_error_messages(stdout_text: &str) -> Vec<String> {
    stdout_text
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| {
            // silent-ok: non-JSON stdout lines are normal noise, only error events matter
            let data: serde_json::Value = serde_json::from_str(line).ok()?;
            let obj = data.as_object()?;
            if obj.get("type").and_then(serde_json::Value::as_str) != Some("error") {
                return None;
            }
            let part = obj.get("part").and_then(serde_json::Value::as_object);
            // The first truthy value wins, a non-string one too.
            let pick = [
                obj.get("message"),
                part.and_then(|p| p.get("error")),
                part.and_then(|p| p.get("message")),
                obj.get("error"),
            ]
            .into_iter()
            .flatten()
            .find(|v| truthy(v));
            let text = pick
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty());
            Some(text.unwrap_or(line).to_owned())
        })
        .collect()
}

/// Truthiness of a JSON value: null, false, 0, "", [] and {} are falsy.
fn truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(a) => !a.is_empty(),
        serde_json::Value::Object(o) => !o.is_empty(),
    }
}

/// Copy a finished job's stdout/stderr to
/// `<session>/logs/job_<id>.{stdout,stderr}`, prune past [`PRESERVED_LOG_KEEP`] by mtime, and
/// warn once per backend error event. Returns the warned lines (what went to the log).
pub fn preserve_job_logs(
    session_dir: &Path,
    job_id: &str,
    output_file: &Path,
    error_file: &Path,
) -> Vec<String> {
    let logs_dir = session_dir.join("logs");
    if let Err(err) = fs::create_dir_all(&logs_dir) {
        tracing::warn!(
            job = job_id,
            path = %logs_dir.display(),
            error = %err,
            "session: logs dir not created, job logs not kept"
        );
        return Vec::new();
    }
    for (src, suffix) in [(output_file, "stdout"), (error_file, "stderr")] {
        if src.is_file()
            && let Err(err) = fs::copy(src, logs_dir.join(format!("job_{job_id}.{suffix}")))
        {
            tracing::warn!(
                job = job_id,
                path = %src.display(),
                error = %err,
                "session: job log not preserved"
            );
        }
    }
    prune_oldest(&logs_dir, PRESERVED_LOG_KEEP);
    backend_error_messages(&read_text_lossy(output_file))
        .into_iter()
        .map(|message| {
            let short: String = message.chars().take(500).collect();
            let line = format!("job {job_id}: backend error: {short}");
            tracing::warn!(
                job = job_id,
                len = message.chars().count(),
                preview = %message.chars().take(120).collect::<String>(),
                "job: backend error"
            );
            line
        })
        .collect()
}

fn prune_oldest(dir: &Path, keep: usize) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!(path = %dir.display(), error = %e, "session: job logs not pruned");
            return;
        }
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let mtime = e.metadata().and_then(|m| m.modified()).ok()?; // silent-ok: best-effort listing: entry without mtime is skipped
            Some((mtime, e.path()))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, stale) in files.into_iter().skip(keep) {
        if let Err(e) = fs::remove_file(&stale) {
            tracing::debug!(path = %stale.display(), error = %e, "session: stale job log not removed");
        }
    }
}

/// The image a child runs as: `.bat`/`.cmd`/extension-less run under an
/// implicit `cmd.exe`; anything else is its own basename.
pub fn expected_child_image(cli_command_path: &str) -> String {
    let path = Path::new(cli_command_path);
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        // silent-ok: no extension means empty string, handled by the match below
        .unwrap_or_default();
    if matches!(ext.as_str(), "" | "bat" | "cmd") {
        return "cmd.exe".to_owned();
    }
    path.file_name().map_or_else(
        || cli_command_path.to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// `pid` alive and its image is `expected_image` (case-insensitive);
/// guards against pid reuse. Process snapshot instead of `tasklist` (always false off Windows).
pub fn is_pid_running_as(pid: u32, expected_image: &str) -> bool {
    if pid == 0 || expected_image.is_empty() {
        return false;
    }
    common::process::lock::live_proc(pid).is_some_and(|p| p.image == expected_image.to_lowercase())
}

/// Per-thread files under `<sessions>/<cid>/` plus the backend cache (`state.thread_backend`).
#[derive(Debug)]
pub struct SessionStore {
    root: PathBuf,
    db: Mutex<rusqlite::Connection>,
    default_backend: &'static str,
    backends: Mutex<HashMap<u64, &'static str>>,
}

impl SessionStore {
    /// Files under [`sessions_dir`] of `data_dir`; the transcript in `db` (the bot database,
    /// [`crate::MIGRATIONS`] applied). `default_backend` = the resolved `SAENGHARNESS_BACKEND`
    /// (`BootSettings::backend`), answered when a thread has no stored backend.
    pub fn new(data_dir: &Path, default_backend: &'static str, db: rusqlite::Connection) -> Self {
        Self {
            root: sessions_dir(data_dir),
            db: Mutex::new(db),
            default_backend,
            backends: Mutex::new(HashMap::new()),
        }
    }

    /// `<sessions>/<cid>`; creates nothing.
    pub fn dir(&self, channel_id: u64) -> PathBuf {
        self.root.join(channel_id.to_string())
    }

    /// Create the dir and (re)write its `.gitignore`.
    /// `Err` is the Thai text the caller shows.
    pub fn prepare(&self, channel_id: u64) -> Result<PathBuf, String> {
        let dir = self.dir(channel_id);
        fs::create_dir_all(&dir).map_err(|e| {
            tracing::warn!(channel = channel_id, path = %dir.display(), error = %e, "session: dir not created");
            t!(
                th: format!("❌ เกิดข้อผิดพลาดขณะสร้างโฟลเดอร์เซสชัน: {e}"),
                en: format!("❌ Error while creating the session folder: {e}")
            )
        })?;
        if let Err(err) = fs::write(dir.join(".gitignore"), GITIGNORE) {
            tracing::warn!(channel = channel_id, path = %dir.display(), error = %err, "session: gitignore not written");
        }
        tracing::info!(channel = channel_id, path = %dir.display(), "session: dir prepared");
        Ok(dir)
    }

    fn file(&self, channel_id: u64, name: &str) -> PathBuf {
        self.dir(channel_id).join(name)
    }

    fn read_trimmed(&self, channel_id: u64, name: &str) -> Option<String> {
        let text = fs::read_to_string(self.file(channel_id, name)).ok()?; // silent-ok: absent file is the normal unset case, caller gets None
        Some(text.trim().to_owned()).filter(|t| !t.is_empty())
    }

    /// Write `value`, or remove the file for `None`/`""`. `false` when the write failed.
    fn write_or_clear(&self, channel_id: u64, name: &str, value: Option<&str>) -> bool {
        let path = self.file(channel_id, name);
        let Some(value) = value.filter(|v| !v.is_empty()) else {
            match fs::remove_file(&path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => {
                    tracing::warn!(
                        channel = channel_id,
                        path = %path.display(),
                        error = %err,
                        "session: setting not cleared"
                    );
                }
                _ => {}
            }
            return true;
        };
        let result =
            fs::create_dir_all(self.dir(channel_id)).and_then(|()| fs::write(&path, value));
        if let Err(err) = &result {
            tracing::warn!(
                channel = channel_id,
                path = %path.display(),
                error = %err,
                "session: setting not saved"
            );
        }
        result.is_ok()
    }

    /// Set the thread model (`!model`); `None`/`""` clears.
    pub fn set_model(&self, channel_id: u64, model: Option<&str>) {
        self.write_or_clear(channel_id, "model.txt", model);
    }

    /// The thread's stored model.
    pub fn get_model(&self, channel_id: u64) -> Option<String> {
        self.read_trimmed(channel_id, "model.txt")
    }

    /// `false` (nothing written) for an unknown profile; `None` clears.
    pub fn set_local_ctx(&self, channel_id: u64, profile: Option<&str>) -> bool {
        if let Some(name) = profile.filter(|p| !p.is_empty())
            && local_ctx_profile(name).is_none()
        {
            tracing::info!(
                channel = channel_id,
                profile = name,
                reason = "unknown profile",
                "session: local ctx refused"
            );
            return false;
        }
        self.write_or_clear(channel_id, "local_ctx.txt", profile)
    }

    /// Unknown stored values read as `None`.
    pub fn get_local_ctx(&self, channel_id: u64) -> Option<&'static LocalCtxProfile> {
        local_ctx_profile(&self.read_trimmed(channel_id, "local_ctx.txt")?)
    }

    /// `false` (nothing written) for an effort outside
    /// [`THREAD_EFFORTS`]; `None`/`""` clears.
    pub fn set_effort(&self, channel_id: u64, effort: Option<&str>) -> bool {
        if let Some(value) = effort.filter(|e| !e.is_empty())
            && !THREAD_EFFORTS.contains(&value)
        {
            tracing::info!(
                channel = channel_id,
                effort = value,
                reason = "unknown effort",
                "session: effort refused"
            );
            return false;
        }
        self.write_or_clear(channel_id, "effort.txt", effort)
    }

    /// A stored value no longer valid reads as `None`.
    pub fn get_effort(&self, channel_id: u64) -> Option<&'static str> {
        let stored = self.read_trimmed(channel_id, "effort.txt")?;
        THREAD_EFFORTS.iter().copied().find(|e| *e == stored)
    }

    /// `!tool on` (owner 2026-11-06): stores the thread's unlocked tool bundles (csv of
    /// [`UNLOCKABLE_TOOLS`] keys; unknown names dropped). Empty clears (`!tool off`).
    pub fn set_tools(&self, channel_id: u64, tools: &[String]) -> bool {
        let known = unlockable(&tools.join(","));
        tracing::info!(channel = channel_id, tools = %known.join(","), "tool: picks set");
        self.write_or_clear(channel_id, "tools.txt", Some(&known.join(",")))
    }

    /// The one resolver of the thread's unlocked tool bundles: the `!tool` card's `default=`,
    /// its status line and the turn's `SAENGHARNESS_UNLOCKED_TOOLS` all read it.
    pub fn get_tools(&self, channel_id: u64) -> Vec<String> {
        let stored = self.read_trimmed(channel_id, "tools.txt");
        unlockable(&stored.unwrap_or_default()) // silent-ok: no file = nothing unlocked
    }

    /// The value pinned in `<cid>/<name>.txt`, or pin
    /// `current` when none (or an invalid one) is stored. Empty `current` pins nothing.
    pub fn pin_claude_value(
        &self,
        channel_id: u64,
        name: &str,
        current: &str,
        valid: Option<&[&str]>,
    ) -> String {
        let file = format!("{name}.txt");
        if let Some(pinned) = self.read_trimmed(channel_id, &file)
            && valid.is_none_or(|v| v.contains(&pinned.as_str()))
        {
            tracing::debug!(channel = channel_id, name, value = %pinned, "session: pin kept");
            return pinned;
        }
        if !current.is_empty() {
            tracing::info!(
                channel = channel_id,
                name,
                value = current,
                "session: pin written"
            );
            self.write_or_clear(channel_id, &file, Some(current));
        }
        current.to_owned()
    }

    /// Set the thread backend: cache + `backend.txt`. Stores the canonical
    /// key; `false` for text no backend answers to (nothing stored). `anvil:<profile>` (or the
    /// old `harness:<profile>`) stores `anvil` and pins the profile.
    pub fn set_backend(&self, channel_id: u64, backend: &str) -> bool {
        let profile = crate::harness::backend_profile(backend.trim()).or_else(|| {
            thread_naming::backend_from_label(backend).and_then(crate::harness::backend_profile)
        });
        if let Some(Some(name)) = profile {
            tracing::info!(
                channel = channel_id,
                profile = name,
                "session: profile pinned"
            );
            self.write_or_clear(channel_id, &format!("{PROFILE_PIN}.txt"), Some(name));
            return self.set_backend(channel_id, crate::backends::ANVIL);
        }
        let Some(key) = thread_naming::backend_from_label(backend) else {
            tracing::info!(
                channel = channel_id,
                backend,
                reason = "unknown backend",
                "session: backend refused"
            );
            return false;
        };
        tracing::info!(channel = channel_id, backend = key, "session: backend set");
        self.cache().insert(channel_id, key);
        self.write_or_clear(channel_id, "backend.txt", Some(key));
        true
    }

    /// The thread backend: cache, then `backend.txt` through the alias map,
    /// then the last transcript entry's backend, then the default.
    pub fn get_backend(&self, channel_id: u64) -> &'static str {
        if let Some(key) = self.cache().get(&channel_id) {
            return key;
        }
        let mut source = "file";
        let stored = self
            .read_trimmed(channel_id, "backend.txt")
            .and_then(|text| thread_naming::backend_from_label(&text))
            .or_else(|| {
                source = "transcript";
                let last = self.load_transcript(channel_id).pop()?;
                thread_naming::backend_from_label(&last.backend?)
            });
        match stored {
            Some(key) => {
                tracing::info!(
                    channel = channel_id,
                    backend = key,
                    reason = source,
                    "session: backend resolved"
                );
                self.cache().insert(channel_id, key);
                key
            }
            None => {
                tracing::debug!(
                    channel = channel_id,
                    backend = self.default_backend,
                    reason = "default",
                    "session: backend resolved"
                );
                self.default_backend
            }
        }
    }

    /// The thread name wins over the stored backend: a name
    /// whose box names a backend rebinds the thread to it. `None` = the name names none.
    pub fn bind_from_thread_name(&self, channel_id: u64, name: &str) -> Option<&'static str> {
        let key = thread_naming::parse_thread_name(name).backend?;
        tracing::info!(
            channel = channel_id,
            backend = key,
            "session: backend bound from thread name"
        );
        self.set_backend(channel_id, key);
        Some(key)
    }

    /// `{backend: id}` from `<cid>/<backend>_session_id.txt`; empty files skipped.
    pub fn backend_session_ids(&self, channel_id: u64) -> BTreeMap<String, String> {
        const SUFFIX: &str = "_session_id.txt";
        let Ok(entries) = fs::read_dir(self.dir(channel_id)) else {
            return BTreeMap::new();
        };
        entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?; // silent-ok: entry with a non-UTF-8 name is not a backend file, skipped
                let backend = name.strip_suffix(SUFFIX)?.to_owned();
                let value = fs::read_to_string(e.path()).ok()?.trim().to_owned(); // silent-ok: unreadable value file is skipped like an unset backend
                (!value.is_empty()).then_some((backend, value))
            })
            .collect()
    }

    /// Marks `channel_id` as a card thread (`card_job::bind`): `<cid>/card.txt`. Its turns
    /// always resolve to `orchestrator::Mode::Direct`.
    pub fn set_card(&self, channel_id: u64) {
        self.write_or_clear(channel_id, "card.txt", Some("1"));
    }

    /// Whether `set_card` marked `channel_id`.
    pub fn is_card(&self, channel_id: u64) -> bool {
        self.read_trimmed(channel_id, "card.txt").is_some()
    }

    /// Overwrite `<cid>/pending_repo.txt` (latest repo instruction
    /// wins). Repo-identity recording (`record_repo`) is M4.
    pub fn save_pending_repo(&self, channel_id: u64, repo_path: &str) {
        let path = self.file(channel_id, "pending_repo.txt");
        let result =
            fs::create_dir_all(self.dir(channel_id)).and_then(|()| fs::write(&path, repo_path));
        match result {
            Ok(()) => tracing::info!(
                channel = channel_id,
                path = repo_path,
                "session: pending repo saved"
            ),
            Err(err) => tracing::warn!(
                channel = channel_id,
                path = repo_path,
                error = %err,
                "session: pending repo not saved"
            ),
        }
    }

    /// The stored pending repo: blank = `None`.
    pub fn load_pending_repo(&self, channel_id: u64) -> Option<String> {
        self.read_trimmed(channel_id, "pending_repo.txt")
    }

    /// Arm `<cid>/harness_force_new` (`!harnessnew`) so the next harness
    /// turn starts a fresh session. Keeps the sub-agent mapping: bot-armed resets (degenerate-reply
    /// recovery, learning teacher) must not drop an owner-approved one; only `!harnessnew` calls
    /// [`Self::forget_sub_agent_models`]. `false` when the marker write failed.
    pub fn arm_force_new(&self, channel_id: u64) -> bool {
        tracing::info!(channel = channel_id, "session: force-new armed");
        self.write_or_clear(channel_id, FORCE_NEW_FILE, Some("1"))
    }

    /// Deletes the thread's sub-agent model mapping ([`SUB_AGENTS_FILE`], owned by the harness;
    /// docs/designs/sub-agent-model-selection.md D4): `!harnessnew` starts on the baseline.
    /// Missing file = nothing; a failed delete is logged, never fatal.
    pub fn forget_sub_agent_models(&self, channel_id: u64) {
        let mapping = self.file(channel_id, SUB_AGENTS_FILE);
        match fs::remove_file(&mapping) {
            Ok(()) => {
                tracing::info!(op = "session.forget_sub_agent_models", channel = channel_id, path = %mapping.display(), outcome = "mapping_deleted", "session: sub-agent mapping deleted")
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::error!(op = "session.forget_sub_agent_models", channel = channel_id, path = %mapping.display(), error = %err, next = "mapping kept", "session: sub-agent mapping not deleted")
            }
        }
    }

    /// One-shot; the marker is removed as it is read. An undeletable
    /// marker reads as not armed (else every later turn would start fresh).
    pub fn consume_force_new(&self, channel_id: u64) -> bool {
        let path = self.file(channel_id, FORCE_NEW_FILE);
        if !path.is_file() {
            return false;
        }
        match fs::remove_file(&path) {
            Ok(()) => {
                tracing::info!(channel = channel_id, "session: force-new consumed");
                true
            }
            Err(err) => {
                tracing::warn!(
                    channel = channel_id,
                    path = %path.display(),
                    error = %err,
                    "session: force-new marker not cleared"
                );
                false
            }
        }
    }

    /// `!clear carryover`: mute `repo`'s carry-over briefs from now on
    /// ([`crate::clear::mute_carryover`]); `false` = not stored.
    pub fn mute_carryover(&self, repo: &str) -> bool {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        match crate::clear::mute_carryover(&self.db(), repo, now) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(repo, error = %err, "session: carryover mute not stored");
                false
            }
        }
    }

    /// When `repo`'s carry-over was muted ([`crate::clear::carryover_muted_at`]).
    pub fn carryover_muted_at(&self, repo: &str) -> Option<f64> {
        crate::clear::carryover_muted_at(&self.db(), repo)
    }

    /// This thread's turn-end snapshot ([`crate::tree_watch::load`]).
    pub fn load_tree_snapshot(&self, channel_id: u64) -> Option<crate::tree_watch::Snapshot> {
        crate::tree_watch::load(&self.db(), channel_id)
    }

    /// Store this thread's turn-end snapshot; a failed write is logged, never raised.
    pub fn save_tree_snapshot(&self, channel_id: u64, snap: &crate::tree_watch::Snapshot) {
        let saved = crate::tree_watch::save(&self.db(), channel_id, snap, pending::now());
        match saved {
            Ok(()) => tracing::info!(
                channel = channel_id,
                files = snap.files.len(),
                "tree-watch: snapshot saved"
            ),
            Err(error) => {
                tracing::warn!(channel = channel_id, %error, reason = "next turn sees no external changes", "tree-watch: snapshot not saved")
            }
        }
    }

    /// Turn start: `prompt` plus what changed in `repo` since this thread's last turn end
    /// (git runs without the db lock).
    pub fn inject_external_changes(
        &self,
        channel_id: u64,
        prompt: &str,
        repo: Option<&str>,
    ) -> String {
        let saved = self.load_tree_snapshot(channel_id);
        crate::tree_watch::inject_external_changes(prompt, repo, saved.as_ref())
    }

    /// Turn end (error results too: a failed backend may still have edited files).
    pub fn record_turn_end(&self, channel_id: u64, repo: Option<&str>) {
        if let Some(snap) = crate::tree_watch::turn_end_snapshot(repo) {
            self.save_tree_snapshot(channel_id, &snap);
        }
    }

    /// Runs `f` on the bot database this store holds (the owner-emails tables live there).
    pub fn with_db<T>(&self, f: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        f(&self.db())
    }

    fn db(&self) -> std::sync::MutexGuard<'_, rusqlite::Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The craft server a turn starts now ([`crate::craft::resolve`] on this bot.db): the
    /// dashboard pick takes effect on the next turn, no restart.
    pub fn craft(&self, settings: &common::config::Settings) -> Option<crate::craft::Craft> {
        let config = crate::craft::Config::from_settings(settings);
        crate::craft::resolve(&self.db(), &config).map(|(_, craft)| craft)
    }

    /// [`transcript::load`] for this thread.
    pub fn load_transcript(&self, channel_id: u64) -> Vec<transcript::Entry> {
        let entries = transcript::load(&self.db(), channel_id);
        tracing::debug!(
            channel = channel_id,
            count = entries.len(),
            "transcript: loaded"
        );
        entries
    }

    /// Stores only the owner's message
    /// ([`transcript::strip_injected_blocks`], owner 2026-11-07); a repo-instruction turn
    /// ([`crate::dispatch::pending_repo_path`]) only replaces the pending repo; any other turn is
    /// appended to the `transcript` table. Write failures are debug-logged.
    pub fn append_transcript(&self, channel_id: u64, backend: &str, prompt: &str, result: &str) {
        let full_len = prompt.chars().count();
        let prompt = transcript::strip_injected_blocks(prompt);
        if let Some(repo) = crate::dispatch::pending_repo_path(prompt) {
            tracing::info!(
                channel = channel_id,
                reason = "pending repo prompt",
                "transcript: append skipped"
            );
            self.save_pending_repo(channel_id, repo);
            return;
        }
        let entry = transcript::Entry {
            backend: Some(backend.to_owned()),
            prompt: prompt.to_owned(),
            result: result.to_owned(),
            timestamp: Some(pending::now()),
        };
        match transcript::append(&mut self.db(), channel_id, &entry) {
            Ok(()) => tracing::info!(
                channel = channel_id,
                backend,
                len = prompt.chars().count(),
                stripped = full_len - prompt.chars().count(),
                result_len = result.chars().count(),
                "transcript: appended"
            ),
            Err(err) => tracing::warn!(
                channel = channel_id,
                backend,
                error = %err,
                "transcript: turn not appended"
            ),
        }
    }

    /// Seconds since the last turn (claude prompt-cache idle gate).
    pub fn last_turn_age_s(&self, channel_id: u64) -> Option<f64> {
        transcript::last_claude_turn_age_s(&self.load_transcript(channel_id), pending::now())
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, HashMap<u64, &'static str>> {
        self.backends.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Resolution reads the per-thread files through [`crate::model_resolve::ThreadStore`].
impl crate::model_resolve::ThreadStore for SessionStore {
    fn thread_model(&self, channel_id: u64) -> Option<String> {
        self.get_model(channel_id)
    }

    fn thread_effort(&self, channel_id: u64) -> Option<String> {
        self.get_effort(channel_id).map(str::to_owned)
    }

    fn set_thread_model(&self, channel_id: u64, model: Option<&str>) {
        self.set_model(channel_id, model);
    }

    fn set_thread_effort(&self, channel_id: u64, effort: Option<&str>) -> bool {
        self.set_effort(channel_id, effort)
    }

    fn read_pin(&self, channel_id: u64, name: &str) -> Option<String> {
        self.read_trimmed(channel_id, &format!("{name}.txt"))
    }

    fn pin(&self, channel_id: u64, name: &str, current: &str, valid: Option<&[&str]>) -> String {
        self.pin_claude_value(channel_id, name, current, valid)
    }

    fn set_pin(&self, channel_id: u64, name: &str, value: Option<&str>) -> bool {
        self.write_or_clear(channel_id, &format!("{name}.txt"), value)
    }
}

impl SessionStore {
    /// Remembers the prompt a held job id waits on ([`crate::job_hold`]): the run stops before
    /// the backend, and the ✅ replays this text as a normal turn.
    pub fn hold_job(&self, channel_id: u64, job_id: &str, prompt: &str) -> rusqlite::Result<()> {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.execute(
            "INSERT INTO job_hold (channel_id, job_id, prompt, approved) VALUES (?1, ?2, ?3, 0)
             ON CONFLICT(channel_id, job_id) DO UPDATE SET prompt = ?3, approved = 0",
            rusqlite::params![channel_id as i64, job_id, prompt],
        )
        .map(|_| ())
    }

    /// The held prompt of `channel_id`, approved or not; `None` = nothing was held.
    pub fn held_prompt(&self, channel_id: u64, job_id: &str) -> Option<String> {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.query_row(
            "SELECT prompt FROM job_hold WHERE channel_id = ?1 AND job_id = ?2",
            rusqlite::params![channel_id as i64, job_id],
            |row| row.get(0),
        )
        .ok()
    }

    /// Marks the held prompt approved (the ✅); `false` = nothing was held.
    pub fn approve_held_job(&self, channel_id: u64, job_id: &str) -> bool {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.execute(
            "UPDATE job_hold SET approved = 1 WHERE channel_id = ?1 AND job_id = ?2",
            rusqlite::params![channel_id as i64, job_id],
        )
        .is_ok_and(|rows| rows > 0)
    }

    /// Whether the owner's ✅ approved the held `job_id` (not spent: [`Self::take_approval`]).
    pub fn held_approved(&self, channel_id: u64, job_id: &str) -> bool {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        match db.query_row(
            "SELECT 1 FROM job_hold WHERE channel_id = ?1 AND job_id = ?2 AND approved = 1",
            rusqlite::params![channel_id as i64, job_id],
            |_| Ok(()),
        ) {
            Ok(()) => true,
            Err(rusqlite::Error::QueryReturnedNoRows) => false,
            Err(error) => {
                tracing::warn!(
                    channel = channel_id,
                    job = job_id,
                    %error,
                    "job-hold: approval read failed; the prompt holds again"
                );
                false
            }
        }
    }

    /// Consumes an approved hold: the run that follows the ✅ gets one pass, and the row goes.
    pub fn take_approval(&self, channel_id: u64, job_id: &str) -> bool {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let rows = db
            .execute(
                "DELETE FROM job_hold WHERE channel_id = ?1 AND job_id = ?2 AND approved = 1",
                rusqlite::params![channel_id as i64, job_id],
            )
            .unwrap_or(0);
        rows > 0
    }

    /// Drops a held prompt (the ❌, or a newer hold for the same thread); `false` = none.
    pub fn drop_held_job(&self, channel_id: u64, job_id: &str) -> bool {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.execute(
            "DELETE FROM job_hold WHERE channel_id = ?1 AND job_id = ?2",
            rusqlite::params![channel_id as i64, job_id],
        )
        .is_ok_and(|rows| rows > 0)
    }
}
