//! `!clear` forgets the thread's repo (owner, 2026-10-29): every row, file and backend
//! conversation the bot keeps about that repo/folder goes, as if it was never read: LLM memory
//! (observations, summaries, prompts, tool uses, curated repo memory and its
//! pending writes), experience + archive, the continuity registry, goal + history, gates,
//! leases, preferences of scope repo/path, verify-green, carryover mute, kanban boards, traces,
//! the codegraph db, and per thread that ever worked there: the session dir, transcript, tree
//! snapshot, ctx sandbox rows, Claude CLI transcripts (`~/.claude*/projects/*<cid>*`) and agy
//! conversations (`~/.gemini/antigravity-cli/{brain,conversations,annotations}/<id>`).
//! Kept: global `user_memory` (not attributable to one repo), global preferences, the
//! `turn_usage` cost ledger, the repo's own files. docs/progress.md#clear.
//! Scope (owner, 2026-12-08): that is `!clear all` (`forget`). Plain `!clear` (`forget_thread`)
//! wipes only the asking thread: its rows (memory by session prefix, experience, registry
//! turns/sessions, thread preferences, transcript, tree snapshot), ctx rows, session files,
//! traces; no repo-keyed row, no other thread, no codegraph db.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params_from_iter};

/// Where the wipe looks; built once at boot (`lifecycle::wiring`).
#[derive(Clone, Debug)]
pub struct Places {
    /// `bot.db` (both crates' tables).
    pub db: PathBuf,
    /// `Paths::ctx_db`.
    pub ctx_db: PathBuf,
    /// `<data>/sessions`.
    pub sessions_dir: PathBuf,
    /// `<data>/traces`.
    pub traces_dir: PathBuf,
    /// The user's home (`~/.claude*`, `~/.gemini`).
    pub home: PathBuf,
}

impl Places {
    /// The places under one data dir (`sessions/`, `traces/`, as boot lays them out).
    pub fn under(data_dir: &Path, db: &Path, ctx_db: &Path, home: &Path) -> Self {
        Self {
            db: db.to_path_buf(),
            ctx_db: ctx_db.to_path_buf(),
            sessions_dir: crate::session::sessions_dir(data_dir),
            traces_dir: data_dir.join("traces"),
            home: home.to_path_buf(),
        }
    }
}

/// Thread settings a wipe keeps, so the thread stays bound to its repo and backend
/// (`SessionStore` files); everything else in a session dir is session or memory state.
pub fn is_setting(name: &str) -> bool {
    name == ".gitignore"
        || (name.ends_with(".txt")
            && !name.ends_with("session_id.txt")
            && !name.ends_with("conversation_id.txt")
            && !matches!(name, "compact_context.txt" | "prompt_full.txt"))
}

/// Rows deleted per table, in wipe order.
pub type Rows = Vec<(&'static str, usize)>;

/// What was removed; `rows` per table, in wipe order.
#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub rows: Rows,
    pub threads: usize,
    /// The threads wiped (thread scope: only the asking one).
    pub thread_ids: Vec<u64>,
    pub files: usize,
}

impl Report {
    pub fn total_rows(&self) -> usize {
        self.rows.iter().map(|(_, n)| n).sum()
    }
}

/// Every spelling the stores key `repo` by: the identity key (`git:` / `path:`), the
/// normcased path (`bg_check`, kanban), the raw text and the trailing-separator variants.
pub struct Keys {
    pub identity: Option<String>,
    pub paths: Vec<String>,
}

impl Keys {
    pub fn of(repo: &str) -> Self {
        let identity = crate::memory_ui::project_of(Some(repo));
        let mut paths = BTreeSet::new();
        let raw = repo.trim();
        for p in [
            raw.to_owned(),
            raw.trim_end_matches(['/', '\\']).to_owned(),
            crate::bg_check::repo_key(raw),
            crate::kanban::norm_repo(raw).unwrap_or_default(), // silent-ok: a bad path has no board
        ] {
            if !p.is_empty() {
                paths.insert(p.replace('/', "\\"));
                paths.insert(p.replace('\\', "/"));
                paths.insert(p);
            }
        }
        Self {
            identity,
            paths: paths.into_iter().collect(),
        }
    }

    /// Matches no repo: with it `wipe_db` deletes only the rows of the given threads.
    pub fn none() -> Self {
        Self {
            identity: None,
            paths: vec!["\u{0}never".into()],
        }
    }

    /// Identity key plus every path spelling (for columns that hold either).
    fn all(&self) -> Vec<String> {
        self.identity
            .iter()
            .cloned()
            .chain(self.paths.clone())
            .collect()
    }
}

fn marks(n: usize) -> String {
    vec!["?"; n.max(1)].join(",")
}

fn ids(conn: &Connection, sql: &str, keys: &[String]) -> rusqlite::Result<Vec<String>> {
    let sql = sql.replace("{}", &marks(keys.len()));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(keys), |r| {
        r.get::<_, rusqlite::types::Value>(0)
    })?;
    let mut out = Vec::new();
    for v in rows {
        match v? {
            rusqlite::types::Value::Text(s) => out.push(s),
            rusqlite::types::Value::Integer(i) => out.push(i.to_string()),
            _ => {}
        }
    }
    Ok(out)
}

/// The threads that worked in the repo: the asking one, the registry's channel lists, every
/// session/turn row of the repo, and every `sessions/<cid>/pending_repo.txt` naming it.
pub fn threads(conn: &Connection, keys: &Keys, sessions_dir: &Path, asking: u64) -> Vec<u64> {
    let mut found = BTreeSet::from([asking]);
    let all = keys.all();
    let queries = [
        "SELECT channel_ids FROM registry_repos WHERE repo_key IN ({})",
        "SELECT channel_id FROM registry_sessions WHERE repo_key IN ({}) OR repo_path IN ({})",
        "SELECT channel_id FROM registry_turns WHERE repo_key IN ({}) OR repo_path IN ({})",
        "SELECT channel FROM experience WHERE repo IN ({})",
    ];
    for q in queries {
        let doubled: Vec<String> = if q.matches("{}").count() == 2 {
            all.iter().chain(all.iter()).cloned().collect()
        } else {
            all.clone()
        };
        let sql = q.replace("{}", &marks(all.len()));
        match ids(conn, &sql, &doubled) {
            Ok(rows) => {
                // A channel column holds a number, `registry_repos.channel_ids` a JSON list;
                // `[42]` and `42` both parse as a JSON list of ids after wrapping.
                for v in rows {
                    let list = if v.starts_with('[') {
                        v
                    } else {
                        format!("[{v}]")
                    };
                    match serde_json::from_str::<Vec<u64>>(&list) {
                        Ok(ids) => found.extend(ids),
                        Err(error) => {
                            tracing::warn!(%error, value = %list, "forget: channel id unreadable")
                        }
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "forget: thread lookup failed"),
        }
    }
    // silent-ok: no sessions dir = no thread bound anywhere
    if let Ok(entries) = std::fs::read_dir(sessions_dir) {
        for entry in entries.flatten() {
            let Some(cid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u64>().ok())
            else {
                continue;
            };
            let pending =
                std::fs::read_to_string(entry.path().join("pending_repo.txt")).unwrap_or_default(); // silent-ok: a thread with no repo bound
            if !pending.trim().is_empty()
                && Keys::of(pending.trim())
                    .all()
                    .iter()
                    .any(|k| all.contains(k))
            {
                found.insert(cid);
            }
        }
    }
    found.into_iter().collect()
}

/// Deletes every repo-keyed row in `bot.db` plus the rows of `threads`; one transaction.
/// Returns `(table, rows)` per statement and the job ids whose traces go too.
pub fn wipe_db(
    conn: &mut Connection,
    keys: &Keys,
    threads: &[u64],
) -> rusqlite::Result<(Rows, Vec<String>)> {
    let all = keys.all();
    let ident: Vec<String> = keys.identity.iter().cloned().collect();
    let chans: Vec<String> = threads.iter().map(u64::to_string).collect();
    let mem_prefixes: Vec<String> = threads
        .iter()
        .map(|c| {
            let id = memory::store::memory_session_id(&c.to_string(), "");
            id[..=id.rfind('-').unwrap_or(0)].to_owned()
        })
        .collect();
    common::store::write(conn, |tx| {
        let exists = |t: &str| {
            tx.query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [t],
                |_| Ok(()),
            )
            .is_ok()
        };
        // Job ids before their rows go: their traces are files.
        let mut jobs = BTreeSet::new();
        for q in [
            "SELECT job_id FROM experience WHERE repo IN ({}) OR channel IN ({})",
            "SELECT job_id FROM experience_archive WHERE repo IN ({}) OR channel IN ({})",
            "SELECT job_id FROM registry_turns WHERE repo_key IN ({}) OR repo_path IN ({})",
        ] {
            let second = if q.contains("channel IN") {
                &chans
            } else {
                &all
            };
            let sql =
                q.replacen("{}", &marks(all.len()), 1)
                    .replacen("{}", &marks(second.len()), 1);
            let args: Vec<String> = all.iter().chain(second.iter()).cloned().collect();
            jobs.extend(ids(tx, &sql, &args)?);
        }
        // Memory sessions of the repo (identity key) or of its threads (channel prefix).
        let mut sessions: BTreeSet<String> = BTreeSet::new();
        if let Some(id) = &keys.identity {
            sessions.insert(format!("manual-content-{id}-saengharness"));
        }
        let mut stmt = tx.prepare("SELECT memory_session_id, project FROM sessions")?;
        let rows: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (sid, project) in rows {
            if all.contains(&project) || mem_prefixes.iter().any(|p| sid.starts_with(p)) {
                sessions.insert(sid);
            }
        }
        let sessions: Vec<String> = sessions.into_iter().collect();
        let mut out: Rows = Vec::new();
        let mut run =
            |name: &'static str, sql: &str, args: Vec<&[String]>| -> rusqlite::Result<()> {
                if !exists(name) {
                    return Ok(());
                }
                let mut sql = sql.to_owned();
                let mut flat: Vec<String> = Vec::new();
                for a in &args {
                    sql = sql.replacen("{}", &marks(a.len()), 1);
                    flat.extend(a.iter().cloned());
                    if a.is_empty() {
                        flat.push("\u{0}never".into());
                    }
                }
                let n = tx.execute(&sql, params_from_iter(flat))?;
                if n > 0 {
                    out.push((name, n));
                }
                Ok(())
            };
        let jobs: Vec<String> = jobs.into_iter().collect();
        // LLM memory (crates/memory). FTS rows go through the delete triggers.
        run(
            "tool_uses",
            "DELETE FROM tool_uses WHERE project IN ({}) OR memory_session_id IN ({})",
            vec![&all, &sessions],
        )?;
        run(
            "observations",
            "DELETE FROM observations WHERE project IN ({}) OR memory_session_id IN ({})",
            vec![&all, &sessions],
        )?;
        run(
            "summaries",
            "DELETE FROM summaries WHERE project IN ({}) OR memory_session_id IN ({})",
            vec![&all, &sessions],
        )?;
        run(
            "user_prompts",
            "DELETE FROM user_prompts WHERE project IN ({}) OR memory_session_id IN ({})",
            vec![&all, &sessions],
        )?;
        run(
            "sessions",
            "DELETE FROM sessions WHERE project IN ({}) OR memory_session_id IN ({})",
            vec![&all, &sessions],
        )?;
        run(
            "memory_pending",
            "DELETE FROM memory_pending WHERE repo_key IN ({})",
            vec![&all],
        )?;
        run(
            "experience",
            "DELETE FROM experience WHERE repo IN ({}) OR channel IN ({}) OR job_id IN ({})",
            vec![&all, &chans, &jobs],
        )?;
        run(
            "experience_archive",
            "DELETE FROM experience_archive WHERE repo IN ({}) OR channel IN ({}) OR job_id IN ({})",
            vec![&all, &chans, &jobs],
        )?;
        run(
            "registry_turns",
            "DELETE FROM registry_turns WHERE repo_key IN ({}) OR repo_path IN ({}) OR channel_id IN ({})",
            vec![&all, &all, &chans],
        )?;
        run(
            "registry_sessions",
            "DELETE FROM registry_sessions WHERE repo_key IN ({}) OR repo_path IN ({}) OR channel_id IN ({})",
            vec![&all, &all, &chans],
        )?;
        run(
            "registry_repos",
            "DELETE FROM registry_repos WHERE repo_key IN ({}) OR repo_path IN ({})",
            vec![&all, &all],
        )?;
        // Bot state about the repo.
        run(
            "goal_items",
            "DELETE FROM goal_items WHERE repo_key IN ({})",
            vec![&ident],
        )?;
        run(
            "goal_history",
            "DELETE FROM goal_history WHERE repo_key IN ({})",
            vec![&ident],
        )?;
        run(
            "goal",
            "DELETE FROM goal WHERE repo_key IN ({})",
            vec![&ident],
        )?;
        run(
            "gates",
            "DELETE FROM gates WHERE repo_key IN ({})",
            vec![&ident],
        )?;
        run(
            "leases",
            "DELETE FROM leases WHERE repo_key IN ({})",
            vec![&ident],
        )?;
        run(
            "preferences",
            "DELETE FROM preferences WHERE repo_key IN ({}) OR (scope_kind = 'thread' AND channel_id IN ({}))",
            vec![&all, &chans],
        )?;
        run(
            "verify_green",
            "DELETE FROM verify_green WHERE repo IN ({})",
            vec![&all],
        )?;
        run(
            "carryover_mute",
            "DELETE FROM carryover_mute WHERE repo IN ({})",
            vec![&all],
        )?;
        run(
            "kanban_events",
            "DELETE FROM kanban_events WHERE card_id IN (SELECT c.id FROM kanban_cards c JOIN kanban_boards b ON c.board_id = b.id WHERE b.repo_path IN ({}))",
            vec![&all],
        )?;
        run(
            "kanban_cards",
            "DELETE FROM kanban_cards WHERE board_id IN (SELECT id FROM kanban_boards WHERE repo_path IN ({}))",
            vec![&all],
        )?;
        run(
            "kanban_boards",
            "DELETE FROM kanban_boards WHERE repo_path IN ({})",
            vec![&all],
        )?;
        // Per-thread history of the threads that worked there.
        run(
            "transcript",
            "DELETE FROM transcript WHERE channel_id IN ({})",
            vec![&chans],
        )?;
        run(
            "tree_snapshot",
            "DELETE FROM tree_snapshot WHERE channel_id IN ({})",
            vec![&chans],
        )?;
        Ok((out, jobs))
    })
}

fn remove(path: &Path) -> usize {
    let result = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match result {
        Ok(()) => 1,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "forget: not removed");
            0
        }
    }
}

/// The files: each thread's session dir (agy conversation ids read first), its Claude CLI
/// transcripts and agy conversations, the traces of `jobs`, the repo's codegraph db.
pub fn wipe_files(places: &Places, repo: Option<&Path>, threads: &[u64], jobs: &[String]) -> usize {
    let mut n = 0;
    let gemini = places.home.join(".gemini").join("antigravity-cli");
    for cid in threads {
        let dir = places.sessions_dir.join(cid.to_string());
        for file in [
            crate::clear::AGY_CONVERSATION_FILE,
            crate::mcp_subagent::CONVERSATION_FILE,
        ] {
            let id = std::fs::read_to_string(dir.join(file)).unwrap_or_default(); // silent-ok: no agy conversation
            let id = id.trim();
            if id.is_empty() || id.contains(['/', '\\', '.']) {
                continue;
            }
            n += remove(&gemini.join("brain").join(id));
            n += remove(&gemini.join("conversations").join(format!("{id}.db")));
            n += remove(&gemini.join("annotations").join(format!("{id}.pbtxt")));
        }
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if !is_setting(&entry.file_name().to_string_lossy()) {
                n += remove(&entry.path());
            }
        }
        let needle = format!("-{cid}");
        for config in std::fs::read_dir(&places.home)
            .into_iter()
            .flatten()
            .flatten()
        {
            if !config.file_name().to_string_lossy().starts_with(".claude") {
                continue;
            }
            for project in std::fs::read_dir(config.path().join("projects"))
                .into_iter()
                .flatten()
                .flatten()
            {
                if project.file_name().to_string_lossy().ends_with(&needle) {
                    n += remove(&project.path());
                }
            }
        }
    }
    for job in jobs {
        if !job.is_empty() && !job.contains(['/', '\\']) {
            n += remove(&memory::experience::trace::trace_path(
                &places.traces_dir,
                job,
            ));
        }
    }
    if let Some(graph) = repo.and_then(common::codegraph::db_path_for) {
        for suffix in ["", "-wal", "-shm"] {
            n += remove(Path::new(&format!("{}{suffix}", graph.display())));
        }
    }
    n
}

/// The ctx sandbox rows (sources + both FTS tables, throttle calls) of `threads`.
pub fn wipe_ctx(ctx_db: &Path, threads: &[u64]) -> usize {
    if !ctx_db.exists() {
        return 0;
    }
    let chans: Vec<String> = threads.iter().map(u64::to_string).collect();
    let run = || -> rusqlite::Result<usize> {
        let mut conn = common::store::open(ctx_db, &[crate::ctx::store::MIGRATIONS])
            .map_err(|e| rusqlite::Error::InvalidParameterName(e.to_string()))?;
        common::store::write(&mut conn, |tx| {
            let m = marks(chans.len());
            let src = format!("SELECT id FROM sources WHERE session IN ({m})");
            let mut n = 0;
            for fts in ["porter", "tri"] {
                n += tx.execute(
                    &format!("DELETE FROM {fts} WHERE source_id IN ({src})"),
                    params_from_iter(&chans),
                )?;
            }
            n += tx.execute(
                &format!("DELETE FROM sources WHERE session IN ({m})"),
                params_from_iter(&chans),
            )?;
            n += tx.execute(
                &format!("DELETE FROM calls WHERE session IN ({m})"),
                params_from_iter(&chans),
            )?;
            Ok(n)
        })
    };
    run().unwrap_or_else(|error| {
        tracing::warn!(%error, path = %ctx_db.display(), "forget: ctx rows not removed");
        0
    })
}

/// Why a wipe did not run.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// These threads of the repo run a job: its session files are in use.
    Busy(Vec<u64>),
    /// The store would not open or the transaction failed (nothing deleted).
    Store(String),
}

/// The whole wipe for `repo` asked from `asking`; `busy(cid)` = a job runs there. Blocking.
pub fn forget(
    places: &Places,
    repo: &str,
    asking: u64,
    busy: impl Fn(u64) -> bool,
) -> Result<Report, Refused> {
    run(places, repo, asking, busy, false)
}

/// `!clear` without `all`: only thread `cid`'s rows and files; repo-keyed state, other threads
/// and the codegraph db stay. Only `cid` is busy-checked.
pub fn forget_thread(
    places: &Places,
    repo: &str,
    cid: u64,
    busy: impl Fn(u64) -> bool,
) -> Result<Report, Refused> {
    run(places, repo, cid, busy, true)
}

fn run(
    places: &Places,
    repo: &str,
    asking: u64,
    busy: impl Fn(u64) -> bool,
    thread_only: bool,
) -> Result<Report, Refused> {
    let scope = if thread_only { "thread" } else { "repo" };
    tracing::info!(
        op = "forget",
        scope,
        repo,
        channel = asking,
        "forget: scope decided"
    );
    let keys = if thread_only {
        Keys::none()
    } else {
        Keys::of(repo)
    };
    let mut conn = common::store::open(&places.db, &[memory::MIGRATIONS, crate::MIGRATIONS])
        .map_err(|e| Refused::Store(e.to_string()))?;
    let threads = if thread_only {
        vec![asking]
    } else {
        threads(&conn, &keys, &places.sessions_dir, asking)
    };
    let running: Vec<u64> = threads.iter().copied().filter(|c| busy(*c)).collect();
    if !running.is_empty() {
        tracing::info!(repo, threads = ?running, outcome = "refused", "forget: threads busy");
        return Err(Refused::Busy(running));
    }
    let (rows, jobs) =
        wipe_db(&mut conn, &keys, &threads).map_err(|e| Refused::Store(e.to_string()))?;
    let mut rows = rows;
    let ctx = wipe_ctx(&places.ctx_db, &threads);
    if ctx > 0 {
        rows.push(("ctx", ctx));
    }
    let files = wipe_files(
        places,
        (!thread_only).then(|| Path::new(repo)),
        &threads,
        &jobs,
    );
    let report = Report {
        rows,
        threads: threads.len(),
        thread_ids: threads,
        files,
    };
    tracing::info!(
        op = "forget_done",
        scope,
        repo,
        identity = keys.identity.as_deref().unwrap_or_default(), // silent-ok: log field only; thread scope has no identity
        threads = report.threads,
        rows = report.total_rows(),
        files = report.files,
        "forget: repo forgotten"
    );
    Ok(report)
}

/// What `!memory forget <id>` did.
#[derive(Debug, PartialEq, Eq)]
pub enum ForgetOne {
    /// Deleted; the observation's title.
    Deleted(String),
    /// No such id in this repo's project (an id of another project too: never revealed).
    NotFound,
    /// The thread has no repo bound: nothing is deleted.
    NoRepo,
}

/// Deletes observation `id` when its `project` is `project` (the thread's repo key).
/// `obs_files` cascade, `tool_uses.observation_id` is set NULL, FTS rows follow `observations_ad`;
/// no other table stores observation ids. One transaction.
pub fn forget_observation(
    conn: &mut Connection,
    project: Option<&str>,
    id: i64,
) -> rusqlite::Result<ForgetOne> {
    let Some(project) = project.filter(|p| !p.is_empty()) else {
        tracing::info!(
            op = "memory.forget.one",
            id,
            project = "-",
            deleted = false,
            "forget: no repo bound"
        );
        return Ok(ForgetOne::NoRepo);
    };
    let out = common::store::write(conn, |tx| {
        let title: Option<String> = tx
            .query_row(
                "SELECT title FROM observations WHERE id = ?1 AND project = ?2",
                rusqlite::params![id, project],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })?;
        let Some(title) = title else {
            return Ok(ForgetOne::NotFound);
        };
        tx.execute(
            "DELETE FROM observations WHERE id = ?1 AND project = ?2",
            rusqlite::params![id, project],
        )?;
        Ok(ForgetOne::Deleted(title))
    });
    match &out {
        Ok(one) => tracing::info!(
            op = "memory.forget.one",
            id,
            project,
            deleted = matches!(one, ForgetOne::Deleted(_)),
            "forget: one observation"
        ),
        Err(error) => tracing::error!(
            op = "memory.forget.one", id, project, err = %error,
            "forget: one observation failed, nothing deleted"
        ),
    }
    out
}

/// The refusal reply.
pub fn refused_text(refused: &Refused) -> String {
    match refused {
        Refused::Busy(threads) => {
            let list: Vec<String> = threads.iter().map(|c| format!("<#{c}>")).collect();
            crate::t!(
                th: format!("❌ ยังล้าง repo ไม่ได้ — มีงานรันอยู่ใน {} (ใช้ `!kill` ก่อน)", list.join(", ")),
                en: format!("❌ Cannot forget the repo yet — a job runs in {} (use `!kill` first)", list.join(", ")),
            )
        }
        Refused::Store(error) => crate::t!(
            th: format!("❌ ล้าง repo ไม่สำเร็จ (ไม่ได้ลบอะไร): {error}"),
            en: format!("❌ Forgetting the repo failed (nothing deleted): {error}"),
        ),
    }
}

/// The reply line under a thread-only `!clear` confirmation.
pub fn thread_report_text(report: &Report) -> String {
    crate::t!(
        th: format!(
            "🧹 ล้าง thread นี้แล้ว — {} แถว · {} ไฟล์/โฟลเดอร์ (ข้อมูลของ repo และ thread อื่นยังอยู่; ใช้ `!clear all` เพื่อลืมทั้ง repo)",
            report.total_rows(), report.files
        ),
        en: format!(
            "🧹 Cleared this thread — {} rows · {} files/dirs (repo data and other threads kept; `!clear all` forgets the whole repo)",
            report.total_rows(), report.files
        ),
    )
}

/// The reply line under the `!clear all` confirmation.
pub fn report_text(repo: &str, report: &Report) -> String {
    crate::t!(
        th: format!(
            "🧹 ลืม repo `{repo}` หมดแล้ว — {} แถว · {} ไฟล์/โฟลเดอร์ · {} thread (memory LLM, session, goal, gate, preference, trace, transcript ของ CLI)",
            report.total_rows(), report.files, report.threads
        ),
        en: format!(
            "🧹 Forgot repo `{repo}` — {} rows · {} files/dirs · {} threads (LLM memory, sessions, goal, gates, preferences, traces, CLI transcripts)",
            report.total_rows(), report.files, report.threads
        ),
    )
}
