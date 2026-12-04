//! `cargo xtask craft-build`: builds `craft-anything-cli` from the repo's own
//! `vendors/craft-anything-patched` source (owner 2026-11-17; was a pinned upstream release zip)
//! and leaves the exe where `crates/bot/build.rs` embeds it from:
//! `<vendored cache>\craft-patched\craft-anything-cli.exe` + `VERSION` (`<crate version>+<sha8>`,
//! `bot::vendored_build::craft_version`; docs/craft.md#vendored-tools).
//! Usage: cargo xtask craft-build [--dry-run] [--cache <dir>] (run by `cargo xtask install` before
//! the bot build; docs/dev-scripts.md#craft-build)
//! Source unchanged (sha256 over every file of the vendor dir but `target/`, kept in `SOURCE`
//! beside the exe) and the exe cached: no cargo run at all (owner 2026-11-17: an install with an
//! unchanged craft source never rebuilds it, even after `target/` was cleaned). Otherwise
//! `cargo build --release -p craft-anything-cli` in the vendor dir (its own workspace; the
//! target dir is whatever cargo resolves there, the shared worktree one on this machine), copies
//! the exe, then writes SOURCE and VERSION last so a half copy never counts as built. No network.
//! Output: `craft-build ok: <version> -> <exe>`, `craft-build ok: unchanged <version>` (built,
//! same exe) or `craft-build ok: source unchanged <version>` (skipped); `--dry-run` prints
//! `would build: ...`. Exit 0; 2 on a missing vendor dir, a failed build or a copy error (one line).

use crate::{install, util};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The cargo seam: (args, cwd) -> (ok, merged output).
pub type CargoFn<'a> = dyn FnMut(&[String], &Path) -> Result<(bool, String), String> + 'a;

/// The source tree inside the repo.
pub const VENDOR_DIR: &str = "vendors/craft-anything-patched";
/// The cargo package of the CLI inside that workspace.
const PACKAGE: &str = "craft-anything-cli";
/// Same names as `bot::vendored_build` (xtask does not depend on `bot`: it would build the bot to
/// build a tool the bot embeds).
const CACHE_SUBDIR: &str = "craft-patched";
const EXE: &str = "craft-anything-cli.exe";
const VERSION_FILE: &str = "VERSION";

/// One vendored CLI this module builds: where its source sits, what cargo builds, where the exe
/// lands in the vendored cache (the names `bot::vendored_build` reads), how its version is read.
pub struct Spec {
    /// The xtask name, the prefix of every output line.
    pub task: &'static str,
    pub vendor_dir: &'static str,
    pub package: &'static str,
    pub cache_subdir: &'static str,
    pub exe: &'static str,
    /// The crate version from the vendor's `Cargo.toml` text.
    pub version: fn(&str) -> Option<String>,
}

/// craft-anything (owner 2026-11-17).
pub const CRAFT: Spec = Spec {
    task: "craft-build",
    vendor_dir: VENDOR_DIR,
    package: PACKAGE,
    cache_subdir: CACHE_SUBDIR,
    exe: EXE,
    version: workspace_version,
};

/// Beside the exe: [`source_hash`] of the tree it was built from.
const SOURCE_FILE: &str = "SOURCE";

#[derive(Debug, PartialEq)]
struct Options {
    dry_run: bool,
    cache: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut opts = Options {
        dry_run: false,
        cache: None,
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dry-run" => opts.dry_run = true,
            "--cache" => opts.cache = Some(PathBuf::from(util::value(&mut it, arg)?)),
            _ => {
                return Err(format!(
                    "unknown option {arg:?}; usage: cargo xtask craft-build [--dry-run] [--cache <dir>]"
                ));
            }
        }
    }
    Ok(opts)
}

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    run_spec(&CRAFT, root, args)
}

fn run_spec(spec: &Spec, root: &Path, args: &[String]) -> Result<i32, String> {
    let opts = parse(args)?;
    let cache = match opts.cache {
        Some(dir) => dir,
        None => install::vendored_cache()?,
    };
    build_spec(spec, root, &cache, opts.dry_run, &mut util::cargo_merged)?;
    Ok(0)
}

/// The build + copy, cargo behind the `cargo` seam (`(args, cwd) -> (ok, merged output)`).
/// Returns the VERSION line written (or found unchanged).
pub fn build_spec(
    spec: &Spec,
    root: &Path,
    cache: &Path,
    dry_run: bool,
    cargo: &mut CargoFn<'_>,
) -> Result<String, String> {
    let Spec {
        task, package, exe, ..
    } = *spec;
    let vendor = root.join(spec.vendor_dir);
    let manifest = vendor.join("Cargo.toml");
    if !manifest.is_file() {
        return Err(format!(
            "{}: missing (no vendored {package} source)",
            manifest.display()
        ));
    }
    let Some(crate_version) = (spec.version)(&util::read(&manifest)?) else {
        return Err(format!(
            "{}: no [workspace.package] or [package] version",
            manifest.display()
        ));
    };
    let dest = cache.join(spec.cache_subdir);
    let version_file = dest.join(VERSION_FILE);
    let source_file = dest.join(SOURCE_FILE);
    let source = source_hash(&vendor)?;
    let current = read_trim(&version_file);
    if let Some(version) = current
        .as_ref()
        .filter(|_| dest.join(exe).is_file() && read_trim(&source_file).as_deref() == Some(&source))
    {
        println!(
            "{task} ok: source unchanged {version} (source {}), no build",
            &source[..8]
        );
        return Ok(version.clone());
    }
    println!(
        "{task}: debug: source {} cached {:?} -> build",
        &source[..8],
        read_trim(&source_file).map(|s| s.chars().take(8).collect::<String>())
    );
    let build = ["build", "--release", "-p", package].map(String::from);
    if dry_run {
        println!(
            "would build: cargo {} in {}",
            build.join(" "),
            vendor.display()
        );
        println!("would copy: {exe} -> {}", dest.join(exe).display());
        return Ok(crate_version);
    }
    println!(
        "{task}: building {package} {crate_version} (cold build ~7 min, no output until it ends)"
    );
    let began = Instant::now();
    let (ok, out) = cargo(&build, &vendor)?;
    if !ok {
        out.lines()
            .for_each(|line| println!("{task}: debug: cargo: {line}"));
        return Err(format!("build failed: {}", util::first_error(&out)));
    }
    let built = target_dir(&vendor).join("release").join(exe);
    let bytes = io(&built, std::fs::read(&built))?;
    let version = craft_version(&crate_version, &bytes);
    if current.as_deref() == Some(&version) && dest.join(exe).is_file() {
        io(&source_file, std::fs::write(&source_file, &source))?;
        println!(
            "{task} ok: unchanged {version} ({}s)",
            began.elapsed().as_secs()
        );
        return Ok(version);
    }
    io(&dest, std::fs::create_dir_all(&dest))?;
    // A stale VERSION never names a half-copied exe: drop it first, write it last.
    // silent-ok: absent on a first build
    let _ = std::fs::remove_file(&version_file);
    io(&dest.join(exe), std::fs::write(dest.join(exe), &bytes))?;
    io(&source_file, std::fs::write(&source_file, &source))?;
    io(&version_file, std::fs::write(&version_file, &version))?;
    println!(
        "{task} ok: {version} -> {} ({} bytes, {}s)",
        dest.join(exe).display(),
        bytes.len(),
        began.elapsed().as_secs()
    );
    Ok(version)
}

/// An io result with the path in its error text.
fn io<T>(path: &Path, result: std::io::Result<T>) -> Result<T, String> {
    match result {
        Ok(value) => Ok(value),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// A cache file's trimmed text; `None` when absent.
fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok() // silent-ok: absent = nothing built yet
        .map(|t| t.trim().to_owned())
}

/// The files [`source_hash`] reads, sorted: what git sees under `vendor` (tracked + untracked,
/// ignored ones left out: 2026-11-17 a gitignored `.cargo/config.toml` present in one worktree
/// and absent from a fresh checkout made the same commit hash differently and rebuilt craft).
/// Outside a git repo: every file but the top-level `target/`.
fn source_files(vendor: &Path) -> Result<Vec<PathBuf>, String> {
    let listed = util::git(
        vendor,
        &["ls-files", "-z", "-co", "--exclude-standard", "--", "."],
    );
    let Ok(out) = listed else {
        println!("craft-build: debug: git ls-files failed ({listed:?}), hashing the walked tree");
        let files = util::walk(vendor)?;
        return Ok(files
            .into_iter()
            .filter(|f| !util::rel(vendor, f).starts_with("target/"))
            .collect());
    };
    let mut files: Vec<PathBuf> = out
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(|p| vendor.join(p))
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    Ok(files)
}

/// sha256 over [`source_files`] (relative path + bytes, sorted). ponytail: hashes the whole
/// tree each run (~13 MB, under a second); a changed toolchain alone does not trigger a rebuild
/// (bump any source file or delete `SOURCE`).
pub fn source_hash(vendor: &Path) -> Result<String, String> {
    let mut sha = Sha256::new();
    for file in source_files(vendor)? {
        let rel = util::rel(vendor, &file);
        let bytes = io(&file, std::fs::read(&file))?;
        sha.update(rel.as_bytes());
        sha.update([0]);
        sha.update((bytes.len() as u64).to_le_bytes());
        sha.update(&bytes);
    }
    Ok(format!("{:x}", sha.finalize()))
}

/// `<crate version>+<sha8 of the exe>`: the same line `bot::vendored_build::craft_version` makes,
/// kept in step by `tests/smoke_craft_build.rs` (xtask cannot depend on `bot`).
pub fn craft_version(crate_version: &str, exe: &[u8]) -> String {
    let sha = format!("{:x}", Sha256::digest(exe));
    format!("{}+{}", crate_version.trim(), &sha[..8])
}

/// `version = "..."` of the `[workspace.package]` table.
pub fn workspace_version(manifest: &str) -> Option<String> {
    let doc: toml::Table = toml::from_str(manifest).ok()?; // silent-ok: the caller reports the manifest
    doc.get("workspace")?
        .get("package")?
        .get("version")?
        .as_str()
        .map(str::to_owned)
}

/// The target dir cargo builds the vendor workspace into (`cargo metadata` there: env,
/// `.cargo/config.toml` of the dir or a parent), else `<vendor>/target`.
fn target_dir(vendor: &Path) -> PathBuf {
    let out = std::process::Command::new(util::cargo())
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(vendor)
        .output();
    out.ok()
        .filter(|o| o.status.success())
        .and_then(|o| crate::disk::metadata_target(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_else(|| vendor.join("target"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`build_spec`] of [`CRAFT`] (test-only shorthand).
    fn build_into(
        root: &Path,
        cache: &Path,
        dry_run: bool,
        cargo: &mut CargoFn<'_>,
    ) -> Result<String, String> {
        build_spec(&CRAFT, root, cache, dry_run, cargo)
    }

    fn tmp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("xtask-craft-build-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn options_parse_and_reject_unknown_flags() {
        assert_eq!(
            parse(&[]).unwrap(),
            Options {
                dry_run: false,
                cache: None
            }
        );
        let args = ["--dry-run", "--cache", "x"].map(String::from);
        assert_eq!(
            parse(&args).unwrap(),
            Options {
                dry_run: true,
                cache: Some(PathBuf::from("x"))
            }
        );
        assert!(
            parse(&["--bogus".to_string()])
                .unwrap_err()
                .contains("unknown option")
        );
    }

    #[test]
    fn the_workspace_version_is_read_from_the_manifest() {
        assert_eq!(
            workspace_version(
                "[workspace]\nmembers=[]\n[workspace.package]\nversion = \"0.6.1\"\n"
            )
            .as_deref(),
            Some("0.6.1")
        );
        assert_eq!(workspace_version("[package]\nversion = \"1\"\n"), None);
        assert_eq!(workspace_version("not toml ["), None);
    }

    #[test]
    fn the_version_line_is_crate_version_plus_sha8() {
        let v = craft_version("0.6.1", b"exe bytes");
        assert!(v.starts_with("0.6.1+"), "{v}");
        assert_eq!(v.len(), "0.6.1+".len() + 8);
        assert_ne!(v, craft_version("0.6.1", b"other bytes"));
        assert_eq!(v, craft_version(" 0.6.1\n", b"exe bytes"));
    }

    #[test]
    fn a_missing_vendor_dir_is_one_error_and_no_cargo_run() {
        let root = tmp("missing");
        let mut cargo = |_: &[String], _: &Path| -> Result<(bool, String), String> {
            panic!("cargo must not run")
        };
        let err = build_into(&root, &root.join("cache"), false, &mut cargo).unwrap_err();
        assert!(err.contains("missing"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A fake vendor workspace: the manifest, and a `cargo` seam that drops an exe into the
    /// target dir cargo would use (`<vendor>/target/release`, no `.cargo/config.toml` under temp).
    fn fake_vendor(root: &Path, version: &str) -> PathBuf {
        let vendor = root.join(VENDOR_DIR);
        std::fs::create_dir_all(&vendor).unwrap();
        std::fs::write(
            vendor.join("Cargo.toml"),
            format!("[workspace]\nmembers = []\n[workspace.package]\nversion = \"{version}\"\n"),
        )
        .unwrap();
        vendor
    }

    #[test]
    fn a_build_copies_the_exe_writes_version_last_and_a_rerun_is_unchanged() {
        let root = tmp("build");
        let vendor = fake_vendor(&root, "9.9.9");
        let cache = root.join("cache");
        let calls = std::cell::Cell::new(0);
        let exe_bytes = std::cell::RefCell::new(b"built exe".to_vec());
        let mut cargo = |args: &[String], dir: &Path| -> Result<(bool, String), String> {
            calls.set(calls.get() + 1);
            assert_eq!(args, ["build", "--release", "-p", PACKAGE]);
            assert_eq!(dir, vendor);
            let release = dir.join("target").join("release");
            std::fs::create_dir_all(&release).unwrap();
            std::fs::write(release.join(EXE), exe_bytes.borrow().as_slice()).unwrap();
            Ok((true, "Finished".to_owned()))
        };
        let version = build_into(&root, &cache, false, &mut cargo).unwrap();
        assert_eq!(version, craft_version("9.9.9", b"built exe"));
        let dest = cache.join(CACHE_SUBDIR);
        assert_eq!(std::fs::read(dest.join(EXE)).unwrap(), b"built exe");
        assert_eq!(
            std::fs::read_to_string(dest.join(VERSION_FILE)).unwrap(),
            version
        );
        assert_eq!(calls.get(), 1);

        // Owner 2026-11-17: source unchanged = no cargo run, nothing rewritten, even with
        // `target/` gone.
        let before = std::fs::metadata(dest.join(VERSION_FILE))
            .unwrap()
            .modified()
            .unwrap();
        std::fs::remove_dir_all(vendor.join("target")).unwrap();
        assert_eq!(
            build_into(&root, &cache, false, &mut cargo).unwrap(),
            version
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            std::fs::metadata(dest.join(VERSION_FILE))
                .unwrap()
                .modified()
                .unwrap(),
            before
        );

        // A source edit that builds the same exe: cargo runs, VERSION stays.
        std::fs::write(vendor.join("lib.rs"), "// comment").unwrap();
        assert_eq!(
            build_into(&root, &cache, false, &mut cargo).unwrap(),
            version
        );
        assert_eq!(calls.get(), 2);
        assert_eq!(
            std::fs::metadata(dest.join(VERSION_FILE))
                .unwrap()
                .modified()
                .unwrap(),
            before
        );

        // A source edit that builds a new exe = a new VERSION, the exe replaced.
        std::fs::write(vendor.join("lib.rs"), "// patched").unwrap();
        *exe_bytes.borrow_mut() = b"built exe v2".to_vec();
        let again = build_into(&root, &cache, false, &mut cargo).unwrap();
        assert_ne!(again, version);
        assert_eq!(std::fs::read(dest.join(EXE)).unwrap(), b"built exe v2");
        assert_eq!(
            std::fs::read_to_string(dest.join(VERSION_FILE)).unwrap(),
            again
        );
        assert_eq!(calls.get(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_rejects_a_bad_flag_and_a_versionless_manifest_is_one_error() {
        let root = tmp("versionless");
        assert!(
            run(&root, &["--bogus".to_string()])
                .unwrap_err()
                .contains("unknown option")
        );
        let vendor = root.join(VENDOR_DIR);
        std::fs::create_dir_all(&vendor).unwrap();
        std::fs::write(
            vendor.join("Cargo.toml"),
            "[workspace]
members = []
",
        )
        .unwrap();
        let mut cargo = |_: &[String], _: &Path| -> Result<(bool, String), String> {
            panic!("cargo must not run")
        };
        let err = build_into(&root, &root.join("cache"), false, &mut cargo).unwrap_err();
        assert!(
            err.contains("no [workspace.package] or [package] version"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The real vendor workspace resolves through `cargo metadata` to a `target` dir.
    #[test]
    fn the_real_vendor_target_dir_comes_from_cargo_metadata() {
        let dir = target_dir(&util::repo_root().join(VENDOR_DIR));
        assert!(dir.ends_with("target"), "{}", dir.display());
    }

    #[test]
    fn an_io_error_names_the_path() {
        let missing = Path::new("no-such-dir").join("x");
        let err = io(&missing, std::fs::read(&missing)).unwrap_err();
        assert!(err.starts_with(&missing.display().to_string()), "{err}");
    }

    /// 2026-11-17: an ignored file (a worktree's `.cargo/config.toml`) changed the hash, so a
    /// fresh checkout of the same commit rebuilt craft. Git's view decides now.
    #[test]
    fn in_a_git_repo_the_source_hash_ignores_gitignored_files_but_sees_untracked_ones() {
        let root = tmp("git-hash");
        util::git(&root, &["init", "-q"]).unwrap();
        let vendor = fake_vendor(&root, "9.9.9");
        std::fs::write(root.join(".gitignore"), "config.toml\ntarget/\n").unwrap();
        let first = source_hash(&vendor).unwrap();
        std::fs::create_dir_all(vendor.join(".cargo")).unwrap();
        std::fs::write(vendor.join(".cargo").join("config.toml"), "[alias]\n").unwrap();
        std::fs::create_dir_all(vendor.join("target")).unwrap();
        std::fs::write(vendor.join("target").join("x"), "build output").unwrap();
        assert_eq!(source_hash(&vendor).unwrap(), first, "ignored files count");
        std::fs::write(vendor.join("new.rs"), "fn x() {}").unwrap();
        assert_ne!(
            source_hash(&vendor).unwrap(),
            first,
            "an untracked source is missed"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_source_hash_skips_top_level_target_and_sees_every_other_byte() {
        let root = tmp("hash");
        let vendor = fake_vendor(&root, "9.9.9");
        let first = source_hash(&vendor).unwrap();
        std::fs::create_dir_all(vendor.join("target").join("release")).unwrap();
        std::fs::write(
            vendor.join("target").join("release").join("x"),
            "build output",
        )
        .unwrap();
        assert_eq!(source_hash(&vendor).unwrap(), first);
        std::fs::create_dir_all(vendor.join("crates").join("target")).unwrap();
        std::fs::write(vendor.join("crates").join("target").join("x.rs"), "src").unwrap();
        let nested = source_hash(&vendor).unwrap();
        assert_ne!(nested, first);
        std::fs::write(vendor.join("crates").join("target").join("x.rs"), "src2").unwrap();
        assert_ne!(source_hash(&vendor).unwrap(), nested);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_build_names_the_first_error_and_writes_nothing() {
        let root = tmp("fail");
        fake_vendor(&root, "9.9.9");
        let cache = root.join("cache");
        let mut cargo = |_: &[String], _: &Path| -> Result<(bool, String), String> {
            Ok((
                false,
                "   Compiling x\nerror[E0425]: cannot find value `y`\n".to_owned(),
            ))
        };
        let err = build_into(&root, &cache, false, &mut cargo).unwrap_err();
        assert!(err.contains("error[E0425]"), "{err}");
        assert!(!cache.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_dry_run_prints_the_plan_and_runs_no_cargo() {
        let root = tmp("dry");
        fake_vendor(&root, "9.9.9");
        let mut cargo = |_: &[String], _: &Path| -> Result<(bool, String), String> {
            panic!("cargo must not run")
        };
        assert_eq!(
            build_into(&root, &root.join("cache"), true, &mut cargo).unwrap(),
            "9.9.9"
        );
        assert!(!root.join("cache").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
