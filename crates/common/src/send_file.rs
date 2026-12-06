//! The `<send_file>` marker shared by every backend (docs/designs/send-file-all-backends.md):
//! the pure parser ([`specs`], [`extract`]), the path check ([`check_path`]) and the prompt line
//! ([`PROMPT_LINE`]). The harness (`harness::send_file`) and the bot call these.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// Hard cap on one file the marker check lets through; the bot decides the real cap at upload.
pub const HARD_MAX_BYTES: u64 = 100 * 1024 * 1024;

/// The line appended to the prompt of every non-harness backend.
pub const PROMPT_LINE: &str = "[To give the owner a file, put <send_file>{\"path\":\"<absolute path>\",\"caption\":\"...\"}</send_file> in your final answer, one block per file. Up to 10 files; a file:/// link does not reach the owner.]";

/// Tag name in any case (`<SEND_FILE>`): models vary the case.
static BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<send_file>(.*?)</send_file>").unwrap());
/// Attribute form: `<send_file path=".." caption=".."></send_file>`, `<send_file path='..' />` or
/// an unclosed `<send_file path="..">`; group 1 = the attribute list.
static ATTR_BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<send_file(\s+[^>]*?)\s*/?>(?:\s*</send_file>)?"#).unwrap()
});
static ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\w+)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());

/// One `send_file` marker: the whole block, the body shown in notes, the parsed spec (`None`
/// = a JSON body that does not parse).
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub block: String,
    pub raw: String,
    pub spec: Option<Value>,
}

impl Spec {
    pub fn path(&self) -> Option<&str> {
        self.spec.as_ref()?.get("path")?.as_str()
    }

    /// The trimmed caption; empty when absent.
    pub fn caption(&self) -> String {
        self.spec
            .as_ref()
            .and_then(|s| s.get("caption")?.as_str())
            .unwrap_or_default() // silent-ok: caption is optional
            .trim()
            .to_string()
    }
}

/// Every `send_file` spec in `text`, both forms, in document order.
pub fn specs(text: &str) -> Vec<Spec> {
    let mut out: Vec<(usize, Spec)> = BLOCK
        .captures_iter(text)
        .map(|c| {
            let raw = c[1].trim().to_string();
            // silent-ok: bad JSON leaves `spec` None; the caller reports it
            let spec = serde_json::from_str::<Value>(&raw).ok();
            let block = c[0].to_string();
            (c.get(0).unwrap().start(), Spec { block, raw, spec })
        })
        .collect();
    for c in ATTR_BLOCK.captures_iter(text) {
        let mut obj = serde_json::Map::new();
        for a in ATTR.captures_iter(&c[1]) {
            let value = a.get(2).or(a.get(3)).map_or("", |m| m.as_str());
            obj.insert(a[1].to_ascii_lowercase(), Value::String(value.to_string()));
        }
        let block = c[0].to_string();
        out.push((
            c.get(0).unwrap().start(),
            Spec {
                raw: block.clone(),
                block,
                spec: Some(Value::Object(obj)),
            },
        ));
    }
    out.sort_by_key(|(at, _)| *at);
    out.into_iter().map(|(_, s)| s).collect()
}

/// `text` without any `send_file` block (trimmed) and the specs found in it.
pub fn extract(text: &str) -> (String, Vec<Spec>) {
    let found = specs(text);
    let shown = BLOCK.replace_all(text, "");
    let shown = ATTR_BLOCK.replace_all(&shown, "").trim().to_string();
    (shown, found)
}

/// Why a file is not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotFound,
    NotAFile,
    Secret,
    Outside,
    /// Over the cap: the bot may still offer a download link.
    TooBig {
        bytes: u64,
        max: u64,
    },
    Io(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NotFound => write!(f, "file does not exist"),
            Refusal::NotAFile => write!(f, "not a file"),
            Refusal::Secret => write!(f, "secret file"),
            Refusal::Outside => write!(f, "outside the thread's folders"),
            Refusal::TooBig { bytes, max } => write!(f, "file is {bytes} bytes, limit {max}"),
            Refusal::Io(e) => write!(f, "cannot read file: {e}"),
        }
    }
}

/// Secret file names that are never sent, whatever the folder.
fn is_secret_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let n = name.to_ascii_lowercase();
    n.starts_with(".env")
        || n == "config.toml"
        || n == "config.local.toml"
        || n.ends_with(".db")
        || n.contains(".db-")
        || n.ends_with(".sqlite")
        || n.ends_with(".db3")
        || n.ends_with(".sqlite3")
        || n.ends_with(".pem")
        || n.ends_with(".key")
        || n.starts_with("id_rsa")
        || n.starts_with("id_ed25519")
}

/// Pure check of one marker path: resolved against `cwd`, canonical, a regular file, not a
/// secret name, inside one of `roots`, at most `max_bytes`. Returns the canonical path and size.
pub fn check_path(
    path: &str,
    cwd: &Path,
    roots: &[PathBuf],
    max_bytes: u64,
) -> Result<(PathBuf, u64), Refusal> {
    let given = Path::new(path);
    let full = if given.is_absolute() {
        given.to_path_buf()
    } else {
        cwd.join(given)
    };
    let canon = full.canonicalize().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Refusal::NotFound,
        _ => Refusal::Io(e.to_string()),
    })?;
    let meta = std::fs::metadata(&canon).map_err(|e| Refusal::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(Refusal::NotAFile);
    }
    if is_secret_name(given) || is_secret_name(&canon) {
        return Err(Refusal::Secret);
    }
    // ponytail: a root that cannot be canonicalized is skipped (never matches); fine, it is absent.
    let inside = roots
        .iter()
        .filter_map(|r| r.canonicalize().ok()) // silent-ok: an absent root never matches
        .any(|r| canon.starts_with(r));
    if !inside {
        return Err(Refusal::Outside);
    }
    if meta.len() > max_bytes {
        return Err(Refusal::TooBig {
            bytes: meta.len(),
            max: max_bytes,
        });
    }
    Ok((canon, meta.len()))
}
