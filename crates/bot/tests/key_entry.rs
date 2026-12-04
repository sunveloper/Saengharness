//! `!key <provider>`: the key card, the Discord modal, the one-shot LAN link and the `/models`
//! probe that gates every save (docs/harness.md#key-entry).

use crate::fake;

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use bot::dispatch::Incoming;
use bot::key_entry::{self, KeyEntry, Links};
use bot::router::Click;
use fake::*;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const OWNER: u64 = 42;
const CARD: u64 = 1001;

/// A fake OpenAI-compatible `/v1/models`: `Bearer good` gets two models, anything else 401.
async fn models_server(delay: Duration) -> String {
    let app = axum::Router::new().route(
        "/v1/models",
        axum::routing::get(move |headers: HeaderMap| async move {
            tokio::time::sleep(delay).await;
            let auth = headers.get("authorization").and_then(|v| v.to_str().ok());
            if auth.is_some_and(|auth| auth.starts_with("Bearer good")) {
                (
                    StatusCode::OK,
                    r#"{"object":"list","data":[{"id":"a"},{"id":"b"}]}"#,
                )
            } else {
                (StatusCode::UNAUTHORIZED, "{}")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

struct Rig {
    fake: Arc<Fake>,
    keys: Arc<KeyEntry>,
    config: PathBuf,
    _dir: tempfile::TempDir,
}

fn config_text(base: &str, key: &str) -> String {
    format!(
        "# owner notes stay\n[anvil]\ndefault_profile = \"a\"\n\n[provider_box]\nbase_url = \"{base}\"\napi_key = \"{key}\"\n\n[provider_other]\nbase_url = \"http://127.0.0.1:9/v1\"\n\n[profile_a]\nprovider = \"box\"\nmodel = \"m\"\n"
    )
}

fn rig(base: &str, key: &str) -> Rig {
    let fake = Fake::new();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(&config, config_text(base, key)).unwrap();
    let bind: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let keys = Arc::new(KeyEntry::new(
        new_queue(&fake),
        config.clone(),
        Some(Id::new(OWNER)),
        bind,
    ));
    Rig {
        fake,
        keys,
        config,
        _dir: dir,
    }
}

fn incoming(content: &str, author: u64) -> Incoming {
    Incoming {
        id: Id::new(900),
        channel: Id::new(CHANNEL),
        parent: None,
        author: Id::new(author),
        own: false,
        content: content.to_owned(),
        material: false,
        title: None,
    }
}

fn click(action: &str, values: &[&str]) -> Click {
    Click {
        custom_id: format!("saengharness:key:{action}"),
        user: Some(Id::new(OWNER)),
        channel: Some(channel()),
        parent: None,
        interaction: interaction(Some(msg(CARD))),
        components: Vec::new(),
        v2: false,
        values: values.iter().map(|v| v.to_string()).collect(),
    }
}

fn custom_ids(components: &[Component]) -> Vec<String> {
    let mut ids = Vec::new();
    for component in components {
        match component {
            Component::ActionRow(row) => ids.extend(custom_ids(&row.components)),
            Component::Button(button) => ids.extend(button.custom_id.clone()),
            _ => {}
        }
    }
    ids
}

/// The posted LAN URL, its host swapped to loopback (the test listener binds 127.0.0.1).
fn link_url(text: &str) -> String {
    let start = text.find("http://").expect("no link in reply");
    let url: String = text[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '`' && *c != '>')
        .collect();
    let path = &url[url.find("/key/").unwrap()..];
    let port = url["http://".len()..url.find("/key/").unwrap()]
        .rsplit(':')
        .next()
        .unwrap()
        .to_owned();
    format!("http://127.0.0.1:{port}{path}")
}

#[tokio::test]
async fn probe_counts_the_models_on_2xx() {
    let base = models_server(Duration::ZERO).await;
    let http = reqwest::Client::new();
    let count = key_entry::probe(&http, &format!("{base}/"), "good", Duration::from_secs(5)).await;
    assert_eq!(count, Ok(2));
}

#[tokio::test]
async fn probe_reports_the_http_status() {
    let base = models_server(Duration::ZERO).await;
    let http = reqwest::Client::new();
    let err = key_entry::probe(&http, &base, "bad", Duration::from_secs(5))
        .await
        .unwrap_err();
    assert_eq!(err, "HTTP 401");
}

#[tokio::test]
async fn probe_gives_up_at_the_timeout() {
    let base = models_server(Duration::from_secs(10)).await;
    let http = reqwest::Client::new();
    let started = Instant::now();
    let result = key_entry::probe(&http, &base, "good", Duration::from_millis(200)).await;
    assert!(result.is_err(), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_link_token_works_once_and_expires() {
    let mut links = Links::default();
    let t0 = Instant::now();
    let once = links.mint("box", CHANNEL, t0);
    assert_eq!(once.len(), 64);
    assert!(once.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(
        links.peek(&once, t0).map(|l| l.provider.as_str()),
        Some("box")
    );
    let taken = links.take(&once, t0).unwrap();
    assert_eq!((taken.provider.as_str(), taken.channel), ("box", CHANNEL));
    assert!(links.take(&once, t0).is_none(), "second use");

    let late = links.mint("box", CHANNEL, t0);
    assert_ne!(late, once);
    assert!(links.live(t0));
    let after = t0 + key_entry::TTL + Duration::from_secs(1);
    assert!(links.peek(&late, after).is_none());
    assert!(links.take(&late, after).is_none());
    assert!(!links.live(after));
}

#[tokio::test]
async fn an_unknown_provider_lists_the_names() {
    let rig = rig("http://127.0.0.1:9/v1", "");
    assert!(rig.keys.command(&incoming("!key nope", OWNER)).await);
    let sent = rig.fake.lock().sent_contents();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("❌"), "{}", sent[0]);
    assert!(
        sent[0].contains("box") && sent[0].contains("other"),
        "{}",
        sent[0]
    );
}

#[tokio::test]
async fn other_commands_and_strangers_get_no_card() {
    let rig = rig("http://127.0.0.1:9/v1", "");
    assert!(!rig.keys.command(&incoming("!keys box", OWNER)).await);
    assert!(rig.keys.command(&incoming("!key box", 99)).await);
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 1);
    let ids = custom_ids(&state.sent[0].1.components);
    assert!(
        !ids.iter().any(|id| id.starts_with("saengharness:key:")),
        "{ids:?}"
    );
    assert!(state.sent[0].1.content.starts_with("⛔"));
}

#[tokio::test]
async fn the_card_says_a_key_is_set_but_never_shows_it() {
    let rig = rig("http://127.0.0.1:9/v1", SECRET);
    assert!(rig.keys.command(&incoming("!key box", OWNER)).await);
    let state = rig.fake.lock();
    let (_, card) = &state.sent[0];
    assert!(card.content.contains("ตั้งแล้ว"), "{}", card.content);
    assert!(!format!("{card:?}").contains(SECRET));
    assert_eq!(
        custom_ids(&card.components),
        ["saengharness:key:modal:box", "saengharness:key:link:box"]
    );
}

#[tokio::test]
async fn the_modal_button_opens_one_key_field() {
    let rig = rig("http://127.0.0.1:9/v1", "");
    rig.keys.click(click("modal:box", &[])).await;
    let state = rig.fake.lock();
    assert_eq!(state.modals.len(), 1);
    assert_eq!(state.modals[0].custom_id, "saengharness:key:submit:box");
    assert!(state.sent.is_empty());
}

#[tokio::test]
async fn a_good_modal_key_writes_only_api_key() {
    let base = models_server(Duration::ZERO).await;
    let rig = rig(&base, "");
    let before = fs::read_to_string(&rig.config).unwrap();
    rig.keys
        .click(click("submit:box", &["  good-m10-5-modal  "]))
        .await;
    let after = fs::read_to_string(&rig.config).unwrap();
    assert_eq!(
        after,
        before.replace("api_key = \"\"", "api_key = \"good-m10-5-modal\"")
    );
    let line = common::redact::global().redact("key=good-m10-5-modal");
    assert!(!line.contains("good-m10-5-modal"), "{line}");
    let sent = rig.fake.lock().sent_contents();
    assert_eq!(sent, ["✅ บันทึก key ของ box แล้ว (models: 2)"]);
    assert_eq!(rig.fake.lock().defers, 1);
}

#[tokio::test]
async fn a_bad_modal_key_is_not_saved() {
    let base = models_server(Duration::ZERO).await;
    let rig = rig(&base, "old");
    let before = fs::read_to_string(&rig.config).unwrap();
    rig.keys.click(click("submit:box", &["bad"])).await;
    assert_eq!(fs::read_to_string(&rig.config).unwrap(), before);
    let sent = rig.fake.lock().sent_contents();
    assert_eq!(sent, ["❌ box: key ใช้ไม่ได้ (HTTP 401)"]);
}

#[tokio::test]
async fn the_lan_form_saves_once_then_404s_and_closes() {
    let base = models_server(Duration::ZERO).await;
    let rig = rig(&base, "");
    rig.keys.click(click("link:box", &[])).await;
    rig.keys.click(click("link:box", &[])).await;
    let sent = rig.fake.lock().sent_contents();
    assert_eq!(sent.len(), 2, "{sent:?}");
    let (first, second) = (link_url(&sent[0]), link_url(&sent[1]));
    assert!(rig.keys.is_listening());

    let http = reqwest::Client::new();
    let get = http.get(&first).send().await.unwrap();
    assert_eq!(get.status(), 200);
    assert!(get.text().await.unwrap().contains("<form"));

    let post = |url: String, body: &'static str| {
        http.post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
    };
    let saved = post(first.clone(), "key=good-m10-5-lan").await.unwrap();
    assert_eq!(saved.status(), 200);
    assert!(saved.text().await.unwrap().contains("✅"));
    assert!(
        fs::read_to_string(&rig.config)
            .unwrap()
            .contains("api_key = \"good-m10-5-lan\"")
    );
    assert_eq!(http.get(&first).send().await.unwrap().status(), 404);
    assert!(rig.keys.is_listening(), "the second token is still live");

    let refused = post(second.clone(), "key=bad").await.unwrap();
    assert!(refused.text().await.unwrap().contains("HTTP 401"));
    let deadline = Instant::now() + Duration::from_secs(3);
    while rig.keys.is_listening() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!rig.keys.is_listening());
    let fresh = reqwest::Client::new();
    assert!(
        fresh.get(&second).send().await.is_err(),
        "listener still up"
    );

    let posted = rig.fake.lock().sent_contents();
    assert_eq!(posted.len(), 4, "{posted:?}");
    assert_eq!(posted[2], "✅ บันทึก key ของ box แล้ว (models: 2)");
    assert_eq!(posted[3], "❌ box: key ใช้ไม่ได้ (HTTP 401)");
    assert!(!posted.iter().any(|line| line.contains("good")));
}
