//! One `tracing::warn!` per process per old key (naming the new key) and per bad value.
//! The warn-once gate is process-wide: every test uses keys no other test touches.

use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

use common::config;
use common::config::keys::{FloatKey, IntKey};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

impl Capture {
    fn warnings(&self, needle: &str) -> Vec<String> {
        let all = self.0.lock().unwrap();
        all.iter().filter(|m| m.contains(needle)).cloned().collect()
    }
}

struct Message(String);

/// The message, then ` name=value` per field.
impl Visit for Message {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.0.insert_str(0, &format!("{value:?}")),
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
        if *event.metadata().level() == Level::WARN {
            let mut message = Message(String::new());
            event.record(&mut message);
            self.0.lock().unwrap().push(message.0);
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

fn captured(f: impl FnOnce()) -> Capture {
    let capture = Capture::default();
    tracing::subscriber::with_default(capture.clone(), f);
    capture
}

fn load_twice(text: &str) -> Capture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, text).unwrap();
    captured(|| {
        for _ in 0..2 {
            config::load(&path, |_| None).unwrap();
        }
    })
}

#[test]
fn old_key_warns_once_naming_the_new_key() {
    let capture = load_twice("[harness]\nwarn_probe = \"x\"\n");
    let warnings = capture.warnings("ANVIL_WARN_PROBE");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("[harness] 'warn_probe'"),
        "{warnings:?}"
    );
}

#[test]
fn old_key_beside_its_new_key_warns_it_is_ignored() {
    let capture =
        load_twice("[harness]\nignored_probe = \"old\"\n[anvil]\nignored_probe = \"new\"\n");
    let warnings = capture.warnings("ANVIL_IGNORED_PROBE");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("ignored"), "{warnings:?}");
}

#[test]
fn bad_value_warns_once_naming_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let settings = config::load(&dir.path().join("config.toml"), |key: &str| {
        key.starts_with("BAD_").then(|| "x".to_string())
    })
    .unwrap();
    let capture = captured(|| {
        for _ in 0..2 {
            assert_eq!(settings.int(IntKey::new("BAD_INT_PROBE", 7), 1, 9), 7);
            assert_eq!(
                settings.float(FloatKey::new("BAD_FLOAT_PROBE", 0.25), 0.0),
                0.25
            );
        }
    });
    let ints = capture.warnings("BAD_INT_PROBE");
    assert_eq!(ints.len(), 1, "{ints:?}");
    assert!(ints[0].contains('7'), "{ints:?}");
    let floats = capture.warnings("BAD_FLOAT_PROBE");
    assert_eq!(floats.len(), 1, "{floats:?}");
    assert!(floats[0].contains("0.25"), "{floats:?}");
}
