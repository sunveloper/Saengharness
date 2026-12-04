//! Live smoke S11.137 (Anvil spec step 4, owner gate 2026-11-05; docs/config.md#deepseek-flash-id):
//! 1. `boot_moves_the_legacy_flash_id_in_the_file`: a real boot of the built `saengharness` on a temp
//!    config whose `[profile_deepseek]` and `[pricing_deepseekflash]` still say `deepseek-v4-flash`
//!    (a profile on another host too): the boot rewrites the DeepSeek ones to `deepseek-flash`, logs
//!    `profiles: deepseek flash id migrated`, keeps the other host's id, and repair adds
//!    `[profile_deepseek_pro]` (`deepseek-v4-pro`). The bot stops at the empty token (no Discord).
//! 2. `the_migration_on_a_copy_of_the_installed_config`: the same migration on a copy of the
//!    installed bot's `config.toml` (the live file is only read; values never printed).
//! 3. `pro_and_flash_answer_on_their_new_ids`: a real DeepSeek turn on each shipped profile
//!    (`--model deepseek-flash`, `--model deepseek-v4-pro` + `HARNESS_VISION=false`). Needs a
//!    DeepSeek key (`tests/dev_keys.rs`).
//! Run: `cargo test --test all smoke_deepseek_ids:: -- --ignored --nocapture`.

use std::fs;
use std::path::Path;
use std::process::Command;

use common::config::{self, profiles};

/// The only inherited env: the host process may name the main channel.
const KEEP: [&str; 4] = ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

fn models(cfg: &Path) -> Vec<(String, String)> {
    profiles::read(cfg)
        .unwrap()
        .profiles
        .into_iter()
        .map(|p| (p.name, p.model))
        .collect()
}

#[test]
#[ignore = "live: real boot of the built exe; run with --ignored"]
fn boot_moves_the_legacy_flash_id_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    fs::write(
        &cfg,
        format!(
            "[saengharness]\ndata_dir = '{}'\n\n\
             [provider_deepseek]\nbase_url = \"https://api.deepseek.com\"\napi_key = \"\"\n\n\
             [profile_deepseek]\nprovider = \"deepseek\"\nmodel = \"deepseek-v4-flash\"\n\n\
             [provider_or]\nbase_url = \"https://openrouter.ai/api/v1\"\n\n\
             [profile_or]\nprovider = \"or\"\nmodel = \"deepseek-v4-flash\"\n\n\
             [pricing_deepseekflash]\nmodel = \"deepseek-v4-flash\"\ninput = 0.15\noutput = 0.6\n",
            data.display()
        ),
    )
    .unwrap();
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            KEEP.contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        }))
        .env("DISCORD_BOT_TOKEN", "")
        .env("SAENGHARNESS_AUTOSTART", "false")
        .env("DISCORD_CHANNEL_ID", "")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .output()
        .unwrap();
    assert!(!out.status.success(), "exit {:?}", out.status);
    let log = fs::read_to_string(data.join("logs").join("saengharness.log")).unwrap();
    let line = log
        .lines()
        .find(|l| l.contains("profiles: deepseek flash id migrated"))
        .expect("boot never migrated the flash id");
    println!("{}", line.trim());
    let got = models(&cfg);
    println!("profiles after boot: {got:?} in {:?}", started.elapsed());
    let model_of = |name: &str| got.iter().find(|(n, _)| n == name).map(|(_, m)| m.as_str());
    assert_eq!(model_of("deepseek"), Some("deepseek-flash"));
    assert_eq!(model_of("deepseek_pro"), Some("deepseek-v4-pro"));
    assert_eq!(
        model_of("or"),
        Some("deepseek-v4-flash"),
        "other host keeps its id"
    );
    let row = config::file::load(&cfg)
        .unwrap()
        .into_iter()
        .find(|e| e.name == "PRICING_DEEPSEEKFLASH_MODEL")
        .map(|e| e.value);
    assert_eq!(
        row.as_deref(),
        Some("deepseek-flash"),
        "pricing row not moved"
    );
    let prices = config::pricing::read(&cfg).unwrap();
    assert_eq!(
        prices.price("deepseek-flash").map(|p| p.output),
        Some(0.6e-6)
    );
}

#[test]
#[ignore = "live: reads the installed bot config (copy); run with --ignored"]
fn the_migration_on_a_copy_of_the_installed_config() {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let live = Path::new(&local).join("Saengharness").join("config.toml");
    if !live.exists() {
        println!("S11.137 skipped: no {}", live.display());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("config.toml");
    fs::copy(&live, &copy).unwrap();
    let before = models(&copy);
    let moved = bot::profiles::migrate_flash_id(&copy).expect("migrate");
    let after = models(&copy);
    println!("S11.137 installed copy: moved {moved:?}");
    let changed: Vec<_> = before.iter().zip(&after).filter(|(a, b)| a != b).collect();
    println!("profile models changed: {changed:?}");
    assert!(
        after
            .iter()
            .all(|(n, m)| m != bot::profiles::FLASH_OLD_ID
                || !moved.contains(&format!("profile_{n}"))),
        "{after:?}"
    );
    assert!(
        bot::profiles::migrate_flash_id(&copy).unwrap().is_empty(),
        "second run moved more"
    );
}

#[test]
#[ignore = "live: real DeepSeek turns; run with --ignored"]
fn pro_and_flash_answer_on_their_new_ids() {
    let key = crate::dev_keys::deepseek_key();
    for (model, vision) in [("deepseek-flash", "true"), ("deepseek-v4-pro", "false")] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let started = std::time::Instant::now();
        let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args([
                "harness",
                "run",
                "--headless",
                "--session-id",
                "main",
                "--session-dir",
                &dir,
                "--cwd",
                &dir,
                "--model",
                model,
                "--prompt",
                "Reply with the single word PONG.",
            ])
            .envs(bot::harness::profile_env(
                bot::profiles::DEEPSEEK_BASE_URL,
                Some(&key),
                None,
            ))
            .env("HARNESS_VISION", vision)
            .env_remove("SAENGHARNESS_AGENT_DEPTH")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        println!(
            "{model}: exit {:?}, {:.1} s, reply {:?}",
            out.status.code(),
            started.elapsed().as_secs_f64(),
            stdout.trim().chars().take(80).collect::<String>()
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.to_uppercase().contains("PONG"), "{stdout}");
    }
}
