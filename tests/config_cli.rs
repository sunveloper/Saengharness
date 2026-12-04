//! `saengharness config migrate` end to end: the built binary on files in a tempdir.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const OLD: &str = "# kept\n[harness]\nport = 1\n";
const NEW: &str = "# kept\n[anvil]\nport = 1\n";

fn saengharness(args: &[&str], config_env: Option<&Path>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    cmd.args(args).env_remove("SAENGHARNESS_CONFIG");
    if let Some(path) = config_env {
        cmd.env("SAENGHARNESS_CONFIG", path);
    }
    cmd.output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn migrate_renames_after_a_backup_and_ignores_a_local_file() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let local = dir.path().join("config.local.toml");
    let local_text = "HARNESS_URL = \"http://fake\"\n";
    fs::write(&cfg, OLD).unwrap();
    fs::write(&local, local_text).unwrap();
    let cfg_arg = cfg.to_str().unwrap();

    let out = saengharness(&["--config", cfg_arg, "config", "migrate"], None);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        stdout(&out),
        format!("{}: [harness] -> [anvil]\n", cfg.display())
    );
    assert_eq!(fs::read_to_string(&cfg).unwrap(), NEW);
    assert_eq!(fs::read_to_string(&local).unwrap(), local_text);
    let backups: Vec<String> = names(dir.path())
        .into_iter()
        .filter(|name| name.contains(".bak-"))
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join(&backups[0])).unwrap(),
        OLD
    );

    // The global flag also works after the subcommand.
    let again = saengharness(&["config", "migrate", "--config", cfg_arg], None);
    assert!(again.status.success(), "{again:?}");
    assert_eq!(stdout(&again), "nothing to migrate\n");
}

#[test]
fn dry_run_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, OLD).unwrap();

    let out = saengharness(&["config", "migrate", "--dry-run"], Some(&cfg));
    assert!(out.status.success(), "{out:?}");
    let c = cfg.display();
    assert_eq!(
        stdout(&out),
        format!("{c}: [harness] -> [anvil]\ndry run — nothing written\n")
    );
    assert_eq!(fs::read_to_string(&cfg).unwrap(), OLD);
    assert_eq!(names(dir.path()), ["config.toml"]);
}

#[test]
fn the_flag_beats_the_env_and_a_new_file_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, NEW).unwrap();
    let missing = dir.path().join("missing.toml");

    let out = saengharness(
        &["--config", cfg.to_str().unwrap(), "config", "migrate"],
        Some(&missing),
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(stdout(&out), "nothing to migrate\n");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), NEW);
    assert_eq!(names(dir.path()), ["config.toml"]);
}

#[test]
fn a_missing_config_fails_with_one_line() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");

    let out = saengharness(&["config", "migrate"], Some(&cfg));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(stdout(&out), "");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    assert!(
        lines[0].starts_with(&format!("error: {}: ", cfg.display())),
        "{stderr}"
    );
}
