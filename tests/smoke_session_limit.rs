//! Live smoke S9.29 (docs/smoke-checks.md, docs/claude-accounts.md "Session-limit picker"): the
//! picker as wired in production (`SessionLimit` over `LiveLimit` over real `Jobs`, `Out` and
//! `EditQueue`). `offer` posts the card to the test channel; read back: embed title, the backend
//! select + continue toggle, no `claude` option. `choose_backend` on a backend with a model table
//! stages it; read back: model select + switch button added. `cancel` greys the card out; read
//! back: no components. Deletes the card. Unverified: a real client click, the ping-gated switch
//! and the retry turn (quota), the deadline "continue" (hours away).
//! S9.31 (owner 2026-11-04, gate C): `offer` with a spare (fake `spares`) and one harness profile
//! posts the card and starts nothing; read back: Claude on the spare first and selected
//! (`claude@<dir>`, label `Claude · <label>`), the harness profile offered, model select + ▶️
//! shown without a click, no running job. `switch_chosen` moves the account (fake `move_to`),
//! posts the 🔀 notice and starts the re-run; read back: the notice text. Unverified: a real
//! client click, the real account move (S9.30), the re-run's reply.
//! S11.74: the `LiveLimit` methods called directly on a blocking thread over the real `Out`:
//! `send_card` / `edit_card` (components-only, then terminal), `notice`, `thread_gone` (the test
//! channel is open), `thread_pick` / `apply_pick` / `repo_instruction` through the real store.
//! Read back: the card's embed title and component ids after each step, the notice text.
//! Needs `DISCORD_BOT_TOKEN` and the test channel in `.dev/config.toml`; refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_session_limit:: -- --ignored --nocapture`.

use crate::models_fake;

use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::attachments::{Attachment, Download};
use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::cards::Cards;
use bot::claude::limit_live::LiveLimit;
use bot::claude::session_limit::{
    CardEdit, LimitDeps, LimitView, MODEL_SELECT_ID, SELECT_ID, SWITCH_ID, SessionLimit, TOGGLE_ID,
    claude_at,
};
use bot::dispatch::commands::JobControl;
use bot::job_phase::JobPhases;
use bot::jobs::{Jobs, Parts, Shared};
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{LiveProgress, Settings};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::outbox::Outbox;
use bot::out::{MessageRef, Out, Twilight};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::{Limits, Snapshots};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

struct NoDownload;

impl Download for NoDownload {
    fn fetch<'a>(
        &'a self,
        _: &'a Attachment,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(async { Err("offline".to_owned()) })
    }
}

/// (custom ids, backend select values) of a posted message's components.
fn read_components(components: &[Component]) -> (Vec<String>, Vec<String>) {
    let (mut ids, mut values) = (Vec::new(), Vec::new());
    for c in components {
        match c {
            Component::ActionRow(row) => {
                let (i, v) = read_components(&row.components);
                ids.extend(i);
                values.extend(v);
            }
            Component::SelectMenu(menu) => {
                ids.push(menu.custom_id.clone());
                if menu.custom_id == SELECT_ID {
                    let options = menu.options.iter().flatten();
                    values.extend(options.map(|o| o.value.clone()));
                }
            }
            Component::Button(button) => ids.extend(button.custom_id.clone()),
            _ => {}
        }
    }
    (ids, values)
}

/// The card as Discord holds it: (embed title, custom ids, backend select values).
async fn fetch(
    http: &twilight_http::Client,
    channel: Id<ChannelMarker>,
    card: Id<MessageMarker>,
) -> (String, Vec<String>, Vec<String>) {
    let message = http
        .message(channel, card)
        .await
        .expect("read card")
        .model()
        .await
        .expect("decode card");
    let title = message
        .embeds
        .first()
        .and_then(|e| e.title.clone())
        .unwrap_or_default();
    let (ids, values) = read_components(&message.components);
    (title, ids, values)
}

/// The production picker wiring over the test channel; `tmp` and `_env` keep the stores alive.
struct Wired {
    token: String,
    channel: Id<ChannelMarker>,
    out: Out,
    jobs: Arc<Jobs>,
    live: Arc<LiveLimit>,
    limit: Arc<SessionLimit>,
    accounts: Arc<models_fake::FakeAccounts>,
    _tmp: tempfile::TempDir,
    _env: crate::scratch::Scratch,
}

/// Must run inside the tokio runtime (`LiveLimit` keeps its handle).
fn wire() -> Wired {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel: Id<ChannelMarker> = Id::new(channel.trim().parse().expect("test channel id"));

    let tmp = tempfile::tempdir().unwrap();
    let settings = config::load(&tmp.path().join("config.toml"), |_| None).unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    let procs = Arc::new(JobProcs::default());
    let phases = Arc::new(JobPhases::new());
    let snapshots = Arc::new(Snapshots::default());
    let mut env = models_fake::blank();
    models_fake::with_profiles(&mut env, &["smoke"], "", "");
    let models_fake::Env {
        models,
        accounts,
        tmp: env,
        ..
    } = env;
    // As in production: the thread overrides live in the session store.
    let models = Arc::new(bot::model_resolve::Models {
        threads: sessions.clone(),
        ..models
    });
    let rules = Arc::new(Rules::new(
        tmp.path().into(),
        tmp.path().join("home"),
        false,
        "",
        "",
    ));
    let backends = Arc::new(Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: models.clone(),
        accounts: Arc::new(NoAccounts),
        rules: rules.clone(),
        procs: procs.clone(),
        phases: phases.clone(),
        snapshots: snapshots.clone(),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(run_cli),
        memory: None,
        inject: None,
        feed: None,
    }));
    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let queue = EditQueue::new(out.clone(), Timing::default());
    let jobs = Jobs::new(Parts {
        shared: Shared {
            procs,
            phases,
            sessions: sessions.clone(),
            live: LiveProgress::new(db(), Settings::default(), queue.clone()),
            snapshots,
            pending: Arc::new(Pending::new(db())),
        },
        backend: backends,
        queue: queue.clone(),
        outbox: Arc::new(Outbox::new(db())),
        cards: Arc::new(Cards::new(db())),
        download: Arc::new(NoDownload),
        limits: Limits::default(),
    });
    let live = Arc::new(LiveLimit {
        models,
        sessions,
        rules,
        jobs: jobs.clone(),
        queue,
        rt: tokio::runtime::Handle::current(),
        cards: Default::default(),
    });
    let limit = SessionLimit::new(live.clone(), true);
    jobs.set_session_limit(limit.clone());
    Wired {
        token,
        channel,
        out,
        jobs,
        live,
        limit,
        accounts,
        _tmp: tmp,
        _env: env,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn the_session_limit_card_posts_stages_and_cancels_in_discord() {
    let Wired {
        token,
        channel,
        out,
        live,
        limit,
        ..
    } = wire();
    let cid = channel.get();
    let reset_at = live.now() + 3.0 * 3600.0;
    let l = limit.clone();
    let offered = tokio::task::spawn_blocking(move || {
        l.offer(cid, "claude", "smoke S9.29 prompt", Some(reset_at), None)
    })
    .await
    .unwrap();
    assert!(offered, "offer refused");
    let card = limit
        .offer_state(cid)
        .and_then(|o| o.card)
        .expect("card id recorded");
    let card: Id<MessageMarker> = Id::new(card);
    let http = twilight_http::Client::new(token);

    let (title, ids, values) = fetch(&http, channel, card).await;
    println!("offer: {title:?} {ids:?} {values:?}");
    let staged = values.iter().find(|b| live.has_model_choices(b)).cloned();
    let mut stage_read = None;
    if let Some(backend) = staged.clone() {
        let l = limit.clone();
        let reply = tokio::task::spawn_blocking(move || l.choose_backend(cid, &backend))
            .await
            .unwrap();
        assert_eq!(reply, None, "choose_backend refused");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let read = fetch(&http, channel, card).await;
            if read.1.iter().any(|i| i == SWITCH_ID) || Instant::now() > deadline {
                stage_read = Some(read);
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    let l = limit.clone();
    tokio::task::spawn_blocking(move || l.cancel(cid, "smoke S9.29"))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let cancelled = loop {
        let read = fetch(&http, channel, card).await;
        if read.1.is_empty() || Instant::now() > deadline {
            break read;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    println!("cancelled: {cancelled:?}");
    let _ = out
        .delete(MessageRef {
            channel,
            message: card,
        })
        .await;

    assert!(!title.is_empty(), "offer card has no embed title");
    assert_eq!(ids, [SELECT_ID, TOGGLE_ID], "offer components");
    assert!(!values.is_empty(), "backend select has no options");
    assert!(
        !values.iter().any(|v| v == "claude"),
        "limited backend offered: {values:?}"
    );
    let backend = staged.expect("no offered backend has a model table");
    let (_, staged_ids, _) = stage_read.unwrap();
    println!("staged {backend}: {staged_ids:?}");
    assert_eq!(
        staged_ids,
        [SELECT_ID, MODEL_SELECT_ID, SWITCH_ID, TOGGLE_ID],
        "staged components"
    );
    assert!(cancelled.1.is_empty(), "cancelled card kept components");
    assert_ne!(cancelled.0, title, "cancelled card kept the offer title");
}

/// The newest message in `channel` whose content starts with `prefix`, posted after `after`.
async fn find_message(
    http: &twilight_http::Client,
    channel: Id<ChannelMarker>,
    prefix: &str,
    after: Option<Id<MessageMarker>>,
) -> Option<(Id<MessageMarker>, String)> {
    let messages = http
        .channel_messages(channel)
        .limit(20)
        .await
        .expect("read channel")
        .models()
        .await
        .expect("decode messages");
    messages
        .into_iter()
        .filter(|m| after.is_none_or(|a| m.id > a))
        .find(|m| m.content.starts_with(prefix))
        .map(|m| (m.id, m.content))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn a_limit_with_a_spare_posts_the_card_with_claude_on_the_spare_staged_and_waits() {
    const SPARE: &str = "C:/u/.claude-2";
    let w = wire();
    let cid = w.channel.get();
    *w.accounts.spare_dirs.lock().unwrap() = vec![SPARE.into()];
    let http = twilight_http::Client::new(w.token.clone());
    let before = find_message(&http, w.channel, "", None).await.map(|m| m.0);
    let reset_at = w.live.now() + 3.0 * 3600.0;

    let l = w.limit.clone();
    let offered = tokio::task::spawn_blocking(move || {
        l.offer(cid, "claude", "smoke S9.31 prompt", Some(reset_at), None)
    })
    .await
    .unwrap();
    let waiting = w.jobs.running(cid);
    let card = w.limit.offer_state(cid).and_then(|o| o.card);
    let read = match card {
        Some(c) => Some(fetch_card(&http, w.channel, Id::new(c)).await),
        None => None,
    };
    println!("offered: {offered} waiting: {waiting:?} card: {read:?}");
    let l = w.limit.clone();
    let switched = tokio::task::spawn_blocking(move || l.switch_chosen(cid))
        .await
        .unwrap();
    let rerun = w.jobs.running(cid);
    let notice = find_message(&http, w.channel, "🔀", before).await;
    println!("switched: {switched:?} rerun: {rerun:?} notice: {notice:?}");

    let l = w.limit.clone();
    tokio::task::spawn_blocking(move || l.cancel(cid, "smoke S9.31"))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    while !w.jobs.running(cid).is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    for message in card
        .map(Id::new)
        .into_iter()
        .chain(notice.as_ref().map(|n| n.0))
    {
        let _ = w
            .out
            .delete(MessageRef {
                channel: w.channel,
                message,
            })
            .await;
    }

    assert!(offered, "offer refused");
    assert!(waiting.is_empty(), "a job started before the owner clicked");
    let (ids, options) = read.expect("no card posted");
    assert_eq!(
        ids,
        [SELECT_ID, MODEL_SELECT_ID, SWITCH_ID, TOGGLE_ID],
        "▶️ shows with the default staged"
    );
    let spare = claude_at(SPARE);
    assert_eq!(
        options.first(),
        Some(&(spare.clone(), "Claude · .claude-2".to_owned(), true)),
        "Claude on the spare, first and selected: {options:?}"
    );
    assert!(
        options.iter().any(|o| o.0 == "anvil:smoke" && !o.2),
        "harness profile offered: {options:?}"
    );
    assert_eq!(switched, None, "switch refused");
    assert!(!rerun.is_empty(), "no re-run job started");
    let (_, text) = notice.expect("no account notice in the channel");
    assert!(text.contains("`.claude-2`"), "notice: {text}");
    assert_eq!(
        w.accounts
            .pins
            .lock()
            .unwrap()
            .get(&cid)
            .map(String::as_str),
        Some(SPARE),
        "the pin moved"
    );
}

/// The card as Discord holds it: (custom ids, backend select (value, label, default)).
async fn fetch_card(
    http: &twilight_http::Client,
    channel: Id<ChannelMarker>,
    card: Id<MessageMarker>,
) -> (Vec<String>, Vec<(String, String, bool)>) {
    let message = http
        .message(channel, card)
        .await
        .expect("read card")
        .model()
        .await
        .expect("decode card");
    let (ids, _) = read_components(&message.components);
    let options = message
        .components
        .iter()
        .filter_map(|c| match c {
            Component::ActionRow(row) => row.components.first(),
            _ => None,
        })
        .find_map(|c| match c {
            Component::SelectMenu(m) if m.custom_id == SELECT_ID => m.options.clone(),
            _ => None,
        })
        .unwrap_or_default()
        .into_iter()
        .map(|o| (o.value, o.label, o.default))
        .collect();
    (ids, options)
}

/// Polls the card until `done(title, ids)` holds (the edit queue lands asynchronously).
async fn wait_card(
    http: &twilight_http::Client,
    channel: Id<ChannelMarker>,
    card: Id<MessageMarker>,
    done: impl Fn(&str, &[String]) -> bool,
) -> (String, Vec<String>) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (title, ids, _) = fetch(http, channel, card).await;
        if done(&title, &ids) || Instant::now() > deadline {
            return (title, ids);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn live_limit_posts_edits_and_notices_through_discord_and_the_real_store() {
    let w = wire();
    let cid = w.channel.get();
    let http = twilight_http::Client::new(w.token.clone());
    let embed = |title: &str| twilight_model::channel::message::Embed {
        author: None,
        color: None,
        description: Some("smoke S11.74".to_owned()),
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(title.to_owned()),
        url: None,
        video: None,
    };
    let view = |chosen: Option<&str>| LimitView {
        limited: "claude".to_owned(),
        spares: Vec::new(),
        chosen: chosen.map(str::to_owned),
        pick: (None, None),
        disabled: false,
    };

    let live = w.live.clone();
    let (card, notice, gone, pick_before, repo) = {
        let (v0, live2) = (view(None), live.clone());
        tokio::task::spawn_blocking(move || {
            let card = live2.send_card(cid, embed("S11.74 offer"), v0);
            let notice_at = live2.now();
            live2.notice(cid, &format!("S11.74 notice {notice_at}"));
            (
                card,
                notice_at,
                live2.thread_gone(cid),
                live2.thread_pick(cid),
                live2.repo_instruction(cid),
            )
        })
        .await
        .unwrap()
    };
    let card: Id<MessageMarker> = Id::new(card.expect("card posted"));
    let (first_title, first_ids) = wait_card(&http, w.channel, card, |_, _| true).await;

    let (staged_view, live2) = (view(Some("agy")), live.clone());
    tokio::task::spawn_blocking(move || live2.edit_card(card.get(), CardEdit::View(staged_view)))
        .await
        .unwrap();
    let (_, staged_ids) = wait_card(&http, w.channel, card, |_, ids| ids.len() == 4).await;

    let live2 = live.clone();
    tokio::task::spawn_blocking(move || {
        live2.edit_card(
            card.get(),
            CardEdit::Card {
                embed: embed("S11.74 done"),
                view: None,
            },
        )
    })
    .await
    .unwrap();
    let (done_title, done_ids) = wait_card(&http, w.channel, card, |_, ids| ids.is_empty()).await;

    let live2 = live.clone();
    let pick = (Some("opus".to_owned()), Some("high".to_owned()));
    let applied = pick.clone();
    let stored = tokio::task::spawn_blocking(move || {
        live2.apply_pick(cid, &applied);
        live2.thread_pick(cid)
    })
    .await
    .unwrap();
    let live2 = live.clone();
    tokio::task::spawn_blocking(move || live2.apply_pick(cid, &(None, None)))
        .await
        .unwrap();

    let found = find_message(&http, w.channel, &format!("S11.74 notice {notice}"), None).await;
    println!(
        "card: {first_title:?} {first_ids:?} -> {staged_ids:?} -> {done_title:?} {done_ids:?};          notice {found:?}; gone {gone}; pick {stored:?}"
    );
    for message in std::iter::once(card).chain(found.as_ref().map(|f| f.0)) {
        let _ = w
            .out
            .delete(MessageRef {
                channel: w.channel,
                message,
            })
            .await;
    }

    assert_eq!(first_title, "S11.74 offer");
    assert_eq!(first_ids, [SELECT_ID, TOGGLE_ID]);
    assert_eq!(
        staged_ids,
        [SELECT_ID, MODEL_SELECT_ID, SWITCH_ID, TOGGLE_ID],
        "components-only edit"
    );
    assert_eq!(
        done_title, "S11.74 done",
        "terminal edit repaints the embed"
    );
    assert!(done_ids.is_empty(), "terminal edit strips the components");
    assert!(found.is_some(), "notice not in the channel");
    assert!(!gone, "the test channel reads as gone");
    assert_eq!(pick_before, (None, None));
    assert_eq!(repo, None);
    assert_eq!(
        stored, pick,
        "apply_pick then thread_pick through the store"
    );
}
