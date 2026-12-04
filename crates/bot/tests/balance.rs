//! `!balance` and the harness `!usage` reply: the DeepSeek balance report
//! (`get_deepseek_balance_report`, `_format_deepseek_balance_report`, `_USAGE_REPORTS`;
//! the usage report routes by backend).

use std::sync::{Arc, Mutex};

use bot::balance::{self, Balance};
use bot::claude::usage::{HttpReply, UsageHttp};
use serde_json::{Value, json};

/// (url, headers) of one GET.
type Call = (String, Vec<(String, String)>);

#[derive(Default)]
struct FakeHttp {
    replies: Mutex<Vec<HttpReply>>,
    calls: Mutex<Vec<Call>>,
}

impl UsageHttp for FakeHttp {
    fn get(&self, url: &str, headers: &[(&str, String)]) -> HttpReply {
        self.calls.lock().unwrap().push((
            url.to_owned(),
            headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        ));
        let mut replies = self.replies.lock().unwrap();
        if replies.is_empty() {
            HttpReply::default()
        } else {
            replies.remove(0)
        }
    }
}

fn ok(body: Value) -> HttpReply {
    HttpReply {
        status: 200,
        body: Some(body),
        headers: Vec::new(),
    }
}

fn info() -> Value {
    json!({"is_available": true, "balance_infos": [{
        "currency": "USD",
        "total_balance": "12.30",
        "granted_balance": "0.00",
        "topped_up_balance": 12.3
    }]})
}

const REPORT: &str =
    "💳 Topped-up balance: `12.30 USD`\nรวมทั้งหมด: `12.30 USD`\n(granted: `0.00 USD`)";

/// A balance on a fake http and a settable clock (seconds).
fn rig(key: &str) -> (Balance, Arc<FakeHttp>, Arc<Mutex<f64>>) {
    let http = Arc::new(FakeHttp::default());
    let now = Arc::new(Mutex::new(1000.0));
    let clock = now.clone();
    let balance = Balance::new(
        http.clone(),
        key.to_owned(),
        Arc::new(move || *clock.lock().unwrap()),
    );
    (balance, http, now)
}

/// The live key source reads `[provider_*]` on `api.deepseek.com` per report, so a `!key` save
/// is used without a restart; the retired flat key is never read.
#[test]
fn from_config_reads_the_deepseek_provider_key_per_report() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "DEEPSEEK_API_KEY = \"flat\"\n").unwrap();
    let http = Arc::new(FakeHttp::default());
    let b = Balance::from_config(http.clone(), config.clone(), Arc::new(|| 0.0));
    assert_eq!(b.report(), balance::no_key_text());
    assert!(http.calls.lock().unwrap().is_empty());
    std::fs::write(
        &config,
        "[provider_deepseek]\nbase_url = \"https://api.deepseek.com\"\napi_key = \"pk\"\n",
    )
    .unwrap();
    http.replies.lock().unwrap().push(ok(info()));
    assert_eq!(b.report(), REPORT);
    let calls = http.calls.lock().unwrap();
    assert_eq!(calls[0].1, [("Authorization".into(), "Bearer pk".into())]);
    assert!(balance::no_key_text().contains("[provider_deepseek]"));
}

#[test]
fn format_report_has_three_lines_in_order() {
    assert_eq!(balance::format_report(&info()["balance_infos"][0]), REPORT);
}

#[test]
fn format_report_skips_bad_numbers_and_blank_currency() {
    let data = json!({"topped_up_balance": "x", "total_balance": "5", "granted_balance": null});
    assert_eq!(balance::format_report(&data), "รวมทั้งหมด: `5.00`");
    assert_eq!(balance::format_report(&json!({})), "⚠️ ไม่มีข้อมูล balance");
}

#[test]
fn report_fetches_with_the_bearer_key_and_caches_60s() {
    let (balance, http, now) = rig("sk-test");
    http.replies.lock().unwrap().push(ok(info()));
    assert_eq!(balance.report(), REPORT);
    {
        let calls = http.calls.lock().unwrap();
        assert_eq!(calls[0].0, balance::URL);
        assert_eq!(
            calls[0].1,
            [("Authorization".to_owned(), "Bearer sk-test".to_owned())]
        );
    }
    *now.lock().unwrap() += 59.0;
    assert_eq!(balance.report(), REPORT, "cached inside the TTL");
    assert_eq!(http.calls.lock().unwrap().len(), 1);
    *now.lock().unwrap() += 2.0;
    let _ = balance.report();
    assert_eq!(
        http.calls.lock().unwrap().len(),
        2,
        "refetched after the TTL"
    );
}

#[test]
fn a_missing_key_never_calls_the_api() {
    let (balance, http, _) = rig("  ");
    assert_eq!(balance.report(), balance::no_key_text());
    assert!(http.calls.lock().unwrap().is_empty());
}

#[test]
fn a_failed_fetch_is_reported_and_not_cached() {
    let (balance, http, _) = rig("sk-test");
    let bad = [
        HttpReply {
            status: 401,
            body: Some(json!({"error": "auth"})),
            headers: Vec::new(),
        },
        ok(json!([1, 2])),
        ok(json!({"balance_infos": []})),
        ok(json!({"balance_infos": ["x"]})),
    ];
    http.replies.lock().unwrap().extend(bad);
    for _ in 0..4 {
        assert_eq!(balance.report(), balance::failed_text());
    }
    http.replies.lock().unwrap().push(ok(info()));
    assert_eq!(balance.report(), REPORT);
    assert_eq!(http.calls.lock().unwrap().len(), 5);
}
