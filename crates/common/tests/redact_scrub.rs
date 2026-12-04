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
