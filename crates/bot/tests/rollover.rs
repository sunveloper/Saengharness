//! Rollover decision, seed fit, digest,
//! handoff prompt; plus the rollover state file (load defaults, corrupt file, atomic save).
//! Skipped here: `_strip_injected_blocks` / compacted transcript (session store, M3.9) and the
//! module-purity AST check (Rust module has no I/O besides the state file helpers).

use bot::claude::rollover::{
    CLAUDE_STATE_FILE, HANDOFF_PROMPT_TEMPLATE, Limits, ROLLOVER_TOKENS_DEFAULT, RolloverReason,
    RolloverState, SeedInput, build_seed, fit_seed, handoff_prompt, load_state,
    repo_reread_directive, save_state, seed_digest, should_rollover,
};
use serde_json::json;

fn limits() -> Limits {
    Limits::default()
}

fn sr(turns: i64, prefix: Option<i64>) -> Option<RolloverReason> {
    should_rollover(turns, prefix, false, &limits())
}

#[test]
fn should_rollover_turns() {
    assert_eq!(sr(100, None), Some(RolloverReason::Turns));
    assert_eq!(sr(150, None), Some(RolloverReason::Turns));
}

#[test]
fn should_rollover_tokens() {
    assert_eq!(
        sr(5, Some(ROLLOVER_TOKENS_DEFAULT)),
        Some(RolloverReason::Tokens)
    );
    assert_eq!(sr(5, Some(999_999)), Some(RolloverReason::Tokens));
}

#[test]
fn should_rollover_none_below_limits() {
    assert_eq!(sr(0, None), None);
    assert_eq!(sr(5, Some(1_000)), None);
    assert_eq!(sr(99, None), None);
    assert_eq!(sr(5, None), None);
}

#[test]
fn should_rollover_disabled_limits() {
    let no_turns = Limits {
        max_turns: 0,
        ..limits()
    };
    let no_tokens = Limits {
        max_tokens: 0,
        ..limits()
    };
    let none = Limits {
        max_turns: 0,
        max_tokens: 0,
        ..limits()
    };
    let negative = Limits {
        max_turns: -5,
        ..limits()
    };
    assert_eq!(should_rollover(10_000, None, false, &no_turns), None);
    assert_eq!(
        should_rollover(5, Some(1_000_000_000), false, &no_tokens),
        None
    );
    assert_eq!(
        should_rollover(10_000, Some(1_000_000_000), false, &none),
        None
    );
    assert_eq!(should_rollover(10_000, None, false, &negative), None);
}

#[test]
fn should_rollover_turns_wins() {
    assert_eq!(sr(200, Some(500_000)), Some(RolloverReason::Turns));
    assert_eq!(
        sr(100, Some(ROLLOVER_TOKENS_DEFAULT)),
        Some(RolloverReason::Turns)
    );
}

#[test]
fn should_rollover_pushed() {
    let push = Limits {
        push_min_tokens: 20_000,
        ..limits()
    };
    assert_eq!(
        should_rollover(5, Some(20_000), true, &push),
        Some(RolloverReason::Pushed)
    );
    assert_eq!(should_rollover(5, Some(19_999), true, &push), None);
    assert_eq!(should_rollover(5, None, true, &push), None);
    assert_eq!(should_rollover(5, Some(90_000), false, &push), None);
    let off = Limits {
        push_min_tokens: 0,
        ..limits()
    };
    assert_eq!(should_rollover(5, Some(90_000), true, &off), None);
    assert_eq!(should_rollover(5, Some(90_000), true, &limits()), None);
}

#[test]
fn should_rollover_size_wins_over_pushed() {
    let push = Limits {
        push_min_tokens: 1,
        ..limits()
    };
    assert_eq!(
        should_rollover(100, Some(90_000), true, &push),
        Some(RolloverReason::Turns)
    );
    assert_eq!(
        should_rollover(5, Some(ROLLOVER_TOKENS_DEFAULT), true, &push),
        Some(RolloverReason::Tokens)
    );
}

#[test]
fn reason_strings_are_stable() {
    assert_eq!(RolloverReason::Turns.as_str(), "turns");
    assert_eq!(RolloverReason::Tokens.as_str(), "tokens");
    assert_eq!(RolloverReason::Pushed.as_str(), "pushed");
}

const HEADER_START: &str = "[Session rollover — reason: ";
const DISK_START: &str = "This is a fresh session continuing an earlier one, not a new thread.";

fn clen(s: &str) -> usize {
    s.chars().count()
}

#[test]
fn build_seed_sections_in_order() {
    let gates = vec!["Gate one?".to_string(), "Gate two?".to_string()];
    let seed = build_seed(&SeedInput {
        summary: Some("What happened so far"),
        transcript: "old chat",
        goal_block: Some("Ship the thing"),
        gates: &gates,
        diff_stat: " 2 files changed, 5 insertions",
        ..SeedInput::new("turns")
    });
    assert!(seed.starts_with(HEADER_START));
    assert!(seed.contains(DISK_START));
    assert!(seed.contains("check the files on disk"));
    assert!(seed.contains("not a new thread"), "{seed}");
    assert!(seed.contains("## Latest owner instruction"), "{seed}");
    let order: Vec<usize> = [
        "## Handoff summary",
        "## Repo goal",
        "## Open owner gates",
        "## Uncommitted changes (git diff --stat)",
    ]
    .iter()
    .map(|h| seed.find(h).expect(h))
    .collect();
    let mut sorted = order.clone();
    sorted.sort();
    assert_eq!(order, sorted);
    assert!(seed.contains("- Gate one?\n- Gate two?"));
}

/// Feedback theme 8 (#15): a rollover prompt carried the handoff summary AND the replayed
/// turns. The summary already quotes the owner's messages, so the transcript goes in only as
/// the fallback when the handoff gave no summary.
#[test]
fn build_seed_carries_the_summary_or_the_transcript_never_both() {
    let with_summary = build_seed(&SeedInput {
        summary: Some("What happened so far"),
        transcript: "old chat",
        ..SeedInput::new("tokens")
    });
    assert!(
        with_summary.contains("## Handoff summary"),
        "{with_summary}"
    );
    assert!(
        !with_summary.contains("## Earlier conversation"),
        "{with_summary}"
    );
    assert!(!with_summary.contains("old chat"), "{with_summary}");
    for summary in [None, Some("  ")] {
        let fallback = build_seed(&SeedInput {
            summary,
            transcript: "old chat",
            ..SeedInput::new("tokens")
        });
        assert!(!fallback.contains("## Handoff summary"), "{fallback}");
        assert!(
            fallback.contains("## Earlier conversation (compacted)\nold chat"),
            "{fallback}"
        );
    }
}

#[test]
fn build_seed_omits_empty_sections() {
    let bare = build_seed(&SeedInput::new("tokens"));
    assert!(bare.starts_with(HEADER_START));
    for heading in [
        "## Handoff summary",
        "## Repo goal",
        "## Open owner gates",
        "## Uncommitted changes",
        "## Earlier conversation",
    ] {
        assert!(!bare.contains(heading), "{heading}");
    }
    let gates = vec![String::new(), "  ".to_string()];
    let blank = build_seed(&SeedInput {
        summary: Some("   "),
        transcript: "  \n  ",
        gates: &gates,
        ..SeedInput::new("r")
    });
    assert!(!blank.contains("## Handoff summary") && !blank.contains("## Open owner gates"));
}

#[test]
fn build_seed_trims_transcript_start_first() {
    let transcript = format!("CHAT-START-MARKER{}THE-END-OF-THE-CHAT", "X".repeat(5000));
    let seed = build_seed(&SeedInput {
        transcript: &transcript,
        max_chars: 600,
        ..SeedInput::new("turns")
    });
    assert!(clen(&seed) <= 600);
    assert!(seed.starts_with(HEADER_START));
    assert!(seed.contains("## Earlier conversation (compacted)"));
    assert!(seed.ends_with("THE-END-OF-THE-CHAT"));
    assert!(seed.contains('…'));
    assert!(!seed.contains("CHAT-START-MARKER"));
}

#[test]
fn build_seed_cuts_transcript_at_a_line_boundary() {
    let transcript: Vec<String> = (0..400)
        .map(|i| format!("line {i} with some words"))
        .collect();
    let transcript = transcript.join("\n");
    let seed = build_seed(&SeedInput {
        transcript: &transcript,
        max_chars: 600,
        ..SeedInput::new("turns")
    });
    let body = seed
        .split_once("## Earlier conversation (compacted)\n")
        .unwrap()
        .1;
    assert!(body.starts_with("…\nline "), "{body:?}");
    assert!(body.ends_with("line 399 with some words"));
}

#[test]
fn build_seed_drops_sections_bottom_up() {
    let big = "y".repeat(2000);
    let gates = vec!["keep me in gates?".to_string()];
    let common = SeedInput {
        summary: Some("S"),
        transcript: &big,
        goal_block: Some("GOAL"),
        gates: &gates,
        diff_stat: &big,
        ..SeedInput::new("tokens")
    };
    let loose = build_seed(&SeedInput {
        max_chars: 600,
        ..common
    });
    assert!(clen(&loose) <= 600);
    assert!(!loose.contains("## Earlier conversation"));
    assert!(!loose.contains("## Uncommitted changes"));
    assert!(loose.contains("- keep me in gates?"));
    assert!(loose.contains("## Repo goal") && loose.contains("GOAL"));

    let tight = build_seed(&SeedInput {
        max_chars: 430,
        ..common
    });
    assert!(clen(&tight) <= 430);
    assert!(!tight.contains("## Open owner gates"));
    assert!(tight.contains("## Handoff summary") && tight.contains("## Repo goal"));
    assert!(tight.starts_with(HEADER_START));
}

#[test]
fn build_seed_never_exceeds_max_chars() {
    let summary = "S".repeat(5000);
    let seed = build_seed(&SeedInput {
        summary: Some(&summary),
        max_chars: 500,
        ..SeedInput::new("tokens")
    });
    assert!(clen(&seed) <= 500);
    assert!(seed.starts_with(HEADER_START));
    assert!(seed.contains(DISK_START));
    assert!(seed.contains('…'));

    let floor = build_seed(&SeedInput {
        summary: Some(&summary),
        max_chars: 50,
        ..SeedInput::new("tokens")
    });
    assert!(clen(&floor) <= 50);
    assert!(floor.starts_with(HEADER_START));
}

#[test]
fn handoff_prompt_has_all_headings() {
    let headings = [
        "## Latest owner instruction",
        "## Goal",
        "## User messages",
        "## Decisions",
        "## Files touched",
        "## Errors and Fixes",
        "## Shell snippets",
        "## Current state",
        "## Where work stopped",
        "## Unfinished work",
        "## Risks",
        "## Next step",
        "## Open questions",
    ];
    let at: Vec<usize> = headings
        .iter()
        .map(|h| HANDOFF_PROMPT_TEMPLATE.find(h).expect(h))
        .collect();
    let mut sorted = at.clone();
    sorted.sort();
    assert_eq!(at, sorted);
    let lowered = HANDOFF_PROMPT_TEMPLATE.to_lowercase();
    for needle in [
        "do not run any tools",
        "do not change any files",
        "summary text only",
        "earlier handoff summary",
        "fold",
        // 2026-11-07 job 7f9ca663: the new session must act on the owner's last order at once.
        "quote the owner's most recent instruction verbatim",
        "the task to continue immediately",
        "expires with the owner's next message",
        // Feedback theme 9 (#33 #38): the next session re-derived repeated commands from docs.
        "used 3 or more times",
        "the last 20 command lines",
    ] {
        assert!(lowered.contains(needle), "{needle}");
    }
}

#[test]
fn handoff_prompt_carries_harness_rules() {
    let lowered = HANDOFF_PROMPT_TEMPLATE.to_lowercase();
    assert!(lowered.contains("## errors and fixes"));
    assert!(lowered.contains("(none)"));
    assert!(handoff_prompt(16_000).contains("Stay under 16000 characters."));
    assert!(handoff_prompt(500).contains("Stay under 500 characters."));
    assert!(!handoff_prompt(500).contains('{'));
    assert!(lowered.contains("exact") && lowered.contains("correct"));
    assert!(lowered.contains("stale"));
}

#[test]
fn seed_digest_names_only_what_survived_truncation() {
    let summary = "S".repeat(400);
    let transcript = "T".repeat(400);
    let input = SeedInput {
        summary: Some(&summary),
        transcript: &transcript,
        diff_stat: "a.py | 1 +",
        max_chars: 520,
        ..SeedInput::new("tokens")
    };
    let (text, sections) = fit_seed(&input);
    assert_eq!(text, build_seed(&input));
    let digest = seed_digest(&sections, 9);
    assert!(!digest.contains("transcript") && !digest.contains("diff"));
    let handoff = sections
        .iter()
        .find(|(t, _)| *t == "## Handoff summary")
        .unwrap();
    assert_eq!(
        digest,
        format!("📦 ส่งต่อ: handoff {} ตัวอักษร", clen(&handoff.1))
    );
}

#[test]
fn seed_digest_marks_cut_transcript() {
    let long = "T".repeat(600);
    let (_t, sections) = fit_seed(&SeedInput {
        transcript: &long,
        max_chars: 500,
        ..SeedInput::new("tokens")
    });
    assert_eq!(
        seed_digest(&sections, 9),
        "📦 ส่งต่อ: transcript ท้าย 9 เทิร์น (ตัดต้น)"
    );
    let (_t, sections) = fit_seed(&SeedInput {
        transcript: "T",
        max_chars: 500,
        ..SeedInput::new("tokens")
    });
    assert_eq!(seed_digest(&sections, 9), "📦 ส่งต่อ: transcript 9 เทิร์น");
    assert_eq!(seed_digest(&[], 9), "");
}

#[test]
fn seed_digest_counts_diff_files() {
    let (_t, sections) = fit_seed(&SeedInput {
        summary: Some("sum"),
        diff_stat: " a.py | 1 +\n b.py | 2 +-\n 2 files changed",
        ..SeedInput::new("tokens")
    });
    assert_eq!(
        seed_digest(&sections, 3),
        "📦 ส่งต่อ: handoff 3 ตัวอักษร · diff 2 ไฟล์"
    );
}

#[test]
fn overlong_summary_keeps_next_step_and_open_questions() {
    let summary = format!(
        "## Goal\nG\n## Decisions\n{}\n## Next step\nNEXT\n## Open questions\nOPEN",
        "D".repeat(3000)
    );
    let seed = build_seed(&SeedInput {
        summary: Some(&summary),
        max_chars: 1200,
        ..SeedInput::new("tokens")
    });
    assert!(clen(&seed) <= 1200);
    assert!(seed.contains("## Goal") && seed.contains("NEXT") && seed.contains("OPEN"));
    assert!(seed.contains('…'));
}

#[test]
fn seed_lengths_count_chars_not_bytes() {
    let summary = "ก".repeat(5000);
    let seed = build_seed(&SeedInput {
        summary: Some(&summary),
        max_chars: 300,
        ..SeedInput::new("tokens")
    });
    assert!(clen(&seed) <= 300);
    assert!(clen(&seed) > 250, "Thai text cut as bytes: {}", clen(&seed));
}

#[test]
fn reread_directive_names_the_repo() {
    assert_eq!(
        repo_reread_directive("C:\\r"),
        "[Fresh session] The granted repo is C:\\r. Before acting, re-read its root README.md, AGENTS.md and CLAUDE.md (whichever exist) and follow their rules — the earlier session's reads did not carry over."
    );
}

// ── rollover state file ───────────────────────────────────────────────

#[test]
fn state_defaults_when_missing_or_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(CLAUDE_STATE_FILE);
    assert_eq!(load_state(&path), RolloverState::default());
    std::fs::write(&path, "{not json").unwrap();
    assert_eq!(load_state(&path), RolloverState::default());
    std::fs::write(&path, "[1, 2]").unwrap();
    assert_eq!(load_state(&path), RolloverState::default());
}

#[test]
fn state_load_keeps_only_well_typed_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(CLAUDE_STATE_FILE);
    std::fs::write(
        &path,
        r#"{"turn_base": true, "prefix_tokens": "9", "inject_hash": 5, "pushed": 1}"#,
    )
    .unwrap();
    assert_eq!(load_state(&path), RolloverState::default());
    std::fs::write(
        &path,
        r#"{"turn_base": 7, "prefix_tokens": 4200, "inject_hash": "ab", "pushed": true}"#,
    )
    .unwrap();
    assert_eq!(
        load_state(&path),
        RolloverState {
            turn_base: 7,
            prefix_tokens: Some(4200),
            inject_hash: Some("ab".into()),
            pushed: true,
        }
    );
}

#[test]
fn state_save_round_trips_and_omits_unset_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub").join(CLAUDE_STATE_FILE);
    let state = RolloverState {
        turn_base: 3,
        prefix_tokens: None,
        inject_hash: None,
        pushed: false,
    };
    save_state(&path, &state).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value, json!({"turn_base": 3, "prefix_tokens": null}));
    assert!(!path.with_extension("json.tmp").exists());
    assert_eq!(load_state(&path), state);
}
