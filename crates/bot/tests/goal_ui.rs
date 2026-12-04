//! The goal card (`goal_ui.rs`, M6.4): confirm / tick / discard for one repo's goal, posted in
//! place and repo-scoped. Plus the one-resolver
//! agreement test (card and inject block both read `Goals::get`).

use crate::fake;

use bot::goal::{Goals, Sibling};
use bot::goal_ui::{self, KIND};
use rusqlite::Connection;
use tempfile::TempDir;
use twilight_model::channel::message::component::{Button, SelectMenu};
use twilight_model::channel::message::{Component, Embed};
use twilight_model::id::Id;

use fake::Fake;

const KEY: &str = "github.com/sunveloper/example";
const OTHER: &str = "github.com/other/repo";

fn store() -> (TempDir, Goals) {
    let tmp = TempDir::new().unwrap();
    let goals = Goals::open(&tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap();
    (tmp, goals)
}

fn items(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|t| t.to_string()).collect()
}

fn propose(goals: &Goals, key: &str, objective: &str, texts: &[&str], boundary: &str) {
    goals
        .propose(key, objective, &items(texts), boundary, None)
        .unwrap();
}

fn flatten(components: &[Component]) -> Vec<Component> {
    let mut out = Vec::new();
    for c in components {
        match c {
            Component::ActionRow(row) => out.extend(flatten(&row.components)),
            other => out.push(other.clone()),
        }
    }
    out
}

fn buttons(components: &[Component]) -> Vec<Button> {
    flatten(components)
        .into_iter()
        .filter_map(|c| match c {
            Component::Button(b) => Some(b),
            _ => None,
        })
        .collect()
}

fn selects(components: &[Component]) -> Vec<SelectMenu> {
    flatten(components)
        .into_iter()
        .filter_map(|c| match c {
            Component::SelectMenu(s) => Some(s),
            _ => None,
        })
        .collect()
}

fn custom_ids(components: &[Component]) -> Vec<String> {
    let mut ids: Vec<String> = buttons(components)
        .into_iter()
        .filter_map(|b| b.custom_id)
        .collect();
    ids.extend(selects(components).into_iter().map(|s| s.custom_id));
    ids
}

fn embed_text(embed: &Embed) -> String {
    let mut text = embed.title.clone().unwrap_or_default();
    text += embed.description.as_deref().unwrap_or("");
    for f in &embed.fields {
        text += &f.name;
        text += &f.value;
    }
    text
}

fn id_of(goals: &Goals, key: &str, action: &str) -> String {
    let card = goal_ui::card(goals, key);
    custom_ids(&card.components)
        .into_iter()
        .find(|i| i.contains(&format!(":{action}:")))
        .unwrap_or_else(|| panic!("no {action} id"))
}

// ── layout ─────────────────────────────────────────────────────────

#[test]
fn embed_shows_objective_status_and_items() {
    let (_tmp, goals) = store();
    propose(
        &goals,
        KEY,
        "Ship goal state",
        &["state layer", "card"],
        "crates/ only",
    );
    let card = goal_ui::card(&goals, KEY);
    let text = embed_text(&card.embeds[0]);
    assert!(text.contains("Ship goal state"));
    assert!(text.contains("crates/ only"));
    assert!(text.contains("a1") && text.contains("state layer"));
    assert!(text.contains("รอยืนยัน"));
    assert!(text.contains("Acceptance (0/2)"));
}

#[test]
fn proposal_offers_confirm_and_discard() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a", "b"], "");
    let labels: Vec<String> = buttons(&goal_ui::card(&goals, KEY).components)
        .into_iter()
        .filter_map(|b| b.label)
        .collect();
    assert!(labels.iter().any(|l| l.contains("ยืนยัน")), "{labels:?}");
    assert!(labels.iter().any(|l| l.contains("ทิ้ง")), "{labels:?}");
}

#[test]
fn active_goal_has_no_confirm_button() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a"], "");
    goals.activate(KEY).unwrap();
    let labels: Vec<String> = buttons(&goal_ui::card(&goals, KEY).components)
        .into_iter()
        .filter_map(|b| b.label)
        .collect();
    assert!(!labels.iter().any(|l| l.contains("ยืนยัน")), "{labels:?}");
}

#[test]
fn select_lists_items_with_met_as_default() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a", "b"], "");
    goals.set_met(KEY, &items(&["a2"]), true).unwrap();
    let select = selects(&goal_ui::card(&goals, KEY).components)
        .pop()
        .expect("a select");
    let defaults: Vec<(String, bool)> = select
        .options
        .unwrap()
        .into_iter()
        .map(|o| (o.value, o.default))
        .collect();
    assert_eq!(
        defaults,
        vec![("a1".to_string(), false), ("a2".to_string(), true)]
    );
    assert_eq!((select.min_values, select.max_values), (Some(0), Some(2)));
}

#[test]
fn confirming_a_goal_without_items_starts_no_loop_and_says_how_to_add_them() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &[], "");
    let id = id_of(&goals, KEY, "confirm");
    let outcome = goal_ui::click(&goals, &id, &[]).expect("a goal click");
    assert!(outcome.start.is_none(), "no first turn");
    assert_eq!(outcome.error, Some(bot::goal::loop_needs_items_text()));
    let goal = goals.get(KEY).unwrap();
    assert_eq!(goal.status, bot::goal::Status::Active, "still confirmed");
    assert!(!goal.loop_on);
}

#[test]
fn no_items_means_no_select() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &[], "");
    assert!(selects(&goal_ui::card(&goals, KEY).components).is_empty());
}

#[test]
fn custom_ids_are_stable_short_and_repo_scoped() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a"], "");
    let ids = custom_ids(&goal_ui::card(&goals, KEY).components);
    assert_eq!(ids, custom_ids(&goal_ui::card(&goals, KEY).components));
    assert!(ids.iter().all(|i| i.len() <= 100), "{ids:?}");
    assert!(
        ids.iter()
            .all(|i| i.starts_with(&format!("saengharness:{KIND}:")))
    );
    propose(&goals, OTHER, "y", &["b"], "");
    let other = custom_ids(&goal_ui::card(&goals, OTHER).components);
    assert!(
        ids.iter().all(|i| !other.contains(i)),
        "{ids:?} vs {other:?}"
    );
}

#[test]
fn slug_folds_unsafe_runs_and_adds_a_hash() {
    // sha1("github.com/sunveloper/example")[:8], unsafe runs folded to "-".
    let slug = goal_ui::repo_slug("  GitHub.com/Sunveloper/Example ");
    assert_eq!(slug, "github.com-sunveloper-example-0978cf62");
    assert!(
        goal_ui::repo_slug("a-/b").starts_with("a--b-"),
        "a literal `-` then a run"
    );
    assert!(goal_ui::repo_slug("///").starts_with("repo-"));
    assert!(goal_ui::repo_slug(&"x".repeat(300)).len() <= 69);
}

// ── clicks ─────────────────────────────────────────────────────────

#[test]
fn confirm_activates() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a"], "");
    let id = id_of(&goals, KEY, "confirm");
    let outcome = goal_ui::click(&goals, &id, &[]).expect("a goal click");
    assert!(outcome.error.is_none());
    assert_eq!(goals.get(KEY).unwrap().status.as_str(), "active");
    assert!(embed_text(&outcome.card.embeds[0]).contains("🟢 active"));
}

#[test]
fn confirm_starts_the_loop_and_returns_the_first_turn() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a", "b"], "");
    let id = id_of(&goals, KEY, "confirm");
    let outcome = goal_ui::click(&goals, &id, &[]).expect("a goal click");
    assert_eq!(outcome.start.as_deref(), Some(bot::goal::GOAL_START_PROMPT));
    let goal = goals.get(KEY).unwrap();
    assert!(goal.loop_on, "confirming starts the loop");
    assert_eq!(goal.continuations, 0);
    assert!(embed_text(&outcome.card.embeds[0]).contains("🔁"));
    // Tick and discard never start a turn.
    let tick = id_of(&goals, KEY, "tick");
    assert!(
        goal_ui::click(&goals, &tick, &[])
            .expect("a tick click")
            .start
            .is_none()
    );
    let discard = id_of(&goals, KEY, "discard");
    assert!(
        goal_ui::click(&goals, &discard, &[])
            .expect("a discard click")
            .start
            .is_none()
    );
}

#[test]
fn the_card_and_the_inject_block_read_the_same_loop_state() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "Ship it", &["a"], "");
    goals.activate(KEY).unwrap();
    goals.start_loop(KEY).unwrap().unwrap();
    goals.bump_continuation(KEY).unwrap();
    let goal = goals.get(KEY).unwrap();
    let block = bot::goal::goal_block(&goal).expect("a block");
    let card = embed_text(&goal_ui::card(&goals, KEY).embeds[0]);
    // Owner 2026-11-24: the shipped cap 0 = unlimited; the block and the card both read it
    // through `Goal::cap_text` (∞), the stored value (0) is never shown.
    assert!(block.contains("Loop: ON — continuation 1 of ∞"), "{block}");
    assert!(
        goal_ui::loop_label(&goal).contains("1/∞"),
        "{}",
        goal_ui::loop_label(&goal)
    );
    assert!(!card.contains("1/0"), "{card}");
    assert!(
        card.contains(&goal_ui::loop_label(&goal)),
        "card {card} vs label {}",
        goal_ui::loop_label(&goal)
    );
    // Stopped: both renderers say so.
    goals.stop_loop(KEY).unwrap();
    let goal = goals.get(KEY).unwrap();
    let block = bot::goal::goal_block(&goal).expect("a block");
    let card = embed_text(&goal_ui::card(&goals, KEY).embeds[0]);
    assert!(block.contains("Loop: off"), "{block}");
    assert!(card.contains(&goal_ui::loop_label(&goal)), "{card}");
}

#[test]
fn select_sets_met_to_exactly_the_selection() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a", "b", "c"], "");
    goals.activate(KEY).unwrap();
    goals.set_met(KEY, &items(&["a1"]), true).unwrap();
    let id = id_of(&goals, KEY, "tick");
    goal_ui::click(&goals, &id, &items(&["a2", "a3"])).expect("a goal click");
    let met: Vec<bool> = goals
        .get(KEY)
        .unwrap()
        .acceptance
        .iter()
        .map(|a| a.met)
        .collect();
    assert_eq!(met, vec![false, true, true]);
}

#[test]
fn discard_clears_the_goal_into_history() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a"], "");
    let id = id_of(&goals, KEY, "discard");
    let outcome = goal_ui::click(&goals, &id, &[]).expect("a goal click");
    assert!(goals.get(KEY).is_none());
    assert_eq!(goals.history(KEY).last().unwrap().reason, "discarded");
    assert!(embed_text(&outcome.card.embeds[0]).contains("ไม่มี goal แล้ว"));
    assert!(outcome.card.components.is_empty());
}

#[test]
fn clicks_route_for_every_stored_repo_and_nothing_else() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a"], "");
    propose(&goals, OTHER, "y", &[], "");
    let other = id_of(&goals, OTHER, "confirm");
    goal_ui::click(&goals, &other, &[]).expect("a goal click");
    assert_eq!(goals.get(OTHER).unwrap().status.as_str(), "active");
    assert_eq!(goals.get(KEY).unwrap().status.as_str(), "proposed");
    assert!(goal_ui::click(&goals, "saengharness:pref:discard:1", &[]).is_none());
    assert!(goal_ui::click(&goals, "saengharness:goal:bogus:x", &[]).is_none());
}

// ── one resolver ───────────────────────────────────────────────────

#[test]
fn card_and_inject_block_agree_when_stored_and_resolved_status_differ() {
    let (tmp, goals) = store();
    propose(&goals, KEY, "Ship it", &["a"], "");
    goals.activate(KEY).unwrap();
    // Stored: status `active` with every item met (an older writer / hand edit). Resolved: done.
    let conn = Connection::open(tmp.path().join("bot.db")).unwrap();
    conn.execute("UPDATE goal_items SET met = 1 WHERE repo_key = ?1", [KEY])
        .unwrap();
    let stored: String = conn
        .query_row("SELECT status FROM goal WHERE repo_key = ?1", [KEY], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored, "active");

    let card = embed_text(&goal_ui::card(&goals, KEY).embeds[0]);
    let inject = goals.inject_blocks(Some(KEY), &[] as &[Sibling<'_>]);
    assert!(card.contains("✅ เสร็จครบ"), "card: {card}");
    assert!(!inject.contains("[Repo goal"), "inject: {inject}");
}

// ── posting ────────────────────────────────────────────────────────

#[tokio::test]
async fn post_sends_a_card_then_edits_it_in_place() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a"], "");
    let fake = Fake::new();
    let out = fake::out(&fake);
    let channel = Id::new(55);
    goal_ui::post_card(&goals, &out, channel, KEY).await;
    let (sent, first) = {
        let s = fake.lock();
        (s.sent.len(), s.sent[0].0)
    };
    assert_eq!((sent, first), (1, 55));
    let card = goals.get(KEY).unwrap().card.expect("card ref");
    assert_eq!(card.channel_id, 55);
    goals.set_met(KEY, &items(&["a1"]), true).unwrap();
    goal_ui::post_card(&goals, &out, channel, KEY).await;
    let s = fake.lock();
    assert_eq!(s.sent.len(), 1, "same card, edited");
    assert_eq!(s.edits.len(), 1);
    assert_eq!(s.edits[0].0, card.message_id);
}

#[tokio::test]
async fn a_deleted_card_is_reposted() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a"], "");
    let fake = Fake::new();
    let out = fake::out(&fake);
    goal_ui::post_card(&goals, &out, Id::new(55), KEY).await;
    let first = goals.get(KEY).unwrap().card.unwrap().message_id;
    fake.on_edit(|_, _| fake::Step::Fail(fake::http(404)));
    goal_ui::post_card(&goals, &out, Id::new(55), KEY).await;
    assert_eq!(fake.lock().sent.len(), 2);
    assert_ne!(goals.get(KEY).unwrap().card.unwrap().message_id, first);
}

#[tokio::test]
async fn a_card_in_another_thread_is_not_edited_from_here() {
    let (_tmp, goals) = store();
    propose(&goals, KEY, "x", &["a"], "");
    let fake = Fake::new();
    let out = fake::out(&fake);
    goal_ui::post_card(&goals, &out, Id::new(55), KEY).await;
    goal_ui::post_card(&goals, &out, Id::new(66), KEY).await;
    let s = fake.lock();
    assert_eq!(s.sent.len(), 2);
    assert_eq!(s.sent[1].0, 66);
    assert!(s.edits.is_empty());
    drop(s);
    assert_eq!(goals.get(KEY).unwrap().card.unwrap().channel_id, 66);
}

#[tokio::test]
async fn no_goal_posts_nothing() {
    let (_tmp, goals) = store();
    let fake = Fake::new();
    goal_ui::post_card(&goals, &fake::out(&fake), Id::new(55), KEY).await;
    assert!(fake.lock().sent.is_empty());
}
