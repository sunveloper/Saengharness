//! `LiveLimit`, the production `LimitDeps` of the session-limit picker (doc
//! `docs/claude-accounts.md`): Discord through the edit queue's `Out` (the fake Discord), thread
//! files through a real temp `SessionStore`, jobs through a recording `JobControl`. Every method
//! runs on a blocking thread, as `SessionLimit` drives them in production.

use crate::fake::{self, Fake, new_queue};
use crate::models_fake;

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bot::claude::limit_live::LiveLimit;
use bot::claude::profile::Failover;
use bot::claude::session_limit::{
    CardEdit, LimitDeps, LimitView, MODEL_SELECT_ID, SELECT_ID, SWITCH_ID, TOGGLE_ID,
};
use bot::dispatch::Job;
use bot::dispatch::commands::JobControl;
use bot::i18n::{Lang, scoped};
use bot::model_resolve::Models;
use bot::out::{ChannelState, DeleteButton};
use bot::session::SessionStore;
use bot::session::rules::Rules;
use tokio::sync::oneshot;
use twilight_model::channel::message::Component;

const CH: u64 = 77;
/// The `{backend}-name` the fake jobs answer for a display name.
const LIMITED: &str = "claude";

#[derive(Default)]
struct Jobs {
    running: Mutex<Vec<String>>,
    /// (backend, channel) of every ping.
    pings: Mutex<Vec<(String, u64)>>,
    /// (channel, prompt, backend) of every watched start.
    started: Mutex<Vec<(u64, String, Option<&'static str>)>>,
    /// `start_watched` answers `None` (the job manager is gone).
    gone: Mutex<bool>,
}

impl JobControl for Jobs {
    fn running(&self, _: u64) -> Vec<String> {
        self.running.lock().unwrap().clone()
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
        LIMITED.to_owned()
    }
    fn set_backend(&self, _: u64, _: &str) -> bool {
        true
    }
    fn display_name(&self, backend: &str) -> String {
        format!("{backend}-name")
    }
    fn clear_reset(&self, _: u64) {}
    fn repo(&self, _: u64) -> Option<String> {
        None
    }
    fn mute_carryover(&self, _: &str) -> bool {
        true
    }
    fn ping_new_thread(&self, backend: &str, channel: u64) -> String {
        self.pings
            .lock()
            .unwrap()
            .push((backend.to_owned(), channel));
        "pong".to_owned()
    }
    fn start_watched(&self, job: Job) -> Option<(String, oneshot::Receiver<(bool, String)>)> {
        if *self.gone.lock().unwrap() {
            return None;
        }
        self.started
            .lock()
            .unwrap()
            .push((job.channel.get(), job.prompt, job.backend));
        let (_tx, rx) = oneshot::channel();
        Some(("job-9".to_owned(), rx))
    }
}

struct Rig {
    live: Arc<LiveLimit>,
    fake: Arc<Fake>,
    jobs: Arc<Jobs>,
    sessions: Arc<SessionStore>,
    accounts: Arc<models_fake::FakeAccounts>,
    _tmp: tempfile::TempDir,
    _env: crate::scratch::Scratch,
}

/// Must run inside the tokio runtime (`LiveLimit` keeps its handle).
fn rig(payload: &str) -> Rig {
    rig_with(payload, models_fake::blank())
}

fn rig_with(payload: &str, env: models_fake::Env) -> Rig {
    fake::log_sink();
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db));
    let models_fake::Env {
        models,
        accounts,
        tmp: env_tmp,
        ..
    } = env;
    let models = Arc::new(Models {
        threads: sessions.clone(),
        ..models
    });
    let rules = Arc::new(Rules::new(
        tmp.path().into(),
        tmp.path().join("home"),
        false,
        payload,
        "",
    ));
    let fake = Fake::new();
    let jobs = Arc::new(Jobs::default());
    let live = Arc::new(LiveLimit {
        models,
        sessions: sessions.clone(),
        rules,
        jobs: jobs.clone(),
        queue: new_queue(&fake),
        rt: tokio::runtime::Handle::current(),
        cards: Default::default(),
    });
    Rig {
        live,
        fake,
        jobs,
        sessions,
        accounts,
        _tmp: tmp,
        _env: env_tmp,
    }
}

/// Runs `f` on a blocking thread, the way the picker drives `LimitDeps`.
async fn blocking<T: Send + 'static>(
    live: &Arc<LiveLimit>,
    f: impl FnOnce(&LiveLimit) -> T + Send + 'static,
) -> T {
    let live = live.clone();
    tokio::task::spawn_blocking(move || f(&live)).await.unwrap()
}

fn view(chosen: Option<&str>) -> LimitView {
    LimitView {
        limited: LIMITED.to_owned(),
        spares: Vec::new(),
        chosen: chosen.map(str::to_owned),
        pick: (None, None),
        disabled: false,
    }
}

/// (custom ids, first select placeholder) of a rendered card.
fn read(components: &[Component]) -> (Vec<String>, Option<String>) {
    let (mut ids, mut placeholder) = (Vec::new(), None);
    for c in components {
        let Component::ActionRow(row) = c else {
            panic!("top level is not a row: {c:?}")
        };
        for inner in &row.components {
            match inner {
                Component::SelectMenu(menu) => {
                    ids.push(menu.custom_id.clone());
                    placeholder = placeholder.or_else(|| menu.placeholder.clone());
                }
                Component::Button(button) => ids.extend(button.custom_id.clone()),
                other => panic!("unexpected component {other:?}"),
            }
        }
    }
    (ids, placeholder)
}

#[tokio::test(flavor = "multi_thread")]
async fn now_is_the_wall_clock_in_epoch_seconds() {
    let r = rig("");
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let now = blocking(&r.live, |l| l.now()).await;
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    assert!(before <= now && now <= after, "{before} {now} {after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn names_and_model_tables_come_from_the_jobs_and_the_model_stores() {
    let r = rig("");
    let (name, gemini, claude, harness, unknown) = blocking(&r.live, |l| {
        (
            l.display_name("agy"),
            l.has_model_choices("agy"),
            l.has_model_choices("claude"),
            l.has_model_choices("anvil"),
            l.has_model_choices("nope"),
        )
    })
    .await;
    assert_eq!(name, "agy-name");
    assert!(gemini && claude, "gemini and claude have model tables");
    assert!(!harness && !unknown, "harness and an unknown key have none");
}

#[tokio::test(flavor = "multi_thread")]
async fn parse_choice_maps_a_select_value_and_refuses_a_stale_one() {
    let r = rig("");
    let (model, default, stale, other) = blocking(&r.live, |l| {
        (
            l.parse_choice("agy", "gemini-3.8-flash|high"),
            l.parse_choice("agy", "__default__"),
            l.parse_choice("agy", "opus|high"),
            l.parse_choice("anvil", "gemini-3.8-flash|high"),
        )
    })
    .await;
    assert_eq!(
        model,
        Some((Some("gemini-3.8-flash".into()), Some("high".into())))
    );
    assert_eq!(default, Some((None, None)));
    assert_eq!(stale, None, "another backend's model id is not a pick");
    assert_eq!(other, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn backend_options_skip_the_limited_backend_and_carry_label_and_emoji() {
    let r = rig("");
    let options = blocking(&r.live, |l| l.backend_options("claude")).await;
    let seen: Vec<(&str, &str)> = options
        .iter()
        .map(|o| (o.value.as_str(), o.label.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            ("anvil", "Anvil (Recommend)"),
            ("agy", "Gemini"),
            ("grok", "Grok"),
            ("codex", "ChatGPT"),
        ]
    );
    assert!(
        options
            .iter()
            .all(|o| !o.default && o.description.is_none())
    );
    let emojis: Vec<String> = options
        .iter()
        .map(|o| match o.emoji.as_ref().expect("an emoji") {
            twilight_model::channel::message::EmojiReactionType::Unicode { name } => name.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(emojis, ["⚒️", "✨", "🌌", "🌀"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn model_options_mark_the_staged_pick_as_the_default() {
    let r = rig("");
    let (staged, unstaged) = blocking(&r.live, |l| {
        (
            l.model_options(
                "agy",
                &(Some("gemini-3.8-flash".into()), Some("high".into())),
            ),
            l.model_options("agy", &(None, None)),
        )
    })
    .await;
    let default_of =
        |options: &[twilight_model::channel::message::component::SelectMenuOption]| {
            options
                .iter()
                .filter(|o| o.default)
                .map(|o| o.value.clone())
                .collect::<Vec<_>>()
        };
    assert_eq!(default_of(&staged), ["gemini-3.8-flash|high"]);
    assert_eq!(default_of(&unstaged), ["__default__"]);
    assert_eq!(staged.len(), unstaged.len(), "same table either way");
    assert!(staged.len() > 2, "default entry plus the model ladder");
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_come_from_the_rules_store() {
    let r = rig("be brief");
    let (claude, gemini, harness, text) = blocking(&r.live, |l| {
        (
            l.has_global_rules("claude"),
            l.has_global_rules("agy"),
            l.has_global_rules("anvil"),
            l.rules_text(),
        )
    })
    .await;
    assert!(claude && gemini, "claude and gemini keep a global file");
    assert!(!harness);
    assert_eq!(text, "## AGENTS.md\nbe brief");

    let empty = rig("");
    assert_eq!(blocking(&empty.live, |l| l.rules_text()).await, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn repo_instruction_reads_the_pending_repo_file() {
    let r = rig("");
    assert_eq!(blocking(&r.live, |l| l.repo_instruction(CH)).await, None);

    r.sessions.save_pending_repo(CH, "C:/r");
    let got = blocking(&r.live, |l| l.repo_instruction(CH)).await;
    assert_eq!(got, Some(bot::dispatch::repo_instruction_prompt("C:/r")));
    assert_eq!(
        blocking(&r.live, |l| l.repo_instruction(CH + 1)).await,
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn thread_gone_is_true_for_a_closed_or_deleted_thread_only() {
    let r = rig("");
    {
        let mut state = r.fake.lock();
        state.channels.insert(1, Ok(ChannelState::Closed));
        state.channels.insert(2, Ok(ChannelState::Gone));
        state.channels.insert(3, Ok(ChannelState::Open));
        state.channels.insert(4, Err(fake::http(500)));
        state.channels.insert(5, Err(fake::http(404)));
    }
    let seen = blocking(&r.live, |l| {
        (1..=6).map(|c| l.thread_gone(c)).collect::<Vec<_>>()
    })
    .await;
    // 3 open, 4 a failed lookup (fail-open), 5 a dead channel (Out maps 404 to Gone), 6 unknown = open.
    assert_eq!(seen, [true, true, false, false, true, false]);
}

#[tokio::test(flavor = "multi_thread")]
async fn job_running_follows_the_jobs_run_list() {
    let r = rig("");
    assert!(!blocking(&r.live, |l| l.job_running(CH)).await);
    *r.jobs.running.lock().unwrap() = vec!["j1".into()];
    assert!(blocking(&r.live, |l| l.job_running(CH)).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_is_written_to_and_read_from_the_thread_files() {
    let r = rig("");
    assert_eq!(blocking(&r.live, |l| l.thread_pick(CH)).await, (None, None));

    let pick = (Some("gemini-3.8-flash".to_owned()), Some("high".to_owned()));
    let applied = pick.clone();
    blocking(&r.live, move |l| l.apply_pick(CH, &applied)).await;
    let dir = r.sessions.dir(CH);
    assert_eq!(
        std::fs::read_to_string(dir.join("model.txt"))
            .unwrap()
            .trim(),
        "gemini-3.8-flash"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("effort.txt"))
            .unwrap()
            .trim(),
        "high"
    );
    assert_eq!(blocking(&r.live, |l| l.thread_pick(CH)).await, pick);
    assert_eq!(
        r.sessions.get_model(CH).as_deref(),
        Some("gemini-3.8-flash")
    );

    // The default entry clears both overrides.
    blocking(&r.live, |l| l.apply_pick(CH, &(None, None))).await;
    assert!(!dir.join("model.txt").exists() && !dir.join("effort.txt").exists());
    assert_eq!(blocking(&r.live, |l| l.thread_pick(CH)).await, (None, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn ping_goes_through_the_jobs_pre_open_ping() {
    let r = rig("");
    let reply = blocking(&r.live, |l| l.ping(CH, "agy")).await;
    assert_eq!(reply, "pong");
    assert_eq!(*r.jobs.pings.lock().unwrap(), [("agy".to_owned(), CH)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn start_job_runs_a_one_turn_override_and_returns_the_job_id() {
    let r = rig("");
    let id = blocking(&r.live, |l| {
        l.start_job("continue please", CH, Some("Gemini"))
    })
    .await;
    let bare = blocking(&r.live, |l| l.start_job("again", CH, None)).await;
    let unknown = blocking(&r.live, |l| l.start_job("third", CH, Some("nope"))).await;
    assert_eq!([id, bare, unknown], ["job-9"; 3]);
    assert_eq!(
        *r.jobs.started.lock().unwrap(),
        [
            (CH, "continue please".to_owned(), Some("agy")),
            (CH, "again".to_owned(), None),
            (CH, "third".to_owned(), None),
        ],
        "a label maps to its key; no label or an unknown one keeps the thread's own backend"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn start_job_logs_and_returns_empty_when_the_job_manager_is_gone() {
    let r = rig("");
    *r.jobs.gone.lock().unwrap() = true;
    let (id, log) = blocking(&r.live, |l| {
        let log = fake::captured();
        let id = l.start_job("x", CH, None);
        (id, log.borrow().clone())
    })
    .await;
    assert_eq!(id, "");
    assert!(
        log.iter()
            .any(|l| l.contains("claude: watched job not started")),
        "{log:?}"
    );
    assert!(r.jobs.started.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn set_thread_backend_stores_the_backend_file() {
    let r = rig("");
    assert_eq!(r.sessions.get_backend(CH), "claude");
    blocking(&r.live, |l| l.set_thread_backend(CH, "agy")).await;
    assert_eq!(r.sessions.get_backend(CH), "agy");
    let file = std::fs::read_to_string(r.sessions.dir(CH).join("backend.txt")).unwrap();
    assert_eq!(file.trim(), "agy");
}

#[tokio::test(flavor = "multi_thread")]
async fn send_card_posts_the_embed_and_components_and_remembers_the_card() {
    let r = rig("");
    let id = blocking(&r.live, |l| {
        let _th = scoped(Lang::Th);
        l.send_card(CH, fake::embed("pick one"), view(Some("agy")))
    })
    .await
    .expect("a card id");
    assert!(id > 1000, "the id Discord gave: {id}");
    assert_eq!(r.live.cards.lock().unwrap().get(&id), Some(&CH));

    let state = r.fake.lock();
    assert_eq!(state.sent.len(), 1);
    let (channel, message) = &state.sent[0];
    assert_eq!(*channel, CH);
    assert_eq!(message.embeds, [fake::embed("pick one")]);
    assert_eq!(message.content, "");
    assert_eq!(message.delete_button, DeleteButton::Never);
    let (ids, placeholder) = read(&message.components);
    assert_eq!(ids, [SELECT_ID, MODEL_SELECT_ID, SWITCH_ID, TOGGLE_ID]);
    assert_eq!(
        placeholder.as_deref(),
        Some("เลือก backend มาทำงานต่อ (claude-name ติด limit)")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn send_card_failure_logs_and_leaves_no_card() {
    let r = rig("");
    r.fake.lock().send_fail_after = Some((0, fake::http(403)));
    let (sent, log) = blocking(&r.live, |l| {
        let log = fake::captured();
        let sent = l.send_card(CH, fake::embed("x"), view(None));
        (sent, log.borrow().clone())
    })
    .await;
    assert_eq!(sent, None);
    assert!(r.live.cards.lock().unwrap().is_empty());
    assert!(
        log.iter()
            .any(|l| l.contains("session-limit: card send failed")),
        "{log:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn edit_card_repaints_the_embed_and_components_or_only_the_components() {
    let r = rig("");
    let card = blocking(&r.live, |l| {
        l.send_card(CH, fake::embed("offer"), view(None))
    })
    .await
    .unwrap();

    // Full repaint with a view: embed and rendered components.
    let staged = view(Some("agy"));
    blocking(&r.live, move |l| {
        let _th = scoped(Lang::Th);
        l.edit_card(
            card,
            CardEdit::Card {
                embed: fake::embed("staged"),
                view: Some(staged),
            },
        )
    })
    .await;
    r.live.queue.drain(None).await;
    // Terminal card: no view strips the components.
    blocking(&r.live, move |l| {
        l.edit_card(
            card,
            CardEdit::Card {
                embed: fake::embed("done"),
                view: None,
            },
        )
    })
    .await;
    r.live.queue.drain(None).await;
    // Components only: the embed stays.
    blocking(&r.live, move |l| {
        l.edit_card(card, CardEdit::View(view(None)))
    })
    .await;
    r.live.queue.drain(None).await;

    let state = r.fake.lock();
    assert_eq!(state.edits.len(), 3);
    assert!(state.edits.iter().all(|(id, _)| *id == card));
    let ids = |i: usize| read(state.edits[i].1.components.as_ref().expect("components")).0;
    let (_, staged) = &state.edits[0];
    assert_eq!(staged.embeds, Some(vec![fake::embed("staged")]));
    assert_eq!(ids(0), [SELECT_ID, MODEL_SELECT_ID, SWITCH_ID, TOGGLE_ID]);
    let (_, done) = &state.edits[1];
    assert_eq!(done.embeds, Some(vec![fake::embed("done")]));
    assert_eq!(done.components, Some(Vec::new()));
    let (_, only) = &state.edits[2];
    assert_eq!(only.embeds, None);
    assert_eq!(ids(2), [SELECT_ID, TOGGLE_ID]);
    assert!(
        state
            .edits
            .iter()
            .all(|(_, e)| e.delete_button == DeleteButton::Never)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn edit_card_of_an_unknown_card_is_skipped_with_a_log() {
    let r = rig("");
    let log = blocking(&r.live, |l| {
        let log = fake::captured();
        l.edit_card(4040, CardEdit::View(view(None)));
        log.borrow().clone()
    })
    .await;
    r.live.queue.drain(None).await;
    assert!(r.fake.lock().edits.is_empty(), "nothing was edited");
    assert!(
        log.iter()
            .any(|l| l.contains("session-limit: card edit skipped")),
        "{log:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn spares_moves_and_labels_go_through_the_claude_accounts() {
    let r = rig("");
    *r.accounts.spare_dirs.lock().unwrap() = vec!["C:/u/.claude-2".into()];
    let (spares, moved, refused, label) = blocking(&r.live, |l| {
        (
            l.spares(CH),
            l.move_account(CH, "C:/u/.claude-2").map(|m| m.to),
            l.move_account(CH, "C:/u/.claude-9"),
            l.account_label("C:/u/.claude-2"),
        )
    })
    .await;
    assert_eq!(spares, ["C:/u/.claude-2"]);
    assert_eq!(moved.as_deref(), Some("C:/u/.claude-2"));
    assert_eq!(refused, None::<Failover>, "not a spare");
    assert_eq!(
        r.accounts.pins.lock().unwrap().get(&CH).map(String::as_str),
        Some("C:/u/.claude-2")
    );
    assert_eq!(label, ".claude-2", "the trait default: the folder");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_harness_profile_is_offered_named_and_run_with_its_profile_pinned() {
    let mut env = models_fake::blank();
    models_fake::with_profiles(&mut env, &["glm", "ds"], "", "");
    let r = rig_with("", env);
    let (options, name) = blocking(&r.live, |l| {
        (l.backend_options("claude"), l.display_name("anvil:glm"))
    })
    .await;
    let values: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
    assert_eq!(
        values,
        ["anvil", "agy", "grok", "codex", "anvil:glm", "anvil:ds"]
    );
    assert_eq!(name, "anvil-name · glm");
    blocking(&r.live, |l| l.start_job("go", CH, Some("anvil:glm"))).await;
    assert_eq!(
        r.jobs.started.lock().unwrap().last().unwrap().2,
        Some("anvil"),
        "runs the harness backend"
    );
    assert_eq!(
        r.live
            .models
            .harness_profile(Some(CH))
            .unwrap()
            .unwrap()
            .1
            .profile
            .name,
        "glm",
        "with the picked profile pinned"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn notice_posts_plain_text_to_the_thread() {
    let r = rig("");
    blocking(&r.live, |l| l.notice(CH, "🔀 moved to the spare")).await;
    let state = r.fake.lock();
    assert_eq!(state.sent.len(), 1);
    assert_eq!(state.sent[0].0, CH);
    assert_eq!(state.sent[0].1.content, "🔀 moved to the spare");
    assert!(state.sent[0].1.embeds.is_empty());
    // A plain notice keeps the default ✖ delete button (the card path opts out with Never).
    assert_eq!(state.sent[0].1.delete_button, DeleteButton::Always);
}

#[tokio::test(flavor = "multi_thread")]
async fn notice_failure_is_logged_not_raised() {
    let r = rig("");
    r.fake.lock().send_fail_after = Some((0, fake::http(403)));
    let log = blocking(&r.live, |l| {
        let log = fake::captured();
        l.notice(CH, "lost");
        log.borrow().clone()
    })
    .await;
    assert!(r.fake.lock().sent.is_empty());
    assert!(
        log.iter()
            .any(|l| l.contains("session-limit: notice send failed")),
        "{log:?}"
    );
}
