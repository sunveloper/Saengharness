//! Feature usage counter (`bot::feature_usage`): per-day hit counts in bot.db, the
//! `saengharness diag usage` report sorted least used first, and the never-used list.

use bot::feature_usage::{self as fu, FeatureUsage};

// 2026-10-20 12:00 UTC; days are local, so hits stay near noon to keep one per day.
const DAY0: i64 = 1_792_497_600;
const DAY: i64 = 86_400;

fn open(dir: &tempfile::TempDir) -> FeatureUsage {
    let db = dir.path().join("bot.db");
    FeatureUsage::new(common::store::open(&db, &[bot::MIGRATIONS]).unwrap())
}

#[test]
fn hits_sum_across_days_and_sort_least_used_first() {
    let dir = tempfile::tempdir().unwrap();
    let usage = open(&dir);
    for at in [DAY0, DAY0 + 60, DAY0 + DAY] {
        usage.hit_at("cmd:!kanban", at);
    }
    usage.hit_at("short:help", DAY0 + 2 * DAY);
    let rows = usage.rows(DAY0 - DAY);
    let got: Vec<(&str, i64)> = rows.iter().map(|r| (r.name.as_str(), r.count)).collect();
    assert_eq!(got, [("short:help", 1), ("cmd:!kanban", 3)]);
    assert_eq!(
        usage.first_day().as_deref(),
        rows.last().map(|r| r.first_day.as_str())
    );
}

#[test]
fn window_drops_days_before_since() {
    let dir = tempfile::tempdir().unwrap();
    let usage = open(&dir);
    usage.hit_at("cmd:!work", DAY0);
    usage.hit_at("cmd:!work", DAY0 + 5 * DAY);
    let rows = usage.rows(DAY0 + 3 * DAY);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].count, 1);
}

#[test]
fn counts_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    open(&dir).hit_at("backend:claude", DAY0);
    open(&dir).hit_at("backend:claude", DAY0 + 10);
    assert_eq!(open(&dir).rows(0)[0].count, 2);
}

#[test]
fn render_lists_never_used_known_names() {
    let dir = tempfile::tempdir().unwrap();
    let usage = open(&dir);
    usage.hit_at("cmd:!kanban", DAY0);
    let known = fu::known();
    assert!(known.iter().any(|k| k == "cmd:!kanban"));
    assert!(known.iter().any(|k| k == "short:help"));
    assert!(known.iter().any(|k| k == "backend:anvil"));
    assert!(
        !known.iter().any(|k| k == "backend:copilot"),
        "retired key listed"
    );
    let text = fu::render(&usage.rows(0), &known, 30, usage.first_day().as_deref());
    let (used, never) = text.split_once("never used").expect(&text);
    assert!(used.contains("cmd:!kanban"), "{text}");
    assert!(!never.contains("cmd:!kanban"), "{text}");
    assert!(never.contains("short:help"), "{text}");
    assert!(never.contains("backend:anvil"), "{text}");
}

#[test]
fn render_without_hits_says_so() {
    let text = fu::render(&[], &fu::known(), 30, None);
    assert!(text.contains("no hits recorded yet"), "{text}");
}

#[test]
fn click_name_keeps_word_actions_and_drops_ids() {
    assert_eq!(
        fu::click_name("saengharness:delete").as_deref(),
        Some("click:delete")
    );
    assert_eq!(
        fu::click_name("saengharness:main_dashboard:model").as_deref(),
        Some("click:main_dashboard:model")
    );
    assert_eq!(
        fu::click_name("saengharness:goal:123:ok").as_deref(),
        Some("click:goal")
    );
    assert_eq!(fu::click_name("other:delete"), None);
}

#[test]
fn hit_without_install_is_a_no_op() {
    fu::hit("cmd:!kanban");
}
