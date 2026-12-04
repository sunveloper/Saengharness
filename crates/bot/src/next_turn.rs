//! One next-turn arbiter (ROADMAP §5.1, owner option A, 2026-11-23). After a finished turn four
//! drivers may want the thread's next turn: the goal loop, `!auto`, `!continue` and the follow-up
//! chain. Each used to decide and `start` on its own, so one finish could start two bot turns
//! (`!auto` + `!continue`), count a goal stall for a turn the goal never ran, or leave an old chain
//! timer to fire a third prompt. Now `finish` asks each driver what it wants, [`arbitrate`] picks
//! one winner by [`PRIORITY`], and only the winner writes its store and starts a turn; a loser
//! writes nothing and proposes again at the next finish. Doc: docs/next-turn.md.

use crate::goal::{self, Goal};

/// A driver that can start the next turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    Goal,
    Auto,
    Continue,
    Chain,
}

impl Driver {
    /// The name the `next_turn:` log lines carry.
    pub fn as_str(self) -> &'static str {
        match self {
            Driver::Goal => "goal",
            Driver::Auto => "auto",
            Driver::Continue => "continue",
            Driver::Chain => "chain",
        }
    }
}

/// `a,b` for the log line.
pub fn names(drivers: &[Driver]) -> String {
    drivers
        .iter()
        .map(|d| d.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// What the follow-up chain would do after this turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainPlan {
    /// No keyword rule matched the reply.
    Nothing,
    /// A rule matched but `AUTO_FOLLOWUP` is off.
    Off,
    /// Arm round `attempt` with this prompt (the chain wants a turn).
    Offer(u32, &'static str),
    /// Every round already ran: say so, no turn.
    Done,
}

/// Owner 2026-11-23: goal > auto > continue > chain.
pub const PRIORITY: [Driver; 4] = [Driver::Goal, Driver::Auto, Driver::Continue, Driver::Chain];

/// What the finished turn left, read once in `finish`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    pub error: bool,
    /// The turn posted an `ask_user` card.
    pub asked_user: bool,
    /// A gate is open on the thread (this turn's or an earlier one's).
    pub gate_open: bool,
    /// Another turn already waits in the thread (the owner wrote during this one).
    pub queued_behind: bool,
    /// The finished turn was the goal loop's own (`TurnKind::GoalLoop` or its scheduled retry):
    /// only such a turn adds to the loop's stall count (ROADMAP §2 P3: an owner chat turn did).
    pub loop_turn: bool,
}

impl Facts {
    /// The one pause rule every driver shares: the owner must answer, or the owner's own turn
    /// is next. (`!continue` also stops on the reply's wording, its own attended rule.)
    pub fn held(&self) -> bool {
        self.asked_user || self.gate_open || self.queued_behind
    }
}

/// Which drivers want a turn now (each already applied its own on/off and limits).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Wants {
    pub goal: bool,
    pub auto: bool,
    pub continue_: bool,
    pub chain: bool,
}

impl Wants {
    pub fn wants(&self, driver: Driver) -> bool {
        match driver {
            Driver::Goal => self.goal,
            Driver::Auto => self.auto,
            Driver::Continue => self.continue_,
            Driver::Chain => self.chain,
        }
    }
}

/// The arbiter's answer: at most one driver starts a turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decision {
    pub winner: Option<Driver>,
    /// Drivers that wanted a turn and lost to the winner, in priority order.
    pub losers: Vec<Driver>,
}

impl Decision {
    pub fn won(&self, driver: Driver) -> bool {
        self.winner == Some(driver)
    }
}

/// The winner by [`PRIORITY`]; none on an error turn (the goal loop schedules its own retry) or
/// while [`Facts::held`].
pub fn arbitrate(facts: &Facts, wants: &Wants) -> Decision {
    if facts.error || facts.held() {
        return Decision::default();
    }
    let mut wanting = PRIORITY.into_iter().filter(|d| wants.wants(*d));
    Decision {
        winner: wanting.next(),
        losers: wanting.collect(),
    }
}

/// Whether the goal loop would start a turn after this one, read-only: the stall count this turn
/// would reach (`moved` resets it, as `Goals::count_turn` does) must stay under `stall_turns`,
/// and [`goal::loop_step`] must say continue. The real count is written only when the goal wins.
pub fn goal_wants_turn(goal: &Goal, moved: bool, stall_turns: u32) -> bool {
    let mut next = goal.clone();
    if next.loop_on && next.status == goal::Status::Active && !next.complete() {
        next.loop_stall = if moved {
            0
        } else {
            next.loop_stall.saturating_add(1)
        };
    }
    !goal::stalled(&next, stall_turns) && goal::loop_step(&next) == goal::LoopStep::Continue
}
