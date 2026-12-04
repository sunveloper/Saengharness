//! Static checks on the embedded `/work` page and its script (docs/work-board.md#page).

use bot::work_board_api::{CSP, PAGE, SCRIPT};

#[test]
fn page_has_csp_and_no_inline_script() {
    assert_eq!(
        CSP,
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'"
    );
    // blob: is for attachment images only, never a script source.
    let script_src = CSP.split(';').find(|d| d.trim().starts_with("script-src"));
    assert_eq!(script_src.map(str::trim), Some("script-src 'self'"));
    assert_eq!(CSP.matches("blob:").count(), 1, "{CSP}");
    assert!(!CSP.contains("script-src 'self' 'unsafe"), "{CSP}");
    let lower = PAGE.to_ascii_lowercase();
    let scripts: Vec<&str> = lower.split("<script").skip(1).collect();
    assert_eq!(scripts.len(), 1, "one external script tag only");
    assert!(
        scripts[0]
            .trim_start()
            .starts_with("src=\"/work.js\"></script>"),
        "{}",
        scripts[0]
    );
    // No inline handler attribute (`onclick=`) and no `javascript:` URL in the markup.
    for (at, _) in lower.match_indices(" on") {
        let name: String = lower[at + 3..]
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        assert!(
            !lower[at + 3 + name.len()..].starts_with('='),
            "inline handler on{name}="
        );
    }
    assert!(!lower.contains("javascript:"));
    // Untrusted text goes through textContent; innerHTML only takes server-sanitized HTML.
    let inner: Vec<&str> = SCRIPT
        .lines()
        .filter(|l| l.contains(".innerHTML"))
        .collect();
    assert!(!inner.is_empty());
    for line in inner {
        assert!(line.contains("// sanitized server-side"), "{line}");
    }
    assert!(!SCRIPT.contains("eval(") && !SCRIPT.contains("new Function"));
}

/// The body of `function <name>(` up to the next line that is exactly `}`. Line endings are
/// normalised first: a Windows checkout embeds `work.js` with CRLF.
fn js_function(name: &str) -> String {
    let script = SCRIPT.replace("\r\n", "\n");
    let start = script
        .find(&format!("function {name}("))
        .unwrap_or_else(|| panic!("function {name} missing"));
    let rest = &script[start..];
    rest[..rest.find("\n}\n").expect("function end")].to_string()
}

/// A browser `<img>` cannot send `X-Api-Secret`: with a secret set, attachment images in the
/// sanitized HTML are fetched with the header and shown as blob URLs, revoked on close.
#[test]
fn attachment_images_load_through_the_secret_fetch_as_blob_urls() {
    assert!(js_function("authHeaders").contains("'X-Api-Secret'"));
    assert!(js_function("api").contains("authHeaders("));
    assert!(js_function("apiBlob").contains("authHeaders("));
    let html = js_function("sanitizedHtml");
    // Parsed in an inert <template>, so no image request leaves before the rewrite.
    assert!(html.contains("createElement('template')"), "{html}");
    assert!(html.contains("'/api/work/attachments/'"), "{html}");
    assert!(html.contains("removeAttribute('src')"), "{html}");
    assert!(html.contains("apiBlob("), "{html}");
    assert!(html.contains("URL.createObjectURL"), "{html}");
    assert!(js_function("htmlBox").contains("sanitizedHtml("));
    assert!(js_function("discussionEl").contains("sanitizedHtml("));
    assert!(js_function("revokeBlobs").contains("URL.revokeObjectURL"));
    assert!(js_function("closeItem").contains("revokeBlobs()"));
    assert!(js_function("openItem").contains("revokeBlobs()"));
    // The secret never travels in a URL.
    assert!(!SCRIPT.contains("?secret") && !SCRIPT.contains("&secret"));
}

#[test]
fn page_calls_only_known_api_segments() {
    let mut seen = Vec::new();
    for source in [PAGE, SCRIPT] {
        let mut rest = source;
        while let Some(at) = rest.find("/api/work/") {
            rest = &rest[at + "/api/work/".len()..];
            let segment: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            assert!(
                ["tree", "board", "items", "sync", "attachments"].contains(&segment.as_str()),
                "{segment}"
            );
            seen.push(segment);
        }
    }
    for wanted in ["tree", "board", "items", "sync"] {
        assert!(seen.iter().any(|s| s == wanted), "{wanted} never called");
    }
    // Read-only mirror (D2): the only write is the sync trigger.
    for method in ["'PUT'", "'PATCH'", "'DELETE'"] {
        assert!(!SCRIPT.contains(method), "{method}");
    }
    assert_eq!(SCRIPT.matches("method: 'POST'").count(), 1);
}

/// Layout per docs/work-board.md#page: sidebar tree + Sync, header pickers, filter bar, grid
/// with collapsible swimlanes, the work item modal, theme toggle and keys.
#[test]
fn page_has_sidebar_grid_modal_and_filters() {
    let both = format!("{PAGE}\n{SCRIPT}");
    for needle in [
        "id=\"sidebar\"",
        "Saengharness Work",
        "id=\"tree\"",
        "id=\"syncBtn\"",
        "id=\"syncedAt\"",
        "id=\"syncError\"",
        "id=\"teamName\"",
        "Taskboard",
        "id=\"sprintPick\"",
        "id=\"personPick\"",
        "id=\"dates\"",
        "id=\"workDays\"",
        "Open in Azure DevOps",
        "id=\"filters\"",
        "id=\"keyword\"",
        "data-filter=\"type\"",
        "data-filter=\"person\"",
        "data-filter=\"state\"",
        "data-filter=\"tag\"",
        "data-filter=\"area\"",
        "data-filter=\"parent\"",
        "Parent Work Item",
        "id=\"grid\"",
        "Collapse all",
        "Expand all",
        "saengharness_work_collapsed",
        "id=\"modal\"",
        "Related Work",
        "Discussion",
        "Updated by",
        "HtmlFieldControl",
        "LinksControl",
        "#item-",
        "hashchange",
        "e.key === 'Escape'",
        "saengharness_work_theme",
        "prefers-color-scheme",
        "[data-theme=dark]",
        "#1b1a19",
        "#252423",
        "#faf9f8",
        "#0078d4",
        "\"Segoe UI\", \"Leelawadee UI\", system-ui",
        "@media (max-width: 900px)",
        "-webkit-line-clamp: 3",
        "max-height: 480px",
        "min-width: 220px",
        "/api/work/tree",
        "setTimeout(pollSync, 2000)",
        "X-Api-Secret",
        "saengharness_api_secret",
    ] {
        assert!(both.contains(needle), "{needle}");
    }
}
