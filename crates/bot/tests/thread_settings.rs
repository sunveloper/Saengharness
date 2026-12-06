//! Thread settings card, phase 1 (docs/designs/thread-settings.md D1-D5): the store, the one
//! mode resolver, the card and its custom ids. The hold / Start / router flow lives in
//! `jobs.rs` (`thread_settings_*`), the two-renderer check in `backends.rs`.

use bot::dispatch::TurnKind;
use bot::orchestrator::Mode;
use bot::thread_settings::{
    Choice, Control, Lock, Parked, Stored, card, custom_id, hold, load, lock, parks, parse,
    resolve, save, start, take_parked,
};
use twilight_model::channel::message::Component;

fn db() -> (rusqlite::Connection, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    (conn, dir)
}

fn parked(prompt: &str) -> Parked {
    Parked {
        prompt: prompt.into(),
        message: Some(900),
        new_thread: true,
        card: Some(77),
    }
}

#[test]
fn thread_settings_resolver_table() {
    use Choice::{Direct, Orchestrator};
    let (o, d) = (Mode::Orchestrator, Mode::Direct);
    for (stored, enabled, backend, card, profile_ok, want) in [
        // None = today's resolver.
        (None, true, "anvil", false, true, o),
        (None, false, "anvil", false, true, d),
        (None, true, "claude", false, true, d),
        // Stored direct beats `[orchestrator] enabled = true`.
        (Some(Direct), true, "anvil", false, true, d),
        (Some(Direct), true, "anvil:glm53flash", false, true, d),
        // Stored orchestrator = today's resolver: the kill-switch, a card thread and an
        // opted-out profile still force Direct.
        (Some(Orchestrator), true, "anvil", false, true, o),
        (Some(Orchestrator), false, "anvil", false, true, d),
        (Some(Orchestrator), true, "anvil", true, true, d),
        (Some(Orchestrator), true, "anvil", false, false, d),
        (Some(Orchestrator), true, "claude", false, true, d),
    ] {
        assert_eq!(
            resolve(stored, enabled, backend, card, profile_ok),
            want,
            "{stored:?} {enabled} {backend} {card} {profile_ok}"
        );
    }
    assert_eq!(lock(true, "anvil", false, true), None);
    assert_eq!(lock(false, "anvil", false, true), Some(Lock::ConfigOff));
    assert_eq!(lock(true, "anvil", true, true), Some(Lock::CardThread));
    assert_eq!(lock(true, "anvil", false, false), Some(Lock::ProfileOptOut));
    assert_eq!(lock(false, "claude", false, true), None);
}

#[test]
fn thread_settings_only_owner_turns_park() {
    assert!(parks(TurnKind::Owner));
    for kind in [
        TurnKind::Bot,
        TurnKind::GoalLoop,
        TurnKind::FeedbackAsk,
        TurnKind::Browser,
        TurnKind::PolicyResume,
    ] {
        assert!(!parks(kind), "{kind:?}");
    }
}

#[test]
fn thread_settings_store_saves_holds_starts_once_and_drops() {
    let (conn, _dir) = db();
    assert_eq!(load(&conn, 5), None);
    // A pick with no row: the thread never waited, so it counts as started.
    save(&conn, 5, Choice::Direct).unwrap();
    assert_eq!(
        load(&conn, 5),
        Some(Stored {
            mode: Some(Choice::Direct),
            started: true,
            parked: None
        })
    );

    hold(&conn, 6, &parked("hi")).unwrap();
    let s = load(&conn, 6).unwrap();
    assert!(!s.started);
    assert_eq!(s.mode, Some(Choice::Orchestrator));
    assert_eq!(s.parked, Some(parked("hi")));
    // A pick while waiting keeps the parked turn and the wait.
    save(&conn, 6, Choice::Direct).unwrap();
    let s = load(&conn, 6).unwrap();
    assert_eq!((s.mode, s.started), (Some(Choice::Direct), false));
    assert_eq!(s.parked, Some(parked("hi")));
    // Start hands the parked turn out once.
    assert_eq!(start(&conn, 6).unwrap(), Some(parked("hi")));
    assert_eq!(start(&conn, 6).unwrap(), None);
    let s = load(&conn, 6).unwrap();
    assert_eq!(
        (s.mode, s.started, s.parked),
        (Some(Choice::Direct), true, None)
    );

    // `!kill` drops the parked turn; the thread stays not started.
    hold(&conn, 7, &parked("x")).unwrap();
    assert_eq!(take_parked(&conn, 7).unwrap(), Some(parked("x")));
    assert_eq!(take_parked(&conn, 7).unwrap(), None);
    let s = load(&conn, 7).unwrap();
    assert_eq!((s.started, s.parked), (false, None));
    assert_eq!(start(&conn, 7).unwrap(), None);
}

#[test]
fn thread_settings_unknown_mode_text_reads_the_default() {
    let (conn, _dir) = db();
    conn.execute(
        "INSERT INTO thread_settings (channel, mode, started) VALUES (9, 'weird', 1)",
        [],
    )
    .unwrap();
    let s = load(&conn, 9).unwrap();
    assert_eq!(s.mode, None);
    assert_eq!(
        resolve(s.mode, true, "anvil", false, true),
        Mode::Orchestrator
    );
}

#[test]
fn thread_settings_custom_ids_round_trip_and_refuse_junk() {
    for control in [Control::Mode, Control::Start] {
        let id = custom_id(control, 42);
        assert!(id.starts_with("saengharness:tset:"), "{id}");
        assert_eq!(parse(&id), Some((control, 42)));
    }
    for bad in [
        "saengharness:tset:ws:42",
        "saengharness:tset:start:0",
        "saengharness:tset:start:x",
        "saengharness:tset:start",
        "saengharness:emails:start:42",
    ] {
        assert_eq!(parse(bad), None, "{bad}");
    }
    assert_eq!(Choice::parse("direct"), Some(Choice::Direct));
    assert_eq!(Choice::parse("Direct"), None);
}

fn select_and_button(m: &bot::out::Message) -> (bool, Vec<(String, bool)>, bool) {
    let Component::ActionRow(r0) = &m.components[0] else {
        panic!("row")
    };
    let Component::SelectMenu(s) = &r0.components[0] else {
        panic!("select")
    };
    let Component::ActionRow(r1) = &m.components[1] else {
        panic!("row")
    };
    let Component::Button(b) = &r1.components[0] else {
        panic!("button")
    };
    let opts = s
        .options
        .clone()
        .unwrap()
        .into_iter()
        .map(|o| (o.value, o.default))
        .collect();
    (s.disabled, opts, b.disabled)
}

#[test]
fn thread_settings_card_shows_the_resolved_mode_and_greys_a_lock() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let m = card(42, Mode::Orchestrator, None, false, None);
    let (locked, opts, start_off) = select_and_button(&m);
    assert!(!locked && !start_off);
    assert_eq!(
        opts,
        [("orchestrator".into(), true), ("direct".into(), false)]
    );
    assert!(
        m.embeds[0]
            .description
            .as_deref()
            .unwrap()
            .contains("🎼 Mode: **Orchestrator**")
    );

    let m = card(42, Mode::Direct, Some(Lock::ProfileOptOut), true, None);
    let (locked, opts, start_off) = select_and_button(&m);
    assert!(locked && start_off);
    assert_eq!(
        opts,
        [("orchestrator".into(), false), ("direct".into(), true)]
    );
    let text = m.embeds[0].description.clone().unwrap();
    assert!(text.contains("orchestrator = false"), "{text}");
    assert!(text.contains("Started"), "{text}");
}
