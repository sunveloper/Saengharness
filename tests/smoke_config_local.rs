//! Live smoke (M10.1): a leftover `config.local.toml` is ignored at a real boot: never read,
//! merged or deleted. Runs the built `saengharness` with no subcommand on a temp dir; the bot stops
//! at the empty token (never a Discord login).
//! Run: `cargo test --test all smoke_config_local:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::fs;
use std::process::Command;

/// The only inherited env: the host process may name the main channel.
const KEEP: [&str; 4] = ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

#[test]
#[ignore = "live: real boot of the built exe; run with --ignored"]
fn boot_ignores_a_leftover_local_file() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let local = dir.path().join("config.local.toml");
    let data = dir.path().join("data");
    fs::write(
        &cfg,
        format!(
            "[saengharness]\ndata_dir = '{}'\n[memory]\nport = 1\n",
            data.display()
        ),
    )
    .unwrap();
    // Broken TOML: a boot that read it would stop with its line.
    let local_text = "[memory\nport = 2\n";
    fs::write(&local, local_text).unwrap();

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
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("config.local.toml"), "{stderr}");

    assert_eq!(fs::read_to_string(&local).unwrap(), local_text);
    // Repair copies embedded keys (secrets) into the temp config: never print it.
    let text = fs::read_to_string(&cfg).unwrap();
    let memory: Vec<&str> = text
        .lines()
        .skip_while(|l| *l != "[memory]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .collect();
    assert!(memory.contains(&"port = 1"), "memory port changed");
    let log = fs::read_to_string(data.join("logs").join("saengharness.log")).unwrap();
    assert!(!log.contains("config.local"), "log names the local file");
    assert!(
        log.contains("[INFO] config: "),
        "boot never reached the config step"
    );
}

/// Generated keys against a real `config.toml` on disk: the file value wins over the example
/// default, an absent key falls back to it, and `source` and `Display` name where and what.
#[test]
#[ignore = "live: reads a real config.toml from disk; run with --ignored"]
fn generated_keys_resolve_against_a_real_config_file() {
    use common::config::{self, Source, keys};

    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(
        &cfg,
        "[claude]
main_weekly_max_pct = 55
model = 'sonnet'
",
    )
    .unwrap();
    let settings = config::load(&cfg, |_: &str| None).unwrap();

    assert_eq!(settings.int(keys::CLAUDE_MAIN_WEEKLY_MAX_PCT, 0, 100), 55);
    assert_eq!(settings.str(keys::CLAUDE_MODEL), "sonnet");
    assert_eq!(
        settings.source(keys::CLAUDE_MAIN_WEEKLY_MAX_PCT),
        Source::Config(cfg.clone())
    );
    // Not in the file: the example default (100).
    assert_eq!(settings.int(keys::CLAUDE_MAIN_SESSION_MAX_PCT, 0, 100), 100);
    assert_eq!(
        settings.source(keys::CLAUDE_MAIN_SESSION_MAX_PCT),
        Source::Default
    );
    assert_eq!(
        keys::CLAUDE_MAIN_WEEKLY_MAX_PCT.to_string(),
        "CLAUDE_MAIN_WEEKLY_MAX_PCT"
    );
}

/// `[pricing_<name>]` overrides read from a real `config.toml` on disk: a missing file means no
/// overrides, a present one prices the model, a directory path is an Io error naming the path.
#[test]
#[ignore = "live: reads a real config.toml from disk; run with --ignored"]
fn pricing_overrides_are_read_from_a_real_config_file() {
    use common::config::{ConfigError, pricing};

    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    assert!(pricing::read(&cfg).unwrap().price("smoke-model").is_none());
    fs::write(
        &cfg,
        "[pricing_smoke]\nmodel = \"Smoke-Model\"\ninput = 2\noutput = 6.5\n",
    )
    .unwrap();
    let p = pricing::read(&cfg).unwrap().price("smoke-model").unwrap();
    assert_eq!((p.input, p.output), (2e-6, 6.5e-6));

    fs::write(&cfg, "[pricing_smoke]\nmodel = \n").unwrap();
    let err = pricing::read(&cfg).unwrap_err().to_string();
    assert!(err.contains("(at line 2"), "{err}");

    let err = pricing::read(dir.path()).unwrap_err();
    assert!(matches!(err, ConfigError::Io { .. }), "{err:?}");
}

/// The `Settings` surface on a real `config.toml` on disk: `config_file`, `file_values` (shadowed
/// entries included), `Debug` (no values), `Source` display, and a bad TOML / a directory path
/// failing `load` with the path named.
#[test]
#[ignore = "live: reads a real config.toml from disk; run with --ignored"]
fn settings_surface_resolves_against_a_real_config_file() {
    use common::config::{self, ConfigError, Source};

    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "SMOKE_COV_ONE = \"1\"\nSMOKE_COV_TWO = \"2\"\n").unwrap();
    let settings = config::load(&cfg, |key: &str| {
        (key == "SMOKE_COV_ONE").then(|| "env-wins".to_string())
    })
    .unwrap();

    assert_eq!(settings.config_file(), cfg);
    let mut values: Vec<(&str, &str)> = settings.file_values().collect();
    values.sort();
    assert_eq!(values, [("SMOKE_COV_ONE", "1"), ("SMOKE_COV_TWO", "2")]);
    let shown = format!("{settings:?}");
    assert!(
        shown.contains("config.toml") && !shown.contains("SMOKE_COV"),
        "{shown}"
    );
    assert_eq!(
        Source::Config(cfg.clone()).to_string(),
        cfg.display().to_string()
    );

    fs::write(&cfg, "[memory\nport = 2\n").unwrap();
    let err = config::load(&cfg, config::process_env()).unwrap_err();
    assert!(matches!(err, ConfigError::Invalid(_)), "{err:?}");
    assert!(err.to_string().contains("config.toml"), "{err}");
    let err = config::load(dir.path(), config::process_env()).unwrap_err();
    assert!(matches!(err, ConfigError::Io { .. }), "{err:?}");
}

/// `paths` on a real dir: a `--config` flag wins, `Paths::from_settings` reads `data_dir` from a
/// real `config.toml` and the state paths are creatable under it, and `free_bytes` probes the
/// real volume (Windows only; elsewhere it is Unsupported).
#[test]
#[ignore = "live: real config.toml, real dir, real volume probe; run with --ignored"]
fn paths_resolve_and_probe_a_real_data_dir() {
    use common::paths::{self, Paths};

    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "[saengharness]\ndata_dir = \"state\"\n").unwrap();
    assert_eq!(paths::config_file(Some(&cfg)).unwrap(), cfg);

    let settings = common::config::load(&cfg, |_: &str| None).unwrap();
    let p = Paths::from_settings(&cfg, &settings);
    assert_eq!(p.data_dir, dir.path().join("state"));
    fs::create_dir_all(&p.logs_dir).unwrap();
    fs::write(&p.lock, "pid").unwrap();
    assert!(p.logs_dir.is_dir() && p.lock.is_file());

    if cfg!(windows) {
        assert!(paths::free_bytes(&p.data_dir).unwrap() > 0);
        let err = paths::free_bytes(&p.data_dir.join("missing")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    } else {
        let err = paths::free_bytes(&p.data_dir).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    }
}
