//! Live smoke S11.5 + S11.143 (docs/smoke-checks.md, docs/harness.md#send-file-marker): a real
//! DeepSeek harness turn through `Backends::run` (real spawn) is asked to attach a file it finds
//! in its workspace with a `<send_file>` block; the block is stripped from the reply,
//! `Backends::take_sent_files` returns the file, and it is uploaded to the Discord test
//! channel as `Jobs::post_sent_files` does (`Out::send` with one `File`), fetched back (attachment
//! name + size) and deleted. S11.143: the file is a png under a gitignored dir (job 1877e668).
//! Needs what `smoke_harness_rollover` needs.
//! Run: `cargo test --test all smoke_send_user_file:: -- --ignored --nocapture`.

use std::sync::Arc;

use bot::backends::ANVIL;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::redact::SharedRedactor;
use twilight_model::id::Id;

use crate::smoke_harness_rollover::{CID, rig_with};

/// Uploads `path` as `name` with `caption` to the .dev test channel, reads the attachment
/// back, deletes the message and asserts name + size.
fn upload_and_read_back(
    rig: &crate::smoke_harness_rollover::Rig,
    path: &str,
    name: &str,
    caption: &str,
) {
    let token = rig.dev.str(TOKEN_KEY);
    let channel = rig.dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel"
    );
    let channel = Id::new(channel.trim().parse().unwrap());
    let bytes = std::fs::read(path).unwrap();
    let size = bytes.len() as u64;
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let message = Message {
            content: caption.to_string(),
            files: vec![bot::out::File {
                name: name.into(),
                bytes,
            }],
            ..Message::default()
        };
        let id = out.send(channel, &message).await.expect("upload");
        let read = twilight_http::Client::new(token)
            .message(channel, id)
            .await
            .unwrap()
            .model()
            .await
            .unwrap();
        out.delete(MessageRef {
            channel,
            message: id,
        })
        .await
        .unwrap();
        println!(
            "posted {id}: {:?} {:?}",
            read.content,
            read.attachments
                .iter()
                .map(|a| (&a.filename, a.size))
                .collect::<Vec<_>>()
        );
        assert_eq!(read.attachments.len(), 1);
        assert_eq!(read.attachments[0].filename, name);
        assert_eq!(read.attachments[0].size, size);
    });
}

#[test]
#[ignore = "live: real z.ai GLM turn + Discord test channel; run with --ignored"]
fn a_real_turn_attaches_a_file_and_it_reaches_discord() {
    let rig = rig_with(&[], &[]);
    let dir = rig.sessions.prepare(CID).unwrap();
    let body = "smoke S11.5 report\nstatus: green\n";
    std::fs::write(dir.join("smoke-report.txt"), body).unwrap();
    let reply = rig.turn(
        "smoke-s11-5",
        // Upper-case tag: the block is read in any case (jobs 3a4746e4, 069c4e79).
        "Call no tool. Reply with exactly this text and nothing else:\nSENT\n<SEND_FILE>{\"path\": \"smoke-report.txt\", \"caption\": \"S11.5\"}</SEND_FILE>",
    );
    let files = rig.backends.take_sent_files(CID);
    println!("reply {reply:?}; files {files:?}");
    assert!(!reply.to_lowercase().contains("<send_file>"), "{reply}");
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(files[0].0.ends_with("smoke-report.txt"), "{files:?}");
    upload_and_read_back(&rig, &files[0].0, "smoke-report.txt", &files[0].1);
    let _ = ANVIL;
}

/// Owner 2026-11-06 (job 1877e668): a screenshot under a gitignored `.re/` came back
/// `File not sent: ...: [BLOCKED]`. A gitignored png is now sent.
#[test]
#[ignore = "live: real z.ai GLM turn + Discord test channel; run with --ignored"]
fn a_real_turn_attaches_a_gitignored_screenshot() {
    let rig = rig_with(&[], &[]);
    let dir = rig.sessions.prepare(CID).unwrap();
    std::fs::write(dir.join(".gitignore"), ".re/\n").unwrap();
    std::fs::create_dir_all(dir.join(".re/screens")).unwrap();
    // 1x1 transparent png.
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    std::fs::write(dir.join(".re/screens/batch-start.png"), PNG).unwrap();
    let reply = rig.turn(
        "smoke-s11-143",
        "Attach the file .re/screens/batch-start.png from your working directory to your answer with a send_file block (caption: S11.143). Call no tool. Reply with SENT plus the block only.",
    );
    let files = rig.backends.take_sent_files(CID);
    println!("reply {reply:?}; files {files:?}");
    assert!(!reply.contains("[BLOCKED]"), "{reply}");
    assert_eq!(files.len(), 1, "{files:?} / {reply}");
    assert!(files[0].0.ends_with("batch-start.png"), "{files:?}");
    upload_and_read_back(&rig, &files[0].0, "batch-start.png", &files[0].1);
}
