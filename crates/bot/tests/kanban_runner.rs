//! Kanban runner against a fake host (no Discord, no backend); doc `docs/kanban.md`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::kanban::{self, Board, Card, Config, Kanban};
use bot::kanban_api::Hooks;
use bot::kanban_runner::{self, Host, HostFut, Runner};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

/// `(thread, backend, repo, model, effort)` of one `bind_thread`.
type Bind = (i64, String, String, Option<String>, Option<String>);
/// `(git args, output)` pairs and the expected status.
type Case<'a> = (&'a [(&'a str, Option<&'a str>)], Option<&'a str>);

#[derive(Default)]
struct Log {
    announced: Vec<String>,
    posted: Vec<(i64, String)>,
    created: Vec<String>,
    binds: Vec<Bind>,
    jobs: Vec<(i64, String, bool)>,
    senders: Vec<oneshot::Sender<(bool, String)>>,
    killed: Vec<String>,
}

#[derive(Default)]
struct FakeHost {
    log: Mutex<Log>,
    open: HashSet<i64>,
    next_thread: Option<i64>,
    git: HashMap<String, Option<String>>,
    guild: Option<u64>,
    /// `start_job` refuses (the job manager is gone).
    no_job: bool,
    /// `git` panics (the blocking task dies).
    git_panics: bool,
}

impl Host for FakeHost {
    fn announce<'a>(&'a self, line: &'a str) -> HostFut<'a, ()> {
        self.log.lock().unwrap().announced.push(line.to_owned());
        Box::pin(async {})
    }
    fn post<'a>(&'a self, thread: i64, text: &'a str) -> HostFut<'a, ()> {
        self.log
            .lock()
            .unwrap()
            .posted
            .push((thread, text.to_owned()));
        Box::pin(async {})
    }
    fn thread_open(&self, thread: i64) -> HostFut<'_, bool> {
        let open = self.open.contains(&thread);
        Box::pin(async move { open })
    }
    fn create_thread<'a>(&'a self, name: &'a str) -> HostFut<'a, Option<i64>> {
        self.log.lock().unwrap().created.push(name.to_owned());
        let id = self.next_thread;
        Box::pin(async move { id })
    }
    fn bind_thread(
        &self,
        thread: i64,
        backend: &str,
        repo: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) {
        self.log.lock().unwrap().binds.push((
            thread,
            backend.to_owned(),
            repo.to_owned(),
            model.map(str::to_owned),
            effort.map(str::to_owned),
        ));
    }
    fn start_job(
        &self,
        thread: i64,
        prompt: String,
        new_thread: bool,
    ) -> Option<(String, oneshot::Receiver<(bool, String)>)> {
        if self.no_job {
            return None;
        }
        let mut log = self.log.lock().unwrap();
        log.jobs.push((thread, prompt, new_thread));
        let (tx, rx) = oneshot::channel();
        log.senders.push(tx);
        Some((format!("job{}", log.jobs.len()), rx))
    }
    fn kill_job(&self, job_id: &str) {
        self.log.lock().unwrap().killed.push(job_id.to_owned());
    }
    fn git(&self, _repo: &str, args: &[&str]) -> Option<String> {
        assert!(!self.git_panics, "git panics on cue");
        self.git
            .get(&args.join(" "))
            .cloned()
            .unwrap_or(Some(String::new()))
    }
    fn guild(&self) -> Option<u64> {
        self.guild
    }
}

struct Fixture {
    store: Arc<Kanban>,
    host: Arc<FakeHost>,
    runner: Arc<Runner>,
    board: Board,
    _dir: crate::scratch::Scratch,
}

fn config() -> Config {
    Config {
        start_delay_s: 0.0,
        ..Config::default()
    }
}

fn fixture(host: FakeHost) -> Fixture {
    // Log fields run only for an enabled event: the runner's tracing lines count as code.
    crate::fake::log_sink();
    let dir = crate::scratch::Scratch::new();
    std::fs::create_dir_all(dir.path().join("repo")).unwrap();
    let store = Arc::new(Kanban::open(&dir.path().join("bot.db")).unwrap());
    let repo = dir.path().join("repo").to_string_lossy().into_owned();
    let board = store
        .create_board(
            &repo,
            "repo",
            &map(json!({"backend": "claude", "model": "m1", "effort": "high"})),
        )
        .unwrap();
    let host = Arc::new(host);
    let runner = Runner::new(
        store.clone(),
        config(),
        8766,
        dir.path().to_path_buf(),
        "dflt".into(),
        host.clone(),
    );
    Fixture {
        _dir: dir,
        store,
        host,
        runner,
        board,
    }
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn add_card(f: &Fixture, extra: Value) -> Card {
    f.store
        .create_card(f.board.id, "t", "d", &map(extra))
        .unwrap()
}

fn plain_card(edit: impl FnOnce(&mut Card)) -> Card {
    let mut card = Card {
        id: 7,
        board_id: 1,
        title: "t".into(),
        description: "d".into(),
        status: kanban::STATUS_TODO.into(),
        priority: 2,
        commit_policy: "repo_rules".into(),
        mode: "do".into(),
        ..Card::default()
    };
    edit(&mut card);
    card
}

fn plain_board() -> Board {
    Board {
        id: 1,
        repo_path: "repo".into(),
        name: "repo".into(),
        ..Board::default()
    }
}

fn posted(f: &Fixture) -> Vec<String> {
    f.host
        .log
        .lock()
        .unwrap()
        .posted
        .iter()
        .map(|(_, text)| text.clone())
        .collect()
}

fn announced(f: &Fixture) -> Vec<String> {
    f.host.log.lock().unwrap().announced.clone()
}

#[test]
fn build_prompt_fills_placeholders_and_keeps_braces() {
    let f = fixture(FakeHost::default());
    let card = plain_card(|c| {
        c.title = "Fix {x}".into();
        c.description = "use {card_id} and {{raw}} literally".into();
    });
    let out = f
        .runner
        .build_prompt(&card, &plain_board(), kanban::STATUS_IN_PROGRESS)
        .unwrap();
    assert!(out.contains("use {card_id} and {{raw}} literally"), "{out}");
    assert!(out.contains("Fix {x}"));
    let rest = out.replace("use {card_id} and {{raw}} literally", "");
    assert!(!rest.contains("{title}") && !rest.contains("{card_id}"));
    assert!(out.contains("(none given)"));
}

#[test]
fn build_prompt_commit_and_branch_instructions() {
    let f = fixture(FakeHost::default());
    let board = plain_board();
    for (policy, text) in kanban_runner::COMMIT_INSTRUCTIONS {
        let card = plain_card(|c| c.commit_policy = policy.into());
        let out = f
            .runner
            .build_prompt(&card, &board, kanban::STATUS_IN_PROGRESS)
            .unwrap();
        assert!(out.contains(text), "{policy}");
    }
    let branch = plain_card(|c| c.branch = Some("feat/x".into()));
    let out = f
        .runner
        .build_prompt(&branch, &board, kanban::STATUS_IN_PROGRESS)
        .unwrap();
    assert!(out.contains("branch `feat/x` before changing any file"));
    let out = f
        .runner
        .build_prompt(&plain_card(|_| {}), &board, kanban::STATUS_IN_PROGRESS)
        .unwrap();
    assert!(out.contains("follow the repository rules for branch names"));
}

#[test]
fn build_prompt_reports_a_bad_override() {
    let f = fixture(FakeHost::default());
    let path = kanban::template_override(f._dir.path(), kanban::STATUS_IN_PROGRESS);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "do {nope}").unwrap();
    let err = f
        .runner
        .build_prompt(
            &plain_card(|_| {}),
            &plain_board(),
            kanban::STATUS_IN_PROGRESS,
        )
        .unwrap_err();
    assert!(err.contains("{nope}"), "{err}");
}

#[test]
fn effective_backend_precedence() {
    let f = fixture(FakeHost::default());
    let card = |backend: Option<&str>| plain_card(|c| c.backend = backend.map(str::to_owned));
    let board = |backend: Option<&str>| Board {
        backend: backend.map(str::to_owned),
        ..plain_board()
    };
    let r = &f.runner;
    assert_eq!(
        r.effective_backend(&card(Some("c")), &board(Some("b"))),
        "c"
    );
    assert_eq!(r.effective_backend(&card(None), &board(Some("b"))), "b");
    assert_eq!(r.effective_backend(&card(None), &board(None)), "dflt");
}

#[tokio::test]
async fn tick_idle_when_nothing_eligible() {
    let f = fixture(FakeHost::default());
    add_card(&f, json!({"start_at": kanban::now() + 3600.0}));
    assert_eq!(f.runner.tick(kanban::now()).await, "idle");
}

#[tokio::test]
async fn tick_starts_picked_card() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({}));
    assert_eq!(
        f.runner.tick(kanban::now()).await,
        format!("started card #{}", card.id)
    );
    assert_eq!(f.host.log.lock().unwrap().jobs.len(), 1);
}

#[tokio::test]
async fn start_card_todo_binds_thread_and_prompt() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({"start_at": 5.0}));
    assert!(f.runner.start_card(&card, kanban::now()).await);
    let prompt = f
        .runner
        .build_prompt(&card, &f.board, kanban::STATUS_IN_PROGRESS)
        .unwrap();
    assert_eq!(f.host.log.lock().unwrap().jobs, vec![(777, prompt, true)]);
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_IN_PROGRESS);
    assert_eq!(stored.last_job_id.as_deref(), Some("job1"));
    assert_eq!(stored.thread_id, Some(777));
    assert_eq!(stored.start_at, None, "start_at cleared on start");
    let posts = posted(&f);
    assert_eq!(posts.len(), 1);
    assert!(posts[0].contains("→ In Progress"));
    assert!(posts[0].contains(&f.runner.card_url(card.id)));
    assert_eq!(
        announced(&f),
        vec![format!("🗂️ KB-{} «t» → In Progress", card.id)]
    );
}

#[tokio::test]
async fn start_card_rework_reuses_thread_and_uses_rework_template() {
    let f = fixture(FakeHost {
        open: HashSet::from([555]),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({"thread_id": 555}));
    let card = f
        .store
        .set_status(card.id, kanban::STATUS_REWORK, "owner", None, kanban::now())
        .unwrap();
    assert!(f.runner.start_card(&card, kanban::now()).await);
    let rework = f
        .runner
        .build_prompt(&card, &f.board, kanban::STATUS_REWORK)
        .unwrap();
    let plain = f
        .runner
        .build_prompt(&card, &f.board, kanban::STATUS_IN_PROGRESS)
        .unwrap();
    assert_ne!(rework, plain);
    let log = f.host.log.lock().unwrap();
    assert_eq!(log.jobs, vec![(555, rework, false)]);
    assert!(log.created.is_empty() && log.binds.is_empty());
}

#[tokio::test]
async fn start_card_render_failure_blocks_before_in_progress() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        ..FakeHost::default()
    });
    let path = kanban::template_override(f._dir.path(), kanban::STATUS_IN_PROGRESS);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "broken {").unwrap();
    let card = add_card(&f, json!({}));
    assert!(!f.runner.start_card(&card, kanban::now()).await);
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_BLOCKED);
    assert!(stored.note.unwrap().starts_with("prompt template failed"));
    let events = f.store.list_events(card.id).unwrap();
    assert!(
        events
            .iter()
            .all(|e| e.to_status != kanban::STATUS_IN_PROGRESS)
    );
    let log = f.host.log.lock().unwrap();
    assert!(log.jobs.is_empty() && log.created.is_empty());
}

#[tokio::test]
async fn start_card_without_thread_blocks() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({}));
    assert!(!f.runner.start_card(&card, kanban::now()).await);
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_BLOCKED);
    assert_eq!(
        stored.note.as_deref(),
        Some("no main channel to open a thread")
    );
}

#[tokio::test]
async fn ensure_thread_binds_repo_backend_model_effort() {
    let f = fixture(FakeHost {
        next_thread: Some(901),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({}));
    assert_eq!(
        f.runner.ensure_thread(&card, &f.board).await,
        Some((901, true))
    );
    let log = f.host.log.lock().unwrap();
    assert_eq!(
        log.binds,
        vec![(
            901,
            "claude".into(),
            f.board.repo_path.clone(),
            Some("m1".into()),
            Some("high".into())
        )]
    );
    assert!(log.created[0].contains(&format!("KB-{} t", card.id)));
    drop(log);
    assert_eq!(
        f.store.get_card(card.id).unwrap().unwrap().thread_id,
        Some(901)
    );
}

#[tokio::test]
async fn finish_card_sends_done_prompt() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({"thread_id": 777, "commit_policy": "commit"}));
    let card = f
        .store
        .set_status(card.id, kanban::STATUS_REVIEW, "bot", None, kanban::now())
        .unwrap();
    assert_eq!(f.runner.finish_card(&card).await.as_deref(), Some("job1"));
    let done = f
        .runner
        .build_prompt(&card, &f.board, kanban::STATUS_DONE)
        .unwrap();
    assert_eq!(f.host.log.lock().unwrap().jobs, vec![(777, done, false)]);
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.last_job_id.as_deref(), Some("job1"));
    assert_eq!(stored.status, kanban::STATUS_REVIEW);
    assert!(announced(&f).is_empty());
    let posts = posted(&f);
    assert_eq!(posts.len(), 1);
    assert!(posts[0].contains("→ Done"));
}

#[tokio::test]
async fn finish_card_policy_none_records_commit_status() {
    let f = fixture(FakeHost {
        git: HashMap::from([("status --porcelain".into(), Some(" M a.txt".into()))]),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({"thread_id": 777, "commit_policy": "none"}));
    assert_eq!(f.runner.finish_card(&card).await, None);
    assert!(f.host.log.lock().unwrap().jobs.is_empty());
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.commit_status.as_deref(), Some("Uncommitted"));
    assert_eq!(
        posted(&f),
        vec![format!("🗂️ card #{} commit status: Uncommitted", card.id)]
    );
}

#[tokio::test]
async fn finish_card_without_thread_records_commit_status_only() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({}));
    assert_eq!(f.runner.finish_card(&card).await, None);
    assert!(f.host.log.lock().unwrap().jobs.is_empty());
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.commit_status.as_deref(), Some("Committed"));
    assert!(posted(&f).is_empty());
}

#[test]
fn commit_status_from_git_state() {
    let upstream = "rev-parse --abbrev-ref --symbolic-full-name @{u}";
    let ahead = "rev-list --count @{u}..HEAD";
    let cases: [Case; 5] = [
        (
            &[("status --porcelain", Some(" M a.txt"))],
            Some("Uncommitted"),
        ),
        (
            &[("status --porcelain", Some("")), (upstream, None)],
            Some("Committed"),
        ),
        (
            &[
                ("status --porcelain", Some("")),
                (upstream, Some("origin/main")),
                (ahead, Some("2")),
            ],
            Some("Committed"),
        ),
        (
            &[
                ("status --porcelain", Some("")),
                (upstream, Some("origin/main")),
                (ahead, Some("0")),
            ],
            Some("Pushed"),
        ),
        // Not a repo / git missing: unknown, never a guessed "Committed".
        (&[("status --porcelain", None)], None),
    ];
    for (answers, expected) in cases {
        let git = |args: &[&str]| {
            answers
                .iter()
                .find(|(key, _)| *key == args.join(" "))
                .map(|(_, value)| value.map(str::to_owned))
                .unwrap_or(Some(String::new()))
        };
        assert_eq!(kanban_runner::commit_status(git), expected, "{answers:?}");
    }
}

#[tokio::test]
async fn watch_finish_records_and_posts() {
    let f = fixture(FakeHost {
        git: HashMap::from([
            (
                "rev-parse --abbrev-ref --symbolic-full-name @{u}".into(),
                Some("origin/main".into()),
            ),
            ("rev-list --count @{u}..HEAD".into(), Some("0".into())),
        ]),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({"thread_id": 42}));
    let (tx, rx) = oneshot::channel();
    tx.send((false, "ok".into())).unwrap();
    f.runner
        .watch_finish(
            card.id,
            "job9",
            42,
            &f.board.repo_path,
            rx,
            Duration::from_secs(60),
        )
        .await;
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.commit_status.as_deref(), Some("Pushed"));
    assert_eq!(
        posted(&f),
        vec![format!("🗂️ card #{} commit status: Pushed", card.id)]
    );
}

async fn running_card(f: &Fixture) -> Card {
    let card = add_card(f, json!({"thread_id": 42}));
    f.store
        .set_status(
            card.id,
            kanban::STATUS_IN_PROGRESS,
            "bot",
            None,
            kanban::now(),
        )
        .unwrap()
}

#[tokio::test]
async fn watch_job_done_moves_to_review() {
    let f = fixture(FakeHost {
        git: HashMap::from([(
            "diff HEAD --stat".into(),
            Some(" a.txt | 1 +\n 1 file changed".into()),
        )]),
        ..FakeHost::default()
    });
    let card = running_card(&f).await;
    let (tx, rx) = oneshot::channel();
    tx.send((false, "done".into())).unwrap();
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
        .await;
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_REVIEW);
    assert!(
        posted(&f)
            .iter()
            .any(|t| t.contains("→ Review") && t.contains("1 file changed"))
    );
}

#[tokio::test]
async fn watch_job_failed_moves_to_blocked() {
    let f = fixture(FakeHost::default());
    let card = running_card(&f).await;
    let (tx, rx) = oneshot::channel();
    tx.send((true, "boom".into())).unwrap();
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
        .await;
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_BLOCKED);
    assert_eq!(stored.note.as_deref(), Some("boom"));
    assert_eq!(
        posted(&f),
        vec![format!("❌ card #{} → Blocked: boom", card.id)]
    );
    assert_eq!(
        announced(&f),
        vec![format!("🗂️ KB-{} «t» → Blocked — boom", card.id)]
    );
}

#[tokio::test(start_paused = true)]
async fn watch_job_timeout_blocks_and_kills() {
    let f = fixture(FakeHost::default());
    let card = running_card(&f).await;
    let (_tx, rx) = oneshot::channel();
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(120))
        .await;
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_BLOCKED);
    assert_eq!(stored.note.as_deref(), Some("timed out after 2 min"));
    assert_eq!(
        posted(&f),
        vec![format!("❌ card #{} → Blocked: timed out", card.id)]
    );
    assert_eq!(f.host.log.lock().unwrap().killed, vec!["job1".to_owned()]);
    assert_eq!(
        announced(&f),
        vec![format!(
            "🗂️ KB-{} «t» → Blocked — timed out after 2 min",
            card.id
        )]
    );
}

#[tokio::test]
async fn block_orphans_marks_in_progress() {
    let f = fixture(FakeHost::default());
    let running = running_card(&f).await;
    let idle = add_card(&f, json!({}));
    assert_eq!(f.runner.block_orphans().await, vec![running.id]);
    let stored = f.store.get_card(running.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_BLOCKED);
    assert_eq!(
        stored.note.as_deref(),
        Some("bot restarted while the card was running")
    );
    assert_eq!(
        f.store.get_card(idle.id).unwrap().unwrap().status,
        kanban::STATUS_TODO
    );
    assert_eq!(announced(&f).len(), 1);
}

#[tokio::test]
async fn bad_dependency_noticed_once() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({"depends_on": 999}));
    f.runner.tick(kanban::now()).await;
    f.runner.tick(kanban::now()).await;
    let lines = announced(&f);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(&format!("KB-{}", card.id)));
    assert!(lines[0].contains("KB-999"));
}

#[test]
fn thread_url_needs_the_guild() {
    let without = fixture(FakeHost::default());
    assert_eq!(Hooks::thread_url(&*without.runner, 2), None);
    let with = fixture(FakeHost {
        guild: Some(1),
        ..FakeHost::default()
    });
    assert_eq!(
        Hooks::thread_url(&*with.runner, 2).as_deref(),
        Some("https://discord.com/channels/1/2")
    );
}

#[tokio::test]
async fn delete_hook_kills_the_job() {
    let f = fixture(FakeHost::default());
    Hooks::kill_job(&*f.runner, "job5");
    assert_eq!(f.host.log.lock().unwrap().killed, vec!["job5".to_owned()]);
}

#[tokio::test]
async fn kanban_command_off_on_persists_the_loop_switch() {
    let f = fixture(FakeHost::default());
    let off = f.runner.command("!kanban off").await;
    assert_eq!(off, "🚫 ปิด kanban loop แล้ว — เปิดใหม่ด้วย `!kanban on`");
    assert!(!f.store.loop_enabled());
    let on = f.runner.command("!kanban on").await;
    assert_eq!(on, "✅ เปิด kanban loop แล้ว");
    assert!(f.store.loop_enabled());
}

#[tokio::test]
async fn kanban_command_web_start_status_help() {
    let f = fixture(FakeHost::default());
    assert_eq!(
        f.runner.command("!kanban web").await,
        "http://127.0.0.1:8766/kanban"
    );
    let card = add_card(&f, json!({"start_at": kanban::now() + 3600.0}));
    assert_eq!(
        f.runner
            .command(&format!("!kanban start KB-{}", card.id))
            .await,
        format!("✅ KB-{} จะเริ่มรอบถัดไป", card.id)
    );
    assert!(
        f.store
            .get_card(card.id)
            .unwrap()
            .unwrap()
            .start_at
            .unwrap()
            <= kanban::now()
    );
    assert_eq!(
        f.runner.command("!kanban start 999").await,
        "❌ ไม่พบ KB-999"
    );
    assert_eq!(
        f.runner.command("!kanban start x").await,
        "❌ ใช้: `!kanban start <id>`"
    );
    let status = f.runner.command("!kanban").await;
    assert!(status.contains("repo ("), "{status}");
    assert!(status.contains("To Do 1"), "{status}");
    assert!(
        status.contains(&format!("KB-{} t — starts in 0m", card.id)),
        "{status}"
    );
    let help = f.runner.command("!kanban help").await;
    assert!(help.starts_with("**`!kanban`** — Kanban board"));
}

// ── store failures, loop and hooks ──

/// Runs `sql` on a second connection to the fixture's db (foreign keys off, as a default
/// connection): the runner's own store then fails the way a broken db would.
fn sabotage(f: &Fixture, sql: &str) {
    let conn = rusqlite::Connection::open(f._dir.path().join("bot.db")).unwrap();
    conn.execute_batch(sql).unwrap();
}

/// Polls (real time, a few ms) until `done` holds: the spawned watcher runs off the test task.
async fn settle(mut done: impl FnMut() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the spawned watcher never got there");
}

fn sender(f: &Fixture) -> oneshot::Sender<(bool, String)> {
    f.host.log.lock().unwrap().senders.pop().unwrap()
}

fn status_of(f: &Fixture, id: i64) -> String {
    f.store.get_card(id).unwrap().unwrap().status
}

#[test]
fn build_prompt_has_no_template_for_a_status_without_one() {
    let f = fixture(FakeHost::default());
    let err = f
        .runner
        .build_prompt(&plain_card(|_| {}), &plain_board(), kanban::STATUS_BACKLOG)
        .unwrap_err();
    assert_eq!(err, "no prompt template for Backlog");
}

#[tokio::test]
async fn announce_ends_with_the_thread_link_once_the_guild_is_known() {
    let f = fixture(FakeHost {
        open: HashSet::from([555]),
        guild: Some(9),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({"thread_id": 555}));
    assert!(f.runner.start_card(&card, kanban::now()).await);
    assert_eq!(
        announced(&f),
        vec![format!(
            "🗂️ KB-{} «t» → In Progress https://discord.com/channels/9/555",
            card.id
        )]
    );
}

#[tokio::test]
async fn ensure_thread_replaces_a_closed_thread_and_survives_a_failed_card_update() {
    let f = fixture(FakeHost {
        next_thread: Some(901),
        ..FakeHost::default()
    });
    let closed = add_card(&f, json!({"thread_id": 555}));
    assert_eq!(
        f.runner.ensure_thread(&closed, &f.board).await,
        Some((901, true)),
        "555 is not open"
    );
    assert_eq!(
        f.store.get_card(closed.id).unwrap().unwrap().thread_id,
        Some(901)
    );
    // A card the store does not know: the thread_id write fails, the thread is still returned.
    let ghost = plain_card(|c| {
        c.id = 9999;
        c.board_id = f.board.id;
    });
    assert_eq!(
        f.runner.ensure_thread(&ghost, &f.board).await,
        Some((901, true))
    );
    assert_eq!(f.host.log.lock().unwrap().binds.len(), 2);
}

#[tokio::test]
async fn start_card_with_a_missing_board_blocks() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({}));
    let orphan = Card {
        board_id: 999,
        ..card.clone()
    };
    assert!(!f.runner.start_card(&orphan, kanban::now()).await);
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_BLOCKED);
    assert_eq!(stored.note.as_deref(), Some("board missing"));
    assert!(f.host.log.lock().unwrap().jobs.is_empty());
}

#[tokio::test]
async fn start_card_blocks_when_the_job_cannot_start() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        no_job: true,
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({}));
    assert_eq!(
        f.runner.tick(kanban::now()).await,
        format!("blocked card #{}", card.id)
    );
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_BLOCKED);
    assert_eq!(stored.note.as_deref(), Some("job could not start"));
    assert_eq!(stored.last_job_id, None);
    assert_eq!(announced(&f).len(), 2, "In Progress, then Blocked");
    assert!(posted(&f).is_empty());
}

#[tokio::test]
async fn start_card_for_an_unknown_card_fails_without_a_job() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        ..FakeHost::default()
    });
    let ghost = plain_card(|c| {
        c.id = 9999;
        c.board_id = f.board.id;
    });
    assert!(!f.runner.start_card(&ghost, kanban::now()).await);
    let log = f.host.log.lock().unwrap();
    assert!(log.jobs.is_empty() && log.announced.is_empty());
}

#[tokio::test]
async fn the_spawned_watcher_moves_a_started_card_to_review() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({}));
    assert!(f.runner.start_card(&card, kanban::now()).await);
    sender(&f).send((false, "done".into())).unwrap();
    settle(|| status_of(&f, card.id) == kanban::STATUS_REVIEW).await;
    assert!(posted(&f).iter().any(|t| t.contains("→ Review")));
}

#[tokio::test(start_paused = true)]
async fn a_timeout_after_the_card_moved_on_only_kills_the_job() {
    let f = fixture(FakeHost::default());
    let card = running_card(&f).await;
    f.store
        .set_status(card.id, kanban::STATUS_REVIEW, "bot", None, kanban::now())
        .unwrap();
    let (_tx, rx) = oneshot::channel();
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
        .await;
    assert_eq!(f.host.log.lock().unwrap().killed, vec!["job1".to_owned()]);
    assert_eq!(status_of(&f, card.id), kanban::STATUS_REVIEW);
    assert!(posted(&f).is_empty() && announced(&f).is_empty());
}

#[tokio::test]
async fn a_result_after_the_card_moved_on_is_left_alone() {
    let f = fixture(FakeHost::default());
    let card = running_card(&f).await;
    f.store
        .set_status(card.id, kanban::STATUS_REVIEW, "bot", None, kanban::now())
        .unwrap();
    let (tx, rx) = oneshot::channel();
    tx.send((true, "boom".into())).unwrap();
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
        .await;
    assert_eq!(status_of(&f, card.id), kanban::STATUS_REVIEW);
    assert!(posted(&f).is_empty() && announced(&f).is_empty());
    assert!(f.host.log.lock().unwrap().killed.is_empty());
}

#[tokio::test]
async fn a_blank_failure_says_job_failed_and_a_long_one_is_cut() {
    let f = fixture(FakeHost::default());
    let card = running_card(&f).await;
    let (tx, rx) = oneshot::channel();
    tx.send((true, "  \n".into())).unwrap();
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
        .await;
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.note.as_deref(), Some("job failed"));

    let long = running_card(&f).await;
    let (tx, rx) = oneshot::channel();
    tx.send((true, "x".repeat(400))).unwrap();
    f.runner
        .watch_job(long.id, "job2", 42, rx, Duration::from_secs(60))
        .await;
    let stored = f.store.get_card(long.id).unwrap().unwrap();
    assert_eq!(stored.note, Some("x".repeat(300)), "reason cut at 300");
    let line = announced(&f).pop().unwrap();
    assert!(line.ends_with(&format!(" — {}", "x".repeat(120))), "{line}");
}

#[tokio::test]
async fn a_dropped_result_channel_blocks_the_card() {
    let f = fixture(FakeHost::default());
    let card = running_card(&f).await;
    let (tx, rx) = oneshot::channel::<(bool, String)>();
    drop(tx);
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
        .await;
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.status, kanban::STATUS_BLOCKED);
    assert_eq!(stored.note.as_deref(), Some("job ended without a result"));
    assert_eq!(
        posted(&f),
        vec![format!(
            "❌ card #{} → Blocked: job ended without a result",
            card.id
        )]
    );
}

#[tokio::test]
async fn a_review_that_cannot_be_saved_leaves_the_card_running() {
    let f = fixture(FakeHost::default());
    let card = running_card(&f).await;
    sabotage(&f, "DROP TABLE kanban_events");
    let (tx, rx) = oneshot::channel();
    tx.send((false, "done".into())).unwrap();
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
        .await;
    assert_eq!(status_of(&f, card.id), kanban::STATUS_IN_PROGRESS);
    assert!(posted(&f).is_empty() && announced(&f).is_empty());
}

#[tokio::test]
async fn a_review_without_a_readable_board_reports_the_diff_as_failed() {
    let f = fixture(FakeHost::default());
    let card = running_card(&f).await;
    sabotage(&f, "DROP TABLE kanban_boards");
    let (tx, rx) = oneshot::channel();
    tx.send((false, "done".into())).unwrap();
    f.runner
        .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
        .await;
    assert_eq!(status_of(&f, card.id), kanban::STATUS_REVIEW);
    assert!(posted(&f)[0].contains("(diff failed: board missing)"));
}

#[tokio::test]
async fn a_failed_git_diff_is_posted_as_diff_failed() {
    for host in [
        FakeHost {
            git: HashMap::from([("diff HEAD --stat".into(), None)]),
            ..FakeHost::default()
        },
        // The blocking git task dies: same text, no panic in the watcher.
        FakeHost {
            git_panics: true,
            ..FakeHost::default()
        },
    ] {
        let f = fixture(host);
        let card = running_card(&f).await;
        let (tx, rx) = oneshot::channel();
        tx.send((false, "done".into())).unwrap();
        f.runner
            .watch_job(card.id, "job1", 42, rx, Duration::from_secs(60))
            .await;
        assert_eq!(status_of(&f, card.id), kanban::STATUS_REVIEW);
        assert_eq!(
            posted(&f),
            vec![format!(
                "🔍 card #{} → Review\n```\n(diff failed)\n```",
                card.id
            )]
        );
    }
}

#[tokio::test]
async fn an_unknown_commit_status_is_neither_stored_nor_posted() {
    for host in [
        FakeHost {
            git: HashMap::from([("status --porcelain".into(), None)]),
            ..FakeHost::default()
        },
        FakeHost {
            git_panics: true,
            ..FakeHost::default()
        },
    ] {
        let f = fixture(host);
        let card = add_card(&f, json!({"thread_id": 42}));
        let status = f
            .runner
            .record_commit_status(card.id, &f.board.repo_path, Some(42))
            .await;
        assert_eq!(status, None);
        let stored = f.store.get_card(card.id).unwrap().unwrap();
        assert_eq!(stored.commit_status, None);
        assert!(posted(&f).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn watch_finish_kills_a_timed_out_done_job_and_still_records() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({"thread_id": 42}));
    let (_tx, rx) = oneshot::channel();
    f.runner
        .watch_finish(
            card.id,
            "job9",
            42,
            &f.board.repo_path,
            rx,
            Duration::from_secs(60),
        )
        .await;
    assert_eq!(f.host.log.lock().unwrap().killed, vec!["job9".to_owned()]);
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.commit_status.as_deref(), Some("Committed"));
    assert_eq!(posted(&f).len(), 1);
}

#[tokio::test]
async fn finish_card_needs_a_readable_board() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({"thread_id": 777, "commit_policy": "commit"}));
    let orphan = Card {
        board_id: 999,
        ..card.clone()
    };
    assert_eq!(f.runner.finish_card(&orphan).await, None, "no such board");
    sabotage(&f, "DROP TABLE kanban_boards");
    assert_eq!(f.runner.finish_card(&card).await, None, "board unreadable");
    let log = f.host.log.lock().unwrap();
    assert!(log.jobs.is_empty() && log.posted.is_empty());
}

#[tokio::test]
async fn finish_card_with_a_broken_done_template_posts_and_records_the_git_state() {
    let f = fixture(FakeHost::default());
    let path = kanban::template_override(f._dir.path(), kanban::STATUS_DONE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "commit {nope}").unwrap();
    let card = add_card(&f, json!({"thread_id": 777, "commit_policy": "commit"}));
    assert_eq!(f.runner.finish_card(&card).await, None);
    let posts = posted(&f);
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert!(posts[0].starts_with(&format!("❌ card #{} Done prompt failed:", card.id)));
    assert!(posts[1].contains("commit status"));
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!(stored.commit_status.as_deref(), Some("Committed"));
    assert!(f.host.log.lock().unwrap().jobs.is_empty());
}

#[tokio::test]
async fn finish_card_without_a_startable_job_changes_nothing() {
    let f = fixture(FakeHost {
        no_job: true,
        ..FakeHost::default()
    });
    let card = add_card(&f, json!({"thread_id": 777, "commit_policy": "commit"}));
    assert_eq!(f.runner.finish_card(&card).await, None);
    let stored = f.store.get_card(card.id).unwrap().unwrap();
    assert_eq!((stored.last_job_id, stored.commit_status), (None, None));
    assert!(posted(&f).is_empty());
}

#[tokio::test]
async fn the_spawned_finisher_records_git_state_after_the_done_job() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({"thread_id": 777, "commit_policy": "commit"}));
    assert!(f.runner.finish_card(&card).await.is_some());
    sender(&f).send((false, "pushed".into())).unwrap();
    settle(|| {
        f.store
            .get_card(card.id)
            .unwrap()
            .unwrap()
            .commit_status
            .is_some()
    })
    .await;
    assert!(posted(&f).iter().any(|t| t.contains("commit status")));
}

#[tokio::test]
async fn tick_stays_idle_while_the_store_is_unreadable() {
    let f = fixture(FakeHost::default());
    add_card(&f, json!({}));
    sabotage(&f, "DROP TABLE kanban_boards");
    assert_eq!(f.runner.tick(kanban::now()).await, "idle");
    let f = fixture(FakeHost::default());
    add_card(&f, json!({}));
    sabotage(&f, "DROP TABLE kanban_cards");
    assert_eq!(f.runner.tick(kanban::now()).await, "idle");
    assert!(f.host.log.lock().unwrap().jobs.is_empty());
}

#[tokio::test]
async fn block_orphans_skips_a_card_that_cannot_be_blocked_and_survives_a_bad_scan() {
    let f = fixture(FakeHost::default());
    let running = running_card(&f).await;
    sabotage(&f, "DROP TABLE kanban_events");
    assert!(f.runner.block_orphans().await.is_empty());
    assert_eq!(status_of(&f, running.id), kanban::STATUS_IN_PROGRESS);
    assert!(announced(&f).is_empty());
    sabotage(&f, "DROP TABLE kanban_cards");
    assert!(f.runner.block_orphans().await.is_empty());
}

#[tokio::test]
async fn status_reply_names_the_in_progress_thread_and_survives_unreadable_tables() {
    let f = fixture(FakeHost {
        guild: Some(4),
        ..FakeHost::default()
    });
    let running = running_card(&f).await;
    let status = f.runner.command("!kanban status").await;
    assert!(
        status.contains(&format!(
            "KB-{} t https://discord.com/channels/4/42",
            running.id
        )),
        "{status}"
    );
    sabotage(&f, "DROP TABLE kanban_boards");
    let status = f.runner.command("!kanban").await;
    assert!(status.starts_with("ไม่มี board\n"), "{status}");
    sabotage(&f, "DROP TABLE kanban_cards");
    let status = f.runner.command("!kanban").await;
    assert!(status.contains("To Do 0"), "{status}");
    assert!(!status.contains("KB-"), "{status}");
}

#[tokio::test]
async fn a_loop_switch_that_cannot_be_saved_is_reported() {
    let f = fixture(FakeHost::default());
    sabotage(&f, "DROP TABLE loop_switch");
    let reply = f.runner.command("!kanban off").await;
    assert!(reply.starts_with("❌ บันทึกไม่ได้: "), "{reply}");
    assert!(f.store.loop_enabled(), "an unreadable switch reads as on");
}

#[tokio::test]
async fn kanban_start_reports_a_refused_update() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({}));
    sabotage(
        &f,
        "CREATE TRIGGER no_edit BEFORE UPDATE ON kanban_cards \
         BEGIN SELECT RAISE(ABORT, 'edit refused'); END",
    );
    let reply = f
        .runner
        .command(&format!("!kanban start {}", card.id))
        .await;
    assert!(
        reply.starts_with("❌ ") && reply.contains("edit refused"),
        "{reply}"
    );
    assert_eq!(
        f.runner.command("!kanban start 12x").await,
        "❌ ใช้: `!kanban start <id>`"
    );
}

#[tokio::test]
async fn card_done_hook_finalises_on_the_runtime() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({"thread_id": 777, "commit_policy": "commit"}));
    Hooks::card_done(&*f.runner, card.clone());
    settle(|| f.host.log.lock().unwrap().jobs.len() == 1).await;
    assert_eq!(f.host.log.lock().unwrap().jobs[0].0, 777);
}

#[test]
fn card_done_hook_without_a_runtime_does_nothing() {
    let f = fixture(FakeHost::default());
    let card = add_card(&f, json!({"thread_id": 777, "commit_policy": "commit"}));
    Hooks::card_done(&*f.runner, card);
    assert!(f.host.log.lock().unwrap().jobs.is_empty());
}

#[test]
fn the_first_installed_runner_stays() {
    let first = fixture(FakeHost::default());
    let second = fixture(FakeHost::default());
    kanban_runner::install(first.runner.clone());
    kanban_runner::install(second.runner.clone());
    let installed = kanban_runner::installed().expect("a runner is installed");
    assert!(!Arc::ptr_eq(&installed, &second.runner), "second ignored");
}

#[tokio::test(start_paused = true)]
async fn run_loop_blocks_orphans_first_then_ticks_every_poll() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        ..FakeHost::default()
    });
    let orphan = running_card(&f).await;
    let todo = add_card(&f, json!({}));
    let handle = tokio::spawn(f.runner.clone().run_loop());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(status_of(&f, orphan.id), kanban::STATUS_BLOCKED);
    assert_eq!(status_of(&f, todo.id), kanban::STATUS_TODO, "no tick yet");
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(status_of(&f, todo.id), kanban::STATUS_IN_PROGRESS);
    assert_eq!(f.host.log.lock().unwrap().jobs.len(), 1);
    handle.abort();
}

#[tokio::test(start_paused = true)]
async fn run_loop_skips_ticks_while_switched_off() {
    let f = fixture(FakeHost {
        next_thread: Some(777),
        ..FakeHost::default()
    });
    let todo = add_card(&f, json!({}));
    f.runner.command("!kanban off").await;
    let handle = tokio::spawn(f.runner.clone().run_loop());
    tokio::time::sleep(Duration::from_secs(65)).await;
    assert_eq!(status_of(&f, todo.id), kanban::STATUS_TODO);
    f.runner.command("!kanban on").await;
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(status_of(&f, todo.id), kanban::STATUS_IN_PROGRESS);
    handle.abort();
}
