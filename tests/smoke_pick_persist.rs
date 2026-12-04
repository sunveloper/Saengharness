//! Live smoke S11.104 (docs/smoke-checks.md, owner 2026-11-01 "after restart everything starts
//! over"): every pick the dashboard writes, through the real stores, on real files in a temp data
//! dir + a temp installed `config.toml` seeded from the real `config.example.toml`; then a
//! reinstall (the real `common::config::picks::carry` `xtask install` runs on a seed, over the
//! real repo example as the new text), the real startup repair, and a fresh boot of every store
//! (new `Profiles`, `SessionStore` on a reopened db, `ProfileStore`, agy `DbStore`). Read back
//! through the resolvers the dashboard renders: main backend, harness default profile + effort,
//! claude model + effort, agy model + effort (the sub-agent pick is retired, owner 2026-11-28:
//! the orchestrator's models card picks per role, docs/designs/sub-agent-model-selection.md).
//! Control: the same seed without the carry loses the harness picks (the bug). No Discord, no
//! install, no CLI.
//! 2026-11-04 (`craft: server failed error=program not found on PATH: craft-anything-cli`): the
//! first boot's real `vendored::install` (the exe's embedded bundles) points `[craft]` / `[rea]
//! command` at the copies it extracted; the reinstall seed keeps both, and a second install
//! (VERSION current) writes nothing, so only the carry holds them.
//! Run: `cargo test --test all smoke_pick_persist:: -- --ignored --nocapture`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use bot::agy::profile::DbStore;
use bot::claude::profile::{BootDefaults, ProfileStore, account_key};
use bot::model_resolve::ModelStore;
use bot::profiles::Profiles;
use bot::session::{SessionStore, sessions_dir};
use common::config::{picks, repair};

use crate::models_fake::FakeAccounts;

const MAIN: u64 = 1_000_000_000_000_000_001;

fn db(data: &Path) -> rusqlite::Connection {
    common::store::open(&data.join("saengharness.db"), &[bot::MIGRATIONS]).expect("open db")
}

/// `(backend, default profile, its effort, claude effort, claude model, agy effort, agy model)`
/// as a fresh boot of every store resolves them.
fn boot(cfg: &Path, data: &Path, accounts: &Arc<FakeAccounts>) -> [String; 7] {
    let sessions = SessionStore::new(data, "claude", db(data));
    let profiles = Profiles::new(cfg, "");
    let (_, main) = profiles.for_thread(None).expect("main profile");
    let claude = ProfileStore::new(
        &sessions_dir(data),
        BootDefaults {
            model: "opus".into(),
            effort: "medium".into(),
        },
        accounts.clone(),
    );
    let agy = DbStore::new(db(data));
    let agy_model = agy.model().unwrap_or_default();
    let claude_model = claude.get_claude_model(None);
    [
        sessions.get_backend(MAIN).to_owned(),
        main.profile.name,
        main.profile.effort.unwrap_or_default(),
        claude.get_claude_effort(Some(&claude_model), None),
        claude_model,
        agy.effort(&agy_model).unwrap_or_default(),
        agy_model,
    ]
}

#[test]
#[ignore = "live: real stores on real files, real repair; run with --ignored"]
fn every_pick_survives_a_reinstall_and_a_fresh_boot() {
    let started = std::time::Instant::now();
    let example =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml"))
            .expect("repo config.example.toml");
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    fs::create_dir_all(sessions_dir(&data)).unwrap();
    fs::write(&cfg, &example).unwrap();
    let home = dir.path().join(".claude").display().to_string();
    let accounts = Arc::new(FakeAccounts {
        effective: home.clone(),
        plans: Mutex::new(HashMap::from([(account_key(&home), "max".to_owned())])),
        ..Default::default()
    });

    // The dashboard's writes, through the real stores.
    let profiles = Profiles::new(&cfg, "");
    profiles.set_default(Some("cc")).expect("🧮 main");
    profiles.set_effort("cc", Some("high")).expect("⚡ main");
    profiles
        .set_default(Some("cc_fable"))
        .expect("🧮 main again");
    let sessions = SessionStore::new(&data, "claude", db(&data));
    assert!(sessions.set_backend(MAIN, "anvil"));
    drop(sessions);
    let claude = ProfileStore::new(
        &sessions_dir(&data),
        BootDefaults {
            model: "opus".into(),
            effort: "medium".into(),
        },
        accounts.clone(),
    );
    claude
        .set_claude_model("sonnet", None)
        .expect("claude model");
    claude
        .set_claude_effort("high", Some("sonnet"), None)
        .expect("claude effort");
    DbStore::new(db(&data))
        .set(Some("gemini-3.8-flash"), Some("high"))
        .expect("agy");
    // First boot: the embedded tools land and the config names their copies.
    let commands = |cfg: &Path| {
        let settings = common::config::load(cfg, |_| None).unwrap();
        [bot::craft::CRAFT_KEY, bot::craft::REA_KEY].map(|key| settings.str(key))
    };
    let shipped = commands(&cfg);
    let landed = bot::vendored::install(&data, &cfg);
    let vendored = commands(&cfg);
    println!("vendored: {landed} bundle(s), commands {vendored:?}");
    assert_eq!(
        landed,
        bot::vendored::BUNDLES.len(),
        "both bundles embedded"
    );
    // The command quotes the copy's path, which doubles each backslash.
    let root = bot::vendored::vendor_root(&data)
        .display()
        .to_string()
        .replace('\\', "\\\\");
    for (shipped, vendored) in shipped.iter().zip(&vendored) {
        assert_ne!(shipped, vendored, "install re-points the shipped form");
        assert!(
            vendored.contains(&root),
            "{vendored} names a copy in {root}"
        );
    }
    let want = [
        "anvil",
        "cc_fable",
        "",
        "high",
        "sonnet",
        "high",
        "gemini-3.8-flash",
    ]
    .map(String::from);
    assert_eq!(boot(&cfg, &data, &accounts), want, "a plain restart");

    // Reinstall: the seed from the repo copy (empty picks), with the carry install runs.
    let installed = fs::read_to_string(&cfg).unwrap();
    let (seeded, report) = picks::carry(&installed, &example).expect("carry");
    println!("carried: {:?}", report.carried);
    fs::write(&cfg, seeded).unwrap();
    repair::repair(&cfg, &repair::embedded(), "smoke").expect("startup repair");
    let after = boot(&cfg, &data, &accounts);
    println!("after reinstall + boot: {after:?}");
    assert_eq!(after, want, "a reinstall + boot");
    assert_eq!(bot::vendored::install(&data, &cfg), 0, "markers current");
    assert_eq!(commands(&cfg), vendored, "the vendored commands survive");
    let effort_cc = common::config::profiles::read(&cfg)
        .unwrap()
        .profiles
        .into_iter()
        .find(|p| p.name == "cc")
        .and_then(|p| p.effort);
    assert_eq!(
        effort_cc.as_deref(),
        Some("high"),
        "the unpicked profile's effort too"
    );

    // Control: the seed without the carry (install before 2026-11-01) loses them.
    fs::write(&cfg, &example).unwrap();
    let lost = boot(&cfg, &data, &accounts);
    assert_ne!(lost[1], "cc_fable", "the old seed reset the main profile");
    assert_eq!(
        commands(&cfg),
        shipped,
        "the old seed reset the craft tools"
    );
    println!("control (no carry): {lost:?}");
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
