//! The one origin stamp every log line carries, whichever logger writes it (bot `tracing` layer,
//! tool subprocess, harness stderr). The log is read by AI agents: a line says which process
//! (`pid`), which kind of process (`src`), where in the code (`at`) and which thread.
//!
//! Rendered as ` pid=<n> src=<bot|tool|harness> at=<module>@<file>:<line> thread=<name>` after
//! the entry's own fields (`at=<file>:<line>` when the module is unknown, `thread` only when the
//! thread is named). Rust has no function name at a call site: module + file:line replace it.

/// Which kind of process wrote the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The bot process (`saengharness`, `tracing` layer).
    Bot,
    /// A tool subprocess (`saengharness hook|mcp|ctx`).
    Tool,
    /// The agent harness process (`saengharness harness run`).
    Harness,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Bot => "bot",
            Source::Tool => "tool",
            Source::Harness => "harness",
        }
    }
}

/// Where a line came from.
#[derive(Debug, Clone, Copy)]
pub struct Origin<'a> {
    pub source: Source,
    /// Rust module path of the call site, when the logger knows it.
    pub module: Option<&'a str>,
    pub file: &'a str,
    pub line: u32,
    pub thread: Option<&'a str>,
}

impl Origin<'_> {
    /// `<module>@<file>:<line>`, or `<file>:<line>` without a module.
    pub fn at(&self) -> String {
        match self.module {
            Some(module) => format!("{module}@{}:{}", self.file, self.line),
            None => format!("{}:{}", self.file, self.line),
        }
    }

    /// The stamp as `(name, value)` pairs, in render order: `pid`, `src`, `at`, `thread`.
    pub fn fields(&self) -> Vec<(&'static str, String)> {
        self.fields_at(self.at())
    }

    /// [`Self::fields`] with `at` given: a replayed event keeps the call site it was logged at.
    pub fn fields_at(&self, at: String) -> Vec<(&'static str, String)> {
        let mut fields = vec![
            ("pid", std::process::id().to_string()),
            ("src", self.source.as_str().to_owned()),
            ("at", at),
        ];
        if let Some(thread) = self.thread {
            fields.push(("thread", thread.to_owned()));
        }
        fields
    }

    /// The stamp as ` name=value` pairs appended to a line.
    pub fn suffix(&self) -> String {
        Self::render(self.fields())
    }

    /// [`Self::suffix`] with `at` given (see [`Self::fields_at`]).
    pub fn suffix_at(&self, at: String) -> String {
        Self::render(self.fields_at(at))
    }

    fn render(fields: Vec<(&'static str, String)>) -> String {
        fields
            .iter()
            .map(|(name, value)| format!(" {name}={value}"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(module: Option<&'static str>, thread: Option<&'static str>) -> Origin<'static> {
        Origin {
            source: Source::Tool,
            module,
            file: "crates/bot/src/jobs.rs",
            line: 88,
            thread,
        }
    }

    #[test]
    fn suffix_names_pid_source_site_and_thread() {
        let pid = std::process::id();
        assert_eq!(
            origin(Some("bot::jobs"), Some("worker-1")).suffix(),
            format!(" pid={pid} src=tool at=bot::jobs@crates/bot/src/jobs.rs:88 thread=worker-1")
        );
    }

    #[test]
    fn no_module_and_no_thread_drop_their_parts() {
        let pid = std::process::id();
        assert_eq!(
            origin(None, None).suffix(),
            format!(" pid={pid} src=tool at=crates/bot/src/jobs.rs:88")
        );
    }
}
