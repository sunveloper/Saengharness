//! Grok CLI feature switches for a bot-driven turn (design `docs/designs/grok-cli-backend.md` G6):
//! each switch is set to `"0"` in the child env unless the owner set its env var or a Grok config
//! layer holds its key. Layers are CLI settings files, never the sign-in (`auth.json` is not read).

use serde_json::Value;
use std::path::{Path, PathBuf};

/// (dotted config key, env var) per switch.
/// Image/video (`docs/designs/cli-tool-trimming.md`): drop `image_gen`, `image_edit`,
/// `image_to_video`, `reference_to_video` schemas (-2031 tool tokens, grok 1.0.97).
pub const SWITCHES: [(&str, &str); 6] = [
    ("features.feedback", "GROK_FEEDBACK_ENABLED"),
    ("workflows.enabled", "GROK_WORKFLOWS"),
    ("features.turn_summary", "GROK_TURN_SUMMARY"),
    ("compat.claude.skills", "GROK_CLAUDE_SKILLS_ENABLED"),
    ("features.image_gen", "GROK_IMAGE_GEN"),
    ("features.video_gen", "GROK_VIDEO_GEN"),
];

/// `GROK_HOME` when set and non-blank, else `<home>/.grok` (the CLI's own rule); `None` = no home.
pub fn grok_home(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(h) = env("GROK_HOME").filter(|h| !h.trim().is_empty()) {
        return Some(PathBuf::from(h));
    }
    env("USERPROFILE")
        .or_else(|| env("HOME"))
        .filter(|h| !h.trim().is_empty())
        .map(|h| Path::new(&h).join(".grok"))
}

/// One config layer: `Ok(None)` = absent, `Err` = present but unreadable / unparsable.
fn read_layer(path: &Path, json: bool) -> Result<Option<Value>, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    parse_layer(&raw, json).map(Some)
}

fn parse_layer(raw: &str, json: bool) -> Result<Value, String> {
    let raw = raw.trim_start_matches('\u{feff}');
    if json {
        serde_json::from_str(raw).map_err(|e| e.to_string())
    } else {
        let table: toml::Table = raw.parse().map_err(|e: toml::de::Error| e.to_string())?;
        serde_json::to_value(table).map_err(|e| e.to_string())
    }
}

fn has_key(layer: &Value, dotted: &str) -> bool {
    let mut at = layer;
    for part in dotted.split('.') {
        match at.get(part) {
            Some(v) => at = v,
            None => return false,
        }
    }
    true
}

/// The switches to add to the child env: `(var, "0")` for each switch whose env var is unset or
/// blank and whose key no layer holds. Layers: `<grok_home>/managed_config.toml`,
/// `<grok_home>/config.toml`, env `GROK_CONFIG_PATH` (TOML, JSON when it ends `.json`), env
/// `GROK_CONFIG` (inline JSON). A layer that fails to parse = no switches (WARN).
pub fn grok_feature_env(
    env: &dyn Fn(&str) -> Option<String>,
    grok_home: &Path,
) -> Vec<(String, String)> {
    let mut layers = Vec::new();
    let mut files = vec![
        (grok_home.join("managed_config.toml"), false),
        (grok_home.join("config.toml"), false),
    ];
    if let Some(p) = env("GROK_CONFIG_PATH").filter(|p| !p.trim().is_empty()) {
        let json = p.to_ascii_lowercase().ends_with(".json");
        files.push((PathBuf::from(p), json));
    }
    for (path, json) in files {
        match read_layer(&path, json) {
            Ok(Some(v)) => layers.push(v),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, next = "no feature switches", "grok: features config unreadable");
                return Vec::new();
            }
        }
    }
    if let Some(inline) = env("GROK_CONFIG").filter(|c| !c.trim().is_empty()) {
        match parse_layer(&inline, true) {
            Ok(v) => layers.push(v),
            Err(e) => {
                tracing::warn!(file = "env GROK_CONFIG", error = %e, next = "no feature switches", "grok: features config unreadable");
                return Vec::new();
            }
        }
    }
    let out: Vec<(String, String)> = SWITCHES
        .iter()
        .filter(|(key, var)| {
            env(var).is_none_or(|v| v.trim().is_empty()) && !layers.iter().any(|l| has_key(l, key))
        })
        .map(|(_, var)| (var.to_string(), "0".to_string()))
        .collect();
    tracing::debug!(
        set = out.len(),
        layers = layers.len(),
        "grok: features env built"
    );
    out
}
