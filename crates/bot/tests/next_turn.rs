//! `next_turn::arbitrate` (ROADMAP §5.1, owner option A): one winner per finished turn by the
//! owner's priority goal > auto > continue > chain; nothing while held or after an error.

use bot::next_turn::{Driver, Facts, PRIORITY, Wants, arbitrate, goal_wants_turn, names};

fn all() -> Wants {
    Wants {
        goal: true,
        auto: true,
        continue_: true,
        chain: true,
    }
}

#[test]
fn the_priority_is_goal_then_auto_then_continue_then_chain() {
    assert_eq!(
        PRIORITY,
        [Driver::Goal, Driver::Auto, Driver::Continue, Driver::Chain]
    );
    let d = arbitrate(&Facts::default(), &all());
    assert_eq!(d.winner, Some(Driver::Goal));
    assert_eq!(d.losers, [Driver::Auto, Driver::Continue, Driver::Chain]);
    assert_eq!(names(&d.losers), "auto,continue,chain");
}

#[test]
fn every_pair_has_one_winner_the_higher_one() {
    for (i, high) in PRIORITY.iter().enumerate() {
        for low in &PRIORITY[i + 1..] {
            let mut wants = Wants::default();
            for d in [high, low] {
                match d {
                    Driver::Goal => wants.goal = true,
                    Driver::Auto => wants.auto = true,
                    Driver::Continue => wants.continue_ = true,
                    Driver::Chain => wants.chain = true,
                }
            }
            let d = arbitrate(&Facts::default(), &wants);
            assert_eq!(d.winner, Some(*high), "{high:?} vs {low:?}");
            assert_eq!(d.losers, [*low], "{high:?} vs {low:?}");
            assert!(d.won(*high) && !d.won(*low));
        }
    }
}

#[test]
fn each_pause_fact_and_an_error_start_nothing() {
    let paused = [
        Facts {
            error: true,
            ..Facts::default()
        },
        Facts {
            asked_user: true,
            ..Facts::default()
        },
        Facts {
            gate_open: true,
            ..Facts::default()
        },
        Facts {
            queued_behind: true,
            ..Facts::default()
        },
    ];
    for facts in paused {
        let d = arbitrate(&facts, &all());
        assert_eq!(d.winner, None, "{facts:?}");
        assert!(d.losers.is_empty(), "{facts:?}");
    }
    assert!(!Facts::default().held());
}

#[test]
fn no_driver_wanting_is_no_turn() {
    assert_eq!(arbitrate(&Facts::default(), &Wants::default()).winner, None);
}

fn looping_goal(stall: u32) -> bot::goal::Goal {
    let dir = tempfile::tempdir().unwrap();
    let goals = bot::goal::Goals::open(&dir.path().join("bot.db"), 10).unwrap();
    goals
        .propose("k", "ship", &["it ships".into()], "", None)
        .unwrap();
    goals.activate("k").unwrap();
    let mut goal = goals.start_loop("k").unwrap().expect("loop on");
    goal.loop_stall = stall;
    goal
}

#[test]
fn the_goal_proposal_reads_the_stall_it_would_reach_without_writing_it() {
    let goal = looping_goal(0);
    assert!(goal_wants_turn(&goal, false, 2), "stall 1 of 2: go on");
    let near = looping_goal(1);
    assert!(!goal_wants_turn(&near, false, 2), "stall 2 of 2: stop");
    assert!(goal_wants_turn(&near, true, 2), "progress resets it");
    assert_eq!(near.loop_stall, 1, "the proposal writes nothing");
    let mut off = looping_goal(0);
    off.loop_on = false;
    assert!(!goal_wants_turn(&off, true, 2), "loop off");
}
