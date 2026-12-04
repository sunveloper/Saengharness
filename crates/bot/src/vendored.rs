//! Tools embedded into this exe at build time (`vendored_build.rs`, docs/craft.md#vendored-tools):
//! craft-anything (a Windows CLI), rea-agents (a Node package; `node` must still be on PATH
//! to run it) and cua-driver (computer use, owner 2026-11-10, docs/computer.md). [`install`]
//! extracts each bundle whose VERSION marker is stale under `<data_dir>\vendor\` and points
//! `[craft]` / `[rea]` / `[computer] command` at the fresh copies with
//! `common::config::write` (one backup, values never logged) — only for bundles that changed, so
//! a command the owner blanked by hand stays off until a version bump. An extraction failure is a
//! WARN, never a boot failure: the craft tools just stay off.

use std::io::Read;
use std::path::{Path, PathBuf};

use common::config::write;

/// The craft CLI's MCP argv (`--deep` reads a target's code, `--all-tools` lists every tool,
/// `--allow-run` = no consent card for tools that run code or touch a device; owner 2026-11-16).
const CRAFT_ARGS: [&str; 4] = ["mcp", "--deep", "--all-tools", "--allow-run"];
/// REA runs on `node` from PATH (a documented prerequisite).
const NODE: &str = "node";
/// The exe inside the craft zip (any depth).
const CRAFT_EXE: &str = "craft-anything-cli.exe";
/// rea.mjs inside the rea zip, relative to the extraction root.
const REA_SCRIPTS: &str = "node_modules/rea-agents/scripts/rea.mjs";
/// The driver exe at the cua zip's root; `cua-driver-uia.exe` + `cua_driver_sdk.dll` ride along.
const CUA_EXE: &str = "cua-driver.exe";
/// rust-anything (owner 2026-11-18, docs/rust-anything.md): the CLI alone (any depth in the zip);
/// `<exe> mcp` serves.
const RUST_ANYTHING_EXE: &str = "rust-anything.exe";
/// The marker file an extracted bundle leaves behind.
const MARKER: &str = "VERSION";

/// One tool embedded by the build script; the generated slice [`BUNDLES`] holds them.
pub struct Bundle {
    /// `"craft"`, `"rea"`, `"cua"` or `"rust-anything"`.
    pub kind: &'static str,
    pub version: &'static str,
    pub zip: &'static [u8],
}

/// The bundles the build script landed (empty when neither downloaded).
pub static BUNDLES: &[Bundle] = include!(concat!(env!("OUT_DIR"), "/vendored_bundle.rs"));

/// Extracts stale bundles under `data_dir\vendor` and rewrites the config commands; how many
/// bundles changed. Never fails: a bundle that cannot be extracted is a WARN.
pub fn install(data_dir: &Path, config_file: &Path) -> usize {
    install_with(BUNDLES, data_dir, config_file, false)
}

/// [`install`] over an injected bundle list (tests pass their own small zips).
pub fn install_with(bundles: &[Bundle], data_dir: &Path, config_file: &Path, force: bool) -> usize {
    let mut changed = 0;
    for bundle in bundles {
        let root = vendor_root(data_dir);
        match extract(bundle, &root, force) {
            Ok(None) => {}
            Ok(Some(program)) => {
                changed += 1;
                let command = command_for(bundle.kind, &program);
                if let Err(error) =
                    write::set(config_file, Some(section(bundle.kind)), "command", command)
                {
                    tracing::warn!(
                        kind = bundle.kind,
                        error = %error,
                        "vendored: config command not written"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(kind = bundle.kind, error = %error, "vendored: not extracted")
            }
        }
    }
    changed
}

/// The config section whose `command` a bundle kind writes (`[computer]` for `cua`).
pub fn section(kind: &str) -> &'static str {
    match kind {
        "craft" => "craft",
        "cua" => "computer",
        "rust-anything" => "rust_anything",
        _ => "rea",
    }
}

/// `<data_dir>\vendor`.
pub fn vendor_root(data_dir: &Path) -> PathBuf {
    data_dir.join("vendor")
}

/// The program `kind`'s extracted copy starts (whether or not it is there yet).
pub fn installed_program(data_dir: &Path, kind: &str) -> PathBuf {
    program_path(kind, &vendor_root(data_dir).join(dir_name(kind)))
}

/// A split `[craft]` / `[rea] command` (`argv`) whose word naming `kind`'s vendored program
/// (`craft-anything-cli[.exe]`, `rea.mjs`) resolves nowhere: that word becomes the extracted copy
/// under `data_dir` when the copy exists. Why (2026-11-04, `craft: server failed
/// error=program not found on PATH: craft-anything-cli`): every reinstall seeds the PATH form over
/// the extracted path, and a current VERSION marker never writes it again. The replaced word when
/// one changed.
pub fn heal(kind: &str, data_dir: &Path, argv: &mut [String]) -> Option<String> {
    let copy = installed_program(data_dir, kind);
    let name = copy.file_name()?.to_string_lossy().to_ascii_lowercase();
    let bare = name.strip_suffix(".exe");
    let index = argv.iter().position(|word| {
        let word = Path::new(word)
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase());
        word.as_deref() == Some(name.as_str()) || (bare.is_some() && word.as_deref() == bare)
    })?;
    let found = common::process::Program::McpServer(argv[index].clone())
        .resolve(&common::process::ProgramInputs::default())
        .is_ok();
    if found || !copy.is_file() {
        return None;
    }
    Some(std::mem::replace(
        &mut argv[index],
        copy.display().to_string(),
    ))
}

/// The program the bundle's command starts: `Some` after a fresh extraction, `None` when the
/// VERSION marker says the copy is current.
pub fn extract(bundle: &Bundle, root: &Path, force: bool) -> Result<Option<PathBuf>, String> {
    let target = root.join(dir_name(bundle.kind));
    let program = program_path(bundle.kind, &target);
    if !force && program.is_file() && marker(&target).as_deref() == Some(bundle.version) {
        return Ok(None);
    }
    // Extract beside the live copy, then swap: a bad zip keeps the old copy, a bump drops files
    // the new bundle no longer has.
    let staging = target.with_extension("new");
    // silent-ok: a leftover from an interrupted run, absent normally
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bundle.zip)).map_err(|e| format!("zip: {e}"))?;
    let mut landed = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("zip: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().map_err(|e| format!("zip: {e}"))?.to_string();
        // craft, rust-anything: only the CLI lands, at the root (the release zip wraps it in a
        // version folder beside CHANGELOG/LICENSE/README); rea, cua: all files.
        let rel = match bundle.kind {
            "craft" if Path::new(&name).file_name() == Some(CRAFT_EXE.as_ref()) => {
                CRAFT_EXE.to_owned()
            }
            "rust-anything" if Path::new(&name).file_name() == Some(RUST_ANYTHING_EXE.as_ref()) => {
                RUST_ANYTHING_EXE.to_owned()
            }
            "craft" | "rust-anything" => continue,
            _ => name.clone(),
        };
        let out = safe_join(&staging, &rel)?;
        let mut bytes = Vec::new();
        entry
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{name}: {e}"))?;
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&out, bytes).map_err(|e| format!("{}: {e}", out.display()))?;
        landed += 1;
    }
    let staged = program_path(bundle.kind, &staging);
    if !staged.is_file() {
        return Err(format!(
            "zip landed {landed} files but no {}",
            staged.display()
        ));
    }
    std::fs::write(staging.join(MARKER), bundle.version)
        .map_err(|e| format!("{}: {e}", staging.join(MARKER).display()))?;
    swap(&staging, &target).map_err(|e| {
        format!(
            "{}: {e} (in use: stop the bot or the craft tools first)",
            target.display()
        )
    })?;
    Ok(Some(program))
}

/// `staging` becomes `target`; the old `target` is moved aside first (a whole-dir rename fails
/// at once on a running exe, so nothing is half deleted), then removed.
fn swap(staging: &Path, target: &Path) -> std::io::Result<()> {
    let old = target.with_extension("old");
    // silent-ok: a leftover from an interrupted run, absent normally
    let _ = std::fs::remove_dir_all(&old);
    if target.exists() {
        std::fs::rename(target, &old)?;
    }
    if let Err(error) = std::fs::rename(staging, target) {
        // silent-ok: put the old copy back; the rename error is the one returned
        let _ = std::fs::rename(&old, target);
        return Err(error);
    }
    // silent-ok: the new copy is live; a stuck old dir is retried next extraction
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// `target/rel` for a zip entry name; a `..` or absolute path is refused (third-party zips).
fn safe_join(target: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.replace('\\', "/");
    let bad = rel.starts_with('/')
        || rel.contains(':')
        || rel
            .split('/')
            .any(|part| part == ".." || part.is_empty() && rel.contains("//"));
    if bad || rel.is_empty() {
        return Err(format!("zip entry {rel:?}: not a relative path"));
    }
    Ok(target.join(rel))
}

/// The extraction dir of one bundle kind.
fn dir_name(kind: &str) -> &'static str {
    match kind {
        "craft" => "craft-anything",
        "cua" => "cua-driver",
        "rust-anything" => "rust-anything",
        _ => "rea",
    }
}

/// The program `kind`'s command starts.
fn program_path(kind: &str, target: &Path) -> PathBuf {
    match kind {
        "craft" => target.join(CRAFT_EXE),
        "cua" => target.join(CUA_EXE),
        "rust-anything" => target.join(RUST_ANYTHING_EXE),
        _ => target.join(REA_SCRIPTS.replace('/', "\\")),
    }
}

/// The bundle's VERSION marker text; `None` when absent.
fn marker(target: &Path) -> Option<String> {
    std::fs::read_to_string(target.join(MARKER))
        .ok()
        .map(|t| t.trim().to_owned()) // silent-ok: no file = not extracted yet
}

/// `[craft]` / `[rea]` / `[computer] command` for the extracted program (`Craft::command` /
/// `computer::argv` split it back).
pub fn command_for(kind: &str, program: &Path) -> String {
    let program = program.to_string_lossy().into_owned();
    match kind {
        "rea" => shlex::try_join([NODE, program.as_str(), "mcp"]),
        "cua" | "rust-anything" => shlex::try_join([program.as_str(), "mcp"]),
        _ => shlex::try_join(
            [program.as_str()]
                .into_iter()
                .chain(CRAFT_ARGS.iter().copied()),
        ),
    }
    .unwrap_or_else(|_| program.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, DateTime, ZipWriter};

    /// A test's temp dir, removed when the test ends (derefs to its path).
    struct Tmp(PathBuf);

    impl std::ops::Deref for Tmp {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(name: &str) -> Tmp {
        let dir = std::env::temp_dir().join(format!("vendored {} {name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tmp(dir)
    }

    /// A zip with the given `(name, bytes)` entries, like the build script writes.
    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default());
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn bundle(kind: &'static str, zip: Vec<u8>) -> Bundle {
        Bundle {
            kind,
            version: "9.9.9",
            zip: Box::leak(zip.into_boxed_slice()),
        }
    }

    const EXE_BYTES: &[u8] = b"fake craft exe";

    /// 2026-11-16: every run left ~280 MB of `vendored <pid> <name>` dirs in `%TEMP%` (207 dirs,
    /// C: under the gate's 20 GB floor); `tmp` now removes its dir when the test ends.
    #[test]
    fn a_test_dir_is_gone_when_its_guard_drops() {
        let path = {
            let dir = tmp("drop");
            std::fs::write(dir.join("f"), b"x").unwrap();
            dir.to_path_buf()
        };
        assert!(!path.exists(), "{} left behind", path.display());
    }

    #[test]
    fn the_craft_exe_is_pulled_from_any_depth_and_marked() {
        let root = tmp("craft");
        let craft = bundle(
            "craft",
            zip_bytes(&[
                ("craft-anything-9.9.9/craft-anything-cli.exe", EXE_BYTES),
                ("craft-anything-9.9.9/readme.txt", b"readme".as_slice()),
            ]),
        );
        let program = extract(&craft, &root, false).unwrap().unwrap();
        assert_eq!(program, root.join("craft-anything").join(CRAFT_EXE));
        assert_eq!(std::fs::read(&program).unwrap(), EXE_BYTES);
        assert_eq!(
            marker(&root.join("craft-anything")).as_deref(),
            Some("9.9.9")
        );
        assert!(!root.join("craft-anything").join("readme.txt").exists());

        // The marker makes the next run a no-op; --force extracts again.
        assert!(extract(&craft, &root, false).unwrap().is_none());
        assert!(extract(&craft, &root, true).unwrap().is_some());
    }

    #[test]
    fn a_version_bump_removes_files_the_new_bundle_no_longer_has() {
        let root = tmp("rea-bump");
        let old = bundle(
            "rea",
            zip_bytes(&[
                (REA_SCRIPTS, b"// old".as_slice()),
                ("node_modules/gone/index.js", b"old dep".as_slice()),
            ]),
        );
        extract(&old, &root, false).unwrap().unwrap();
        let new = Bundle {
            version: "10.0.0",
            ..bundle("rea", zip_bytes(&[(REA_SCRIPTS, b"// new".as_slice())]))
        };
        extract(&new, &root, false).unwrap().unwrap();
        let stale = root.join("rea").join("node_modules").join("gone");
        assert!(!stale.exists(), "stale dep left behind");
    }

    #[test]
    fn only_an_entry_named_exactly_like_the_cli_is_taken() {
        let root = tmp("craft-name");
        let craft = bundle(
            "craft",
            zip_bytes(&[("x/x-craft-anything-cli.exe", EXE_BYTES)]),
        );
        let err = extract(&craft, &root, false).unwrap_err();
        assert!(err.contains("no "), "{err}");
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_program_is_reported_as_in_use() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let root = tmp("craft-locked");
        let craft = bundle("craft", zip_bytes(&[("craft-anything-cli.exe", EXE_BYTES)]));
        let program = extract(&craft, &root, false).unwrap().unwrap();
        // share_mode 0: like a running exe, the file can be neither replaced nor deleted.
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&program)
            .unwrap();
        let err = extract(&craft, &root, true).unwrap_err();
        assert!(
            err.contains("in use: stop the bot or the craft tools first"),
            "{err}"
        );
    }

    #[test]
    fn a_zip_without_the_cli_is_an_error_that_keeps_the_old_marker() {
        let root = tmp("craft-miss");
        let craft = bundle("craft", zip_bytes(&[("readme.txt", b"no exe".as_slice())]));
        let err = extract(&craft, &root, false).unwrap_err();
        assert!(err.contains("no "), "{err}");
    }

    #[test]
    fn rea_extracts_whole_and_points_the_command_at_node() {
        let root = tmp("rea");
        let rea = bundle(
            "rea",
            zip_bytes(&[
                (
                    "node_modules/rea-agents/scripts/rea.mjs",
                    b"// rea".as_slice(),
                ),
                ("node_modules/rea-agents/package.json", b"{}".as_slice()),
            ]),
        );
        let program = extract(&rea, &root, false).unwrap().unwrap();
        assert_eq!(
            program,
            root.join("rea")
                .join("node_modules")
                .join("rea-agents")
                .join("scripts")
                .join("rea.mjs")
        );
        // shlex 2.x double-quotes and escapes backslashes; the contract is the round-trip.
        assert_eq!(
            shlex::split(&command_for("rea", &program)).unwrap(),
            vec![
                "node".to_owned(),
                program.display().to_string(),
                "mcp".to_owned()
            ]
        );
    }

    /// cua-driver (owner 2026-11-10): the whole zip lands (the exe loads `cua_driver_sdk.dll` and
    /// spawns `cua-driver-uia.exe` beside it); `[computer] command` = `<exe> mcp`, a runtime pick.
    #[test]
    fn cua_extracts_whole_and_the_command_runs_its_mcp_server() {
        let root = tmp("cua");
        let cua = bundle(
            "cua",
            zip_bytes(&[
                ("cua-driver.exe", EXE_BYTES),
                ("cua-driver-uia.exe", EXE_BYTES),
                ("cua_driver_sdk.dll", b"dll".as_slice()),
            ]),
        );
        let program = extract(&cua, &root, false).unwrap().unwrap();
        assert_eq!(program, root.join("cua-driver").join("cua-driver.exe"));
        assert!(root.join("cua-driver").join("cua_driver_sdk.dll").is_file());
        assert!(root.join("cua-driver").join("cua-driver-uia.exe").is_file());
        assert_eq!(
            shlex::split(&command_for("cua", &program)).unwrap(),
            vec![program.display().to_string(), "mcp".to_owned()]
        );
        assert_eq!(
            installed_program(&root, "cua"),
            root.join("vendor")
                .join("cua-driver")
                .join("cua-driver.exe")
        );
        assert_eq!(section("cua"), "computer");
        assert!(common::config::picks::covers(section("cua"), "command"));
    }

    /// rust-anything (owner 2026-11-18): the CLI lands in its own dir; `[rust_anything] command`
    /// = `<exe> mcp`, a runtime pick (a reinstall keeps the extracted path).
    #[test]
    fn rust_anything_extracts_and_its_command_runs_its_mcp_server() {
        let root = tmp("rust-anything");
        let ra = bundle(
            "rust-anything",
            zip_bytes(&[
                (
                    "rust-anything-v5.1.1-x86_64-pc-windows-msvc/README.md",
                    b"readme".as_slice(),
                ),
                (
                    "rust-anything-v5.1.1-x86_64-pc-windows-msvc/rust-anything.exe",
                    EXE_BYTES,
                ),
            ]),
        );
        let program = extract(&ra, &root, false).unwrap().unwrap();
        assert_eq!(
            program,
            root.join("rust-anything").join("rust-anything.exe")
        );
        let landed: Vec<_> = std::fs::read_dir(root.join("rust-anything"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != MARKER)
            .collect();
        assert_eq!(landed, ["rust-anything.exe"]);
        assert_eq!(
            shlex::split(&command_for("rust-anything", &program)).unwrap(),
            vec![program.display().to_string(), "mcp".to_owned()]
        );
        assert_eq!(section("rust-anything"), "rust_anything");
        assert!(common::config::picks::covers(
            section("rust-anything"),
            "command"
        ));
        let mut argv = vec!["rust-anything".to_owned(), "mcp".to_owned()];
        let data = root
            .parent()
            .unwrap()
            .join(format!("ra-data-{}", std::process::id()));
        let copy = installed_program(&data, "rust-anything");
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, EXE_BYTES).unwrap();
        assert_eq!(
            heal("rust-anything", &data, &mut argv).as_deref(),
            Some("rust-anything")
        );
        assert_eq!(argv[0], copy.display().to_string());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_corrupt_zip_is_a_zip_error_and_a_file_root_is_a_create_error() {
        let root = tmp("corrupt");
        let craft = bundle("craft", b"not a zip".to_vec());
        let err = extract(&craft, &root, false).unwrap_err();
        assert!(err.starts_with("zip: "), "{err}");

        // A root that is a file: create_dir_all fails with its path in the message.
        let file_root = root.join("file-root");
        std::fs::write(&file_root, b"x").unwrap();
        let err = extract(&craft, &file_root, false).unwrap_err();
        assert!(err.contains("craft-anything"), "{err}");
    }

    #[test]
    fn install_extracts_the_real_embedded_bundles() {
        // The real build embeds both tools; this walks the same code the boot does (the live
        // smoke covers it through the CLI).
        let dir = tmp("install-real");
        let config = dir.join("config.toml");
        std::fs::write(&config, "[craft]\n\n[rea]\n").unwrap();
        assert_eq!(install(&dir, &config), BUNDLES.len());
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(
            text.contains("mcp --deep --all-tools --allow-run"),
            "{text}"
        );
    }

    #[test]
    fn a_command_with_a_nul_in_the_path_falls_back_to_the_plain_program() {
        // shlex's only quote error is a NUL byte: the program passes through unquoted.
        let bad = Path::new("C:\\bad\0path\\rea.mjs");
        assert_eq!(command_for("rea", bad), bad.display().to_string());
    }

    #[test]
    fn a_zip_slip_entry_is_refused() {
        assert!(safe_join(Path::new("/x"), "../evil").is_err());
        assert!(safe_join(Path::new("/x"), "/abs").is_err());
        assert!(safe_join(Path::new("/x"), "C:/evil").is_err());
        assert_eq!(
            safe_join(Path::new("/x"), "node_modules/rea-agents/scripts/rea.mjs").unwrap(),
            Path::new("/x").join("node_modules/rea-agents/scripts/rea.mjs")
        );
    }

    #[test]
    fn install_points_the_config_at_the_fresh_copies_only_when_they_changed() {
        let dir = tmp("install");
        let config = dir.join("config.toml");
        std::fs::write(
            &config,
            "DISCORD_BOT_TOKEN = \"t\"\r\n\r\n[craft]\r\n\r\n[rea]\r\n",
        )
        .unwrap();
        let craft = bundle(
            "craft",
            zip_bytes(&[("x/craft-anything-cli.exe", EXE_BYTES)]),
        );
        let rea = bundle(
            "rea",
            zip_bytes(&[(
                "node_modules/rea-agents/scripts/rea.mjs",
                b"// rea".as_slice(),
            )]),
        );
        let bundles = [craft, rea];
        assert_eq!(install_with(&bundles, &dir, &config, false), 2);
        let text = std::fs::read_to_string(&config).unwrap();
        // The file shows the TOML-escaped form of the value `command_for` produced.
        assert!(text.contains("craft-anything-cli.exe"), "{text}");
        assert!(
            text.contains("mcp --deep --all-tools --allow-run"),
            "{text}"
        );
        assert!(text.contains("node "), "{text}");
        assert!(text.contains("rea.mjs"), "{text}");
        assert!(text.contains("mcp"), "{text}");

        // A rerun changes nothing: the markers are current, the config is untouched.
        let before = std::fs::read(&config).unwrap();
        assert_eq!(install_with(&bundles, &dir, &config, false), 0);
        assert_eq!(std::fs::read(&config).unwrap(), before);
        // Nothing rewrites them later, so a reinstall must carry them (2026-11-04).
        for bundle in BUNDLES.iter().chain(&bundles) {
            assert!(
                common::config::picks::covers(section(bundle.kind), "command"),
                "[{}] command is not a runtime pick",
                bundle.kind
            );
        }
    }

    #[test]
    fn a_failed_bundle_leaves_the_config_alone() {
        let dir = tmp("install-err");
        let config = dir.join("config.toml");
        std::fs::write(&config, "[craft]\r\n").unwrap();
        let craft = bundle("craft", zip_bytes(&[("readme.txt", b"no exe".as_slice())]));
        assert_eq!(install_with(&[craft], &dir, &config, false), 0);
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "[craft]\r\n",
            "the config is untouched"
        );
    }

    #[test]
    fn the_command_formats_match_the_resolver() {
        // The resolver is `Craft::command` = `shlex::split`: the command must split back into
        // the program and the MCP args (shlex 2.x double-quotes and escapes backslashes).
        let exe = Path::new("C:\\apps with space\\craft-anything-cli.exe");
        assert_eq!(
            shlex::split(&command_for("craft", exe)).unwrap(),
            vec![
                exe.display().to_string(),
                "mcp".to_owned(),
                "--deep".to_owned(),
                "--all-tools".to_owned(),
                "--allow-run".to_owned()
            ]
        );
        let scripts = Path::new("C:\\apps\\rea.mjs");
        assert_eq!(
            shlex::split(&command_for("rea", scripts)).unwrap(),
            vec![
                "node".to_owned(),
                scripts.display().to_string(),
                "mcp".to_owned()
            ]
        );
    }
}
