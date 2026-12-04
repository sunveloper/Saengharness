//! `Scratch`: a test temp dir that is removed again at test-thread exit when the one-shot
//! removal fails (docs/dev-scripts.md#test-layout). Standalone on purpose: the bot test binary
//! and the root test binary both include it (`models_fake`, shared by the two, hands one out).
#![allow(dead_code)]

use std::time::Duration;

/// A test temp dir whose removal survives Windows' "file in use": a fixture that `tokio::spawn`s
/// a server or a job holding the store `Arc` returns while that task still owns `bot.db`, and the
/// one-shot `TempDir` removal fails (swallowed: the `.tmp*` leak, docs/agent-lessons.md
/// "TempDir before the connection"). The holder lets go only when the test's runtime drops,
/// which happens after the fixture, so the dir is handed to a thread-local sweeper that runs
/// when the test thread exits (libtest runs each test on its own thread; its TLS destructors
/// run before the next test starts and before the process exits): there every dir of that
/// test is removed again, retrying for up to two seconds. No detached thread (the binary's
/// exit would cut it off) and no wait inside the runtime.
pub struct Scratch(Option<tempfile::TempDir>);

impl Scratch {
    pub fn new() -> Self {
        Scratch(Some(tempfile::tempdir().expect("temp dir")))
    }

    pub fn path(&self) -> &std::path::Path {
        self.0
            .as_ref()
            .expect("scratch dir lives until drop")
            .path()
    }
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let Some(dir) = self.0.take() else { return };
        let path = dir.path().to_path_buf();
        if dir.close().is_err() {
            SWEEP.with(|sweep| sweep.borrow_mut().0.push(path));
        }
    }
}

/// Dirs this test thread could not remove yet; swept at thread exit.
struct Sweep(Vec<std::path::PathBuf>);

impl Drop for Sweep {
    fn drop(&mut self) {
        for path in self.0.drain(..) {
            let _ = remove_dir_retrying(&path, Duration::from_secs(2));
        }
    }
}

thread_local! {
    static SWEEP: std::cell::RefCell<Sweep> = const { std::cell::RefCell::new(Sweep(Vec::new())) };
}

/// Removes `path` until it is gone or `budget` runs out (50 ms between tries); the last
/// failure is returned so a caller that wants to know can assert on it.
pub fn remove_dir_retrying(path: &std::path::Path, budget: Duration) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) if std::time::Instant::now() >= deadline => return Err(err),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
