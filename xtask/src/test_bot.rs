//! `cargo xtask test-bot`: starts the test bot (architecture Open 37) from a scrubbed env, in the
//! foreground. Usage: cargo xtask test-bot [--dry-run]
//! Needs `.dev/config.toml` (the owner copies it), else the task stops: the bot's startup repair
//! would create one from the embedded `config.toml`. Its `DISCORD_CHANNEL_ID`
//! must be a channel id other than env `DISCORD_CHANNEL_ID`, the channel of the bot hosting this shell. The repo-root config is not compared: it names the bot's
//! own channel, the test channel until the real bot runs there (gate B). Builds the debug exe (`cargo build -p saengharness`;
//! a release exe asks for UAC), then runs `<target>/debug/saengharness --config <repo>/.dev/config.toml` with only the
//! [`KEEP`] variables plus `SAENGHARNESS_DATA_DIR=<repo>/.dev`, and waits for it.
//! `--dry-run` prints `would run: …` and the kept variable names (never values); it builds and
//! starts nothing. Exit: the bot's exit code; 2 on a usage or setup error.

use crate::util;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What a process, a shell and the backend CLIs need. Everything else goes, notably what the
/// the hosting bot exports into its children (`DISCORD_*`, API keys, its own settings): env beats
/// both config files.
pub const KEEP: &[&str] = &[
    "ALLUSERSPROFILE",
    "APPDATA",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMMONPROGRAMW6432",
    "COMPUTERNAME",
    "COMSPEC",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "LANG",
    "LOCALAPPDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATH",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "PUBLIC",
    "RUST_BACKTRACE",
    "SHELL",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USER",
    "USERNAME",
    "USERPROFILE",
    "WINDIR",
];

const DATA_DIR: &str = ".dev";
const DATA_DIR_VAR: &str = "SAENGHARNESS_DATA_DIR";
const CHANNEL_KEY: &str = "DISCORD_CHANNEL_ID";

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    let dry_run = match args {
        [] => false,
        [flag] if flag == "--dry-run" => true,
        _ => {
            return Err(format!(
                "unknown options {args:?}; usage: cargo xtask test-bot [--dry-run]"
            ));
        }
    };
    let data_dir = root.join(DATA_DIR);
    let config = data_dir.join("config.toml");
    if !config.is_file() {
        return Err(format!(
            "{} missing: copy config.toml there (else the bot creates it from the embedded \
             config) and set the test channel in it",
            config.display()
        ));
    }
    check_channel(&config, std::env::var(CHANNEL_KEY).ok().as_deref())?;
    let exe = target_dir(root)
        .join("debug")
        .join(format!("saengharness{}", std::env::consts::EXE_SUFFIX));
    let env = scrub_env(std::env::vars_os(), &data_dir);
    let shown = format!("{} --config {}", exe.display(), config.display());
    if dry_run {
        println!("would run: {shown}");
        let mut names: Vec<_> = env.iter().map(|(name, _)| name.to_string_lossy()).collect();
        names.sort();
        println!("env: {}", names.join(" "));
        return Ok(0);
    }
    let build = ["build", "-p", "saengharness"].map(String::from);
    let (ok, out) = util::cargo_merged(&build, root)?;
    if !ok {
        return Err(format!("build failed: {}", util::first_error(&out)));
    }
    println!("running: {shown}");
    let status = Command::new(&exe)
        .arg("--config")
        .arg(&config)
        .env_clear()
        .envs(env)
        .status()
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    Ok(status.code().unwrap_or(1))
}

/// The child env: the entries of `env` named in [`KEEP`] (any case), then
/// `SAENGHARNESS_DATA_DIR = data_dir`.
pub fn scrub_env(
    env: impl IntoIterator<Item = (OsString, OsString)>,
    data_dir: &Path,
) -> Vec<(OsString, OsString)> {
    let mut kept: Vec<_> = env
        .into_iter()
        .filter(|(name, _)| KEEP.contains(&name.to_string_lossy().to_ascii_uppercase().as_str()))
        .collect();
    kept.push((DATA_DIR_VAR.into(), data_dir.into()));
    kept
}

/// Refuses a test channel that would purge the hosting bot's: `DISCORD_CHANNEL_ID` of `config`
/// (the bot's env is scrubbed) must be a channel id and differ from `hosting`, env
/// `DISCORD_CHANNEL_ID` of this process (the hosting bot exports its channel into every child;
/// architecture Open 37).
fn check_channel(config: &Path, hosting: Option<&str>) -> Result<(), String> {
    let fix = format!("set the test channel in {}", config.display());
    let source = config;
    let Some(channel) = channel_in(config)? else {
        return Err(format!(
            "{CHANNEL_KEY} missing in {}: {fix}",
            config.display()
        ));
    };
    if channel.is_empty() || !channel.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "{CHANNEL_KEY} {channel:?} in {} is not a channel id: {fix}",
            source.display()
        ));
    }
    if hosting.map(str::trim) == Some(channel.as_str()) {
        return Err(format!(
            "{CHANNEL_KEY} {channel} in {} is the hosting bot's channel (env {CHANNEL_KEY}): {fix}",
            source.display()
        ));
    }
    Ok(())
}

/// `DISCORD_CHANNEL_ID` in one TOML file, flattened as the bot reads it (`KEY`, or `[section]
/// key` = `SECTION_KEY`, any case; a non-string as its TOML text); `None` without the file or the
/// key. A syntax error names the line only: the file holds secrets.
fn channel_in(path: &Path) -> Result<Option<String>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| {
        let line = e
            .span()
            .map_or(0, |span| text[..span.start].matches('\n').count() + 1);
        format!("{}:{line}: {}", path.display(), e.message())
    })?;
    let is_key = |name: String| name.to_uppercase() == CHANNEL_KEY;
    let value = table.iter().find_map(|(key, value)| match value {
        toml::Value::Table(section) => section
            .iter()
            .find(|(sub_key, _)| is_key(format!("{key}_{sub_key}")))
            .map(|(_, value)| value),
        _ => is_key(key.clone()).then_some(value),
    });
    Ok(value.map(|value| {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    }))
}

pub fn target_dir(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), |dir| root.join(dir))
}

#[cfg(test)]
mod tests {
    #[test]
    fn run_dry_run_refuses_missing_config_and_accepts_a_present_one() {
        let tmp = std::env::temp_dir().join(format!("xtask-tb-run-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let err = run(&tmp, &["--dry-run".to_string()]).unwrap_err();
        assert!(err.contains("missing"), "{err}");
        std::fs::create_dir_all(tmp.join(".dev")).unwrap();
        std::fs::write(
            tmp.join(".dev").join("config.toml"),
            "DISCORD_CHANNEL_ID = \"123\"\n",
        )
        .unwrap();
        assert_eq!(run(&tmp, &["--dry-run".to_string()]).unwrap(), 0);
        std::fs::remove_dir_all(&tmp).ok();
    }
    #[test]
    fn channel_in_reads_the_flat_config_key() {
        let tmp = std::env::temp_dir().join(format!("xtask-testbot-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = tmp.join("config.toml");
        std::fs::write(&cfg, "DISCORD_CHANNEL_ID = \"123\"\n").unwrap();
        assert_eq!(channel_in(&cfg).unwrap(), Some("123".to_string()));
        std::fs::write(&cfg, "broken = = toml\n").unwrap();
        assert!(channel_in(&cfg).is_err());
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn check_channel_guards_digits_and_the_hosting_channel() {
        let tmp = std::env::temp_dir().join(format!("xtask-testbot-guard-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = tmp.join("config.toml");
        std::fs::write(&cfg, "DISCORD_CHANNEL_ID = \"123\"\n").unwrap();
        assert!(check_channel(&cfg, None).is_ok());
        assert!(check_channel(&cfg, Some("456")).is_ok());
        assert!(check_channel(&cfg, Some("123")).is_err());
        std::fs::write(&cfg, "DISCORD_CHANNEL_ID = \"abc\"\n").unwrap();
        assert!(check_channel(&cfg, None).is_err());
        std::fs::write(&cfg, "[other]\nx = 1\n").unwrap();
        assert!(check_channel(&cfg, None).is_err());
        std::fs::remove_dir_all(&tmp).ok();
    }
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs.iter().map(|(n, v)| (n.into(), v.into())).collect()
    }

    #[test]
    fn scrub_keeps_only_the_allowlist_in_any_case_and_sets_the_data_dir() {
        let data_dir = Path::new("repo").join(DATA_DIR);
        let parent = env(&[
            ("Path", "C:\\bin"),
            ("DISCORD_CHANNEL_ID", "1"),
            ("DISCORD_BOT_TOKEN", "t"),
            ("ANTHROPIC_API_KEY", "k"),
            ("SystemRoot", "C:\\Windows"),
            ("OTHER_DATA_DIR", "x"),
            ("SAENGHARNESS_DATA_DIR", "main"),
            ("SAENGHARNESS_CONFIG", "main.toml"),
        ]);
        let mut expected = env(&[("Path", "C:\\bin"), ("SystemRoot", "C:\\Windows")]);
        expected.push((DATA_DIR_VAR.into(), data_dir.clone().into()));
        assert_eq!(scrub_env(parent, &data_dir), expected);
    }

    #[test]
    fn a_missing_dev_config_stops_before_any_build() {
        let err = run(Path::new("no-such-repo"), &[]).unwrap_err();
        assert!(err.contains("config.toml missing"), "{err}");
    }

    /// A fresh repo under the temp dir holding `files` (repo-relative path, text).
    fn repo(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("xtask-test-bot-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    fn dry_run(root: &Path) -> Result<i32, String> {
        let result = run(root, &["--dry-run".to_owned()]);
        let _ = std::fs::remove_dir_all(root);
        result
    }

    #[test]
    fn an_empty_test_channel_stops_before_any_build() {
        let root = repo(
            "empty",
            &[(".dev/config.toml", "DISCORD_CHANNEL_ID = \"\"\n")],
        );
        let err = dry_run(&root).unwrap_err();
        assert!(err.contains("DISCORD_CHANNEL_ID \"\""), "{err}");
        assert!(err.contains("is not a channel id"), "{err}");
    }

    /// [`check_channel`] on `<root>/.dev/config.toml` with `hosting` as the env value.
    fn check(root: &Path, hosting: &str) -> Result<(), String> {
        let result = check_channel(&root.join(DATA_DIR).join("config.toml"), Some(hosting));
        let _ = std::fs::remove_dir_all(root);
        result
    }

    #[test]
    fn the_hosting_bots_channel_is_refused() {
        let root = repo(
            "hosting",
            &[(".dev/config.toml", "[discord]\nchannel_id = \"111\"\n")],
        );
        let err = check(&root, " 111 ").unwrap_err();
        assert!(err.contains("DISCORD_CHANNEL_ID 111"), "{err}");
        assert!(err.contains("is the hosting bot's channel"), "{err}");
    }

    #[test]
    fn the_root_config_may_name_the_test_channel() {
        let root = repo(
            "own",
            &[
                ("config.toml", "DISCORD_CHANNEL_ID = \"111\"\n"),
                (".dev/config.toml", "DISCORD_CHANNEL_ID = \"111\"\n"),
            ],
        );
        assert_eq!(dry_run(&root), Ok(0));
    }

    #[test]
    fn a_leftover_local_file_is_ignored() {
        let root = repo(
            "local",
            &[
                (".dev/config.toml", "DISCORD_CHANNEL_ID = \"111\"\n"),
                (".dev/config.local.toml", "[discord]\nchannel_id = 222\n"),
            ],
        );
        let err = check(&root, "111").unwrap_err();
        assert!(err.contains("hosting bot's channel"), "{err}");
    }

    #[test]
    fn the_only_option_is_dry_run() {
        let err = run(Path::new("no-such-repo"), &["--all".to_owned()]).unwrap_err();
        assert!(
            err.contains("usage: cargo xtask test-bot [--dry-run]"),
            "{err}"
        );
    }

    #[test]
    fn run_reports_a_failed_debug_build() {
        let root = repo(
            "build",
            &[(".dev/config.toml", "DISCORD_CHANNEL_ID = \"123\"\n")],
        );
        // `cargo build -p saengharness` cannot run in a manifest-less repo: one-line failure.
        let err = run(&root, &[]).unwrap_err();
        assert!(err.contains("build failed"), "{err}");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn channel_in_reports_unreadable_files() {
        let tmp = std::env::temp_dir().join(format!("xtask-testbot-utf8-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = tmp.join("config.toml");
        std::fs::write(&cfg, [0xFF, 0xFE, 0x00]).unwrap();
        let err = channel_in(&cfg).unwrap_err();
        assert!(err.contains("config.toml"), "{err}");
        std::fs::remove_dir_all(&tmp).ok();
    }
}
