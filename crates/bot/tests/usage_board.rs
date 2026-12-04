//! Usage dashboard driver (`bot::usage_board`): `!usagedash post` and the edit cycle over the
//! fake Discord (the dashboard `post` / `refresh` paths; the sync core is
//! pinned in `usage_dashboard.rs`).

use crate::fake;

use std::sync::{Arc, Mutex};

use bot::claude::usage::dashboard::{self, DashState, UsageDashboard, load_state, save_state};
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp};
use bot::dispatch::commands::UsageBoard;
use bot::usage_board;
use fake::{CHANNEL, Fake, Step};
use serde_json::{Value, json};
use twilight_model::id::Id;

const OWNER: u64 = 42;
const MAIN: u64 = 9;

struct NoHttp;
impl UsageHttp for NoHttp {
    fn get(&self, _url: &str, _headers: &[(&str, String)]) -> HttpReply {
        HttpReply {
            status: 500,
            body: None,
            headers: vec![],
        }
    }
}

struct Rig {
    board: Arc<UsageBoard>,
    used: Arc<Mutex<i64>>,
    clock: Arc<Mutex<f64>>,
    _tmp: tempfile::TempDir,
}

impl Rig {
    /// New numbers, past the snapshot cache.
    fn usage(&self, used: i64) {
        *self.used.lock().unwrap() = used;
        *self.clock.lock().unwrap() += 120.0;
    }
}

fn payload(used: i64) -> Value {
    json!({
        "five_hour": {"utilization": used, "resets_at": "2026-10-11T15:00:00Z"},
        "seven_day": {"utilization": 10, "resets_at": "2026-10-15T00:00:00Z"},
    })
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bot.db");
    let open = || common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
    let used = Arc::new(Mutex::new(30));
    let u = used.clone();
    let clock = Arc::new(Mutex::new(1_000.0));
    let c = clock.clone();
    let dash = UsageDashboard::new(
        Box::new(move |_force| Ok((payload(*u.lock().unwrap()), Some("max".into())))),
        Arc::new(move || *c.lock().unwrap()),
    );
    let board = Arc::new(UsageBoard {
        fetcher: Arc::new(UsageFetcher::new(
            Arc::new(NoHttp),
            open(),
            Arc::new(|| 0.0),
        )),
        dash: Some(Mutex::new(dash)),
        conn: common::store::Db::new(open()),
        channel: Some(CHANNEL),
    });
    Rig {
        _tmp: tmp,
        board,
        used,
        clock,
    }
}

fn state(board: &UsageBoard) -> Option<DashState> {
    load_state(&board.conn.conn())
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn post_sends_the_card_and_saves_it() {
    let (fake, rig) = (Fake::new(), rig());
    let out = fake::out(&fake);
    let reply = rt().block_on(usage_board::post(
        &rig.board,
        &out,
        Some("a@x - main".into()),
    ));
    let s = fake.lock();
    assert_eq!(s.sent.len(), 1, "one card sent");
    let (channel, message) = &s.sent[0];
    assert_eq!(*channel, CHANNEL);
    assert_eq!(message.embeds[0].title.as_deref(), Some("USAGE DASHBOARD"));
    assert_eq!(message.components, dashboard::components());
    let id = 1001;
    assert_eq!(reply, format!("✅ โพสต์แล้ว: <#{CHANNEL}> (message {id})"));
    assert_eq!(
        state(&rig.board),
        Some(DashState {
            channel_id: CHANNEL,
            message_id: id,
            missing_notified: false
        })
    );
}

#[test]
fn post_refuses_while_the_saved_card_exists() {
    let (fake, rig) = (Fake::new(), rig());
    let out = fake::out(&fake);
    let rt = rt();
    rt.block_on(usage_board::post(&rig.board, &out, None));
    let again = rt.block_on(usage_board::post(&rig.board, &out, None));
    assert_eq!(
        again,
        dashboard::post_exists_text(&format!("<#{CHANNEL}> (message 1001)"))
    );
    assert_eq!(fake.lock().sent.len(), 1, "no second card");
}

#[test]
fn post_reposts_when_the_saved_card_is_gone() {
    let (fake, rig) = (Fake::new(), rig());
    let out = fake::out(&fake);
    let rt = rt();
    rt.block_on(usage_board::post(&rig.board, &out, None));
    fake.lock().missing.insert(1001);
    let reply = rt.block_on(usage_board::post(&rig.board, &out, None));
    assert!(reply.starts_with("✅"), "{reply}");
    assert_eq!(state(&rig.board).unwrap().message_id, 1002);
}

#[test]
fn post_send_failure_replies_and_saves_nothing() {
    let (fake, rig) = (Fake::new(), rig());
    fake.lock().send_fail_after = Some((0, fake::http(403)));
    let reply = rt().block_on(usage_board::post(&rig.board, &fake::out(&fake), None));
    assert!(reply.starts_with("❌ โพสต์ไม่ได้"), "{reply}");
    assert_eq!(state(&rig.board), None);
}

#[test]
fn edit_cycle_edits_the_same_message_and_skips_unchanged() {
    let (fake, rig) = (Fake::new(), rig());
    let out = fake::out(&fake);
    let rt = rt();
    rt.block_on(usage_board::post(&rig.board, &out, None));
    let refresh = |force| {
        rt.block_on(usage_board::refresh(
            &rig.board,
            &out,
            None,
            force,
            Some(OWNER),
            Some(Id::new(MAIN)),
        ))
    };
    assert_eq!(refresh(false), "unchanged", "same numbers as the post");
    rig.usage(55);
    assert_eq!(refresh(false), "edited");
    let s = fake.lock();
    assert_eq!(s.sent.len(), 1, "the cycle never posts");
    assert_eq!(s.edits.len(), 1);
    let (id, edit) = &s.edits[0];
    assert_eq!(*id, 1001);
    assert_eq!(
        edit.components.as_deref(),
        Some(&dashboard::components()[..])
    );
    let five = &edit.embeds.as_ref().unwrap()[0].fields[0].value;
    assert!(five.contains("Used 55%"), "{five}");
}

#[test]
fn edit_cycle_unset_without_a_card() {
    let (fake, rig) = (Fake::new(), rig());
    let got = rt().block_on(usage_board::refresh(
        &rig.board,
        &fake::out(&fake),
        None,
        false,
        None,
        None,
    ));
    assert_eq!(got, "unset");
}

#[test]
fn gone_card_notifies_the_owner_once_in_the_main_channel() {
    let (fake, rig) = (Fake::new(), rig());
    save_state(
        &rig.board.conn.conn(),
        &DashState {
            channel_id: CHANNEL,
            message_id: 555,
            missing_notified: false,
        },
    )
    .unwrap();
    fake.on_edit(|_, _| Step::Fail(fake::http(404)));
    let out = fake::out(&fake);
    let rt = rt();
    let run = || {
        rt.block_on(usage_board::refresh(
            &rig.board,
            &out,
            None,
            false,
            Some(OWNER),
            Some(Id::new(MAIN)),
        ))
    };
    assert_eq!(run(), "missing");
    assert_eq!(run(), "missing");
    let s = fake.lock();
    assert_eq!(s.sent.len(), 1, "one notice");
    assert_eq!(s.sent[0].0, MAIN);
    assert!(s.sent[0].1.content.starts_with(&format!("<@{OWNER}> ⚠️")));
    drop(s);
    assert!(state(&rig.board).unwrap().missing_notified);
    assert_eq!(
        fake.lock().attempts.get(&555),
        Some(&1),
        "second cycle never edits"
    );
}

#[test]
fn other_edit_error_keeps_the_card() {
    let (fake, rig) = (Fake::new(), rig());
    let out = fake::out(&fake);
    let rt = rt();
    rt.block_on(usage_board::post(&rig.board, &out, None));
    rig.usage(70);
    fake.on_edit(|_, _| Step::Fail(fake::http(403)));
    let got = rt.block_on(usage_board::refresh(
        &rig.board, &out, None, false, None, None,
    ));
    assert_eq!(got, "error");
    assert!(!state(&rig.board).unwrap().missing_notified);
    assert_eq!(fake.lock().sent.len(), 1, "no notice on 403");
}
