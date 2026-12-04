//! The owner's sub-agent models card (`bot::models_card`, docs/designs/sub-agent-model-selection.md
//! "Discord card", docs/designs/sub-agent-models-per-role-cards.md): a `sub_agent_models` approval
//! request (one role) posts a 4-row card; the owner edits provider -> model -> effort (no ceiling,
//! any provider), approves (`Once` + payload) or resets; no click = the proposal runs. Discord
//! through the shared fake; the file protocol is `common::approval`.

use crate::fake;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bot::approval_card::{self, Posting, Watch};
use bot::cards::Cards;
use bot::models_card::{self, Action, Choice};
use bot::router::{Click, Router, Turn};
use bot::runner::{RunHooks, Tick};
use bot::session::SessionStore;
use common::approval::{self, Decision, DecisionKind, Request};
use fake::*;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::mpsc;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const OWNER: u64 = 42;
const THREAD: u64 = 70;
const CARD: u64 = 500;

/// Two providers: `cc` (efforts, tiers) and `ds` (no efforts). `cc_sonnet` runs `high` itself.
const CONFIG: &str = "[provider_cc]\nname = \"Claude\"\nbase_url = \"http://c\"\nefforts = \"low,medium,high,max\"\nlast_profile = \"cc_sonnet\"\n\n\
[provider_ds]\nname = \"DeepSeek\"\nbase_url = \"http://d\"\n\n\
[profile_cc]\nname = \"Opus\"\nprovider = \"cc\"\nmodel = \"opus\"\neffort = \"max\"\ntier = 3\n\n\
[profile_cc_haiku]\nname = \"Haiku\"\nprovider = \"cc\"\nmodel = \"haiku\"\neffort = \"low\"\ntier = 1\n\n\
[profile_cc_sonnet]\nname = \"Sonnet\"\nprovider = \"cc\"\nmodel = \"sonnet\"\neffort = \"high\"\ntier = 2\n\n\
[profile_ds]\nname = \"Flash\"\nprovider = \"ds\"\nmodel = \"flash\"\n";

struct Rig {
    fake: Arc<Fake>,
    sessions: Arc<SessionStore>,
    router: Router,
    _turns: mpsc::UnboundedReceiver<Turn>,
    config: PathBuf,
    _dir: TempDir,
}

impl Rig {
    fn session(&self) -> PathBuf {
        self.sessions.dir(THREAD)
    }
}

fn rig_with(config: &str) -> Rig {
    fake::log_sink();
    let dir = TempDir::new().unwrap();
    let db =
        |d: &TempDir| common::store::open(&d.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(dir.path(), "anvil", db(&dir)));
    let file = dir.path().join("config.toml");
    std::fs::write(&file, config).unwrap();
    let fake = Fake::new();
    let (sender, turns) = mpsc::unbounded_channel();
    let router = Router::new(
        new_queue(&fake),
        Arc::new(Cards::new(db(&dir))),
        Some(Id::new(CHANNEL)),
        Some(Id::new(OWNER)),
        sender,
    )
    .with_approvals(Some(sessions.clone()));
    Rig {
        fake,
        sessions,
        router,
        _turns: turns,
        config: file,
        _dir: dir,
    }
}

fn rig() -> Rig {
    rig_with(CONFIG)
}

/// The orchestrator's proposal: one role, coder on sonnet/medium.
fn request(session: &Path) -> Request {
    let r = Request {
        id: approval::new_id(),
        key: "models:coder".into(),
        tool: "set_sub_agent_models".into(),
        args_preview: "{}".into(),
        reason: "scout reads only; coder edits".into(),
        role: "orchestrator".into(),
        agent: "main".into(),
        created: approval::now_ms(),
        timeout_s: 300,
        kind: "sub_agent_models".into(),
        payload: Some(json!({
            "proposal": {"coder": {"profile": "cc_sonnet", "effort": "medium"}},
            "active": {"coder": {"profile": "cc", "effort": "max", "by": "owner"}},
            "parent": {"profile": "cc_sonnet", "provider": "cc", "model": "sonnet", "effort": "high"}
        })),
    };
    approval::write_request(session, &r).unwrap();
    r
}

async fn posted(rig: &Rig) -> Request {
    let req = request(&rig.session());
    let p = Posting::open(rig.session(), THREAD, req.id.clone());
    approval_card::post(&out(&rig.fake), true, &rig.config, &p)
        .await
        .expect("posted");
    req
}

fn click(id: &str, action: Action, value: Option<&str>, user: u64) -> Click {
    Click {
        custom_id: models_card::custom_id(id, action),
        user: Some(Id::new(user)),
        channel: Some(Id::new(THREAD)),
        parent: Some(Id::new(CHANNEL)),
        interaction: interaction(Some(bot::out::MessageRef {
            channel: Id::new(THREAD),
            message: Id::new(CARD),
        })),
        components: Vec::new(),
        v2: false,
        values: value.map(str::to_owned).into_iter().collect(),
    }
}

/// Each row's (custom id, option values, default value, disabled) for selects; buttons by id.
fn selects(components: &[Component]) -> Vec<(String, Vec<String>, Option<String>, bool)> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(r) => r.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            Component::SelectMenu(m) => {
                let options = m.options.unwrap_or_default();
                Some((
                    m.custom_id,
                    options.iter().map(|o| o.value.clone()).collect(),
                    options.iter().find(|o| o.default).map(|o| o.value.clone()),
                    m.disabled,
                ))
            }
            _ => None,
        })
        .collect()
}

fn last_edit(rig: &Rig) -> bot::out::Edit {
    rig.fake.lock().edits.last().expect("card edited").1.clone()
}

fn decision(session: &Path, id: &str) -> Option<Decision> {
    approval::read_decision(session, id).unwrap()
}

#[tokio::test]
async fn the_card_has_four_rows_and_opens_on_the_proposal() {
    let rig = rig();
    let req = posted(&rig).await;
    let state = rig.fake.lock();
    let msg = &state.sent[0].1;
    assert_eq!(msg.components.len(), 4, "exactly 4 rows");
    let s = selects(&msg.components);
    let id = |f: &str| format!("saengharness:models:{}:{f}", req.id);
    assert_eq!(s.len(), 3, "provider, model, effort");
    assert_eq!(s[0].0, id("provider"));
    assert_eq!(s[0].1, ["cc", "ds"], "providers with a resolving profile");
    assert_eq!(s[0].2.as_deref(), Some("cc"));
    assert_eq!(
        s[1].1,
        ["cc", "cc_haiku", "cc_sonnet"],
        "that provider's profiles"
    );
    assert_eq!(s[1].2.as_deref(), Some("cc_sonnet"));
    assert_eq!(s[2].1, ["low", "medium", "high", "max"]);
    assert_eq!(s[2].2.as_deref(), Some("medium"));
    let buttons = button_ids(&msg.components);
    assert_eq!(buttons, [id("approve"), id("reset")]);
    for gone in [":reject", ":role"] {
        assert!(
            !s.iter().any(|r| r.0.ends_with(gone)) && !buttons.iter().any(|b| b.ends_with(gone)),
            "no custom id ending {gone}"
        );
    }
    assert!(s.iter().all(|(_, o, _, _)| o.len() <= 25));
    assert!(id("approve").len() <= 100);
    assert!(
        msg.content.contains("scout reads only; coder edits"),
        "{}",
        msg.content
    );
}

/// Old cards (posted before the per-role split) carry `reject` / `role` custom ids: ignored.
#[test]
fn old_reject_and_role_custom_ids_parse_to_none() {
    for field in ["reject", "role"] {
        let id = format!("saengharness:models:{}:{field}", approval::new_id());
        assert_eq!(models_card::click_action(&id), None, "{id}");
    }
    let ok = models_card::custom_id(&approval::new_id(), Action::Approve);
    assert!(models_card::click_action(&ok).is_some());
}

/// A models card still pending at boot is edited to the models final text, not the generic expired line.
#[tokio::test]
async fn a_boot_expired_models_card_shows_the_models_final_text() {
    let rig = rig();
    let req = posted(&rig).await;
    let root = bot::session::sessions_dir(rig._dir.path());
    let expired = approval_card::expire_at_boot(&root, &std::collections::HashSet::new());
    assert_eq!(expired.len(), 1);
    approval_card::edit_expired(&out(&rig.fake), &expired).await;
    let state = rig.fake.lock();
    let (_, edit) = state.edits.last().expect("card edited");
    let text = edit.content.as_deref().unwrap();
    assert!(text.contains("coder: cc_sonnet/medium"), "{text}");
    assert!(!text.contains("bot restart"), "{text}");
    assert!(text.contains(&req.key), "{text}");
}

/// The final text of a card nobody clicked says the proposal runs and shows `role: profile/effort`.
#[tokio::test]
async fn timeout_and_unavailable_final_text_show_the_proposal_line() {
    let rig = rig();
    let req = posted(&rig).await;
    for kind in [DecisionKind::Timeout, DecisionKind::Unavailable] {
        for (lang, wording) in [
            (bot::i18n::Lang::En, "the proposal runs"),
            (bot::i18n::Lang::Th, "ใช้ค่าที่ orchestrator เสนอ"),
        ] {
            let _l = bot::i18n::scoped(lang);
            let text = models_card::closed_text(&rig.session(), &req, kind);
            assert!(text.contains(wording), "{kind:?} {text}");
            assert!(text.contains("coder: cc_sonnet/medium"), "{kind:?} {text}");
        }
    }
}

/// W2: three cards of one round ping the owner once; a new round pings again.
#[tokio::test]
async fn one_owner_mention_per_round_of_cards() {
    let rig = rig();
    let card = |round: &str| {
        let mut req = request(&rig.session());
        req.payload.as_mut().unwrap()["round"] = json!(round);
        models_card::open(&rig.session(), &req, &rig.config, true).unwrap()
    };
    let pings = |msgs: &[bot::out::Message]| msgs.iter().filter(|m| m.notify).count();
    let a: Vec<_> = (0..3).map(|_| card("round-a")).collect();
    assert_eq!(pings(&a), 1, "one ping across the round");
    assert!(a[0].notify, "the first card carries it");
    assert_eq!(pings(&[card("round-b")]), 1, "next round pings again");
}

/// W2: a new round prunes markers older than 24 h and keeps fresh ones.
#[tokio::test]
async fn an_old_round_marker_is_pruned_and_a_fresh_one_kept() {
    let rig = rig();
    let dir = approval::dir(&rig.session());
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("round-old.ping");
    let fresh = dir.join("round-fresh.ping");
    std::fs::File::create(&fresh).unwrap();
    let f = std::fs::File::create(&old).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600))
        .unwrap();
    let mut req = request(&rig.session());
    req.payload.as_mut().unwrap()["round"] = json!("round-new");
    models_card::open(&rig.session(), &req, &rig.config, true).unwrap();
    assert!(!old.exists(), "old marker pruned");
    assert!(fresh.exists(), "fresh marker kept");
    assert!(dir.join("round-round-new.ping").exists());
}

#[tokio::test]
async fn th_and_en_text_name_the_role_and_marker() {
    let rig = rig();
    {
        let _en = bot::i18n::scoped(bot::i18n::Lang::En);
        let req = request(&rig.session());
        let msg = models_card::open(&rig.session(), &req, &rig.config, true).unwrap();
        for part in [
            "Sub-agent model to approve: coder",
            "`coder` — Claude · Sonnet · Medium (proposed; current: cc/max)",
            "Reason:",
            "Waits until",
            "no click = the orchestrator's proposal runs",
        ] {
            assert!(msg.content.contains(part), "{part} in {}", msg.content);
        }
    }
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let req = request(&rig.session());
    let msg = models_card::open(&rig.session(), &req, &rig.config, true).unwrap();
    for part in [
        "ขออนุมัติ model ของ sub-agent: coder",
        "(เสนอ;",
        "เหตุผล:",
        "รอถึง",
        "ไม่กด = ใช้ค่าที่ orchestrator เสนอ",
    ] {
        assert!(msg.content.contains(part), "{part} in {}", msg.content);
    }
}

/// Provider pick: the provider's `last_profile` if it resolves else its first, at that profile's
/// own effort when offered; a provider with no `efforts` = one disabled `default` option; a model
/// pick resets the effort the same way; Reset brings the proposal back.
#[tokio::test(start_paused = true)]
async fn the_provider_model_effort_cascade() {
    let rig = rig();
    let req = posted(&rig).await;
    let session = rig.session();
    rig.router
        .click(click(&req.id, Action::Provider, Some("ds"), OWNER))
        .await;
    let draft = models_card::read_draft(&session, &req.id).unwrap();
    assert_eq!(
        draft.roles["coder"],
        Choice {
            profile: "ds".into(),
            effort: None
        }
    );
    let s = selects(last_edit(&rig).components.as_ref().unwrap());
    assert_eq!(s[1].1, ["ds"]);
    assert_eq!((s[2].1.len(), s[2].3), (1, true), "one disabled option");
    rig.router
        .click(click(&req.id, Action::Provider, Some("cc"), OWNER))
        .await;
    let draft = models_card::read_draft(&session, &req.id).unwrap();
    assert_eq!(
        draft.roles["coder"],
        Choice {
            profile: "cc_sonnet".into(),
            effort: Some("high".into())
        },
        "last_profile at its own effort"
    );
    rig.router
        .click(click(&req.id, Action::Model, Some("cc"), OWNER))
        .await;
    let draft = models_card::read_draft(&session, &req.id).unwrap();
    assert_eq!(draft.roles["coder"].effort.as_deref(), Some("max"));
    rig.router
        .click(click(&req.id, Action::Effort, Some("low"), OWNER))
        .await;
    let draft = models_card::read_draft(&session, &req.id).unwrap();
    assert_eq!(draft.roles["coder"].effort.as_deref(), Some("low"));
    let text = last_edit(&rig).content.unwrap();
    assert!(
        text.contains("(edited; current: cc/max)") || text.contains("(แก้แล้ว; ปัจจุบัน: cc/max)"),
        "{text}"
    );
    rig.router
        .click(click(&req.id, Action::Reset, None, OWNER))
        .await;
    let draft = models_card::read_draft(&session, &req.id).unwrap();
    assert_eq!(draft.roles, models_card::proposal(&req));
    assert!(
        decision(&session, &req.id).is_none(),
        "edits decide nothing"
    );
}

/// No ceiling and no same-provider rule on the owner: coder moves to another provider; Approve writes `Once` by the owner with `{roles, edited}`.
#[tokio::test(start_paused = true)]
async fn approve_with_cross_provider_writes_once_with_the_payload() {
    let rig = rig();
    let req = posted(&rig).await;
    let session = rig.session();
    rig.router
        .click(click(&req.id, Action::Model, Some("ds"), OWNER))
        .await;
    rig.router
        .click(click(&req.id, Action::Approve, None, OWNER))
        .await;
    let d = decision(&session, &req.id).expect("decided");
    assert_eq!((d.decision, d.by.as_str()), (DecisionKind::Once, "owner"));
    assert_eq!(
        d.payload.unwrap(),
        json!({
            "roles": {"coder": {"profile": "ds", "effort": null}},
            "edited": ["coder"]
        })
    );
    let edit = last_edit(&rig);
    assert_eq!(
        edit.components.as_deref(),
        Some(&[][..]),
        "final: no components"
    );
    assert!(edit.content.unwrap().contains("models:coder"));
}

/// UI state rule: the card and the approve check read one resolver (`offered_efforts`). A draft
/// effort the stored profile does not offer (stored `ultra` vs offered low..max) is shown nowhere
/// in the select and refused on Approve, with no decision written.
#[tokio::test(start_paused = true)]
async fn an_invalid_effort_is_refused_with_no_decision_and_both_renderers_agree() {
    let rig = rig();
    let req = posted(&rig).await;
    let session = rig.session();
    rig.router
        .click(click(&req.id, Action::Effort, Some("ultra"), OWNER))
        .await;
    let s = selects(last_edit(&rig).components.as_ref().unwrap());
    assert!(!s[2].1.contains(&"ultra".to_owned()), "{:?}", s[2]);
    assert_eq!(s[2].2, None, "no offered option is the stored ultra");
    let catalog = common::config::profiles::read(&rig.config).unwrap();
    let draft = models_card::read_draft(&session, &req.id).unwrap();
    assert!(models_card::validate(&catalog, &draft.roles).is_err());
    rig.router
        .click(click(&req.id, Action::Approve, None, OWNER))
        .await;
    assert!(decision(&session, &req.id).is_none(), "nothing written");
    let edit = last_edit(&rig);
    assert_eq!(
        edit.components.as_ref().map(Vec::len),
        Some(4),
        "card stays"
    );
    let text = edit.content.unwrap();
    assert!(text.contains("ultra") && text.contains("coder"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_non_owner_click_is_refused() {
    let rig = rig();
    let req = posted(&rig).await;
    rig.router
        .click(click(&req.id, Action::Approve, None, 999))
        .await;
    rig.router
        .click(click(&req.id, Action::Reset, None, 999))
        .await;
    assert!(decision(&rig.session(), &req.id).is_none());
    // The router's owner guard acks it; models() refuses one that reaches it too.
    assert!(rig.fake.lock().edits.is_empty());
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

/// The harness writes `Timeout` and emits `approval_decision` (by harness): the posted card is
/// edited to its final text, no components.
#[tokio::test]
async fn a_harness_timeout_edits_the_card_to_final_with_no_components() {
    let rig = rig();
    let session = rig.session();
    let req = request(&session);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut watch = Watch::new(session.clone(), THREAD, tx);
    poll(
        &mut watch,
        &format!(
            "{}\n",
            json!({"type": "approval_request", "id": req.id, "key": req.key})
        ),
    );
    let open = rx.try_recv().unwrap();
    approval_card::handle(&out(&rig.fake), true, &rig.config, &open).await;
    approval::decide(
        &session,
        &req.id,
        Decision {
            decision: DecisionKind::Timeout,
            by: "harness".into(),
            at: approval::now_ms(),
            payload: None,
        },
    )
    .unwrap();
    poll(
        &mut watch,
        &format!(
            "{}\n",
            json!({"type": "approval_decision", "id": req.id, "decision": "timeout", "by": "harness"})
        ),
    );
    let close = rx.try_recv().unwrap();
    approval_card::handle(&out(&rig.fake), true, &rig.config, &close).await;
    let state = rig.fake.lock();
    assert_eq!(
        state.sent[0].1.components.len(),
        4,
        "the models card was posted"
    );
    let (_, edit) = state.edits.last().expect("closed");
    assert_eq!(edit.components.as_deref(), Some(&[][..]));
    let text = edit.content.clone().unwrap();
    assert!(
        (text.contains("timed out") || text.contains("หมดเวลา"))
            && text.contains("models:")
            && text.contains("coder: cc_sonnet/medium"),
        "{text}"
    );
}

/// A `tool` kind request still gets the old 3-button card.
#[tokio::test]
async fn a_tool_kind_request_gets_the_three_button_card() {
    let rig = rig();
    let session = rig.session();
    let mut req = request(&session);
    req.id = approval::new_id();
    req.kind = "tool".into();
    req.key = "tool:merge_main".into();
    req.payload = None;
    approval::write_request(&session, &req).unwrap();
    let p = Posting::open(session.clone(), THREAD, req.id.clone());
    approval_card::post(&out(&rig.fake), true, &rig.config, &p)
        .await
        .unwrap();
    let state = rig.fake.lock();
    assert_eq!(
        button_ids(&state.sent[0].1.components),
        ["once", "session", "reject"].map(|c| format!("saengharness:approve:{}:{c}", req.id))
    );
}

/// Over 25 options: pages of 24 plus `More…`, which moves to the next page and wraps.
#[tokio::test(start_paused = true)]
async fn a_long_model_list_pages_by_24_and_more_wraps() {
    let mut config = String::from("[provider_cc]\nbase_url = \"http://c\"\n\n");
    for i in 0..30 {
        config.push_str(&format!(
            "[profile_m{i:02}]\nprovider = \"cc\"\nmodel = \"m{i:02}\"\n\n"
        ));
    }
    let rig = rig_with(&config);
    let session = rig.session();
    let mut req = request(&session);
    req.payload = Some(json!({"proposal": {"coder": {"profile": "m00", "effort": null}}}));
    req.key = "models:coder".into();
    approval::write_request(&session, &req).unwrap();
    let p = Posting::open(session.clone(), THREAD, req.id.clone());
    approval_card::post(&out(&rig.fake), true, &rig.config, &p)
        .await
        .unwrap();
    let first = selects(&rig.fake.lock().sent[0].1.components)[1].1.clone();
    assert_eq!(first.len(), 25);
    assert_eq!(first[0], "m00");
    assert_eq!(first[24], models_card::MORE);
    rig.router
        .click(click(
            &req.id,
            Action::Model,
            Some(models_card::MORE),
            OWNER,
        ))
        .await;
    let second = selects(last_edit(&rig).components.as_ref().unwrap())[1]
        .1
        .clone();
    assert_eq!(second.first().map(String::as_str), Some("m24"));
    assert_eq!(second.len(), 7, "6 left + More");
    rig.router
        .click(click(
            &req.id,
            Action::Model,
            Some(models_card::MORE),
            OWNER,
        ))
        .await;
    let wrapped = selects(last_edit(&rig).components.as_ref().unwrap())[1]
        .1
        .clone();
    assert_eq!(wrapped, first, "wraps to the first page");
}
