//! Thread panic hook: a panic in a thread is logged as an
//! ERROR with its message and trace. Own test binary: the panic hook logs through the global
//! subscriber, which a process sets once.

use std::fs;
use std::hint::black_box;

use common::log::{self, LOG_FILE};
use common::redact::SharedRedactor;
use tracing::Level;

fn divide(a: i32, b: i32) -> i32 {
    a / b
}

#[test]
fn thread_crash_is_logged_as_error() {
    let dir = tempfile::tempdir().unwrap();
    let _guard = log::init(dir.path(), Level::INFO, SharedRedactor::default(), None).unwrap();
    let crash = std::thread::Builder::new()
        .name("boom-thread".into())
        .spawn(|| divide(1, black_box(0)))
        .unwrap();
    assert!(crash.join().is_err());
    let text = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
    assert!(
        text.contains("[ERROR] Unhandled exception in thread boom-thread"),
        "{text}"
    );
    assert!(text.contains("attempt to divide by zero"), "{text}");
    // Most recent call last, like a traceback: the app frame, then the panic itself.
    let frame = text
        .find("log_panic::divide")
        .expect("no app frame in the trace");
    let panic = text
        .find("thread 'boom-thread' panicked at")
        .expect("no panic line");
    assert!(frame < panic, "{text}");
}
