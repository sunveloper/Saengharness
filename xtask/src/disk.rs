//! `cargo xtask disk`: free space on the target dir's drive; under the floor, prunes the
//! regenerable link outputs of `target/debug` (deps `*.exe`/`*.pdb`/extension-less binaries,
//! `incremental/`), keeping every `.rlib`/`.rmeta` so the next build only relinks.
//! Usage: cargo xtask disk [--floor <GB>] [--dry-run]
//! `cargo xtask test` and `smoke` run the same guard first (floor `FLOOR_GB`). Target dir = what
//! `cargo metadata` reports (env, `.cargo/config.toml` incl. the shared worktree one), else
//! `<repo>/target`. Prints `disk: <n> GB free (floor <n> GB)`, then
//! `disk: pruned <n> GB …` when it pruned (`would prune` with `--dry-run`). Exit 0 when free >=
//! floor after pruning; else exit 2 with `only <n> GB free … floor <n> GB …`.
//! docs/dev-scripts.md#disk.

use crate::util;
use std::path::{Path, PathBuf};

/// Free GB `test --all` + `smoke --through` need (measured peak growth plus margin, D6).
pub const FLOOR_GB: u64 = 20;
const GB: u64 = 1 << 30;

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    let (mut floor, mut dry) = (FLOOR_GB, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--floor" => {
                let v = util::value(&mut it, a)?;
                floor = v
                    .parse()
                    .map_err(|_| format!("--floor wants whole GB, got {v:?}"))?;
            }
            "--dry-run" => dry = true,
            _ => return Err(format!("unknown option {a:?}")),
        }
    }
    ensure(root, floor, dry)?;
    Ok(0)
}

/// The guard: Ok when the target drive has `floor` GB free, pruning first when it has not.
pub fn ensure(root: &Path, floor: u64, dry: bool) -> Result<(), String> {
    let target = target_dir(root);
    let probe = if target.exists() { &target } else { root };
    let free = free_bytes(probe)?;
    println!("disk: {} GB free (floor {floor} GB)", free / GB);
    if free >= floor.saturating_mul(GB) {
        return Ok(());
    }
    let files = prunable(&target.join("debug"))?;
    let bytes: u64 = files.iter().map(|(_, n)| n).sum();
    if !dry {
        for (path, _) in &files {
            // A file another cargo run holds open stays; the floor check below decides.
            // silent-ok: best-effort prune, see the comment above
            let _ = std::fs::remove_file(path);
        }
        // silent-ok: best-effort prune; the floor check below decides
        let _ = std::fs::remove_dir_all(target.join("debug").join("incremental"));
    }
    let verb = if dry { "would prune" } else { "pruned" };
    println!(
        "disk: {verb} {:.1} GB ({} test binaries/pdb + incremental; rlibs kept, next build relinks)",
        bytes as f64 / GB as f64,
        files.len()
    );
    let after = if dry {
        free + bytes
    } else {
        free_bytes(probe)?
    };
    if after >= floor.saturating_mul(GB) {
        return Ok(());
    }
    Err(format!(
        "only {} GB free on the target drive after pruning, floor {floor} GB; free space elsewhere or `cargo clean` (docs/dev-scripts.md#disk)",
        after / GB
    ))
}

/// The target dir cargo builds into from `root` (env, `.cargo/config.toml` of `root` or a parent
/// such as the shared worktree one), else `<root>/target`.
fn target_dir(root: &Path) -> PathBuf {
    let out = std::process::Command::new(util::cargo())
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(root)
        .output();
    out.ok()
        .filter(|o| o.status.success())
        .and_then(|o| metadata_target(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_else(|| root.join("target"))
}

/// `target_directory` of `cargo metadata` JSON (Windows paths come with `\\` escapes).
pub fn metadata_target(json: &str) -> Option<PathBuf> {
    let rest = &json[json.find("\"target_directory\":\"")? + 20..];
    Some(PathBuf::from(rest[..rest.find('"')?].replace("\\\\", "\\")))
}

/// `(path, bytes)` of link outputs in `<profile>/deps` plus every file of `<profile>/incremental`.
fn prunable(profile: &Path) -> Result<Vec<(PathBuf, u64)>, String> {
    let mut files = Vec::new();
    // silent-ok: no deps dir means nothing to prune
    if let Ok(entries) = std::fs::read_dir(profile.join("deps")) {
        // silent-ok: an unreadable dir entry is skipped; pruning is best-effort
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = entry
                .metadata()
                .map_err(|e| format!("cannot stat {name}: {e}"))?;
            if meta.is_file() && is_link_output(&name) {
                files.push((entry.path(), meta.len()));
            }
        }
    }
    for path in util::walk(&profile.join("incremental"))? {
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        files.push((path, len));
    }
    Ok(files)
}

/// A linked binary or its debug file: `.exe`, `.pdb`, `.dwp`, or no extension (Unix test
/// binaries). Never `.rlib`/`.rmeta`/`.d`/`.dll`/`.lib`, which a rebuild would have to compile.
pub fn is_link_output(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, ext)) => matches!(ext, "exe" | "pdb" | "dwp"),
        None => true,
    }
}

#[cfg(windows)]
fn free_bytes(path: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated; the out pointer is a live u64; null outs are allowed.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    match ok {
        0 => Err(format!(
            "cannot read free space of {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        )),
        _ => Ok(free),
    }
}

#[cfg(unix)]
fn free_bytes(path: &Path) -> Result<u64, String> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("path has a NUL byte: {}", path.display()))?;
    // SAFETY: `c` is NUL-terminated; `stat` is a zeroed plain struct statvfs fills.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    match unsafe { libc::statvfs(c.as_ptr(), &mut stat) } {
        0 => Ok(stat.f_bavail as u64 * stat.f_frsize as u64),
        _ => Err(format!(
            "cannot read free space of {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        )),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ensure_passes_at_floor_zero_and_fails_at_a_huge_floor() {
        let root = crate::util::repo_root();
        assert!(ensure(&root, 0, false).is_ok());
        let err = ensure(&root, u64::MAX, false).unwrap_err();
        assert!(err.contains("GB free"), "{err}");
    }
    use super::*;

    #[test]
    fn only_link_outputs_are_pruned() {
        for name in ["all-4e9d.exe", "all-4e9d.pdb", "x.dwp", "all-4e9d"] {
            assert!(is_link_output(name), "{name}");
        }
        for name in [
            "libbot-1.rlib",
            "libbot-1.rmeta",
            "all-4e9d.d",
            "sqlite.lib",
            "a.dll",
        ] {
            assert!(!is_link_output(name), "{name}");
        }
    }

    #[test]
    fn target_dir_is_read_from_cargo_metadata() {
        let json = r#"{"packages":[],"target_directory":"C:\\1\\_Rust\\Saengharness\\target","version":1}"#;
        let dir = metadata_target(json).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(dir.as_deref(), Some(r"C:\1\_Rust\Saengharness\target"));
        assert_eq!(metadata_target("{}"), None);
    }

    #[test]
    fn free_space_of_the_repo_drive_is_read() {
        assert!(free_bytes(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap() > 0);
    }

    /// A temp root with a fake `target/debug` holding link outputs, rlibs and incremental
    /// state; `name` keeps parallel tests on distinct dirs. Returns (root, deps, incremental).
    fn fake_target(name: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let root =
            std::env::temp_dir().join(format!("xtask-disk-run-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let deps = root.join("target").join("debug").join("deps");
        let incr = root
            .join("target")
            .join("debug")
            .join("incremental")
            .join("x");
        std::fs::create_dir_all(&deps).unwrap();
        std::fs::create_dir_all(&incr).unwrap();
        for (name, text) in [
            ("all-1.exe", "exe"),
            ("all-1.pdb", "pdb"),
            ("liba-1.rlib", "rlib"),
            ("all-1.d", "dep file"),
        ] {
            std::fs::write(deps.join(name), text).unwrap();
        }
        std::fs::write(incr.join("state.bin"), "state").unwrap();
        (root, deps, incr)
    }

    #[test]
    fn ensure_prunes_link_outputs_and_keeps_rlibs() {
        let (root, deps, incr) = fake_target("prune");
        // A huge floor always prunes; a dry run keeps everything and reports the shortfall.
        let err = ensure(&root, u64::MAX, true).unwrap_err();
        assert!(err.contains("after pruning"), "{err}");
        assert!(deps.join("all-1.exe").is_file(), "dry run deleted");
        assert!(incr.join("state.bin").is_file(), "dry run deleted");
        // The real run deletes the link outputs and the incremental dir, keeps the rlibs.
        assert!(ensure(&root, u64::MAX, false).is_err());
        assert!(!deps.join("all-1.exe").is_file());
        assert!(!deps.join("all-1.pdb").is_file());
        assert!(!incr.exists(), "incremental removed");
        assert!(deps.join("liba-1.rlib").is_file(), "rlib kept");
        assert!(deps.join("all-1.d").is_file(), "dep file kept");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn run_parses_floor_and_rejects_unknown_options() {
        let (root, _, _) = fake_target("parse");
        assert!(run(&root, &["--bogus".to_string()]).is_err());
        assert!(run(&root, &["--floor".to_string(), "x".to_string()]).is_err());
        // Floor zero passes on any drive without pruning.
        assert_eq!(
            run(&root, &["--floor".to_string(), "0".to_string()]).unwrap(),
            0
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
