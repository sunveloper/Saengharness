//! Kanban store (temp SQLite) and the pure picker rule; doc `docs/kanban.md`.

use std::collections::HashSet;

use bot::kanban::{self, Card, Kanban, KanbanError};
use serde_json::{Map, Value, json};

fn store() -> (tempfile::TempDir, Kanban) {
    let dir = tempfile::tempdir().unwrap();
    let store = Kanban::open(&dir.path().join("bot.db")).unwrap();
    (dir, store)
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn repo(dir: &tempfile::TempDir) -> String {
    dir.path().join("repo").to_string_lossy().into_owned()
}

fn invalid<T: std::fmt::Debug>(result: Result<T, KanbanError>) -> String {
    match result {
        Err(KanbanError::Invalid(message)) => message,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

fn card(id: i64) -> Card {
    Card {
        id,
        board_id: 1,
        title: "t".into(),
        description: "d".into(),
        status: kanban::STATUS_TODO.into(),
        priority: 2,
        commit_policy: "repo_rules".into(),
        mode: "do".into(),
        ..Card::default()
    }
}

fn boards() -> HashSet<i64> {
    HashSet::from([1, 2])
}

#[test]
fn open_twice_keeps_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot.db");
    drop(Kanban::open(&path).unwrap());
    drop(Kanban::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table'")
        .unwrap();
    let names: HashSet<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for table in [
        "kanban_boards",
        "kanban_cards",
        "kanban_events",
        "kanban_state",
    ] {
        assert!(names.contains(table), "{table} missing: {names:?}");
    }
}

#[test]
fn create_board_dedupes_repo_path() {
    let (dir, store) = store();
    let first = store.create_board(&repo(&dir), "A", &Map::new()).unwrap();
    let again_path = dir.path().join("sub").join("..").join("repo");
    let again = store
        .create_board(&again_path.to_string_lossy(), "B", &Map::new())
        .unwrap();
    assert_eq!(again.id, first.id);
    assert_eq!(store.list_boards().unwrap().len(), 1);
}

#[test]
fn create_board_rejects_unknown_defaults() {
    let (dir, store) = store();
    let message = invalid(store.create_board(&repo(&dir), "A", &map(json!({"bogus": 1}))));
    assert!(
        message.contains("create_board got unknown defaults"),
        "{message}"
    );
}

#[test]
fn create_card_requires_title_and_description() {
    let (dir, store) = store();
    let board = store.create_board(&repo(&dir), "A", &Map::new()).unwrap();
    assert_eq!(
        invalid(store.create_card(board.id, "   ", "desc", &Map::new())),
        "title must be non-empty"
    );
    assert_eq!(
        invalid(store.create_card(board.id, "title", "", &Map::new())),
        "description must be non-empty"
    );
    assert_eq!(
        invalid(store.create_card(999, "title", "desc", &Map::new())),
        "unknown board_id 999"
    );
}

#[test]
fn create_card_inherits_board_defaults() {
    let (dir, store) = store();
    let defaults = map(json!({
        "backend": "claude", "model": "m1", "effort": "high",
        "default_priority": 0, "default_commit_policy": "commit", "default_timeout_min": 30,
    }));
    let board = store.create_board(&repo(&dir), "A", &defaults).unwrap();
    let card = store
        .create_card(board.id, "title", "desc", &Map::new())
        .unwrap();
    assert_eq!(
        (card.priority, card.commit_policy.as_str(), card.timeout_min),
        (0, "commit", Some(30))
    );
    assert_eq!(
        (
            card.backend.as_deref(),
            card.model.as_deref(),
            card.effort.as_deref()
        ),
        (Some("claude"), Some("m1"), Some("high"))
    );
    assert_eq!(card.status, kanban::STATUS_TODO);
    assert_eq!(card.mode, "do");
    let overridden = store
        .create_card(
            board.id,
            "title",
            "desc",
            &map(json!({"priority": 3, "backend": "codex"})),
        )
        .unwrap();
    assert_eq!(
        (overridden.priority, overridden.backend.as_deref()),
        (3, Some("codex"))
    );
}

#[test]
fn update_card_rejects_unknown_column_status_and_bad_values() {
    let (dir, store) = store();
    let board = store.create_board(&repo(&dir), "A", &Map::new()).unwrap();
    let card = store
        .create_card(board.id, "title", "desc", &Map::new())
        .unwrap();
    let unknown = invalid(store.update_card(card.id, &map(json!({"bogus": 1}))));
    assert!(
        unknown.contains("update_card got unknown columns"),
        "{unknown}"
    );
    assert_eq!(
        invalid(store.update_card(card.id, &map(json!({"status": "Done"})))),
        "status changes only via set_status"
    );
    assert_eq!(
        invalid(store.update_card(card.id, &map(json!({"priority": 9})))),
        "priority must be 0-3, got 9"
    );
    assert_eq!(
        invalid(store.update_card(card.id, &map(json!({"timeout_min": "x"})))),
        "timeout_min must be an integer >= 1, got \"x\""
    );
    assert_eq!(
        invalid(store.update_card(card.id, &map(json!({"start_at": "soon"})))),
        "start_at must be a number, got \"soon\""
    );
    assert_eq!(
        invalid(store.update_card(card.id, &map(json!({"branch": 5})))),
        "branch must be a string, got 5"
    );
}

#[test]
fn update_card_commit_status_validated() {
    let (dir, store) = store();
    let board = store.create_board(&repo(&dir), "A", &Map::new()).unwrap();
    let card = store
        .create_card(board.id, "title", "desc", &Map::new())
        .unwrap();
    store
        .update_card(card.id, &map(json!({"commit_status": "Pushed"})))
        .unwrap();
    assert_eq!(
        store
            .get_card(card.id)
            .unwrap()
            .unwrap()
            .commit_status
            .as_deref(),
        Some("Pushed")
    );
    store
        .update_card(card.id, &map(json!({"commit_status": null})))
        .unwrap();
    assert_eq!(
        store.get_card(card.id).unwrap().unwrap().commit_status,
        None
    );
    let message = invalid(store.update_card(card.id, &map(json!({"commit_status": "bogus"}))));
    assert!(
        message.starts_with("commit_status must be one of"),
        "{message}"
    );
}

#[test]
fn set_status_records_event() {
    let (dir, store) = store();
    let board = store.create_board(&repo(&dir), "A", &Map::new()).unwrap();
    let card = store
        .create_card(board.id, "title", "desc", &Map::new())
        .unwrap();
    store
        .set_status(
            card.id,
            kanban::STATUS_IN_PROGRESS,
            "bot",
            Some("start"),
            100.0,
        )
        .unwrap();
    let events = store.list_events(card.id).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].actor, "bot");
    assert_eq!(events[0].from_status.as_deref(), Some(kanban::STATUS_TODO));
    assert_eq!(events[0].to_status, kanban::STATUS_IN_PROGRESS);
    assert_eq!(events[0].note.as_deref(), Some("start"));
    let updated = store.get_card(card.id).unwrap().unwrap();
    assert_eq!(updated.status_since, 100.0);
    assert_eq!(updated.note.as_deref(), Some("start"));
    store
        .set_status(card.id, kanban::STATUS_REVIEW, "bot", None, 200.0)
        .unwrap();
    assert_eq!(store.list_events(card.id).unwrap().len(), 2);
    assert_eq!(
        store.get_card(card.id).unwrap().unwrap().note.as_deref(),
        Some("start")
    );
}

#[test]
fn owner_cannot_enter_in_progress() {
    let (dir, store) = store();
    let board = store.create_board(&repo(&dir), "A", &Map::new()).unwrap();
    let card = store
        .create_card(board.id, "title", "desc", &Map::new())
        .unwrap();
    invalid(store.set_status(card.id, kanban::STATUS_IN_PROGRESS, "owner", None, 1.0));
    assert_eq!(
        store.get_card(card.id).unwrap().unwrap().status,
        kanban::STATUS_TODO
    );
    assert!(store.list_events(card.id).unwrap().is_empty());
}

#[test]
fn owner_cannot_leave_in_progress() {
    let (dir, store) = store();
    let board = store.create_board(&repo(&dir), "A", &Map::new()).unwrap();
    let card = store
        .create_card(board.id, "title", "desc", &Map::new())
        .unwrap();
    store
        .set_status(card.id, kanban::STATUS_IN_PROGRESS, "bot", None, 100.0)
        .unwrap();
    for target in [
        kanban::STATUS_REVIEW,
        kanban::STATUS_TODO,
        kanban::STATUS_BLOCKED,
    ] {
        invalid(store.set_status(card.id, target, "owner", None, 200.0));
    }
    assert_eq!(
        store.get_card(card.id).unwrap().unwrap().status,
        kanban::STATUS_IN_PROGRESS
    );
    assert_eq!(store.list_events(card.id).unwrap().len(), 1);
}

#[test]
fn delete_card_removes_events() {
    let (dir, store) = store();
    let board = store.create_board(&repo(&dir), "A", &Map::new()).unwrap();
    let card = store
        .create_card(board.id, "title", "desc", &Map::new())
        .unwrap();
    store
        .set_status(card.id, kanban::STATUS_REVIEW, "bot", None, 1.0)
        .unwrap();
    assert!(store.delete_card(card.id).unwrap());
    assert!(!store.delete_card(card.id).unwrap());
    assert!(store.list_events(card.id).unwrap().is_empty());
}

#[test]
fn state_round_trips() {
    let (_dir, store) = store();
    assert_eq!(store.state_get("loop_enabled").unwrap(), None);
    store.state_set("loop_enabled", "0").unwrap();
    store.state_set("loop_enabled", "1").unwrap();
    assert_eq!(
        store.state_get("loop_enabled").unwrap().as_deref(),
        Some("1")
    );
}

#[test]
fn pick_next_respects_delay_and_start_at() {
    let early = Card {
        status_since: 100.0,
        ..card(1)
    };
    let pinned = Card {
        start_at: Some(500.0),
        ..card(2)
    };
    let none = HashSet::new();
    let both = [early.clone(), pinned.clone()];
    assert!(kanban::pick_next(&both, &boards(), 159.0, 60.0, &none, 0, 2).is_none());
    let only_early = [early];
    assert_eq!(
        kanban::pick_next(&only_early, &boards(), 160.0, 60.0, &none, 0, 2).map(|c| c.id),
        Some(1)
    );
    let only_pinned = [pinned];
    assert!(kanban::pick_next(&only_pinned, &boards(), 400.0, 60.0, &none, 0, 2).is_none());
    assert_eq!(
        kanban::pick_next(&only_pinned, &boards(), 500.0, 60.0, &none, 0, 2).map(|c| c.id),
        Some(2)
    );
}

#[test]
fn pick_next_orders_priority_then_age() {
    let cards = [
        Card {
            priority: 2,
            created_at: 1.0,
            ..card(1)
        },
        Card {
            priority: 0,
            created_at: 5.0,
            ..card(2)
        },
        Card {
            priority: 0,
            created_at: 2.0,
            ..card(3)
        },
    ];
    let picked = kanban::pick_next(&cards, &boards(), 1000.0, 0.0, &HashSet::new(), 0, 2);
    assert_eq!(picked.map(|c| c.id), Some(3));
}

#[test]
fn pick_next_skips_running_board_and_max_parallel() {
    let cards = [
        Card {
            priority: 0,
            ..card(1)
        },
        Card {
            board_id: 2,
            ..card(2)
        },
    ];
    let pick = |running: &[i64], count| {
        let running: HashSet<i64> = running.iter().copied().collect();
        kanban::pick_next(&cards, &boards(), 10.0, 0.0, &running, count, 2).map(|c| c.id)
    };
    assert_eq!(pick(&[1], 1), Some(2));
    assert_eq!(pick(&[1, 2], 1), None);
    assert_eq!(pick(&[], 2), None);
}

#[test]
fn pick_next_skips_card_whose_board_is_gone() {
    let cards = [Card {
        board_id: 7,
        ..card(1)
    }];
    assert!(kanban::pick_next(&cards, &boards(), 10.0, 0.0, &HashSet::new(), 0, 2).is_none());
}

#[test]
fn pick_next_waits_for_depends_on() {
    let parent = Card {
        created_at: 1.0,
        ..card(1)
    };
    let child = Card {
        priority: 0,
        depends_on: Some(1),
        ..card(2)
    };
    let none = HashSet::new();
    let open = [parent.clone(), child.clone()];
    assert_eq!(
        kanban::pick_next(&open, &boards(), 10.0, 0.0, &none, 0, 2).map(|c| c.id),
        Some(1)
    );
    let done = [
        Card {
            status: kanban::STATUS_DONE.into(),
            ..parent
        },
        child,
    ];
    assert_eq!(
        kanban::pick_next(&done, &boards(), 10.0, 0.0, &none, 0, 2).map(|c| c.id),
        Some(2)
    );
}

#[test]
fn bad_dependencies_lists_missing_and_self_refs() {
    let cards = [
        Card {
            depends_on: Some(42),
            ..card(1)
        },
        Card {
            depends_on: Some(2),
            ..card(2)
        },
        Card {
            depends_on: Some(1),
            ..card(3)
        },
        Card {
            depends_on: Some(42),
            status: kanban::STATUS_DONE.into(),
            ..card(4)
        },
    ];
    assert_eq!(kanban::bad_dependencies(&cards), vec![1, 2]);
}

#[test]
fn pick_next_includes_rework() {
    let cards = [
        Card {
            priority: 0,
            status: kanban::STATUS_REVIEW.into(),
            ..card(1)
        },
        Card {
            priority: 1,
            status: kanban::STATUS_REWORK.into(),
            ..card(2)
        },
    ];
    assert_eq!(
        kanban::pick_next(&cards, &boards(), 10.0, 0.0, &HashSet::new(), 0, 2).map(|c| c.id),
        Some(2)
    );
}

#[test]
fn render_follows_format_rules() {
    let values = [("a", "x{y}"), ("b", "2")];
    assert_eq!(
        kanban::render("{a} {{lit}} {b}", &values).unwrap(),
        "x{y} {lit} 2"
    );
    assert!(kanban::render("{missing}", &values).is_err());
    assert!(kanban::render("open { brace", &values).is_err());
}
