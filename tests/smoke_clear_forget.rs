//! Live smoke S11.20 (docs/smoke-checks.md, docs/progress.md#clear): `!clear` forgets the
//! thread's repo. A real git repo with an origin (identity key `git:`), a real codegraph index
//! in its `.git`, real `Goals` / `Preferences` rows through their stores, a memory observation,
//! a session dir with a Claude session id; the real `Dispatcher` + `Commands` run `!clear` in
//! the Discord test channel (as a thread), the reply is read back from Discord and deleted, and
//! every store is checked empty for the repo while the global user memory stays.
//!
//! Unverified: the owner typing in a real client; real Claude / agy transcripts under the
//! owner's home (the wipe of `~/.claude*/projects` and `~/.gemini` runs on a temp home here,
//! unit test `crates/bot/tests/forget.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! S11.112 (owner 2026-11-02): the reply is the "clearing" placeholder posted at once, then
//! edited into the final text (`edited_timestamp` set, no placeholder left).
//! S11.188 (owner 2026-11-18): `!clear` runs in a real thread opened for the smoke; it removes
//! the thread's session dir and deletes the thread (read back: Discord answers 404), and sends
//! nothing to the backend (the job queue stays empty).
//! S8.34 (owner 2026-11-20): a `!work` card row bound to that thread is forgotten with it, so the
//! next poll reads the card as new and opens a fresh thread (the reply that names the card needs
//! the thread to survive, so it is the unit test `commands::clear_in_a_work_thread_forgets_the_card`).
//! Run: `cargo test --test all smoke_clear_forget:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use bot::balance::Balance;
use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::profile::{BootDefaults, ProfileStore};
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp};
use bot::dispatch::commands::{Commands, JobControl};
use bot::dispatch::{Dispatcher, Incoming, Input};
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{LiveProgress, SCHEMA, Settings};
use bot::model_resolve::Models;
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::session::SessionStore;
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

fn dev_settings() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
}

fn test_channel(dev: &config::Settings) -> (String, Id<ChannelMarker>) {
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    (
        token,
        Id::new(
            channel
                .trim()
                .parse()
                .expect("test channel id is not a number"),
        ),
    )
}

/// The thread's repo from the real session store; nothing runs.
struct BoundJobs(SessionStore);

/// `!clear` never runs a work turn: the wired `Work` only needs its store to drop the row.
struct NoWorkHost;

impl bot::work::WorkHost for NoWorkHost {
    fn run(&self, _backend: &str, _prompt: &str, _channel: u64, _job: &str) -> String {
        String::new()
    }

    fn prepare_session(&self, _channel: u64) -> Result<std::path::PathBuf, String> {
        Err("smoke: no work host".into())
    }

    fn bind_thread(&self, _thread: u64, _backend: &str, _repo: &str) {}

    fn kill_job(&self, _job: &str) {}
}

impl JobControl for BoundJobs {
    fn running(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn cancel_pending(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn owner_spoke(&self, _: u64) -> bool {
        false
    }
    fn continue_on(&self, _: u64, _: u32) {}
    fn continue_take(&self, _: u64) -> bool {
        false
    }
    fn backend(&self, channel: u64) -> String {
        self.0.get_backend(channel).to_owned()
    }
    fn set_backend(&self, channel: u64, backend: &str) -> bool {
        self.0.set_backend(channel, backend)
    }
    fn display_name(&self, backend: &str) -> String {
        bot::thread_naming::label(backend).to_owned()
    }
    fn clear_reset(&self, _: u64) {}
    fn repo(&self, channel: u64) -> Option<String> {
        self.0.load_pending_repo(channel)
    }
    fn mute_carryover(&self, _: &str) -> bool {
        false
    }
}

struct NoHttp;

impl UsageHttp for NoHttp {
    fn get(&self, _: &str, _: &[(&str, String)]) -> HttpReply {
        HttpReply {
            status: 0,
            body: None,
            headers: Vec::new(),
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git on PATH")
        .success();
    assert!(ok, "git {args:?}");
}

fn count(conn: &rusqlite::Connection, sql: &str, key: &str) -> i64 {
    conn.query_row(sql, [key], |r| r.get(0)).unwrap()
}

#[test]
#[ignore = "live: real git + Discord test channel; run with --ignored"]
fn clear_forgets_the_bound_repo_and_says_so_in_discord() {
    run_clear("!clear all");
}

#[test]
#[ignore = "live: real git + Discord test channel; run with --ignored"]
fn plain_clear_wipes_only_the_thread_and_keeps_the_repo() {
    run_clear("!clear");
}

/// `!clear all` forgets the repo; plain `!clear` forgets only the bound thread.
fn run_clear(command: &str) {
    let all = command == "!clear all";
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let (data, home, repo) = (
        tmp.path().join("data"),
        tmp.path().join("home"),
        tmp.path().join("work"),
    );
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/forget-smoke.git",
        ],
    );
    std::fs::write(
        repo.join("src").join("lib.rs"),
        "pub fn hidden_symbol() {}\n",
    )
    .unwrap();
    let graph = common::codegraph::index_repo(&repo, 60, 100);
    println!("codegraph: {graph:?}");
    let graph_db = common::codegraph::db_path_for(&repo).unwrap();
    assert!(
        graph_db.exists(),
        "the real index wrote {}",
        graph_db.display()
    );

    let db_path = data.join("bot.db");
    let db = || common::store::open(&db_path, &[memory::MIGRATIONS, bot::MIGRATIONS]).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    // The Discord client's rate limiter spawns on the runtime it is built in.
    let _inside = rt.enter();
    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    // `!clear` deletes the channel it runs in: a thread of the test channel, never the channel.
    let (starter, thread) = rt.block_on(async {
        let starter = out
            .send(
                channel,
                &Message {
                    content: "smoke S11.188: !clear deletes this thread".to_owned(),
                    ..Message::default()
                },
            )
            .await
            .expect("starter message");
        let starter = MessageRef {
            channel,
            message: starter,
        };
        let thread = out
            .create_thread_from_message(starter, "[smoke] clear")
            .await
            .expect("create thread");
        (starter, thread)
    });
    let cid = thread.get();
    // S8.34: a card of the `!work` loop bound to this thread; `!clear` must drop the row.
    let work_store = Arc::new(bot::work::Store::new(
        common::store::open(&db_path, &[bot::MIGRATIONS]).unwrap(),
    ));
    work_store.upsert(
        &bot::work::azdo::WorkItem {
            id: 4201,
            rev: 1,
            title: "smoke".into(),
            state: "Active".into(),
            work_item_type: "Task".into(),
            ..Default::default()
        },
        bot::work::IMPLEMENTING,
    );
    work_store
        .update(
            4201,
            &bot::work::Patch {
                thread_id: Some(cid),
                ..Default::default()
            },
        )
        .unwrap();
    let work = bot::work::Work::new(
        bot::work::Config::from_settings(&dev),
        work_store.clone(),
        Arc::new(NoWorkHost),
        EditQueue::new(out.clone(), Timing::default()),
        None,
    );
    let sessions = SessionStore::new(&data, "claude", db());
    sessions.save_pending_repo(cid, &repo.to_string_lossy());
    let session_dir = sessions.dir(cid);
    std::fs::write(session_dir.join("claude_session_id.txt"), "sid").unwrap();
    let repo_s = repo.to_string_lossy().into_owned();
    let key = bot::memory_ui::project_of(Some(&repo_s)).expect("identity key");
    assert!(key.starts_with("git:"), "{key}");
    let goals = bot::goal::Goals::open(&db_path, bot::goal::LOOP_CAP_DEFAULT).unwrap();
    goals
        .propose(&key, "Remember this repo", &[], "", None)
        .unwrap();
    let prefs = bot::preference::Preferences::open(&db_path).unwrap();
    prefs
        .add(
            "Use tabs here",
            bot::preference::Scope::Repo {
                repo_key: key.clone(),
            },
            None,
            None,
            1,
        )
        .unwrap();
    let conn = db();
    conn.execute(
        "INSERT INTO observations (memory_session_id, project, type, title, content_hash, created_at, created_at_epoch) VALUES ('m', ?1, 'note', 'repo fact', 'h', 't', 1)",
        [&key],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO user_memory (text, created_at) VALUES ('owner fact', 1)",
        [],
    )
    .unwrap();

    let (gone, queued) = rt.block_on(async {
        let client = twilight_http::Client::new(token);
        let accounts = Arc::new(Accounts::new(
            home.clone(),
            AccountSettings::default(),
            db(),
            AccountHooks::default(),
        ));
        let live = rusqlite::Connection::open_in_memory().unwrap();
        live.execute_batch(SCHEMA).unwrap();
        let jobs = Arc::new(BoundJobs(SessionStore::new(&data, "claude", db())));
        let commands = Arc::new(Commands {
            jobs,
            procs: Arc::new(JobProcs::default()),
            accounts: accounts.clone(),
            models: Arc::new(Models {
                threads: Arc::new(sessions),
                claude: Arc::new(ProfileStore::new(
                    &data,
                    BootDefaults {
                        model: String::new(),
                        effort: String::new(),
                    },
                    accounts,
                )),
                backends: Vec::new(),
                profiles: None,
            }),
            progress: LiveProgress::new(
                live,
                Settings::default(),
                EditQueue::new(out.clone(), Timing::default()),
            ),
            limit: None,
            usage: None,
            memory: None,
            balance: Arc::new(Balance::new(
                Arc::new(NoHttp),
                String::new(),
                UsageFetcher::monotonic(),
            )),
            skills: None,
            eval: None,
            work: Some(work),
            ledger: None,
            goals: None,
            browser: Default::default(),
            bsk: None,
            forget: Some(bot::forget::Places::under(
                &data,
                &db_path,
                &data.join("ctx.db"),
                &home,
            )),
            sessions: Arc::new(SessionStore::new(&data, "claude", db())),
        });
        let (sender, mut jobs) = tokio::sync::mpsc::unbounded_channel();
        let dispatcher = Dispatcher::new(
            out.clone(),
            None,
            None,
            Box::new(|_, t| t.to_owned()),
            sender,
        )
        .with_commands(commands);
        let step = Instant::now();
        dispatcher
            .handle(Input::Message(Incoming {
                id: starter.message,
                channel: thread,
                parent: Some(channel),
                author: Id::new(42),
                own: false,
                content: command.into(),
                material: false,
                title: None,
            }))
            .await;
        let gone = match client.channel(thread).await {
            Err(error) => error.to_string(),
            Ok(_) => String::new(),
        };
        // silent-ok: best-effort cleanup of the starter message
        let _ = out.delete(starter).await;
        println!(
            "!clear: thread lookup after {} ms: {gone:?}",
            step.elapsed().as_millis()
        );
        (gone, jobs.try_recv().is_ok())
    });
    assert!(gone.contains("404"), "the thread still exists: {gone:?}");
    assert!(!queued, "!clear queued a backend job");
    assert!(
        work_store.get(4201).is_none(),
        "the work card bound to the thread was not forgotten"
    );
    assert!(!session_dir.exists(), "the session dir was removed");
    for (table, col) in [
        ("goal", "repo_key"),
        ("preferences", "repo_key"),
        ("observations", "project"),
    ] {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE {col} = ?1");
        let rows = count(&conn, &sql, &key);
        if all {
            assert_eq!(rows, 0, "{table} still holds the repo");
        } else if table != "observations" {
            assert!(rows >= 1, "plain !clear dropped {table} repo rows");
        }
    }
    assert_eq!(
        graph_db.exists(),
        !all,
        "codegraph db kept only by plain !clear"
    );
    assert!(
        repo.join("src").join("lib.rs").exists(),
        "the repo's own files stay"
    );
    let kept: i64 = conn
        .query_row("SELECT COUNT(*) FROM user_memory", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 1, "global user memory stays");
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}

/// Live S11.113 (owner 2026-11-02): the real `forget::wipe_db` on a snapshot of the installed
/// bot's `saengharness.db` (`VACUUM INTO` a temp file; the live file is only read) after the memory
/// migrations (incl. `tool_uses_observation`): the repo with the most observations is wiped in
/// one transaction under 10 s (75 s on 2026-11-02 13:13, a full `tool_uses` scan per
/// observation). No Discord. Skips when the installed db is missing.
#[test]
#[ignore = "live: reads the installed bot db (snapshot); run with --ignored"]
fn wipe_db_on_a_snapshot_of_the_real_db_holds_the_lock_briefly() {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let live = Path::new(&local)
        .join("Saengharness")
        .join("saengharness.db");
    if !live.exists() {
        println!("S11.113 skipped: no {}", live.display());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("saengharness.db");
    let source =
        rusqlite::Connection::open_with_flags(&live, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    source
        .execute("VACUUM INTO ?1", [copy.to_string_lossy()])
        .unwrap();
    drop(source);
    let mut conn =
        common::store::open(&copy, &[memory::MIGRATIONS, bot::MIGRATIONS]).expect("migrate");
    let (project, rows): (String, i64) = conn
        .query_row(
            "SELECT project, COUNT(*) FROM observations GROUP BY project ORDER BY 2 DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let keys = bot::forget::Keys {
        identity: Some(project.clone()),
        paths: Vec::new(),
    };
    let started = Instant::now();
    let (wiped, _jobs) = bot::forget::wipe_db(&mut conn, &keys, &[1]).expect("wipe");
    let took = started.elapsed();
    let total: usize = wiped.iter().map(|(_, n)| n).sum();
    println!("S11.113 {project}: {rows} observations, {total} rows wiped in {took:?}: {wiped:?}");
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM observations WHERE project = ?1",
            [&project],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    assert!(took.as_secs() < 10, "wipe held the write lock {took:?}");
}
