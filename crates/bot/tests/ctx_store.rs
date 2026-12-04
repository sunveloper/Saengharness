//! The context sandbox index (`bot::ctx::store`).
//! What can break: chunks too big (a "match" drags 50 KB back in), a search that misses
//! substrings like `Timeout` inside `ConnectionTimeoutError`, a source filter that leaks other
//! sources, re-indexing that keeps stale content, the cleanup and throttle bounds, and (new
//! here: one shared `ctx.db`) one session's sources or throttle leaking into another's.

use bot::ctx::store::{
    MAX_CHUNK_BYTES, SEARCH_CAP, SEARCH_WINDOW_S, SNIPPET_RADIUS, Store, chunk, snippet,
};

fn store(dir: &tempfile::TempDir, session: &str) -> Store {
    Store::open(&dir.path().join("ctx.db"), session).unwrap()
}

#[test]
fn chunks_split_at_headings_and_never_exceed_the_byte_cap() {
    let text = format!(
        "# Alpha\nintro line\n\n# Beta\n{}\n\n{}",
        "x".repeat(20_000),
        "word ".repeat(3000)
    );
    let chunks = chunk(&text);
    assert_eq!(chunks[0].0, "Alpha");
    assert!(chunks.iter().any(|(title, _)| title == "Beta"));
    assert!(chunks.iter().all(|(_, body)| body.len() <= MAX_CHUNK_BYTES));
    // Nothing is lost by the split.
    let xs: usize = chunks.iter().map(|(_, b)| b.matches('x').count()).sum();
    assert_eq!(xs, 20_000);
}

#[test]
fn an_oversize_multibyte_line_splits_on_char_boundaries_without_loss() {
    let text = "é".repeat(5000); // 10 000 bytes, one line
    let chunks = chunk(&text);
    assert!(chunks.iter().all(|(_, body)| body.len() <= MAX_CHUNK_BYTES));
    let total: usize = chunks.iter().map(|(_, b)| b.matches('é').count()).sum();
    assert_eq!(total, 5000);
}

#[test]
fn search_returns_a_snippet_not_the_whole_chunk() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir, "t");
    let filler: Vec<String> = (0..60)
        .map(|i| format!("ok line {i} nothing to see"))
        .collect();
    let filler = filler.join("\n");
    let src = s
        .index(
            "run: pytest",
            &format!("{filler}\nFAILED tests/check_x.py::test_zebra - AssertionError\n{filler}"),
        )
        .unwrap();
    let hits = s.search("zebra assertion", Some(src), 2).unwrap();
    assert!(!hits.is_empty() && hits[0].snippet.contains("test_zebra"));
    assert!(hits[0].snippet.chars().count() < 2 * SNIPPET_RADIUS + 200);
}

#[test]
fn snippet_without_a_literal_hit_is_the_chunk_head() {
    let body = "a".repeat(1000);
    assert_eq!(snippet(&body, "zzz").chars().count(), 2 * SNIPPET_RADIUS);
}

#[test]
fn trigram_finds_a_substring_porter_cannot() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir, "t");
    s.index(
        "log",
        "boot ok\n\nraised ConnectionTimeoutError after 30s\n",
    )
    .unwrap();
    let hits = s.search("Timeout", None, 2).unwrap();
    assert!(!hits.is_empty() && hits[0].snippet.contains("ConnectionTimeoutError"));
}

#[test]
fn source_filter_does_not_leak_other_sources() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir, "t");
    let a = s.index("a", "shared keyword gamma in a").unwrap();
    s.index("b", "shared keyword gamma in b").unwrap();
    let hits = s.search("gamma", Some(a), 2).unwrap();
    assert_eq!(hits.iter().map(|h| h.source).collect::<Vec<_>>(), [a]);
}

#[test]
fn reindexing_a_label_replaces_old_content() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir, "t");
    s.index("file: x.py", "old_symbol here").unwrap();
    s.index("file: x.py", "new_symbol here").unwrap();
    assert!(s.search("old_symbol", None, 2).unwrap().is_empty());
    assert!(!s.search("new_symbol", None, 2).unwrap().is_empty());
}

#[test]
fn limit_caps_results_per_query() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir, "t");
    let text: Vec<String> = (0..10).map(|i| format!("# H{i}\nneedle {i}")).collect();
    s.index("many", &text.join("\n\n")).unwrap();
    assert_eq!(s.search("needle", None, 2).unwrap().len(), 2);
}

#[test]
fn cleanup_drops_sources_older_than_the_age_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir, "t");
    let later = 1_000.0 + 15.0 * 86_400.0;
    s.index_at("old", "ancient_token", 1_000.0).unwrap();
    s.index_at("new", "fresh_token", later).unwrap();
    assert_eq!(s.cleanup_at(later).unwrap(), 1);
    assert!(s.search("ancient_token", None, 2).unwrap().is_empty());
    assert!(!s.search("fresh_token", None, 2).unwrap().is_empty());
}

#[test]
fn throttle_blocks_after_cap_within_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir, "t");
    for i in 0..SEARCH_CAP {
        assert!(s.throttle_at(100.0 + i as f64).unwrap(), "call {i}");
    }
    assert!(!s.throttle_at(100.0 + SEARCH_CAP as f64).unwrap());
    let after = 100.0 + SEARCH_WINDOW_S + SEARCH_CAP as f64 + 1.0;
    assert!(s.throttle_at(after).unwrap());
}

#[test]
fn terms_prefers_distinctive_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(&dir, "t");
    let mut parts = vec!["the build step ran and the result was fine"; 5];
    parts.extend([
        "error in parse_config_file at line 3",
        "parse_config_file failed again",
    ]);
    let src = s.index("t", &parts.join("\n\n")).unwrap();
    let terms = s.terms(src, 10).unwrap();
    assert!(terms.iter().any(|t| t == "parse_config_file"), "{terms:?}");
    assert!(!terms.iter().any(|t| t == "the"));
}

#[test]
fn sessions_share_the_file_but_not_sources_labels_or_throttle() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = store(&dir, "thread-a");
    let mut b = store(&dir, "thread-b");
    let sa = a.index("run: x", "alpha_token only in a").unwrap();
    let sb = b.index("run: x", "beta_token only in b").unwrap();
    assert_ne!(
        sa, sb,
        "same label in two sessions must not replace each other"
    );
    assert!(a.search("beta_token", None, 2).unwrap().is_empty());
    assert!(a.search("beta_token", Some(sb), 2).unwrap().is_empty());
    assert!(!a.search("alpha_token", None, 2).unwrap().is_empty());
    for i in 0..SEARCH_CAP {
        assert!(a.throttle_at(100.0 + i as f64).unwrap());
    }
    assert!(!a.throttle_at(100.0 + SEARCH_CAP as f64).unwrap());
    assert!(b.throttle_at(100.0 + SEARCH_CAP as f64).unwrap());
}
