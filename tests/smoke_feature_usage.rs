//! Live smoke (docs/smoke-checks.md, docs/feature-usage.md):
//! `global_hits_reach_diag_usage`: the process-global counter (`feature_usage::install` +
//! `hit`, the path the bot uses) writes into a real temp `saengharness.db`, then the built
//! `saengharness diag usage --days 30` reads it back: hit names least used first, known names
//! with no hit under "never used". Installs the global, so run it alone with `--exact`.
//! Run: `cargo test --test all -- --ignored --exact smoke_feature_usage::global_hits_reach_diag_usage`.

use std::fs;
use std::process::Command;

use bot::feature_usage::{self as fu, FeatureUsage};

#[test]
#[ignore = "live: process-global counter + the built binary; run alone with --ignored --exact"]
fn global_hits_reach_diag_usage() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "[saengharness]\ndata_dir = 'data'\n").unwrap();
    fs::create_dir_all(dir.path().join("data")).unwrap();
    let db = dir.path().join("data").join("saengharness.db");
    fu::install(FeatureUsage::new(
        common::store::open(&db, &[bot::MIGRATIONS]).unwrap(),
    ));
    fu::hit("backend:claude");
    fu::hit("backend:claude");
    if let Some(name) = fu::click_name("saengharness:main_dashboard:model") {
        fu::hit(&name);
    }
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .args(["diag", "usage", "--days", "30"])
        .env_remove("SAENGHARNESS_CONFIG")
        .env_remove("SAENGHARNESS_DATA_DIR")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    println!("{stdout}{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{out:?}");
    let click = stdout.find("click:main_dashboard:model").expect(&stdout);
    let claude = stdout.find("backend:claude").expect(&stdout);
    assert!(click < claude, "{stdout}");
    let never = stdout.find("never used in 30 days").expect(&stdout);
    assert!(stdout[never..].contains("cmd:!kanban"), "{stdout}");
    assert!(!stdout[never..].contains("backend:claude"), "{stdout}");
}
