//! The role guidebook (docs/designs/role-guidebook.md D1, D7): which actor may perform each
//! action, derived from the enforcing sources ([`may_write`], [`check_read`], [`GUARDS`] ids and,
//! through the `offers` parameter, the harness's `roles::SPECS` rows). Pure: no IO, no second
//! hand-written permission table besides [`GUARD_ROUTES`] (one row per refusal kind a built
//! guard emits). docs/orchestrator.md#role-guidebook.

use super::guard::{Access, Verdict, check_read, may_write};
use super::{
    Class, GUARD_BRIEF, GUARD_FILE_READ, GUARD_FILE_WRITE, GUARD_LANGUAGE, GUARD_MERGE,
    GUARD_REPORT, GUARD_SHELL, GUARD_TOOLS, GUARD_WORKSPACE, GUARD_WORKTREE, Role,
};

/// Who may perform an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Actor {
    Role(Role),
    /// The `agent {agent: "browser"}` child (not a role).
    Browser,
    /// A system writer: `notebook` (the Notebook tool) or `git` (the merge tools / git itself).
    Tool(&'static str),
    Owner,
}

impl Actor {
    /// Least-privileged first: scout < reviewer < writer < coder < orchestrator, then browser,
    /// tool, owner.
    fn rank(self) -> u8 {
        match self {
            Actor::Role(Role::Scout) => 0,
            Actor::Role(Role::Reviewer) => 1,
            Actor::Role(Role::Writer) => 2,
            Actor::Role(Role::Coder) => 3,
            Actor::Role(Role::Orchestrator) => 4,
            Actor::Browser => 5,
            Actor::Tool(_) => 6,
            Actor::Owner => 7,
        }
    }

    /// `coder`, `browser`, `tool:notebook`, `owner`.
    pub fn id(self) -> String {
        match self {
            Actor::Role(r) => r.id().to_owned(),
            Actor::Browser => "browser".into(),
            Actor::Tool(t) => format!("tool:{t}"),
            Actor::Owner => "owner".into(),
        }
    }
}

/// Something an actor does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action<'a> {
    /// A tool call by name (`write_file`, `merge_main`, `roblox__find`).
    Tool(&'a str),
    Write(Class),
    Read(Class),
    /// A guarded operation: a [`GUARD_ROUTES`] `kind` (`shell:push_main`) of guard `id`.
    Guard {
        id: &'a str,
        kind: &'a str,
    },
}

impl Action<'_> {
    /// `write:<class>`, `read:<class>`, the guard kind, or the tool name.
    pub fn key(&self) -> String {
        match self {
            Action::Tool(n) => (*n).to_owned(),
            Action::Write(c) => format!("write:{}", c.id()),
            Action::Read(c) => format!("read:{}", c.id()),
            Action::Guard { kind, .. } => (*kind).to_owned(),
        }
    }
}

/// One refusal kind a built guard emits and who may do the refused operation instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardRoute {
    pub id: &'static str,
    /// `<id>:<operation>`.
    pub kind: &'static str,
    pub actors: &'static [Actor],
    /// What the guard refuses (English, one line).
    pub what: &'static str,
}

const SCOUT: Actor = Actor::Role(Role::Scout);
const REVIEWER: Actor = Actor::Role(Role::Reviewer);
const WRITER: Actor = Actor::Role(Role::Writer);
const CODER: Actor = Actor::Role(Role::Coder);
const ORCH: Actor = Actor::Role(Role::Orchestrator);

/// Every refusal kind of every built guard (harness refusal sites: `policy_guard.rs`,
/// `shell_guard.rs` + `common::rule_hook::r7`, `tools/worktree.rs`, `tools/agents.rs`,
/// `tools/merge.rs`, `tools/notebook.rs` handover, `tools/sub_agent_models.rs`). A guard that
/// gains a refusal kind adds its row here; `every_action_has_an_actor` checks each row.
pub const GUARD_ROUTES: &[GuardRoute] = &[
    GuardRoute {
        id: GUARD_FILE_WRITE,
        kind: "file_write:class",
        actors: &[WRITER, CODER, ORCH],
        what: "a file tool write to a class the role may not write (exact actors: write:<class>)",
    },
    GuardRoute {
        id: GUARD_FILE_WRITE,
        kind: "file_write:scope",
        actors: &[CODER],
        what: "a write outside the brief's files.write globs, or a scoped write with no scope",
    },
    GuardRoute {
        id: GUARD_FILE_READ,
        kind: "file_read:secret",
        actors: &[Actor::Owner],
        what: "a read of a secret file",
    },
    GuardRoute {
        id: GUARD_FILE_READ,
        kind: "file_read:agent_state",
        actors: &[ORCH],
        what: "a child's read of agent_state (session, Notebook, sub-agent state)",
    },
    GuardRoute {
        id: GUARD_TOOLS,
        kind: "tools:not_offered",
        actors: &[ORCH],
        what: "a call to a tool outside the role's row (exact actors: the tool name)",
    },
    GuardRoute {
        id: GUARD_TOOLS,
        kind: "tools:sub_agent_models",
        actors: &[ORCH],
        what: "a set_sub_agent_models proposal outside the parent's model/effort ceiling",
    },
    GuardRoute {
        id: GUARD_WORKTREE,
        kind: "worktree:edit_in_parent",
        actors: &[CODER],
        what: "a child's edit or command in the parent's working tree (do it in its own worktree)",
    },
    GuardRoute {
        id: GUARD_WORKTREE,
        kind: "worktree:no_own_worktree",
        actors: &[ORCH],
        what: "an editing child spawned without its own worktree on its own branch (`cwd: \"new\"`)",
    },
    GuardRoute {
        id: GUARD_WORKSPACE,
        kind: "workspace:editor_busy",
        actors: &[ORCH],
        what: "in place: a second editing child, or the orchestrator's own file write, while an editor runs (wait with task_output)",
    },
    GuardRoute {
        id: GUARD_WORKSPACE,
        kind: "workspace:child_cwd",
        actors: &[ORCH],
        what: "in place: an editing child given a `cwd` (`new` or a dir); spawn it without `cwd`",
    },
    GuardRoute {
        id: GUARD_WORKSPACE,
        kind: "workspace:child_commit",
        actors: &[ORCH],
        what: "in place: a child's commit or stash in the shared tree; the top-level turn commits at handover",
    },
    GuardRoute {
        id: GUARD_WORKSPACE,
        kind: "workspace:no_merge",
        actors: &[ORCH],
        what: "in place: merge_branch has nothing to merge (it marks accepted items merged) and merge_main has no integration branch; commit at handover",
    },
    GuardRoute {
        id: GUARD_LANGUAGE,
        kind: "language:non_english",
        actors: &[ORCH],
        what: "non-English LLM<->LLM text; only the orchestrator writes the owner's language, to the owner",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:write_class",
        actors: &[WRITER, CODER, ORCH],
        what: "a command or commit that writes a class or path the role or its scope denies (exact actors: write:<class>)",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:child_push",
        actors: &[ORCH],
        what: "a child's git push; its caller merges its branch",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:child_ref_change",
        actors: &[ORCH],
        what: "a child's switch/pull/branch create-delete-rename/update-ref/remote/config/worktree add/fetch refspec/stash branch",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:main_only_commit",
        actors: &[Actor::Tool("merge_main")],
        what: "a commit or stash by a child in a main-only repo (design main-only-repos D4)",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:child_git_redirected",
        actors: &[ORCH],
        what: "a child's writing git outside its own worktree (-C, --git-dir, --work-tree, GIT_* env, cd)",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:child_rebase_exec",
        actors: &[ORCH],
        what: "a child's interactive/--exec rebase or `rebase <upstream> <branch>`",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:full_shell_form",
        actors: &[ORCH],
        what: "an orchestrator git command in an unsafe form (alias, expanded dir, runner, config override); rerun it plainly",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:push_main",
        actors: &[ORCH],
        what: "a push or merge to main/master in a solo repo (the orchestrator's merge_main tool)",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:push_main_non_solo",
        actors: &[Actor::Owner],
        what: "a push to main/master, or a bare push, in a non-solo repo",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:force_push",
        actors: &[Actor::Owner],
        what: "a force/mirror/prune/delete push, reset, rename or delete of main/master, or a history rewrite",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:push_in_place",
        actors: &[Actor::Owner],
        what: "an in-place top-level git push: always the owner's card, even unattended (design thread-settings P7)",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:symbolic_ref",
        actors: &[Actor::Owner],
        what: "`git symbolic-ref HEAD` aimed at main/master: it moves HEAD without updating the tree; the route is `git switch <branch>`",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:main_rewrite",
        actors: &[Actor::Owner],
        what: "a reset or rebase that moves main/master (the orchestrator's owner card under full_shell)",
    },
    GuardRoute {
        id: GUARD_SHELL,
        kind: "shell:deploy",
        actors: &[Actor::Owner],
        what: "a command naming deploy",
    },
    GuardRoute {
        id: GUARD_BRIEF,
        kind: "brief:free_prompt",
        actors: &[ORCH],
        what: "a role child started with a free prompt, a brief to a non-role, or a non-role child of the orchestrator",
    },
    GuardRoute {
        id: GUARD_BRIEF,
        kind: "brief:check",
        actors: &[ORCH],
        what: "a brief the Notebook refuses (session reuse, revision/review-fail caps, stuck item, scope lease)",
    },
    GuardRoute {
        id: GUARD_BRIEF,
        kind: "brief:missing_test_target",
        actors: &[CODER],
        what: "an acceptance verify that runs a cargo test --test target the tree lacks",
    },
    GuardRoute {
        id: GUARD_REPORT,
        kind: "report:mismatch",
        actors: &[SCOUT, REVIEWER, WRITER, CODER],
        what: "a child report claim that git or the issued evidence ids do not back",
    },
    GuardRoute {
        id: GUARD_MERGE,
        kind: "merge:not_accepted",
        actors: &[REVIEWER],
        what: "merge_branch of an item without a reviewer pass with verified evidence",
    },
    GuardRoute {
        id: GUARD_MERGE,
        kind: "merge:child_uncommitted",
        actors: &[WRITER, CODER],
        what: "merge_branch of a child branch with uncommitted changes in its worktree",
    },
    GuardRoute {
        id: GUARD_MERGE,
        kind: "merge:empty",
        actors: &[CODER],
        what: "merge_branch of a main-only child whose worktree holds no change against its base tree",
    },
    GuardRoute {
        id: GUARD_MERGE,
        kind: "merge:hook_rejected",
        actors: &[CODER],
        what: "a main-only repo's hook rejected the one commit on main (the coder fixes what the hook names)",
    },
    GuardRoute {
        id: GUARD_MERGE,
        kind: "merge:conflict",
        actors: &[CODER],
        what: "a merge that conflicts (resolved on the child's branch)",
    },
    GuardRoute {
        id: GUARD_MERGE,
        kind: "merge:target",
        actors: &[ORCH],
        what: "merge_branch into main/master, a detached HEAD, its own branch, or a dirty target tree; merge_main before every item is merged or closed",
    },
    GuardRoute {
        id: GUARD_MERGE,
        kind: "merge:main_owner",
        actors: &[Actor::Owner],
        what: "main lands by the owner: non-solo repo, `merge_main = never`, or an unanswered merge card",
    },
];

/// Tool name prefixes no role row offers on purpose (owner only).
pub const OWNER_TOOL_PREFIXES: &[&str] = &["gemini-subagent__", "roblox__"];

/// Every action routed only to [`Actor::Owner`] (D7, pinned): action keys, plus
/// `<prefix>*` for [`OWNER_TOOL_PREFIXES`]. A new owner-only action fails the coverage test
/// until it is added here deliberately; the harness tool test reuses it.
pub const OWNER_ONLY: &[&str] = &[
    "read:secret",
    "write:secret",
    "file_read:secret",
    "shell:push_main_non_solo",
    "merge:main_owner",
    "shell:force_push",
    "shell:push_in_place",
    "shell:symbolic_ref",
    "shell:main_rewrite",
    "shell:deploy",
    "gemini-subagent__*",
    "roblox__*",
];

/// The guard route of `kind`; `None` = not a known refusal kind.
pub fn route(kind: &str) -> Option<&'static GuardRoute> {
    GUARD_ROUTES.iter().find(|r| r.kind == kind)
}

/// Who may perform `action`, least-privileged first. `offers(role, tool)` answers from the
/// harness's role rows (`roles::spec(role).offers(tool)`); only [`Action::Tool`] asks it.
/// Empty = no actor (unknown guard kind).
pub fn authorized(action: &Action, offers: &dyn Fn(Role, &str) -> bool) -> Vec<Actor> {
    let roles = |keep: &dyn Fn(Role) -> bool| -> Vec<Actor> {
        Role::ALL
            .into_iter()
            .filter(|r| keep(*r))
            .map(Actor::Role)
            .collect()
    };
    let mut actors = match *action {
        Action::Tool(name) if name.starts_with("browser") => vec![Actor::Browser],
        Action::Tool(name) => roles(&|r| offers(r, name)),
        Action::Write(class) => roles(&|r| may_write(r, class) != Access::Deny),
        Action::Read(class) => roles(&|r| check_read(r, class) == Verdict::Allow),
        Action::Guard { id, kind } => route(kind)
            .filter(|r| r.id == id)
            .map(|r| r.actors.to_vec())
            .unwrap_or_default(), // silent-ok: unknown kind = no actor, the coverage test names it
    };
    if actors.is_empty() {
        // The system writers of the classes no role writes with a file tool; else the owner.
        match *action {
            Action::Write(Class::AgentState) => actors.push(Actor::Tool("notebook")),
            Action::Write(Class::Vcs) => actors.push(Actor::Tool("git")),
            Action::Guard { .. } => {}
            _ => actors.push(Actor::Owner),
        }
    }
    actors.sort_by_key(|a| a.rank());
    actors
}

/// An action the role may not do, and who may.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denied {
    pub action: String,
    pub authorized: Vec<Actor>,
}

/// The guidebook entry of one role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleCard {
    pub role: Role,
    pub may: Vec<String>,
    pub may_not: Vec<Denied>,
}

/// Every action of the guidebook: `tools` (the harness passes every tool name), every class
/// written and read, every guard route.
fn actions<'a>(tools: &'a [&'a str]) -> Vec<Action<'a>> {
    let mut out: Vec<Action> = tools.iter().map(|t| Action::Tool(t)).collect();
    out.extend(Class::ALL.into_iter().map(Action::Write));
    out.extend(Class::ALL.into_iter().map(Action::Read));
    out.extend(GUARD_ROUTES.iter().map(|r| Action::Guard {
        id: r.id,
        kind: r.kind,
    }));
    out
}

/// The guidebook entry of `role` over `tools` + every class + every guard route.
pub fn entry(role: Role, tools: &[&str], offers: &dyn Fn(Role, &str) -> bool) -> RoleCard {
    let mut card = RoleCard {
        role,
        may: Vec::new(),
        may_not: Vec::new(),
    };
    for action in actions(tools) {
        let authorized = authorized(&action, offers);
        if authorized.contains(&Actor::Role(role)) {
            card.may.push(action.key());
        } else {
            card.may_not.push(Denied {
                action: action.key(),
                authorized,
            });
        }
    }
    card
}

impl RoleCard {
    /// English text for the `role_guide` tool: `role`, `may:` line, one `may_not` line each.
    pub fn render(&self) -> String {
        let mut out = format!(
            "role {}\nmay: {}\nmay_not:\n",
            self.role.id(),
            self.may.join(", ")
        );
        for d in &self.may_not {
            let who: Vec<String> = d.authorized.iter().map(|a| a.id()).collect();
            out.push_str(&format!("- {} -> {}\n", d.action, who.join(", ")));
        }
        out
    }
}

/// Every role's card, rendered, in [`Role::ALL`] order.
pub fn table(tools: &[&str], offers: &dyn Fn(Role, &str) -> bool) -> String {
    Role::ALL
        .into_iter()
        .map(|r| entry(r, tools, offers).render())
        .collect::<Vec<_>>()
        .join("\n")
}
