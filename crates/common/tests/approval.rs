//! Owner approval file protocol (`common::approval`): request/decision files under
//! `<session>/approvals/`, first decision writer wins, boot expiry, env parse helpers.

use common::approval::{
    Decided, Decision, DecisionKind, Request, decide, expire_pending, is_valid_id, is_valid_key,
    new_id, parse_grants, parse_models_timeout_s, parse_timeout_s, pending, read_decision,
    read_request, write_request,
};
use std::path::Path;

fn req(id: &str, created: u64) -> Request {
    Request {
        id: id.to_string(),
        key: "tool:merge_main".to_string(),
        tool: "merge_main".to_string(),
        args_preview: "{}".to_string(),
        reason: "merge".to_string(),
        role: "coder".to_string(),
        agent: "a1".to_string(),
        created,
        timeout_s: 300,
        kind: "tool".to_string(),
        payload: None,
    }
}

fn dec(kind: DecisionKind, by: &str) -> Decision {
    Decision {
        decision: kind,
        by: by.to_string(),
        at: 1,
        payload: None,
    }
}

/// Sub-agent model selection: files written before `kind` / `payload` existed still parse.
#[test]
fn approval_old_json_without_kind_or_payload_parses() {
    let r: Request = serde_json::from_str(
        r#"{"id":"a","key":"tool:x","tool":"x","args_preview":"{}","reason":"r","role":"coder","agent":"a1","created":1,"timeout_s":300}"#,
    )
    .unwrap();
    assert_eq!(r.kind, "tool");
    assert_eq!(r.payload, None);
    let d: Decision = serde_json::from_str(r#"{"decision":"once","by":"owner","at":1}"#).unwrap();
    assert_eq!(d, dec(DecisionKind::Once, "owner"));
}

#[test]
fn approval_payload_round_trips_through_write_decide_read() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let id = new_id();
    let mut r = req(&id, 1);
    r.key = "models:coder-scout".to_string();
    r.kind = "sub_agent_models".to_string();
    r.payload = Some(serde_json::json!({"proposal": {"coder": {"model": "cc_sonnet"}}}));
    write_request(s, &r).unwrap();
    assert_eq!(read_request(s, &id).unwrap(), r);
    let mut d = dec(DecisionKind::Once, "owner");
    d.payload = Some(
        serde_json::json!({"roles": {"coder": {"profile": "cc_haiku", "effort": "low"}}, "edited": ["coder"]}),
    );
    assert_eq!(decide(s, &id, d.clone()).unwrap(), Decided::Written);
    assert_eq!(read_decision(s, &id).unwrap(), Some(d));
}

#[test]
fn approval_first_decision_wins() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let id = new_id();
    assert!(is_valid_id(&id));
    let path = write_request(s, &req(&id, 5)).unwrap();
    assert!(path.ends_with(format!("{id}.request.json")));
    assert_eq!(read_request(s, &id).unwrap(), req(&id, 5));

    assert_eq!(
        decide(s, &id, dec(DecisionKind::Once, "owner")).unwrap(),
        Decided::Written
    );
    assert_eq!(
        decide(s, &id, dec(DecisionKind::Timeout, "harness")).unwrap(),
        Decided::Already(dec(DecisionKind::Once, "owner"))
    );
    let got = read_decision(s, &id).unwrap().unwrap();
    assert_eq!(got.decision, DecisionKind::Once);
    assert_eq!(got.by, "owner");
}

#[test]
fn approval_decision_serde_is_snake_case() {
    let j = serde_json::to_string(&dec(DecisionKind::Unavailable, "boot")).unwrap();
    assert!(j.contains("\"unavailable\""), "{j}");
}

#[test]
fn approval_decide_refuses_unknown_or_invalid_id() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let e = decide(s, "../evil", dec(DecisionKind::Once, "owner")).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    let id = new_id();
    let e = decide(s, &id, dec(DecisionKind::Once, "owner")).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(
        !s.join("approvals")
            .join(format!("{id}.decision.json"))
            .exists()
    );
    assert!(read_decision(s, &id).unwrap().is_none());
}

#[test]
fn approval_id_and_key_rules() {
    assert!(is_valid_id(&"a".repeat(32)));
    assert!(is_valid_id("0123456789abcdef0123456789abcdef"));
    assert!(!is_valid_id(&"a".repeat(31)));
    assert!(!is_valid_id(&"a".repeat(33)));
    assert!(!is_valid_id(&"A".repeat(32)));
    assert!(!is_valid_id(&"g".repeat(32)));
    assert_ne!(new_id(), new_id());

    for k in [
        "bundle:web",
        "tool:merge_main",
        "shell:git-push",
        "tool:a1",
        "models:coder",
    ] {
        assert!(is_valid_key(k), "{k}");
    }
    for k in [
        "tool:",
        "web",
        "file:x",
        "model:coder",
        "models:",
        "tool:A",
        "tool:a b",
        "shell:a/b",
        "",
    ] {
        assert!(!is_valid_key(k), "{k}");
    }
}

#[test]
fn approval_pending_and_boot_expiry() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    assert!(pending(s).is_empty());
    let (a, b, c) = (new_id(), new_id(), new_id());
    write_request(s, &req(&a, 30)).unwrap();
    write_request(s, &req(&b, 10)).unwrap();
    write_request(s, &req(&c, 20)).unwrap();
    decide(s, &c, dec(DecisionKind::Reject, "owner")).unwrap();

    let ids: Vec<String> = pending(s).into_iter().map(|r| r.id).collect();
    assert_eq!(ids, [b.clone(), a.clone()]);

    let expired = expire_pending(s, "boot");
    assert_eq!(expired, [b.clone(), a.clone()]);
    for id in [&a, &b] {
        let d = read_decision(s, id).unwrap().unwrap();
        assert_eq!(d.decision, DecisionKind::Unavailable);
        assert_eq!(d.by, "boot");
    }
    assert_eq!(
        read_decision(s, &c).unwrap().unwrap().decision,
        DecisionKind::Reject
    );
    assert!(pending(s).is_empty());
}

#[test]
fn approval_unparseable_decision_is_err() {
    let tmp = tempfile::tempdir().unwrap();
    let s: &Path = tmp.path();
    let id = new_id();
    write_request(s, &req(&id, 1)).unwrap();
    std::fs::write(
        s.join("approvals").join(format!("{id}.decision.json")),
        "not json",
    )
    .unwrap();
    assert!(read_decision(s, &id).is_err());
}

fn tmp_names(s: &Path) -> Vec<String> {
    std::fs::read_dir(s.join("approvals"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect()
}

#[test]
fn approval_decide_leaves_no_tmp() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let id = new_id();
    write_request(s, &req(&id, 1)).unwrap();
    decide(s, &id, dec(DecisionKind::Session, "owner")).unwrap();
    assert!(tmp_names(s).is_empty(), "{:?}", tmp_names(s));
    decide(s, &id, dec(DecisionKind::Timeout, "harness")).unwrap();
    assert!(tmp_names(s).is_empty(), "{:?}", tmp_names(s));
}

#[test]
fn approval_empty_decision_file_is_pending() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let id = new_id();
    write_request(s, &req(&id, 1)).unwrap();
    std::fs::write(s.join("approvals").join(format!("{id}.decision.json")), "").unwrap();
    assert!(read_decision(s, &id).unwrap().is_none());
}

#[test]
fn approval_race_losers_get_already_existing() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path().to_path_buf();
    let id = new_id();
    write_request(&s, &req(&id, 1)).unwrap();
    let handles: Vec<_> = (0..16)
        .map(|i| {
            let (s, id) = (s.clone(), id.clone());
            std::thread::spawn(move || {
                let kind = if i % 2 == 0 {
                    DecisionKind::Once
                } else {
                    DecisionKind::Timeout
                };
                let r = decide(&s, &id, dec(kind, "owner"));
                (
                    r.map_err(|e| e.to_string()),
                    read_decision(&s, &id).map_err(|e| e.to_string()),
                )
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let final_d = read_decision(&s, &id).unwrap().unwrap();
    let mut written = 0;
    for (r, seen) in results {
        match r.unwrap() {
            Decided::Written => written += 1,
            Decided::Already(d) => assert_eq!(d, final_d),
        }
        assert_eq!(seen.unwrap().unwrap(), final_d);
    }
    assert_eq!(written, 1);
    assert!(tmp_names(&s).is_empty());
}

#[test]
fn approval_grants_drop_invalid_keys() {
    assert_eq!(
        parse_grants(Some(r#"["bundle:web","evil","tool:A","shell:git-push"]"#)),
        ["bundle:web", "shell:git-push"]
    );
}

#[test]
fn approval_env_parse_helpers() {
    assert_eq!(parse_timeout_s(None), 3540);
    assert_eq!(parse_timeout_s(Some("3600")), 3540);
    assert_eq!(parse_models_timeout_s(None), 180);
    assert_eq!(parse_models_timeout_s(Some("junk")), 180);
    assert_eq!(parse_models_timeout_s(Some("5")), 30);
    assert_eq!(parse_models_timeout_s(Some("9999")), 3540);
    assert_eq!(parse_timeout_s(Some("")), 3540);
    assert_eq!(parse_timeout_s(Some("junk")), 3540);
    assert_eq!(parse_timeout_s(Some("5")), 30);
    assert_eq!(parse_timeout_s(Some("120")), 120);
    assert_eq!(parse_timeout_s(Some("99999")), 3540);

    assert_eq!(
        parse_grants(Some(r#"["bundle:web","tool:merge_main"]"#)),
        ["bundle:web", "tool:merge_main"]
    );
    assert!(parse_grants(Some("{bad")).is_empty());
    assert!(parse_grants(None).is_empty());
}
