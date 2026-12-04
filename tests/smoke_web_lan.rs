//! Live smoke (docs/web-routes.md#lan): the real web server (`memory_api::start_with` + `/docs`)
//! on `0.0.0.0`, reached over a real socket from loopback and from this machine's LAN address
//! (the TCP peer is then the LAN IP, not loopback). Checks: loopback `/docs` needs no password;
//! LAN `/docs` asks for `lan_password` (401 + Basic challenge) and opens with it; LAN memory API is
//! 403 even with the password; loopback memory API still reaches its bearer guard (401).
//! Unverified here: a second machine (same code path: peer IP is all the gate reads) and the
//! Windows Firewall prompt. Needs a LAN address (default route).
//! Run: `cargo test --test all smoke_web_lan:: -- --ignored --nocapture`.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

use base64::Engine;

const PASSWORD: &str = "smoke-lan-pw";

/// The address the default route leaves from (no packet is sent).
fn lan_ip() -> IpAddr {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    socket.connect(("192.0.2.1", 80)).unwrap();
    let ip = socket.local_addr().unwrap().ip();
    assert!(
        !ip.is_loopback() && !ip.is_unspecified(),
        "no LAN address: {ip}"
    );
    ip
}

#[tokio::test]
#[ignore = "live: binds 0.0.0.0 and connects over this machine's LAN address"]
async fn the_web_server_answers_loopback_freely_and_the_lan_behind_the_password() {
    let dir = tempfile::tempdir().unwrap();
    let settings = common::config::load(&dir.path().join("config.toml"), |k| {
        (k == "SAENGHARNESS_LAN_PASSWORD").then(|| PASSWORD.to_owned())
    })
    .unwrap();
    let server =
        bot::memory_api::start_with(&settings, &dir.path().join("saengharness.db"), |port| {
            bot::web_docs::routes(port)
        })
        .unwrap()
        .expect("memory db opens");
    tokio::spawn(server);
    let port: u16 = bot::memory_api::endpoint()
        .unwrap()
        .url
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let lan = lan_ip();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("owner:{PASSWORD}"))
    );

    let local = client
        .get(format!("http://127.0.0.1:{port}/docs"))
        .send()
        .await
        .unwrap();
    println!("web-lan: loopback /docs = {}", local.status());
    assert_eq!(local.status(), 200);
    assert!(
        local
            .text()
            .await
            .unwrap()
            .contains("<code>/api/tasks</code>")
    );

    let asked = client
        .get(format!("http://{lan}:{port}/docs"))
        .send()
        .await
        .unwrap();
    println!(
        "web-lan: {lan} /docs no password = {} {:?}",
        asked.status(),
        asked.headers().get("www-authenticate")
    );
    assert_eq!(asked.status(), 401);
    assert!(asked.headers().contains_key("www-authenticate"));

    let opened = client
        .get(format!("http://{lan}:{port}/docs"))
        .header("authorization", &basic)
        .send()
        .await
        .unwrap();
    println!("web-lan: {lan} /docs with password = {}", opened.status());
    assert_eq!(opened.status(), 200);

    let memory = client
        .get(format!(
            "http://{lan}:{port}/api/memory/observations/by-file?path=x"
        ))
        .header("authorization", &basic)
        .send()
        .await
        .unwrap();
    println!("web-lan: {lan} memory API = {}", memory.status());
    assert_eq!(memory.status(), 403);

    let local_memory = client
        .get(format!(
            "http://127.0.0.1:{port}/api/memory/observations/by-file?path=x"
        ))
        .send()
        .await
        .unwrap();
    println!(
        "web-lan: loopback memory API, no bearer = {}",
        local_memory.status()
    );
    assert_eq!(local_memory.status(), 401);
}
