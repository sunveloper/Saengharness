//! `bot::feedback`: owner 👍/👎 on a job reply sets that job's experience row verified
//! (plus the reaction wiring half).
//! Real SQLite in a temp dir. Doc: docs/feedback.md.

use std::sync::Arc;

use bot::feedback::{
    self, Feedback, Outcome, Reaction, apply_reaction, current_feedback, feedback_for_reaction,
    job_for_message, record_reply_messages, set_feedback,
};
use bot::memory_feed::Feed;
use memory::experience::{Limits, Turn, record_experience};
use rusqlite::{Connection, OptionalExtension};
use tempfile::TempDir;
use twilight_gateway::Event;
use twilight_model::channel::message::EmojiReactionType;
use twilight_model::gateway::GatewayReaction;
use twilight_model::gateway::payload::incoming::{ReactionAdd, ReactionRemove};
use twilight_model::id::Id;

const OWNER: u64 = 777;
const MIGRATIONS: &[common::store::Migrations] = &[memory::MIGRATIONS, bot::MIGRATIONS];

fn store() -> (TempDir, Connection) {
    let tmp = TempDir::new().unwrap();
    let conn = common::store::open(&tmp.path().join("bot.db"), MIGRATIONS).unwrap();
    (tmp, conn)
}

fn turn(conn: &mut Connection, job: &str, verified: Option<bool>) {
    let turn = Turn {
        job_id: job.into(),
        channel: 10,
        backend: "claude".into(),
        prompt: "add a test".into(),
        result: "done".into(),
        status: "done".into(),
        verified,
        ..Turn::default()
    };
    record_experience(conn, &turn, 1.0, &Limits::default()).unwrap();
}

/// (verified, confidence, usable_for_instruction) of the job's experience row.
fn row(conn: &Connection, job: &str) -> (Option<bool>, f64, bool) {
    conn.query_row(
        "SELECT verified, confidence, usable_for_instruction FROM experience WHERE job_id = ?1",
        [job],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

fn feedback_row(conn: &Connection, job: &str) -> Option<(Option<String>, f64)> {
    conn.query_row(
        "SELECT value, feedback_at FROM owner_feedback WHERE job_id = ?1",
        [job],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .unwrap()
}

#[test]
fn reply_messages_round_trip() {
    let (_tmp, mut conn) = store();
    assert_eq!(
        record_reply_messages(&mut conn, "job-1", 10, &[111, 222, 0], 5.0),
        2
    );
    assert_eq!(job_for_message(&conn, 111).as_deref(), Some("job-1"));
    assert_eq!(job_for_message(&conn, 222).as_deref(), Some("job-1"));
    let (channel, ts): (i64, f64) = conn
        .query_row(
            "SELECT channel_id, ts FROM reply_messages WHERE message_id = 111",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((channel, ts), (10, 5.0));
    // Falsy ids are skipped.
    assert_eq!(job_for_message(&conn, 0), None);
}

#[test]
fn job_for_unknown_message_is_none() {
    let (_tmp, conn) = store();
    assert_eq!(job_for_message(&conn, 999_999), None);
}

#[test]
fn up_sets_the_experience_row_verified_and_keeps_the_rest() {
    let (_tmp, mut conn) = store();
    turn(&mut conn, "job-1", None);
    assert_eq!(row(&conn, "job-1"), (None, 0.6, true));
    assert!(set_feedback(&mut conn, "job-1", Some(Feedback::Up), 9.0));
    assert_eq!(row(&conn, "job-1"), (Some(true), 0.95, true));
    assert_eq!(feedback_row(&conn, "job-1"), Some((Some("up".into()), 9.0)));
    let prompt: String = conn
        .query_row(
            "SELECT prompt FROM experience WHERE job_id = 'job-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(prompt, "add a test"); // merged, not replaced
}

#[test]
fn down_marks_the_row_unusable() {
    let (_tmp, mut conn) = store();
    turn(&mut conn, "job-1", None);
    assert!(set_feedback(&mut conn, "job-1", Some(Feedback::Down), 9.0));
    assert_eq!(row(&conn, "job-1"), (Some(false), 0.2, false));
}

#[test]
fn clearing_restores_the_verify_gate_verdict() {
    let (_tmp, mut conn) = store();
    turn(&mut conn, "job-1", Some(true));
    assert!(set_feedback(&mut conn, "job-1", Some(Feedback::Down), 9.0));
    // A second verdict keeps the first prior, not the owner's own earlier mark.
    assert!(set_feedback(&mut conn, "job-1", Some(Feedback::Up), 9.5));
    assert!(set_feedback(&mut conn, "job-1", None, 10.0));
    assert_eq!(row(&conn, "job-1"), (Some(true), 0.95, true));
    assert_eq!(feedback_row(&conn, "job-1"), Some((None, 10.0)));
    assert_eq!(current_feedback(&conn, "job-1"), None);
}

#[test]
fn feedback_before_the_experience_row_lands_when_the_turn_settles() {
    let (_tmp, mut conn) = store();
    assert!(set_feedback(&mut conn, "job-1", Some(Feedback::Up), 9.0));
    turn(&mut conn, "job-1", Some(false));
    assert!(feedback::reapply(&mut conn, "job-1"));
    assert_eq!(row(&conn, "job-1"), (Some(true), 0.95, true));
    // The gate's red verdict is the prior a clear restores.
    assert!(set_feedback(&mut conn, "job-1", None, 10.0));
    assert_eq!(row(&conn, "job-1"), (Some(false), 0.2, false));
}

#[test]
fn reapply_without_feedback_changes_nothing() {
    let (_tmp, mut conn) = store();
    turn(&mut conn, "job-1", None);
    assert!(!feedback::reapply(&mut conn, "job-1"));
    assert_eq!(row(&conn, "job-1"), (None, 0.6, true));
}

#[test]
fn feedback_values_parse_strictly() {
    for bad in ["meh", "UP", "Down", "1", ""] {
        assert_eq!(Feedback::parse(bad), None, "{bad}");
    }
    assert_eq!(Feedback::parse("up"), Some(Feedback::Up));
    assert_eq!(Feedback::Down.as_str(), "down");
}

#[test]
fn feedback_for_reaction_variants() {
    assert_eq!(feedback_for_reaction("👍"), Some(Feedback::Up));
    assert_eq!(feedback_for_reaction("👎"), Some(Feedback::Down));
    assert_eq!(feedback_for_reaction("👍\u{fe0f}"), Some(Feedback::Up));
    assert_eq!(feedback_for_reaction("👎\u{fe0f}"), Some(Feedback::Down));
    assert_eq!(feedback_for_reaction("👍\u{1f3fd}"), Some(Feedback::Up));
    assert_eq!(
        feedback_for_reaction("👍\u{fe0f}\u{1f3fb}"),
        Some(Feedback::Up)
    );
    assert_eq!(feedback_for_reaction("🙏"), None);
    assert_eq!(feedback_for_reaction("🤔"), None);
    assert_eq!(feedback_for_reaction(""), None);
}

#[test]
fn functions_never_fail_on_a_broken_store() {
    // No tables: every store call fails inside and answers the empty value.
    let conn_dir = TempDir::new().unwrap();
    let mut conn = Connection::open(conn_dir.path().join("empty.db")).unwrap();
    assert_eq!(
        record_reply_messages(&mut conn, "job-1", 10, &[111], 1.0),
        0
    );
    assert_eq!(job_for_message(&conn, 111), None);
    assert!(!set_feedback(&mut conn, "job-1", Some(Feedback::Up), 1.0));
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 111, "👍", true, Some(OWNER)),
        None
    );
    assert_eq!(feedback_for_reaction("👍"), Some(Feedback::Up));
}

#[test]
fn apply_reaction_owner_sets_feedback() {
    let (_tmp, mut conn) = store();
    turn(&mut conn, "job-1", None);
    record_reply_messages(&mut conn, "job-1", 10, &[111], 1.0);
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 111, "👍", true, Some(OWNER)),
        Some(Outcome::Set(Feedback::Up))
    );
    assert_eq!(row(&conn, "job-1").0, Some(true));
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 111, "👎\u{fe0f}", true, Some(OWNER)),
        Some(Outcome::Set(Feedback::Down))
    );
    assert_eq!(row(&conn, "job-1").0, Some(false));
}

#[test]
fn apply_reaction_ignores_non_owner() {
    let (_tmp, mut conn) = store();
    turn(&mut conn, "job-1", None);
    record_reply_messages(&mut conn, "job-1", 10, &[111], 1.0);
    assert_eq!(
        apply_reaction(&mut conn, 888, 111, "👍", true, Some(OWNER)),
        None
    );
    assert_eq!(feedback_row(&conn, "job-1"), None);
    assert_eq!(row(&conn, "job-1").0, None);
}

#[test]
fn apply_reaction_ignores_unset_owner() {
    let (_tmp, mut conn) = store();
    record_reply_messages(&mut conn, "job-1", 10, &[111], 1.0);
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 111, "👍", true, None),
        None
    );
    // Owner 0 counts as unset.
    assert_eq!(apply_reaction(&mut conn, 0, 111, "👍", true, Some(0)), None);
    assert_eq!(feedback_row(&conn, "job-1"), None);
}

#[test]
fn apply_reaction_unknown_message() {
    let (_tmp, mut conn) = store();
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 999_999, "👍", true, Some(OWNER)),
        None
    );
}

#[test]
fn apply_reaction_other_emoji() {
    let (_tmp, mut conn) = store();
    record_reply_messages(&mut conn, "job-1", 10, &[111], 1.0);
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 111, "🙏", true, Some(OWNER)),
        None
    );
    assert_eq!(feedback_row(&conn, "job-1"), None);
}

#[test]
fn remove_clears_only_matching() {
    let (_tmp, mut conn) = store();
    record_reply_messages(&mut conn, "job-1", 10, &[111], 1.0);
    set_feedback(&mut conn, "job-1", Some(Feedback::Up), 1.0);
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 111, "👎", false, Some(OWNER)),
        None
    );
    assert_eq!(current_feedback(&conn, "job-1"), Some(Feedback::Up));
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 111, "👍", false, Some(OWNER)),
        Some(Outcome::Cleared)
    );
    assert_eq!(current_feedback(&conn, "job-1"), None);
    assert_eq!(
        apply_reaction(&mut conn, OWNER, 111, "👍", false, Some(OWNER)),
        None
    );
}

// ---- gateway wiring (reaction handlers registered) ----

fn gateway_reaction(user: u64, message: u64, emoji: EmojiReactionType) -> GatewayReaction {
    GatewayReaction {
        burst: false,
        burst_colors: Vec::new(),
        channel_id: Id::new(10),
        emoji,
        guild_id: None,
        member: None,
        message_author_id: None,
        message_id: Id::new(message),
        user_id: Id::new(user),
    }
}

fn unicode(name: &str) -> EmojiReactionType {
    EmojiReactionType::Unicode { name: name.into() }
}

#[test]
fn reaction_events_parse_add_and_remove() {
    let add = Event::ReactionAdd(Box::new(ReactionAdd(gateway_reaction(
        OWNER,
        111,
        unicode("👍"),
    ))));
    assert_eq!(
        Reaction::from_event(&add),
        Some(Reaction {
            user: OWNER,
            message: 111,
            emoji: "👍".into(),
            added: true,
        })
    );
    let remove = Event::ReactionRemove(Box::new(ReactionRemove(gateway_reaction(
        OWNER,
        111,
        unicode("👎"),
    ))));
    assert_eq!(Reaction::from_event(&remove).map(|r| r.added), Some(false));
    // A custom emoji is never feedback.
    let custom = Event::ReactionAdd(Box::new(ReactionAdd(gateway_reaction(
        OWNER,
        111,
        EmojiReactionType::Custom {
            animated: false,
            id: Id::new(5),
            name: Some("thumbsup".into()),
        },
    ))));
    assert_eq!(Reaction::from_event(&custom), None);
}

#[test]
fn the_gateway_subscribes_to_reactions() {
    use twilight_gateway::{EventTypeFlags, Intents};
    let wanted = bot::lifecycle::wanted_events();
    assert!(wanted.contains(EventTypeFlags::REACTION_ADD | EventTypeFlags::REACTION_REMOVE));
    assert!(
        bot::lifecycle::intents()
            .contains(Intents::GUILD_MESSAGE_REACTIONS | Intents::DIRECT_MESSAGE_REACTIONS)
    );
}

#[tokio::test]
async fn handle_reaction_drives_the_feed_store() {
    let tmp = TempDir::new().unwrap();
    let settings = common::config::load(&tmp.path().join("config.toml"), |_: &str| None).unwrap();
    let feed = Arc::new(
        Feed::open(
            &tmp.path().join("bot.db"),
            MIGRATIONS,
            &settings,
            tmp.path().join("traces"),
        )
        .unwrap(),
    );
    feed.queue().with(|c| {
        turn(c, "job-1", None);
        record_reply_messages(c, "job-1", 10, &[111], 1.0);
    });
    let reaction = Reaction {
        user: OWNER,
        message: 111,
        emoji: "👍".into(),
        added: true,
    };
    assert_eq!(
        feedback::handle_reaction(Some(feed.clone()), Some(OWNER), reaction.clone()).await,
        Some(Outcome::Set(Feedback::Up))
    );
    assert_eq!(feed.queue().with(|c| row(c, "job-1").0), Some(true));
    // No feed (memory off): nothing to mark.
    assert_eq!(
        feedback::handle_reaction(None, Some(OWNER), reaction).await,
        None
    );
}
