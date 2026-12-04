//! Live smoke S5.13 (docs/smoke-checks.md): the in-process read gate (docs/harness.md#read-gate).
//! A real DeepSeek turn through `saengharness harness run`, with `SAENGHARNESS_READ_GATE` pointing at a
//! context from `bot::read_gate::write_context` and the token in `SAENGHARNESS_MEMORY_TOKEN` (what
//! the bot's `harness_turn` sets), reads a big source file whole. The memory API is a local fake
//! that 401s without the bearer (smoke_memory's pattern). Asserts: the read_files result is the
//! gate's outline + note, not the file text; the gate asked the API with the bearer; exit 0.
//! Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`).
//! Run: `cargo test --test all smoke_read_gate:: -- --ignored --nocapture`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bot::memory_api::Endpoint;
use bot::{mcp_memory, read_gate};
use serde_json::json;

const MARKER: &str = "SMOKE-MARKER-7731";

/// One request the fake memory API saw: `METHOD path`, and whether its bearer matched.
#[derive(Debug)]
struct Hit {
    line: String,
    authorized: bool,
}

/// Fake memory API on `127.0.0.1:0`: 401 unless `Bearer <token>`; mem-search answers
/// [`MARKER`], by-file answers one note newer than any file.
fn fake_api(token: &str) -> (String, Arc<Mutex<Vec<Hit>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits: Arc<Mutex<Vec<Hit>>> = Arc::default();
    let (log, bearer) = (hits.clone(), format!("Bearer {token}"));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (log, bearer) = (log.clone(), bearer.clone());
            std::thread::spawn(move || answer(stream, &bearer, &log));
        }
    });
    (url, hits)
}

fn answer(stream: TcpStream, bearer: &str, log: &Mutex<Vec<Hit>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let (mut auth, mut len) = (String::new(), 0usize);
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap() == 0 || header.trim().is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap_or((&header, ""));
        match name.trim().to_ascii_lowercase().as_str() {
            "authorization" => auth = value.trim().to_string(),
            "content-length" => len = value.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    let mut body = vec![0; len];
    let _ = reader.read_exact(&mut body);
    let authorized = auth == bearer;
    let line = line.trim().to_string();
    let (status, reply) = if !authorized {
        ("401 Unauthorized", json!({"error": "unauthorized"}))
    } else if line.contains("/api/memory/mem-search") {
        let text = format!("{MARKER}: chose tabs over spaces in big.py");
        (
            "200 OK",
            json!({"content": [{"type": "text", "text": text}], "isError": false}),
        )
    } else if line.contains("/api/memory/observations/by-file") {
        let note = json!({"type": "decision", "title": "Smoke note", "created_at_epoch": 4_102_444_800_000i64});
        ("200 OK", json!({"observations": [note], "count": 1}))
    } else {
        ("404 Not Found", json!({}))
    };
    log.lock().unwrap().push(Hit { line, authorized });
    let body = reply.to_string();
    let mut out = stream;
    let _ = write!(
        out,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// A Python file over the gate's 1500-byte floor, with symbols for outline.
fn big_py() -> String {
    let mut src =
        String::from("class Parser:\n    def parse(self, text):\n        return text.split()\n\n");
    for i in 0..40 {
        src.push_str(&format!(
            "def helper_{i}(value):\n    return value * {i} + 1\n\n"
        ));
    }
    src
}

#[test]
#[ignore = "live: real z.ai GLM turn; run with --ignored"]
fn a_whole_file_read_returns_the_outline_and_the_note() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(repo.join("big.py"), big_py()).unwrap();
    let token = bot::memory_api::new_token();
    let (url, hits) = fake_api(&token);
    let endpoint = Endpoint {
        url,
        token: token.clone(),
    };
    let ctx = read_gate::write_context(&session, Some(&repo), "smoke", Some(&endpoint));
    assert!(!ctx.is_empty(), "read_gate.json not written");
    let prompt = "Call read_files exactly once with paths [\"big.py\"]. Do not call any other                   tool. Then reply with the first line of the content you got, verbatim.
";

    let started = Instant::now();
    let session_arg = session.to_string_lossy().into_owned();
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--session-dir",
            &session_arg,
        ])
        .args(["--session-id", "s1", "--force-new", "--json"])
        .current_dir(&repo)
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .env(read_gate::HARNESS_ENV, &ctx)
        .env(mcp_memory::TOKEN_ENV, &token)
        .env("HARNESS_LOG_LEVEL", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let seen: Vec<String> = hits
        .lock()
        .unwrap()
        .iter()
        .map(|h| format!("{} authorized={}", h.line, h.authorized))
        .collect();
    println!(
        "--- {:.1}s {}
hits: {seen:?}
stdout: {stdout}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("read_files: gated"), "{stderr}");
    assert!(
        seen.iter()
            .any(|h| h.contains("/api/memory/observations/by-file")
                && h.ends_with("authorized=true")),
        "gate never asked the API with the bearer: {seen:?}"
    );
    assert!(
        stdout.contains("Smoke note"),
        "no memory note in the read result
{stderr}"
    );
    assert!(
        stdout.contains("Parser"),
        "no outline in the read result
{stderr}"
    );
    assert!(
        !stdout.contains("return value * 39 + 1"),
        "the whole file text reached the model"
    );
}
