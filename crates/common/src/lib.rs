//! Shared foundation: config, storage, logging, redact, process spawn, LLM client.

pub mod approval;
pub mod browser_status;
pub mod busy;
pub mod clock;
pub mod codegraph;
pub mod config;
pub mod efficiency;
pub mod error_webhook;
pub mod llm;
pub mod log;
pub mod ngram;
pub mod orchestrator_turn;
pub mod paths;
pub mod policy;
pub mod process;
pub mod redact;
pub mod repo_identity;
pub mod rule_hook;
pub mod send_file;
pub mod store;
pub mod text;
pub mod tool_names;
pub mod usage;
pub mod worktree_gc;
pub mod worktree_include;
