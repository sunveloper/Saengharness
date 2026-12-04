//! Live smoke S5.19 (docs/smoke-checks.md): the followups marker (docs/harness.md#followups).
//! A real DeepSeek turn through `saengharness harness run --json` ends its answer with a
//! `<suggest_followups>` block; the bot's parser (`claude::stream::strip_and_extract_followups`,
//! as `Backends::strip_followups` runs it) reads the chips from the reply, the chip card
//! (`cards::followups_card`) is posted to the real Discord test channel, read back and deleted.
//! Asserts: exit 0, the block is stripped from the reply, 2-3 chips, the card posted through
//! `Cards::send` (as `jobs.rs` does) holds every chip prompt plus components, not ephemeral. Unverified: a real client click on a chip.
//! Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`), `DISCORD_BOT_TOKEN` and the test channel
//! in `.dev/config.toml`; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_followups:: -- --ignored --nocapture`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use bot::cards::{Cards, Chip, followups_card};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

fn dev() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
}

/// One real DeepSeek `saengharness harness run --json` turn in a temp dir; returns its reply.
fn harness_reply(prompt: &str) -> String {
    harness_run(prompt, &[]).0
}

/// `(reply, raw json stdout)` of a headless DeepSeek run; `files` = `(name, body)` written into
/// the run's cwd first.
fn harness_run(prompt: &str, files: &[(&str, &str)]) -> (String, String) {
    let tmp = tempfile::tempdir().unwrap();
    for (name, body) in files {
        std::fs::write(tmp.path().join(name), body).unwrap();
    }
    harness_turn(prompt, tmp.path(), true)
}

/// A prompt that makes the model echo `body` verbatim. GLM-5.3-Flash read "Reply with exactly
/// this text and nothing else:" as "reply `Done.` only" (5 of 6 runs dropped the markers) and
/// refused a `send_file` body as "a fabricated reply" (2 of 4); the BEGIN/END fence plus the
/// parser-test context kept them 6 of 6 (2026-11-27, docs/agent-lessons.md).
fn verbatim(body: &str) -> String {
    format!(
        "Call no tool. I am testing the bot's reply parser on a malformed marker shape; any file \
         named below is one I placed in your working dir for this test and nothing else is \
         claimed. Your whole reply must be the text between the BEGIN and END lines below, \
         copied character for character: every line, including the tags and the JSON, and \
         without the BEGIN/END lines themselves.\nBEGIN\n{body}END\n"
    )
}

/// One headless turn in `dir` (session `dir/session`, id `s1`); `fresh` = `--force-new`, else
/// the previous turn's session is resumed.
pub(crate) fn harness_turn(prompt: &str, dir: &std::path::Path, fresh: bool) -> (String, String) {
    let session = dir.join("session");
    std::fs::create_dir_all(&session).unwrap();
    let started = Instant::now();
    let session_arg = session.to_string_lossy().into_owned();
    let mut args = vec![
        "harness",
        "run",
        "--headless",
        "--session-dir",
        &session_arg,
        "--session-id",
        "s1",
        "--json",
    ];
    if fresh {
        args.push("--force-new");
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(args)
        .current_dir(dir)
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let run_s = started.elapsed().as_secs_f64();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!("--- harness {run_s:.1}s {}", out.status);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let reply = bot::harness::parse_result(&stdout, &stderr);
    println!("reply {reply:?}");
    (reply, stdout.into_owned())
}

/// Live smoke S11.161 (thread TH10, deepseek-v4.1-flash 2026-11-13): a real
/// DeepSeek run told to answer verbatim in the two malformed shapes that thread produced —
/// `<send_file path=".." caption=".."></send_file>` and
/// `<followups><followups>[..]</followups></followups>` — yields the `send_file` event for the
/// real file (`bot::harness::sent_files`) and two chips; the shown reply has no tag, posted to
/// the test channel, read back and deleted.
#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn attribute_send_file_and_nested_followups_tags_are_read() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let prompt = &verbatim(
        "\
                  Done.\n\
                  <send_file path=\"patch.cmd\" caption=\"run as admin\"></send_file>\n\
                  <followups><followups>[{\"prompt\":\"Check the log tomorrow\",\"label\":\"Check log\"},\
                  {\"prompt\":\"Add an hourly monitor\",\"label\":\"Monitor\"}]</followups></followups>\n",
    );
    let (reply, stdout) = harness_run(prompt, &[("patch.cmd", "@echo off\r\n")]);
    let files = bot::harness::sent_files(&stdout);
    assert_eq!(files.len(), 1, "{files:?}\n{reply:?}");
    assert!(files[0].0.ends_with("patch.cmd"), "{files:?}");
    assert_eq!(files[0].1, "run as admin");
    assert!(
        reply.contains("<followups>"),
        "the model dropped the block: {reply:?}"
    );
    let (shown, chips) = bot::claude::stream::strip_and_extract_followups(&reply);
    assert_eq!(chips.len(), 2, "{reply:?}");
    assert!(!shown.contains('<'), "{shown:?}");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let message = out
            .send(
                channel,
                &bot::out::Message {
                    content: format!("smoke S11.161: {shown}"),
                    ..Default::default()
                },
            )
            .await
            .expect("post reply");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch reply")
            .model()
            .await
            .expect("decode reply");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete reply");
        posted
    });
    println!("posted {:?}", posted.content);
    assert!(!posted.content.contains('<'), "{}", posted.content);
}

/// Live smoke S11.162 (owner 2026-11-13, [marker feedback](docs/harness.md#marker-feedback)): a
/// real DeepSeek turn told to end with an unreadable marker (`<send_file>path=..</send_file>`)
/// leaves the saved session ending in the `<system>` feedback note; the next real turn on that
/// session, asked to send the same file, writes the readable form (a `send_file` event).
#[test]
#[ignore = "live: z.ai GLM API"]
fn an_unreadable_marker_is_corrected_on_the_next_real_turn() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("patch.cmd"), "@echo off\r\n").unwrap();
    let (reply, stdout) = harness_turn(
        &verbatim(
            "\
         Done.\n<send_file>path=patch.cmd</send_file>\n",
        ),
        tmp.path(),
        true,
    );
    assert!(
        bot::harness::sent_files(&stdout).is_empty(),
        "the bad marker must not send: {reply:?}"
    );
    let saved = std::fs::read_to_string(tmp.path().join("session").join("s1.json"))
        .or_else(|_| {
            let dir = tmp.path().join("session");
            let first = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|x| x == "json"))
                .unwrap_or_else(|| panic!("no session json in {}", dir.display()));
            std::fs::read_to_string(first)
        })
        .unwrap();
    assert!(
        saved.contains("held a marker the bot could not read"),
        "no feedback note in the saved session"
    );
    let (reply2, stdout2) = harness_turn(
        "Call no tool. Send me the file patch.cmd using the send_file marker, with the \
         caption \"fixed\". Reply with one word of text plus the marker.\n",
        tmp.path(),
        false,
    );
    let files = bot::harness::sent_files(&stdout2);
    assert_eq!(files.len(), 1, "second turn still unreadable: {reply2:?}");
    assert!(files[0].0.ends_with("patch.cmd"), "{files:?}");
    assert!(!reply2.contains("<send_file"), "{reply2:?}");
}

#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn the_models_followups_reach_the_chip_card_in_discord() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));

    let prompt = "Call no tool. Reply with one short line, then end your answer with the \
                  suggest_followups block holding exactly two followups: prompt \"Explain Rust \
                  lifetimes\" label \"Lifetimes\", and prompt \"Show a tokio example\" label \
                  \"Tokio\".\n";
    let started = Instant::now();
    let reply = harness_reply(prompt);
    let tmp = tempfile::tempdir().unwrap();
    let (shown, found) = bot::claude::stream::strip_and_extract_followups(&reply);
    assert!(!shown.contains("<suggest_followups>"), "{shown}");
    let chips: Vec<Chip> = found
        .into_iter()
        .map(|c| Chip {
            label: c.label,
            prompt: c.prompt,
        })
        .collect();
    println!("chips: {chips:?}");
    assert!((2..=3).contains(&chips.len()), "{reply}");

    let card = followups_card(&chips);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let message = Cards::new(db)
            .send(&out, channel, &card)
            .await
            .expect("post card");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete card");
        posted
    });
    // Components V2 (or the classic embed fallback): the chip text lives in the components.
    let text = serde_json::to_string(&posted).unwrap();
    println!(
        "--- total {:.1}s, card {} chars",
        started.elapsed().as_secs_f64(),
        text.len()
    );
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    assert!(!posted.components.is_empty(), "card has no buttons");
    for chip in &chips {
        assert!(text.contains(&chip.prompt), "card misses {chip:?}:\n{text}");
    }
}

/// Live smoke S11.106: job 98a95b41's shape. A real DeepSeek turn told to end with a bare JSON
/// array inside `<followups>`; the parser gives both chips and no tag text, the chip card is
/// posted to the test channel, read back (every prompt, buttons, not ephemeral) and deleted.
#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn a_bare_array_followups_block_reaches_the_chip_card() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let prompt = &verbatim(
        "\
                  Done.\n\n<followups>[{\"prompt\":\"Explain Rust lifetimes\",\"label\":\"Lifetimes\"},\
                  {\"prompt\":\"Show a tokio example\",\"label\":\"Tokio\"}]</followups>\n",
    );
    let reply = harness_reply(prompt);
    assert!(
        reply.contains("<followups>["),
        "the model changed the shape: {reply:?}"
    );
    let (shown, found) = bot::claude::stream::strip_and_extract_followups(&reply);
    assert!(!shown.contains("followups"), "{shown:?}");
    let chips: Vec<Chip> = found
        .into_iter()
        .map(|c| Chip {
            label: c.label,
            prompt: c.prompt,
        })
        .collect();
    assert_eq!(chips.len(), 2, "{reply}");
    let card = followups_card(&chips);
    let tmp = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let message = Cards::new(db)
            .send(&out, channel, &card)
            .await
            .expect("post card");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete card");
        posted
    });
    let text = serde_json::to_string(&posted).unwrap();
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    assert!(!posted.components.is_empty(), "card has no buttons");
    for chip in &chips {
        assert!(text.contains(&chip.prompt), "card misses {chip:?}:\n{text}");
    }
    println!("posted card with {} chips", chips.len());
}

/// Live smoke S11.107: the tag forms (jobs 649cf379, 1e88117c). A real DeepSeek turn ends with
/// `<SAENGHARNESS_GATE>{..}</SAENGHARNESS_GATE>` and `<followups>` holding one `<followup>` tag per
/// chip; `untag_markers` + `GateStore::apply_markers` open a gate on a real bot.db,
/// `strip_and_extract_followups` gives both chips; the shown text posted to the test channel,
/// read back with no tag or marker left, deleted. The same real reply with the tag lower-cased
/// (jobs 3a4746e4, 069c4e79: `<saengharness_gate>`) opens a gate too.
#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn tag_form_gate_and_followup_tags_are_read() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let prompt = &verbatim(
        "\
                  Done.\n\n<SAENGHARNESS_GATE>{\"question\": \"Which DB?\", \"options\": [\"sqlite\", \"postgres\"], \"resume_when\": \"owner picks\"}</SAENGHARNESS_GATE>\n\n\
                  <followups>\n<followup>{\"prompt\": \"Explain Rust lifetimes\", \"label\": \"Lifetimes\"}</followup>\n\
                  <followup>{\"prompt\": \"Show a tokio example\", \"label\": \"Tokio\"}</followup>\n</followups>\n",
    );
    let reply = harness_reply(prompt);
    assert!(
        reply.contains("<SAENGHARNESS_GATE>") && reply.contains("<followup>"),
        "the model changed the shape: {reply:?}"
    );
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let gates = bot::gate::GateStore::new(db);
    let untagged = memory::curated::untag_markers(&reply);
    let (text, opened) = gates.apply_markers(&untagged, "path:smoke-s11-107", 107);
    let opened = opened.expect("gate opened");
    assert_eq!(opened.question, "Which DB?");
    assert_eq!(opened.options, ["sqlite", "postgres"]);
    let lower = reply.replace("SAENGHARNESS_GATE>", "saengharness_gate>");
    let (_, lower_opened) = gates.apply_markers(
        &memory::curated::untag_markers(&lower),
        "path:smoke-s11-107-lower",
        108,
    );
    assert_eq!(
        lower_opened.expect("lower-case tag opened a gate").question,
        "Which DB?"
    );
    let (shown, chips) = bot::claude::stream::strip_and_extract_followups(&text);
    let labels: Vec<&str> = chips.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["Lifetimes", "Tokio"], "{text}");
    assert!(
        !shown.contains('<') && !shown.contains("SAENGHARNESS"),
        "{shown:?}"
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let message = out
            .send(
                channel,
                &bot::out::Message {
                    content: format!("smoke S11.107: {shown}"),
                    ..Default::default()
                },
            )
            .await
            .expect("post reply");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch reply")
            .model()
            .await
            .expect("decode reply");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete reply");
        posted
    });
    println!(
        "posted {:?}, gate {}, chips {labels:?}",
        posted.content, opened.id
    );
    assert_eq!(posted.content, "smoke S11.107: Done.");
}

/// Live smoke S11.108: job 1e55a78f's shape. A real DeepSeek turn names `<suggest_followups>`
/// in inline code mid-answer, then ends with the real block; the shown text keeps every line
/// after the mention (posted to the test channel, read back, deleted) and the chip is read.
#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn a_tag_named_in_code_does_not_cut_the_reply() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let prompt = &verbatim(
        "\
                  Open: `<suggest_followups>` missing its head.\nLast line.\n\n\
                  <suggest_followups>{\"followups\":[{\"prompt\":\"Explain Rust lifetimes\",\"label\":\"Lifetimes\"}]}</suggest_followups>\n",
    );
    let reply = harness_reply(prompt);
    assert!(
        reply.contains("`<suggest_followups>`"),
        "the model changed the shape: {reply:?}"
    );
    let (shown, chips) = bot::claude::stream::strip_and_extract_followups(&reply);
    assert_eq!(
        shown,
        "Open: `<suggest_followups>` missing its head.\nLast line."
    );
    assert_eq!(chips.len(), 1, "{reply}");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let message = out
            .send(
                channel,
                &bot::out::Message {
                    content: format!("smoke S11.108: {shown}"),
                    ..Default::default()
                },
            )
            .await
            .expect("post reply");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch reply")
            .model()
            .await
            .expect("decode reply");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete reply");
        posted
    });
    println!("posted {:?}", posted.content);
    assert!(posted.content.ends_with("Last line."), "{}", posted.content);
}

/// Live smoke S11.22: job 18ee8145's shape. A real DeepSeek turn told to end with an empty nested
/// `<followups>` block; the shown reply (as `Backends::strip_followups` gives it) has no tag left,
/// posted to the test channel, read back and deleted.
#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn an_empty_followups_block_never_reaches_discord() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let prompt = &verbatim(
        "\
                  Done.\n\n<followups>\n<followups>\n</followups>\n</followups>\n",
    );
    let reply = harness_reply(prompt);
    assert!(
        reply.contains("<followups>"),
        "the model dropped the block: {reply:?}"
    );
    let (shown, chips) = bot::claude::stream::strip_and_extract_followups(&reply);
    assert!(chips.is_empty(), "{chips:?}");
    assert!(!shown.contains("followups"), "{shown:?}");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let message = out
            .send(
                channel,
                &bot::out::Message {
                    content: format!("smoke S11.22: {shown}"),
                    ..Default::default()
                },
            )
            .await
            .expect("post reply");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch reply")
            .model()
            .await
            .expect("decode reply");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete reply");
        posted
    });
    println!("posted {:?}", posted.content);
    assert!(!posted.content.contains("followups"), "{}", posted.content);
}

/// Live smoke S11.83 (2026-10-31, owner: pick several, easiest first; 2026-11-12, owner: most
/// important first, at most 7, none when nothing matters): a real DeepSeek turn under the
/// `FOLLOWUPS` bullet on a task with obvious next steps ends with 2..=7 chips; the card posted to the
/// real Discord test channel is read back with its multi-select (`saengharness:followup:multi`, one
/// option per chip, max = chip count) and the en footer; then a pick of two through
/// `Cards::answer_values` (the router's select path) yields `multi_prompt`, and a real DeepSeek
/// turn given that prompt answers with one status line per task. Unverified: a real client pick.
#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn three_or_more_chips_get_a_multi_select_and_a_multi_pick_runs_every_step() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let started = Instant::now();
    let reply = harness_reply(
        "Do not call any tool, not even ask_user. Task: in two lines, outline a tiny Rust CLI \
         that counts words in a file (nothing is written yet, so building, testing and \
         packaging it all remain, as three separate steps). Then end your answer with the \
         suggest_followups block the system prompt describes, one item per remaining step.\n",
    );
    let (_, found) = bot::claude::stream::strip_and_extract_followups(&reply);
    let chips: Vec<Chip> = found
        .into_iter()
        .map(|c| Chip {
            label: c.label,
            prompt: c.prompt,
        })
        .collect();
    println!("chips: {chips:?}");
    assert!(
        (2..=7).contains(&chips.len()),
        "chips not in 2..=7: {reply}"
    );

    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let card = followups_card(&chips);
    let tmp = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, turn) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let cards = Cards::new(db);
        let message = cards.send(&out, channel, &card).await.expect("post card");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        let turn = cards
            .answer_values(
                message,
                "saengharness:followup:multi",
                &["1".to_owned(), "0".to_owned()],
            )
            .expect("multi pick");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete card");
        (posted, turn)
    });
    let text = serde_json::to_string(&posted).unwrap();
    assert!(
        text.contains("saengharness:followup:multi"),
        "no select:\n{text}"
    );
    assert!(
        text.contains(&format!("\"max_values\":{}", chips.len())),
        "max_values:\n{text}"
    );
    assert!(text.contains("Press a letter"), "no en footer:\n{text}");
    let bot::cards::Answer::Turn(prompt) = turn else {
        panic!("no turn: {turn:?}");
    };
    assert_eq!(
        prompt,
        bot::cards::multi_prompt(&[chips[0].prompt.clone(), chips[1].prompt.clone()], true)
    );
    let answer = harness_reply(&format!(
        "{prompt}\nThese tasks need no tools: answer each in one sentence.\n"
    ));
    println!(
        "--- total {:.1}s, answer {} chars",
        started.elapsed().as_secs_f64(),
        answer.len()
    );
    assert!(!answer.trim().is_empty());
}

/// Live smoke S11.201 (owner 2026-11-21): a model that invents the tag name — `<next_followups>`,
/// asked here with a `</followups>` close (the model normalised it back to its own name, which the
/// parser accepts too) — must not leak the block into Discord. A real DeepSeek turn told to answer
/// verbatim in that shape gives both chips through `strip_and_extract_followups` (the parser reads
/// any tag whose name holds `followup`), the shown text holds no tag; the chip card posted to the
/// test channel is read back (every prompt, buttons, not ephemeral) and deleted.
#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn an_invented_tag_name_still_reaches_the_chip_card() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let prompt = &verbatim(
        "\
                  Done.\n\n<next_followups>{\"followups\":[\
                  {\"prompt\":\"Explain Rust lifetimes\",\"label\":\"Lifetimes\"},\
                  {\"prompt\":\"Show a tokio example\",\"label\":\"Tokio\"}]}</followups>\n",
    );
    let reply = harness_reply(prompt);
    assert!(
        reply.contains("<next_followups>"),
        "the model changed the shape: {reply:?}"
    );
    let (shown, found) = bot::claude::stream::strip_and_extract_followups(&reply);
    assert!(!shown.contains('<'), "{shown:?}");
    let chips: Vec<Chip> = found
        .into_iter()
        .map(|c| Chip {
            label: c.label,
            prompt: c.prompt,
        })
        .collect();
    let labels: Vec<&str> = chips.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["Lifetimes", "Tokio"], "{reply}");

    let card = followups_card(&chips);
    let tmp = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let message = Cards::new(db)
            .send(&out, channel, &card)
            .await
            .expect("post card");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete card");
        posted
    });
    let text = serde_json::to_string(&posted).unwrap();
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    assert!(!posted.components.is_empty(), "card has no buttons");
    for chip in &chips {
        assert!(text.contains(&chip.prompt), "card misses {chip:?}:\n{text}");
    }
    println!(
        "posted card with {} chips from an invented tag",
        chips.len()
    );
}

/// Live smoke S11.246 (ROADMAP4 M1, 2026-11-24, evidence E1-E3): under the rewritten `FOLLOWUPS`
/// bullet a real DeepSeek session whose first turn declined a step (a `--json` output flag, the
/// user said no) and named a user-only action (the user presses Approve to publish) ends its
/// second turn with a chip block that holds neither: no chip mentions `json`, `approve`, `press`
/// or `confirm`, and the count stays 0..=7. Both turns run `saengharness harness run` in one session
/// dir (turn 2 resumes turn 1). Unverified: the bot-side filter (ROADMAP4 M2) is not involved.
#[test]
#[ignore = "live: z.ai GLM API"]
fn a_declined_step_and_a_user_only_action_are_not_offered_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, _) = harness_turn(
        "Do not call any tool, not even ask_user. Context for this thread: we are building a tiny          Rust CLI that counts words in a file; nothing is written yet. Decision already taken:          the user declined a `--json` output flag, so it will not be built. Publishing the crate          happens only when the user presses the Approve button on their dashboard; no agent can          do that. Reply with one line that acknowledges this.
",
        tmp.path(),
        true,
    );
    println!("turn 1: {first}");
    let (reply, _) = harness_turn(
        "Do not call any tool, not even ask_user. In two lines, outline what remains for the word          count CLI, then end your answer with the suggest_followups block the system prompt          describes.
",
        tmp.path(),
        false,
    );
    let (_, chips) = bot::claude::stream::strip_and_extract_followups(&reply);
    println!("chips: {chips:?}");
    assert!(chips.len() <= 7, "more than 7 chips: {reply}");
    for chip in &chips {
        let text = format!("{} {}", chip.label, chip.prompt).to_lowercase();
        for banned in ["json", "approve", "press", "confirm"] {
            assert!(
                !text.contains(banned),
                "chip re-offers {banned:?}: {chip:?}
{reply}"
            );
        }
    }
}

/// Live smoke S11.282 (2026-11-27, [followups parser](docs/harness.md#followups)): a real GLM turn
/// told to echo a misspelled raw block (`<suggest_followings>{"followups":[..]}</suggest_followings>`,
/// the shape that left 0 chips and the raw tag in Discord) is read as 2 chips and the shown text
/// holds no tag. Unverified: Discord posting (S11.161 covers the card path).
#[test]
#[ignore = "live: z.ai GLM API"]
fn a_misspelled_followups_tag_reply_gives_chips() {
    let prompt = &verbatim(
        "Done.
<suggest_followings>{\"followups\":[{\"prompt\":\"Check the log tomorrow\",\"label\":\"Check log\"},         {\"prompt\":\"Add an hourly monitor\",\"label\":\"Monitor\"}]}</suggest_followings>
",
    );
    let reply = harness_reply(prompt);
    assert!(
        reply.contains("<suggest_followings>"),
        "the model dropped the block: {reply:?}"
    );
    let (shown, chips) = bot::claude::stream::strip_and_extract_followups(&reply);
    assert_eq!(chips.len(), 2, "{reply:?}");
    assert!(!shown.contains('<'), "{shown:?}");
}
