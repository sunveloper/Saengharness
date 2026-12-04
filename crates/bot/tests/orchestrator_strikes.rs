//! Bot kill-switch flow (ROADMAP M4, TODO.md O.M4): exit 5, the notice, strikes, the resume
//! turn, the strike-N gate. docs/orchestrator.md#kill-switch.

use bot::dispatch::TurnKind;
use bot::i18n::{self, Lang};
use bot::orchestrator::{self, GATE_KIND, Next, TurnViolations, Violation};
use serde_json::json;

fn stdout(strike: u32, restored: bool, quarantined: bool) -> String {
    [
        json!({"type": "start", "agentId": "base3", "messageHistoryLength": 0}),
        json!({"type": "policy_violation", "role": "orchestrator", "tool": "str_replace",
            "paths": ["crates/bot/src/jobs.rs"], "classes": ["source"], "layer": 2,
            "strike": strike, "restored": restored, "quarantined": quarantined}),
        json!({"type": "run_result", "sessionId": "main", "output": {"type": "policy_violation",
            "message": "str_replace on crates/bot/src/jobs.rs (class: source): refused (strike 1)"}}),
    ]
    .map(|v| v.to_string())
    .join("\n")
}

fn violation(strike: u32, of: u32) -> Violation {
    Violation::from_stdout(&stdout(strike, false, false), of).expect("violation")
}

#[test]
fn a_policy_violation_event_is_read_from_the_turn_output() {
    let v = violation(2, 3);
    assert_eq!(v.role, "orchestrator");
    assert_eq!(v.tool, "str_replace");
    assert_eq!(v.paths, ["crates/bot/src/jobs.rs"]);
    assert_eq!(v.classes, ["source"]);
    assert_eq!((v.layer, v.strike, v.of), (2, 2, 3));
    assert!(!v.restored && !v.quarantined);
}

#[test]
fn a_normal_turn_has_no_violation() {
    let ok = [
        json!({"type": "text", "text": "hi"}),
        json!({"type": "run_result", "sessionId": "main", "output": {"type": "text", "text": "hi"}}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    assert_eq!(Violation::from_stdout(&ok, 3), None);
    assert_eq!(Violation::from_stdout("plain text", 3), None);
}

#[test]
fn a_run_result_alone_still_reads_as_a_violation() {
    // No event line (an older harness): the run_result's output type and its `(strike n)` count.
    let only = json!({"type": "run_result", "sessionId": "main", "output": {
        "type": "policy_violation", "message": "x on y (class: source): z (strike 2)"}})
    .to_string();
    let v = Violation::from_stdout(&only, 3).expect("violation");
    assert_eq!(v.strike, 2);
    assert_eq!(v.next(), Next::Resume);
}

/// A turn's stdout with one `policy_violation` event per `(path, strike)` and a run_result that
/// is a hard stop (`hard`) or a normal reply.
fn turn(events: &[(&str, u32)], hard: bool) -> String {
    let mut lines: Vec<String> = events
        .iter()
        .map(|(path, strike)| {
            json!({"type": "policy_violation", "role": "orchestrator", "tool": "write_file",
                "paths": [path], "classes": ["source"], "layer": 2, "strike": strike,
                "restored": false, "quarantined": false, "soft": !hard,
                "fingerprint": "abc123abc123", "repeat": 1})
            .to_string()
        })
        .collect();
    let output = if hard {
        json!({"type": "policy_violation", "message": "refused (strike 2)"})
    } else {
        json!({"type": "text", "text": "done another way"})
    };
    lines.push(json!({"type": "run_result", "sessionId": "main", "output": output}).to_string());
    lines.join("\n")
}

#[test]
fn every_event_of_a_turn_is_read_and_the_run_result_decides_hard_or_soft() {
    let soft = TurnViolations::from_stdout(&turn(&[("a.rs", 1), ("b.rs", 2)], false), 3)
        .expect("soft violations");
    assert_eq!(soft.events.len(), 2);
    assert!(!soft.hard);
    assert_eq!(soft.last().strike, 2);
    assert_eq!(soft.next(), None, "a soft turn gets no resume and no gate");

    let hard = TurnViolations::from_stdout(&turn(&[("a.rs", 1), ("b.rs", 2)], true), 3)
        .expect("hard violations");
    assert_eq!(hard.events.len(), 2);
    assert!(hard.hard);
    assert_eq!(hard.next(), Some(Next::Resume), "last strike 2/3");
    let at_limit =
        TurnViolations::from_stdout(&turn(&[("a.rs", 2), ("b.rs", 3)], true), 3).unwrap();
    assert_eq!(at_limit.next(), Some(Next::Owner));

    // An older harness: the run_result alone is a hard stop.
    let only = json!({"type": "run_result", "output": {"type": "policy_violation",
        "message": "x (strike 1)"}})
    .to_string();
    let old = TurnViolations::from_stdout(&only, 3).unwrap();
    assert!(old.hard && old.events.len() == 1);
    assert_eq!(TurnViolations::from_stdout(&turn(&[], false), 3), None);
}

#[test]
fn events_without_a_run_result_read_as_a_hard_stop() {
    // The harness died or was cut after a refusal: no run_result line, so it never recovered.
    let full = turn(&[("a.rs", 1), ("b.rs", 3)], false);
    let cut: Vec<&str> = full.lines().filter(|l| !l.contains("run_result")).collect();
    let t = TurnViolations::from_stdout(&cut.join("\n"), 3).expect("violations");
    assert_eq!(t.events.len(), 2);
    assert!(t.hard);
    assert_eq!(
        t.next(),
        Some(Next::Owner),
        "last strike 3/3 opens the gate"
    );
}

#[test]
fn a_soft_turn_notice_lists_count_paths_last_strike_and_recovery() {
    let soft = TurnViolations::from_stdout(&turn(&[("a.rs", 1), ("b.rs", 2)], false), 3).unwrap();
    let th = {
        let _g = i18n::scoped(Lang::Th);
        orchestrator::turn_notice(&soft)
    };
    let en = {
        let _g = i18n::scoped(Lang::En);
        orchestrator::turn_notice(&soft)
    };
    assert_ne!(th, en);
    for text in [&th, &en] {
        assert!(text.starts_with('⛔'), "{text}");
        assert!(text.contains("2"), "{text}");
        assert!(text.contains("a.rs") && text.contains("b.rs"), "{text}");
        assert!(text.contains("source"), "{text}");
        assert!(text.contains("2/3"), "{text}");
    }
    assert!(en.contains("recovered in the turn"), "{en}");
    assert!(en.contains("2 refusals"), "{en}");
    // A hard turn with one event: its notice is today's notice of that event.
    let one = TurnViolations::from_stdout(&turn(&[("a.rs", 1)], true), 3).unwrap();
    let _g = i18n::scoped(Lang::En);
    assert_eq!(
        orchestrator::turn_notice(&one),
        orchestrator::notice(one.last())
    );
}

#[test]
fn a_hard_turn_notice_lists_every_refusal_and_keeps_the_last_events_decision() {
    // Two soft refusals, then the hard stop: one notice names all three.
    let event = |path: &str, class: &str, strike: u32| {
        json!({"type": "policy_violation", "role": "orchestrator", "tool": "write_file",
            "paths": [path, "shared.rs"], "classes": [class], "layer": 2, "strike": strike,
            "restored": false, "quarantined": false})
        .to_string()
    };
    let out = [
        event("a.rs", "source", 1),
        event("b.rs", "test", 2),
        event("c.rs", "source", 3),
        json!({"type": "run_result", "output": {"type": "policy_violation",
            "message": "refused (strike 3)"}})
        .to_string(),
    ]
    .join("\n");
    let hard = TurnViolations::from_stdout(&out, 4).unwrap();
    assert_eq!(hard.next(), Some(Next::Resume), "last strike 3/4 resumes");
    assert_eq!(
        orchestrator::resume_prompt(hard.last()),
        orchestrator::resume_prompt(&hard.events[2])
    );
    let th = {
        let _g = i18n::scoped(Lang::Th);
        orchestrator::turn_notice(&hard)
    };
    let en = {
        let _g = i18n::scoped(Lang::En);
        orchestrator::turn_notice(&hard)
    };
    assert_ne!(th, en);
    for text in [&th, &en] {
        assert!(text.starts_with('⛔'), "{text}");
        assert!(text.contains("3"), "{text}");
        for p in ["a.rs", "b.rs", "c.rs", "source", "test", "3/4"] {
            assert!(text.contains(p), "{p} missing: {text}");
        }
        let head = text.lines().next().unwrap();
        assert_eq!(head.matches("shared.rs").count(), 1, "deduped: {head}");
    }
    assert!(en.contains("3 refusals"), "{en}");
    assert!(en.contains("resuming"), "{en}");
    assert!(!en.contains("recovered"), "{en}");
}

#[test]
fn the_next_step_follows_the_strike_and_quarantine() {
    assert_eq!(violation(1, 3).next(), Next::Resume);
    assert_eq!(violation(2, 3).next(), Next::Resume);
    assert_eq!(violation(3, 3).next(), Next::Owner);
    assert_eq!(violation(4, 3).next(), Next::Owner);
    assert_eq!(violation(1, 1).next(), Next::Owner);
    let q = Violation::from_stdout(&stdout(1, false, true), 3).unwrap();
    assert_eq!(q.next(), Next::Quarantine);
}

#[test]
fn the_notice_names_paths_class_layer_strike_in_both_languages() {
    let v = Violation::from_stdout(&stdout(1, true, false), 3).unwrap();
    let th = {
        let _g = i18n::scoped(Lang::Th);
        orchestrator::notice(&v)
    };
    let en = {
        let _g = i18n::scoped(Lang::En);
        orchestrator::notice(&v)
    };
    assert_ne!(th, en);
    for text in [&th, &en] {
        assert!(text.starts_with('⛔'), "{text}");
        assert!(text.contains("crates/bot/src/jobs.rs"), "{text}");
        assert!(text.contains("source"), "{text}");
        assert!(text.contains("layer 2"), "{text}");
        assert!(text.contains("1/3"), "{text}");
    }
    assert!(en.contains("restored"), "{en}");
    let q = Violation::from_stdout(&stdout(1, false, true), 3).unwrap();
    let _g = i18n::scoped(Lang::En);
    assert!(orchestrator::notice(&q).contains("could not be restored"));
}

/// Triage item 5: a layer 4-5 refusal with `restored: false, quarantined: false` is "not
/// restored" (a background command holds the files), never "nothing was written".
#[test]
fn a_not_restored_refusal_has_its_own_text_in_both_languages_and_the_resume_prompt() {
    let mut v = Violation::from_stdout(&stdout(1, false, false), 3).unwrap();
    v.layer = 4;
    assert_eq!(v.next(), Next::Resume);
    let th = {
        let _g = i18n::scoped(Lang::Th);
        orchestrator::notice(&v)
    };
    let en = {
        let _g = i18n::scoped(Lang::En);
        orchestrator::notice(&v)
    };
    assert!(
        en.contains("not restored yet") && !en.contains("nothing was written"),
        "{en}"
    );
    assert!(!th.contains("ยังไม่มีอะไรถูกเขียน") && th != en, "{th}");
    let prompt = orchestrator::resume_prompt(&v);
    assert!(prompt.contains("State: not restored yet"), "{prompt}");
    // Layer 2-3 (nothing ran or written) keeps its text.
    let plain = violation(1, 3);
    assert!(orchestrator::resume_prompt(&plain).contains("State: nothing was written"));
}

#[test]
fn the_resume_prompt_is_the_english_warning_whatever_the_ui_language() {
    let v = violation(1, 3);
    let (th, en) = (
        {
            let _g = i18n::scoped(Lang::Th);
            orchestrator::resume_prompt(&v)
        },
        {
            let _g = i18n::scoped(Lang::En);
            orchestrator::resume_prompt(&v)
        },
    );
    assert_eq!(th, en);
    assert!(en.starts_with("[POLICY VIOLATION — strike 1 of 3]"), "{en}");
    assert!(en.contains("crates/bot/src/jobs.rs") && en.contains("delegate"));
    // M7a: the delegation it names is the form the harness accepts (`agent` has no `role`
    // argument; a role child takes a `brief`).
    assert!(
        en.contains("agent {agent: \"coder\", cwd: ") && en.contains("brief: {"),
        "{en}"
    );
    assert!(!en.contains("role: \"coder\""), "{en}");
    assert!(en.is_ascii() || !en.chars().any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c)));
}

#[test]
fn the_owner_gate_has_a_resume_and_a_stop_option_in_one_resolver() {
    assert_eq!(GATE_KIND, "orchestrator_strike");
    let _g = i18n::scoped(Lang::En);
    let (resume, stop) = (orchestrator::resume_option(), orchestrator::stop_option());
    assert_ne!(resume, stop);
    // The question card and the answer reader agree, in either language.
    assert_eq!(orchestrator::answer(resume), Some(true));
    assert_eq!(orchestrator::answer(stop), Some(false));
    for lang in [Lang::Th, Lang::En] {
        let _g = i18n::scoped(lang);
        assert_eq!(
            orchestrator::answer(orchestrator::resume_option()),
            Some(true)
        );
        assert_eq!(
            orchestrator::answer(orchestrator::stop_option()),
            Some(false)
        );
    }
    assert_eq!(orchestrator::answer("something else"), None);
    let q = orchestrator::gate_question(&violation(3, 3));
    assert!(
        q.contains("3/3") && q.contains("crates/bot/src/jobs.rs"),
        "{q}"
    );
}

#[test]
fn the_strike_count_is_the_violations_file_and_resets_on_an_owner_message() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(orchestrator::strike_count(dir.path()), 0);
    let file = dir.path().join("orchestrator").join("violations.jsonl");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{\"strike\":1}\n{\"strike\":2}\n").unwrap();
    assert_eq!(orchestrator::strike_count(dir.path()), 2);
    // A resume or bot turn keeps the count; only the owner's own message resets it.
    assert!(!orchestrator::resets_strikes(TurnKind::PolicyResume));
    assert!(!orchestrator::resets_strikes(TurnKind::Bot));
    assert!(!orchestrator::resets_strikes(TurnKind::GoalLoop));
    assert!(orchestrator::resets_strikes(TurnKind::Owner));
    assert!(orchestrator::reset_strikes(dir.path()));
    assert_eq!(orchestrator::strike_count(dir.path()), 0);
    assert!(!file.exists());
    // The line stays on disk (archived), the harness counts from 1 again.
    let archived = std::fs::read_dir(dir.path().join("orchestrator"))
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().starts_with("violations-"));
    assert!(archived);
    assert!(!orchestrator::reset_strikes(dir.path()), "nothing to reset");
}

#[test]
fn the_policy_resume_kind_round_trips_and_is_a_plain_bot_turn() {
    assert_eq!(TurnKind::PolicyResume.as_str(), "policy_resume");
    assert_eq!(TurnKind::parse("policy_resume"), TurnKind::PolicyResume);
    assert!(!TurnKind::PolicyResume.long());
    assert!(!TurnKind::PolicyResume.allows_suite());
}

#[test]
fn a_30_path_violation_card_lists_20_paths_and_counts_the_rest() {
    let mut v = violation(1, 3);
    v.paths = (0..30).map(|i| format!("f{i}.rs")).collect();
    let n = orchestrator::notice(&v);
    assert!(
        n.contains("f19.rs (+10 more)") && !n.contains("f20.rs"),
        "{n}"
    );
    let mut few = violation(1, 3);
    few.paths = vec!["a".into(), "b".into(), "c".into()];
    assert!(orchestrator::notice(&few).contains("a, b, c ("));
}

#[test]
fn a_turn_notice_union_of_30_paths_lists_20_and_counts_the_rest() {
    let names: Vec<String> = (0..30).map(|i| format!("f{i}.rs")).collect();
    let events: Vec<(&str, u32)> = names.iter().map(|n| (n.as_str(), 1)).collect();
    let soft = TurnViolations::from_stdout(&turn(&events, false), 3).unwrap();
    let _g = i18n::scoped(Lang::En);
    let n = orchestrator::turn_notice(&soft);
    assert!(
        n.contains("f19.rs (+10 more)") && !n.contains("f20.rs"),
        "{n}"
    );
}
