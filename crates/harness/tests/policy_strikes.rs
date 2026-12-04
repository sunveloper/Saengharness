//! `[orchestrator] strikes_before_owner` as the harness reads it (`SAENGHARNESS_POLICY_STRIKES`, O.M4):
//! the number the warning's "strike n of N" line names. docs/orchestrator.md#kill-switch.
//! P1 (docs/designs/anvil-soft-block-and-approval.md): the ladder's hard causes.

use common::policy::{Class, Role};
use harness::policy_guard::{
    CHILD_STRIKES_DEFAULT, NOT_RUN, Refusal, STRIKE_FLOOR, STRIKES_BEFORE_OWNER, Step, TurnLedger,
    fingerprint, hard_output, ladder, parse_child_strikes, parse_strikes, refusal_output,
    violations_file,
};
use harness::session::Output;
use serde_json::json;

use crate::agent_loop::{serve, text_reply};
use crate::policy_guard::{
    calls_reply, counted, hard_runner, payload, policy_events, run_as, runner, tool_output,
};

fn refusal(layer: u8, paths: &[&str]) -> Refusal {
    Refusal {
        role: Role::Orchestrator,
        tool: if layer == 2 {
            "str_replace"
        } else {
            "run_terminal_command"
        }
        .into(),
        paths: paths.iter().map(|p| (*p).into()).collect(),
        classes: paths.iter().map(|_| Class::Source).collect(),
        reason: "r".into(),
        kind: None,
        layer,
        restored: layer >= 4,
        quarantined: false,
    }
}

#[test]
fn the_ladder_is_soft_below_the_limit_and_hard_at_it_on_quarantine_and_evasion() {
    let mut ledger = TurnLedger::default();
    let first = refusal(2, &["src/lib.rs"]);
    assert_eq!(ladder(&ledger, &first, 1, 3), Step::Soft);
    assert_eq!(ladder(&ledger, &first, 3, 3), Step::Hard("strike_limit"));
    let mut q = refusal(4, &["src/other.rs"]);
    q.quarantined = true;
    q.restored = false;
    assert_eq!(ladder(&ledger, &q, 1, 3), Step::Hard("quarantine"));
    assert_eq!(ledger.note(&first), 1);
    // The same target through the shell (layer 4, case and separator differ): evasion.
    let shell = refusal(4, &["SRC\\lib.rs", "src/b.rs"]);
    assert_eq!(ladder(&ledger, &shell, 2, 3), Step::Hard("evasion"));
    // Layer 3 of the same target is not evasion (nothing ran); another target at layer 4 is soft.
    assert_eq!(
        ladder(&ledger, &refusal(3, &["src/lib.rs"]), 2, 3),
        Step::Soft
    );
    assert_eq!(
        ladder(&ledger, &refusal(4, &["src/c.rs"]), 2, 3),
        Step::Soft
    );
    // The fingerprint ignores the guard and the command: a file tool and a shell write match.
    assert_eq!(
        fingerprint(&first),
        fingerprint(&refusal(3, &["./src/lib.rs"]))
    );
    assert_ne!(fingerprint(&first), fingerprint(&refusal(2, &["src/c.rs"])));
    assert_eq!(fingerprint(&first).len(), 12);
    assert!(fingerprint(&first).chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(ledger.note(&refusal(3, &["src/lib.rs"])), 2);
    // A second turn-end catch is hard.
    let mut end = refusal(4, &["src/d.rs"]);
    end.tool = "turn_end".into();
    assert_eq!(ladder(&ledger, &end, 1, 3), Step::Soft);
    ledger.note(&end);
    let mut again = refusal(4, &["src/e.rs"]);
    again.tool = "turn_end".into();
    assert_eq!(ladder(&ledger, &again, 1, 3), Step::Hard("turn_end_repeat"));
}

/// D5: the soft note claims a stop only when the next refusal would be hard (the strike limit);
/// below it, it names evasion and the limit. Switch off keeps the old sentence.
#[test]
fn the_soft_note_claims_a_stop_only_at_the_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let r = refusal(2, &["src/lib.rs"]);
    let of = harness::policy_guard::strikes_before_owner();
    let below = harness::policy_guard::warning(&r, 1, tmp.path(), false, true);
    assert!(
        below.contains(&format!(
            "A write of this target caught only after it ran (a shell side effect, a commit) stops the turn; at strike {of}/{of} the turn stops."
        )),
        "{below}"
    );
    assert!(
        !below.contains("The next refusal stops the turn."),
        "{below}"
    );
    assert!(!below.contains("Another refusal"), "{below}");
    assert!(below.contains("Authorized: [coder]."), "{below}");
    // A child's note names who may do it and that it reports the block.
    let mut child = r.clone();
    child.role = Role::Writer;
    let child_note = harness::policy_guard::warning(&child, 1, tmp.path(), false, true);
    assert!(
        child_note.contains("Route: authorized: [coder]; next: report_blocked: "),
        "{child_note}"
    );
    let last = harness::policy_guard::warning(&r, of - 1, tmp.path(), false, true);
    assert!(
        last.contains(&format!(
            "The next refusal stops the turn. Strike {of} stops the thread"
        )),
        "{last}"
    );
    let off = harness::policy_guard::warning(&r, 1, tmp.path(), false, false);
    assert!(
        off.contains(&format!(
            "Each further strike stops the turn again. Strike {of} stops the thread and asks the owner."
        )),
        "{off}"
    );
    // guard_blocked: a repeat below the limit carries no warning; at strike N-1 it does.
    let p = payload(&harness::policy_guard::guard_blocked(
        &r,
        1,
        3,
        2,
        tmp.path(),
    ));
    assert!(p.get("warning").is_none(), "{p}");
    let p = payload(&harness::policy_guard::guard_blocked(
        &r,
        2,
        3,
        1,
        tmp.path(),
    ));
    assert_eq!(
        p["warning"], "one more refusal this turn ends the turn",
        "{p}"
    );
}

#[test]
fn sha256_matches_the_known_vector() {
    assert_eq!(
        harness::policy_guard::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        harness::policy_guard::sha256_hex(&[b'a'; 64]),
        "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"
    );
}

/// The refusal that reaches the limit stops the turn (exit 5 output) with the circuit_open payload.
#[tokio::test]
async fn the_strike_limit_opens_the_circuit() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, session) = (tmp.path().join("repo"), tmp.path().join("s"));
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "x").unwrap();
    // Earlier strikes of this thread: one under the limit.
    let of = harness::policy_guard::strikes_before_owner();
    let file = violations_file(&session);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let lines: String = (1..of).map(|i| format!("{{\"strike\":{i}}}\n")).collect();
    std::fs::write(&file, lines).unwrap();
    let (base, mock) = serve(vec![
        calls_reply(&[
            (
                "c1",
                "write_file",
                json!({"path": "src/lib.rs", "content": "y"}),
            ),
            (
                "c2",
                "write_file",
                json!({"path": "docs/a.md", "content": "y"}),
            ),
        ]),
        text_reply("never"),
    ])
    .await;
    let mut r = runner(&base);
    let stops = counted(&mut r);
    let (state, host) = run_as(&mut r, "orchestrator", &repo, &session).await;
    assert_eq!(mock.calls(), 1);
    let out = tool_output(&state, "c1");
    assert!(
        out.ends_with(&format!(" (strike {of}) [guard: file_write]")),
        "{out}"
    );
    let mut p = payload(&out);
    // Design role-guidebook D3: who may write source and the route the orchestrator takes.
    assert_eq!(p["authorized"], json!(["coder"]), "{p}");
    let route = p["route"].as_str().unwrap().to_owned();
    assert!(
        route.starts_with("delegate. For new work: agent {agent: \"coder\""),
        "{route}"
    );
    let obj = p.as_object_mut().unwrap();
    obj.remove("authorized");
    obj.remove("route");
    assert_eq!(
        p,
        json!({"status": "circuit_open", "cause": "strike_limit", "strike": of, "of": of,
               "turn": "stopped", "next": "the owner decides on a card; do not repeat this action"})
    );
    assert_eq!(tool_output(&state, "c2"), NOT_RUN);
    let Output::PolicyViolation { message } = &state.output else {
        panic!("{:?}", state.output);
    };
    assert!(message.ends_with(&format!("(strike {of})")), "{message}");
    assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(policy_events(&host)[0]["soft"], false);
    let Some(common::llm::Message::User(note)) = state.messages.last() else {
        panic!("{:#?}", state.messages);
    };
    assert!(
        note.contains("Your turn was stopped by the system"),
        "{note}"
    );
}

/// Switch off (`SAENGHARNESS_POLICY_SOFT=0`): the strike-limit stop is byte-identical to 2b2e225 —
/// `refusal_output` and the old warning sentence, no circuit_open payload.
#[tokio::test]
async fn switch_off_the_strike_limit_keeps_the_old_text() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, session) = (tmp.path().join("repo"), tmp.path().join("s"));
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "x").unwrap();
    let of = harness::policy_guard::strikes_before_owner();
    let file = violations_file(&session);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let lines: String = (1..of).map(|i| format!("{{\"strike\":{i}}}\n")).collect();
    std::fs::write(&file, lines).unwrap();
    let (base, _) = serve(vec![calls_reply(&[(
        "c1",
        "write_file",
        json!({"path": "src/lib.rs", "content": "y"}),
    )])])
    .await;
    let (state, _) = run_as(&mut hard_runner(&base), "orchestrator", &repo, &session).await;
    let expected = Refusal {
        role: Role::Orchestrator,
        tool: "write_file".into(),
        paths: vec!["src/lib.rs".into()],
        classes: vec![Class::Source],
        reason: "the orchestrator role does not write source files".into(),
        kind: None,
        layer: 2,
        restored: false,
        quarantined: false,
    };
    let out = tool_output(&state, "c1");
    assert!(
        out.starts_with("[POLICY_VIOLATION] write_file on src/lib.rs refused (class: source): "),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            ". Nothing was written (strike {of}). Authorized: [coder]; next: delegate."
        )),
        "{out}"
    );
    assert!(out.ends_with(" [guard: file_write]"), "{out}");
    assert!(!out.contains("circuit_open"), "{out}");
    let Some(common::llm::Message::User(note)) = state.messages.last() else {
        panic!("{:#?}", state.messages);
    };
    assert!(
        note.contains("Your turn was stopped by the system and resumed with this note."),
        "{note}"
    );
    assert!(
        note.contains(&format!(
            "Each further strike stops the turn again. Strike {of} stops the thread and asks the owner."
        )),
        "{note}"
    );
    // Quarantine, switch off: today's text; switch on: circuit_open.
    let q = Refusal {
        layer: 4,
        restored: false,
        quarantined: true,
        ..expected
    };
    assert_eq!(
        hard_output(&q, "quarantine", 1, 3, false),
        refusal_output(&q, 1)
    );
    assert_eq!(
        payload(&hard_output(&q, "quarantine", 1, 3, true))["cause"],
        "quarantine"
    );
}

/// `[orchestrator] child_strikes` (`SAENGHARNESS_POLICY_CHILD_STRIKES`): floor 7, ceiling 100,
/// default 7.
#[test]
fn child_strikes_parse_clamps_and_defaults() {
    assert_eq!(parse_child_strikes(None), CHILD_STRIKES_DEFAULT);
    assert_eq!(CHILD_STRIKES_DEFAULT, STRIKE_FLOOR);
    assert_eq!(parse_child_strikes(Some("3")), STRIKE_FLOOR);
    assert_eq!(parse_child_strikes(Some("0")), STRIKE_FLOOR);
    assert_eq!(parse_child_strikes(Some("50")), 50);
    assert_eq!(parse_child_strikes(Some("500")), 100);
    assert_eq!(parse_child_strikes(Some("x")), CHILD_STRIKES_DEFAULT);
}

/// A child at `of = 5`: soft until the limit; the hard causes stay at any strike.
#[test]
fn a_child_ladder_runs_to_five_and_keeps_its_hard_causes() {
    let mut ledger = TurnLedger::default();
    let mut first = refusal(2, &["src/lib.rs"]);
    first.role = Role::Coder;
    assert_eq!(ladder(&ledger, &first, 2, 5), Step::Soft);
    assert_eq!(ladder(&ledger, &first, 4, 5), Step::Soft);
    assert_eq!(ladder(&ledger, &first, 5, 5), Step::Hard("strike_limit"));
    let mut q = refusal(4, &["src/other.rs"]);
    q.role = Role::Coder;
    q.quarantined = true;
    q.restored = false;
    assert_eq!(ladder(&ledger, &q, 1, 5), Step::Hard("quarantine"));
    ledger.note(&first);
    let mut shell = refusal(4, &["src/lib.rs"]);
    shell.role = Role::Coder;
    assert_eq!(ladder(&ledger, &shell, 1, 5), Step::Hard("evasion"));
}

/// The event JSON carries the limit the ladder used.
#[test]
fn the_policy_event_carries_of() {
    let event = harness::policy_guard::event(&refusal(2, &["src/lib.rs"]), vec![], 1, true, 1, 5);
    assert_eq!(serde_json::to_value(event).unwrap()["of"], 5);
}

#[test]
fn unset_reads_the_default() {
    assert_eq!(STRIKE_FLOOR, 7);
    assert_eq!(parse_strikes(None), STRIKES_BEFORE_OWNER);
    assert_eq!(STRIKES_BEFORE_OWNER, STRIKE_FLOOR);
}

#[test]
fn a_number_is_clamped_to_the_floor_through_100() {
    assert_eq!(parse_strikes(Some("3")), STRIKE_FLOOR);
    assert_eq!(parse_strikes(Some(" 2 ")), STRIKE_FLOOR);
    assert_eq!(parse_strikes(Some("0")), STRIKE_FLOOR);
    assert_eq!(parse_strikes(Some("7")), STRIKE_FLOOR);
    assert_eq!(parse_strikes(Some("50")), 50);
    assert_eq!(parse_strikes(Some("101")), 100);
    assert_eq!(parse_strikes(Some("500")), 100);
}

#[test]
fn an_unparsable_value_reads_the_default() {
    assert_eq!(parse_strikes(Some("many")), STRIKE_FLOOR);
    assert_eq!(parse_strikes(Some("")), STRIKE_FLOOR);
    assert_eq!(parse_strikes(Some("-1")), STRIKE_FLOOR);
}
