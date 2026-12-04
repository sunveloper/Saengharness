//! Live smoke S4.5 (docs/smoke-checks.md, docs/memory.md): the memory observer's HTTP tiers come
//! from `[provider_*]` sections (where `!key` saves a key), not only the old flat keys. The
//! `.dev/config.toml` keys are seeded into a temp config as provider sections (`profiles::seed`,
//! like boot), the settings are reloaded with no flat keys, then each tier `chain_specs` builds
//! answers one real call (DeepSeek, z.ai), and `build_links` puts them after the claude link.
//! Needs `.dev/config.toml` with `DEEPSEEK_API_KEY`, `[provider_zai]` (z.ai;
//! `smoke_harness_providers::zai`). Secrets are never printed. Costs two tiny HTTP calls.
//! Run: `cargo test --test all smoke_memory_chain:: -- --ignored --nocapture`.

use std::path::Path;

use common::config;
use memory::observer::{HttpLink, Link, LinkId, build_links, chain_specs};

#[test]
#[ignore = "live: real DeepSeek + z.ai calls; run with --ignored"]
fn provider_sections_feed_the_http_tiers() {
    let dev_file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    let _dev = config::load(&dev_file, |_| None).expect(".dev/config.toml: the owner copies it");
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("config.toml");
    let value = crate::dev_keys::deepseek_key();
    // The retired flat line, as an unmigrated file has it: boot's seed moves it.
    crate::dev_keys::write_flat(&file, &value);
    let seeding = config::load(&file, |_| None).unwrap();
    let seeded = bot::profiles::seed(&file, &seeding).unwrap();
    crate::smoke_harness_providers::add_zai(&file);
    println!("seeded profiles: {seeded:?}");

    // No flat keys any more: every tier must come from the provider sections.
    let settings = config::load(&file, |_| None).unwrap();
    assert!(settings.get(crate::dev_keys::DEEPSEEK).is_none());
    let specs = chain_specs(&settings);
    let links: Vec<LinkId> = specs.iter().map(|s| s.link).collect();
    assert_eq!(
        links,
        [LinkId::DeepSeek, LinkId::Zai],
        "tiers from [provider_*]"
    );
    // The bot's chain: claude first, then every HTTP tier whose client builds.
    let built = build_links(
        &settings,
        &common::process::ProgramInputs::default(),
        &tmp.path().join("observer"),
        std::sync::Arc::new(Vec::new),
    )
    .unwrap();
    let built: Vec<LinkId> = built.iter().map(|l| l.id()).collect();
    assert_eq!(built, [LinkId::Claude, LinkId::DeepSeek, LinkId::Zai]);

    let rt = tokio::runtime::Runtime::new().unwrap();
    for spec in &specs {
        let link = HttpLink::new(spec, 256).unwrap();
        let start = std::time::Instant::now();
        let reply = rt
            .block_on(link.call("Answer with one word.", "Say ok."))
            .unwrap_or_else(|e| panic!("{}: {e:?}", spec.link.name()));
        println!(
            "{} {} -> {} chars in {:?}",
            spec.link.name(),
            spec.base_url,
            reply.len(),
            start.elapsed()
        );
        assert!(
            !reply.trim().is_empty(),
            "{}: empty reply",
            spec.link.name()
        );
    }
}

/// One-shot-per-connection HTTP stub on 127.0.0.1: answers every request with `status`/`body`.
fn stub(status: u16, body: String) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut data = Vec::new();
            let mut buf = [0u8; 4096];
            let (head_end, length) = loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0, "request cut short");
                data.extend_from_slice(&buf[..n]);
                if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&data[..at]).to_lowercase();
                    let length: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map_or(0, |v| v.trim().parse().unwrap());
                    break (at + 4, length);
                }
            };
            while data.len() < head_end + length {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0, "body cut short");
                data.extend_from_slice(&buf[..n]);
            }
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    base
}

#[test]
#[ignore = "live: real config file, real HTTP over loopback, real clock; run with --ignored"]
fn observer_falls_back_over_real_http_and_holds_the_failed_link() {
    use memory::observer::{
        ChainSpec, ObserveRequest, Observer, ObserverConfig, Outcome, SystemClock, ToolEvent,
    };
    use std::sync::Arc;
    use std::time::Duration;

    let observation = "<observation><type>discovery</type><title>found it</title></observation>";
    let ok_body = serde_json::json!({
        "id": "c1",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": observation}, "finish_reason": "stop"}],
    })
    .to_string();
    let denied = stub(401, r#"{"error":{"message":"bad key"}}"#.to_string());
    let good = stub(200, ok_body);

    // The z.ai tier is read from a real `[provider_zai]` section pointing at the 401 stub.
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("config.toml");
    std::fs::write(
        &file,
        format!("[provider_zai]\nbase_url = \"{denied}\"\napi_key = \"k\"\n"),
    )
    .unwrap();
    let settings = config::load(&file, |_| None).unwrap();
    let mut specs = chain_specs(&settings);
    assert_eq!(specs.len(), 1);
    assert_eq!(
        (specs[0].link, specs[0].base_url.as_str()),
        (LinkId::Zai, denied.as_str())
    );
    specs.push(ChainSpec {
        link: LinkId::DeepSeek,
        model: LinkId::DeepSeek.name().to_string(),
        base_url: good,
        api_key: "k".to_string(),
    });
    let links: Vec<Box<dyn Link>> = specs
        .iter()
        .map(|s| Box::new(HttpLink::new(s, 256).unwrap()) as Box<dyn Link>)
        .collect();
    let mut cfg = ObserverConfig::from_settings(&settings);
    cfg.llm_timeout = Duration::from_secs(10);
    let observer = Observer::new(links, Arc::new(SystemClock), cfg);

    let request = ObserveRequest {
        user_prompt: "fix the parser".to_string(),
        prompt_number: 1,
        prior_context: String::new(),
        event: ToolEvent {
            tool_name: "Bash".to_string(),
            tool_input: r#"{"cmd":"ls"}"#.to_string(),
            tool_output: r#"{"output":"a.rs"}"#.to_string(),
            created_at_epoch_ms: 1_790_000_000_000,
            cwd: None,
        },
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let start = std::time::Instant::now();
    let out = rt.block_on(observer.observe(&request)).unwrap();
    println!("observe -> {out:?} in {:?}", start.elapsed());
    let Outcome::Parsed { parsed, link } = out else {
        panic!("expected parsed")
    };
    assert_eq!(link, LinkId::DeepSeek);
    assert_eq!(parsed.observations[0].title.as_deref(), Some("found it"));
    // the 401 link is held for the auth window, read off the real clock
    let held = observer.held_until(LinkId::Zai).expect("zai held");
    let left = held.saturating_duration_since(std::time::Instant::now());
    assert!(
        left > Duration::from_secs(14 * 60) && left <= Duration::from_secs(15 * 60),
        "{left:?}"
    );
    assert_eq!(observer.held_until(LinkId::DeepSeek), None);
}

/// Live: the observer's claude link runs the real `claude -p --model haiku` (locked-down argv,
/// prompt on stdin, kill-on-close job) and returns its reply; a second link with a timeout far
/// below the CLI's start-up is killed at the timeout and reports a transport failure.
#[test]
#[ignore = "live: one real `claude -p --model haiku` call; run with --ignored"]
fn claude_link_runs_the_real_cli_and_kills_it_at_the_timeout() {
    use memory::observer::{ClaudeLink, FailureKind};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir().unwrap();
    let inputs = common::process::ProgramInputs::default();
    let rt = tokio::runtime::Runtime::new().unwrap();

    let link = ClaudeLink::new(
        inputs.clone(),
        &tmp.path().join("observer"),
        Duration::from_secs(120),
        Arc::new(Vec::new),
    )
    .unwrap();
    assert_eq!(link.id(), LinkId::Claude);
    let start = Instant::now();
    let reply = rt
        .block_on(link.call("Answer with one word.", "Say ok."))
        .unwrap_or_else(|e| panic!("claude: {e:?}"));
    println!("claude -> {reply:?} in {:?}", start.elapsed());
    assert!(!reply.trim().is_empty(), "empty reply");

    let hasty = ClaudeLink::new(
        inputs,
        &tmp.path().join("observer2"),
        Duration::from_millis(200),
        Arc::new(Vec::new),
    )
    .unwrap();
    let start = Instant::now();
    let failure = rt
        .block_on(hasty.call("Answer with one word.", "Say ok."))
        .unwrap_err();
    println!("hasty -> {failure:?} in {:?}", start.elapsed());
    assert_eq!(failure.kind, FailureKind::Transport);
    assert_eq!(failure.message, "claude timed out after 200 ms");
}
