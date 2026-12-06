//! agy-fast (github.com/INK-Q/agy-fast) as an ACP `mcpServers` entry plus its routing rules.
//! Pure pieces; `backends::agy_turn` reads the config and mounts them. Doc: `docs/agy.md#agy-fast`.

use serde_json::{Value, json};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Embedded upstream version (`assets/agy-fast/NOTICE`).
pub const VERSION: &str = "0.3.4";
/// Embedded server (`dist/mcp-server.mjs` upstream), verbatim.
pub const SERVER_JS: &str = include_str!("../../../../assets/agy-fast/mcp-server.mjs");
/// Embedded rules (`rules/AGENTS.md` upstream), verbatim.
pub const RULES_MD: &str = include_str!("../../../../assets/agy-fast/AGENTS.md");

/// Write the embedded copy to `<data>/agy-fast/<VERSION>/{dist,rules}`; a file whose content
/// already equals the embedded text is left alone. Returns that dir.
pub fn materialize(data_dir: &Path) -> io::Result<PathBuf> {
    let root = data_dir.join("agy-fast").join(VERSION);
    for (rel, body) in [(ENTRY, SERVER_JS), (RULES, RULES_MD)] {
        let path = root.join(rel);
        if std::fs::read_to_string(&path).is_ok_and(|have| have == body) {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, body)?;
        tracing::info!(op = "agy_fast.materialize", path = %path.display(), bytes = body.len(), "agy-fast: embedded file written");
    }
    Ok(root)
}

/// True when `node` is an existing file path, or a command found on PATH (PATHEXT on Windows).
pub fn node_on_path(node: &str) -> bool {
    if node.is_empty() {
        return false;
    }
    if Path::new(node).is_absolute() || node.contains(['/', '\\']) {
        return Path::new(node).is_file();
    }
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into())
            .split(';')
            .map(str::to_owned)
            .collect()
    } else {
        Vec::new()
    };
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        dir.join(node).is_file()
            || exts
                .iter()
                .any(|e| dir.join(format!("{node}{e}")).is_file())
    })
}

/// The agy-fast dir for a turn: disabled = None; a non-empty override = that checkout;
/// else the embedded copy materialized under `data_dir`.
pub fn resolve(enabled: bool, dir_override: &str, data_dir: &Path) -> Option<io::Result<PathBuf>> {
    if !enabled {
        return None;
    }
    let o = dir_override.trim();
    if !o.is_empty() {
        return Some(Ok(PathBuf::from(o)));
    }
    Some(updated_dir(data_dir).map_or_else(|| materialize(data_dir), Ok))
}

/// The dir `current.json` names (auto-update), when newer than the embedded copy and both files exist.
fn updated_dir(data_dir: &Path) -> Option<PathBuf> {
    let ver = super::fast_update::current_version(data_dir)?;
    if !super::fast_update::newer(&ver, VERSION) {
        return None;
    }
    let dir = data_dir.join("agy-fast").join(ver);
    (dir.join(ENTRY).is_file() && dir.join(RULES).is_file()).then_some(dir)
}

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
