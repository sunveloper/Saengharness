//! Live smoke S11.145 (owner 2026-11-07; docs/roblox.md): the `!tool on` bundle 🎮 Roblox Studio.
//! Needs Roblox Studio open with its MCP server (`%LOCALAPPDATA%\Roblox\mcp.bat`).
//! 1. `the_real_server_gives_the_direct_tools_and_answers_through_both_paths`: the example
//!    `[roblox] command` through `roblox::from_env` (the env a turn gets) against the real server:
//!    the 10 `direct` tools + the gateway three, `list_roblox_studios` direct and via
//!    `roblox__call`, `screen_capture` returns a picture.
//! 2. `a_real_turn_calls_roblox_studio_only_while_unlocked`: real DeepSeek harness turns via
//!    `Backends::run` (real spawn, real server): with `set_tools(["roblox"])` the model calls
//!    `roblox__list_roblox_studios` and names the open place; after `set_tools([])` it has no
//!    `roblox__` tool. Needs what `smoke_harness_rollover` needs.
//!
//! Unverified: the `!tool on` card in Discord (the .dev channel is the installed bot's own).
//! Run: `cargo test --test all smoke_tool_roblox:: -- --ignored --nocapture`.

use std::collections::HashMap;

use serde_json::{Map, json};

use crate::smoke_harness_rollover::{CID, rig_with};

fn example() -> common::config::Settings {
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), |_| None).unwrap()
}

#[test]
#[ignore = "live: Roblox Studio MCP; run with --ignored"]
fn the_real_server_gives_the_direct_tools_and_answers_through_both_paths() {
    let dir = tempfile::tempdir().unwrap();
    let env: HashMap<String, String> = bot::roblox::turn_env(&example(), dir.path())
        .into_iter()
        .collect();
    let (mut gw, direct) = bot::roblox::from_env(&|k| env.get(k).cloned()).expect("on");
    let specs = bot::roblox::specs(&mut gw, &direct);
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    println!("tools: {names:?}");
    assert_eq!(specs.len(), 13, "{names:?}");
    let list = specs
        .iter()
        .find(|s| s.name == "roblox__list_roblox_studios")
        .unwrap();
    let direct_reply = bot::roblox::run(&mut gw, &list.target, Map::new());
    println!("direct: {direct_reply:?}");
    assert!(
        !direct_reply.is_error && direct_reply.text.contains("studios"),
        "{direct_reply:?}"
    );
    let via = bot::roblox::run(
        &mut gw,
        &bot::roblox::Target::Call,
        json!({"name": "list_roblox_studios"})
            .as_object()
            .cloned()
            .unwrap(),
    );
    assert_eq!(via.text, direct_reply.text);
    let studios: serde_json::Value = serde_json::from_str(&direct_reply.text).unwrap();
    let id = studios["studios"][0]["id"].as_str().expect("a studio open");
    let shot = bot::roblox::run(
        &mut gw,
        &bot::roblox::Target::Direct("screen_capture".into()),
        json!({"studio_id": id, "capture_id": "ScreenCapture_smoke"})
            .as_object()
            .cloned()
            .unwrap(),
    );
    println!(
        "screen_capture: error={} images={:?}",
        shot.is_error,
        shot.images
            .iter()
            .map(|(m, d)| (m.as_str(), d.len()))
            .collect::<Vec<_>>()
    );
    assert!(!shot.is_error && shot.images.len() == 1, "{}", shot.text);
}

const ASK: &str = "If you have a tool named roblox__list_roblox_studios, call it and reply with the exact place name it returns. If you have no tool whose name starts with roblox__, reply exactly NO_ROBLOX.";

#[test]
#[ignore = "live: real z.ai GLM turns + Roblox Studio MCP; run with --ignored"]
fn a_real_turn_calls_roblox_studio_only_while_unlocked() {
    let rig = rig_with(&[], &[]);
    let dir = tempfile::tempdir().unwrap();
    let env: HashMap<String, String> = bot::roblox::turn_env(&example(), dir.path())
        .into_iter()
        .collect();
    let (mut gw, _) = bot::roblox::from_env(&|k| env.get(k).cloned()).unwrap();
    let listed = bot::roblox::run(
        &mut gw,
        &bot::roblox::Target::Call,
        json!({"name": "list_roblox_studios"})
            .as_object()
            .cloned()
            .unwrap(),
    );
    let studios: serde_json::Value = serde_json::from_str(&listed.text).unwrap();
    let place = studios["studios"][0]["name"]
        .as_str()
        .expect("a studio open")
        .to_string();
    drop(gw);
    assert!(rig.sessions.set_tools(CID, &["roblox".into()]));
    let on = rig.turn("smoke-s11-145-on", ASK);
    assert!(rig.sessions.set_tools(CID, &[]));
    let off = rig.turn("smoke-s11-145-off", ASK);
    println!("place: {place}\non: {on}\noff: {off}");
    assert!(on.contains(&place), "{on}");
    assert!(off.contains("NO_ROBLOX"), "{off}");
}
