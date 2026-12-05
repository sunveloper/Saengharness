//! codex backend: drives the unmodified OpenAI Codex CLI through `codex app-server` (design
//! `docs/designs/codex-cli-backend.md`). `app_server` = the JSON-RPC client, `config` = the
//! thread `config` object and `-c` overrides. Not the Anvil provider `chatgpt` (`chatgpt_api`).

pub mod app_server;
pub mod config;
