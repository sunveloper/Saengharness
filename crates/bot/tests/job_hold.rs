//! `job_hold` (owner 2026-11-11): a prompt naming another repo's job id is kept until the owner's
//! ✅, and the store's one-shot approval is what lets the replayed turn through.

use bot::job_hold;
use bot::session::SessionStore;

fn store(dir: &tempfile::TempDir) -> SessionStore {
    let db = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open");
    SessionStore::new(dir.path(), "claude", db)
}

#[test]
fn the_custom_ids_round_trip_and_belong_to_the_hold_card() {
    let id = job_hold::custom_id("send", 42, "269c5140");
    // The router's own prefix (owner 2026-11-11, bug: without it the click was dropped).
    assert_eq!(id, "saengharness:jobhold:send:42:269c5140");
    assert_eq!(
        id.strip_prefix(bot::cards::PREFIX)
            .and_then(|rest| rest.split_once(':'))
            .map(|(kind, _)| kind),
        Some(job_hold::KIND)
    );
    assert_eq!(job_hold::parse(&id), Some(("send", 42, "269c5140")));
    assert_eq!(
        job_hold::parse(&job_hold::custom_id("drop", 7, "a1b2c3d4")),
        Some(("drop", 7, "a1b2c3d4"))
    );
    // Another module's click, a missing field and an empty id are not ours.
    assert_eq!(job_hold::parse("memory:yes:1"), None);
    assert_eq!(
        job_hold::parse("jobhold:send:42:269c5140"),
        None,
        "no prefix"
    );
    assert_eq!(job_hold::parse("saengharness:jobhold:send:42"), None);
    assert_eq!(job_hold::parse("saengharness:jobhold:send:42:"), None);
    assert_eq!(
        job_hold::parse("saengharness:jobhold:send:notanumber:x"),
        None
    );
}

#[test]
fn the_excerpt_flattens_whitespace_and_stops_at_200_chars() {
    assert_eq!(job_hold::excerpt("  fix\n the   build "), "fix the build");
    let long = "a".repeat(500);
    let cut = job_hold::excerpt(&long);
    assert_eq!(cut.chars().count(), 201, "200 chars and the ellipsis");
    assert!(cut.ends_with('…'));
}

#[tokio::test]
async fn a_held_prompt_is_replayed_once_after_the_owner_presses_send() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store
        .hold_job(9, "269c5140", "continue from job 269c5140")
        .unwrap();
    assert_eq!(
        store.held_prompt(9, "269c5140").as_deref(),
        Some("continue from job 269c5140")
    );
    // Not approved yet: the run holds again.
    assert!(!store.take_approval(9, "269c5140"));

    assert!(store.approve_held_job(9, "269c5140"));
    assert!(store.take_approval(9, "269c5140"));
    // One shot: the next turn naming the same id holds again.
    assert!(!store.take_approval(9, "269c5140"));
    assert_eq!(store.held_prompt(9, "269c5140"), None);
}

#[test]
fn a_new_hold_and_a_cancel_both_clear_the_approval() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store.hold_job(9, "269c5140", "first").unwrap();
    assert!(store.approve_held_job(9, "269c5140"));
    // The same id held again (a second message) starts unapproved.
    store.hold_job(9, "269c5140", "second").unwrap();
    assert!(!store.take_approval(9, "269c5140"));
    assert_eq!(store.held_prompt(9, "269c5140").as_deref(), Some("second"));

    assert!(store.drop_held_job(9, "269c5140"));
    assert_eq!(store.held_prompt(9, "269c5140"), None);
    assert!(!store.drop_held_job(9, "269c5140"));
    // A thread's row never answers another thread's id.
    assert!(!store.approve_held_job(8, "269c5140"));
}

/// Owner 2026-11-12: one button only — the ✖ every bot message carries is the cancel.
#[test]
fn the_card_shows_one_send_button() {
    let rows = job_hold::components(42, "269c5140");
    assert_eq!(rows.len(), 1, "one action row");
    let twilight_model::channel::message::component::Component::ActionRow(row) = &rows[0] else {
        panic!("not an action row");
    };
    assert_eq!(row.components.len(), 1, "the ✅ alone: {row:?}");
    let twilight_model::channel::message::component::Component::Button(button) = &row.components[0]
    else {
        panic!("not a button");
    };
    assert_eq!(
        button.custom_id.as_deref(),
        Some(job_hold::custom_id("send", 42, "269c5140").as_str())
    );
    assert!(button.label.as_deref().is_some_and(|l| l.contains("ส่งเลย")));
}
