// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Stderr logger of the harness process: `[<ISO>] [harness:<lvl>] <msg>[ <fields JSON>]`.
//! Level from env `HARNESS_LOG_LEVEL` (`debug|info|warn|error|
//! silent`, default `silent`): warn and error always print, info at `info`/`debug`, debug at
//! `debug` only.
//!
//! An error line is also a `tracing` ERROR: in `saengharness harness` (`log::init_tool`) that event
//! reaches the bot's log file and the error webhook (docs/error-webhook.md#child-processes).

use std::panic::Location;

use chrono::{SecondsFormat, Utc};
use common::log::origin::{Origin, Source};
use serde_json::{Map, Value};

use crate::agent::Host;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Logger {
    /// Lowest level printed below warn; `None` = silent.
    threshold: Option<Level>,
}

impl Logger {
    pub fn from_env() -> Self {
        // config-ok: child env set by the bot (`harness_turn.rs` LOG_LEVEL_ENV), not a setting
        Self::parse(std::env::var("HARNESS_LOG_LEVEL").ok().as_deref())
    }

    pub fn parse(level: Option<&str>) -> Self {
        let threshold = match level.map(str::trim) {
            Some("debug") => Some(Level::Debug),
            Some("info") => Some(Level::Info),
            _ => None,
        };
        Logger { threshold }
    }

    pub fn enabled(&self, level: Level) -> bool {
        level >= Level::Warn || self.threshold.is_some_and(|t| level >= t)
    }

    #[track_caller]
    pub fn log(&self, host: &mut dyn Host, level: Level, msg: &str, fields: Option<Value>) {
        if self.enabled(level) {
            let at = Location::caller();
            report(level, msg, fields.as_ref(), at);
            host.line(&format_line(level, msg, fields, at));
        }
    }

    /// Same line straight to stderr, for code without a `Host` (tool handlers).
    #[track_caller]
    pub fn stderr(&self, level: Level, msg: &str, fields: Option<Value>) {
        if self.enabled(level) {
            let at = Location::caller();
            report(level, msg, fields.as_ref(), at);
            eprintln!("{}", format_line(level, msg, fields, at));
        }
    }
}

/// An error line as a `tracing` ERROR: `location` and `function` = the logger's caller (the
/// webhook's 📍 and fingerprint), the fields JSON as one `fields=` context pair. Other levels stay
/// on stderr.
fn report(level: Level, msg: &str, fields: Option<&Value>, at: &Location<'_>) {
    if level != Level::Error {
        return;
    }
    let location = format!("{}:{}", at.file(), at.line());
    let function = module_of(at.file());
    match fields {
        Some(fields) => tracing::error!(
            location = location.as_str(),
            function = function.as_str(),
            fields = %fields,
            "{msg}"
        ),
        None => tracing::error!(
            location = location.as_str(),
            function = function.as_str(),
            "{msg}"
        ),
    }
}

/// `crates/harness/src/tools/listing.rs` -> `harness::tools::listing` (`mod.rs` dropped);
/// `src/x.rs` -> `x`: `#[track_caller]` gives a file, not a module.
fn module_of(file: &str) -> String {
    let file = file.replace('\\', "/");
    let file = file.strip_suffix(".rs").unwrap_or(&file);
    let (krate, rest) = match file.rsplit_once("/src/") {
        Some((head, rest)) => (head.rsplit('/').next().filter(|k| *k != "crates"), rest),
        None => (None, file.strip_prefix("src/").unwrap_or(file)),
    };
    let rest = rest.strip_suffix("/mod").unwrap_or(rest);
    let mut parts: Vec<&str> = krate.into_iter().collect();
    parts.extend(
        rest.split('/')
            .filter(|p| !p.is_empty() && *p != "lib" && *p != "main"),
    );
    parts.join("::")
}

/// The fields JSON object gains the shared origin stamp (`pid`, `src`, `at`, `thread`); a
/// non-object `fields` value is kept under `fields`.
fn format_line(level: Level, msg: &str, fields: Option<Value>, at: &Location<'_>) -> String {
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut object = match fields {
        Some(Value::Object(map)) => map,
        Some(other) => Map::from_iter([("fields".to_owned(), other)]),
        None => Map::new(),
    };
    let current = std::thread::current();
    let stamp = Origin {
        source: Source::Harness,
        module: None,
        file: at.file(),
        line: at.line(),
        thread: current.name(),
    };
    for (name, value) in stamp.fields() {
        object.insert(name.to_owned(), Value::String(value));
    }
    format!(
        "[{now}] [harness:{}] {msg} {}",
        level.as_str(),
        Value::Object(object)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_ts_rules() {
        let silent = Logger::parse(None);
        assert!(!silent.enabled(Level::Info) && silent.enabled(Level::Warn));
        let info = Logger::parse(Some("info"));
        assert!(info.enabled(Level::Info) && !info.enabled(Level::Debug));
        assert!(Logger::parse(Some("debug")).enabled(Level::Debug));
    }

    #[test]
    fn line_carries_pid_source_and_call_site() {
        let line = format_line(
            Level::Warn,
            "slow",
            Some(serde_json::json!({"tool": "glob"})),
            Location::caller(),
        );
        let pid = std::process::id().to_string();
        assert!(line.contains("[harness:warn] slow {"), "{line}");
        assert!(line.contains(&format!("\"pid\":\"{pid}\"")), "{line}");
        assert!(line.contains("\"src\":\"harness\""), "{line}");
        assert!(line.contains("\"tool\":\"glob\""), "{line}");
        assert!(line.contains("log.rs:"), "{line}");
    }

    #[test]
    fn an_error_line_is_also_a_tracing_error_and_a_warning_is_not() {
        let logger = Logger::parse(None);
        let line = line!() + 3;
        let ((), events) = common::log::capture(|| {
            logger.stderr(Level::Warn, "slow", None);
            logger.stderr(
                Level::Error,
                "Tool glob crashed",
                Some(serde_json::json!({"error": "boom"})),
            );
        });
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].level, tracing::Level::ERROR);
        let text = &events[0].text;
        assert!(text.starts_with("Tool glob crashed"), "{text}");
        assert!(text.contains(&format!("log.rs:{line}")), "{text}");
        assert!(text.contains(r#"fields={"error":"boom"}"#), "{text}");
    }

    #[test]
    fn module_of_turns_a_caller_file_into_its_module() {
        assert_eq!(module_of("crates/harness/src/run.rs"), "harness::run");
        assert_eq!(
            module_of(r"crates\harness\src\tools\mod.rs"),
            "harness::tools"
        );
        assert_eq!(module_of("crates/harness/src/lib.rs"), "harness");
        assert_eq!(module_of("src/harness_builtins.rs"), "harness_builtins");
    }
}
