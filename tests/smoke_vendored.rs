//! Live smoke: the tools embedded at build time (docs/craft.md#vendored-tools). Runs
//! `saengharness vendor extract` for real with the bundles the exe carries: craft-anything lands
//! under `<data>\vendor\craft-anything`, rea-agents under `<data>\vendor\rea`, both config
//! commands point there, a rerun changes nothing, `--force` re-extracts and drops a stale file,
//! and `--force` while the craft CLI runs keeps the old copy (in use). REA still needs
//! `node` on PATH at runtime; the build needs it too (npm), so both bundles are expected here.
//! Then the 2026-11-04 case (`craft: server failed error=program not found on PATH:
//! craft-anything-cli`): the config back on the shipped PATH form (what a reinstall seeded), the
//! extraction a no-op (VERSION current), and the real craft gateway still lists, describes and
//! calls real tools from the extracted copy.
//! Needs Windows (the tools are Windows builds). Run:
//! `cargo test --test all smoke_vendored:: -- --ignored --nocapture`

use bot::craft::{self, Config, Gateway, Provider};
use serde_json::{Map, json};

use std::path::{Path, PathBuf};
use std::process::Command;

fn dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("smoke vendored {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn run(config: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(config)
        .args(args)
        .output()
        .expect("run saengharness vendor extract");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- vendor extract: {}\n{text}", out.status);
    (out.status.code(), text)
}

#[test]
#[ignore]
fn the_embedded_tools_extract_and_point_the_config_at_themselves() {
    let dir = dir();
    let config = dir.join("config.toml");
    let dir_text = dir.display().to_string();

    let (code, text) = run(&config, &["vendor", "extract", "--data-dir", &dir_text]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("4 bundle(s)"), "{text}");

    // The build kept its downloads outside target\ (saengharness-clean.cmd keeps them).
    let cache = Path::new(&std::env::var("LOCALAPPDATA").expect("LOCALAPPDATA"))
        .join("Saengharness")
        .join("vendored-cache");
    let cached: Vec<String> = std::fs::read_dir(&cache)
        .expect("the build filled the LOCALAPPDATA cache")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        cached.iter().any(|n| n == "craft-patched") && cached.iter().any(|n| n.starts_with("rea-")),
        "{cached:?}"
    );

    // The craft CLI is a real exe that answers --version.
    let exe = dir
        .join("vendor")
        .join("craft-anything")
        .join("craft-anything-cli.exe");
    assert!(exe.is_file(), "{text}");
    let out = Command::new(&exe)
        .arg("--version")
        .output()
        .expect("run the cli");
    // Owner 2026-11-17: the CLI is the one `cargo xtask craft-build` built from
    // `vendors/craft-anything-patched`; its VERSION marker (`<crate>+<sha8>`) names the build.
    let craft = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let marker = std::fs::read_to_string(dir.join("vendor").join("craft-anything").join("VERSION"))
        .expect("craft VERSION marker");
    let (crate_version, sha8) = marker.trim().split_once('+').expect("<crate>+<sha8>");
    assert_eq!(craft, format!("craft-anything-cli {crate_version}"));
    let built = std::fs::read(&exe).unwrap();
    assert_eq!(
        bot::vendored_build::craft_version(crate_version, &built),
        format!("{crate_version}+{sha8}"),
        "the extracted CLI is not the bytes the marker names"
    );

    // cua-driver (computer use, owner 2026-11-10) lands whole and answers --version.
    let cua = dir.join("vendor").join("cua-driver").join("cua-driver.exe");
    assert!(cua.is_file(), "{text}");
    assert!(
        dir.join("vendor")
            .join("cua-driver")
            .join("cua_driver_sdk.dll")
            .is_file()
    );
    let out = Command::new(&cua)
        .arg("--version")
        .output()
        .expect("run cua-driver");
    let cua_version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(
        cua_version,
        format!("cua-driver {}", bot::vendored_build::PINNED_CUA.0),
        "the extracted driver is not the pinned release"
    );

    // REA lands as a Node package (node on PATH runs it; its own --version prints a number).
    let scripts = dir
        .join("vendor")
        .join("rea")
        .join("node_modules")
        .join("rea-agents")
        .join("scripts")
        .join("rea.mjs");
    assert!(scripts.is_file(), "{text}");
    let out = Command::new("node")
        .arg(&scripts)
        .arg("--version")
        .output()
        .expect("run rea");
    let rea = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(
        out.status.success() && rea.chars().next().is_some_and(|c| c.is_ascii_digit()),
        "{rea}"
    );

    // Both config commands point at the extracted copies (absolute paths).
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("craft-anything-cli.exe"), "{text}");
    assert!(text.contains("mcp --deep --all-tools"), "{text}");
    assert!(text.contains("node "), "{text}");
    assert!(text.contains("rea.mjs"), "{text}");
    assert!(text.contains("mcp"), "{text}");

    // A rerun is a no-op; --force extracts again.
    let before = std::fs::read(&config).unwrap();
    let (code, text) = run(&config, &["vendor", "extract", "--data-dir", &dir_text]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("0 bundle(s)"), "{text}");
    assert_eq!(
        std::fs::read(&config).unwrap(),
        before,
        "the config is untouched"
    );
    let stale = dir
        .join("vendor")
        .join("rea")
        .join("node_modules")
        .join("stale.js");
    std::fs::write(&stale, b"left by an older version").unwrap();
    let (code, text) = run(
        &config,
        &["vendor", "extract", "--data-dir", &dir_text, "--force"],
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("4 bundle(s)"), "{text}");
    assert!(
        !stale.exists(),
        "a re-extraction drops files the bundle lacks"
    );
    assert_eq!(
        std::fs::read(&config).unwrap(),
        before,
        "same values, same file"
    );

    // The craft CLI running (an MCP server waiting on stdin): Windows still renames its dir, so
    // the new copy goes live and the running one waits in `craft-anything.old`, removed by the
    // next extraction once it exited.
    let mut server = Command::new(&exe)
        .args(["mcp"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("start the craft mcp server");
    let (code, text) = run(
        &config,
        &["vendor", "extract", "--data-dir", &dir_text, "--force"],
    );
    let _ = server.kill();
    let _ = server.wait();
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("4 bundle(s)"), "{text}");
    assert!(exe.is_file(), "the new copy is live");
    let old = dir.join("vendor").join("craft-anything.old");
    let (code, text) = run(
        &config,
        &["vendor", "extract", "--data-dir", &dir_text, "--force"],
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(!old.exists(), "the exited copy is cleaned up");

    // A reinstall seeds the PATH form back; the markers are current, so nothing rewrites it.
    std::fs::write(
        &config,
        "[craft]\r\ncommand = \"craft-anything-cli mcp --deep --all-tools\"\r\n",
    )
    .unwrap();
    let (code, text) = run(&config, &["vendor", "extract", "--data-dir", &dir_text]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("0 bundle(s)"), "{text}");
    let data_dir = dir_text.clone();
    let settings = common::config::load(&config, move |k| {
        (k == common::paths::DATA_DIR_KEY.name).then(|| data_dir.clone())
    })
    .unwrap();
    let server = Config::from_settings(&settings)
        .command(Provider::Craft)
        .cloned()
        .expect("craft command");
    assert_eq!(
        server.command,
        exe.display().to_string(),
        "healed to the copy"
    );
    let mut gw = Gateway::spawning(&server, Some(dir.join(craft::CATALOG_NAME)));
    let found = gw.find("target open", 5).unwrap();
    assert!(
        found.lines().any(|l| l.starts_with("core_target_open")),
        "{found}"
    );
    let (schema, err) = gw.schema("core_target_open").unwrap();
    assert!(!err && schema.contains("path"), "{schema}");
    let target = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut args = Map::new();
    args.insert("name".into(), json!("core_target_open"));
    args.insert(
        "args".into(),
        json!({"path": format!(r"{target}\System32\where.exe")}),
    );
    let (text, err) = gw.run_tool("craft_call", &args);
    println!(
        "craft_call from the healed command (error={err}): {}",
        &text[..text.len().min(200)]
    );
    assert!(!err && text.contains("\"kind\":\"pe\""), "{text}");

    // 2026-11-16: the smoke left its ~300 MB dir in %TEMP% every run. The craft server holds its
    // exe until the gateway drops; Windows frees the file a moment after the kill.
    drop(gw);
    let mut gone = Err(std::io::Error::other("not tried"));
    for _ in 0..20 {
        gone = std::fs::remove_dir_all(&dir);
        if gone.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(gone.is_ok() && !dir.exists(), "{}: {gone:?}", dir.display());
}
