//! The owner approval card (docs/designs/anvil-soft-block-and-approval.md Part 2, Bot side): the
//! harness stdout `approval_request` line becomes a 3-button card, the owner's click persists a
//! session grant first and then writes the decision once, boot expires leftovers. Discord through
//! the shared fake; the file protocol is `common::approval`.

use crate::fake;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bot::approval_card::{self, Posting, Watch};
use bot::cards::Cards;
use bot::router::{Click, Router, Turn};
use bot::runner::{RunHooks, Tick};
use bot::session::SessionStore;
use common::approval::{self, Decision, DecisionKind, Request};
use fake::*;
use tempfile::TempDir;
use tokio::sync::mpsc;
use twilight_model::id::Id;

const OWNER: u64 = 42;
/// The turn's thread, under [`CHANNEL`].
const THREAD: u64 = 70;
const CARD: u64 = 500;
/// A tool-kind card reads no config.
const NO_CONFIG: &str = "missing/config.toml";

struct Rig {
    fake: Arc<Fake>,
    sessions: Arc<SessionStore>,
    router: Router,
    _turns: mpsc::UnboundedReceiver<Turn>,
    dir: TempDir,
}

impl Rig {
    fn session(&self) -> PathBuf {
        self.sessions.dir(THREAD)
    }
}

fn rig_owned(owner: Option<u64>) -> Rig {
    fake::log_sink();
    let dir = TempDir::new().unwrap();
    let db =
        |d: &TempDir| common::store::open(&d.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(dir.path(), "anvil", db(&dir)));
    let fake = Fake::new();
    let (sender, turns) = mpsc::unbounded_channel();
    let router = Router::new(
        new_queue(&fake),
        Arc::new(Cards::new(db(&dir))),
        Some(Id::new(CHANNEL)),
        owner.map(Id::new),
        sender,
    )
    .with_approvals(Some(sessions.clone()));
    Rig {
        fake,
        sessions,
        router,
        _turns: turns,
        dir,
    }
}

fn rig() -> Rig {
    rig_owned(Some(OWNER))
}

fn request(session: &Path, key: &str) -> Request {
    let r = Request {
        id: approval::new_id(),
        key: key.into(),
        tool: "browser".into(),
        args_preview: r#"{"url":"https://example.com/page"}"#.into(),
        reason: "check the deployed page".into(),
        role: "coder".into(),
        agent: "base3".into(),
        created: approval::now_ms(),
        timeout_s: 300,
        kind: "tool".into(),
        payload: None,
    };
    approval::write_request(session, &r).unwrap();
    r
}

fn event(r: &Request) -> String {
    serde_json::json!({"type": "approval_request", "id": r.id, "key": r.key, "tool": r.tool, "timeout_s": r.timeout_s}).to_string()
}

fn poll(hook: &mut dyn RunHooks, chunk: &str) {
    let tick = Tick {
        chunk,
        stdout_path: Path::new("nope"),
        finished: false,
        elapsed: std::time::Duration::ZERO,
    };
    hook.on_poll(&tick);
}

fn click(id: &str, choice: &str, user: u64) -> Click {
    Click {
        custom_id: format!("saengharness:approve:{id}:{choice}"),
        user: Some(Id::new(user)),
        channel: Some(Id::new(THREAD)),
        parent: Some(Id::new(CHANNEL)),
        interaction: interaction(Some(bot::out::MessageRef {
            channel: Id::new(THREAD),
            message: Id::new(CARD),
        })),
        components: Vec::new(),
        v2: false,
        values: Vec::new(),
    }
}

fn decision(session: &Path, id: &str) -> Option<Decision> {
    approval::read_decision(session, id).unwrap()
}

fn last_edit(rig: &Rig) -> String {
    let state = rig.fake.lock();
    let (_, edit) = state.edits.last().expect("card edited");
    assert_eq!(edit.components.as_deref(), Some(&[][..]), "buttons gone");
    edit.content.clone().unwrap()
}

// ---- watch + post ----

#[tokio::test]
async fn a_request_line_split_across_chunks_posts_one_card_with_three_buttons() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:browser");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut watch = Watch::new(session.clone(), THREAD, tx);
    let line = event(&req);
    let (a, b) = line.split_at(25);
    poll(
        &mut watch,
        &format!("{{\"type\":\"text\",\"text\":\"hi\"}}\n{a}"),
    );
    assert!(rx.try_recv().is_err(), "half a line posts nothing");
    poll(&mut watch, &format!("{b}\n"));
    // The same request again (a re-read) never posts a second card.
    poll(&mut watch, &format!("{line}\n"));
    let posting = rx.try_recv().expect("one posting");
    assert!(rx.try_recv().is_err(), "exactly one posting");
    assert_eq!(
        posting,
        Posting::open(session.clone(), THREAD, req.id.clone())
    );

    let sent = approval_card::post(&out(&rig.fake), true, Path::new(NO_CONFIG), &posting).await;
    assert!(sent.is_some());
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 1);
    let (channel, message) = &state.sent[0];
    assert_eq!(*channel, THREAD);
    assert_eq!(
        button_ids(&message.components),
        ["once", "session", "reject"].map(|c| format!("saengharness:approve:{}:{c}", req.id))
    );
    for part in [
        "browser",
        "bundle:browser",
        "https://example.com/page",
        "check the deployed page",
        "coder",
        "base3",
    ] {
        assert!(
            message.content.contains(part),
            "{part} in {}",
            message.content
        );
    }
    let labels: Vec<String> = message
        .components
        .iter()
        .flat_map(|c| match c {
            twilight_model::channel::message::Component::ActionRow(r) => r.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            twilight_model::channel::message::Component::Button(b) => b.label,
            _ => None,
        })
        .collect();
    assert_eq!(labels, ["Approve once", "Approve for session", "Reject"]);
    assert!(
        decision(&session, &req.id).is_none(),
        "posting decides nothing"
    );
}

#[tokio::test]
async fn a_bad_or_foreign_line_posts_nothing() {
    let rig = rig();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut watch = Watch::new(rig.session(), THREAD, tx);
    poll(
        &mut watch,
        "{\"type\":\"approval_request\",\"id\":\"../../x\"}\nnot json\n{\"type\":\"approval_wait\",\"id\":\"a\"}\n",
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn a_failed_card_post_answers_unavailable() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:browser");
    rig.fake.lock().send_fail_after = Some((0, http(500)));
    let posting = Posting::open(session.clone(), THREAD, req.id.clone());
    assert!(
        approval_card::post(&out(&rig.fake), true, Path::new(NO_CONFIG), &posting)
            .await
            .is_none()
    );
    let d = decision(&session, &req.id).expect("decided");
    assert_eq!(
        (d.decision, d.by.as_str()),
        (DecisionKind::Unavailable, "bot")
    );
}

#[tokio::test]
async fn a_card_without_an_owner_id_says_the_id_is_required() {
    let rig = rig();
    let req = request(&rig.session(), "tool:merge_main");
    let posting = Posting::open(rig.session(), THREAD, req.id);
    approval_card::post(&out(&rig.fake), false, Path::new(NO_CONFIG), &posting).await;
    let content = rig.fake.lock().sent[0].1.content.clone();
    assert!(content.contains("DISCORD_OWNER_ID"), "{content}");
}

// ---- clicks ----

#[tokio::test(start_paused = true)]
async fn an_owner_click_decides_once_and_a_second_click_shows_the_first() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "tool:merge_main");
    rig.router.click(click(&req.id, "once", OWNER)).await;
    let d = decision(&session, &req.id).expect("decided");
    assert_eq!((d.decision, d.by.as_str()), (DecisionKind::Once, "owner"));
    assert!(
        last_edit(&rig).contains("Approve once"),
        "{}",
        last_edit(&rig)
    );

    rig.router.click(click(&req.id, "reject", OWNER)).await;
    assert_eq!(
        decision(&session, &req.id).unwrap().decision,
        DecisionKind::Once
    );
    let text = last_edit(&rig);
    assert!(
        text.contains("Approve once") && text.contains("already"),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_reject_click_writes_reject() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:roblox");
    rig.router.click(click(&req.id, "reject", OWNER)).await;
    assert_eq!(
        decision(&session, &req.id).unwrap().decision,
        DecisionKind::Reject
    );
    assert!(rig.sessions.get_tools(THREAD).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_click_after_the_timeout_shows_the_timeout() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "tool:merge_main");
    let timeout = Decision {
        decision: DecisionKind::Timeout,
        by: "harness".into(),
        at: approval::now_ms(),
        payload: None,
    };
    approval::decide(&session, &req.id, timeout).unwrap();
    rig.router.click(click(&req.id, "once", OWNER)).await;
    assert_eq!(
        decision(&session, &req.id).unwrap().decision,
        DecisionKind::Timeout
    );
    let text = last_edit(&rig);
    assert!(text.contains("timed out"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn without_an_owner_id_approval_clicks_are_refused() {
    let log = captured();
    let rig = rig_owned(None);
    let session = rig.session();
    let req = request(&session, "tool:merge_main");
    rig.router.click(click(&req.id, "once", OWNER)).await;
    assert!(decision(&session, &req.id).is_none());
    assert!(
        log.borrow()
            .iter()
            .any(|l| l.contains("approval: click refused")),
        "{:?}",
        log.borrow()
    );
}

#[tokio::test(start_paused = true)]
async fn a_non_owner_click_writes_nothing() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:browser");
    rig.router.click(click(&req.id, "session", 999)).await;
    assert!(decision(&session, &req.id).is_none());
    assert!(rig.sessions.get_tools(THREAD).is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_invalid_id_touches_no_path() {
    let rig = rig();
    rig.router.click(click("..%2F..%2Fx", "once", OWNER)).await;
    assert!(!approval::dir(&rig.session()).exists());
}

// ---- session grants ----

#[tokio::test(start_paused = true)]
async fn a_session_click_on_a_bundle_unlocks_it_before_the_decision() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:browser");
    // The decision slot is blocked: the decide step fails, so the grant must already be there.
    std::fs::create_dir_all(approval::dir(&session).join(format!("{}.decision.json", req.id)))
        .unwrap();
    rig.router.click(click(&req.id, "session", OWNER)).await;
    assert_eq!(rig.sessions.get_tools(THREAD), ["browser"]);

    let rig = self::rig();
    let session = rig.session();
    let req = request(&session, "bundle:browser");
    rig.router.click(click(&req.id, "session", OWNER)).await;
    assert_eq!(rig.sessions.get_tools(THREAD), ["browser"]);
    assert_eq!(
        decision(&session, &req.id).unwrap().decision,
        DecisionKind::Session
    );
    assert_eq!(
        approval_card::turn_grants(&rig.sessions, THREAD),
        ["bundle:browser"]
    );
}

fn set_task(session: &Path, base_sha: &str) {
    let task = common::orchestrator_turn::Task {
        base_sha: base_sha.into(),
        ..Default::default()
    };
    common::orchestrator_turn::write(session, &task).unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_session_click_on_a_tool_key_is_kept_for_the_task_only() {
    let rig = rig();
    let session = rig.session();
    set_task(&session, "abc123");
    let req = request(&session, "tool:merge_main");
    rig.router.click(click(&req.id, "session", OWNER)).await;
    let grants: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(approval::dir(&session).join(approval_card::GRANTS_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(grants[0]["key"], "tool:merge_main");
    assert_eq!(grants[0]["base_sha"], "abc123");
    assert_eq!(
        decision(&session, &req.id).unwrap().decision,
        DecisionKind::Session
    );
    assert_eq!(
        approval_card::turn_grants(&rig.sessions, THREAD),
        ["tool:merge_main"]
    );
    // A handover (new task) drops it with no write.
    set_task(&session, "def456");
    assert!(approval_card::turn_grants(&rig.sessions, THREAD).is_empty());
}

/// Owner 2026-12-07: a session click on the push card holds for the whole thread (every later
/// task) until `!clear` removes the session dir.
#[tokio::test(start_paused = true)]
async fn a_session_click_on_the_push_card_lasts_the_thread_until_clear() {
    let rig = rig();
    let session = rig.session();
    set_task(&session, "abc123");
    let req = request(&session, "shell:push_in_place");
    rig.router.click(click(&req.id, "session", OWNER)).await;
    let hashed = request(&session, "shell:deploy-0123456789ab");
    rig.router.click(click(&hashed.id, "session", OWNER)).await;
    assert_eq!(
        approval_card::turn_grants(&rig.sessions, THREAD),
        ["shell:push_in_place", "shell:deploy-0123456789ab"]
    );
    // A new task keeps the push grant and drops the hashed one.
    set_task(&session, "def456");
    assert_eq!(
        approval_card::turn_grants(&rig.sessions, THREAD),
        ["shell:push_in_place"]
    );
    // A second click in the new task adds no duplicate row.
    let again = request(&session, "shell:push_in_place");
    rig.router.click(click(&again.id, "session", OWNER)).await;
    let grants: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(approval::dir(&session).join(approval_card::GRANTS_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(grants.as_array().unwrap().len(), 2, "{grants}");
    // `!clear` removes the session dir, the grant with it.
    assert!(bot::clear::remove_session_dir(&session));
    assert!(approval_card::turn_grants(&rig.sessions, THREAD).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_late_session_click_keeps_the_grant_for_the_next_turn() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:roblox");
    let timeout = Decision {
        decision: DecisionKind::Timeout,
        by: "harness".into(),
        at: approval::now_ms(),
        payload: None,
    };
    approval::decide(&session, &req.id, timeout).unwrap();
    rig.router.click(click(&req.id, "session", OWNER)).await;
    assert_eq!(rig.sessions.get_tools(THREAD), ["roblox"]);
    assert_eq!(
        decision(&session, &req.id).unwrap().decision,
        DecisionKind::Timeout
    );
    let text = last_edit(&rig);
    assert!(text.contains("next turn"), "{text}");
}

#[test]
fn a_session_grant_that_cannot_be_saved_decides_once_and_says_so() {
    let log = captured();
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:browser");
    // tools.txt as a directory: the `!tool` store cannot be written.
    std::fs::create_dir_all(session.join("tools.txt")).unwrap();
    let outcome =
        approval_card::answer(&rig.sessions, THREAD, &req.id, DecisionKind::Session, OWNER);
    assert_eq!(
        decision(&session, &req.id).unwrap().decision,
        DecisionKind::Once
    );
    assert!(rig.sessions.get_tools(THREAD).is_empty());
    assert!(
        log.borrow()
            .iter()
            .any(|l| l.contains("approval: session grant not saved")),
        "{:?}",
        log.borrow()
    );
    let text = approval_card::answered_text(&outcome);
    assert!(
        text.contains("Approve once") && text.contains("session grant"),
        "{text}"
    );
}

// ---- harness closes ----

fn decision_line(id: &str, decision: &str, by: &str) -> String {
    serde_json::json!({"type": "approval_decision", "id": id, "decision": decision, "by": by})
        .to_string()
}

#[tokio::test]
async fn a_harness_timeout_closes_the_posted_card_and_owner_lines_are_ignored() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:browser");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut watch = Watch::new(session.clone(), THREAD, tx);
    poll(&mut watch, &format!("{}\n", event(&req)));
    let posting = rx.try_recv().unwrap();
    approval_card::post(&out(&rig.fake), true, Path::new(NO_CONFIG), &posting)
        .await
        .unwrap();
    poll(
        &mut watch,
        &format!("{}\n", decision_line(&req.id, "once", "owner")),
    );
    assert!(
        rx.try_recv().is_err(),
        "an owner decision is the click's edit"
    );
    let timeout = Decision {
        decision: DecisionKind::Timeout,
        by: "harness".into(),
        at: approval::now_ms(),
        payload: None,
    };
    approval::decide(&session, &req.id, timeout).unwrap();
    poll(
        &mut watch,
        &format!("{}\n", decision_line(&req.id, "timeout", "harness")),
    );
    let close = rx.try_recv().expect("a close");
    assert_eq!(close.close, Some(DecisionKind::Timeout));
    approval_card::handle(&out(&rig.fake), true, Path::new(NO_CONFIG), &close).await;
    let state = rig.fake.lock();
    let sent_id = 1000 + state.sent.len() as u64;
    let (id, edit) = state.edits.last().expect("card edited");
    assert_eq!(*id, sent_id);
    assert_eq!(edit.components.as_deref(), Some(&[][..]), "buttons gone");
    let text = edit.content.clone().unwrap();
    assert!(text.contains("timed out"), "{text}");
}

#[tokio::test]
async fn a_close_before_the_post_finished_still_ends_closed() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "tool:merge_main");
    let timeout = Decision {
        decision: DecisionKind::Timeout,
        by: "harness".into(),
        at: approval::now_ms(),
        payload: None,
    };
    approval::decide(&session, &req.id, timeout).unwrap();
    // The close is handled first: no card ref yet, nothing to edit.
    let mut close = Posting::open(session.clone(), THREAD, req.id.clone());
    close.close = Some(DecisionKind::Timeout);
    approval_card::handle(&out(&rig.fake), true, Path::new(NO_CONFIG), &close).await;
    assert!(rig.fake.lock().edits.is_empty());
    // The post then lands: it sees the decision and closes its own card.
    let open = Posting::open(session.clone(), THREAD, req.id.clone());
    approval_card::handle(&out(&rig.fake), true, Path::new(NO_CONFIG), &open).await;
    let state = rig.fake.lock();
    let (_, edit) = state.edits.last().expect("closed after posting");
    assert_eq!(edit.components.as_deref(), Some(&[][..]));
    assert!(edit.content.as_deref().unwrap().contains("timed out"));
}

// ---- env ----

#[test]
fn approval_env_is_attended_only_for_owner_and_browser_turns() {
    use bot::dispatch::TurnKind;
    use bot::orchestrator::Mode;
    // `None` = the example config's default (`[orchestrator] bypass_approval_wait = true`).
    let settings = |bypass: Option<&'static str>| {
        let key = common::config::keys::ORCHESTRATOR_BYPASS_APPROVAL_WAIT.name;
        common::config::load(Path::new("missing/config.toml"), move |k| {
            (k == key).then_some(bypass).flatten().map(str::to_string)
        })
        .unwrap()
    };
    let env = |mode, bypass, kind| {
        bot::harness::approval_env(
            &settings(bypass),
            &["bundle:browser".into()],
            kind,
            mode,
            "",
        )
    };
    let get = |env: &[(String, String)], key: &str| {
        env.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap()
    };
    for (mode, bypass, kind, want) in [
        // An orchestrator run on an owner message bypasses the in-turn wait by default; the
        // switch gains nothing (docs/designs/task-unattended-approvals.md).
        (
            Mode::Orchestrator,
            None,
            Some(TurnKind::Owner),
            "unattended",
        ),
        (
            Mode::Orchestrator,
            Some("true"),
            Some(TurnKind::Owner),
            "unattended",
        ),
        (
            Mode::Orchestrator,
            Some("false"),
            Some(TurnKind::Owner),
            "attended",
        ),
        (Mode::Direct, None, Some(TurnKind::Owner), "attended"),
        (
            Mode::Direct,
            Some("true"),
            Some(TurnKind::Owner),
            "attended",
        ),
        (
            Mode::Orchestrator,
            None,
            Some(TurnKind::Browser),
            "attended",
        ),
        (Mode::Direct, None, Some(TurnKind::Browser), "attended"),
        (
            Mode::Orchestrator,
            None,
            Some(TurnKind::GoalLoop),
            "unattended",
        ),
        (
            Mode::Orchestrator,
            None,
            Some(TurnKind::PolicyResume),
            "unattended",
        ),
        (Mode::Orchestrator, None, Some(TurnKind::Bot), "unattended"),
        (Mode::Orchestrator, None, None, "unattended"),
    ] {
        assert_eq!(
            get(&env(mode, bypass, kind), approval::APPROVAL_MODE_ENV),
            want,
            "{mode:?} {bypass:?} {kind:?}"
        );
    }
    let e = env(Mode::Orchestrator, None, Some(TurnKind::Owner));
    assert_eq!(get(&e, approval::TOOL_GRANTS_ENV), r#"["bundle:browser"]"#);
    assert_eq!(get(&e, approval::APPROVAL_TIMEOUT_ENV), "3540");
    assert_eq!(get(&e, approval::MODELS_TIMEOUT_ENV), "180");
    assert_eq!(
        get(&e, bot::harness::APPROVAL_TOOLS_ENV),
        "bundle:browser,bundle:roblox"
    );
}

#[test]
fn approval_env_ordered_kinds_only_with_the_bypass_on() {
    use bot::dispatch::TurnKind;
    use bot::orchestrator::Mode;
    let key = common::config::keys::ORCHESTRATOR_BYPASS_APPROVAL_WAIT.name;
    let env = |mode, bypass: &'static str, prompt| {
        let settings = common::config::load(Path::new("missing/config.toml"), move |k| {
            (k == key).then(|| bypass.to_string())
        })
        .unwrap();
        bot::harness::approval_env(&settings, &[], Some(TurnKind::Owner), mode, prompt)
    };
    let ordered = |env: &[(String, String)]| {
        env.iter()
            .find(|(k, _)| k == approval::ORDERED_KINDS_ENV)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(
        ordered(&env(Mode::Orchestrator, "true", "push main then deploy")).as_deref(),
        Some("shell:push_main_non_solo,shell:deploy")
    );
    // Bypass on, nothing ordered: the var is present and empty.
    assert_eq!(
        ordered(&env(Mode::Orchestrator, "true", "fix the bug")).as_deref(),
        Some("")
    );
    assert_eq!(
        ordered(&env(Mode::Orchestrator, "false", "push main")),
        None
    );
    assert_eq!(ordered(&env(Mode::Direct, "true", "push main")), None);
}

// ---- boot ----

#[tokio::test]
async fn boot_expires_pending_requests_and_edits_their_cards() {
    let log = captured();
    let rig = rig();
    let session = rig.session();
    let req = request(&session, "bundle:browser");
    let posting = Posting::open(session.clone(), THREAD, req.id.clone());
    approval_card::post(&out(&rig.fake), true, Path::new(NO_CONFIG), &posting)
        .await
        .unwrap();
    // A thread with a live job keeps its request.
    let live_session = rig.sessions.dir(71);
    let live = request(&live_session, "tool:merge_main");

    let root = bot::session::sessions_dir(rig.dir.path());
    let expired = approval_card::expire_at_boot(&root, &HashSet::from([71]));
    assert_eq!(expired.len(), 1);
    let d = decision(&session, &req.id).expect("expired");
    assert_eq!(
        (d.decision, d.by.as_str()),
        (DecisionKind::Unavailable, "boot")
    );
    assert!(decision(&live_session, &live.id).is_none());
    assert!(
        log.borrow()
            .iter()
            .any(|l| l.contains("approval: expired at boot")),
        "{:?}",
        log.borrow()
    );

    approval_card::edit_expired(&out(&rig.fake), &expired).await;
    let state = rig.fake.lock();
    let (id, edit) = state.edits.last().expect("card edited");
    assert_eq!(*id, state.sent.len() as u64 + 1000);
    assert!(edit.content.as_deref().unwrap().contains("bundle:browser"));
}
