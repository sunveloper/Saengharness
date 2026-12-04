//! `log::init_tool` (a `saengharness harness|hook|mcp|ctx` child) installs the error webhook from
//! env [`log::WEBHOOK_ENV`], which the bot passes with the logs dir (`log::child_env`): an ERROR
//! in the child reaches the webhook under the child's own app name, and the URL never reaches
//! the log file. Own test binary: `init_tool` sets the global subscriber, once per process.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use common::log::{self, LOG_FILE};
use common::redact::SharedRedactor;
use serde_json::Value;

/// A one-shot webhook on `127.0.0.1`: hands the first POST body over `bodies`, answers 204.
fn capture_webhook() -> (String, mpsc::Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/api/webhooks/42/tool-secret-token-abcdef",
        listener.local_addr().unwrap()
    );
    let (sent, bodies) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
            let _ = sent.send(serde_json::from_slice(&body).unwrap());
        }
    });
    (url, bodies)
}

#[test]
fn init_tool_reports_errors_through_the_webhook_the_bot_passed() {
    let (url, bodies) = capture_webhook();
    let dir = tempfile::tempdir().unwrap();
    // Own process: nothing else reads the env here.
    unsafe {
        std::env::set_var(log::LOGS_DIR_ENV, dir.path());
        std::env::set_var(log::WEBHOOK_ENV, &url);
    }
    let guard = log::init_tool(SharedRedactor::default(), "TestApp harness", "9.9.9").unwrap();
    tracing::error!(kind = "io::Error", error = "denied", "tool: write failed");
    drop(guard);

    let body = bodies.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(body["username"], "TestApp harness");
    let description = body["embeds"][0]["description"].as_str().unwrap();
    assert!(
        description.contains("Debug this error in TestApp harness 9.9.9"),
        "{description}"
    );
    assert_eq!(body["embeds"][0]["title"], "io::Error: denied");
    let text = std::fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
    assert!(text.contains("[ERROR] tool: write failed"), "{text}");
    assert!(!text.contains("tool-secret-token"), "{text}");
}
