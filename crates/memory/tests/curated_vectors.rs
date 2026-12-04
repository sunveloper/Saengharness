//! Shared memory vectors (tests/fixtures/curated-vectors.json).

use crate::common_curated;

use common_curated::{FakeRows, REPO, open_db, settings};
use memory::curated::{Mode, Store, Target, render_block, scan_threats, threat_message};
use serde_json::Value;

fn vectors() -> Value {
    let raw = include_str!("fixtures/curated-vectors.json");
    serde_json::from_str(raw).unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn limit(case: &Value, defaults: &Value, target: &str) -> usize {
    let limits = case.get("limits").unwrap_or(&defaults["limits"]);
    limits[target].as_u64().unwrap() as usize
}

#[test]
fn store_vectors() {
    let v = vectors();
    let cases = v["store_cases"].as_array().unwrap();
    assert_eq!(cases.len(), 32);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let (_dir, mut conn) = open_db();
        let rows = FakeRows::default();
        let initial = case.get("initial").map(strings).unwrap_or_default();
        rows.seed(
            REPO,
            &initial.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let set = settings(
            limit(case, &v["defaults"], "memory"),
            limit(case, &v["defaults"], "user"),
        );
        let mut store = Store::new(&mut conn, &rows, Some(REPO), &set);
        for text in case.get("initial_user").map(strings).unwrap_or_default() {
            let seeded = store.tool(
                &serde_json::json!({"target": "user", "action": "add", "content": text}),
                Mode::default(),
            );
            assert!(seeded.success, "{name}: seed user");
        }
        let outcome = store.tool(&case["call"], Mode::default());
        let got = serde_json::to_value(&outcome).unwrap();
        for (key, want) in case["expect"].as_object().unwrap() {
            match key.as_str() {
                "entries_after" => {
                    assert_eq!(
                        store.entries(Target::Memory),
                        strings(want),
                        "{name}: {key}"
                    )
                }
                "user_entries_after" => {
                    assert_eq!(store.entries(Target::User), strings(want), "{name}: {key}")
                }
                "absent" => {
                    for absent in strings(want) {
                        assert!(
                            got.get(&absent).is_none(),
                            "{name}: {absent} must be absent"
                        );
                    }
                }
                _ => assert_eq!(got.get(key), Some(want), "{name}: {key} in {got}"),
            }
        }
    }
}

#[test]
fn threat_vectors() {
    for case in vectors()["threat_cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let text = case["text"].as_str().unwrap();
        let first = scan_threats(text).into_iter().next();
        assert_eq!(first.as_deref(), case["threat"].as_str(), "{name}");
        if let Some(message) = case.get("message") {
            assert_eq!(threat_message(text).as_deref(), message.as_str(), "{name}");
        }
    }
}

#[test]
fn render_vectors() {
    for case in vectors()["render_cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let target = match case["target"].as_str().unwrap() {
            "user" => Target::User,
            _ => Target::Memory,
        };
        let entries = strings(&case["entries"]);
        let limit = case["limit"].as_u64().unwrap() as usize;
        if let Some(want) = case.get("rendered") {
            assert_eq!(
                render_block(target, &entries, limit),
                want.as_str().unwrap(),
                "{name}"
            );
            continue;
        }
        // Poisoned entry: blocked in the snapshot only; the stored row keeps its text.
        let (_dir, mut conn) = open_db();
        let rows = FakeRows::default();
        rows.seed(
            REPO,
            &entries.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let mut store = Store::new(&mut conn, &rows, Some(REPO), &settings(limit, 1375));
        let snapshot = store.snapshot();
        for want in strings(&case["rendered_contains"]) {
            assert!(snapshot.contains(&want), "{name}: {want} in {snapshot}");
        }
        assert_eq!(store.entries(Target::Memory), entries, "{name}: stored");
    }
}
