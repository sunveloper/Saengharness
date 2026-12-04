// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Observer output classifier tests.

use memory::observer::{
    FailureKind, OutputClass, classify, failure_kind, is_auth_failure, is_context_overflow,
    is_org_disabled, is_quota, is_transport_failure,
};

#[test]
fn classify_output() {
    assert_eq!(
        classify("<observation><type>discovery</type><title>x</title></observation>"),
        OutputClass::Xml
    );
    assert_eq!(
        classify("<summary><request>do x</request></summary>"),
        OutputClass::Xml
    );
    assert_eq!(
        classify(r#"<skip_summary reason="nothing to do"/>"#),
        OutputClass::Xml
    );
    assert_eq!(classify(""), OutputClass::Idle);
    assert_eq!(classify("   \n\t  "), OutputClass::Idle);
    assert_eq!(
        classify("Skipping — repeated log scan with no new findings."),
        OutputClass::Prose
    );
    assert_eq!(
        classify("Error: prompt is too long for this model."),
        OutputClass::Prose
    );
    assert_eq!(
        classify("session exhausted <observation></observation>"),
        OutputClass::Xml
    );
}

#[test]
fn quota() {
    for s in [
        "Claude usage limit reached. Your weekly limit will reset soon.",
        "Your subscription quota has been exhausted. Please try again after it resets.",
        "You've hit your session limit · resets 5:50pm (America/Los_Angeles)",
        "You've reached your Fable 5 limit. Run /usage-credits to continue or switch models with /model.",
        "You're out of usage credits. Run /usage-credits to keep using Fable 5 or /model to switch models.",
        "Credit balance is too low",
        "Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits.",
    ] {
        assert!(is_quota(s), "{s}");
    }
    for s in [
        "The deploy failed because the credit balance is too low on the staging key; nothing was recorded.",
        "<observation><title>Hit the session limit while testing</title></observation>",
        "I hit the context window and cannot produce valid XML.",
        "No observations to record.",
    ] {
        assert!(!is_quota(s), "{s}");
    }
}

#[test]
fn auth() {
    for s in [
        "Failed to authenticate. API Error: 401",
        "Authentication failed with HTTP 403.",
        "Authentication failure; please run /login.",
        "Please run /login to authenticate again.",
        "Authentication required, run /login to continue.",
        "401 Unauthorized",
        "403 Forbidden",
        "Status: 401",
        "Request failed with 403",
        // signed-out wording
        "Not logged in · Please run /login",
        "Not logged in",
        "Invalid API key · Please run /login",
        "Please run /login",
        "Not logged in.",
        "Not logged in: run /login",
        "Not logged in — Please run /login",
    ] {
        assert!(is_auth_failure(s), "{s}");
    }
    for s in [
        "<observation><title>HTTP 401</title></observation>",
        "The request returned 500 and produced no XML.",
        "No observations to record.",
        "The observer noted the session was not logged in during the reboot window.",
        "Please run /login in the observed project instructions.",
        "The project authentication guide says to run /login before testing.",
        "Documented that \"Not logged in\" is the wording the CLI uses when signed out.",
        "Not logged in during the reboot window; the observer recorded no new findings.",
        "Not logged in. The observer recorded no new findings for this batch.",
        "Not logged in sessions were reviewed and the retry path documented.",
        "Not logged in — the observer recorded nothing new.",
        "Not logged in: sessions were reviewed and the retry path documented.",
        "Not logged in · the reboot window is documented in the runbook.",
        "<observation><title>Not logged in</title></observation>",
    ] {
        assert!(!is_auth_failure(s), "{s}");
    }
}

#[test]
fn org_disabled() {
    let notice = "Your organization has disabled Claude subscription access for Claude Code · Use an Anthropic API key instead, or ask your admin to enable access";
    assert!(is_auth_failure(notice));
    assert!(!is_quota(notice));
    assert!(!is_transport_failure(notice));
    assert!(is_org_disabled(
        "Your organization has disabled Claude subscription access for Claude Code"
    ));
    assert!(is_org_disabled(
        "Your organization has disabled Claude subscription access for Claude Code."
    ));
    assert!(!is_org_disabled("Not logged in · Please run /login"));
    assert!(!is_auth_failure(
        "The admin explained that your organization has disabled Claude subscription access for Claude Code, so nothing was recorded."
    ));
    assert!(!is_auth_failure(
        "Your organization has disabled Claude subscription access for Claude Code, so we updated the setup guide to use API keys."
    ));
}

#[test]
fn context_overflow() {
    for s in [
        "Prompt is too long",
        "Input is too long",
        "The conversation is too long.",
        "This model's maximum context length is 200000 tokens.",
        "context window exceeded",
        "Your messages exceed the context window for this model.",
        "Please reduce the length of the messages and try again.",
    ] {
        assert!(is_context_overflow(s), "{s}");
    }
    for s in [
        "<observation><title>Prompt is too long</title></observation>",
        "<skip_summary/>",
        "",
        "   ",
        "No observations to record.",
        "The file is too long to read in one go.",
        "You have reached your Claude usage limit. Try again later.",
        "Authentication failed; run /login.",
    ] {
        assert!(!is_context_overflow(s), "{s}");
    }
    assert!(!is_quota("Prompt is too long"));
    assert!(!is_auth_failure("Prompt is too long"));
}

#[test]
fn transport_true() {
    for s in [
        "API Error: Connection refused - a firewall or proxy may be blocking it (ConnectionRefused)",
        "connect ECONNREFUSED 127.0.0.1:443",
        "getaddrinfo ENOTFOUND api.anthropic.com",
        "fetch failed",
        "Error: socket hang up ECONNRESET",
        "API Error: 503 Service Unavailable",
        "Request failed with 502",
        "ECONNRESET",
        "HTTP 503 Service Unavailable",
        "503 Service Unavailable",
        "socket hang up",
        "API Error: fetch failed",
        "API Error: socket hang up",
        "HTTP error: ETIMEDOUT",
        "Request error: getaddrinfo ENOTFOUND api.anthropic.com",
        "API Error: TLS handshake failed",
        "Request error: 502",
        "Fetch error: upstream closed",
        "Network error",
        "Connection error - ECONNRESET",
        "Connection error: peer reset the stream",
        "API Error: 503 Service Unavailable, the gateway is down",
        "Connection error: the connection was reset by peer",
        "Network error: the provider is unreachable",
        "Fetch error: the request has timed out",
        "API Error: Connection closed mid-response. The response above may be incomplete.",
        "API Error: Connection closed mid-response",
        "Connection closed mid-response. The response above may be incomplete.",
        "API ERROR:   Connection   Closed\n  Mid-Response.",
        "API Error: Request timed out.",
        "Request error: request timed out",
        "API Error: premature close",
        "Error: premature close",
        "Error: stream ended unexpectedly",
    ] {
        assert!(is_transport_failure(s), "{s}");
    }
}

#[test]
fn transport_false() {
    for s in [
        "Traced the flake to a proxy that drops idle sockets; the retry now handles the connection reset.",
        "No observations to record.",
        "",
        "<observation><title>fetch failed on cold start</title></observation>",
        "API Error: 401 Unauthorized",
        "Authentication failed. Please run /login to authenticate.",
        "The observer noted that fetch failed during the previous deploy and the rollback restored service.",
        "The observer documented ECONNRESET on the idle pool and the fix that followed.",
        "The observer recorded that the upstream returned HTTP 503 for four minutes.",
        "Error handling in the fetch layer was reviewed; no changes were needed.",
        "API Error: 400 Bad Request",
        "API Error: invalid model",
        "API Error: model not found: claude-nonexistent",
        "HTTP error: 404 Not Found",
        "Request error: unsupported parameter \"max_tokens\"",
        "API Error: 422 Unprocessable Entity",
        "API Error: 429 Too Many Requests",
        "Connection error handling was reviewed; no changes were needed.",
        "Network error recovery is already covered by the retry wrapper.",
        "Fetch error paths were consolidated into one helper.",
        "API error handling for connection resets was reviewed.",
        "Request error messages now include the socket address.",
        "Network error: recovery is already covered by the retry wrapper",
        "Connection error: handling was reviewed, and no changes were needed",
        "Fetch error: paths were consolidated into one helper",
        "Network error: connection handling is being refactored this sprint",
        "API Error: connection handling was reviewed",
        "HTTP error: the socket timeout has been raised to 30s",
        "Request error: proxy support was added to the client",
        "Error: connection pooling is now handled by the driver",
        "The Read tool failed with ECONNRESET while fetching the config file.",
        "Connection closed mid-response handling was reviewed and is covered by the retry wrapper.",
        "The observed test run showed the stream ended unexpectedly; the retry wrapper now handles it.",
        "API Error: request timed out handling was added to the retry wrapper",
        "Request timed out errors are now retried with backoff.",
        "<observation><title>Connection closed mid-response in the retry path</title></observation>",
        r#"<skip_summary reason="premature close in observed code"/>"#,
    ] {
        assert!(!is_transport_failure(s), "{s}");
    }
}

#[test]
fn failure_kind_order() {
    assert_eq!(failure_kind("Not logged in"), Some(FailureKind::Auth));
    assert_eq!(
        failure_kind("You've hit your session limit · resets 5:50pm"),
        Some(FailureKind::Quota)
    );
    assert_eq!(
        failure_kind("Prompt is too long"),
        Some(FailureKind::ContextOverflow)
    );
    assert_eq!(failure_kind("fetch failed"), Some(FailureKind::Transport));
    assert_eq!(failure_kind("No observations to record."), None);
    assert_eq!(
        failure_kind("<observation><title>t</title></observation>"),
        None
    );
}
