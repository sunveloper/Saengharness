//! The role × class write matrix, the brief write scope and the verdicts the harness's pre-call
//! file guard acts on (ROADMAP §Guard engine "Write matrix", D3, M2).
//! docs/orchestrator.md#guard-engine.

use std::path::Path;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Deserialize;

use super::Role;
use super::class::{Class, ClassCtx, root_relative};

/// What a role may do to a class with a file tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Written (still limited by a scope when one is given).
    Allow,
    /// Written only inside the brief's write scope; no scope = denied.
    Scoped,
    /// Written, and never a violation (`generated`: build output, caches).
    Ignore,
    Deny,
}

/// The pre-call guard's answer for one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Allowed, changes ignored (`generated`).
    Ignore,
    Deny {
        class: Class,
        reason: String,
    },
}

/// The code classes (design orchestrator-open-shell D3): only a coder writes them, inside its
/// brief's scope. The orchestrator's row below is derived from this list, so its file tools and
/// its shell (D2 layer 3 and the layer 4-5 restore, both judged by `may_write`) share one set.
pub const CODE_CLASSES: &[Class] = &[
    Class::Ci,
    Class::Test,
    Class::Script,
    Class::Build,
    Class::Schema,
    Class::Source,
    Class::FrontendAsset,
];

/// A class the orchestrator never writes, with a file tool or through the shell: a code class,
/// or `secret`, `vcs`, `agent_state` (the classes no role writes with a file tool).
pub fn orchestrator_closed(class: Class) -> bool {
    CODE_CLASSES.contains(&class) || matches!(class, Class::Secret | Class::Vcs | Class::AgentState)
}

/// The ROADMAP write matrix with D3 (`build`/`ci`/`schema` read-only for the orchestrator) and
/// the orchestrator's open shell (design orchestrator-open-shell D3: every class but the code
/// ones is writable, `unknown` included).
/// `agent_state` and `vcs` are never written with a file tool (the Notebook tool and git are
/// their writers); `unknown` fails closed for every role but the coder and the orchestrator.
pub fn may_write(role: Role, class: Class) -> Access {
    use Class::*;
    match (role, class) {
        (_, Generated) => Access::Ignore,
        (_, Secret | AgentState | Vcs) => Access::Deny,
        (Role::Orchestrator, c) if !orchestrator_closed(c) => Access::Allow,
        (Role::Writer, Docs | PlainText) => Access::Allow,
        (Role::Coder, _) => Access::Scoped,
        _ => Access::Deny,
    }
}

/// The brief's write globs (`brief.files.write`, M6). In M2 it comes from env
/// [`SCOPE_ENV`] as JSON `{"write": ["glob", ...]}`. Globs are root-relative posix, `*` stops at
/// `/`, `**` crosses it, case-insensitive on Windows.
#[derive(Debug, Clone)]
pub struct Scope {
    pub write: Vec<String>,
    set: GlobSet,
    /// Raw entries (`/`-normalized): a path equal to one is allowed even where `[id]` reads as a glob class.
    literals: Vec<String>,
}

/// The env the harness reads the scope from (set by the parent for a child, M6).
pub const SCOPE_ENV: &str = "SAENGHARNESS_POLICY_SCOPE";

#[derive(Deserialize)]
struct ScopeJson {
    #[serde(default)]
    write: Vec<String>,
}

impl Scope {
    pub fn parse(json: &str) -> Result<Scope, String> {
        let raw: ScopeJson = serde_json::from_str(json)
            .map_err(|e| format!("scope is not {{\"write\": [..]}}: {e}"))?;
        let mut builder = GlobSetBuilder::new();
        let literals = raw.write.iter().map(|g| g.replace('\\', "/")).collect();
        for glob in &raw.write {
            let glob = GlobBuilder::new(&glob.replace('\\', "/"))
                .literal_separator(true)
                .case_insensitive(cfg!(windows))
                .build()
                .map_err(|e| format!("scope glob {glob:?}: {e}"))?;
            builder.add(glob);
        }
        let set = builder.build().map_err(|e| format!("scope globs: {e}"))?;
        Ok(Scope {
            write: raw.write,
            set,
            literals,
        })
    }

    /// `path` (relative to `root` or absolute) is inside the root and matches a write glob.
    pub fn allows(&self, root: &Path, path: &Path) -> bool {
        root_relative(root, path).is_some_and(|rel| {
            !rel.is_empty()
                && (self.set.is_match(&rel)
                    || self.literals.iter().any(|l| {
                        if cfg!(windows) {
                            l.eq_ignore_ascii_case(&rel)
                        } else {
                            *l == rel
                        }
                    }))
        })
    }
}

/// Write verdict for `path`: the class first, then the scope. A given scope limits every
/// writing role (the orchestrator included); `scope: None` limits only the coder (no scope = no
/// code writes).
pub fn check(
    role: Role,
    root: &Path,
    path: &Path,
    scope: Option<&Scope>,
    ctx: &ClassCtx,
) -> Verdict {
    let class = Class::of(root, path, ctx);
    let deny = |reason: String| Verdict::Deny { class, reason };
    match may_write(role, class) {
        Access::Ignore => Verdict::Ignore,
        Access::Deny => deny(deny_reason(role, class)),
        Access::Scoped if scope.is_none() => deny(format!(
            "no write scope given: the {} role writes {} files only inside its brief's files.write globs",
            role.id(),
            class.id()
        )),
        Access::Allow | Access::Scoped => match scope {
            Some(scope) if !scope.allows(root, path) => deny(format!(
                "outside the write scope {:?} of the {} role",
                scope.write,
                role.id()
            )),
            _ => Verdict::Allow,
        },
    }
}

fn deny_reason(role: Role, class: Class) -> String {
    match class {
        Class::Secret => "secret files are never written with a file tool".into(),
        Class::AgentState => {
            "agent_state files (the session, Notebook, sub-agent state) are written by the system only".into()
        }
        Class::Vcs => "vcs files (.git, .githooks) are never written with a file tool".into(),
        Class::Unknown => format!(
            "unknown files are denied (fail closed) for the {} role",
            role.id()
        ),
        _ => format!(
            "{} files are read-only for the {} role",
            class.id(),
            role.id()
        ),
    }
}

/// Read verdict: `secret` for every role, `agent_state` for every role but the orchestrator
/// (a child cannot read the owner conversation or the Notebook; closes spike M0 item c).
pub fn check_read(role: Role, class: Class) -> Verdict {
    let denied = match class {
        Class::Secret => true,
        Class::AgentState => role != Role::Orchestrator,
        _ => false,
    };
    if denied {
        Verdict::Deny {
            class,
            reason: format!(
                "{} files are not readable by the {} role",
                class.id(),
                role.id()
            ),
        }
    } else {
        Verdict::Allow
    }
}
