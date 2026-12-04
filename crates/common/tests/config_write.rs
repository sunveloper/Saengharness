//! `config::write` paths beyond the happy single edit: `set_all`, error exits (missing file,
//! a section that is not a table, a value the loader rejects, a backup that cannot be made) and
//! `Unset` on absent targets. Every file lives in a temp dir.

use std::fs;
use std::path::{Path, PathBuf};

use common::config::write::{self, Change, Value};

fn file(dir: &Path, text: &str) -> PathBuf {
    let cfg = dir.join("config.toml");
    fs::write(&cfg, text).unwrap();
    cfg
}

fn backups(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("config.toml.bak-")
        })
        .count()
}

#[test]
fn set_all_lands_every_entry_in_one_backup_and_again_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(dir.path(), "[provider_p]\nbase_url = \"http://p\" # url\n");
    let entries: [(&str, &str, Value); 3] = [
        ("provider_p", "base_url", "http://q".into()),
        ("profile_a", "provider", "p".into()),
        ("profile_a", "context_tokens", 2048.into()),
    ];
    assert!(write::set_all(&cfg, &entries).unwrap());
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "[provider_p]\nbase_url = \"http://q\" # url\n\n[profile_a]\nprovider = \"p\"\ncontext_tokens = 2048\n"
    );
    assert_eq!(backups(dir.path()), 1);
    assert!(!write::set_all(&cfg, &entries).unwrap());
    assert_eq!(backups(dir.path()), 1);
}

#[test]
fn a_missing_file_is_an_io_error_naming_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("absent.toml");
    let err = write::set(&cfg, Some("a"), "k", 1).unwrap_err();
    assert!(err.to_string().contains("absent.toml"), "{err}");
    assert!(write::set_all(&cfg, &[("a", "k", 1.into())]).is_err());
    assert!(write::remove_section(&cfg, "a").is_err());
    assert!(write::apply(&cfg, &[Change::Drop("a".into())]).is_err());
    assert!(!cfg.exists());
}

#[test]
fn a_section_name_held_by_a_plain_value_fails_before_any_write() {
    let dir = tempfile::tempdir().unwrap();
    let old = "box = 1\n";
    let cfg = file(dir.path(), old);
    let err = write::set_all(&cfg, &[("box", "k", 2.into())]).unwrap_err();
    assert!(err.to_string().contains("box is not a section"), "{err}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), old);
    assert_eq!(backups(dir.path()), 0);
}

#[test]
fn a_value_the_loader_rejects_is_never_written() {
    let dir = tempfile::tempdir().unwrap();
    let old = "[a]\nk = 1\n";
    let cfg = file(dir.path(), old);
    let table = toml_edit::InlineTable::new();
    let err = write::set(&cfg, Some("a"), "nested", table).unwrap_err();
    assert!(err.to_string().contains("'nested' is a table"), "{err}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), old);
    assert_eq!(backups(dir.path()), 0);
}

#[test]
fn a_failed_swap_leaves_the_file_and_reports_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let old = "[a]\nk = 1\n";
    let cfg = file(dir.path(), old);
    // A directory where the tmp file goes makes the write fail after the backup copy.
    fs::create_dir(dir.path().join("config.toml.tmp")).unwrap();
    let err = write::set(&cfg, Some("a"), "k", 2).unwrap_err();
    assert!(err.to_string().contains("config.toml"), "{err}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), old);
    assert!(dir.path().join("config.toml.tmp").is_dir());
}

#[test]
fn unset_of_an_absent_section_or_key_or_a_plain_value_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let old = "TOP = 1\n\n[a]\nk = 1\n";
    let cfg = file(dir.path(), old);
    let changes = [
        Change::Unset("missing".into(), "k".into()),
        Change::Unset("a".into(), "missing".into()),
        Change::Unset("TOP".into(), "k".into()),
        Change::Drop("missing".into()),
    ];
    assert!(!write::apply(&cfg, &changes).unwrap());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), old);
    assert_eq!(backups(dir.path()), 0);
}

#[test]
fn a_file_that_starts_with_a_blank_line_keeps_it_and_one_without_never_gains_one() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(dir.path(), "\n[a]\nk = 1\n\n[b]\nk = 2\n");
    assert!(write::remove_section(&cfg, "a").unwrap());
    let after = fs::read_to_string(&cfg).unwrap();
    assert!(after.starts_with('\n'), "{after:?}");
    assert!(after.contains("[b]\nk = 2\n"), "{after:?}");

    let dir = tempfile::tempdir().unwrap();
    let cfg = file(dir.path(), "[a]\nk = 1\n\n[b]\nk = 2\n");
    assert!(write::remove_section(&cfg, "a").unwrap());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), "[b]\nk = 2\n");
}
