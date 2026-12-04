//! `paths` pieces that touch the process: `config_file`, the data-dir log line of
//! `from_settings`, a parent-less config file, and `free_bytes`. Nothing here reads a real
//! home or `%LOCALAPPDATA%`: absolute flags and temp dirs only, relative facts otherwise.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

use common::config;
use common::paths::{self, Paths};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

struct Fields(String);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0 += &format!(" {}={value:?}", field.name());
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        if *event.metadata().level() == Level::INFO {
            let mut fields = Fields(String::new());
            event.record(&mut fields);
            self.0.lock().unwrap().push(fields.0);
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

#[test]
fn config_file_keeps_an_absolute_flag() {
    let flag = std::env::temp_dir()
        .join("saengharness-paths-flag")
        .join("my.toml");
    assert_eq!(paths::config_file(Some(&flag)).unwrap(), flag);
}

#[test]
fn config_file_resolves_a_relative_flag_against_the_cwd() {
    let got = paths::config_file(Some(Path::new("rel-flag.toml"))).unwrap();
    assert_eq!(got, std::env::current_dir().unwrap().join("rel-flag.toml"));
}

#[test]
fn config_file_without_a_flag_is_absolute_and_never_empty() {
    // Env `SAENGHARNESS_CONFIG` or `<exe_dir>/config.toml`: either way an absolute path with a name.
    let got = paths::config_file(None).unwrap();
    assert!(got.is_absolute(), "{}", got.display());
    assert!(got.file_name().is_some(), "{}", got.display());
}

#[test]
fn bare_config_name_puts_state_in_the_current_dir() {
    for config_file in [Path::new("config.toml"), Path::new("")] {
        let p = Paths::new(config_file, None);
        assert_eq!(p.config_dir, PathBuf::from("."));
        assert_eq!(p.data_dir, PathBuf::from("."));
        assert_eq!(p.db, Path::new(".").join("saengharness.db"));
    }
    let p = Paths::new(Path::new("config.toml"), Some("state"));
    assert_eq!(p.data_dir, Path::new(".").join("state"));
}

#[test]
fn from_settings_logs_the_data_dir_and_where_it_came_from() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "[saengharness]\ndata_dir = \"logged-state\"\n").unwrap();
    let settings = config::load(&cfg, |_| None).unwrap();
    let capture = Capture::default();
    let p = tracing::subscriber::with_default(capture.clone(), || {
        Paths::from_settings(&cfg, &settings)
    });
    assert_eq!(p.data_dir, dir.path().join("logged-state"));

    let lines = capture.0.lock().unwrap();
    let line = lines
        .iter()
        .find(|l| l.contains("config: data dir"))
        .unwrap_or_else(|| panic!("no data dir line in {lines:?}"));
    assert!(line.contains("logged-state"), "{line}");
    assert!(line.contains("config.toml"), "source not named: {line}");
}

#[test]
fn from_settings_without_the_key_logs_the_default_source() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let settings = config::load(&cfg, |_| None).unwrap();
    let capture = Capture::default();
    let p = tracing::subscriber::with_default(capture.clone(), || {
        Paths::from_settings(&cfg, &settings)
    });
    assert_eq!(p.data_dir, dir.path());
    let lines = capture.0.lock().unwrap();
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("config: data dir"))
            .count(),
        1,
        "{lines:?}"
    );
}

#[cfg(windows)]
#[test]
fn free_bytes_reports_space_on_an_existing_dir() {
    let dir = tempfile::tempdir().unwrap();
    assert!(paths::free_bytes(dir.path()).unwrap() > 0);
}

#[cfg(windows)]
#[test]
fn free_bytes_errors_on_a_missing_path() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no").join("such").join("dir");
    let err = paths::free_bytes(&missing).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err:?}");
}

#[cfg(not(windows))]
#[test]
fn free_bytes_is_unsupported_off_windows() {
    let err = paths::free_bytes(Path::new(".")).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
}
