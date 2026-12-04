//! Session-limit backend picker (doc `docs/claude-accounts.md`). Sync state machine with injected deps: no Discord, no backend, no
//! model. The deadline driver runs on tokio with shrunk timings.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bot::claude::profile::Failover;
use bot::claude::session_limit::{
    CONTINUE_LABEL, CONTINUE_TEXT, CardEdit, DeadlineTimes, LimitDeps, LimitView, MODEL_SELECT_ID,
    Pick, SELECT_ID, SWITCH_ID, SessionLimit, claude_at, continue_embed, is_session_limit_error,
    offer_embed, partial_block, picker_enabled,
};
use twilight_model::channel::message::component::SelectMenuOption;
use twilight_model::channel::message::{Component, Embed};

const LIMIT_ERROR: &str =
    "Claude error: You've hit your session limit · resets 1:40am (Asia/Bangkok)";
const PROMPT: &str = "ไปแก้บั๊กที่ C:/r ต่อ";

pub(crate) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn none() -> Pick {
    (None, None)
}

#[derive(Default)]
pub(crate) struct Fake {
    edits: Mutex<Vec<(u64, CardEdit)>>,
    pub(crate) sent: AtomicU64,
    started: Mutex<Vec<(String, u64, Option<String>)>>,
    job_id: Mutex<String>,
    pub(crate) bound: Mutex<Vec<(u64, String)>>,
    picks: Mutex<HashMap<u64, Pick>>,
    ping_reply: Mutex<String>,
    pinged: Mutex<Vec<(String, Pick)>>,
    gone: AtomicBool,
    running: AtomicBool,
    rules: String,
    repo: Option<String>,
    /// The spare accounts the card offers, best first.
    spares: Mutex<Vec<String>>,
    /// Every `move_account(channel, dir)`.
    moved: Mutex<Vec<(u64, String)>>,
    notices: Mutex<Vec<(u64, String)>>,
    /// The view of the last posted card.
    posted: Mutex<Option<LimitView>>,
}

impl Fake {
    pub(crate) fn new() -> Arc<Self> {
        Self::with(String::new(), None)
    }

    fn with(rules: String, repo: Option<String>) -> Arc<Self> {
        let f = Fake {
            rules,
            repo,
            ..Default::default()
        };
        *f.ping_reply.lock().unwrap() = "pong".into();
        *f.job_id.lock().unwrap() = "j1".into();
        Arc::new(f)
    }

    fn last_card(&self) -> (Embed, Option<LimitView>) {
        self.edits
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|(_, e)| match e {
                CardEdit::Card { embed, view } => Some((embed.clone(), view.clone())),
                CardEdit::View(_) => None,
            })
            .expect("a card edit")
    }

    fn last_view(&self) -> LimitView {
        self.edits
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|(_, e)| match e {
                CardEdit::Card { view: Some(v), .. } | CardEdit::View(v) => Some(v.clone()),
                _ => None,
            })
            .expect("a view edit")
    }

    fn stripped(&self) -> bool {
        self.edits
            .lock()
            .unwrap()
            .iter()
            .any(|(_, e)| matches!(e, CardEdit::Card { view: None, .. }))
    }

    fn started(&self) -> Vec<(String, u64, Option<String>)> {
        self.started.lock().unwrap().clone()
    }
}

impl LimitDeps for Fake {
    fn now(&self) -> f64 {
        now()
    }
    fn display_name(&self, backend: &str) -> String {
        backend.to_string()
    }
    fn has_model_choices(&self, backend: &str) -> bool {
        matches!(backend, "agy" | "claude")
    }
    fn parse_choice(&self, backend: &str, value: &str) -> Option<Pick> {
        let (m, e) = value.split_once('|')?;
        let ok = match backend {
            "agy" => m.starts_with("gemini"),
            "claude" => !m.starts_with("gemini"),
            _ => false,
        };
        ok.then(|| (Some(m.into()), Some(e.into())))
    }
    fn backend_options(&self, _limited: &str) -> Vec<SelectMenuOption> {
        Vec::new()
    }
    fn model_options(&self, _backend: &str, _pick: &Pick) -> Vec<SelectMenuOption> {
        Vec::new()
    }
    fn has_global_rules(&self, backend: &str) -> bool {
        matches!(backend, "agy" | "claude")
    }
    fn rules_text(&self) -> String {
        self.rules.clone()
    }
    fn repo_instruction(&self, _channel_id: u64) -> Option<String> {
        self.repo.clone()
    }
    fn thread_gone(&self, _channel_id: u64) -> bool {
        self.gone.load(Ordering::SeqCst)
    }
    fn job_running(&self, _channel_id: u64) -> bool {
        self.running.load(Ordering::SeqCst)
    }
    fn thread_pick(&self, channel_id: u64) -> Pick {
        self.picks
            .lock()
            .unwrap()
            .get(&channel_id)
            .cloned()
            .unwrap_or_default()
    }
    fn apply_pick(&self, channel_id: u64, pick: &Pick) {
        self.picks.lock().unwrap().insert(channel_id, pick.clone());
    }
    fn ping(&self, channel_id: u64, backend: &str) -> String {
        let pick = self.thread_pick(channel_id);
        self.pinged.lock().unwrap().push((backend.into(), pick));
        self.ping_reply.lock().unwrap().clone()
    }
    fn start_job(&self, prompt: &str, channel_id: u64, backend: Option<&str>) -> String {
        self.started
            .lock()
            .unwrap()
            .push((prompt.into(), channel_id, backend.map(Into::into)));
        self.job_id.lock().unwrap().clone()
    }
    fn set_thread_backend(&self, channel_id: u64, backend: &str) {
        self.bound
            .lock()
            .unwrap()
            .push((channel_id, backend.into()));
    }
    fn send_card(&self, _channel_id: u64, _embed: Embed, view: LimitView) -> Option<u64> {
        *self.posted.lock().unwrap() = Some(view);
        Some(900 + self.sent.fetch_add(1, Ordering::SeqCst))
    }
    fn edit_card(&self, card: u64, edit: CardEdit) {
        self.edits.lock().unwrap().push((card, edit));
    }
    fn spares(&self, _channel_id: u64) -> Vec<String> {
        self.spares.lock().unwrap().clone()
    }
    fn move_account(&self, channel_id: u64, dir: &str) -> Option<Failover> {
        self.moved.lock().unwrap().push((channel_id, dir.into()));
        Some(Failover {
            from: "/h/.claude".into(),
            to: dir.into(),
            resumed: true,
            back: false,
        })
    }
    fn account_label(&self, dir: &str) -> String {
        format!("b@y.com - {}", dir.rsplit('/').next().unwrap())
    }
    fn notice(&self, channel_id: u64, text: &str) {
        self.notices.lock().unwrap().push((channel_id, text.into()));
    }
}

fn limiter(fake: &Arc<Fake>) -> Arc<SessionLimit> {
    SessionLimit::new(fake.clone(), true)
}

/// Arm an offer without a deadline timer (the timer parked).
fn reg(sl: &SessionLimit, cid: u64, reset_at: f64, repo: Option<&str>) -> u64 {
    sl.register(cid, reset_at, PROMPT, "claude", Some(910 + cid), repo, None)
}

fn fast() -> DeadlineTimes {
    DeadlineTimes {
        continue_delay_s: 0.01,
        poll_s: 0.02,
        max_wait_s: 600.0,
    }
}

// ── detection / offer ──────────────────────────────────────────────────────

#[test]
fn limit_error_detected_plain_error_not() {
    assert!(is_session_limit_error(LIMIT_ERROR));
    assert!(!is_session_limit_error("❌ backend died"));
    assert!(!is_session_limit_error(""));
}

#[test]
fn offer_posts_card_and_registers() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    assert!(sl.offer(101, "claude", "ทำงานต่อ", Some(now() + 3600.0), None));
    assert_eq!(fake.sent.load(Ordering::SeqCst), 1);
    let st = sl.offer_state(101).unwrap();
    assert_eq!(st.prompt, "ทำงานต่อ");
    assert!(st.reset_at > now());
    assert_eq!(st.card, Some(900));
}

const SPARE: &str = "/h/.claude-2";

fn with_spare() -> Arc<Fake> {
    let fake = Fake::new();
    *fake.spares.lock().unwrap() = vec![SPARE.into(), "/h/.claude-3".into()];
    fake
}

/// (value, label, default) of every option of the select `id`.
fn options_of(components: &[Component], id: &str) -> Vec<(String, String, bool)> {
    components
        .iter()
        .filter_map(|c| match c {
            Component::ActionRow(row) => row.components.first(),
            _ => None,
        })
        .find_map(|c| match c {
            Component::SelectMenu(m) if m.custom_id == id => m.options.clone(),
            _ => None,
        })
        .unwrap_or_default()
        .into_iter()
        .map(|o| (o.value, o.label, o.default))
        .collect()
}

#[test]
fn a_limit_with_a_spare_posts_the_card_with_claude_on_the_spare_staged_and_waits() {
    let fake = with_spare();
    let own: Pick = (Some("opus".into()), Some("high".into()));
    fake.apply_pick(120, &own);
    let sl = limiter(&fake);
    assert!(sl.offer(
        120,
        "claude",
        PROMPT,
        Some(now() + 3600.0),
        Some("half done")
    ));
    assert_eq!(fake.sent.load(Ordering::SeqCst), 1, "the card, always");
    assert!(
        fake.started().is_empty(),
        "nothing runs until the owner clicks"
    );
    assert!(
        fake.moved.lock().unwrap().is_empty(),
        "no silent account move"
    );
    let view = fake.posted.lock().unwrap().clone().expect("a card");
    assert_eq!(
        view.chosen,
        Some(claude_at(SPARE)),
        "default = Claude on the best spare"
    );
    assert_eq!(
        view.pick, own,
        "same model and effort, only the account differs"
    );
    assert!(
        view.custom_ids().contains(&SWITCH_ID),
        "▶️ shows without a select click"
    );
    let options = options_of(&view.components(fake.as_ref()), SELECT_ID);
    assert_eq!(
        options[..2],
        [
            (
                claude_at(SPARE),
                "claude · b@y.com - .claude-2".into(),
                true
            ),
            (
                claude_at("/h/.claude-3"),
                "claude · b@y.com - .claude-3".into(),
                false
            ),
        ]
    );
}

#[test]
fn a_limit_with_no_spare_posts_the_card_with_nothing_staged() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    sl.offer(121, "claude", PROMPT, Some(now() + 3600.0), None);
    let view = fake.posted.lock().unwrap().clone().expect("a card");
    assert_eq!(view.chosen, None);
    assert!(!view.custom_ids().contains(&SWITCH_ID));
}

#[test]
fn switching_to_the_staged_spare_moves_the_account_and_reruns_on_claude() {
    let fake = with_spare();
    let sl = limiter(&fake);
    sl.offer(
        122,
        "claude",
        PROMPT,
        Some(now() + 3600.0),
        Some("half done"),
    );
    assert_eq!(sl.set_limit_model(122, "sonnet|medium"), None);
    assert_eq!(sl.switch_chosen(122), None);
    assert_eq!(*fake.moved.lock().unwrap(), [(122, SPARE.to_string())]);
    assert!(
        fake.pinged.lock().unwrap().is_empty(),
        "the spare is under its cap: no ping"
    );
    assert_eq!(
        fake.thread_pick(122),
        (Some("sonnet".into()), Some("medium".into()))
    );
    let rerun = format!("{PROMPT}{}", partial_block(Some("half done")));
    assert_eq!(fake.started(), [(rerun, 122, Some("claude".to_string()))]);
    assert_eq!(
        *fake.notices.lock().unwrap(),
        [(
            122,
            "🔀 Claude account `.claude` ชน cap — ย้าย thread ไป `.claude-2` (ต่อ session เดิม)"
                .to_string()
        )]
    );
    // The card and the bound reply name the same account (one resolver: `SessionLimit::name`).
    let (running, _) = fake.last_card();
    assert!(
        running
            .title
            .unwrap()
            .contains("claude · b@y.com - .claude-2"),
        "running card names the staged spare"
    );
    sl.notify_job_result("j1", false);
    assert_eq!(*fake.bound.lock().unwrap(), [(122, "claude".to_string())]);
    let (bound, view) = fake.last_card();
    assert!(
        bound
            .title
            .unwrap()
            .contains("claude · b@y.com - .claude-2")
    );
    assert!(view.is_none(), "settled");
}

#[test]
fn a_failed_spare_rerun_re_offers_with_the_default_still_staged() {
    let fake = with_spare();
    let sl = limiter(&fake);
    sl.offer(123, "claude", PROMPT, Some(now() + 3600.0), None);
    sl.switch_chosen(123);
    sl.notify_job_result("j1", true);
    let (_, view) = fake.last_card();
    assert_eq!(view.expect("live again").chosen, Some(claude_at(SPARE)));
}

#[test]
fn offer_without_reset_time_posts_nothing() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    assert!(!sl.offer(102, "claude", "x", None, None));
    assert_eq!(fake.sent.load(Ordering::SeqCst), 0);
    assert!(sl.offer_state(102).is_none());
}

#[test]
fn second_limit_error_does_not_stack_a_card() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    sl.offer(103, "claude", "a", Some(now() + 3600.0), None);
    sl.offer(103, "claude", "b", Some(now() + 3600.0), None);
    assert_eq!(fake.sent.load(Ordering::SeqCst), 1);
    assert_eq!(sl.offer_state(103).unwrap().prompt, "a");
}

#[test]
fn master_off_posts_no_card() {
    let fake = Fake::new();
    let sl = SessionLimit::new(fake.clone(), false);
    assert!(!sl.offer(113, "claude", "p", Some(now() + 3600.0), None));
    assert_eq!(fake.sent.load(Ordering::SeqCst), 0);
    assert!(sl.offer_state(113).is_none());
}

#[test]
fn offer_with_partial_text_appends_it_to_the_retry_prompt() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    sl.offer(
        104,
        "claude",
        "แก้บั๊ก x",
        Some(now() + 3600.0),
        Some("วิเคราะห์แล้ว: บั๊กอยู่ใน foo() เพราะ bar ไม่ถูกเรียก"),
    );
    let prompt = sl.offer_state(104).unwrap().prompt;
    assert!(prompt.starts_with("แก้บั๊ก x"));
    assert!(prompt.contains("session limit mid-task"));
    assert!(prompt.contains("บั๊กอยู่ใน foo()"));
}

#[test]
fn partial_text_keeps_only_the_tail() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    let partial = format!("HEAD{}TAIL", "x".repeat(5000));
    sl.offer(105, "claude", "p", Some(now() + 3600.0), Some(&partial));
    let prompt = sl.offer_state(105).unwrap().prompt;
    assert!(prompt.contains("TAIL"));
    assert!(!prompt.contains("HEAD"));
}

// ── auto-continue switch ───────────────────────────────────────────────────

#[test]
fn past_reset_without_auto_continue_only_marks_the_card() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 110, now() - 10.0, None);
    sl.update(110, |o| o.auto_continue = false);
    sl.mark_past_reset(110);
    assert!(fake.started().is_empty());
    assert!(sl.offer_state(110).is_some());
    let (embed, view) = fake.last_card();
    assert!(embed.title.unwrap().contains("ผ่านเวลา reset"));
    assert!(view.is_some());
}

#[test]
fn notify_after_deadline_without_auto_continue_reoffers() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 111, now() - 999.0, None);
    sl.update(111, |o| {
        o.auto_continue = false;
        o.retry_backend = Some("cursor".into());
        o.retry_job_id = Some("j1".into());
    });
    sl.notify_job_result("j1", true);
    assert!(fake.started().is_empty());
    assert!(sl.offer_state(111).is_some());
    let (embed, view) = fake.last_card();
    assert!(embed.title.unwrap().contains("ล้มเหลว"));
    assert!(embed.description.unwrap().contains("บอทไม่ส่ง"));
    assert!(view.is_some());
}

#[test]
fn toggle_button_flips_mode_and_repaints() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 112, now() + 3600.0, None);
    assert!(sl.offer_state(112).unwrap().auto_continue);
    let reply = sl.toggle_auto_continue(112);
    assert!(reply.contains("ปิดแล้ว"), "{reply}");
    assert!(!sl.offer_state(112).unwrap().auto_continue);
    let (embed, view) = fake.last_card();
    assert!(embed.description.unwrap().contains("ไม่ส่ง"));
    assert!(view.is_some());
    sl.toggle_auto_continue(112);
    assert!(sl.offer_state(112).unwrap().auto_continue);
}

#[test]
fn toggle_is_refused_while_a_retry_runs() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 118, now() + 3600.0, None);
    sl.update(118, |o| o.retry_job_id = Some("j1".into()));
    assert_eq!(
        sl.toggle_auto_continue(118),
        "กำลังรันงานบน backend ที่เลือกอยู่ — สลับโหมดได้หลังผลออก"
    );
    assert!(sl.offer_state(118).unwrap().auto_continue);
}

#[test]
fn thread_toggle_sticks_across_offers() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 114, now() + 3600.0, None);
    sl.toggle_auto_continue(114);
    sl.cancel(114, "test");
    reg(&sl, 114, now() + 3600.0, None);
    assert!(!sl.offer_state(114).unwrap().auto_continue);
}

#[test]
fn continue_skips_dead_thread() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 115, now() - 10.0, None);
    fake.gone.store(true, Ordering::SeqCst);
    sl.send_continue(115);
    assert!(fake.started().is_empty());
    assert!(
        sl.offer_state(115).is_none(),
        "the offer settled instead of dispatching"
    );
}

#[test]
fn continue_prompt_is_a_resume_instruction_shown_in_full_on_the_cards() {
    assert_ne!(CONTINUE_TEXT, CONTINUE_LABEL);
    assert!(CONTINUE_TEXT.contains("where you stopped"));
    let label = format!("\"{CONTINUE_LABEL}\"");
    for embed in [
        offer_embed("claude", now() + 60.0, true, now()),
        continue_embed("claude", now()),
    ] {
        assert!(embed.description.as_deref().unwrap().contains(&label));
        let values: Vec<_> = embed.fields.iter().map(|f| f.value.as_str()).collect();
        assert_eq!(values, [CONTINUE_TEXT]);
    }
    assert!(
        offer_embed("claude", now() + 60.0, false, now())
            .fields
            .is_empty()
    );
}

// ── deadline timer ─────────────────────────────────────────────────────────

#[tokio::test]
async fn no_pick_sends_continue_after_reset() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    let serial = reg(&sl, 104, now() - 5.0, None);
    sl.clone().run_deadline(104, serial, fast()).await;
    assert_eq!(fake.started(), [(CONTINUE_TEXT.to_string(), 104, None)]);
    assert!(fake.stripped(), "terminal card strips the select");
    assert!(sl.offer_state(104).is_none());
}

#[tokio::test]
async fn timer_waits_for_its_own_retry_then_continues() {
    let fake = Fake::new();
    fake.running.store(true, Ordering::SeqCst);
    let sl = limiter(&fake);
    let serial = reg(&sl, 105, now() - 5.0, None);
    sl.update(105, |o| o.retry_job_id = Some("j1".into()));
    let task = tokio::spawn(sl.clone().run_deadline(105, serial, fast()));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        fake.started().is_empty(),
        "must not continue while the retry is running"
    );
    sl.update(105, |o| o.retry_job_id = None);
    task.await.unwrap();
    assert_eq!(fake.started(), [(CONTINUE_TEXT.to_string(), 105, None)]);
}

#[tokio::test]
async fn deadline_dispatches_despite_unrelated_channel_job() {
    let fake = Fake::new();
    fake.running.store(true, Ordering::SeqCst);
    let sl = limiter(&fake);
    let serial = reg(&sl, 130, now() - 10.0, None);
    sl.clone().run_deadline(130, serial, fast()).await;
    assert_eq!(
        fake.started().len(),
        1,
        "deadline parked on an unrelated job"
    );
    assert!(sl.offer_state(130).is_none());
}

#[tokio::test]
async fn deadline_waits_for_running_retry_then_dispatches() {
    let fake = Fake::new();
    fake.running.store(true, Ordering::SeqCst);
    let sl = limiter(&fake);
    let serial = reg(&sl, 131, now() - 10.0, None);
    sl.update(131, |o| o.retry_job_id = Some("j1".into()));
    let task = tokio::spawn(sl.clone().run_deadline(131, serial, fast()));
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        sl.offer_state(131).is_some(),
        "deadline must wait while the retry runs"
    );
    fake.running.store(false, Ordering::SeqCst);
    task.await.unwrap();
    assert_eq!(fake.started().len(), 1);
    assert!(sl.offer_state(131).is_none());
}

#[tokio::test]
async fn deadline_gives_up_waiting_after_cap() {
    let fake = Fake::new();
    fake.running.store(true, Ordering::SeqCst);
    let sl = limiter(&fake);
    let serial = reg(&sl, 132, now() - 10.0, None);
    sl.update(132, |o| o.retry_job_id = Some("j1".into()));
    let times = DeadlineTimes {
        max_wait_s: 0.05,
        ..fast()
    };
    sl.clone().run_deadline(132, serial, times).await;
    assert_eq!(fake.started().len(), 1, "deadline never got past the cap");
    assert!(sl.offer_state(132).is_none());
}

#[tokio::test]
async fn deadline_without_auto_continue_marks_past_reset() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    let serial = reg(&sl, 119, now() - 10.0, None);
    sl.update(119, |o| o.auto_continue = false);
    sl.clone().run_deadline(119, serial, fast()).await;
    assert!(fake.started().is_empty());
    assert!(sl.offer_state(119).is_some());
    assert!(fake.last_card().0.title.unwrap().contains("ผ่านเวลา reset"));
}

#[tokio::test]
async fn stale_timer_never_touches_a_newer_offer() {
    // A settled offer's timer ends on its serial, so a
    // new offer in the same thread is untouched.
    let fake = Fake::new();
    let sl = limiter(&fake);
    let old = reg(&sl, 134, now() - 10.0, None);
    sl.cancel(134, "test");
    let new = reg(&sl, 134, now() - 10.0, None);
    assert_ne!(old, new);
    sl.clone().run_deadline(134, old, fast()).await;
    assert!(fake.started().is_empty());
    assert!(sl.offer_state(134).is_some());
}

// ── picking a backend ──────────────────────────────────────────────────────

#[test]
fn pick_ping_failure_reoffers() {
    let fake = Fake::new();
    *fake.ping_reply.lock().unwrap() = "❌ connection refused".into();
    let sl = limiter(&fake);
    reg(&sl, 106, now() + 3600.0, None);
    let reply = sl.pick_backend(106, "agy", none());
    assert_eq!(
        reply.as_deref(),
        Some("❌ agy เชื่อมต่อไม่ได้ — เลือก backend อื่นได้เลย")
    );
    assert!(
        fake.started().is_empty(),
        "a failed ping must not dispatch the retry"
    );
    assert!(fake.last_card().0.title.unwrap().contains("ครั้งที่ 1"));
    let st = sl.offer_state(106).unwrap();
    assert!(st.retry_job_id.is_none());
}

#[test]
fn pick_ping_ok_retries_original_prompt() {
    let fake = Fake::new();
    *fake.job_id.lock().unwrap() = "j9".into();
    let sl = limiter(&fake);
    reg(&sl, 107, now() + 3600.0, None);
    assert_eq!(sl.pick_backend(107, "anvil", none()), None);
    let started = fake.started();
    assert_eq!(started.len(), 1);
    assert_eq!(
        started[0].0, PROMPT,
        "the original prompt is re-run verbatim"
    );
    assert_eq!(started[0].2.as_deref(), Some("anvil"));
    assert_eq!(
        sl.offer_state(107).unwrap().retry_job_id.as_deref(),
        Some("j9")
    );
    assert!(fake.last_card().0.title.unwrap().contains("ทดสอบผ่าน"));
}

#[test]
fn pick_codex_retry_prompt_carries_rules_and_repo() {
    let fake = Fake::with("RULES PAYLOAD BODY".into(), Some("C:/repo".into()));
    let sl = limiter(&fake);
    reg(&sl, 111, now() + 3600.0, None);
    sl.pick_backend(111, "codex", none());
    let started = fake.started();
    assert!(
        started[0].0.starts_with(PROMPT),
        "the original prompt is still first"
    );
    assert!(started[0].0.contains("C:/repo"));
    assert!(started[0].0.contains("RULES PAYLOAD BODY"));
    assert_eq!(started[0].2.as_deref(), Some("codex"));
}

#[test]
fn pick_gemini_retry_prompt_skips_rules_but_keeps_repo() {
    let fake = Fake::with("RULES PAYLOAD BODY".into(), Some("C:/repo".into()));
    let sl = limiter(&fake);
    reg(&sl, 112, now() + 3600.0, None);
    sl.pick_backend(112, "agy", none());
    let started = fake.started();
    assert!(started[0].0.contains("C:/repo"));
    assert!(!started[0].0.contains("RULES PAYLOAD BODY"));
    assert_eq!(started[0].2.as_deref(), Some("agy"));
}

#[test]
fn pick_after_settle_is_refused() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    assert_eq!(
        sl.pick_backend(108, "agy", none()).as_deref(),
        Some("การ์ดนี้หมดอายุหรือถูกยกเลิกไปแล้ว")
    );
}

#[test]
fn pick_on_a_dead_thread_cancels_the_offer() {
    let fake = Fake::new();
    fake.gone.store(true, Ordering::SeqCst);
    let sl = limiter(&fake);
    reg(&sl, 120, now() + 3600.0, None);
    assert_eq!(
        sl.pick_backend(120, "codex", none()).as_deref(),
        Some("thread นี้ถูกลบหรือปิดใช้งานแล้ว — ยกเลิกการเลือก")
    );
    assert!(sl.offer_state(120).is_none());
    assert!(fake.started().is_empty());
}

#[test]
fn retry_success_binds_the_backend() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 109, now() + 3600.0, None);
    sl.update(109, |o| {
        o.retry_job_id = Some("j9".into());
        o.retry_backend = Some("anvil".into());
    });
    sl.notify_job_result("j9", false);
    assert_eq!(*fake.bound.lock().unwrap(), [(109, "anvil".to_string())]);
    assert!(
        sl.offer_state(109).is_none(),
        "the offer is settled once the backend is bound"
    );
    assert!(fake.stripped());
}

#[test]
fn retry_error_before_deadline_reoffers() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 110, now() + 3600.0, None);
    sl.update(110, |o| {
        o.retry_job_id = Some("j9".into());
        o.retry_backend = Some("agy".into());
    });
    sl.notify_job_result("j9", true);
    assert!(
        fake.started().is_empty(),
        "before the reset time there is no continue yet"
    );
    assert!(fake.last_card().0.title.unwrap().contains("ครั้งที่ 1"));
    assert!(sl.offer_state(110).unwrap().retry_job_id.is_none());
}

#[test]
fn retry_error_after_deadline_sends_continue() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 111, now() - 3600.0, None);
    sl.update(111, |o| {
        o.retry_job_id = Some("j9".into());
        o.retry_backend = Some("agy".into());
    });
    sl.notify_job_result("j9", true);
    assert_eq!(fake.started(), [(CONTINUE_TEXT.to_string(), 111, None)]);
    assert!(sl.offer_state(111).is_none());
}

#[test]
fn continue_is_sent_only_once() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 112, now() - 5.0, None);
    let a = std::thread::spawn({
        let sl = sl.clone();
        move || sl.send_continue(112)
    });
    sl.send_continue(112);
    a.join().unwrap();
    assert_eq!(fake.started().len(), 1);
}

// ── cancellation: a new thread for the same repo/folder ────────────────────

#[test]
fn new_thread_same_repo_cancels_the_old_offer() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 113, now() + 3600.0, Some("C:/repo"));
    sl.note_thread_repo(114, Some("C:/repo/")); // trailing slash still matches
    assert!(sl.offer_state(113).is_none());
    assert!(fake.last_card().0.title.unwrap().contains("ยกเลิก"));
    assert!(fake.started().is_empty());
}

#[test]
fn new_thread_other_repo_leaves_the_offer() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 115, now() + 3600.0, Some("C:/repo"));
    sl.note_thread_repo(116, Some("C:/other"));
    assert!(sl.offer_state(115).is_some());
}

#[test]
fn same_thread_repo_note_is_ignored() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 117, now() + 3600.0, Some("C:/repo"));
    sl.note_thread_repo(117, Some("C:/repo"));
    assert!(sl.offer_state(117).is_some());
}

// ── model/effort pick for the chosen backend ───────────────────────────────

#[test]
fn choosing_a_backend_with_models_waits_for_the_switch_button() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 130, now() + 3600.0, None);
    assert_eq!(sl.choose_backend(130, "agy"), None);
    assert!(fake.pinged.lock().unwrap().is_empty(), "no ping before ▶️");
    assert_eq!(sl.offer_state(130).unwrap().chosen.as_deref(), Some("agy"));
    let ids = fake.last_view().custom_ids();
    assert!(
        ids.contains(&MODEL_SELECT_ID) && ids.contains(&SWITCH_ID),
        "{ids:?}"
    );
}

#[test]
fn choosing_a_backend_without_models_switches_at_once() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 131, now() + 3600.0, None);
    sl.choose_backend(131, "codex");
    let backends: Vec<_> = fake.started().into_iter().map(|s| s.2).collect();
    assert_eq!(backends, [Some("codex".to_string())]);
}

#[test]
fn switch_applies_the_pick_and_a_failed_retry_restores_the_old_one() {
    let fake = Fake::new();
    *fake.job_id.lock().unwrap() = "j7".into();
    let sl = limiter(&fake);
    let pick: Pick = (Some("gemini-pro".into()), Some("high".into()));
    let own: Pick = (Some("opus".into()), Some("high".into()));
    fake.apply_pick(132, &own);
    reg(&sl, 132, now() + 3600.0, None);
    sl.choose_backend(132, "agy");
    assert_eq!(sl.set_limit_model(132, "gemini-pro|high"), None);
    assert_eq!(sl.switch_chosen(132), None);
    assert_eq!(fake.thread_pick(132), pick);
    sl.notify_job_result("j7", true);
    assert_eq!(*fake.pinged.lock().unwrap(), [("agy".to_string(), pick)]);
    assert_eq!(fake.thread_pick(132), own);
}

#[test]
fn successful_switch_keeps_the_pick() {
    let fake = Fake::new();
    *fake.job_id.lock().unwrap() = "j8".into();
    let sl = limiter(&fake);
    reg(&sl, 133, now() + 3600.0, None);
    sl.choose_backend(133, "agy");
    sl.set_limit_model(133, "gemini-pro|high");
    sl.switch_chosen(133);
    sl.notify_job_result("j8", false);
    assert_eq!(
        fake.thread_pick(133),
        (Some("gemini-pro".into()), Some("high".into()))
    );
}

#[test]
fn foreign_model_value_is_refused() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 134, now() + 3600.0, None);
    sl.choose_backend(134, "agy");
    assert_eq!(
        sl.set_limit_model(134, "opus|high").as_deref(),
        Some("ตัวเลือกโมเดลนี้ไม่ตรงกับ backend ที่เลือกอยู่ — เลือก backend ใหม่")
    );
    assert_eq!(sl.offer_state(134).unwrap().pick, none());
}

#[test]
fn switch_without_a_chosen_backend_is_refused() {
    let fake = Fake::new();
    let sl = limiter(&fake);
    reg(&sl, 135, now() + 3600.0, None);
    assert_eq!(
        sl.switch_chosen(135).as_deref(),
        Some("เลือก backend จากเมนูก่อน")
    );
    assert!(sl.offer_state(135).unwrap().retry_job_id.is_none());
}

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

#[test]
fn picker_setting_defaults_on() {
    assert!(picker_enabled(&settings(&[])));
    assert!(!picker_enabled(&settings(&[(
        "SAENGHARNESS_SESSION_LIMIT_PICKER",
        "false"
    )])));
}
