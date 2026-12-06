//! agy-fast (github.com/INK-Q/agy-fast) as an ACP `mcpServers` entry plus its routing rules.
//! Pure pieces; `backends::agy_turn` reads the config and mounts them. Doc: `docs/agy.md#agy-fast`.

use serde_json::{Value, json};
use std::fmt;
use std::path::Path;

/// The server entry point inside an agy-fast checkout.
pub const ENTRY: &str = "dist/mcp-server.mjs";
/// The rules file inside an agy-fast checkout.
pub const RULES: &str = "rules/AGENTS.md";

/// Why the server entry could not be built.
#[derive(Debug)]
pub struct FastError(pub String);

impl fmt::Display for FastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FastError {}

/// The `mcpServers` entry named `fast`; `tools` empty = all 5 tools. Auto-update is off.
pub fn server(
    dir: &Path,
    node: &str,
    tools: &[String],
    cache_dir: &Path,
) -> Result<Value, FastError> {
    if node.is_empty() {
        return Err(FastError("AGY_FAST_NODE is empty".into()));
    }
    let entry = dir.join(ENTRY);
    if !entry.is_file() {
        return Err(FastError(format!("{} not found", entry.display())));
    }
    let entry = entry.canonicalize().unwrap_or(entry);
    let mut args = vec![entry.to_string_lossy().into_owned()];
    if !tools.is_empty() {
        args.push("--tools".into());
        args.push(tools.join(","));
    }
    Ok(json!({
        "name": "fast",
        "command": node,
        "args": args,
        "env": [
            {"name": "AGY_FAST_AUTO_UPDATE", "value": "off"},
            {"name": "AGY_FAST_CACHE_DIR", "value": cache_dir.to_string_lossy()},
        ],
    }))
}

/// agy-fast's `rules/AGENTS.md` behind one line mapping its names to the mounted server;
/// None when the file is missing or unreadable.
pub fn rules(dir: &Path) -> Option<String> {
    let path = dir.join(RULES);
    match std::fs::read_to_string(&path) {
        Ok(body) => Some(format!(
            "[agy-fast MCP server is mounted as \"fast\": its tools are named mcp_fast_<tool>; where the rules below say agy-fast_fast or mcp_agy-fast_fast_*, use that server and those names.]\n{body}"
        )),
        Err(error) => {
            tracing::error!(op = "agy_fast.rules", path = %path.display(), %error, next = "turn runs without agy-fast rules");
            None
        }
    }
}
