//! `bot::forget`: `!clear` forgets the thread's repo. Seeds every store for repo A (two
//! threads) and repo B (one thread), runs the wipe for A and checks A is gone everywhere while
//! B, the global user memory and the cost ledger stay.

use std::path::Path;

use bot::forget::{self, Keys, Places, Refused};
use rusqlite::Connection;

const A1: u64 = 1001;
const A2: u64 = 1002;
const B1: u64 = 2001;

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Every repo-keyed row a turn in `repo` from `cid` leaves (both key forms), plus thread rows.
fn seed(conn: &Connection, repo: &str, cid: u64, job: &str) {
    let ident = Keys::of(repo).identity.unwrap();
    let path = bot::bg_check::repo_key(repo);
    let sid = memory::store::memory_session_id(&cid.to_string(), &ident);
    let manual = format!("manual-content-{ident}-saengharness");
    let x = |sql: &str, p: &[&dyn rusqlite::ToSql]| {
        conn.execute(sql, p).unwrap();
    };
    x(
        "INSERT OR IGNORE INTO sessions (content_session_id, memory_session_id, project, user_prompt, status, started_at, started_at_epoch) VALUES (?1, ?1, ?2, 'p', 'active', 't', 1)",
        &[&sid, &ident],
    );
    for (s, h) in [(&sid, format!("h-{job}")), (&manual, format!("m-{job}"))] {
        x(
            "INSERT INTO observations (memory_session_id, project, type, title, narrative, content_hash, created_at, created_at_epoch) VALUES (?1, ?2, 'note', 'secret of the repo', 'n', ?3, 't', 1)",
            &[s, &ident, &h],
        );
    }
    x(
        "INSERT INTO summaries (memory_session_id, project, request, created_at, created_at_epoch) VALUES (?1, ?2, 'r', 't', 1)",
        &[&sid, &ident],
    );
    x(
        "INSERT INTO user_prompts (content_session_id, memory_session_id, project, prompt_text, prompt_number, created_at, created_at_epoch) VALUES (?1, ?1, ?2, 'p', 1, 't', 1)",
        &[&sid, &ident],
    );
    x(
        "INSERT INTO memory_pending (id, ts, target, repo_key, origin, summary, payload) VALUES (?1, 1, 'memory', ?2, 'o', 's', '{}')",
        &[&job, &ident],
    );
    x(
        "INSERT INTO experience (ts, job_id, channel, backend, prompt, result, status, error_flags, tokens, repo, is_new_thread, followup_attempt, repo_map_chars, carryover_chars, memory_chars, source_type, confidence, usable_for_instruction) VALUES (1, ?1, ?2, 'claude', 'p', 'r', 'ok', '[]', '{}', ?3, 0, 0, 0, 0, 0, 'turn', 1, 0)",
        &[&job, &(cid as i64), &repo],
    );
    x(
        "INSERT OR IGNORE INTO registry_repos (repo_key, repo_path, repo_name, is_git, channel_ids, last_seen, created_at, updated_at) VALUES (?1, ?2, 'n', 0, ?3, 1, 1, 1)",
        &[&ident, &repo, &format!("[{cid}]")],
    );
    x(
        "INSERT INTO registry_turns (job_id, channel_id, repo_key, repo_path, status, ts, prompt, result, is_new_thread, followup_attempt, repo_map_chars, carryover_chars, memory_chars, usable_for_instruction, signature, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'ok', 1, 'p', 'r', 0, 0, 0, 0, 0, 0, 's', 1, 1)",
        &[&job, &(cid as i64), &ident, &repo],
    );
    x(
        "INSERT OR IGNORE INTO goal (repo_key, objective, boundary, status, updated_at) VALUES (?1, 'o', 'b', 'active', 1)",
        &[&ident],
    );
    x(
        "INSERT OR IGNORE INTO goal_items (repo_key, id, pos, text, met) VALUES (?1, 'a1', 0, 't', 0)",
        &[&ident],
    );
    x(
        "INSERT INTO goal_history (repo_key, archived_at, reason, goal) VALUES (?1, 1, 'r', '{}')",
        &[&ident],
    );
    x(
        "INSERT INTO gates (repo_key, num, channel_id, question, options, resume_when, status, kind, created_at) VALUES (?1, ?2, ?3, 'q', '[]', 'w', 'open', 'gate', 1)",
        &[&ident, &(cid as i64), &(cid as i64)],
    );
    x(
        "INSERT OR IGNORE INTO leases (repo_key, holder_channel, job_id, scope, acquired_at, renewed_at) VALUES (?1, ?2, ?3, 'repo', 1, 1)",
        &[&ident, &(cid as i64), &job],
    );
    x(
        "INSERT INTO preferences (rule, rule_norm, scope_kind, repo_key, confidence, status, created_at, updated_at) VALUES ('r', ?1, 'repo', ?2, 1, 'active', 1, 1)",
        &[&job, &ident],
    );
    x(
        "INSERT INTO preferences (rule, rule_norm, scope_kind, channel_id, confidence, status, created_at, updated_at) VALUES ('r', ?1, 'thread', ?2, 1, 'active', 1, 1)",
        &[&format!("t-{job}"), &(cid as i64)],
    );
    x(
        "INSERT OR IGNORE INTO verify_green (repo, tree_key, command, ts) VALUES (?1, 't', 'c', 1)",
        &[&path],
    );
    x(
        "INSERT OR IGNORE INTO carryover_mute (repo, muted_at) VALUES (?1, 1)",
        &[&repo],
    );
    x(
        "INSERT OR IGNORE INTO kanban_boards (repo_path, name, created_at, updated_at) VALUES (?1, 'b', 1, 1)",
        &[&bot::kanban::norm_repo(repo).unwrap()],
    );
    x(
        "INSERT INTO kanban_cards (board_id, title, description, status, priority, commit_policy, mode, status_since, created_at, updated_at) SELECT id, 't', 'd', 'todo', 2, 'p', 'm', 1, 1, 1 FROM kanban_boards WHERE repo_path = ?1",
        &[&bot::kanban::norm_repo(repo).unwrap()],
    );
    x(
        "INSERT INTO transcript (channel_id, prompt, result) VALUES (?1, 'p', 'r')",
        &[&(cid as i64)],
    );
    x(
        "INSERT OR REPLACE INTO tree_snapshot (channel_id, head, files, saved_at) VALUES (?1, 'h', '[]', 1)",
        &[&(cid as i64)],
    );
    x(
        "INSERT INTO turn_usage (ts, channel_id, job_id, backend, repo, input, output, cache_read, cache_write_5m, cache_write_1h, reasoning, calls, ms, status) VALUES (1, ?1, ?2, 'claude', ?3, 0, 0, 0, 0, 0, 0, 0, 0, 'ok')",
        &[&(cid as i64), &job, &repo],
    );
}

fn files(
    home: &Path,
    sessions: &Path,
    traces: &Path,
    repo: &Path,
    cid: u64,
    job: &str,
    conv: &str,
) {
    let dir = sessions.join(cid.to_string());
    std::fs::create_dir_all(dir.join("agents").join("x")).unwrap();
    std::fs::write(
        dir.join("pending_repo.txt"),
        repo.to_string_lossy().as_bytes(),
    )
    .unwrap();
    std::fs::write(dir.join("backend.txt"), "claude").unwrap();
    std::fs::write(dir.join("claude_session_id.txt"), "s").unwrap();
    std::fs::write(dir.join("agy_conversation_id.txt"), conv).unwrap();
    std::fs::write(dir.join("main.json"), "{}").unwrap();
    let proj = home
        .join(".claude-2")
        .join("projects")
        .join(format!("C--data-sessions-{cid}"));
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("t.jsonl"), "{}").unwrap();
    let g = home.join(".gemini").join("antigravity-cli");
    std::fs::create_dir_all(g.join("brain").join(conv)).unwrap();
    std::fs::create_dir_all(g.join("conversations")).unwrap();
    std::fs::write(g.join("conversations").join(format!("{conv}.db")), "x").unwrap();
    std::fs::create_dir_all(traces).unwrap();
    std::fs::write(traces.join(format!("job_{job}.jsonl")), "{}").unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join(".git").join("saengharness-codegraph.db"), "x").unwrap();
    std::fs::write(repo.join("AGENTS.md"), "owner file").unwrap();
}

#[test]
fn forget_wipes_every_trace_of_the_repo_and_keeps_the_rest() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, data) = (tmp.path().join("home"), tmp.path().join("data"));
    let (repo_a, repo_b) = (tmp.path().join("repo-a"), tmp.path().join("repo-b"));
    let db = data.join("bot.db");
    let places = Places::under(&data, &db, &data.join("ctx.db"), &home);
    let conn = common::store::open(&db, &[memory::MIGRATIONS, bot::MIGRATIONS]).unwrap();
    let (a, b) = (
        repo_a.to_string_lossy().into_owned(),
        repo_b.to_string_lossy().into_owned(),
    );
    seed(&conn, &a, A1, "ja1");
    seed(&conn, &a, A2, "ja2");
    seed(&conn, &b, B1, "jb1");
    conn.execute(
        "INSERT INTO user_memory (text, created_at) VALUES ('global fact', 1)",
        [],
    )
    .unwrap();
    files(
        &home,
        &places.sessions_dir,
        &places.traces_dir,
        &repo_a,
        A1,
        "ja1",
        "conv-a1",
    );
    files(
        &home,
        &places.sessions_dir,
        &places.traces_dir,
        &repo_a,
        A2,
        "ja2",
        "conv-a2",
    );
    files(
        &home,
        &places.sessions_dir,
        &places.traces_dir,
        &repo_b,
        B1,
        "jb1",
        "conv-b1",
    );
    // ctx sandbox rows of both repos' threads.
    let mut ctx = bot::ctx::store::Store::open(&places.ctx_db, &A2.to_string()).unwrap();
    ctx.index("label", "body text").unwrap();
    let mut ctx = bot::ctx::store::Store::open(&places.ctx_db, &B1.to_string()).unwrap();
    ctx.index("label", "body text").unwrap();
    drop(ctx);

    // A job running in a thread of the repo refuses the wipe, nothing deleted.
    let refused = forget::forget(&places, &a, A1, |c| c == A2).unwrap_err();
    assert_eq!(refused, Refused::Busy(vec![A2]));
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM goal"), 2);

    let report = forget::forget(&places, &a, A1, |_| false).unwrap();
    assert_eq!(report.threads, 2, "{report:?}");
    assert_eq!(report.thread_ids, [A1, A2], "every repo thread listed");
    assert!(report.files >= 10, "{report:?}");
    let ident_a = Keys::of(&a).identity.unwrap();
    let ident_b = Keys::of(&b).identity.unwrap();
    for (table, col) in [
        ("observations", "project"),
        ("summaries", "project"),
        ("user_prompts", "project"),
        ("sessions", "project"),
        ("memory_pending", "repo_key"),
        ("registry_repos", "repo_key"),
        ("registry_turns", "repo_key"),
        ("goal", "repo_key"),
        ("goal_items", "repo_key"),
        ("goal_history", "repo_key"),
        ("gates", "repo_key"),
        ("leases", "repo_key"),
        ("preferences", "repo_key"),
    ] {
        let q = |key: &str| {
            count(
                &conn,
                &format!("SELECT COUNT(*) FROM {table} WHERE {col} = '{key}'"),
            )
        };
        assert_eq!(q(&ident_a), 0, "{table} still holds repo A");
        assert!(q(&ident_b) > 0, "{table} lost repo B");
    }
    let chan = |table: &str, col: &str, cid: u64| {
        count(
            &conn,
            &format!("SELECT COUNT(*) FROM {table} WHERE {col} = {cid}"),
        )
    };
    for (table, col) in [
        ("experience", "channel"),
        ("transcript", "channel_id"),
        ("tree_snapshot", "channel_id"),
    ] {
        assert_eq!(
            chan(table, col, A1) + chan(table, col, A2),
            0,
            "{table} still holds A's threads"
        );
        assert_eq!(chan(table, col, B1), 1, "{table} lost B's thread");
    }
    assert_eq!(
        chan("preferences", "channel_id", A2),
        0,
        "thread preference of A2"
    );
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM verify_green"), 1);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM carryover_mute"), 1);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM kanban_boards"), 1);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM kanban_cards"), 1);
    // FTS rows follow the deleted observations through the triggers.
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH 'secret'"
        ),
        2,
        "only repo B's two observations stay searchable"
    );
    // Kept: the global user memory and the cost ledger.
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM user_memory"), 1);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM turn_usage"), 3);

    // Files: session state of A's threads gone, their binding kept; B untouched.
    for cid in [A1, A2] {
        let dir = places.sessions_dir.join(cid.to_string());
        assert!(
            dir.join("pending_repo.txt").exists(),
            "the thread stays bound"
        );
        assert!(dir.join("backend.txt").exists());
        for gone in [
            "claude_session_id.txt",
            "agy_conversation_id.txt",
            "main.json",
            "agents",
        ] {
            assert!(!dir.join(gone).exists(), "{cid}/{gone}");
        }
        assert!(
            !home
                .join(".claude-2/projects")
                .join(format!("C--data-sessions-{cid}"))
                .exists()
        );
    }
    let g = home.join(".gemini/antigravity-cli");
    assert!(!g.join("brain/conv-a1").exists() && !g.join("conversations/conv-a2.db").exists());
    assert!(g.join("brain/conv-b1").exists() && g.join("conversations/conv-b1.db").exists());
    assert!(!places.traces_dir.join("job_ja1.jsonl").exists());
    assert!(places.traces_dir.join("job_jb1.jsonl").exists());
    assert!(!repo_a.join(".git/saengharness-codegraph.db").exists());
    assert!(
        repo_a.join("AGENTS.md").exists(),
        "the repo's own files stay"
    );
    assert!(repo_b.join(".git/saengharness-codegraph.db").exists());
    assert!(
        places
            .sessions_dir
            .join(B1.to_string())
            .join("main.json")
            .exists()
    );
    let ctx = Connection::open(&places.ctx_db).unwrap();
    assert_eq!(
        count(&ctx, "SELECT COUNT(*) FROM sources WHERE session = '1002'"),
        0
    );
    assert_eq!(
        count(&ctx, "SELECT COUNT(*) FROM sources WHERE session = '2001'"),
        1
    );

    let text = forget::report_text(&a, &report);
    assert!(text.contains(&a), "{text}");
    // A second run finds nothing left.
    let again = forget::forget(&places, &a, A1, |_| false).unwrap();
    assert_eq!((again.total_rows(), again.files), (0, 0), "{again:?}");
}

#[test]
fn thread_only_forget_keeps_other_threads_and_repo_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, data) = (tmp.path().join("home"), tmp.path().join("data"));
    let repo = tmp.path().join("repo-a");
    let db = data.join("bot.db");
    let places = Places::under(&data, &db, &data.join("ctx.db"), &home);
    let conn = common::store::open(&db, &[memory::MIGRATIONS, bot::MIGRATIONS]).unwrap();
    let a = repo.to_string_lossy().into_owned();
    seed(&conn, &a, A1, "ja1");
    seed(&conn, &a, A2, "ja2");
    for (cid, job, conv) in [(A1, "ja1", "conv-a1"), (A2, "ja2", "conv-a2")] {
        files(
            &home,
            &places.sessions_dir,
            &places.traces_dir,
            &repo,
            cid,
            job,
            conv,
        );
    }
    // A busy sibling does not refuse the thread-only wipe, but refuses the whole-repo one.
    assert_eq!(
        forget::forget(&places, &a, A1, |c| c == A2).unwrap_err(),
        Refused::Busy(vec![A2])
    );
    assert_eq!(
        forget::forget_thread(&places, &a, A1, |c| c == A1).unwrap_err(),
        Refused::Busy(vec![A1])
    );
    let report = forget::forget_thread(&places, &a, A1, |c| c == A2).unwrap();
    assert_eq!(report.threads, 1, "{report:?}");
    let n = |sql: String| count(&conn, &sql);
    for (table, col) in [
        ("experience", "channel"),
        ("registry_turns", "channel_id"),
        ("transcript", "channel_id"),
        ("tree_snapshot", "channel_id"),
    ] {
        assert_eq!(
            n(format!("SELECT COUNT(*) FROM {table} WHERE {col} = {A1}")),
            0,
            "{table} A1"
        );
        assert_eq!(
            n(format!("SELECT COUNT(*) FROM {table} WHERE {col} = {A2}")),
            1,
            "{table} A2"
        );
    }
    assert_eq!(
        n(format!(
            "SELECT COUNT(*) FROM preferences WHERE scope_kind = 'thread' AND channel_id = {A1}"
        )),
        0
    );
    assert_eq!(
        n(format!(
            "SELECT COUNT(*) FROM preferences WHERE scope_kind = 'thread' AND channel_id = {A2}"
        )),
        1
    );
    // Memory rows of A1's session prefix go; A2's and the curated manual session stay.
    assert_eq!(n("SELECT COUNT(*) FROM sessions".into()), 1);
    assert_eq!(n("SELECT COUNT(*) FROM summaries".into()), 1);
    assert_eq!(n("SELECT COUNT(*) FROM observations".into()), 3);
    // Repo-keyed state stays.
    for table in [
        "goal",
        "goal_items",
        "gates",
        "leases",
        "registry_repos",
        "memory_pending",
        "verify_green",
        "carryover_mute",
        "kanban_boards",
        "kanban_cards",
    ] {
        assert!(
            n(format!("SELECT COUNT(*) FROM {table}")) > 0,
            "{table} lost"
        );
    }
    assert_eq!(
        n("SELECT COUNT(*) FROM preferences WHERE scope_kind = 'repo'".into()),
        2
    );
    // Files: A1 session state gone, A2 and the codegraph db stay.
    let s = &places.sessions_dir;
    assert!(!s.join(A1.to_string()).join("main.json").exists());
    assert!(s.join(A2.to_string()).join("main.json").exists());
    assert!(!places.traces_dir.join("job_ja1.jsonl").exists());
    assert!(places.traces_dir.join("job_ja2.jsonl").exists());
    assert!(repo.join(".git/saengharness-codegraph.db").exists());
    let text = forget::thread_report_text(&report);
    assert!(text.contains("thread") && !text.contains(&a), "{text}");
}

#[test]
fn settings_files_stay_and_session_files_go() {
    for keep in [
        "pending_repo.txt",
        "backend.txt",
        "model.txt",
        "profile.txt",
        ".gitignore",
    ] {
        assert!(forget::is_setting(keep), "{keep}");
    }
    for gone in [
        "claude_session_id.txt",
        "agy_conversation_id.txt",
        "agy_subagent_conversation_id.txt",
        "compact_context.txt",
        "main.json",
        "claude_rollover.json",
    ] {
        assert!(!forget::is_setting(gone), "{gone}");
    }
}

#[test]
fn refusals_name_the_busy_threads_or_the_error() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let busy = forget::refused_text(&Refused::Busy(vec![7, 8]));
    assert!(
        busy.contains("<#7>, <#8>") && busy.contains("!kill"),
        "{busy}"
    );
    let store = forget::refused_text(&Refused::Store("disk".into()));
    assert!(
        store.contains("nothing deleted") && store.contains("disk"),
        "{store}"
    );
}

fn one_db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("t.db"), &[memory::MIGRATIONS]).unwrap();
    (dir, conn)
}

fn obs(conn: &Connection, project: &str, title: &str, hash: &str) -> i64 {
    conn.execute(
        "INSERT INTO observations (memory_session_id, project, type, title, narrative, content_hash, created_at, created_at_epoch) VALUES ('s', ?1, 'note', ?2, 'zebrafish narrative', ?3, 't', 1)",
        rusqlite::params![project, title, hash],
    )
    .unwrap();
    conn.last_insert_rowid()
}

#[test]
fn forget_one_deletes_row_files_fts_and_nulls_tool_uses() {
    let (_d, mut conn) = one_db();
    let id = obs(&conn, "p1", "quokka title", "h1");
    conn.execute(
        "INSERT INTO obs_files (observation_id, kind, path) VALUES (?1, 'read', 'a.rs')",
        [id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tool_uses (tool_use_id, content_session_id, memory_session_id, project, tool_name, tool_input, tool_response, observation_id, created_at, created_at_epoch) VALUES ('tu1', 's', 's', 'p1', 'x', '{}', '{}', ?1, 't', 1)",
        [id],
    )
    .unwrap();
    let fts = "SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH 'zebrafish'";
    assert_eq!(count(&conn, fts), 1);
    let out = forget::forget_observation(&mut conn, Some("p1"), id).unwrap();
    assert_eq!(out, forget::ForgetOne::Deleted("quokka title".into()));
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM observations"), 0);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM obs_files"), 0);
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM tool_uses WHERE observation_id IS NULL"
        ),
        1
    );
    assert_eq!(count(&conn, fts), 0);
}

#[test]
fn forget_one_refuses_other_project_unbound_and_missing() {
    let (_d, mut conn) = one_db();
    let id = obs(&conn, "p2", "kept", "h2");
    assert_eq!(
        forget::forget_observation(&mut conn, Some("p1"), id).unwrap(),
        forget::ForgetOne::NotFound
    );
    assert_eq!(
        forget::forget_observation(&mut conn, None, id).unwrap(),
        forget::ForgetOne::NoRepo
    );
    assert_eq!(
        forget::forget_observation(&mut conn, Some("p2"), id + 99).unwrap(),
        forget::ForgetOne::NotFound
    );
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM observations"), 1);
}
