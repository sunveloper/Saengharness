//! Live smokes S8.1 / S8.3 (docs/smoke-checks.md, docs/daily-work.md): `!work` over the real
//! Discord out layer in the test channel. Azure DevOps is a local fake over real HTTP (never the
//! real org, so no real card is picked or written); git is a real temp clone with a bare origin.
//! - S8.1: `!work status` posts the status card; the fake sees zero requests.
//! - S8.3: `!work now` takes a `New` card end to end: state → In Progress, `feature/PBI-01-01-…`
//!   cut from `origin/main`, a scripted implementation turn, commit + push, `--no-ff` merge into
//!   `origin/main`, the commit hyperlink under Related Work, state → Code Review.
//!
//! Every message the run posted is read back (not ephemeral) and then deleted (own messages only).
//! Needs `.dev/config.toml` with `DISCORD_BOT_TOKEN` and the test channel `DISCORD_CHANNEL_ID`;
//! refuses env `DISCORD_CHANNEL_ID` (the hosting bot's). Secrets are never printed.
//! Unverified: the real Azure DevOps write (the fake records the calls) and a real backend turn.
//! Run: `cargo test -p saengharness --test all -- --ignored --exact smoke_work::<name> --nocapture`.

use crate::azdo_fake;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use azdo_fake::{Board, FakeAzdo};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight};
use bot::work::azdo::WorkItem;
use bot::work::{CODES_REVIEW, Config, Store, Work, WorkHost};
use common::config;
use common::redact::SharedRedactor;
use serde_json::json;
use twilight_model::channel::Message;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

fn dev_settings() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml missing: the owner copies it in")
}

/// The bot token and the test channel; fails fast on an empty value or the hosting bot's channel.
fn test_channel() -> (String, Id<ChannelMarker>) {
    let dev = dev_settings();
    let token = dev.str(TOKEN_KEY).trim().to_owned();
    assert!(
        !token.is_empty() && !token.eq_ignore_ascii_case("required"),
        "{TOKEN_KEY} is empty in .dev/config.toml"
    );
    let channel = dev.str(CHANNEL_KEY).trim().to_owned();
    assert!(
        !channel.is_empty() && !channel.eq_ignore_ascii_case("required"),
        "{CHANNEL_KEY} is empty in .dev/config.toml"
    );
    assert!(
        channel != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    (
        token,
        Id::new(channel.parse().expect("test channel id is not a number")),
    )
}

fn cfg(url: &str, repo: &str) -> Config {
    let map: HashMap<String, String> = [
        ("AZDO_ORG_URL", url),
        ("AZDO_PROJECT", "Proj"),
        ("AZDO_PAT", "pat"),
        ("AZDO_ITERATION_PATH", "Proj\\Sprint 1"),
        ("AZDO_REPO_PATH", repo),
        ("AZDO_REPO_NAME", "DemoProject"),
        ("AZDO_AUTO_CREATOR", "creator@example.com"),
        ("AZDO_SETTLE_SECONDS", "0"),
        ("AZDO_MAX_CARDS_PER_POLL", "1"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let dir = tempfile::tempdir().unwrap();
    let settings = config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    let mut cfg = Config::from_settings(&settings);
    cfg.azdo.retry_unit = Duration::ZERO;
    cfg
}

fn store(dir: &Path) -> Arc<Store> {
    let conn = common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    Arc::new(Store::new(conn))
}

/// Scripted backend: the implementation turn writes one new file.
struct Writer(PathBuf);

impl WorkHost for Writer {
    fn run(&self, _backend: &str, prompt: &str, _channel: u64, _job: &str) -> String {
        // ROADMAP3 M2: turn 0 is the `My Computer` instruction turn on the workspace.
        if bot::dispatch::pending_repo_path(prompt).is_some() {
            return "อ่านกฎแล้ว รอคำสั่ง".into();
        }
        assert!(
            prompt.contains("Title: PBI-01-01 Fresh title"),
            "card was not re-fetched"
        );
        // The detail triage turn (`AZDO_ASSESS_DETAILS`, on by default) asks for one line.
        if prompt.contains("Reply with exactly one line") {
            return "READY".into();
        }
        std::fs::write(self.0.join("apps/api/new.txt"), "fresh\n").unwrap();
        "done: wrote apps/api/new.txt".into()
    }
    fn prepare_session(&self, _channel: u64) -> Result<PathBuf, String> {
        Ok(self.0.clone())
    }
    fn bind_thread(&self, _thread: u64, _backend: &str, _repo: &str) {}
    fn kill_job(&self, _job: &str) {}
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git on PATH");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A clone of a bare origin with one commit on `main`.
fn repo(root: &Path) -> PathBuf {
    let origin = root.join("origin.git");
    let clone = root.join("clone");
    git(
        root,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    for (k, v) in [
        ("user.email", "t@example.com"),
        ("user.name", "t"),
        ("core.autocrlf", "false"),
    ] {
        git(&clone, &["config", k, v]);
    }
    std::fs::create_dir_all(clone.join("apps/api")).unwrap();
    std::fs::write(clone.join("apps/api/a.txt"), "one\n").unwrap();
    git(&clone, &["checkout", "-q", "-b", "main"]);
    git(&clone, &["add", "-A"]);
    git(&clone, &["commit", "-q", "-m", "init"]);
    git(&clone, &["push", "-q", "origin", "main"]);
    clone
}

/// The newest message id in the channel (the baseline for what this run posts).
async fn latest_id(
    client: &twilight_http::Client,
    channel: Id<ChannelMarker>,
) -> Option<Id<MessageMarker>> {
    let page = client
        .channel_messages(channel)
        .limit(1)
        .await
        .expect("list messages")
        .models()
        .await
        .expect("decode messages");
    page.first().map(|m| m.id)
}

/// The bot's messages posted after `since`, oldest first; each one is then deleted.
async fn read_back_and_delete(
    token: &str,
    out: &Out,
    channel: Id<ChannelMarker>,
    since: Option<Id<MessageMarker>>,
) -> Vec<Message> {
    let client = twilight_http::Client::new(token.to_owned());
    let page = match since {
        Some(id) => client.channel_messages(channel).after(id).limit(50).await,
        None => client.channel_messages(channel).limit(50).await,
    };
    let mut mine: Vec<Message> = page
        .expect("list messages")
        .models()
        .await
        .expect("decode messages")
        .into_iter()
        .filter(|m| m.author.bot)
        .collect();
    mine.sort_by_key(|m| m.id);
    for m in &mine {
        // Another smoke in this channel may have deleted the same message already (404 = gone).
        if let Err(e) = out
            .delete(MessageRef {
                channel,
                message: m.id,
            })
            .await
        {
            println!("--- delete skipped for {}: {e}", m.id);
        }
    }
    mine
}

/// The bot's messages in `channel` (a thread), oldest first; nothing is deleted here.
async fn read_channel(token: &str, channel: Id<ChannelMarker>) -> Vec<Message> {
    let client = twilight_http::Client::new(token.to_owned());
    let mut mine: Vec<Message> = client
        .channel_messages(channel)
        .limit(50)
        .await
        .expect("list thread messages")
        .models()
        .await
        .expect("decode thread messages")
        .into_iter()
        .filter(|m| m.author.bot)
        .collect();
    mine.sort_by_key(|m| m.id);
    mine
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn work_status_posts_to_the_test_channel_without_azdo() {
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let fake = FakeAzdo::start(Board::default().handler());
    let store = store(tmp.path());
    store.upsert(
        &WorkItem {
            id: 42,
            rev: 1,
            title: "Smoke card".into(),
            work_item_type: "Bug".into(),
            ..WorkItem::default()
        },
        CODES_REVIEW,
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let client = twilight_http::Client::new(token.clone());
        let since = latest_id(&client, channel).await;
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let host = Arc::new(Writer(tmp.path().to_path_buf()));
        let work = Work::new(
            cfg(&fake.url, "C:/none"),
            store,
            host,
            queue,
            Some(channel.get()),
        );
        work.handle_command(channel, "status").await;
        read_back_and_delete(&token, &out, channel, since).await
    });
    let text: Vec<&str> = posted.iter().map(|m| m.content.as_str()).collect();
    println!(
        "--- S8.1 posted {} message(s), first line {:?}",
        text.len(),
        text.first().and_then(|t| t.lines().next())
    );
    assert!(
        text.iter()
            .any(|t| t.starts_with("### 📊 Azure DevOps daily work (อัตโนมัติ)\npoll: ")),
        "{text:?}"
    );
    assert!(
        text.iter()
            .any(|t| t.contains("🔍 **#42** Smoke card [codes_review]")),
        "{text:?}"
    );
    assert!(
        fake.requests().is_empty(),
        "status must not call Azure DevOps"
    );
}

#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_auto_takes_a_card_to_code_review() {
    const CREATOR: &str = "creator@example.com";
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let fake = FakeAzdo::start(
        Board {
            assigned: vec![42],
            children: vec![42],
            items: vec![json!({
                "id": 42,
                "rev": 1,
                "fields": {
                    "System.Title": "PBI-01-01 Fresh title",
                    "System.State": "New",
                    "System.WorkItemType": "Product Backlog Item",
                    "System.CreatedBy": {"displayName": "Creator", "uniqueName": CREATOR},
                    "System.Description": "<p>add the file</p>",
                    "Microsoft.VSTS.TCM.ReproSteps": "<ol><li>open the page</li></ol>",
                    "Microsoft.VSTS.TCM.SystemInfo": "<p>Windows 11</p>",
                    "Microsoft.VSTS.Common.AcceptanceCriteria": "<p>the file exists</p>",
                }
            })],
            comments: vec![json!({
                "workItemId": 42,
                "id": 10,
                "text": "<p>keep it small</p>",
                "createdBy": {"displayName": "Creator"}
            })],
        }
        .handler(),
    );
    let store = store(tmp.path());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, in_thread) = rt.block_on(async {
        let client = twilight_http::Client::new(token.clone());
        let since = latest_id(&client, channel).await;
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let host = Arc::new(Writer(clone.clone()));
        let work = Work::new(
            cfg(&fake.url, clone.to_str().unwrap()),
            store.clone(),
            host,
            queue,
            Some(channel.get()),
        );
        work_now_approved(&work, &store, channel).await;
        let thread = match store.get(42).and_then(|r| r.thread_id) {
            Some(id) => read_channel(&token, Id::new(id)).await,
            None => {
                println!("--- S8.25 row after the poll: {:?}", store.get(42));
                Vec::new()
            }
        };
        // deleting the starter message takes the thread with it
        let posted = read_back_and_delete(&token, &out, channel, since).await;
        (posted, thread)
    });
    let text: Vec<&str> = in_thread.iter().map(|m| m.content.as_str()).collect();
    let channel_text: Vec<&str> = posted.iter().map(|m| m.content.as_str()).collect();
    let row = store.get(42).expect("the card was stored");
    let branch = row.branch_name.clone().unwrap_or_default();
    println!(
        "--- S8.25 posted {} channel + {} thread message(s), branch {branch}, status {}, sha {:?}",
        channel_text.len(),
        text.len(),
        row.status,
        row.sha
    );
    assert_eq!(row.status, CODES_REVIEW, "note {:?}", row.note);
    assert!(branch.starts_with("feature/PBI-01-01-"), "{branch}");
    assert!(row.sha.as_deref().is_some_and(|s| !s.is_empty()), "{row:?}");
    assert!(
        text.iter()
            .any(|t| t.starts_with(&format!("🌿 ตัด branch `{branch}`"))),
        "{text:?}"
    );
    assert!(
        text.iter()
            .any(|t| t.starts_with("### 🔍 ส่งรีวิวแล้ว — WI #42")),
        "{text:?}"
    );
    assert!(
        text.iter()
            .any(|t| t.starts_with("```diff\n") && t.contains("+fresh")),
        "{text:?}"
    );
    assert!(
        channel_text
            .iter()
            .any(|t| t.contains("`!work now`: ส่งการ์ดขออนุมัติ 1 ใบ")),
        "{channel_text:?}"
    );
    let patches: Vec<serde_json::Value> = fake
        .requests()
        .iter()
        .filter(|r| r.method == "PATCH")
        .map(|r| serde_json::from_str(&r.body).expect("json patch"))
        .collect();
    let states: Vec<String> = patches
        .iter()
        .filter(|p| p[0]["path"] == "/fields/System.State")
        .map(|p| p[0]["value"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(states, ["In Progress", "Code Review"], "{patches:?}");
    let link = patches
        .iter()
        .find(|p| p[0]["path"] == "/relations/-")
        .expect("the commit hyperlink");
    assert!(
        link[0]["value"]["url"]
            .as_str()
            .unwrap_or_default()
            .ends_with(row.sha.as_deref().unwrap()),
        "{link}"
    );
    assert!(
        git(&clone, &["log", "--oneline", "origin/main"])
            .contains("feat(PBI-01-01): PBI-01-01 Fresh title"),
        "the merge reached origin/main"
    );
    assert_eq!(git(&clone, &["branch", "--show-current"]), "main");
    assert_eq!(git(&clone, &["status", "--porcelain"]), "");
}

/// Scripted backend that answers per prompt and records what it was asked.
struct Talker {
    dir: PathBuf,
    prompts: std::sync::Mutex<Vec<String>>,
    /// ROADMAP3 M2: the workspace paths the instruction turns (turn 0) named.
    instructions: std::sync::Mutex<Vec<String>>,
    reply: Box<dyn Fn(&str) -> String + Send + Sync>,
}

impl Talker {
    fn new(dir: PathBuf, reply: impl Fn(&str) -> String + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            dir,
            prompts: std::sync::Mutex::new(Vec::new()),
            instructions: std::sync::Mutex::new(Vec::new()),
            reply: Box::new(reply),
        })
    }

    fn prompts(&self) -> Vec<String> {
        self.prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl WorkHost for Talker {
    fn run(&self, _backend: &str, prompt: &str, _channel: u64, _job: &str) -> String {
        if let Some(path) = bot::dispatch::pending_repo_path(prompt) {
            self.instructions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(path.to_owned());
            return "อ่านกฎแล้ว รอคำสั่ง".into();
        }
        self.prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(prompt.to_owned());
        (self.reply)(prompt)
    }
    fn prepare_session(&self, _channel: u64) -> Result<PathBuf, String> {
        Ok(self.dir.clone())
    }
    fn bind_thread(&self, _thread: u64, _backend: &str, _repo: &str) {}
    fn kill_job(&self, _job: &str) {}
}

/// One card with every field filled in, created by the owner's auto creator.
fn board(details: bool) -> Board {
    const CREATOR: &str = "creator@example.com";
    let text = if details { "<p>add the file</p>" } else { "" };
    Board {
        assigned: vec![42],
        children: vec![42],
        items: vec![json!({
            "id": 42,
            "rev": 1,
            "fields": {
                "System.Title": "PBI-01-01 Fresh title",
                "System.State": "New",
                "System.WorkItemType": "Product Backlog Item",
                "System.CreatedBy": {"displayName": "Creator", "uniqueName": CREATOR},
                "System.Description": text,
                "Microsoft.VSTS.Common.AcceptanceCriteria": if details { "<p>the file exists</p>" } else { "" },
            }
        })],
        comments: Vec::new(),
    }
}

/// `!work now` posts approval cards (docs/designs/work-now-approval.md); this presses ✅ on
/// every open one, as the owner would, and waits for the group runs.
async fn work_now_approved(work: &Arc<Work>, store: &Store, channel: Id<ChannelMarker>) {
    work.handle_command(channel, "now").await;
    work.join_background().await;
    for card in store.open_approvals() {
        let (Some(c), Some(m)) = (card.channel_id, card.message_id) else {
            continue;
        };
        let target = MessageRef {
            channel: Id::new(c),
            message: Id::new(m),
        };
        let click = bot::router::Click {
            custom_id: format!("saengharness:work:approve:{}", card.id),
            user: None,
            channel: Some(channel),
            parent: None,
            // Already acked: no interaction callback to Discord for this made-up click.
            interaction: bot::out::Interaction {
                application_id: Id::new(1),
                id: Id::new(1),
                token: String::new(),
                message: Some(target),
                acknowledged: true,
            },
            components: Vec::new(),
            v2: false,
            values: Vec::new(),
        };
        work.click(click).await;
    }
    work.join_background().await;
}

/// Runs one forced automatic poll (`poll_at(true, ..)`, the `run_card` path with triage and
/// gates) against `board`, posting to the real test channel. Before W2 this sent `!work now`,
/// which now only posts approval cards; [`run_now`] drives that path.
async fn run_poll(
    token: &str,
    channel: Id<ChannelMarker>,
    fake: &FakeAzdo,
    clone: &Path,
    store: Arc<Store>,
    host: Arc<dyn WorkHost>,
    assess: bool,
    docs: &str,
) -> (Vec<String>, Vec<String>, Option<bot::work::Row>) {
    let (posted, thread, row) =
        run_poll_messages(token, channel, fake, clone, store, host, assess, docs).await;
    (
        posted,
        thread.iter().map(|m| m.content.clone()).collect(),
        row,
    )
}

/// `!work now` + ✅ on every card ([`work_now_approved`]), else like [`run_poll`].
async fn run_now(
    token: &str,
    channel: Id<ChannelMarker>,
    fake: &FakeAzdo,
    clone: &Path,
    store: Arc<Store>,
    host: Arc<dyn WorkHost>,
) -> (Vec<String>, Vec<String>, Option<bot::work::Row>) {
    let (posted, thread, row) =
        run_messages(token, channel, fake, clone, store, host, false, "", true).await;
    (
        posted,
        thread.iter().map(|m| m.content.clone()).collect(),
        row,
    )
}

/// `run_poll` with the thread's messages whole (attachments included, ROADMAP3 M3).
#[allow(clippy::too_many_arguments)]
async fn run_poll_messages(
    token: &str,
    channel: Id<ChannelMarker>,
    fake: &FakeAzdo,
    clone: &Path,
    store: Arc<Store>,
    host: Arc<dyn WorkHost>,
    assess: bool,
    docs: &str,
) -> (Vec<String>, Vec<Message>, Option<bot::work::Row>) {
    run_messages(
        token, channel, fake, clone, store, host, assess, docs, false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_messages(
    token: &str,
    channel: Id<ChannelMarker>,
    fake: &FakeAzdo,
    clone: &Path,
    store: Arc<Store>,
    host: Arc<dyn WorkHost>,
    assess: bool,
    docs: &str,
    approve: bool,
) -> (Vec<String>, Vec<Message>, Option<bot::work::Row>) {
    let client = twilight_http::Client::new(token.to_owned());
    let since = latest_id(&client, channel).await;
    let out = Out::new(
        Arc::new(Twilight::new(token.to_owned())),
        SharedRedactor::default(),
    );
    let queue = EditQueue::new(out.clone(), Timing::default());
    let mut c = cfg(&fake.url, clone.to_str().unwrap());
    c.assess_details = assess;
    c.docs_path = docs.to_owned();
    let work = Work::new(c, store.clone(), host, queue, Some(channel.get()));
    if approve {
        work_now_approved(&work, &store, channel).await;
    } else {
        work.poll_at(
            true,
            bot::work::mono_now(),
            chrono::Local::now().naive_local(),
        )
        .await;
        work.join_background().await;
    }
    let thread = match store.get(42).and_then(|r| r.thread_id) {
        Some(id) => read_channel(token, Id::new(id)).await,
        None => Vec::new(),
    };
    let posted = read_back_and_delete(token, &out, channel, since).await;
    (
        posted.iter().map(|m| m.content.clone()).collect(),
        thread,
        store.get(42),
    )
}

/// The bytes of a Discord attachment (its CDN url), as text.
async fn download(url: &str) -> String {
    reqwest::get(url)
        .await
        .expect("fetch the attachment")
        .text()
        .await
        .expect("read the attachment")
}

/// S8.26 (owner 2026-11-20): the triage turn says the card is too thin to change code, so the card
/// is parked in `waiting_details` and Azure DevOps is never written.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_triage_parks_a_thin_card_without_a_state_write() {
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let fake = FakeAzdo::start(board(true).handler());
    let store = store(tmp.path());
    let host = Talker::new(clone.clone(), |prompt| {
        assert!(prompt.contains("Reply with exactly one line"), "{prompt}");
        "NOT_READY: no acceptance criteria".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store.clone(),
        host.clone(),
        true,
        "",
    ));
    let row = row.expect("the card was stored");
    println!(
        "--- S8.26 posted {} channel + {} thread message(s), status {}, note {:?}",
        posted.len(),
        thread.len(),
        row.status,
        row.note
    );
    assert_eq!(row.status, bot::work::WAITING_DETAILS, "{row:?}");
    assert_eq!(row.note.as_deref(), Some("no acceptance criteria"));
    assert!(
        thread
            .iter()
            .any(|t| t.starts_with("⏳ WI #42 ยังไม่เริ่มแก้โค้ด")),
        "{thread:?}"
    );
    assert!(host.prompts().len() == 1, "one triage turn only");
    let patches = fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "PATCH")
        .count();
    assert_eq!(patches, 0, "Azure DevOps must stay untouched");
    assert_eq!(git(&clone, &["branch", "--show-current"]), "main");
}

/// S8.27 (owner 2026-11-20): the implementation turn ends with a `SAENGHARNESS_GATE` line, so the
/// card waits for the owner in its thread and the partial branch is dropped. The owner's reply
/// itself cannot be driven by a smoke (the bot's own message is the only author here).
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_gate_parks_the_card_and_drops_the_branch() {
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let fake = FakeAzdo::start(board(true).handler());
    let store = store(tmp.path());
    let host = Talker::new(clone.clone(), |prompt| {
        if prompt.contains("Reply with exactly one line") {
            return "READY".into();
        }
        "half done\nSAENGHARNESS_GATE {\"question\": \"which endpoint?\", \"options\": [\"A\", \"B\"], \"resume_when\": \"after the answer\"}".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store.clone(),
        host.clone(),
        true,
        "",
    ));
    let row = row.expect("the card was stored");
    println!(
        "--- S8.27 posted {} channel + {} thread message(s), status {}, note {:?}",
        posted.len(),
        thread.len(),
        row.status,
        row.note
    );
    assert_eq!(row.status, bot::work::WAITING_ANSWER, "{row:?}");
    let note: serde_json::Value =
        serde_json::from_str(row.note.as_deref().expect("gate note")).expect("gate json");
    assert_eq!(note["question"], "which endpoint?");
    assert!(
        thread
            .iter()
            .any(|t| t.contains("ต้องรอคำตอบจากเจ้าของ") && t.contains("which endpoint?")),
        "{thread:?}"
    );
    let patches: Vec<serde_json::Value> = fake
        .requests()
        .iter()
        .filter(|r| r.method == "PATCH")
        .map(|r| serde_json::from_str(&r.body).expect("json patch"))
        .collect();
    let states: Vec<String> = patches
        .iter()
        .filter(|p| p[0]["path"] == "/fields/System.State")
        .map(|p| p[0]["value"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(states, ["In Progress"], "no Code Review before the answer");
    assert_eq!(git(&clone, &["branch", "--show-current"]), "main");
    assert_eq!(git(&clone, &["status", "--porcelain"]), "");
    assert!(
        !git(&clone, &["branch", "--list", "feature/*"]).contains("feature/"),
        "the gated branch is gone"
    );
}

/// S8.28 (owner 2026-11-20): the project's documents live in the wrapper repo, outside the repo the
/// bot edits, so the implementation prompt names them and tells the turn to read them first.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_impl_prompt_names_the_wrapper_docs_first() {
    const DOCS: &str = "C:/1/Wrapper";
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let fake = FakeAzdo::start(board(true).handler());
    let store = store(tmp.path());
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |prompt| {
        if prompt.contains("Reply with exactly one line") {
            return "READY".into();
        }
        std::fs::write(turn_clone.join("apps/api/made.txt"), "code\n").unwrap();
        "ทำเสร็จแล้ว".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store.clone(),
        host.clone(),
        true,
        DOCS,
    ));
    let row = row.expect("the card was stored");
    println!(
        "--- S8.28 posted {} channel + {} thread message(s), status {}, {} prompt(s)",
        posted.len(),
        thread.len(),
        row.status,
        host.prompts().len()
    );
    assert_eq!(row.status, CODES_REVIEW, "note {:?}", row.note);
    let impl_prompt = host
        .prompts()
        .into_iter()
        .find(|p| p.starts_with("Implement this work item"))
        .expect("the implementation turn ran");
    assert!(impl_prompt.contains("<project_docs>"), "{impl_prompt}");
    // ROADMAP3 M2: the root rules are read by turn 0 (the instruction turn on the wrapper), so
    // the prompt names only the `docs/` pages; the `<repository>` block names the code repo.
    assert!(
        !impl_prompt.contains("AGENTS.md"),
        "turn 0 read the root rules: {impl_prompt}"
    );
    assert!(
        impl_prompt.contains("`C:/1/Wrapper/docs/`"),
        "{impl_prompt}"
    );
    assert!(impl_prompt.contains("read-only"), "{impl_prompt}");
    assert!(
        impl_prompt.contains("<repository>\npath: `"),
        "{impl_prompt}"
    );
    assert_eq!(
        host.instructions.lock().unwrap().clone(),
        [DOCS.to_owned()],
        "turn 0 named the wrapper"
    );
    assert_eq!(
        git(&clone, &["status", "--porcelain"]),
        "",
        "nothing is left dirty in the clone"
    );
}
/// S8.29 (owner 2026-11-20): the card in `New` is the parent; its child is the work unit, so the
/// state writes and the commit link land on the child and the prompt says where they land.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_parent_card_is_worked_on_its_child() {
    const CREATOR: &str = "creator@example.com";
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let board = Board {
        assigned: vec![7],
        children: vec![42],
        items: vec![
            json!({"id": 7, "rev": 1, "fields": {
                "System.Title": "Bug: the cost endpoint returns 500",
                "System.State": "New",
                "System.WorkItemType": "Bug",
                "System.CreatedBy": {"displayName": "Creator", "uniqueName": CREATOR},
                "System.Description": "<p>the whole feature</p>",
            }}),
            json!({"id": 42, "rev": 1, "fields": {
                "System.Title": "Add the endpoint",
                "System.State": "To Do",
                "System.WorkItemType": "Task",
                "System.Parent": 7,
                "System.Description": "<p>add the file</p>",
            }}),
        ],
        comments: Vec::new(),
    };
    let fake = FakeAzdo::start(board.handler());
    let store_dir = store(tmp.path());
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |prompt| {
        assert!(prompt.starts_with("Implement this work item"), "{prompt}");
        assert!(prompt.contains("<work_item>\nId: 42"), "{prompt}");
        assert!(prompt.contains("<parent_work_item>\nId: 7"), "{prompt}");
        assert!(prompt.contains("never on the parent"), "{prompt}");
        std::fs::write(turn_clone.join("apps/api/child.txt"), "code\n").unwrap();
        "ทำเสร็จแล้ว".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store_dir,
        host.clone(),
        false,
        "",
    ));
    let row = row.expect("the child card was stored");
    println!(
        "--- S8.29 posted {} channel + {} thread message(s), row #{}, status {}, {} prompt(s)",
        posted.len(),
        thread.len(),
        row.work_item_id,
        row.status,
        host.prompts().len()
    );
    assert_eq!(row.work_item_id, 42, "the child owns the row");
    assert_eq!(row.status, CODES_REVIEW, "note {:?}", row.note);
    assert_eq!(host.prompts().len(), 1, "one implementation turn");
    let paths: Vec<String> = fake
        .requests()
        .iter()
        .filter(|r| r.method == "PATCH")
        .map(|r| r.path().to_owned())
        .collect();
    assert_eq!(
        paths.len(),
        3,
        "In Progress, the commit link, Code Review: {paths:?}"
    );
    assert!(
        paths.iter().all(|p| p.ends_with("/workitems/42")),
        "every write lands on the child: {paths:?}"
    );
    assert!(
        thread
            .iter()
            .any(|m| m.starts_with("### 🔍 ส่งรีวิวแล้ว — WI #42")),
        "{thread:?}"
    );
    assert_eq!(
        git(&clone, &["status", "--porcelain"]),
        "",
        "nothing is left dirty in the clone"
    );
}

/// S8.30 (owner 2026-11-20): the card's thread is named after the id and opens on the card itself —
/// its fields (description, repro steps, acceptance criteria, system info), its comments and the
/// parent card's, read back from Discord.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_thread_is_named_after_the_id_and_shows_the_card_details() {
    const CREATOR: &str = "creator@example.com";
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let board = Board {
        assigned: vec![42],
        children: vec![42],
        items: vec![
            json!({"id": 7, "rev": 1, "fields": {
                "System.Title": "Feature: cost report",
                "System.State": "Active",
                "System.WorkItemType": "Feature",
                "System.Description": "<p>the whole feature text</p>",
                "Microsoft.VSTS.Common.AcceptanceCriteria": "<p>the feature works</p>",
            }}),
            json!({"id": 42, "rev": 1, "fields": {
                "System.Title": "Add the endpoint",
                "System.State": "New",
                "System.WorkItemType": "Task",
                "System.Parent": 7,
                "System.CreatedBy": {"displayName": "Creator", "uniqueName": CREATOR},
                "System.Description": "<p>add the file</p>",
                "Microsoft.VSTS.TCM.ReproSteps": "<ol><li>open the page</li></ol>",
                "Microsoft.VSTS.TCM.SystemInfo": "<p>Windows 11</p>",
                "Microsoft.VSTS.Common.AcceptanceCriteria": "<p>it works</p>",
            }}),
        ],
        comments: vec![
            json!({"workItemId": 42, "id": 10, "text": "<p>please handle the 404 case</p>", "createdBy": {"displayName": "Creator"}}),
            json!({"workItemId": 7, "id": 20, "text": "<p>parent note</p>", "createdBy": {"displayName": "X"}}),
        ],
    };
    let fake = FakeAzdo::start(board.handler());
    let store_dir = store(tmp.path());
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |prompt| {
        std::fs::write(turn_clone.join("apps/api/details.txt"), "code\n").unwrap();
        assert!(prompt.contains("please handle the 404 case"), "{prompt}");
        "ทำเสร็จแล้ว".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store_dir,
        host.clone(),
        false,
        "",
    ));
    let row = row.expect("the card was stored");
    let thread_id = row.thread_id.expect("the card's thread");
    let name = rt.block_on(async {
        twilight_http::Client::new(token.clone())
            .channel(Id::new(thread_id))
            .await
            .expect("thread info")
            .model()
            .await
            .expect("decode thread")
            .name
            .unwrap_or_default()
    });
    let details = thread
        .iter()
        .find(|m| m.contains("please handle the 404 case"))
        .expect("the details card");
    println!(
        "--- S8.30 posted {} channel + {} thread message(s), thread {}, status {}",
        posted.len(),
        thread.len(),
        name,
        row.status
    );
    assert!(
        name.contains("WI-42"),
        "the thread name carries the id: {name}"
    );
    assert!(
        !name.contains("Add the endpoint"),
        "no card title in the thread name: {name}"
    );
    for want in [
        "add the file",
        "open the page",
        "it works",
        "Windows 11",
        "Creator: please handle the 404 case",
        "WI #7",
        "the whole feature text",
        "the feature works",
        "parent note",
    ] {
        assert!(details.contains(want), "{want} missing from {details}");
    }
    assert_eq!(row.status, CODES_REVIEW, "note {:?}", row.note);
    assert_eq!(
        git(&clone, &["status", "--porcelain"]),
        "",
        "nothing is left dirty in the clone"
    );
}

/// S8.31 (owner 2026-11-20): `!work` runs like an owner turn in the chat — the thread shows the
/// prompt the bot sends, and a turn that stops to ask is answered bot-side so the card still ends
/// in Code Review without the owner.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_thread_shows_the_prompt_it_sent_and_answers_its_own_question() {
    const CREATOR: &str = "creator@example.com";
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let board = Board {
        assigned: vec![42],
        children: vec![42],
        items: vec![json!({"id": 42, "rev": 1, "fields": {
            "System.Title": "Add the endpoint",
            "System.State": "New",
            "System.WorkItemType": "Task",
            "System.CreatedBy": {"displayName": "Creator", "uniqueName": CREATOR},
            "System.Description": "<p>add the file</p>",
            "Microsoft.VSTS.Common.AcceptanceCriteria": "<p>it works</p>",
        }})],
        comments: vec![],
    };
    let fake = FakeAzdo::start(board.handler());
    let store_dir = store(tmp.path());
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |prompt| {
        if prompt.contains("You stopped to ask a question") {
            assert!(prompt.contains("which endpoint?"), "{prompt}");
            std::fs::write(turn_clone.join("apps/api/auto.txt"), "code\n").unwrap();
            "DECISION: A — /v1\ndone".to_string()
        } else {
            "SAENGHARNESS_GATE {\"question\": \"which endpoint?\", \"options\": [\"A\", \"B\"]}"
                .to_string()
        }
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, messages, row) = rt.block_on(run_poll_messages(
        &token,
        channel,
        &fake,
        &clone,
        store_dir,
        host.clone(),
        false,
        "",
    ));
    let thread: Vec<String> = messages.iter().map(|m| m.content.clone()).collect();
    let row = row.expect("the card was stored");
    // ROADMAP3 M3: every echo is one caption + a `prompt.md` attachment, never an inline copy.
    let echoes: Vec<&Message> = messages
        .iter()
        .filter(|m| m.content.contains("prompt ที่ระบบส่งให้ LLM"))
        .collect();
    let mut files = Vec::new();
    for m in &echoes {
        assert!(!m.content.contains("```"), "no inline fence: {}", m.content);
        assert!(m.content.contains("`prompt.md`"), "{}", m.content);
        assert_eq!(m.attachments.len(), 1, "{:?}", m.attachments);
        assert_eq!(m.attachments[0].filename, "prompt.md");
        files.push(rt.block_on(download(&m.attachments[0].url)));
    }
    println!(
        "--- S8.31 posted {} channel + {} thread message(s), {} echo(es) with prompt.md of {:?} bytes, status {}, note {:?}",
        posted.len(),
        thread.len(),
        echoes.len(),
        files.iter().map(String::len).collect::<Vec<_>>(),
        row.status,
        row.note
    );
    // ROADMAP3 M2: the first echo is the instruction turn's; the implement echo follows it.
    let echo = files
        .iter()
        .find(|f| f.contains("Implement this"))
        .unwrap_or_else(|| panic!("the implement prompt is attached in the thread: {files:?}"));
    assert!(
        echo.contains("Implement this work item"),
        "the file carries the real prompt: {echo}"
    );
    assert!(
        !thread
            .iter()
            .any(|t| t.contains("Implement this work item")),
        "no inline copy of the prompt: {thread:?}"
    );
    let prompts = host.prompts();
    assert_eq!(
        echoes.len(),
        prompts.len() + 1,
        "one echo per turn (instruction + {}): {thread:?}",
        prompts.len()
    );
    assert!(
        files.iter().any(|f| f.trim() == prompts[0].trim()),
        "the attachment is the whole prompt the host saw"
    );
    assert!(
        thread.iter().any(|t| t.contains("ระบบตัดสินใจเอง")),
        "the bot-side decision is shown: {thread:?}"
    );
    assert_eq!(prompts.len(), 2, "one ask, one answer: {prompts:?}");
    assert_eq!(row.status, CODES_REVIEW, "note {:?}", row.note);
    assert_eq!(
        git(&clone, &["branch", "--show-current"]).trim(),
        "main",
        "merged into the base branch"
    );
    assert_eq!(
        git(&clone, &["status", "--porcelain"]),
        "",
        "nothing is left dirty in the clone"
    );
}

/// S8.32 (owner 2026-11-20): `!work now` runs again and again — every run opens a new thread on
/// the same card, as long as it is not Done. Stale since 2026-11-29 (W1): `!work now` posts an
/// approval card and starts nothing until ✅ (`daily_work::a_double_approve_runs_the_oldest_child_once`).
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_now_opens_a_new_thread_every_time() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let board = board(true);
    let fake = FakeAzdo::start(board.handler());
    let store_dir = store(tmp.path());
    let runs = Arc::new(AtomicUsize::new(0));
    let turn_clone = clone.clone();
    let seen = runs.clone();
    let host = Talker::new(clone.clone(), move |_| {
        let n = seen.fetch_add(1, Ordering::SeqCst);
        std::fs::write(turn_clone.join(format!("apps/api/run{n}.txt")), "code\n").unwrap();
        format!("รอบ {n} เสร็จแล้ว")
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted1, thread1, row1) = rt.block_on(run_now(
        &token,
        channel,
        &fake,
        &clone,
        store_dir.clone(),
        host.clone(),
    ));
    let first = row1
        .as_ref()
        .and_then(|r| r.thread_id)
        .expect("the first thread");
    let (posted2, thread2, row2) = rt.block_on(run_now(
        &token,
        channel,
        &fake,
        &clone,
        store_dir.clone(),
        host.clone(),
    ));
    let second = row2
        .as_ref()
        .and_then(|r| r.thread_id)
        .expect("the second thread");
    println!(
        "--- S8.32 posted {} + {} channel message(s), threads {} then {}, {} prompts",
        posted1.len(),
        posted2.len(),
        first,
        second,
        host.prompts().len()
    );
    assert_ne!(first, second, "a fresh thread on every run");
    assert_eq!(host.prompts().len(), 2, "one implementation turn per run");
    assert!(
        thread1.iter().any(|m| m.contains("WI #42")),
        "the first thread is about the card: {thread1:?}"
    );
    assert!(
        thread2.iter().any(|m| m.contains("WI #42")),
        "the second thread is about the card too: {thread2:?}"
    );
    assert!(
        thread2.iter().any(|m| m.contains("รอบ 1 เสร็จแล้ว")),
        "the second run's own turn replied there: {thread2:?}"
    );
}

/// S8.35 (ROADMAP §1), RETIRED 2026-11-29: `!work now` no longer sweeps one card per run
/// (`order_forced` is gone); it posts one approval card per parent and ✅ runs that group
/// (docs/designs/work-now-approval.md). Kept so the smoke row's ref resolves; do not run.
#[test]
#[ignore = "retired 2026-11-29 (W2 approval cards): asserts the removed forced sweep"]
fn work_now_sweeps_the_list_and_spares_the_deferred_card() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let mut board = board(true);
    let template = board.items[0].clone();
    for id in [41, 43] {
        let mut item = template.clone();
        item["id"] = json!(id);
        board.items.push(item);
    }
    board.assigned = vec![41, 42, 43];
    board.children = vec![41, 42, 43];
    let fake = FakeAzdo::start(board.handler());
    let store_dir = store(tmp.path());
    let mut reviewed = bot::work::azdo::WorkItem {
        id: 43,
        rev: 1,
        ..Default::default()
    };
    reviewed.title = "PBI-01-01 Fresh title".into();
    store_dir.upsert(&reviewed, CODES_REVIEW);
    store_dir
        .update(
            43,
            &bot::work::Patch {
                thread_id: Some(900),
                ..Default::default()
            },
        )
        .unwrap();
    let runs = Arc::new(AtomicUsize::new(0));
    let turn_clone = clone.clone();
    let seen = runs.clone();
    let host = Talker::new(clone.clone(), move |_| {
        let n = seen.fetch_add(1, Ordering::SeqCst);
        std::fs::write(turn_clone.join(format!("apps/api/sweep{n}.txt")), "code\n").unwrap();
        format!("รอบ {n} เสร็จแล้ว")
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    for _ in 0..2 {
        rt.block_on(run_poll(
            &token,
            channel,
            &fake,
            &clone,
            store_dir.clone(),
            host.clone(),
            false,
            "",
        ));
    }
    let row = |id| store_dir.get(id);
    println!(
        "--- S8.35 {} prompts, 41={:?} 42={:?} 43={:?}",
        host.prompts().len(),
        row(41).map(|r| (r.status, r.thread_id, r.note)),
        row(42).map(|r| (r.status, r.thread_id, r.note)),
        row(43).map(|r| (r.status, r.thread_id, r.note)),
    );
    assert_eq!(host.prompts().len(), 2, "one turn per forced run");
    assert!(
        row(41).and_then(|r| r.thread_id).is_some() && row(42).and_then(|r| r.thread_id).is_some(),
        "both untried cards were worked"
    );
    let deferred = row(43).expect("card 43 keeps its row");
    assert_eq!(
        (deferred.status.as_str(), deferred.thread_id),
        (CODES_REVIEW, Some(900)),
        "{deferred:?}"
    );
}

#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_now_leaves_a_done_card_alone() {
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let mut board = board(true);
    for item in board.items.iter_mut() {
        item["fields"]["System.State"] = json!("Done");
    }
    let fake = FakeAzdo::start(board.handler());
    let store_dir = store(tmp.path());
    let host = Talker::new(clone.clone(), |_| "must not run".to_string());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_now(
        &token,
        channel,
        &fake,
        &clone,
        store_dir.clone(),
        host.clone(),
    ));
    println!(
        "--- S8.32 done-card posted {} channel + {} thread message(s), row {:?}",
        posted.len(),
        thread.len(),
        row.as_ref().map(|r| r.status.clone())
    );
    assert!(host.prompts().is_empty(), "{:?}", host.prompts());
    assert!(row.is_none(), "a Done card keeps no row");
}

/// S8.33 (owner 2026-11-20): `!work now` takes a card assigned to the owner even when somebody
/// else wrote it — the creator rule is only the automatic loop's.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_now_takes_a_card_another_person_created() {
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let board = Board {
        assigned: vec![42],
        children: vec![42],
        items: vec![json!({"id": 42, "rev": 1, "fields": {
            "System.Title": "Add the endpoint",
            "System.State": "New",
            "System.WorkItemType": "Task",
            "System.CreatedBy": {"displayName": "Someone Else", "uniqueName": "someone.else@example.com"},
            "System.Description": "<p>add the file</p>",
            "Microsoft.VSTS.Common.AcceptanceCriteria": "<p>it works</p>",
        }})],
        comments: vec![],
    };
    let fake = FakeAzdo::start(board.handler());
    let store_dir = store(tmp.path());
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |_| {
        std::fs::write(turn_clone.join("apps/api/other.txt"), "code\n").unwrap();
        "ทำเสร็จแล้ว".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_now(
        &token,
        channel,
        &fake,
        &clone,
        store_dir.clone(),
        host.clone(),
    ));
    let row = row.expect("the card was taken");
    println!(
        "--- S8.33 posted {} channel + {} thread message(s), status {}",
        posted.len(),
        thread.len(),
        row.status
    );
    assert_eq!(host.prompts().len(), 1, "one implementation turn");
    assert!(
        thread.iter().any(|m| m.contains("WI #42")),
        "the thread is about the card: {thread:?}"
    );
    assert_eq!(row.status, CODES_REVIEW, "note {:?}", row.note);
}

/// S8.36 (ROADMAP §1 P2): a card someone else wrote, parked `waiting_details` after `!work now`
/// took it, resumes once a new comment lands — the creator rule no longer strands it.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_parked_card_from_another_creator_resumes() {
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let board = Board {
        assigned: vec![42],
        children: vec![42],
        items: vec![json!({"id": 42, "rev": 2, "fields": {
            "System.Title": "Add the endpoint",
            "System.State": "In Progress",
            "System.WorkItemType": "Task",
            "System.CreatedBy": {"displayName": "Someone Else", "uniqueName": "someone.else@example.com"},
            "System.Description": "<p>add the file</p>",
            "Microsoft.VSTS.Common.AcceptanceCriteria": "<p>it works</p>",
        }})],
        comments: vec![
            json!({"workItemId": 42, "id": 10, "text": "<p>details: put it under apps/api</p>", "createdBy": {"displayName": "Someone Else"}}),
        ],
    };
    let fake = FakeAzdo::start(board.handler());
    let store_dir = store(tmp.path());
    let parked = bot::work::azdo::WorkItem {
        id: 42,
        rev: 1,
        title: "Add the endpoint".into(),
        ..Default::default()
    };
    store_dir.upsert(&parked, bot::work::WAITING_DETAILS);
    let turn_clone = clone.clone();
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // One file per turn, so a second turn would commit too and the count below would catch it:
    // the forced poll must not restart the card `watch_waits` resumed (ROADMAP §1 P2, fixed).
    let host = Talker::new(clone.clone(), move |_| {
        let n = runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::fs::write(turn_clone.join(format!("apps/api/parked{n}.txt")), "code\n").unwrap();
        "ทำเสร็จแล้ว".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store_dir.clone(),
        host.clone(),
        false,
        "",
    ));
    let row = row.expect("the parked row");
    println!(
        "--- S8.36 posted {} channel + {} thread message(s), {} prompt(s), status {}",
        posted.len(),
        thread.len(),
        host.prompts().len(),
        row.status
    );
    assert!(
        host.prompts()
            .first()
            .is_some_and(|p| p.contains("put it under apps/api")),
        "the parked card resumed with its new comment: {:?}",
        host.prompts()
    );
    assert_eq!(
        host.prompts().len(),
        1,
        "one turn: the restart pass skips the resumed card"
    );
    assert_eq!(row.status, CODES_REVIEW, "note {:?}", row.note);
}

/// S8.37 (ROADMAP §5.3, docs/card-job.md): the real `work::host::LiveHost` over `card_job` — a
/// real `SessionStore` binding, the starter thread `card_job::open_starter_thread` opens in the
/// test channel, the turn queued through `card_job::start_watched` to a stand-in job runner
/// (edits the clone, answers at once) and read back through `card_job::await_turn`.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_card_runs_through_card_job_on_the_live_host() {
    use bot::dispatch::Job;
    use bot::dispatch::commands::JobControl;
    use tokio::sync::oneshot;

    struct NoBackend;
    impl bot::jobs::RunBackend for NoBackend {
        fn run(&self, _: &str, _: &str, _: u64, _: &str) -> String {
            panic!("the turn must run as a job, not through RunBackend::run")
        }
    }
    struct EditingJobs {
        clone: PathBuf,
        started: std::sync::Mutex<Vec<(u64, bool, String)>>,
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
            self.started.lock().unwrap().push((
                job.channel.get(),
                job.new_thread,
                job.prompt.clone(),
            ));
            // ROADMAP3 M2: the instruction turn (turn 0) edits nothing; the implement turn does.
            if bot::dispatch::pending_repo_path(&job.prompt).is_none() {
                std::fs::write(
                    self.clone.join("apps/api/job.txt"),
                    "by the job
",
                )
                .unwrap();
            }
            let (tx, rx) = oneshot::channel();
            tx.send((false, "งานเสร็จแล้ว (card-job)".into())).ok()?;
            Some(("s8-37-job".into(), rx))
        }
    }

    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let fake = FakeAzdo::start(board(true).handler());
    let store_dir = store(tmp.path());
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(bot::session::SessionStore::new(tmp.path(), "claude", db));
    let jobs = Arc::new(EditingJobs {
        clone: clone.clone(),
        started: Default::default(),
    });
    let host = Arc::new(bot::work::host::LiveHost {
        backend: Arc::new(NoBackend),
        sessions: sessions.clone(),
        procs: Arc::new(bot::kill_job::JobProcs::default()),
        jobs: Some(jobs.clone()),
    });
    let started = std::time::Instant::now();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store_dir.clone(),
        host,
        false,
        "",
    ));
    let row = row.expect("the card was taken");
    let tid = row.thread_id.expect("a thread opened by card_job");
    let seen = jobs.started.lock().unwrap().clone();
    println!(
        "--- S8.37 posted {} channel + {} thread message(s), {} job(s), status {}, {:.1}s",
        posted.len(),
        thread.len(),
        seen.len(),
        row.status,
        started.elapsed().as_secs_f64()
    );
    // ROADMAP3 M2: no starter message any more; the thread opens on a ⏳ embed that is deleted,
    // and turn 0 is the instruction turn.
    assert!(
        !posted.iter().any(|m| m.contains("📋 WI #42")),
        "no starter message in the channel: {posted:?}"
    );
    assert_eq!(seen.len(), 2, "instruction + implement: {seen:?}");
    assert!(
        seen.iter().all(|j| j.0 == tid),
        "the jobs ran in the card thread"
    );
    assert!(
        seen.iter().all(|j| !j.1),
        "a work turn is not a new-thread job"
    );
    assert_eq!(
        bot::dispatch::pending_repo_path(&seen[0].2),
        clone.to_str(),
        "turn 0 names the workspace: {:?}",
        seen[0].2
    );
    assert!(
        seen[1].2.contains("Implement this work item"),
        "{:?}",
        seen[1].2
    );
    assert_eq!(
        sessions.get_backend(tid),
        "anvil",
        "card_job::bind pinned the backend"
    );
    assert_eq!(
        sessions.load_pending_repo(tid).as_deref(),
        clone.to_str(),
        "card_job::bind pinned the repo"
    );
    assert_eq!(row.status, CODES_REVIEW, "note {:?}", row.note);
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let _ = out.delete_channel(Id::new(tid)).await;
    });
}

/// S8.39 (ROADMAP §1 P3, 2026-11-23): `!work help` and `!work status` both post the one pick
/// rule (`work::pick_rule_text`) through real Discord, and the status card gives the waiting and
/// just-restarted rows their own icons. Azure DevOps is never called.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn work_help_and_status_post_the_one_pick_rule() {
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let fake = FakeAzdo::start(Board::default().handler());
    let store = store(tmp.path());
    for (id, status) in [
        (51, bot::work::WAITING_DETAILS),
        (52, bot::work::WAITING_ANSWER),
        (53, ""),
    ] {
        store.upsert(
            &WorkItem {
                id,
                rev: 1,
                title: "Smoke card".into(),
                work_item_type: "Task".into(),
                ..WorkItem::default()
            },
            status,
        );
    }
    let config = cfg(&fake.url, "C:/none");
    let rule = bot::work::pick_rule_text(&config);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let client = twilight_http::Client::new(token.clone());
        let since = latest_id(&client, channel).await;
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let host = Arc::new(Writer(tmp.path().to_path_buf()));
        let work = Work::new(config, store, host, queue, Some(channel.get()));
        work.handle_command(channel, "help").await;
        work.handle_command(channel, "status").await;
        read_back_and_delete(&token, &out, channel, since).await
    });
    let text: Vec<&str> = posted.iter().map(|m| m.content.as_str()).collect();
    println!("--- S8.39 posted {} message(s)", text.len());
    let help = text
        .iter()
        .find(|t| t.starts_with("**`!work`**"))
        .expect("the help text came back");
    let status = text
        .iter()
        .find(|t| t.starts_with("### 📊 Azure DevOps daily work"))
        .expect("the status card came back");
    assert!(help.contains(&rule), "help: {help}\nrule: {rule}");
    assert!(status.contains(&rule), "status: {status}\nrule: {rule}");
    for line in ["⏳ **#51**", "🙋 **#52**", "🆕 **#53**"] {
        assert!(status.contains(line), "{line} missing: {status}");
    }
    assert!(
        fake.requests().is_empty(),
        "help/status must not call Azure DevOps"
    );
}

/// S8.40 (ROADMAP §1 tests, 2026-11-23): the Code Review comment mark survives a forced poll.
/// Card 42 sits in Code Review (thread 900, `last_comment_id` 12). `!work now` starts it over in
/// a new real thread and it ends in Code Review with the mark back at 12; the reviewer then sets
/// Impediment without writing anything new, and the next poll runs no turn on the old comments.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_now_keeps_the_code_review_comment_mark() {
    use std::sync::{Mutex, PoisonError};
    let (token, channel) = test_channel();
    let started = std::time::Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let mut board = board(true);
    board.items[0]["fields"]["System.State"] = json!("Code Review");
    board.comments.push(json!({
        "workItemId": 42, "id": 12, "text": "<p>reviewer: rename the route</p>",
        "createdBy": {"displayName": "Creator"},
    }));
    let shared = Arc::new(Mutex::new(board));
    let read = shared.clone();
    let fake = FakeAzdo::start(move |req: &azdo_fake::Request| {
        let board = read.lock().unwrap_or_else(PoisonError::into_inner).clone();
        board.handler()(req)
    });
    let store = store(tmp.path());
    store.upsert(
        &WorkItem {
            id: 42,
            rev: 1,
            title: "PBI-01-01 Fresh title".into(),
            ..WorkItem::default()
        },
        CODES_REVIEW,
    );
    store
        .update(
            42,
            &bot::work::Patch {
                thread_id: Some(900),
                last_comment_id: Some(12),
                ..Default::default()
            },
        )
        .unwrap();
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |_| {
        std::fs::write(turn_clone.join("apps/api/mark.txt"), "code\n").unwrap();
        "แก้แล้ว".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (after_now, after_poll, posted) = rt.block_on(async {
        let client = twilight_http::Client::new(token.clone());
        let since = latest_id(&client, channel).await;
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let mut c = cfg(&fake.url, clone.to_str().unwrap());
        c.assess_details = false;
        let work = Work::new(c, store.clone(), host.clone(), queue, Some(channel.get()));
        work_now_approved(&work, &store, channel).await;
        let after_now = store.get(42).expect("row");
        shared.lock().unwrap_or_else(PoisonError::into_inner).items[0]["fields"]["System.State"] =
            json!("Impediment");
        work.poll_at(
            true,
            bot::work::mono_now(),
            chrono::Local::now().naive_local(),
        )
        .await;
        let after_poll = store.get(42).expect("row");
        // deleting the starter message takes the card's thread with it
        let posted = read_back_and_delete(&token, &out, channel, since).await;
        (after_now, after_poll, posted)
    });
    println!(
        "--- S8.40 {} prompt(s), {} channel message(s); after now: {:?} thread {:?} mark {}; after poll: {:?} mark {}; {:.1}s",
        host.prompts().len(),
        posted.len(),
        after_now.status,
        after_now.thread_id,
        after_now.last_comment_id,
        after_poll.status,
        after_poll.last_comment_id,
        started.elapsed().as_secs_f64()
    );
    assert_eq!(after_now.status, CODES_REVIEW, "{after_now:?}");
    assert!(
        after_now.thread_id.is_some_and(|t| t != 900),
        "a new thread: {after_now:?}"
    );
    assert_eq!(after_now.last_comment_id, 12, "{after_now:?}");
    assert_eq!(
        host.prompts().len(),
        1,
        "no turn on the old comments after Impediment"
    );
    assert_eq!(
        (after_poll.status.as_str(), after_poll.last_comment_id),
        (CODES_REVIEW, 12),
        "{after_poll:?}"
    );
}

/// S8.41 (ROADMAP3 M1, 2026-11-24): the target repo's own `pre-commit` hook rejects the bot's
/// first commit; the bot posts `🔁 hook ปฏิเสธ` in the real thread, runs one fix turn carrying the
/// hook's output, commits again and the card reaches Code Review with a Conventional subject
/// (`feat(PBI-01-01): …`) and an `AB#42` body — all through real git with a real hook script.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_commit_survives_a_rejecting_hook() {
    let (token, channel) = test_channel();
    let started = std::time::Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let hooks = tmp.path().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(
        hooks.join("pre-commit"),
        "#!/bin/sh
if [ -f .hook-marker ]; then echo 'REJECTED - marker present' >&2; exit 1; fi
exit 0
",
    )
    .unwrap();
    git(
        &clone,
        &[
            "config",
            "core.hooksPath",
            &hooks.to_string_lossy().replace('\\', "/"),
        ],
    );
    let fake = FakeAzdo::start(board(true).handler());
    let store = store(tmp.path());
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |prompt| {
        if prompt.contains("git hook rejected the bot's `git commit`") {
            assert!(prompt.contains("REJECTED - marker present"), "{prompt}");
            std::fs::remove_file(turn_clone.join(".hook-marker")).unwrap();
            return "removed the marker".into();
        }
        std::fs::write(
            turn_clone.join("apps/api/hooked.txt"),
            "code
",
        )
        .unwrap();
        std::fs::write(turn_clone.join(".hook-marker"), "").unwrap();
        "done".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store.clone(),
        host.clone(),
        false,
        "",
    ));
    let row = row.expect("the card was stored");
    let log = git(&clone, &["log", "-1", "--format=%s%n%b", "origin/main^2"]);
    println!(
        "--- S8.41 {} prompt(s), {} channel + {} thread message(s), status {}, note {:?}, subject {:?}; {:.1}s",
        host.prompts().len(),
        posted.len(),
        thread.len(),
        row.status,
        row.note,
        log.lines().next().unwrap_or_default(),
        started.elapsed().as_secs_f64()
    );
    assert_eq!(row.status, CODES_REVIEW, "{row:?}");
    assert_eq!(host.prompts().len(), 2, "implement + one fix turn");
    assert!(
        log.starts_with(
            "feat(PBI-01-01): PBI-01-01 Fresh title
AB#42
"
        ),
        "{log}"
    );
    assert!(
        thread
            .iter()
            .any(|t| t.starts_with("🔁 hook ปฏิเสธ `git commit`")),
        "{thread:?}"
    );
    assert_eq!(git(&clone, &["branch", "--show-current"]), "main");
    assert_eq!(git(&clone, &["status", "--porcelain"]), "");
}

/// S8.43 (ROADMAP3 M2, 2026-11-24): a card thread opens like the dashboard's `My Computer` button.
/// Real Discord test channel: the ⏳ "กำลังเปิด thread" embed appears in the channel and is deleted,
/// the thread is named `[WI-42][<backend>]` as before, its first bot message is the echo of the `My Computer`
/// instruction prompt naming the wrapper (`docs_path`), the triage echo comes after it, and the
/// scripted host saw turn 0 name the wrapper. A real backend turn stays unverified (scripted host).
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_thread_opens_like_my_computer() {
    let (token, channel) = test_channel();
    let started = std::time::Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let wrapper = tmp.path().join("wrapper");
    std::fs::create_dir_all(&wrapper).unwrap();
    let wrapper = wrapper.to_string_lossy().replace('\\', "/");
    let fake = FakeAzdo::start(board(true).handler());
    let store = store(tmp.path());
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |prompt| {
        if prompt.contains("Reply with exactly one line") {
            return "READY".into();
        }
        std::fs::write(
            turn_clone.join("apps/api/mc.txt"),
            "code
",
        )
        .unwrap();
        "done".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (since, posted, thread, row, thread_name, embeds_left) = rt.block_on(async {
        let client = twilight_http::Client::new(token.clone());
        let since = latest_id(&client, channel).await;
        let (posted, messages, row) = run_poll_messages(
            &token,
            channel,
            &fake,
            &clone,
            store.clone(),
            host.clone(),
            true,
            &wrapper,
        )
        .await;
        // ROADMAP3 M3: an echo's prompt sits in its `prompt.md` attachment; a message's text for
        // this test = content + that file, so the echo order and wording stay readable here.
        let mut thread = Vec::new();
        for m in &messages {
            let mut text = m.content.clone();
            if let Some(a) = m.attachments.iter().find(|a| a.filename == "prompt.md") {
                text.push('\n');
                text.push_str(&download(&a.url).await);
            }
            thread.push(text);
        }
        let tid = row.as_ref().and_then(|r| r.thread_id).expect("thread");
        let ch = client
            .channel(Id::new(tid))
            .await
            .expect("thread")
            .model()
            .await
            .expect("thread model");
        // the ⏳ embed was deleted by the bot, so nothing with an embed is left in the channel
        let page = client
            .channel_messages(channel)
            .limit(50)
            .await
            .expect("list")
            .models()
            .await
            .expect("decode");
        let embeds_left = page
            .iter()
            .filter(|m| since.is_none_or(|s| m.id > s))
            .filter(|m| m.author.bot && !m.embeds.is_empty())
            .count();
        (
            since,
            posted,
            thread,
            row,
            ch.name.unwrap_or_default(),
            embeds_left,
        )
    });
    let _ = since;
    let row = row.expect("the card was stored");
    let tid = row.thread_id.expect("thread");
    let instructions = host.instructions.lock().unwrap().clone();
    println!(
        "--- S8.43 {} instruction turn(s) {:?}, {} work prompt(s), {} channel + {} thread message(s), thread {thread_name:?}, embeds left {embeds_left}, status {}; {:.1}s",
        instructions.len(),
        instructions,
        host.prompts().len(),
        posted.len(),
        thread.len(),
        row.status,
        started.elapsed().as_secs_f64()
    );
    assert_eq!(row.status, CODES_REVIEW, "{row:?}");
    assert_eq!(instructions, [wrapper.clone()]);
    assert_eq!(host.prompts().len(), 2, "triage + implement");
    assert!(
        thread_name.starts_with("[WI-42][anvil"),
        "the name is unchanged by M2: {thread_name}"
    );
    assert_eq!(embeds_left, 0, "the wait embed is deleted");
    assert!(
        !posted.iter().any(|m| m.contains("📋 WI #42")),
        "no starter: {posted:?}"
    );
    let instruction = thread
        .iter()
        .position(|t| t.contains(&format!("เข้าไปที่โฟลเดอร์ {wrapper}")))
        .unwrap_or_else(|| panic!("the instruction echo in the thread: {thread:?}"));
    let triage = thread
        .iter()
        .position(|t| t.contains("Reply with exactly one line"))
        .unwrap_or_else(|| panic!("the triage echo in the thread: {thread:?}"));
    assert!(instruction < triage, "{thread:?}");
    assert!(
        thread.iter().any(|t| t.trim() == "อ่านกฎแล้ว รอคำสั่ง"),
        "turn 0's reply is posted: {thread:?}"
    );
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let _ = out.delete_channel(Id::new(tid)).await;
    });
}

/// S8.44 (ROADMAP3 M4, 2026-11-24): the workspace repos are synced before the card. Real Discord
/// test channel + real git: `AZDO_DOCS_PATH` = a temp wrapper dir holding two clones with bare
/// origins — `cpp` one commit behind its origin, `api` with an untracked file — plus the code repo.
/// After `!work now` the wrapper's `cpp` holds the upstream commit, `api`'s file is still there,
/// and the thread's `🔄 sync:` line reads `api ⚠ dirty (fetch only) · cpp ✓ pull · clone ✓ pull`
/// before the triage echo.
#[test]
#[ignore = "live: Discord test channel + real git; run with --ignored"]
fn work_syncs_the_wrapper_repos() {
    let started = std::time::Instant::now();
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let clone = repo(tmp.path());
    let wrapper = tmp.path().join("wrapper");
    std::fs::create_dir_all(&wrapper).unwrap();
    let mk = |name: &str| -> PathBuf {
        let origin = tmp.path().join(format!("{name}.git"));
        let dir = wrapper.join(name);
        git(
            tmp.path(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        );
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                dir.to_str().unwrap(),
            ],
        );
        for (k, v) in [("user.email", "t@example.com"), ("user.name", "t")] {
            git(&dir, &["config", k, v]);
        }
        std::fs::write(dir.join("README.md"), format!("{name}\n")).unwrap();
        git(&dir, &["checkout", "-q", "-b", "main"]);
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "init"]);
        git(&dir, &["push", "-q", "-u", "origin", "main"]);
        dir
    };
    let cpp = mk("cpp");
    let api = mk("api");
    let other = tmp.path().join("other");
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            tmp.path().join("cpp.git").to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    for (k, v) in [("user.email", "t@example.com"), ("user.name", "t")] {
        git(&other, &["config", k, v]);
    }
    std::fs::write(other.join("docs.md"), "newer\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "upstream"]);
    git(&other, &["push", "-q", "origin", "main"]);
    std::fs::write(api.join("scratch.txt"), "wip\n").unwrap();

    let fake = FakeAzdo::start(board(true).handler());
    let store = store(tmp.path());
    let turn_clone = clone.clone();
    let host = Talker::new(clone.clone(), move |prompt| {
        if prompt.contains("Reply with exactly one line") {
            return "READY".into();
        }
        std::fs::write(turn_clone.join("apps/api/sync.txt"), "code\n").unwrap();
        "done".into()
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let wrapper_s = wrapper.to_string_lossy().replace('\\', "/");
    let (posted, thread, row) = rt.block_on(run_poll(
        &token,
        channel,
        &fake,
        &clone,
        store.clone(),
        host.clone(),
        true,
        &wrapper_s,
    ));
    let row = row.expect("the card was stored");
    let sync: Vec<&String> = thread
        .iter()
        .filter(|t| t.starts_with("🔄 sync: "))
        .collect();
    println!(
        "--- S8.44 posted {} channel + {} thread message(s), sync {:?}, status {}; {:.1}s",
        posted.len(),
        thread.len(),
        sync,
        row.status,
        started.elapsed().as_secs_f64()
    );
    assert_eq!(row.status, CODES_REVIEW, "{row:?}");
    assert_eq!(sync.len(), 1, "one sync line: {thread:?}");
    assert_eq!(
        sync[0],
        "🔄 sync: api ⚠ dirty (fetch only) · cpp ✓ pull · clone ✓ pull"
    );
    assert!(
        cpp.join("docs.md").exists(),
        "the behind clone fast-forwarded"
    );
    assert!(
        api.join("scratch.txt").exists(),
        "the dirty clone was left alone"
    );
    assert_eq!(
        git(&api, &["rev-parse", "origin/main"]),
        git(&api, &["rev-parse", "HEAD"]),
        "api had nothing new; fetch ran (no error cell)"
    ); // echo captions only (ROADMAP3 M3): turn 0's echo, the sync line, then the triage echo
    let sync_at = thread
        .iter()
        .position(|t| t.starts_with("🔄 sync: "))
        .unwrap();
    let echoes: Vec<usize> = thread
        .iter()
        .enumerate()
        .filter(|(_, t)| t.contains("prompt ที่ระบบส่งให้ LLM"))
        .map(|(i, _)| i)
        .collect();
    assert!(echoes.len() >= 2, "turn 0 + triage + implement: {thread:?}");
    assert!(
        echoes[0] < sync_at && sync_at < echoes[1],
        "after turn 0, before the triage turn: {thread:?}"
    );
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        if let Some(tid) = row.thread_id {
            let _ = out.delete_channel(Id::new(tid)).await;
        }
    });
}
