//! Live smoke: rust-anything (owner 2026-11-18, docs/rust-anything.md). The real built exe's
//! `saengharness vendor extract` lands the embedded `rust-anything.exe` under
//! `<data>\vendor\rust-anything` and points `[rust_anything] command` at it; then the real
//! `bot::rust_anything` gateway over that copy (spawned through `rust-anything mcp`) finds the
//! `gate` tool, describes `analyze`, and runs it on a small Python repo written here (no network,
//! no cargo run). The harness adapter's tool set is checked in `harness_builtins` unit tests.
//! Needs Windows (the tool is a Windows build). Run:
//! `cargo test --test all smoke_rust_anything:: -- --ignored --nocapture`

use bot::roblox::Target;
use bot::rust_anything;
use serde_json::{Map, Value, json};

use std::path::PathBuf;
use std::process::Command;

fn args(v: Value) -> Map<String, Value> {
    v.as_object().expect("object").clone()
}

#[test]
#[ignore]
fn the_embedded_cli_extracts_and_its_gateway_analyzes_a_real_repo() {
    let began = std::time::Instant::now();
    let dir: PathBuf =
        std::env::temp_dir().join(format!("smoke rust anything {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = dir.join("config.toml");
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&config)
        .args(["vendor", "extract", "--data-dir"])
        .arg(&dir)
        .output()
        .expect("run saengharness vendor extract");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- vendor extract: {}\n{text}", out.status);
    assert!(out.status.success(), "{text}");
    let exe = dir
        .join("vendor")
        .join("rust-anything")
        .join("rust-anything.exe");
    assert!(exe.is_file(), "{} missing\n{text}", exe.display());
    let version = Command::new(&exe).arg("--version").output().unwrap();
    let version = String::from_utf8_lossy(&version.stdout).trim().to_owned();
    println!("--- {version}");
    assert!(version.starts_with("rust-anything 5."), "{version}");

    // The config now names the copy; argv() reads it back and turn_env carries it.
    let settings = common::config::load(&config, |_| None).expect("config");
    let argv = rust_anything::argv(&settings).expect("command written");
    assert_eq!(argv, [exe.display().to_string(), "mcp".to_owned()]);
    let env: std::collections::HashMap<String, String> = rust_anything::turn_env(&settings, &dir)
        .into_iter()
        .collect();
    let mut gw = rust_anything::from_env(&|k| env.get(k).cloned()).expect("gateway");

    let found = rust_anything::run(&mut gw, &Target::Find, args(json!({"query": "gate port"})));
    println!("--- rust__find gate port\n{}", found.text);
    assert!(!found.is_error, "{}", found.text);
    assert!(
        found.text.lines().any(|l| l.starts_with("gate — ")),
        "{}",
        found.text
    );
    let all = rust_anything::run(
        &mut gw,
        &Target::Find,
        args(json!({"query": "", "limit": 50})),
    );
    let count = all.text.lines().count();
    println!("--- catalog: {count} tools");
    assert!(count >= 22, "{}", all.text);
    assert!(dir.join(rust_anything::CATALOG_NAME).is_file());

    let schema = rust_anything::run(&mut gw, &Target::Schema, args(json!({"name": "analyze"})));
    println!("--- rust__schema analyze\n{}", schema.text);
    assert!(schema.text.contains("\"root\""), "{}", schema.text);

    let repo = dir.join("pyrepo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        repo.join("slug.py"),
        "import re\n\ndef slugify(text):\n    text = text.lower().strip()\n    return re.sub(r'[^a-z0-9]+', '-', text).strip('-')\n\n\ndef count_words(text):\n    total = 0\n    for word in text.split():\n        total += 1\n    return total\n",
    )
    .unwrap();
    let analyzed = rust_anything::run(
        &mut gw,
        &Target::Call,
        args(json!({"name": "analyze", "args": {"root": repo.display().to_string()}})),
    );
    println!(
        "--- rust__call analyze ({} bytes)\n{}",
        analyzed.text.len(),
        analyzed.text.chars().take(1500).collect::<String>()
    );
    assert!(!analyzed.is_error, "{}", analyzed.text);
    // The report ranks units by file: the one unit, its pyo3 bridge, its 2 exports.
    let report: Value = serde_json::from_str(&analyzed.text).expect("analyze answers JSON");
    assert_eq!(
        report["start_here"],
        json!(["slug.py"]),
        "{}",
        analyzed.text
    );
    assert_eq!(report["units"][0]["bridge"], "pyo3");
    assert_eq!(report["units"][0]["exports"], 2);

    let unknown = rust_anything::run(&mut gw, &Target::Call, args(json!({"name": "nope"})));
    assert!(unknown.is_error);
    assert!(
        unknown.text.starts_with("unknown rust tool"),
        "{}",
        unknown.text
    );

    drop(gw);
    for _ in 0..20 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(!dir.exists(), "{} left behind", dir.display());
    println!("--- {:.2} s", began.elapsed().as_secs_f64());
}
