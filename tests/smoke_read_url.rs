//! Live smoke S5.20 (docs/smoke-checks.md): `read_url` (docs/harness.md#read_url).
//! Part 1: the tool alone with the real resolver fetches `https://example.com` over the internet and
//! refuses a hostname that resolves to loopback (`localhost`). Part 2: a real DeepSeek turn through
//! `saengharness harness run --json` calls `read_url` on the same page and gets its text back.
//! Needs internet and `DEEPSEEK_API_KEY` (env or `.dev/config.toml`).
//! Run: `cargo test --test all smoke_read_url:: -- --ignored --nocapture`.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use harness::tools::web::ReadUrl;
use serde_json::Value;

const PAGE: &str = "https://example.com/";

#[test]
#[ignore = "live: internet + z.ai GLM API"]
fn read_url_fetches_a_real_page_and_the_model_reads_it() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let started = Instant::now();
    let (page, local) = rt.block_on(async {
        let tool = ReadUrl::new();
        (
            tool.read(PAGE, 20_000).await,
            tool.read("http://localhost:9/", 20_000).await,
        )
    });
    println!(
        "--- direct {:.1}s\n{page}\n{local}",
        started.elapsed().as_secs_f64()
    );
    let page: Value = serde_json::from_str(&page).unwrap();
    assert_eq!(page["status"], 200, "{page}");
    assert_eq!(page["title"], "Example Domain", "{page}");
    assert!(
        page["text"].as_str().unwrap().contains("documentation"),
        "{page}"
    );
    let local: Value = serde_json::from_str(&local).unwrap();
    assert!(
        local["errorMessage"]
            .as_str()
            .unwrap()
            .starts_with("Host \"localhost\" resolves to a private or reserved address"),
        "{local}"
    );

    let tmp = tempfile::tempdir().unwrap();
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let prompt = format!(
        "Your first action must be a call to the read_url tool, once, with url \"{PAGE}\". Call \
         no other tool. Then reply with one line: the page title exactly as the tool returned it.\n"
    );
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
        .current_dir(tmp.path())
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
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
    println!(
        "--- harness {:.1}s {}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stdout.contains("\"read_url\""),
        "no read_url call:\n{stdout}"
    );
    assert!(stderr.contains("read_url: done"), "no done log:\n{stderr}");
    assert!(stdout.contains("Example Domain"), "{stdout}");
}

/// S5.27: every hop connects to the addresses its SSRF check saw (review M5.12r). A real
/// two-hop redirect (`http://github.com/` -> https) fetches through pinned clients; a host whose
/// check saw a public address never reaches the local listener a second lookup would return.
#[test]
#[ignore = "live: internet"]
fn read_url_pins_each_hop_to_the_checked_addresses() {
    use harness::tools::web::Dns;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let started = Instant::now();
    let page = rt.block_on(ReadUrl::new().read("http://github.com/", 2_000));
    let redirect_ms = started.elapsed().as_millis();
    let page: Value = serde_json::from_str(&page).unwrap();
    assert_eq!(page["status"], 200, "{page}");
    assert!(
        page["finalUrl"]
            .as_str()
            .unwrap()
            .starts_with("https://github.com"),
        "{page}"
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!(
        "http://localhost:{}/admin",
        listener.local_addr().unwrap().port()
    );
    let started = Instant::now();
    let rebound = rt.block_on(async {
        let tool = ReadUrl::with(None, Dns::Fixed(vec!["198.18.0.1".into()]));
        tokio::time::timeout(std::time::Duration::from_secs(2), tool.read(&url, 1000))
            .await
            .unwrap_or_else(|_| "connect to 198.18.0.1 still pending".into())
    });
    assert!(
        listener.accept().is_err(),
        "fetch reached the rebound local address"
    );
    println!(
        "redirect {redirect_ms} ms; rebinding probe {} ms: {rebound}",
        started.elapsed().as_millis()
    );
}
