//! Live smoke S8.3 (docs/smoke-checks.md, docs/kanban.md): the real memory-API server with the
//! kanban routes (`memory_api::start_with` + `kanban_api::routes`, the boot wiring) on
//! `SAENGHARNESS_LOUNGE_PORT` 8766 (an OS-picked port when busy). Over HTTP: GET `/kanban` serves
//! the page without the secret; `/api/kanban` refuses no secret (401) and a non-JSON write
//! (415); a board on a real `git init` repo and a card round-trip (create, list, Review, Done,
//! delete); Done runs the runner's `card_done`, which records `commit_status` from real git
//! (`Committed`: clean tree, no upstream). Then `!kanban status` from the runner is posted to
//! the Discord test channel in chunks, read back and deleted.
//!
//! S11.76 (`live_host_runs_a_card_through_a_real_thread_and_a_real_repo`): the runner over the
//! real `LiveHost` (Discord test channel, real `SessionStore`, real `git` in a temp repo). One
//! tick opens a real thread, binds it, announces and posts; the job manager is a stand-in that
//! edits the repo and answers at once; the watcher moves the card to Review with the real
//! `git diff HEAD --stat`; the thread is read back, then thread and announcements are deleted.
//! S8.38 reruns it after ROADMAP §5.3: thread, bind, start, kill and await now go through
//! `card_job`, and `!kanban off/on` round-trips through the shared `loop_switch` table.
//!
//! Unverified: the real job consumer behind `start_watched` and the dispatcher arm in a real
//! client; covered by `crates/bot/tests/kanban_runner.rs` and `kanban_host.rs`.
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_kanban:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bot::dispatch::Job;
use bot::dispatch::commands::JobControl;
use bot::kanban::{self, Kanban};
use bot::kanban_api::{Hooks, KanbanApi};
use bot::kanban_runner::{Host, HostFut, LiveHost, Runner};
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{DISCORD_CHUNK_SIZE, Message, MessageRef, Out, Twilight, chunk_text};
use bot::session::SessionStore;
use common::config;
use common::redact::SharedRedactor;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const SECRET: &str = "smoke-s8-3-secret";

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
    let channel = Id::new(
        channel
            .trim()
            .parse()
            .expect("test channel id is not a number"),
    );
    (token, channel)
}

/// Real git and real Discord announces; no jobs or threads (those need the job consumer).
struct SmokeHost {
    out: Out,
    channel: Id<ChannelMarker>,
}

impl Host for SmokeHost {
    fn announce<'a>(&'a self, line: &'a str) -> HostFut<'a, ()> {
        Box::pin(async move {
            let message = Message {
                content: line.to_owned(),
                ..Message::default()
            };
            if let Ok(id) = self.out.send(self.channel, &message).await {
                let _ = self
                    .out
                    .delete(MessageRef {
                        channel: self.channel,
                        message: id,
                    })
                    .await;
            }
        })
    }
    fn post<'a>(&'a self, _thread: i64, _text: &'a str) -> HostFut<'a, ()> {
        Box::pin(async {})
    }
    fn thread_open(&self, _thread: i64) -> HostFut<'_, bool> {
        Box::pin(async { false })
    }
    fn create_thread<'a>(&'a self, _name: &'a str) -> HostFut<'a, Option<i64>> {
        Box::pin(async { None })
    }
    fn bind_thread(&self, _: i64, _: &str, _: &str, _: Option<&str>, _: Option<&str>) {}
    fn start_job(
        &self,
        _thread: i64,
        _prompt: String,
        _new_thread: bool,
    ) -> Option<(String, oneshot::Receiver<(bool, String)>)> {
        None
    }
    fn kill_job(&self, _job_id: &str) {}
    fn git(&self, repo: &str, args: &[&str]) -> Option<String> {
        bot::verify_gate::git(repo, args).map(|o| o.trim().to_owned())
    }
    fn guild(&self) -> Option<u64> {
        None
    }
}

/// 8766 when free, else 0 (OS-picked): the owner's running bot holds 8766, and a
/// set-but-busy port fails the boot bind (`memory_api::bind_listener`). Both addresses are
/// probed: Windows lets `127.0.0.1:N` bind beside another process's `0.0.0.0:N` and vice versa.
fn lounge_port() -> u16 {
    use std::net::{Ipv4Addr, TcpListener};
    let free = |ip: Ipv4Addr| TcpListener::bind((ip, 8766)).is_ok();
    if free(Ipv4Addr::LOCALHOST) && free(Ipv4Addr::UNSPECIFIED) {
        8766
    } else {
        0
    }
}

#[test]
#[ignore = "live: real HTTP server, git and the Discord test channel; run with --ignored"]
fn kanban_page_api_round_trip_and_status_reply() {
    let started = Instant::now();
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .expect("git on PATH");
    assert!(init.success(), "git init failed");
    let file = tmp.path().join("config.toml");
    std::fs::write(
        &file,
        format!("SAENGHARNESS_LOUNGE_PORT = {}\n", lounge_port()),
    )
    .unwrap();
    let settings = config::load(&file, |_| None).unwrap();
    let db = tmp.path().join("bot.db");
    let store = Arc::new(Kanban::open(&db).expect("kanban store"));
    let mut config = kanban::Config::from_settings(&settings);
    config.api_secret = SECRET.to_owned();

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let hooks: Arc<OnceLock<Arc<dyn Hooks>>> = Arc::default();
        let port_slot = Arc::new(OnceLock::<u16>::new());
        let server = bot::memory_api::start_with(&settings, &db, |port| {
            let _ = port_slot.set(port);
            bot::kanban_api::routes(Arc::new(KanbanApi {
                store: store.clone(),
                config: config.clone(),
                port,
                data_dir: tmp.path().to_path_buf(),
                models: Arc::default(),
                hooks: hooks.clone(),
            }))
        })
        .expect("memory API bound")
        .expect("memory API started");
        tokio::spawn(server);
        let port = *port_slot.get().unwrap();
        println!("server on port {port}");
        let host = Arc::new(SmokeHost {
            out: out.clone(),
            channel,
        });
        let runner = Runner::new(
            store.clone(),
            config.clone(),
            port,
            tmp.path().to_path_buf(),
            "claude".into(),
            host,
        );
        let _ = hooks.set(runner.clone());

        let base = format!("http://127.0.0.1:{port}");
        let http = reqwest::Client::new();
        let call = |method: reqwest::Method, path: &str, body: Option<Value>| {
            let mut request = http
                .request(method.clone(), format!("{base}{path}"))
                .header("X-Api-Secret", SECRET);
            // Like the page: every write carries the JSON type, a DELETE included.
            if method != reqwest::Method::GET {
                request = request.header("Content-Type", "application/json");
            }
            if let Some(body) = body {
                request = request.body(body.to_string());
            }
            async move {
                let response = request.send().await.expect("request");
                let status = response.status().as_u16();
                let text = response.text().await.expect("body");
                (status, serde_json::from_str::<Value>(&text).unwrap_or(Value::Null))
            }
        };

        let page = http.get(format!("{base}/kanban")).send().await.unwrap();
        assert_eq!(page.status().as_u16(), 200, "page needs no secret");
        let html = page.text().await.unwrap();
        assert!(html.contains("/api/kanban/"));
        assert!(html.contains("id=\"panel\""), "page has the card side panel");
        let bare = http
            .get(format!("{base}/api/kanban/boards"))
            .send()
            .await
            .unwrap();
        assert_eq!(bare.status().as_u16(), 401);
        let form = http
            .post(format!("{base}/api/kanban/boards"))
            .header("X-Api-Secret", SECRET)
            .header("Content-Type", "text/plain")
            .body("x")
            .send()
            .await
            .unwrap();
        assert_eq!(form.status().as_u16(), 415);

        let repo_text = repo.to_string_lossy().into_owned();
        let (status, board) = call(
            reqwest::Method::POST,
            "/api/kanban/boards",
            Some(json!({"repo_path": repo_text, "name": "smoke"})),
        )
        .await;
        assert_eq!(status, 201, "{board}");
        let board_id = board["id"].as_i64().unwrap();
        let (status, card) = call(
            reqwest::Method::POST,
            "/api/kanban/cards",
            Some(json!({"board_id": board_id, "title": "smoke card", "description": "S8.3 round trip", "commit_policy": "none"})),
        )
        .await;
        assert_eq!(status, 201, "{card}");
        let card_id = card["id"].as_i64().unwrap();
        let (_, cards) = call(
            reqwest::Method::GET,
            &format!("/api/kanban/cards?board_id={board_id}"),
            None,
        )
        .await;
        assert!(
            cards
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["id"] == card_id && c["status"] == "To Do"),
            "{cards}"
        );
        for target in ["Review", "Done"] {
            let (status, moved) = call(
                reqwest::Method::POST,
                &format!("/api/kanban/cards/{card_id}/status"),
                Some(json!({"status": target})),
            )
            .await;
            assert_eq!((status, moved["status"].as_str()), (200, Some(target)));
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        let commit = loop {
            let card = store.get_card(card_id).unwrap().unwrap();
            if let Some(commit) = card.commit_status {
                break commit;
            }
            assert!(Instant::now() < deadline, "commit_status never recorded");
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert_eq!(commit, "Committed");

        let reply = runner.command("!kanban status").await;
        assert!(reply.contains("smoke ("), "{reply}");
        assert!(reply.contains("Done 1"), "{reply}");
        let client = twilight_http::Client::new(token);
        for chunk in chunk_text(&reply, DISCORD_CHUNK_SIZE) {
            let id = out
                .send(
                    channel,
                    &Message {
                        content: chunk.clone(),
                        ..Message::default()
                    },
                )
                .await
                .expect("post the reply");
            let read = client
                .message(channel, id)
                .await
                .expect("read back")
                .model()
                .await
                .expect("decode");
            assert_eq!(read.content, chunk);
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete the reply");
        }

        let (status, _) = call(
            reqwest::Method::DELETE,
            &format!("/api/kanban/cards/{card_id}"),
            None,
        )
        .await;
        assert_eq!(status, 204);
        assert!(store.get_card(card_id).unwrap().is_none());
        println!(
            "ok: page, 401, 415, card round trip, commit_status {commit}, status reply posted ({:.1}s)",
            started.elapsed().as_secs_f64()
        );
    });
}
/// Stand-in job manager: the "backend" edits the repo of the card and answers at once.
struct EditingJobs {
    repo: std::path::PathBuf,
    started: std::sync::Mutex<Vec<(u64, bool)>>,
}

impl JobControl for EditingJobs {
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
    fn backend(&self, _: u64) -> String {
        "claude".into()
    }
    fn set_backend(&self, _: u64, _: &str) -> bool {
        true
    }
    fn display_name(&self, backend: &str) -> String {
        backend.into()
    }
    fn clear_reset(&self, _: u64) {}
    fn repo(&self, _: u64) -> Option<String> {
        None
    }
    fn mute_carryover(&self, _: &str) -> bool {
        true
    }
    fn start_watched(&self, job: Job) -> Option<(String, oneshot::Receiver<(bool, String)>)> {
        self.started
            .lock()
            .unwrap()
            .push((job.channel.get(), job.new_thread));
        std::fs::write(self.repo.join("card.txt"), "edited by the job\n").unwrap();
        let (tx, rx) = oneshot::channel();
        tx.send((false, "done".into())).unwrap();
        Some(("smoke-job-1".into(), rx))
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git on PATH");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

#[test]
#[ignore = "live: a real Discord thread in the test channel, real git; run with --ignored"]
fn live_host_runs_a_card_through_a_real_thread_and_a_real_repo() {
    let started = Instant::now();
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("card.txt"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "-c",
            "user.name=smoke",
            "-c",
            "user.email=smoke@example.invalid",
            "commit",
            "-q",
            "-m",
            "base",
        ],
    );
    let store = Arc::new(Kanban::open(&tmp.path().join("bot.db")).expect("kanban store"));
    let board = store
        .create_board(
            &repo.to_string_lossy(),
            "smoke-host",
            json!({"backend": "claude", "effort": "high"})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let card = store
        .create_card(
            board.id,
            "S11.76 live host card",
            "edit card.txt",
            json!({"commit_policy": "none"}).as_object().unwrap(),
        )
        .unwrap();
    let db = common::store::open(&tmp.path().join("sessions.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db));
    let jobs = Arc::new(EditingJobs {
        repo: repo.clone(),
        started: Default::default(),
    });

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let host = Arc::new(LiveHost {
            out: out.clone(),
            main: Some(channel),
            sessions: sessions.clone(),
            jobs: jobs.clone(),
            procs: Arc::new(JobProcs::default()),
            guild: OnceLock::new(),
        });
        let runner = Runner::new(
            store.clone(),
            kanban::Config {
                start_delay_s: 0.0,
                ..kanban::Config::default()
            },
            8766,
            tmp.path().to_path_buf(),
            "claude".into(),
            host.clone(),
        );
        host.ready().await;
        let guild = host.guild();
        assert!(guild.is_some(), "the test channel has a guild");

        assert_eq!(
            runner.tick(kanban::now()).await,
            format!("started card #{}", card.id)
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let review = loop {
            let now = store.get_card(card.id).unwrap().unwrap();
            if now.status == kanban::STATUS_REVIEW {
                break now;
            }
            assert!(Instant::now() < deadline, "card never reached Review");
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let thread = review.thread_id.expect("thread bound to the card");
        let cid = thread as u64;
        assert_eq!(sessions.get_backend(cid), "claude");
        assert_eq!(
            sessions.load_pending_repo(cid).as_deref(),
            Some(board.repo_path.as_str()),
            "the board's normalised repo"
        );
        assert_eq!(sessions.get_effort(cid), Some("high"));
        assert_eq!(*jobs.started.lock().unwrap(), vec![(cid, true)]);
        // S8.38: the loop switch lives in `card_job`'s `loop_switch` table now.
        runner.command("!kanban off").await;
        assert!(!store.loop_enabled(), "`!kanban off` stored");
        runner.command("!kanban on").await;
        assert!(store.loop_enabled(), "`!kanban on` stored");

        let client = twilight_http::Client::new(token.clone());
        let thread_id = Id::new(cid);
        // The status moves first; the Review post follows it by a Discord round trip.
        let read_deadline = Instant::now() + Duration::from_secs(20);
        let posted: Vec<String> = loop {
            let posted: Vec<String> = client
                .channel_messages(thread_id)
                .limit(20)
                .await
                .expect("read thread")
                .models()
                .await
                .expect("decode thread")
                .into_iter()
                .map(|m| m.content)
                .collect();
            if posted.iter().any(|t| t.contains("→ Review")) || Instant::now() > read_deadline {
                break posted;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        };
        assert!(
            posted
                .iter()
                .any(|t| t.contains("→ In Progress (job `smoke-job-1`)")),
            "{posted:?}"
        );
        assert!(
            posted
                .iter()
                .any(|t| t.contains("→ Review") && t.contains("card.txt")),
            "the real diff stat names the file: {posted:?}"
        );
        let main_posts = client
            .channel_messages(channel)
            .limit(40)
            .await
            .expect("read main")
            .models()
            .await
            .expect("decode main");
        let mine = format!("KB-{} «S11.76 live host card»", card.id);
        // Only this run's: an earlier aborted run may have left its own behind (same KB-1). Keyed
        // on this run's thread id, not the clock: the host clock ran 8 s ahead of Discord's
        // (2026-11-23), so a `timestamp >= start` filter dropped this run's own announces.
        let this_thread = format!("/{cid}");
        let announces: Vec<_> = main_posts
            .iter()
            .filter(|m| m.content.contains(&mine) && m.content.contains(&this_thread))
            .collect();
        assert!(
            announces.iter().any(|m| m.content.contains("→ Review")),
            "{main_posts:?}"
        );
        let link = format!("https://discord.com/channels/{}/{cid}", guild.unwrap());
        assert!(
            announces.iter().all(|m| m.content.contains(&link)),
            "{link} in {announces:?}"
        );
        // Clean up: the thread, and every announcement and header of this card in the channel.
        let header = format!("KB-{} S11.76", card.id);
        let _ = out.delete_channel(thread_id).await;
        for m in main_posts
            .iter()
            .filter(|m| m.content.contains(&mine) || m.content.contains(&header))
        {
            let _ = out
                .delete(MessageRef {
                    channel,
                    message: m.id,
                })
                .await;
        }
        println!(
            "ok: thread {thread} opened, bound, job ran, Review with real diff stat, links ok ({:.1}s)",
            started.elapsed().as_secs_f64()
        );
    });
}
