//! Build-time embed of `assets/system-prompts/*.md` (design docs/designs/model-system-prompts.md
//! D1). Included by `build.rs` through `#[path]` (llvm-cov never measures build scripts) and a
//! normal module of the lib for the tests. The build script reads the files; no agent does.

use std::path::{Path, PathBuf};

/// File the build writes into the out dir: `&[("<name>", include_str!("<path>")), ...]`.
pub const CODE_FILE: &str = "system_prompts.rs";

/// The build script's body: [`build`] on cargo's env, its `cargo:` line printed; any error
/// fails the build with one line.
pub fn build_main() {
    // silent-ok: an unset var is reported by `build` as one error line
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok();
    // silent-ok: same, reported by `build`
    match build(manifest, std::env::var("OUT_DIR").ok()) {
        Ok(line) => println!("{line}"),
        Err(error) => {
            eprintln!("bot build.rs: {error}");
            std::process::exit(1);
        }
    }
}

/// Writes `<out>/system_prompts.rs` for `<manifest>/../../assets/system-prompts`; the
/// `cargo:rerun-if-changed` line for that dir (printed even when it is missing).
pub fn build(manifest: Option<String>, out: Option<String>) -> Result<String, String> {
    let (Some(manifest), Some(out)) = (manifest, out) else {
        return Err("CARGO_MANIFEST_DIR and OUT_DIR must be set".to_owned());
    };
    let dir = Path::new(&manifest).join("../../assets/system-prompts");
    let code = code(&list(&dir)?);
    let target = Path::new(&out).join(CODE_FILE);
    std::fs::write(&target, code).map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    Ok(format!("cargo:rerun-if-changed={}", dir.display()))
}

/// The `*.md` files directly in `dir` (no recursion, no other extension), `(file name, path)`
/// sorted by file name. A missing dir = none.
pub fn list(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", dir.display())),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
            .path();
        let name = path.file_name().and_then(|n| n.to_str());
        let is_md = path.extension().is_some_and(|e| e == "md");
        if let (Some(name), true, true) = (name, is_md, path.is_file()) {
            files.push((name.to_owned(), path));
        }
    }
    files.sort();
    Ok(files)
}

/// The generated source: both literals use `{:?}`, so a quote or backslash is escaped.
pub fn code(files: &[(String, PathBuf)]) -> String {
    let mut text = String::from("&[\n");
    for (name, path) in files {
        text.push_str(&format!(
            "    ({name:?}, include_str!({:?})),\n",
            path.display().to_string()
        ));
    }
    text.push_str("]\n");
    text
}
