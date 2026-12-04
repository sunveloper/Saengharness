//! Live smoke (S11.179, owner 2026-11-17): `cargo xtask craft-build` for real on
//! `vendors/craft-anything-patched` (docs/craft.md#vendored-tools) into a temp `--cache`:
//! the CLI lands as `craft-patched\craft-anything-cli.exe` + `VERSION` = `<crate>+<sha8>`, the
//! xtask's VERSION line equals `bot::vendored_build::craft_version` on the same bytes (the two
//! copies of that formula cannot drift), the exe's `--version` names the crate version, a rerun
//! with the source unchanged (a gitignored file added too) runs no cargo (`source unchanged`), and the real craft gateway lists and calls a tool from the built
//! exe. The first run may take ~7 min (a cold vendor build; the shared target dir keeps it warm).
//! The xtask unit tests reach the same build through `build_spec(&CRAFT, ..)` (their test-only
//! `build_into`); this smoke runs it through the real `craft-build` task.
//! Run: `cargo test --test all smoke_craft_build:: -- --ignored --nocapture`

use bot::craft::{self, Craft, Gateway};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn xtask(args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(root().join("xtask").join("Cargo.toml"))
        .arg("--")
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- xtask {}: {}\n{text}", args.join(" "), out.status);
    (out.status.code(), text)
}

fn tmp() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("smoke craft build {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[cfg(windows)]
#[test]
#[ignore = "live: builds the vendored craft CLI for real (cold ~7 min); run with --ignored"]
fn craft_build_lands_the_vendored_cli_and_the_gateway_runs_it() {
    let cache = tmp();
    let cache_text = cache.to_str().unwrap();
    let (code, text) = xtask(&["craft-build", "--cache", cache_text]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("craft-build ok: "), "{text}");

    let built = cache.join("craft-patched");
    let exe = built.join("craft-anything-cli.exe");
    assert!(exe.is_file(), "{text}");
    let version = std::fs::read_to_string(built.join("VERSION")).unwrap();
    let (crate_version, sha8) = version.trim().split_once('+').expect("<crate>+<sha8>");
    assert_eq!(sha8.len(), 8, "{version}");
    let bytes = std::fs::read(&exe).unwrap();
    assert_eq!(
        bot::vendored_build::craft_version(crate_version, &bytes),
        version.trim(),
        "xtask and the bot build disagree on the VERSION formula"
    );
    let out = Command::new(&exe).arg("--version").output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("craft-anything-cli {crate_version}")
    );

    // A rerun with the source unchanged runs no cargo at all (owner 2026-11-17), even with a
    // gitignored file added to the vendor tree (a worktree's `.cargo/config.toml` rebuilt craft
    // on the first install from a fresh checkout, 2026-11-17).
    let ignored = root()
        .join("vendors")
        .join("craft-anything-patched")
        .join(".cargo");
    let made = !ignored.exists();
    std::fs::create_dir_all(&ignored).unwrap();
    let ignored_file = ignored.join("config.toml");
    let had_file = ignored_file.exists();
    if !had_file {
        std::fs::write(
            &ignored_file,
            "# smoke_craft_build: gitignored, must not count\n",
        )
        .unwrap();
    }
    let began = std::time::Instant::now();
    let (code, again) = xtask(&["craft-build", "--cache", cache_text]);
    if !had_file {
        std::fs::remove_file(&ignored_file).unwrap();
    }
    if made {
        std::fs::remove_dir(&ignored).unwrap();
    }
    assert_eq!(code, Some(0), "{again}");
    assert!(
        again.contains(&format!(
            "craft-build ok: source unchanged {}",
            version.trim()
        )),
        "{again}"
    );
    assert!(!again.contains("building"), "{again}");
    println!("--- rerun: {:?}", began.elapsed());

    // The real gateway on the built exe (the shipped argv, `vendored::command_for` shape): the
    // catalog loads and a tool is described.
    let command = bot::vendored::command_for("craft", &exe);
    let mut words = shlex::split(&command).expect("shipped command parses");
    let server = Craft {
        command: words.remove(0),
        args: words,
    };
    let mut gateway = Gateway::spawning(&server, Some(cache.join(craft::CATALOG_NAME)));
    let hits = gateway.find("target open", 5).unwrap();
    println!("--- craft_find: {hits}");
    assert!(
        hits.lines().any(|l| l.starts_with("core_target_open")),
        "{hits}"
    );
    let (schema, err) = gateway.schema("core_target_open").unwrap();
    assert!(!err && schema.contains("path"), "{schema}");
    drop(gateway);
    for _ in 0..20 {
        if std::fs::remove_dir_all(&cache).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(!cache.exists(), "{} left behind", cache.display());
}
