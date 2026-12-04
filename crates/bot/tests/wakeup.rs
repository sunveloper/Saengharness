//! `schedule_wakeup` edges: env gating, input coercion, store failures, notice parsing/languages.
//! The happy path and the one-per-thread rule live in `lounge.rs`.

use std::path::Path;

use bot::i18n::{self, Lang};
use bot::lounge::Lounge;
use bot::wakeup;
use serde_json::{Value, json};

fn env_of(db: &Path, channel: &str) -> impl Fn(&str) -> Option<String> + use<> {
    let db = db.to_string_lossy().into_owned();
    let channel = channel.to_string();
    move |k: &str| match k {
        wakeup::DB_ENV => Some(db.clone()),
        wakeup::CHANNEL_ENV => Some(channel.clone()),
        _ => None,
    }
}

fn error_of(v: &Value) -> String {
    v["errorMessage"]
        .as_str()
        .expect("errorMessage")
        .to_string()
}

#[test]
fn the_turn_env_needs_both_a_db_and_a_thread() {
    let db = Path::new("bot.db");
    assert!(wakeup::harness_env(Some(db), 0).is_empty());
    assert!(wakeup::harness_env(None, 7).is_empty());
    let env = wakeup::harness_env(Some(db), 7);
    assert_eq!(
        env,
        vec![
            (wakeup::DB_ENV.to_string(), "bot.db".to_string()),
            (wakeup::CHANNEL_ENV.to_string(), "7".to_string()),
        ]
    );
}

#[test]
fn the_schema_names_the_tool_and_its_required_fields() {
    let (name, description, schema) = wakeup::schema();
    assert_eq!(name, wakeup::TOOL);
    assert!(description.contains("60 to 604800"), "{description}");
    // Owner 2026-11-08: "use it to check back ... instead of waiting" was read as a licence to
    // schedule while the turn only waited for the owner (thread TH09, two turns).
    assert!(
        description.contains("Never schedule a wakeup to wait for the user"),
        "{description}"
    );
    // Owner 2026-11-09: the model is told every wakeup waits for the user's confirmation.
    assert!(
        description.contains("The user must confirm every wakeup on a card first"),
        "{description}"
    );
    // Owner 2026-11-17 (thread TH17): a wakeup was scheduled to check on 4
    // background agents the turn end then killed.
    assert!(
        description.contains("killed when the turn ends, so a wakeup cannot check on it"),
        "{description}"
    );
    assert_eq!(schema["required"], json!(["delay_seconds", "prompt"]));
    assert_eq!(schema["properties"]["delay_seconds"]["maximum"], 604_800);
}

#[test]
fn a_missing_db_or_thread_is_an_error_result_not_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let input = json!({"delay_seconds": 60, "prompt": "x"});
    let blank_db = |k: &str| (k == wakeup::DB_ENV).then(|| "   ".to_string());
    assert!(error_of(&wakeup::call(&input, &blank_db, 0.0)).contains("no scheduler"));
    for channel in ["", "abc", "4.5"] {
        let env = env_of(&db, channel);
        let err = error_of(&wakeup::call(&input, &env, 0.0));
        assert!(err.contains("no thread"), "{channel:?}: {err}");
    }
    assert!(!db.exists(), "nothing opened the store");
}

#[test]
fn a_fractional_delay_rounds_and_a_non_number_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let env = env_of(&db, " 5 ");
    let out = wakeup::call(&json!({"delay_seconds": 89.6, "prompt": "p"}), &env, 100.0);
    assert_eq!(out["inSeconds"], 90, "{out}");
    assert_eq!(out["runsAt"], 190.0, "{out}");
    assert!(out["message"].as_str().unwrap().contains("90 s"), "{out}");
    let tasks = Lounge::open(&db).unwrap().tasks().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!((tasks[0].channel_id, tasks[0].once), (5, true));

    let text = wakeup::call(&json!({"delay_seconds": "90", "prompt": "p"}), &env, 0.0);
    assert_eq!(error_of(&text), "delay_seconds must be an integer");
    let over = json!({"delay_seconds": wakeup::MAX_DELAY_SECONDS + 1, "prompt": "p"});
    assert!(error_of(&wakeup::call(&over, &env, 0.0)).contains("between 60 and 604800"));
    let edge = json!({"delay_seconds": wakeup::MAX_DELAY_SECONDS, "prompt": "p"});
    assert!(wakeup::call(&edge, &env, 0.0).get("taskId").is_some());
}

#[test]
fn an_unopenable_store_is_an_error_result() {
    let dir = tempfile::tempdir().unwrap();
    // A directory where the DB file should be.
    let env = env_of(dir.path(), "5");
    let out = wakeup::call(&json!({"delay_seconds": 60, "prompt": "p"}), &env, 0.0);
    assert!(
        error_of(&out).starts_with("scheduler store unavailable: "),
        "{out}"
    );
}

#[test]
fn a_store_that_refuses_the_insert_is_an_error_result() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    drop(Lounge::open(&db).unwrap());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER no_wakeups BEFORE INSERT ON scheduled_tasks
             BEGIN SELECT RAISE(ABORT, 'wakeups frozen'); END;",
        )
        .unwrap();
    let env = env_of(&db, "5");
    let out = wakeup::call(&json!({"delay_seconds": 60, "prompt": "p"}), &env, 0.0);
    let err = error_of(&out);
    assert!(
        err.starts_with("scheduler store failed: ") && err.contains("wakeups frozen"),
        "{err}"
    );
    assert!(Lounge::open(&db).unwrap().tasks().unwrap().is_empty());
}

#[test]
fn call_now_stamps_the_current_time() {
    let dir = tempfile::tempdir().unwrap();
    let env = env_of(&dir.path().join("bot.db"), "5");
    let before = bot::lounge::now();
    let out = wakeup::call_now(&json!({"delay_seconds": 120, "prompt": "p"}), &env);
    let after = bot::lounge::now();
    let runs_at = out["runsAt"].as_f64().expect("runsAt");
    assert!(
        (before + 120.0..=after + 120.0).contains(&runs_at),
        "{runs_at} not in [{before}, {after}] + 120"
    );
}

#[test]
fn a_marker_carries_trimmed_fields_and_empty_ones_stay_empty() {
    let input = json!({"prompt": "  go  ", "reason": " why "});
    let line = wakeup::marker(&input, &json!({"taskId": 3, "runsAt": 5.5})).unwrap();
    let body: Value = serde_json::from_str(line.strip_prefix(wakeup::MARK).unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"taskId": 3, "runsAt": 5.5, "reason": "why", "prompt": "go"})
    );
    assert_eq!(
        wakeup::last_marker(&line),
        Some((3, 5.5, "why".to_string()))
    );
    let bare = wakeup::marker(&json!({}), &json!({"runsAt": 1.0})).unwrap();
    assert!(
        bare.contains(r#""reason":"""#) && bare.contains(r#""prompt":"""#),
        "{bare}"
    );
    assert!(wakeup::marker(&input, &json!({"runsAt": "soon"})).is_none());
}

#[test]
fn a_garbled_or_incomplete_marker_gives_no_notice() {
    let bad_json = format!("{}{{not json", wakeup::MARK);
    assert!(wakeup::notice(&bad_json, 0.0).is_none());
    let no_time = format!("{}{}", wakeup::MARK, json!({"reason": "r"}));
    assert!(wakeup::notice(&no_time, 0.0).is_none());
    // The newest line decides: a good older marker does not rescue a broken newer one.
    let good = wakeup::marker(&json!({"prompt": "x"}), &json!({"runsAt": 100.0})).unwrap();
    assert!(wakeup::notice(&format!("{good}\n{bad_json}\n"), 0.0).is_none());
    assert!(wakeup::notice("", 0.0).is_none());
}

#[test]
fn the_notice_speaks_the_ui_language() {
    let line = wakeup::marker(
        &json!({"prompt": "p", "reason": "check CI"}),
        &json!({"runsAt": 4600.0}),
    )
    .unwrap();
    let clock = bot::live_progress::clock(4600.0);
    {
        let _en = i18n::scoped(Lang::En);
        let en = wakeup::notice(&line, 1000.0).unwrap();
        assert_eq!(
            en,
            format!(
                "⏰ Wakeup requested — runs at {clock} (in 1h0m0s) only after you press ✅ on the card: check CI"
            )
        );
    }
    let _th = i18n::scoped(Lang::Th);
    let th = wakeup::notice(&line, 1000.0).unwrap();
    assert_eq!(
        th,
        format!("⏰ ขอตั้ง wakeup — รันตอน {clock} (อีก 1h0m0s) หลังคุณกด ✅ บนการ์ดเท่านั้น: check CI")
    );
}

#[test]
fn a_notice_without_a_reason_shows_the_prompt_head_only() {
    let _en = i18n::scoped(Lang::En);
    let prompt = "é".repeat(250);
    let line = wakeup::marker(&json!({"prompt": prompt}), &json!({"runsAt": 100.0})).unwrap();
    let notice = wakeup::notice(&line, 40.0).unwrap();
    assert!(
        notice.ends_with(&format!(": {}", "é".repeat(200))),
        "{notice}"
    );
    // A marker with no text fields at all still announces the time.
    let bare = format!("{}{}", wakeup::MARK, json!({"runsAt": 100.0}));
    assert!(
        wakeup::notice(&bare, 40.0)
            .unwrap()
            .ends_with("on the card: ")
    );
}

/// Owner 2026-11-09: the tool result tells the model the wakeup waits for the owner's ✅, and the
/// row is unconfirmed until then.
#[test]
fn a_call_leaves_an_unconfirmed_row_and_says_it_awaits_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let out = wakeup::call(
        &json!({"delay_seconds": 60, "prompt": "p"}),
        &env_of(&db, "5"),
        0.0,
    );
    let message = out["message"].as_str().unwrap();
    assert!(
        message.contains("only after the user confirms"),
        "{message}"
    );
    let id = out["taskId"].as_i64().unwrap();
    assert!(message.contains(&format!("w{id}")), "{message}");
    let task = Lounge::open(&db).unwrap().task(id).unwrap().unwrap();
    assert_eq!(task.state, bot::lounge::WAKE_ASKED);
}

#[test]
fn ids_clicks_and_texts_round_trip() {
    let _en = i18n::scoped(Lang::En);
    assert_eq!(wakeup::short_id(7), "w7");
    for good in ["w7", "W7", " 7 "] {
        assert_eq!(wakeup::parse_id(good), Some(7), "{good}");
    }
    for bad in ["", "w", "wx", "0", "-3"] {
        assert_eq!(wakeup::parse_id(bad), None, "{bad}");
    }
    assert_eq!(
        wakeup::click_action("saengharness:wakeup:ok:7"),
        Some((true, 7))
    );
    assert_eq!(
        wakeup::click_action("saengharness:wakeup:no:7"),
        Some((false, 7))
    );
    assert_eq!(wakeup::click_action("saengharness:wakeup:maybe:7"), None);
    assert_eq!(wakeup::click_action("saengharness:wakeup:ok:x"), None);
    assert_eq!(wakeup::click_action("saengharness:tool:ok:7"), None);

    let dir = tempfile::tempdir().unwrap();
    let store = Lounge::open(&dir.path().join("bot.db")).unwrap();
    let asked = store.create_wakeup(5, "check CI", 600, 1000.0).unwrap();
    let card = wakeup::card(&asked, "", 1000.0);
    assert!(
        card.content.contains(&format!("`w{}`", asked.id)) && card.content.contains("> check CI"),
        "{}",
        card.content
    );
    let armed = store.confirm_wakeup(asked.id, 1000.0).unwrap().unwrap();
    let set = wakeup::answered_text(Some(&armed), true, armed.id);
    assert!(
        set.contains(&format!("!wakeup cancel w{}", armed.id)),
        "{set}"
    );
    assert!(wakeup::answered_text(Some(&armed), false, armed.id).contains("rejected"));
    assert!(wakeup::answered_text(None, true, 9).contains("no longer waiting"));

    let list = wakeup::list_text(&store.live_wakeups(Some(5)).unwrap(), 1000.0);
    assert!(
        list.contains(&format!("`w{}` set", armed.id)) && list.contains("!wakeup cancel w<id>"),
        "{list}"
    );
    assert!(wakeup::list_text(&[], 0.0).contains("No pending wakeup"));
    assert!(wakeup::cancel_text("zz", None).contains("Use `!wakeup cancel w<id>`"));
    assert!(wakeup::cancel_text("w9", None).contains("No pending wakeup `w9`"));
    let stopped = store
        .stop_wakeup(armed.id, bot::lounge::WAKE_CANCELLED)
        .unwrap()
        .unwrap();
    let cancelled = wakeup::cancel_text(&format!("w{}", armed.id), Some(&stopped));
    assert!(
        cancelled.contains("cancelled") && cancelled.contains("next message"),
        "{cancelled}"
    );
}

/// Owner 2026-11-09 (gate B): the stopped wakeups ride the owner's next thread message as one
/// English block, once; no note = the text as it is.
#[test]
fn notes_ride_the_next_message_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Lounge::open(&dir.path().join("bot.db")).unwrap();
    assert_eq!(wakeup::with_notes(&store, 5, "hi".into()), "hi");
    let a = store.create_wakeup(5, "check CI", 600, 1000.0).unwrap();
    store.stop_wakeup(a.id, bot::lounge::WAKE_REJECTED).unwrap();
    let b = store.create_wakeup(5, "poll deploy", 600, 1000.0).unwrap();
    store.confirm_wakeup(b.id, 1000.0).unwrap();
    store
        .stop_wakeup(b.id, bot::lounge::WAKE_CANCELLED)
        .unwrap();
    let c = store.create_wakeup(5, "late", 60, 1000.0).unwrap();
    store.expire_wakeup(c.id).unwrap();
    let text = wakeup::with_notes(&store, 5, "hi".into());
    assert!(text.starts_with("[Wakeup update"), "{text}");
    assert!(text.ends_with("\n\nhi"), "{text}");
    for want in [
        format!(
            "w{}: rejected on the confirm card. Its prompt was: check CI",
            a.id
        ),
        format!(
            "w{}: cancelled by the owner. Its prompt was: poll deploy",
            b.id
        ),
        format!("w{}: not confirmed before its run time", c.id),
    ] {
        assert!(text.contains(&want), "{want}\n{text}");
    }
    assert_eq!(wakeup::with_notes(&store, 5, "again".into()), "again");
    assert!(wakeup::notes_block(&[]).is_none());
}

#[test]
fn a_store_that_cannot_hand_out_notes_keeps_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let store = Lounge::open(&db).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("DROP TABLE scheduled_tasks;")
        .unwrap();
    assert_eq!(wakeup::with_notes(&store, 5, "hi".into()), "hi");
}
