//! P11 (docs/designs/thread-settings.md): `thread_presence` is the only caller of
//! `Out::channel_state` / `Out::threads`.

use bot::out::ChannelState;
use bot::thread_presence::{accepts_posts, deleted, ended};
use std::path::{Path, PathBuf};

#[test]
fn helpers_truth_table() {
    use ChannelState::*;
    for (state, open, end, gone) in [
        (Open, true, false, false),
        (Closed, false, true, false),
        (Gone, false, true, true),
    ] {
        assert_eq!(accepts_posts(state), open, "accepts_posts {state:?}");
        assert_eq!(ended(state), end, "ended {state:?}");
        assert_eq!(deleted(state), gone, "deleted {state:?}");
    }
}

fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn only_thread_presence_calls_out_presence() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    // out.rs holds the `Out` methods, their Discord trait impls and their unit tests.
    let allowed = [src.join("out.rs"), src.join("thread_presence.rs")];
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut hits = Vec::new();
    for file in files.iter().filter(|f| !allowed.contains(f)) {
        let text = std::fs::read_to_string(file).expect("read source");
        for (n, line) in text.lines().enumerate() {
            if line.contains(".channel_state(") || line.contains(".threads(") {
                hits.push(format!("{}:{}", file.display(), n + 1));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "call bot::thread_presence instead of Out::channel_state/threads: {hits:?}"
    );
}
