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
    let (out_rs, presence_rs) = (src.join("out.rs"), src.join("thread_presence.rs"));
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut hits = Vec::new();
    for file in files.iter().filter(|f| **f != presence_rs) {
        let text = std::fs::read_to_string(file).expect("read source");
        let plumbing = *file == out_rs;
        for (n, line) in text.lines().enumerate() {
            // out.rs: the `Out` methods delegate to the Discord trait; its unit tests drive the
            // twilight impl. Any other call there is a decision and must go through presence.
            if plumbing && line.trim() == "mod tests {" {
                break;
            }
            if plumbing
                && (line.contains("self.discord.channel_state(")
                    || line.contains("self.discord.threads("))
            {
                continue;
            }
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
