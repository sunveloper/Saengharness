//! Observer HTTP link: the one-shot chat call, the status-to-failure mapping and the chain
//! `build_links` assembles. A local in-process HTTP server stands in for DeepSeek / z.ai.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use memory::observer::{ChainSpec, FailureKind, HttpLink, Link, LinkId, build_links};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// One recorded request: its header block (lowercase) and its JSON body.
type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Serves `replies` (status, body) in order, one per connection; returns the base URL.
async fn serve(replies: Vec<(u16, String)>) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let replies = Arc::new(Mutex::new(VecDeque::from(replies)));
    let record = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (head, body) = read_request(&mut socket).await;
            assert!(head.starts_with("post /v1/chat/completions "), "{head}");
            record
                .lock()
                .unwrap()
                .push((head, serde_json::from_slice(&body).unwrap()));
            let (status, body) = replies.lock().unwrap().pop_front().expect("scripted reply");
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    });
    (base, seen)
}

async fn read_request(socket: &mut TcpStream) -> (String, Vec<u8>) {
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    let head_end = loop {
        let read = socket.read(&mut buffer).await.unwrap();
        assert!(read > 0, "request cut short");
        data.extend_from_slice(&buffer[..read]);
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&data[..head_end]).to_lowercase();
    let length: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .map_or(0, |v| v.trim().parse().unwrap());
    while data.len() < head_end + length {
        let read = socket.read(&mut buffer).await.unwrap();
        assert!(read > 0, "body cut short");
        data.extend_from_slice(&buffer[..read]);
    }
    (head, data[head_end..head_end + length].to_vec())
}

fn spec(link: LinkId, base_url: &str) -> ChainSpec {
    ChainSpec {
        link,
        model: link.name().to_string(),
        base_url: base_url.to_string(),
        api_key: "test-key".to_string(),
    }
}

fn completion(content: &str) -> (u16, String) {
    let body = json!({
        "id": "c1",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
    });
    (200, body.to_string())
}

fn api_error(status: u16, message: &str) -> (u16, String) {
    (status, json!({"error": {"message": message}}).to_string())
}

#[tokio::test]
async fn call_sends_one_chat_request_and_strips_think() {
    let (base, seen) = serve(vec![completion("<think>plan</think><observation/>")]).await;
    let link = HttpLink::new(&spec(LinkId::Zai, &base), 512).unwrap();
    assert_eq!(link.id(), LinkId::Zai);

    let reply = link.call("SYSTEM", "USER").await.unwrap();
    assert_eq!(reply, "<observation/>");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let (head, body) = &seen[0];
    assert!(head.contains("authorization: bearer test-key"), "{head}");
    assert_eq!(body["model"], "glm-5.3-flash");
    assert_eq!(body["max_tokens"], 512);
    assert_eq!(
        body["messages"],
        json!([
            {"role": "system", "content": "SYSTEM"},
            {"role": "user", "content": [{"type": "text", "text": "USER"}]},
        ])
    );
    assert!(body.get("tools").is_none(), "{body}");
}

#[tokio::test]
async fn status_then_text_picks_the_failure_kind() {
    let cases = [
        (api_error(401, "invalid api key"), FailureKind::Auth),
        (api_error(403, "forbidden"), FailureKind::Auth),
        (api_error(429, "slow down"), FailureKind::Quota),
        (
            api_error(400, "This model's maximum context length is 8192 tokens"),
            FailureKind::ContextOverflow,
        ),
        (api_error(400, "unknown parameter"), FailureKind::Other),
    ];
    for (reply, kind) in cases {
        let message = reply.1.clone();
        let (base, seen) = serve(vec![reply]).await;
        let link = HttpLink::new(&spec(LinkId::DeepSeek, &base), 64).unwrap();
        let failure = link.call("s", "u").await.unwrap_err();
        assert_eq!(failure.kind, kind, "{message} -> {failure:?}");
        assert!(!failure.message.is_empty());
        // retries live in the chain: the client tried once, even on a retryable 429
        assert_eq!(seen.lock().unwrap().len(), 1, "{message}");
    }
}

#[tokio::test]
async fn refused_connect_is_transport() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    drop(listener);
    let link = HttpLink::new(&spec(LinkId::DeepSeek, &base), 64).unwrap();
    let failure = link.call("s", "u").await.unwrap_err();
    assert_eq!(failure.kind, FailureKind::Transport, "{failure:?}");
}

#[test]
fn bad_base_url_is_a_client_error() {
    assert!(HttpLink::new(&spec(LinkId::Zai, "not a url"), 64).is_err());
}

fn settings(file: &std::path::Path, text: &str) -> common::config::Settings {
    std::fs::write(file, text).unwrap();
    common::config::load(file, |_| None).unwrap()
}

fn ids(links: &[Box<dyn Link>]) -> Vec<LinkId> {
    links.iter().map(|l| l.id()).collect()
}

#[test]
fn build_links_claude_first_then_keyed_tiers() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("observer");
    let account: memory::observer::AccountEnv = Arc::new(Vec::new);
    let inputs = common::process::ProgramInputs::default();

    // no provider sections: claude only, its settings file written under `work_dir`
    let bare = settings(&dir.path().join("config.toml"), "");
    let links = build_links(&bare, &inputs, &work, account.clone()).unwrap();
    assert_eq!(ids(&links), [LinkId::Claude]);
    assert!(work.join("observer_settings.json").is_file());

    let both = settings(
        &dir.path().join("config.toml"),
        "[provider_ds]\nbase_url = \"https://api.deepseek.com/\"\napi_key = \"pk\"\n\
         [provider_zai]\nbase_url = \"https://api.z.ai/api/paas/v4/\"\napi_key = \"pz\"\n",
    );
    let links = build_links(&both, &inputs, &work, account.clone()).unwrap();
    assert_eq!(ids(&links), [LinkId::Claude, LinkId::DeepSeek, LinkId::Zai]);

    // a tier whose client cannot be built is left out, the rest stay
    let broken = settings(
        &dir.path().join("config.toml"),
        "[provider_ds]\nbase_url = \"https://api.deepseek.com/\"\napi_key = \"pk\"\n\
         [provider_zai]\nbase_url = \"not a url\"\napi_key = \"pz\"\n",
    );
    let links = build_links(&broken, &inputs, &work, account).unwrap();
    assert_eq!(ids(&links), [LinkId::Claude, LinkId::DeepSeek]);
}
