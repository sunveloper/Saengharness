//! The location is the app frame, not the stdlib frame: a panic report points at the app frame that panicked, not at
//! the std frame that raised it. Own test binary: the panic hook logs through the global
//! subscriber, which a process sets once.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::error_webhook::{self, Options, Transport};
use common::log;
use common::redact::SharedRedactor;
use serde_json::Value;
use tracing::Level;

const URL: &str = "https://discord.com/api/webhooks/123456789/abcdefghijklmnopqrstuvwxyz";

/// Fake transport: records every body, answers 204.
#[derive(Clone, Default)]
struct FakePost(Arc<Mutex<Vec<Value>>>);

impl Transport for FakePost {
    fn post(
        &self,
        _url: &str,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(u16, Duration), String>> + Send {
        let body = serde_json::from_slice(&body).unwrap();
        self.0.lock().unwrap().push(body);
        std::future::ready(Ok((204, Duration::ZERO)))
    }
}

fn parse_bad_json() {
    serde_json::from_str::<Value>("{not json").unwrap();
}

#[tokio::test]
async fn location_is_the_app_frame_not_the_stdlib_frame() {
    let post = FakePost::default();
    let options = Options {
        version: "abc123".into(),
        ..Options::new(URL, "TestApp")
    };
    let layer = error_webhook::spawn(options, post.clone());
    let dir = tempfile::tempdir().unwrap();
    let redactor = SharedRedactor::default();
    let _guard = log::init(dir.path(), Level::INFO, redactor, Some(layer.clone())).unwrap();
    let crash = std::thread::Builder::new()
        .name("parse-settings".into())
        .spawn(parse_bad_json)
        .unwrap();
    assert!(crash.join().is_err());
    assert!(layer.flush(Duration::from_secs(10)).await);

    let bodies = post.0.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    let embed = &bodies[0]["embeds"][0];
    let description = embed["description"].as_str().unwrap();
    let (human, agent) = description.split_once("```text\n").unwrap();
    // The unwrap in parse_bad_json, not core's result.rs where the panic was raised.
    assert!(human.contains("error_webhook_panic.rs:"), "{human}");
    assert!(
        human.contains("in error_webhook_panic::parse_bad_json"),
        "{human}"
    );
    let title = embed["title"].as_str().unwrap();
    assert!(
        title.starts_with("panic: called `Result::unwrap()` on an `Err` value"),
        "{title}"
    );
    assert!(
        human.contains("Unhandled exception in thread parse-settings"),
        "{human}"
    );
    assert!(agent.contains("stack backtrace"), "{agent}");
    assert!(!human.contains("stack backtrace"), "{human}");
    assert_eq!(bodies[0]["username"], "TestApp");
    assert!(
        agent.contains("Debug this error in TestApp abc123"),
        "{agent}"
    );
    assert_eq!(embed["color"], 9_109_504, "a panic is dark red");
    // `init` with a webhook hands its URL to children (`log::child_env`), so a hook, MCP or
    // harness child reports through the same webhook (`log::init_tool`).
    let env = log::child_env();
    assert!(
        env.contains(&(log::WEBHOOK_ENV.to_owned(), URL.to_owned())),
        "{env:?}"
    );
}
