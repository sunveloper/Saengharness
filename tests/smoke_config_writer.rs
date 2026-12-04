//! Live smoke (M10.2): `config::write` adds a provider and two profiles, removes one, then a real
//! boot of the built `saengharness` on that file keeps them as written and `config::profiles` reads
//! them back. The bot stops at the empty token (never a Discord login).
//! Run: `cargo test --test all smoke_config_writer:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::fs;
use std::process::Command;

use common::config::{profiles, write};

/// The only inherited env: the host process may name the main channel.
const KEEP: [&str; 4] = ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

#[test]
#[ignore = "live: real boot of the built exe; run with --ignored"]
fn written_profiles_survive_a_real_boot() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    fs::write(
        &cfg,
        format!("[saengharness]\ndata_dir = '{}'\n", data.display()),
    )
    .unwrap();
    write::set(&cfg, Some("provider_box"), "base_url", "http://127.0.0.1:9").unwrap();
    for (name, model) in [("a", "m-a"), ("b", "m-b")] {
        let section = format!("profile_{name}");
        write::set(&cfg, Some(&section), "provider", "box").unwrap();
        write::set(&cfg, Some(&section), "model", model).unwrap();
    }
    write::set(&cfg, Some("profile_b"), "context_tokens", 131072).unwrap();
    assert!(write::remove_section(&cfg, "profile_a").unwrap());

    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            KEEP.contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        }))
        .env("DISCORD_BOT_TOKEN", "")
        // Default on: never register this test exe as the logon task.
        .env("SAENGHARNESS_AUTOSTART", "false")
        .env("DISCORD_CHANNEL_ID", "")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let log = fs::read_to_string(data.join("logs").join("saengharness.log")).unwrap();
    assert!(
        log.contains("[INFO] config: "),
        "boot never reached the config step"
    );

    // Repair copied embedded keys (secrets) into the temp config: never print it.
    let catalog = profiles::read(&cfg).unwrap();
    // Repair also adds the example's default pairs (docs/config.md); only ours are checked.
    let profile = |name: &str| catalog.profiles.iter().find(|p| p.name == name);
    let b = profile("b").expect("profile b lost");
    assert_eq!((b.model.as_str(), b.context_tokens), ("m-b", Some(131072)));
    assert!(profile("a").is_none(), "removed profile a came back");
    let provider = catalog.providers.iter().find(|p| p.name == "box");
    assert_eq!(
        provider.map(|p| p.base_url.as_str()),
        Some("http://127.0.0.1:9")
    );
}

#[test]
#[ignore = "live: real files, real backups on disk; run with --ignored"]
fn set_all_apply_and_failed_edits_on_a_real_file() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let old = "[provider_p]\nbase_url = \"http://p\" # url\n";
    fs::write(&cfg, old).unwrap();
    let backups = || {
        fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with("config.toml.bak-")
            })
            .count()
    };

    // set_all: a provider edit and a new profile land in one write and one backup.
    let entries: [(&str, &str, write::Value); 3] = [
        ("provider_p", "base_url", "http://q".into()),
        ("profile_a", "provider", "p".into()),
        ("profile_a", "model", "m".into()),
    ];
    assert!(write::set_all(&cfg, &entries).unwrap());
    assert!(!write::set_all(&cfg, &entries).unwrap());
    assert_eq!(backups(), 1);
    let written = fs::read_to_string(&cfg).unwrap();
    assert_eq!(
        written,
        "[provider_p]\nbase_url = \"http://q\" # url\n\n[profile_a]\nprovider = \"p\"\nmodel = \"m\"\n"
    );

    // apply: an Unset of an absent key is a no-op; a Drop the profile reader rejects writes nothing.
    let noop = [write::Change::Unset(
        "profile_a".into(),
        "context_tokens".into(),
    )];
    assert!(!write::apply(&cfg, &noop).unwrap());
    let err = write::apply(&cfg, &[write::Change::Drop("provider_p".into())]).unwrap_err();
    assert!(err.to_string().contains("provider = \"p\""), "{err}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), written);

    // A missing file and a blocked swap are errors, and the file stays as it was.
    assert!(write::set(&dir.path().join("none.toml"), None, "K", 1).is_err());
    fs::create_dir(dir.path().join("config.toml.tmp")).unwrap();
    assert!(write::set(&cfg, Some("profile_a"), "model", "m2").is_err());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), written);
}

#[test]
#[ignore = "live: real files on disk; run with --ignored"]
fn profile_reader_reads_a_real_file_pins_hosts_windows_and_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(
        &cfg,
        "\u{feff}[anvil]\ndefault_profile = \" a \"\n\n\
         [provider_ds]\nbase_url = \"https://API.DeepSeek.com/v1\"\napi_key = \"sk-x\"\npeak = \"08:00-11:00\"\npeak_sun = \"\"\n\n\
         [profile_a]\nprovider = \"ds\"\nmodel = \"m\"\n",
    )
    .unwrap();
    let catalog = profiles::read(&cfg).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("a"));
    let hit = catalog.keyed(|_, host| host == profiles::DEEPSEEK_HOST);
    assert_eq!(hit.map(|p| p.name.as_str()), Some("ds"));
    let week = hit.unwrap().peak.clone().unwrap();
    assert_eq!(
        (week[0].clone(), week[6].clone()),
        (vec![(480, 660)], vec![])
    );
    assert!(!format!("{:?}", hit.unwrap()).contains("sk-x"));
    // A broken file and a missing file are errors naming the path.
    fs::write(&cfg, "[provider_a\n").unwrap();
    assert!(
        profiles::read(&cfg)
            .unwrap_err()
            .to_string()
            .contains("config.toml")
    );
    let missing = dir.path().join("none.toml");
    assert!(
        profiles::read(&missing)
            .unwrap_err()
            .to_string()
            .contains("none.toml")
    );
    // The embedded example's default pairs resolve.
    let defaults = profiles::defaults().unwrap();
    assert!(
        defaults
            .profiles
            .iter()
            .all(|p| defaults.providers.iter().any(|d| d.name == p.provider))
    );
    println!(
        "{} default profiles, {} providers",
        defaults.profiles.len(),
        defaults.providers.len()
    );
}
