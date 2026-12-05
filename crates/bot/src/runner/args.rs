//! What a CLI child gets besides its stdin: the environment block and the multi-line argument
//! spill for `.cmd`/`.bat` shims.

use std::path::Path;

/// Env vars never handed to a CLI child.
pub const SECRET_ENV_VARS: [&str; 2] = ["DISCORD_BOT_TOKEN", "AZDO_PAT"];
/// The Claude account dir: only `extra` (the bot's account pick) sets it; an inherited one (a
/// bot started from a Claude session) would run the default account on the host's dir.
pub const ACCOUNT_ENV: &str = "CLAUDE_CONFIG_DIR";
/// Per-turn values only `extra` may set: a bot (or a test) started from a Saengharness-hosted
/// session inherits the host thread's read-gate / rule-hook paths, and a child would then read
/// the host's context with the setting off here.
pub const TURN_ENV_VARS: [&str; 5] = [
    crate::read_gate::HARNESS_ENV,
    common::rule_hook::ENV,
    crate::keeper::api::URL_ENV,
    crate::keeper::api::TOKEN_ENV,
    crate::keeper::api::EXE_ENV,
];
/// Same for the host thread's memory-tool env (`SAENGHARNESS_MEMORY_DB`, `_PROJECT`,
/// `_WRITE_APPROVAL`, `_TOKEN`, ...): every key with this prefix is dropped from the inherited
/// env; `memory_tool::harness_env` / `mcp_memory` set the child's own through `extra`.
pub const TURN_ENV_PREFIX: &str = "SAENGHARNESS_MEMORY_";
/// Debug flag handed down so a vendored CLI stops hiding its own helper consoles.
pub const SHOW_TOOL_CONSOLES_ENV: &str = "SHOW_TOOL_CONSOLES";
/// Cap on a tool-call timeout handed to a CLI.
pub const TOOL_TIMEOUT_CAP_MS: u64 = 600_000;
/// Executable suffixes Windows runs through `cmd.exe`.
pub const CMD_SHIM_SUFFIXES: [&str; 2] = [".cmd", ".bat"];

/// Env var names compare case-insensitively on Windows.
fn same_key(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Set `key` in place (keeping the existing key's spelling), else append it.
fn set_var(env: &mut Vec<(String, String)>, key: &str, value: String) {
    match env.iter_mut().find(|(k, _)| same_key(k, key)) {
        Some(slot) => slot.1 = value,
        None => env.push((key.to_string(), value)),
    }
}

/// The full environment for a CLI child: `base` (the bot's env) minus [`SECRET_ENV_VARS`],
/// [`ACCOUNT_ENV`], [`TURN_ENV_VARS`] and every [`TURN_ENV_PREFIX`] key, then
/// `extra` (ctx sandbox vars, backend vars; later wins), `extra_path` prepended to `PATH` when
/// non-empty, and [`SHOW_TOOL_CONSOLES_ENV`] = `"1"`/`"0"`.
pub fn cli_env(
    base: impl IntoIterator<Item = (String, String)>,
    extra: &[(String, String)],
    extra_path: &str,
    show_tool_consoles: bool,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = base
        .into_iter()
        .filter(|(k, _)| {
            !SECRET_ENV_VARS
                .iter()
                .chain([&ACCOUNT_ENV])
                .chain(TURN_ENV_VARS.iter())
                .any(|s| same_key(k, s))
                && !k.to_ascii_uppercase().starts_with(TURN_ENV_PREFIX)
        })
        .collect();
    for (k, v) in extra {
        set_var(&mut env, k, v.clone());
    }
    if !extra_path.is_empty() {
        let sep = if cfg!(windows) { ';' } else { ':' };
        let old = env
            .iter()
            .find(|(k, _)| same_key(k, "PATH"))
            .map(|(_, v)| v.clone())
            // silent-ok: Option lookup: no PATH entry means an empty old PATH
            .unwrap_or_default();
        set_var(&mut env, "PATH", format!("{extra_path}{sep}{old}"));
    }
    let flag = if show_tool_consoles { "1" } else { "0" };
    set_var(&mut env, SHOW_TOOL_CONSOLES_ENV, flag.to_string());
    env
}

/// The tool-call timeout handed to a CLI: the configured value capped at
/// [`TOOL_TIMEOUT_CAP_MS`].
pub fn tool_timeout_ms(configured_ms: u64) -> u64 {
    configured_ms.min(TOOL_TIMEOUT_CAP_MS)
}

/// The pointer that replaces a spilled argument.
pub fn spill_pointer_text(path: &Path) -> String {
    format!(
        "The user's message is multi-line, so it cannot be passed on the command line without \
         being cut short. The system saved it 100% intact (no truncation) to `{}`. Read that \
         entire file and treat its contents as the user's message.",
        path.display()
    )
}

/// `args` with every multi-line argument written to `cwd/prompt_full.txt` (then
/// `prompt_full_2.txt`, ...) and replaced by [`spill_pointer_text`], but only when `exe` is a
/// `.cmd`/`.bat` shim: `cmd.exe` cuts its command line at the first newline. A failed write keeps
/// the argument (losing it whole would be worse).
pub fn spill_multiline_args(exe: &Path, args: Vec<String>, cwd: &Path) -> Vec<String> {
    let exe_name = exe.to_string_lossy().to_lowercase();
    let multi = |a: &str| a.contains('\n') || a.contains('\r');
    if !CMD_SHIM_SUFFIXES.iter().any(|s| exe_name.ends_with(s)) || !args.iter().any(|a| multi(a)) {
        return args;
    }
    let base = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        // silent-ok: Option file_name: path without a file name has no base name to match
        .unwrap_or_default();
    let mut spilled = 0;
    args.into_iter()
        .map(|arg| {
            if !multi(&arg) {
                return arg;
            }
            spilled += 1;
            let name = if spilled == 1 {
                "prompt_full.txt".to_string()
            } else {
                format!("prompt_full_{spilled}.txt")
            };
            let path = cwd.join(&name);
            if let Err(e) = std::fs::write(&path, &arg) {
                tracing::warn!(
                    path = %path.display(),
                    len = arg.chars().count(),
                    error = %e,
                    "runner: spill failed, arg kept inline"
                );
                return arg;
            }
            tracing::info!(
                program = %base,
                path = %path.display(),
                len = arg.chars().count(),
                reason = "cmd shim cuts at newline",
                "runner: multiline arg spilled"
            );
            spill_pointer_text(&path)
        })
        .collect()
}
