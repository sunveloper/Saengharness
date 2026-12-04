//! Live smoke S11.14 (docs/smoke-checks.md, docs/llm.md): the real `LlmClient` against a host that
//! never resolves (RFC 2606 `.invalid`, a real OS DNS lookup) retries the connect like a refused
//! socket — job 28bf00ca (2026-10-29) died on its first `dns error` — and ends in
//! `Failed after 3 attempts` after the 2 s + 4 s backoff. No account, no key.
//! Run: `cargo test --test all smoke_llm_dns_retry:: -- --ignored --nocapture`.

use std::time::Instant;

use common::llm::{CallOptions, ChatRequest, ClientConfig, LlmClient, Message};

#[test]
#[ignore = "live: real DNS lookups; run with --ignored"]
fn an_unresolvable_host_is_retried_then_reported() {
    let config =
        ClientConfig::openai_compatible("http://saengharness-dns-probe.invalid/v1", None, "m")
            .unwrap();
    let client = LlmClient::new(config).unwrap();
    let request = ChatRequest {
        messages: vec![Message::User("hi".to_owned())],
        ..ChatRequest::default()
    };
    let started = Instant::now();
    // `generate` and the stream connect share `with_retries` and `transport_error`.
    let error = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(client.generate(&request, CallOptions::default()))
        .expect_err("an unresolvable host must fail")
        .to_string();
    let waited = started.elapsed();
    println!("{waited:?}: {error}");
    assert!(error.starts_with("Failed after 3 attempts"), "{error}");
    assert!(error.contains("dns error"), "{error}");
    assert!(waited.as_secs() >= 6, "2 s + 4 s backoff, got {waited:?}");
}
