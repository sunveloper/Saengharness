//! Settings bootstrap, frozen-exe paths only: the runtime
//! always repairs `config.toml` or creates it from the embedded copy, and stops on a broken one.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

use common::config;
use common::config::repair::{self, Embedded};

const EXAMPLE: &str = "TOP = \"d\"\n\n[azdo]\npat = \"\"\nmax = 2\n";

/// `LEVEL message` for every event.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

impl Capture {
    fn logs(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

struct Message(String);

/// The message, then ` name=value` per field except the temp-dir `path`.
impl Visit for Message {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.0.insert_str(0, &format!("{value:?}")),
            "path" => {}
            name => self.0 += &format!(" {name}={value:?}"),
        }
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
        let mut message = Message(String::new());
        event.record(&mut message);
        let level: &Level = event.metadata().level();
        self.0
            .lock()
            .unwrap()
            .push(format!("{level} {}", message.0));
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

fn bootstrap(path: &Path, embedded: &Embedded<'_>) -> (Result<(), String>, Vec<String>) {
    let capture = Capture::default();
    let result = tracing::subscriber::with_default(capture.clone(), || {
        repair::bootstrap(path, embedded).map_err(|e| e.to_string())
    });
    (result, capture.logs())
}

fn example_only() -> Embedded<'static> {
    Embedded {
        config: None,
        example: EXAMPLE,
    }
}

fn get(path: &Path, key: &'static str) -> Option<String> {
    config::load(path, |_| None)
        .unwrap()
        .get(config::keys::StrKey::new(key, ""))
}

fn backups(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().contains(".bak-")
        })
        .count()
}

#[test]
fn loads_the_toml() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let text = "TOP = \"x\"\n[azdo]\npat = \"p\"\nmax = 3\n";
    fs::write(&cfg, text).unwrap();
    let (result, logs) = bootstrap(&cfg, &example_only());
    result.unwrap();
    assert!(logs.is_empty(), "{logs:?}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), text);
    assert_eq!(get(&cfg, "TOP").as_deref(), Some("x"));
    assert_eq!(get(&cfg, "AZDO_MAX").as_deref(), Some("3"));
}

#[test]
fn broken_toml_stops_startup_with_the_line() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "TOP = \"x\"\n[azdo\n").unwrap();
    let (result, _) = bootstrap(&cfg, &example_only());
    let err = result.unwrap_err();
    assert!(err.starts_with(&cfg.display().to_string()), "{err}");
    assert!(err.contains("line 2"), "{err}");
}

#[test]
fn missing_key_is_logged_and_gets_its_default() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "TOP = \"x\"\n").unwrap();
    let (result, logs) = bootstrap(&cfg, &example_only());
    result.unwrap();
    assert_eq!(
        logs,
        ["INFO config: repaired added=azdo.pat,azdo.max count=2"]
    );
    assert_eq!(get(&cfg, "AZDO_MAX").as_deref(), Some("2"));
    assert_eq!(backups(dir.path()), 1);
}

/// Anvil rename (owner 2026-11-05): boot renames the old `[harness]` section of the installed file
/// to `[anvil]` (its own log line), then adds what is missing; the values read as before.
#[test]
fn the_old_harness_section_is_renamed_on_boot_and_logged() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "TOP = \"x\"\n\n[harness]\nmodel = \"m\"\n").unwrap();
    let defaults = Embedded {
        config: None,
        example: "TOP = \"d\"\n\n[anvil]\nmodel = \"\"\nvision = true\n",
    };
    let (result, logs) = bootstrap(&cfg, &defaults);
    result.unwrap();
    assert_eq!(
        logs,
        [
            "INFO config: renamed renamed=[harness] -> [anvil] count=1",
            "INFO config: repaired added=anvil.vision count=1",
        ]
    );
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "TOP = \"x\"\n\n[anvil]\nmodel = \"m\"\nvision = true\n"
    );
    assert_eq!(get(&cfg, "ANVIL_MODEL").as_deref(), Some("m"));
    assert_eq!(backups(dir.path()), 1);
    let (result, logs) = bootstrap(&cfg, &defaults);
    result.unwrap();
    assert!(logs.is_empty(), "a second boot changes nothing: {logs:?}");
}

/// A rename that would load differently (`[harness]` and `[HARNESS]` would both become
/// `[anvil]`, a duplicate table) is skipped with a warning; the boot goes on and the old names
/// still read.
#[test]
fn a_refused_rename_warns_and_the_boot_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let text = "[harness]\nmodel = \"m\"\n\n[HARNESS]\nvision = false\n";
    fs::write(&cfg, text).unwrap();
    let defaults = Embedded {
        config: None,
        example: "[anvil]\nmodel = \"\"\nvision = true\n",
    };
    let (result, logs) = bootstrap(&cfg, &defaults);
    result.unwrap();
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(
        logs[0].starts_with("WARN config: rename skipped error=")
            && logs[0].contains("cannot migrate"),
        "{logs:?}"
    );
    assert_eq!(fs::read_to_string(&cfg).unwrap(), text);
    assert_eq!(backups(dir.path()), 0);
    assert_eq!(get(&cfg, "ANVIL_MODEL").as_deref(), Some("m"));
}

/// A missing file is created from an embedded config still on `[harness]`: the copy starts on
/// `[anvil]`.
#[test]
fn a_file_created_from_an_old_embedded_copy_starts_on_anvil() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let embedded = Embedded {
        config: Some("TOP = \"e\"\n[harness]\nmodel = \"m\"\n"),
        example: "TOP = \"d\"\n[anvil]\nmodel = \"\"\nvision = true\n",
    };
    let (result, logs) = bootstrap(&cfg, &embedded);
    result.unwrap();
    assert_eq!(logs, ["INFO config: created from the embedded copy"]);
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "TOP = \"e\"\n[anvil]\nmodel = \"m\"\nvision = true\n"
    );
}

#[test]
fn exe_repairs_config_from_the_embedded_copy() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "TOP = \"x\"\n").unwrap();
    let embedded = Embedded {
        config: Some("TOP = \"e\"\n[azdo]\npat = \"from-exe\"\n"),
        example: EXAMPLE,
    };
    let (result, _) = bootstrap(&cfg, &embedded);
    result.unwrap();
    assert_eq!(get(&cfg, "TOP").as_deref(), Some("x"));
    assert_eq!(get(&cfg, "AZDO_PAT").as_deref(), Some("from-exe"));
    assert_eq!(get(&cfg, "AZDO_MAX").as_deref(), Some("2"));
}

#[test]
fn exe_creates_config_from_the_embedded_copy_and_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let embedded = Embedded {
        config: Some("TOP = \"e\"\n"),
        example: EXAMPLE,
    };
    let (result, logs) = bootstrap(&cfg, &embedded);
    result.unwrap();
    assert_eq!(logs, ["INFO config: created from the embedded copy"]);
    assert_eq!(get(&cfg, "TOP").as_deref(), Some("e"));
    assert_eq!(get(&cfg, "AZDO_MAX").as_deref(), Some("2"));
    assert_eq!(backups(dir.path()), 0);
}

#[test]
fn a_leftover_local_file_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let local = dir.path().join("config.local.toml");
    fs::write(&cfg, EXAMPLE).unwrap();
    fs::write(&local, "TOP = \n").unwrap();
    let (result, logs) = bootstrap(&cfg, &example_only());
    result.unwrap();
    assert!(logs.is_empty(), "{logs:?}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), EXAMPLE);
    assert_eq!(fs::read_to_string(&local).unwrap(), "TOP = \n");
    assert_eq!(backups(dir.path()), 0);
}

#[test]
fn exe_stops_on_a_broken_config_and_leaves_it_alone() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "this is not toml =\n").unwrap();
    let embedded = Embedded {
        config: Some("TOP = \"e\"\n"),
        example: EXAMPLE,
    };
    let (result, _) = bootstrap(&cfg, &embedded);
    assert!(result.is_err());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), "this is not toml =\n");
    assert_eq!(backups(dir.path()), 0);
}

#[test]
fn missing_config_without_embedded_copy_is_created_from_the_example() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let (result, _) = bootstrap(&cfg, &example_only());
    result.unwrap();
    assert_eq!(fs::read_to_string(&cfg).unwrap(), EXAMPLE);
}

#[test]
fn broken_embedded_copy_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let embedded = Embedded {
        config: Some("TOP = \n"),
        example: EXAMPLE,
    };
    let (result, _) = bootstrap(&cfg, &embedded);
    let err = result.unwrap_err();
    assert!(err.contains("embedded config.toml"), "{err}");
    assert!(!cfg.exists());
}

#[test]
fn io_failure_only_warns() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("no-such-dir").join("config.toml");
    let (result, logs) = bootstrap(&cfg, &example_only());
    result.unwrap();
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(
        logs[0].starts_with("WARN config: repair skipped error="),
        "{logs:?}"
    );
}
