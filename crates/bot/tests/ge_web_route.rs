//! `/ge/v1` route with a fake page (no browser).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::ge_web::page::PageError;
use bot::ge_web::route::{Api, Attach, Config, Driver, Fut, routes};
use serde_json::{Value, json};

#[derive(Default)]
struct Log {
    /// ("new_chat" | "model" | "send", text)
    events: Vec<(String, String)>,
    answers: Vec<Result<String, PageError>>,
    attaches: usize,
    attach_err: Option<PageError>,
}

struct Fake(Arc<Mutex<Log>>);

impl Driver for Fake {
    fn ensure_model<'a>(&'a mut self, label: &'a str) -> Fut<'a, Result<(), PageError>> {
        self.0
            .lock()
            .unwrap()
            .events
            .push(("model".into(), label.into()));
        Box::pin(async { Ok(()) })
    }
    fn new_chat(&mut self) -> Fut<'_, Result<(), PageError>> {
        self.0
            .lock()
            .unwrap()
            .events
            .push(("new_chat".into(), String::new()));
        Box::pin(async { Ok(()) })
    }
    fn send<'a>(&'a mut self, text: &'a str, _t: Duration) -> Fut<'a, Result<String, PageError>> {
        let mut log = self.0.lock().unwrap();
        log.events.push(("send".into(), text.into()));
        let answer = log.answers.remove(0);
        Box::pin(async move { answer })
    }
}

struct FakeAttach(Arc<Mutex<Log>>);

impl Attach for FakeAttach {
    fn attach(&self) -> Fut<'_, Result<Box<dyn Driver>, PageError>> {
        let mut log = self.0.lock().unwrap();
        log.attaches += 1;
        let out = match log.attach_err.take() {
            Some(e) => Err(e),
            None => Ok(Box::new(Fake(self.0.clone())) as Box<dyn Driver>),
        };
        Box::pin(async move { out })
    }
}

fn config(url: &str) -> Config {
    Config {
        enabled: true,
        url: url.into(),
        provider_name: String::new(),
        model_label: "Gemini 4 Neon".into(),
        answer_timeout_s: 5,
        min_gap_ms: 0,
        max_result_chars: 1000,
    }
}

async fn serve(log: Arc<Mutex<Log>>, cfg: Config) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api = Api::new(port, cfg, Arc::new(FakeAttach(log)));
    let app = routes(Arc::new(api));
    tokio::spawn(async move {
        // silent-ok: the server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    port
}

fn answers(list: &[&str]) -> Vec<Result<String, PageError>> {
    list.iter().map(|s| Ok(s.to_string())).collect()
}

async fn post(port: u16, body: Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/ge/v1/chat/completions"))
        .json(&body)
        .send()
        .await
        .unwrap()
}

const CALL: &str = "```tool_call\n{\"name\":\"read\",\"arguments\":{\"path\":\"a\"}}\n```";

fn tools() -> Value {
    json!([{"type": "function", "function": {"name": "read", "description": "d", "parameters": {}}}])
}

#[tokio::test]
async fn models_lists_the_one_model() {
    let port = serve(Arc::default(), config("https://x")).await;
    let v: Value = reqwest::get(format!("http://127.0.0.1:{port}/ge/v1/models"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["data"][0]["id"], "gemini-4-neon");
    assert_eq!(v["data"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn non_stream_text_answer_and_blank_url_503() {
    let log = Arc::new(Mutex::new(Log {
        answers: answers(&["Pong"]),
        ..Log::default()
    }));
    let port = serve(log.clone(), config("https://x")).await;
    let r = post(
        port,
        json!({"model": "gemini-4-neon", "messages": [{"role": "user", "content": "Ping"}]}),
    )
    .await;
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["choices"][0]["message"]["content"], "Pong");
    assert_eq!(v["choices"][0]["finish_reason"], "stop");
    let kinds: Vec<String> = log
        .lock()
        .unwrap()
        .events
        .iter()
        .map(|e| e.0.clone())
        .collect();
    assert_eq!(kinds, ["new_chat", "model", "send"]);

    let port = serve(Arc::default(), config("")).await;
    let r = post(port, json!({"messages": []})).await;
    assert_eq!(r.status(), 503);
}

#[tokio::test]
async fn stream_tool_call_ids_are_unique_across_turns_and_second_send_is_incremental() {
    let log = Arc::new(Mutex::new(Log {
        answers: answers(&[CALL, CALL]),
        ..Log::default()
    }));
    let port = serve(log.clone(), config("https://x")).await;
    let first = json!({"model": "gemini-4-neon", "stream": true, "tools": tools(),
        "messages": [{"role": "user", "content": "go"}]});
    let text = post(port, first).await.text().await.unwrap();
    assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
    assert!(
        text.contains("\"tool_calls\"") && text.contains("call_1_0"),
        "{text}"
    );
    assert!(text.contains("\"finish_reason\":\"tool_calls\""), "{text}");

    let second = json!({"model": "gemini-4-neon", "tools": tools(), "messages": [
        {"role": "user", "content": "go"},
        {"role": "assistant", "content": null, "tool_calls": [{"id": "call_1_0", "type": "function",
            "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}}]},
        {"role": "tool", "tool_call_id": "call_1_0", "name": "read", "content": "RESULT"}]});
    let v: Value = post(port, second).await.json().await.unwrap();
    assert_eq!(
        v["choices"][0]["message"]["tool_calls"][0]["id"],
        "call_2_0"
    );

    let log = log.lock().unwrap();
    let sends: Vec<&String> = log
        .events
        .iter()
        .filter(|e| e.0 == "send")
        .map(|e| &e.1)
        .collect();
    assert_eq!(sends.len(), 2);
    assert!(sends[0].contains("Available tools"));
    assert!(
        sends[1].contains("RESULT") && !sends[1].contains("Available tools"),
        "{}",
        sends[1]
    );
    assert_eq!(log.events.iter().filter(|e| e.0 == "new_chat").count(), 1);
    assert_eq!(log.attaches, 1);
}

#[tokio::test]
async fn a_malformed_tool_call_is_retried_once() {
    let bad = "```tool_call\n{not json\n```";
    let log = Arc::new(Mutex::new(Log {
        answers: answers(&[bad, CALL]),
        ..Log::default()
    }));
    let port = serve(log.clone(), config("https://x")).await;
    let v: Value = post(
        port,
        json!({"tools": tools(), "messages": [{"role": "user", "content": "go"}]}),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(
        v["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "read"
    );
    let log = log.lock().unwrap();
    let sends: Vec<_> = log.events.iter().filter(|e| e.0 == "send").collect();
    assert_eq!(sends.len(), 2);
    assert!(sends[1].1.contains("could not be parsed"));
}

#[tokio::test]
async fn signed_out_is_401_with_the_login_message() {
    let log = Arc::new(Mutex::new(Log {
        attach_err: Some(PageError::NotLoggedIn),
        ..Log::default()
    }));
    let port = serve(log, config("https://x")).await;
    let r = post(
        port,
        json!({"messages": [{"role": "user", "content": "x"}]}),
    )
    .await;
    assert_eq!(r.status(), 401);
    let v: Value = r.json().await.unwrap();
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("signed out in the bot's Chrome")
    );
}
