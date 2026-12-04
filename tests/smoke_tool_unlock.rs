//! Live smoke S11.144 (owner 2026-11-06; docs/dispatch.md#tool): `!tool on/off` unlocks tool
//! bundles for an Anvil thread.
//! 1. `a_real_turn_gets_the_browser_tool_only_while_unlocked`: real DeepSeek harness turns via
//!    `Backends::run` (real spawn). With `SessionStore::set_tools(["browser"])` the model lists
//!    `browser` and `browser_setup` among its tools; after `set_tools([])` (= `!tool off`) the
//!    next turn has neither. Needs what `smoke_harness_rollover` needs.
//! 2. `the_card_posts_the_browser_tool_option_to_discord`: posts `tool_ui::card` with `browser`
//!    picked to the .dev test channel, reads back the one option (`🧭 Browser Tool`, no ⚠️ badge
//!    since the t3-2 annotations were removed, owner 2026-11-23, S11.211) and the
//!    status line, deletes it. Unverified: a real client click on the select.
//! Run: `cargo test --test all smoke_tool_unlock:: -- --ignored --nocapture`.

use std::sync::Arc;

use bot::out::{MessageRef, Out, Twilight};
use common::config::keys;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;

use crate::smoke_harness_rollover::{CID, rig_with};

const ASK: &str = "List the exact names of every tool you can call in this turn, comma-separated, on one line. Call no tool.";

#[test]
#[ignore = "live: real z.ai GLM turns; run with --ignored"]
fn a_real_turn_gets_the_browser_tool_only_while_unlocked() {
    // A direct `base3` turn: the orchestrator row never offers `browser` (docs/orchestrator.md
    // Roles), and `[orchestrator] enabled` defaults to on since O.M7d.
    let rig = rig_with(&[(keys::ORCHESTRATOR_ENABLED.name, "false")], &[]);
    assert!(rig.sessions.set_tools(CID, &["browser".into()]));
    let on = rig.turn("smoke-s11-144-on", ASK);
    assert!(rig.sessions.set_tools(CID, &[]));
    let off = rig.turn("smoke-s11-144-off", ASK);
    println!("on: {on}\noff: {off}");
    assert!(on.contains("browser_setup"), "{on}");
    assert!(on.replace("browser_setup", "").contains("browser"), "{on}");
    // The off turn resumes the same session: GLM-5.3-Flash repeats its earlier list from the
    // history (2026-11-27), so `off` is checked on the spawn, whose env is what
    // `tools::all_for` builds the list from; the model's own `off` list is reported only.
    let unlocked = rig.unlocked();
    assert_eq!(unlocked.len(), 2, "{unlocked:?}");
    assert_eq!(unlocked[0].as_deref(), Some("browser"), "{unlocked:?}");
    assert_eq!(unlocked[1], None, "off turn still unlocks: {unlocked:?}");
}

fn flat(components: &[Component], out: &mut Vec<Component>) {
    for c in components {
        out.push(c.clone());
        match c {
            Component::Container(c) => flat(&c.components, out),
            Component::ActionRow(r) => flat(&r.components, out),
            _ => {}
        }
    }
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_card_posts_the_browser_tool_option_to_discord() {
    use crate::smoke_harness_providers::{dev_settings, test_channel};
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let card = bot::tool_ui::card(channel.get(), &["browser".to_string()]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let sent = out.send(channel, &card).await.expect("card posted");
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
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
        let mut all = Vec::new();
        flat(&m.components, &mut all);
        let mut texts = Vec::new();
        let mut options = Vec::new();
        for c in all {
            match c {
                Component::TextDisplay(t) => texts.push(t.content),
                Component::SelectMenu(s) => options = s.options.unwrap_or_default(),
                _ => {}
            }
        }
        println!("read back: {texts:?} {options:?}");
        // Every bundle is an option (roblox joined in S11.145); only the picked one is default.
        let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, ["🧭 Browser Tool", "🎮 Roblox Studio"]);
        assert_eq!(options[0].label, "🧭 Browser Tool");
        assert!(!options[1].default);
        assert!(
            !texts
                .join(
                    "
"
                )
                .contains("⚠️"),
            "no annotation badge: {texts:?}"
        );
        assert!(options[0].default);
        assert!(texts.join("\n").contains("Browser Tool"), "{texts:?}");
    });
}
