//! Guard: no `tracing` event names a field `message`. The fmt layer prints a `message` field in
//! place of the event's text, so `"<feature>: <event>"` vanished from the log and
//! `saengharness diag feature` could not find the line (seen live 2026-10-22: `[INFO] 1562…`).
//! Use `message_id` for a Discord message id.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Line numbers of `tracing::<level>!(…)` calls in `src` with a field named `message`.
fn offending_calls(src: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    for level in ["trace", "debug", "info", "warn", "error"] {
        let needle = format!("tracing::{level}!(");
        let mut from = 0;
        while let Some(at) = src[from..].find(&needle) {
            let start = from + at + needle.len();
            let mut depth = 1;
            let mut end = start;
            for (i, c) in src[start..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end = start + i;
                    break;
                }
            }
            let names_message = src[start..end].split(',').any(|arg| {
                let arg = arg.trim().trim_start_matches(['%', '?']);
                arg == "message"
                    || arg.split('=').next().unwrap().trim() == "message" && arg.contains('=')
            });
            if names_message {
                hits.push(src[..from + at].matches('\n').count() + 1);
            }
            from = end;
        }
    }
    hits
}

#[test]
fn detects_a_message_field() {
    assert_eq!(
        offending_calls("tracing::info!(message = 1, \"x: y\");"),
        vec![1]
    );
    assert_eq!(
        offending_calls("\ntracing::warn!(\n  %message,\n  \"x: y\"\n);"),
        vec![2]
    );
    assert!(offending_calls("tracing::info!(message_id = 1, \"x: y\");").is_empty());
}

#[test]
fn no_tracing_event_has_a_message_field() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for krate in ["bot", "common"] {
        rust_files(&crates.join(krate).join("src"), &mut files);
    }
    let mut bad = Vec::new();
    for file in files {
        let src = std::fs::read_to_string(&file).unwrap();
        for line in offending_calls(&src) {
            bad.push(format!("{}:{line}", file.display()));
        }
    }
    assert!(
        bad.is_empty(),
        "field `message` hides the log text; rename to `message_id`:\n{}",
        bad.join("\n")
    );
}
