//! Orchestrator policy (ROADMAP §Guard engine, owner gate A 2026-11-25). Lives in `common`
//! because the harness (tool guards), `rule_hook` (shell classifier) and the bot (turn-end
//! audit) all judge with it. M2: the file classes ([`Class`], `policy/class.rs`), the role × class
//! write matrix, the brief write scope and the verdicts (`policy/guard.rs`). O.R2: the English-only
//! LLM<->LLM text check (`policy/language.rs`, ROADMAP D11/D12). O.R3: the guard registry
//! ([`GUARDS`]) every role-file rule is paired with (ROADMAP D9/D10). The role guidebook
//! ([`guidebook`]): who may perform each action, derived from those sources.
//! docs/orchestrator.md#guard-engine.

mod class;
mod guard;
pub mod guidebook;
mod language;

pub use class::{Class, ClassCtx, is_env_file, is_env_template, is_sensitive_env};
pub use guard::{Access, SCOPE_ENV, Scope, Verdict, check, check_read, may_write};
pub use language::{MAX_QUOTED_NON_ENGLISH, NotEnglish, check_english};

/// Guard ids (D9, docs/orchestrator.md#rule-guard-pairing; TODO.md O.R3): every
/// `## Boundaries` rule of a role file ends in `[guard: <id>]` ([`guard_tag`]) and every
/// refusal of that guard names the same tag.
pub const GUARD_FILE_WRITE: &str = "file_write";
pub const GUARD_FILE_READ: &str = "file_read";
pub const GUARD_TOOLS: &str = "tools";
pub const GUARD_WORKTREE: &str = "worktree";
pub const GUARD_LANGUAGE: &str = "language";
pub const GUARD_SHELL: &str = "shell";
pub const GUARD_BRIEF: &str = "brief";
pub const GUARD_REPORT: &str = "report";
pub const GUARD_MERGE: &str = "merge";
pub const GUARD_WORKSPACE: &str = "workspace";

/// One built guard: its id, the roles whose rule file must state it, and what enforces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guard {
    pub id: &'static str,
    pub roles: &'static [Role],
    pub enforced_by: &'static str,
}

/// Every built guard. A guard planned for a later milestone is not here, and neither is its
/// rule (D10): the milestone that builds it adds both. docs/orchestrator.md#rule-guard-pairing.
pub const GUARDS: [Guard; 10] = [
    Guard {
        id: GUARD_FILE_WRITE,
        roles: &[Role::Orchestrator, Role::Coder, Role::Writer],
        enforced_by: "pre-call file guard: policy::check (role x class matrix, write scope) on write_file/str_replace",
    },
    Guard {
        id: GUARD_FILE_READ,
        roles: &Role::ALL,
        enforced_by: "pre-call read guard: policy::check_read (secret for every role, agent_state for every child) on read_files/glob/code_search/send_file",
    },
    Guard {
        id: GUARD_TOOLS,
        roles: &Role::ALL,
        enforced_by: "provisioning: a tool outside the role's roles::RoleSpec row is never offered and a call to it is refused",
    },
    Guard {
        id: GUARD_WORKTREE,
        roles: &[Role::Orchestrator, Role::Coder, Role::Writer],
        enforced_by: "worktree guard: agent refuses an editing child without its own worktree; a child's edit or command in the parent's tree is refused",
    },
    Guard {
        id: GUARD_LANGUAGE,
        roles: &Role::ALL,
        enforced_by: "language guard: policy::check_english on agent/send_message text (refused before spawn) and on a child's final answer (rewrite notes, then flagged)",
    },
    Guard {
        id: GUARD_SHELL,
        roles: &Role::ALL,
        enforced_by: "shell guard (harness::shell_guard, M3): rule_hook R7 refuses a run_terminal_command that writes a denied class, a child's push/switch/pull/branch change/ref write and git outside its own branch, any push/merge to main (layer 3); the per-command tree diff restores a change the role or its brief's write scope denies (layer 4, scope since M6); the HEAD guard moves a commit touching a denied path back and a child's ref change is undone (layer 5); the turn-end tree diff cross-checks",
    },
    Guard {
        id: GUARD_BRIEF,
        roles: &[Role::Orchestrator],
        enforced_by: "brief guard (harness::tools::agents::check_brief, M6): an orchestrator's role child takes a strict `brief` (brief::parse), not a free prompt; the session reuse rules, revision/review-fail caps, stuck items and the scope lease (notebook::brief_check), or an acceptance verify that runs a cargo test --test target the tree lacks, refuse it before anything starts",
    },
    Guard {
        id: GUARD_REPORT,
        roles: &[Role::Scout, Role::Coder, Role::Reviewer, Role::Writer],
        enforced_by: "attestation (harness::brief::child_end, M6): a briefed child's SAENGHARNESS_REPORT is checked against real git diff facts from its brief's base and the evidence ids the system issued for its commands; every mismatch and fabricated id is appended to its result and recorded in the Notebook",
    },
    Guard {
        id: GUARD_MERGE,
        roles: &[Role::Orchestrator],
        enforced_by: "merge gate (harness::tools::merge_branch, M7): merge_branch merges an item's branch only when the item is accepted (a reviewer pass with verified evidence, or override_reason), never into main/master, never with uncommitted changes; a conflict is aborted; notebook handover needs every item merged or closed and a passed drift review",
    },
    Guard {
        id: GUARD_WORKSPACE,
        roles: &[Role::Orchestrator, Role::Coder, Role::Writer],
        enforced_by: "in-place workspace guard (harness::tools::editor_lock, design thread-settings P1-P7): one editing child at a time and no cwd for it, no own file writes while it runs, merge_branch/merge_main refused, a child never commits or stashes, every top-level push waits for the owner's card",
    },
];

/// The guard `id`; `None` = not a built guard.
pub fn guard(id: &str) -> Option<&'static Guard> {
    GUARDS.iter().find(|g| g.id == id)
}

/// `[guard: <id>]`: the tag a rule ends in and a refusal of that guard carries.
pub fn guard_tag(id: &str) -> String {
    format!("[guard: {id}]")
}

/// The guard ids a text holds, in order (`[guard: a]`, `[guard: b]` = `["a", "b"]`).
pub fn guard_tags(text: &str) -> Vec<&str> {
    text.split("[guard: ")
        .skip(1)
        .filter_map(|rest| rest.split_once(']').map(|(id, _)| id.trim()))
        .collect()
}

/// The orchestrator roles, one permission class per agent id (docs/orchestrator.md#roles).
/// `browser` stays its own agent and `base3` the coding agent; neither is a role, so both keep
/// their current tools and prompt. Re-exported as `harness::roles::Role`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Orchestrator,
    Scout,
    Coder,
    Reviewer,
    Writer,
}

impl Role {
    /// Every role, in the docs/orchestrator.md#roles order.
    pub const ALL: [Role; 5] = [
        Role::Orchestrator,
        Role::Scout,
        Role::Coder,
        Role::Reviewer,
        Role::Writer,
    ];

    /// The agent id (`--agent`, the `agent` tool's `agent` field).
    pub fn id(self) -> &'static str {
        match self {
            Role::Orchestrator => "orchestrator",
            Role::Scout => "scout",
            Role::Coder => "coder",
            Role::Reviewer => "reviewer",
            Role::Writer => "writer",
        }
    }

    /// The role an agent id names; `None` = not a role (`base3`, `browser`, unknown).
    pub fn of(agent_id: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.id() == agent_id)
    }

    /// The orchestrator is the thread's top-level agent; every other role runs as a child.
    pub fn top_level(self) -> bool {
        self == Role::Orchestrator
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_role_id_round_trips_and_other_agents_are_not_roles() {
        for role in Role::ALL {
            assert_eq!(Role::of(role.id()), Some(role));
        }
        for other in ["base3", "browser", "", "Coder", "other"] {
            assert_eq!(Role::of(other), None, "{other}");
        }
        assert!(Role::Orchestrator.top_level());
        assert!(!Role::Coder.top_level());
    }

    /// M6: `brief` guards the orchestrator's delegation, `report` every child role's report.
    #[test]
    fn the_brief_and_report_guards_are_registered_for_their_roles() {
        let brief = guard(GUARD_BRIEF).expect("brief row");
        assert_eq!(brief.roles, [Role::Orchestrator]);
        let report = guard(GUARD_REPORT).expect("report row");
        assert_eq!(
            report.roles,
            [Role::Scout, Role::Coder, Role::Reviewer, Role::Writer]
        );
        assert!(guard("nope").is_none());
        for g in GUARDS {
            assert_eq!(guard_tags(&format!("x {}", guard_tag(g.id))), [g.id]);
        }
    }
}
