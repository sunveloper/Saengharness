//! Scrubber tests. The scrubber lives in `common::redact::scrub` because the redactor runs it after the value pass.

use common::redact::scrub;

#[test]
fn scrubber_redacts_known_shapes() {
    // The base cases, plus openai-key, github-pat, google-key and discord-token.
    let cases = [
        (format!("sk-ant-api03-{}", "a".repeat(40)), "anthropic-key"),
        (format!("ghp_{}", "b".repeat(36)), "github-token"),
        ("xoxb-123456789012-abcdefghijkl".to_owned(), "slack-token"),
        ("AKIAIOSFODNN7EXAMPLE".to_owned(), "aws-key-id"),
        ("Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6".to_owned(), "bearer"),
        (
            "postgresql://admin:hunter2@db.internal:5432/app".to_owned(),
            "conn-string",
        ),
        (format!("sk-proj-{}", "d".repeat(24)), "openai-key"),
        (format!("github_pat_{}", "e".repeat(50)), "github-pat"),
        (format!("AIza{}", "f".repeat(35)), "google-key"),
        (
            format!("MTIzNDU2Nzg5MDEyMzQ1Njc4.GaBcDe.{}", "g".repeat(27)),
            "discord-token",
        ),
    ];
    for (secret, kind) in cases {
        let (cleaned, hits) = scrub(&format!("the agent printed {secret} to stdout"));
        assert!(hits >= 1, "{kind}: no hit in {cleaned}");
        assert!(!cleaned.contains(&secret), "{kind}: {cleaned}");
        assert!(
            cleaned.contains(&format!("[redacted:{kind}]")),
            "{kind}: {cleaned}"
        );
    }
}

#[test]
fn scrubber_redacts_the_wider_fixed_shapes() {
    // Made-up values built from repeats; one per P22 shape.
    let a = |c: &str, n: usize| c.repeat(n);
    let cases = [
        (
            format!("eyJ{}.eyJ{}.{}", a("a", 12), a("b", 12), a("c", 20)),
            "jwt",
        ),
        (
            format!(
                "-----BEGIN RSA PRIVATE KEY-----\n{}\n{}\n-----END RSA PRIVATE KEY-----",
                a("Q", 64),
                a("z", 64)
            ),
            "private-key",
        ),
        (format!("sk_live_{}", a("d", 24)), "stripe-key"),
        (format!("rk_live_{}", a("d", 24)), "stripe-key"),
        (format!("sk_test_{}", a("d", 24)), "stripe-key"),
        (format!("glpat-{}", a("e", 20)), "gitlab-token"),
        (format!("hf_{}", a("f", 34)), "huggingface-token"),
        (format!("npm_{}", a("g", 36)), "npm-token"),
        (format!("ya29.{}", a("h", 30)), "google-oauth-token"),
        (format!("SG.{}.{}", a("i", 22), a("j", 43)), "sendgrid-key"),
    ];
    for (secret, kind) in cases {
        let (cleaned, hits) = scrub(&format!("printed {secret} here"));
        assert_eq!(hits, 1, "{kind}: {cleaned}");
        assert_eq!(cleaned, format!("printed [redacted:{kind}] here"), "{kind}");
    }
}

#[test]
fn scrubber_redacts_url_password_only_and_cookie_values() {
    assert_eq!(
        scrub("git clone https://bob:hunter22@example.com/r.git"),
        (
            "git clone https://bob:[redacted:url-password]@example.com/r.git".to_owned(),
            1
        )
    );
    assert_eq!(
        scrub("Cookie: sid=abc123; theme=dark\nHost: x"),
        ("Cookie: [redacted:cookie]\nHost: x".to_owned(), 1)
    );
    assert_eq!(
        scrub("set-cookie: sid=abc123; Path=/; HttpOnly").0,
        "set-cookie: [redacted:cookie]"
    );
}

#[test]
fn scrubber_wider_shapes_leave_ordinary_code_alone() {
    let code = concat!(
        "let eyJ = 1;\n",
        "use hf_layer::Layer; let hf_x = npm_config_cache;\n",
        "const T = 'eyJ.short.x'; let s = \"sk_live_\";\n",
        "fetch('https://example.com:8080/path?x=1'); http://user@host/a\n",
        "// cookie: see docs, set-cookie header\n",
        "let ya29 = SG.a.b; glpat-short; npm_abc\n",
        "-----BEGIN PUBLIC KEY----- not private\n",
    );
    assert_eq!(scrub(code), (code.to_owned(), 0));
}

#[test]
fn keyed_scrub_forms_and_guards() {
    use common::redact::scrub_keyed;
    let (out, hits) = scrub_keyed(concat!(
        "DB_PASSWORD=hunter2hunter2\n",
        "{\"client_secret\": \"abcd1234efgh\", \"name\": \"abcd1234efgh\"}\n",
        "GET /cb?api_token=zzzz9999yyyy&x=1\n",
        "MY_SECRET=short\nMY_TOKEN=12345678901\nMY_KEY=$HOME_VALUE_X\nOTHER=abcdefghijkl\n",
    ));
    assert_eq!(hits, 3, "{out}");
    assert!(out.contains("DB_PASSWORD=[redacted:env]"), "{out}");
    assert!(
        out.contains("\"client_secret\": \"[redacted:env]\""),
        "{out}"
    );
    assert!(out.contains("\"name\": \"abcd1234efgh\""), "{out}");
    assert!(out.contains("api_token=[redacted:env]&x=1"), "{out}");
    assert!(
        out.contains(
            "MY_SECRET=short\nMY_TOKEN=12345678901\nMY_KEY=$HOME_VALUE_X\nOTHER=abcdefghijkl"
        ),
        "{out}"
    );
}

#[test]
fn scrubber_leaves_ordinary_code_alone() {
    // A pattern that eats real content corrupts the history it is protecting.
    let code = concat!(
        "def run():\n",
        "    key = os.environ['OPENAI_API_KEY']\n",
        "    return requests.get(url, headers={'Authorization': auth})\n",
        "# ask the user for AZDO_PAT=<your-token> in .env.example\n",
        "DISCORD_BOT_TOKEN=os.getenv('DISCORD_BOT_TOKEN')\n",
    );
    assert_eq!(scrub(code), (code.to_owned(), 0));
}

#[test]
fn scrubber_redacts_a_secret_env_value_but_keeps_the_name() {
    assert_eq!(
        scrub("AZDO_PAT=abcd1234efgh5678ijkl"),
        ("AZDO_PAT=[redacted:env]".to_owned(), 1)
    );
}

#[test]
fn scrubber_redacts_search_provider_keys() {
    // The web_search provider keys live in config.toml like any other secret.
    let (cleaned, hits) = scrub(concat!(
        "SERPAPI_API_KEY=1122334455667788\n",
        "SERPER_API_KEY=c0b562583e9814e450\nCERAMIC_API_KEY=abcd1234efgh5678",
    ));
    assert_eq!(hits, 3);
    assert_eq!(
        cleaned,
        concat!(
            "SERPAPI_API_KEY=[redacted:env]\n",
            "SERPER_API_KEY=[redacted:env]\nCERAMIC_API_KEY=[redacted:env]",
        )
    );
}

#[test]
fn a_placeholder_beside_a_real_secret_counts_once() {
    // The count must track redactions, not matches: a placeholder left alone is no hit.
    let text = [
        "AZDO_PAT=<your-token>",
        "DISCORD_BOT_TOKEN=os.environ['DISCORD_BOT_TOKEN']",
        "OPENAI_API_KEY=abcd1234efgh5678ijkl",
    ]
    .join("\n");
    let (cleaned, hits) = scrub(&text);
    assert_eq!(hits, 1);
    assert!(cleaned.contains("AZDO_PAT=<your-token>"), "{cleaned}");
    assert!(
        cleaned.contains("DISCORD_BOT_TOKEN=os.environ"),
        "{cleaned}"
    );
    assert!(
        cleaned.contains("OPENAI_API_KEY=[redacted:env]"),
        "{cleaned}"
    );
}
