//! Live smoke S11.243 (ROADMAP §5.8; docs/architecture.md#shared-helpers): the shared helpers.
//! 1. `the_shared_clock_reads_the_real_wall_clock`: `common::clock` against the host clock and
//!    Discord's HTTP `Date` header (one real GET), so a migrated caller reads real Unix time.
//! 2. `a_card_built_from_the_shared_builders_reads_back_from_discord`: posts a card built from
//!    `bot::components` (row of 3 buttons, row of a select with 2 options) to the .dev test
//!    channel, fetches it, compares custom_ids, labels, styles, emoji and the select's min/max with
//!    what was sent, deletes it. Unverified: a real client click.
//! Run: `cargo test --test all smoke_components:: -- --ignored --nocapture`.

use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bot::components::{button, option, row, select};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::ButtonStyle;

/// Every button `(custom_id, label, style, emoji, disabled)` and select
/// `(custom_id, option values, min, max)` in `rows`.
type Read = (
    Vec<(String, String, u8, Option<String>, bool)>,
    Vec<(String, Vec<String>, Option<u8>, Option<u8>)>,
);

fn read(rows: &[Component]) -> Read {
    let (mut buttons, mut selects) = (Vec::new(), Vec::new());
    for c in rows {
        let Component::ActionRow(r) = c else { continue };
        for c in &r.components {
            match c {
                Component::Button(b) => buttons.push((
                    b.custom_id.clone().unwrap_or_default(),
                    b.label.clone().unwrap_or_default(),
                    u8::from(b.style),
                    b.emoji.as_ref().map(|e| format!("{e:?}")),
                    b.disabled,
                )),
                Component::SelectMenu(s) => selects.push((
                    s.custom_id.clone(),
                    s.options
                        .iter()
                        .flatten()
                        .map(|o| o.value.clone())
                        .collect(),
                    s.min_values,
                    s.max_values,
                )),
                _ => {}
            }
        }
    }
    (buttons, selects)
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_card_built_from_the_shared_builders_reads_back_from_discord() {
    use crate::smoke_harness_providers::{dev_settings, test_channel};
    let started = Instant::now();
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let components = vec![
        row(vec![
            button(
                "saengharness:smoke243:go".into(),
                "Go",
                Some("▶"),
                ButtonStyle::Success,
                false,
            ),
            button(
                "saengharness:smoke243:wait".into(),
                "Wait",
                None,
                ButtonStyle::Secondary,
                false,
            ),
            button(
                "saengharness:smoke243:off".into(),
                "Off",
                Some("⛔"),
                ButtonStyle::Danger,
                true,
            ),
        ]),
        row(vec![select(
            "saengharness:smoke243:pick".into(),
            "Pick one".into(),
            vec![
                option(
                    "Alpha".into(),
                    "a".into(),
                    Some("first".into()),
                    Some("🅰️".into()),
                    true,
                ),
                option("Beta".into(), "b".into(), None, None, false),
            ],
            false,
        )]),
    ];
    let sent_shape = read(&components);
    let card = Message {
        content: "S11.243 smoke: shared component builders".into(),
        components,
        ..Message::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _inside = rt.enter();
    let back = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let sent = out.send(channel, &card).await.expect("card posted");
        let m = twilight_http::Client::new(token)
            .message(channel, sent)
            .await
            .expect("fetch")
            .model()
            .await
            .expect("decode");
        out.delete(MessageRef {
            channel,
            message: sent,
        })
        .await
        .expect("delete");
        m.components
    });
    let (buttons, selects) = read(&back);
    println!(
        "read back: {buttons:?} {selects:?} in {:?}",
        started.elapsed()
    );
    // `Out::send` appends the ✖ delete button to the last row with room, here the button row.
    let ours: Vec<_> = buttons
        .iter()
        .filter(|b| b.0.starts_with("saengharness:smoke243:"))
        .cloned()
        .collect();
    assert_eq!(ours, sent_shape.0);
    assert_eq!(selects, sent_shape.1);
    assert_eq!(selects[0].2, Some(1));
    assert_eq!(selects[0].3, Some(1));
}

#[test]
#[ignore = "live: one real HTTPS GET to discord.com; run with --ignored"]
fn the_shared_clock_reads_the_real_wall_clock() {
    let host = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let (s, f, ms) = (
        common::clock::secs_i64(),
        common::clock::secs_f64(),
        common::clock::millis_i64(),
    );
    assert!((s - host.as_secs() as i64).abs() <= 1, "{s} vs {host:?}");
    assert!((f - host.as_secs_f64()).abs() < 1.0, "{f} vs {host:?}");
    assert_eq!(ms / 1000, s);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let date = rt.block_on(async {
        let r = reqwest::get("https://discord.com/api/v10/gateway")
            .await
            .expect("GET discord");
        r.headers()["date"].to_str().unwrap().to_owned()
    });
    let remote = chrono::DateTime::parse_from_rfc2822(&date)
        .expect("HTTP Date")
        .timestamp();
    println!(
        "clock: secs={s} ms={ms} discord={remote} skew={}s",
        s - remote
    );
    // The host clock ran 8 s ahead of Discord once (agent-lessons, Smokes); 5 min = a broken read.
    assert!((s - remote).abs() < 300, "clock {s} vs discord {remote}");
}
