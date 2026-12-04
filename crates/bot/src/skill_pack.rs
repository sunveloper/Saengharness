//! Packs every embedded skill (`assets/skills/<name>/`, except the harness-only `role-*` /
//! `specialty-*` dirs) into one deflate zip and generates the `skills::BUNDLED` entries (name, sha256 of the zip,
//! `include_bytes!` of it). The zip is deterministic (sorted paths, fixed timestamp, fixed mode),
//! so the hash changes only when a file does. Doc: `docs/skills.md#multi-file-embedded-skills`.
//!
//! Compiled twice: as this lib module (tested) and by `crates/bot/build.rs` through
//! `#[path]`, so it uses only std, `zip` and `sha2` — no crate items. [`build_main`] is the one
//! fn that prints `cargo:` lines.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

/// File the generated `BUNDLED` slice is written to, in the out dir.
pub const CODE_FILE: &str = "skill_bundles.rs";
/// Sub dir of the out dir holding one `<name>.zip` per bundle.
pub const ZIP_DIR: &str = "skill_bundles";

/// One packed skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packed {
    pub name: String,
    /// Paths inside the zip, `/`-joined, sorted.
    pub files: Vec<String>,
    /// sha256 of the zip, lowercase hex.
    pub sha256: String,
}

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

/// Packs `<manifest>/../../assets/skills` into `out`; the `cargo:rerun-if-changed` line for it.
pub fn build(manifest: Option<String>, out: Option<String>) -> Result<String, String> {
    let (Some(manifest), Some(out)) = (manifest, out) else {
        return Err("CARGO_MANIFEST_DIR and OUT_DIR must be set".to_owned());
    };
    let skills = Path::new(&manifest).join("../../assets/skills");
    pack_all(&skills, Path::new(&out))?;
    Ok(format!("cargo:rerun-if-changed={}", skills.display()))
}

/// `what <path>: <error>` for an io result.
fn ctx<T>(result: std::io::Result<T>, what: &str, path: &Path) -> Result<T, String> {
    result.map_err(|e| format!("cannot {what} {}: {e}", path.display()))
}

/// Packs every skill dir under `skills` except `role-*` / `specialty-*` (harness-only, single
/// file) into `<out>/skill_bundles/<name>.zip`, so the harness and Claude listings show every
/// skill, and writes `<out>/skill_bundles.rs`; the packed skills, by name.
pub fn pack_all(skills: &Path, out: &Path) -> Result<Vec<Packed>, String> {
    let zips = out.join(ZIP_DIR);
    ctx(std::fs::create_dir_all(&zips), "create", &zips)?;
    let mut dirs = Vec::new();
    for path in read_dir(skills)? {
        if path.is_dir() && is_packed(&file_name(&path)) {
            dirs.push(path);
        }
    }
    dirs.sort();
    let mut packed = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        walk(&dir, &dir, &mut files)?;
        files.sort();
        let name = file_name(&dir);
        let zip = zip_files(&dir, &files)?;
        let path = zips.join(format!("{name}.zip"));
        ctx(std::fs::write(&path, &zip), "write", &path)?;
        packed.push(Packed {
            name,
            files,
            sha256: sha256_hex(&zip),
        });
    }
    let code = out.join(CODE_FILE);
    ctx(std::fs::write(&code, bundles_code(&packed)), "write", &code)?;
    Ok(packed)
}

/// Whether `pack_all` zips the skill dir `name`: all but the harness-only `role-*` /
/// `specialty-*` dirs.
pub fn is_packed(name: &str) -> bool {
    !name.starts_with("role-") && !name.starts_with("specialty-")
}

/// The `&[Bundle { .. }]` expression `skills::BUNDLED` includes.
pub fn bundles_code(packed: &[Packed]) -> String {
    let mut code = String::from("&[\n");
    for p in packed {
        let (name, sha) = (&p.name, &p.sha256);
        // silent-ok: fmt::Write into a String never fails
        let _ = writeln!(
            code,
            "    Bundle {{ name: {name:?}, sha256: {sha:?}, zip: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{ZIP_DIR}/{name}.zip\")) }},"
        );
    }
    code.push_str("]\n");
    code
}

/// sha256 of `bytes`, lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// A deflate zip of `files` (relative to `dir`, in the given order), timestamps and modes fixed.
pub fn zip_files(dir: &Path, files: &[String]) -> Result<Vec<u8>, String> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for rel in files {
        let path = dir.join(rel);
        let bytes = ctx(std::fs::read(&path), "read", &path)?;
        let written = zip
            .start_file(rel.as_str(), options)
            .map_err(std::io::Error::from)
            .and_then(|()| zip.write_all(&bytes));
        ctx(written, "zip", &path)?;
    }
    let done = zip.finish().map_err(std::io::Error::from);
    Ok(ctx(done, "finish the zip of", dir)?.into_inner())
}

fn file_name(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => String::new(),
    }
}

fn read_dir(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for entry in ctx(std::fs::read_dir(dir), "read", dir)? {
        paths.push(ctx(entry, "read", dir)?.path());
    }
    Ok(paths)
}

/// Files under `dir` as `/`-joined paths relative to `root`.
fn walk(root: &Path, dir: &Path, files: &mut Vec<String>) -> Result<(), String> {
    for path in read_dir(dir)? {
        if path.is_dir() {
            walk(root, &path, files)?;
        } else {
            // silent-ok: every path walked from root starts with root
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let mut parts = Vec::new();
            for part in rel.components() {
                parts.push(part.as_os_str().to_string_lossy().into_owned());
            }
            files.push(parts.join("/"));
        }
    }
    Ok(())
}
