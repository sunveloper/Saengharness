// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Agent registry and the turn-runner seam `cli::run_headless` drives.

use std::path::{Path, PathBuf};

use crate::events::Event;
use crate::session::RunState;

/// Agent run when `--agent` is omitted.
pub const DEFAULT_AGENT: &str = "base3";
/// The browser sub-agent: the only agent whose tool list carries the `browser` tool.
pub const BROWSER_AGENT: &str = "browser";

/// Bundled agents: id and default model id. The endpoint
/// comes from the profile env (`run::client_config`), not the agent.
/// The orchestrator roles (`roles::Role::id`, docs/orchestrator.md#roles) resolve here too.
const AGENTS: &[(&str, &str)] = &[
    ("base3", "deepseek-flash"),
    (BROWSER_AGENT, "deepseek-flash"),
    ("orchestrator", "deepseek-flash"),
    ("scout", "deepseek-flash"),
    ("coder", "deepseek-flash"),
    ("reviewer", "deepseek-flash"),
    ("writer", "deepseek-flash"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDef {
    pub id: String,
    pub model: String,
}

/// The agent `id`, its model replaced by `model` when given. `Err` = usage error (exit 2).
pub fn resolve(id: &str, model: Option<&str>) -> Result<AgentDef, String> {
    let Some((id, default_model)) = AGENTS.iter().find(|(known, _)| *known == id) else {
        let known: Vec<&str> = AGENTS.iter().map(|(known, _)| *known).collect();
        return Err(format!(
            "agent \"{id}\" not found. Known agents: {}.",
            known.join(", ")
        ));
    };
    Ok(AgentDef {
        id: (*id).to_string(),
        model: model.unwrap_or(default_model).to_string(),
    })
}

/// One turn's inputs.
pub struct Turn<'a> {
    pub agent: &'a AgentDef,
    pub prompt: &'a str,
    pub previous: Option<RunState>,
    pub cwd: &'a Path,
    pub session_dir: &'a Path,
    /// Dirs whose files skip the read_files gitignore check; the session dir is always first.
    pub read_allow: &'a [PathBuf],
    pub read_allow_all: bool,
}

/// Host side of a running turn: event output and mid-turn state snapshots.
pub trait Host {
    fn emit(&mut self, event: &Event);
    /// Persist a mid-turn snapshot; a failure is a stderr warning, never fatal.
    fn snapshot(&mut self, state: &RunState);
    /// One stderr line (usage markers, log lines).
    fn line(&mut self, text: &str);
}

/// Runs one turn to its final state. `Err` = the run itself failed (exit 4).
#[allow(async_fn_in_trait)]
pub trait Runner {
    async fn run(&mut self, turn: Turn<'_>, host: &mut dyn Host) -> Result<RunState, String>;
}
