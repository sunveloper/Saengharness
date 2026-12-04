//! Live smoke S6.6 (docs/smoke-checks.md, docs/sloppy-guard.md): a real temp git repo, real file
//! edits, real `git` runs. Tree watch: turn end saves the snapshot row in a real `bot.db`, an
//! edit outside the thread shows up in the next prompt. Sloppy guard: a turn's own TODO, debug
//! print and untested code are found, lines dirty before the turn are not, and the touched files'
//! path rules come back for the verify gate. The owner notice is gone (owner 2026-11-21): with a
//! `.dev/config.toml` copied in, the test also runs `post_turn` for a turn with findings for real
//! and reads the Discord test channel back, asserting no "sloppy guard" message appeared.
//!
//! Unverified: the Discord readback is skipped when `.dev/config.toml` is absent, and it drives
//! `post_turn` directly (the turn's diff is written by the smoke, not by a backend).
//! Run: `cargo test --test all smoke_sloppy_guard:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use bot::cards::Cards;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use bot::post_turn::{self, PostTurn, Turn};
use bot::session::SessionStore;
use bot::sloppy_guard::{self, Baseline};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The Discord test channel of `.dev/config.toml`; `None` when the owner did not copy one in.
fn dev_channel() -> Option<(String, Id<ChannelMarker>)> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    if !file.exists() {
        return None;
    }
    let settings = config::load(&file, |_| None).expect(".dev/config.toml reads");
    let token = settings.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = settings.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(
        channel
            .trim()
            .parse()
            .expect("test channel id is not a number"),
    );
    Some((token, channel))
}

/// The live half: `post_turn` for a turn with findings against the test channel. The scan runs
/// (its findings are real), nothing is posted, and the readback after the marker is clean.
fn no_notice_in_discord(
    tmp: &Path,
    repo: &Path,
    baseline: Baseline,
    token: String,
    channel: Id<ChannelMarker>,
) {
    let db = tmp.join("bot.db");
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async move {
        let out = Out::new(Arc::new(Twilight::new(token)), SharedRedactor::default());
        let marker = out
            .send(
                channel,
                &bot::out::Message {
                    content: "smoke S6.6 marker".to_owned(),
                    ..bot::out::Message::default()
                },
            )
            .await
            .expect("post the marker");
        let cards = Arc::new(Cards::new(
            common::store::open(&db, &[bot::MIGRATIONS]).expect("open bot.db"),
        ));
        let (tx, rx) = tokio::sync::oneshot::channel();
        post_turn::start(
            Arc::new(PostTurn::scan_only()),
            out.clone(),
            cards,
            Turn {
                job: "smoke-s6.6".to_owned(),
                channel,
                repo: repo.to_path_buf(),
                baseline,
                held: Box::new(|| false),
                offer_feedback: true,
            },
            Box::new(move |verdict| {
                if tx.send(verdict).is_err() {
                    println!("--- the smoke body returned before the check settled");
                }
            }),
        );
        assert_eq!(rx.await.expect("the check settles"), None, "verify is off");
        // Discord is eventually consistent for reads of a fresh message: poll briefly.
        let mut after: Vec<Id<MessageMarker>> = Vec::new();
        for _ in 0..20 {
            let found = out
                .messages_after(channel, marker, 50)
                .await
                .expect("read the channel back");
            for message in &found {
                println!("--- after: {}", message.content);
            }
            assert!(
                found.iter().all(|m| !m.content.contains("sloppy guard")),
                "a sloppy-guard notice reached the channel"
            );
            after = found.iter().map(|m| m.id).collect();
            if !after.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        // A notice posted before the marker cannot exist (the read starts at the marker), so a
        // clean read is the whole assertion; any message after it is deleted with the marker.
        for id in after {
            let _ = out
                .delete(MessageRef {
                    channel,
                    message: id,
                })
                .await;
        }
        out.delete(MessageRef {
            channel,
            message: marker,
        })
        .await
        .expect("delete the marker");
    });
}

fn committed_repo(dir: &Path) -> PathBuf {
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "smoke@example.com"]);
    git(&repo, &["config", "user.name", "Smoke"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("src/app.py"), "def run():\n    return 1\n").unwrap();
    std::fs::create_dir_all(repo.join(".claude/rules")).unwrap();
    std::fs::write(
        repo.join(".claude/rules/py.md"),
        "---\npaths: [src/*.py]\n---\nSmoke rule: keep src functions typed.\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    repo
}

#[test]
#[ignore = "live: real git repo"]
fn a_real_repo_turn_injects_outside_edits_and_flags_its_own_sloppy_lines() {
    let started = Instant::now();
    let tmp = tempfile::TempDir::new().unwrap();
    let repo = committed_repo(tmp.path());
    let repo_s = repo.to_str().unwrap();

    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = SessionStore::new(tmp.path(), "anvil", db);

    // Turn 1 ends; the owner edits a file outside the thread.
    sessions.record_turn_end(7, Some(repo_s));
    assert!(
        sessions.load_tree_snapshot(7).is_some(),
        "snapshot row saved"
    );
    std::fs::write(repo.join("src/app.py"), "def run():\n    return 2\n").unwrap();
    let prompt = sessions.inject_external_changes(7, "next task", Some(repo_s));
    println!("--- turn-2 prompt\n{prompt}");
    assert!(prompt.starts_with("next task\n\n[Changed outside this thread since your last turn]"));
    assert!(prompt.ends_with("- src/app.py"));

    // Turn 2: an owner edit dirty before the turn, then the backend's own sloppy lines.
    std::fs::write(repo.join("notes.txt"), "TODO owner note\n").unwrap();
    let baseline = sloppy_guard::capture_baseline(&repo);
    let body: String = (0..12).map(|i| format!("    x{i} = {i}\n")).collect();
    std::fs::write(
        repo.join("src/app.py"),
        format!("def run():\n    return 2\n\n\ndef added():\n{body}    print(\"debug\")\n    # TODO finish\n    return x0\n"),
    )
    .unwrap();
    std::fs::write(repo.join("src/new.py"), "def fresh():\n    pass  # FIXME\n").unwrap();
    assert!(sloppy_guard::repo_changed_since(&repo, Some(&baseline)));
    let markers = sloppy_guard::scan(&repo, &baseline);
    println!("--- markers\n{}", markers.join("\n"));
    assert!(
        markers
            .iter()
            .any(|m| m.starts_with("src/app.py:") && m.contains("TODO")),
        "own TODO"
    );
    assert!(markers.iter().any(|m| m.contains("print(")), "debug print");
    assert!(
        markers
            .iter()
            .any(|m| m.starts_with("src/new.py:") && m.contains("FIXME")),
        "untracked file"
    );
    assert!(
        !markers.iter().any(|m| m.contains("owner note")),
        "pre-turn dirt skipped"
    );
    assert!(
        markers
            .last()
            .unwrap()
            .starts_with("no test file was added"),
        "missing tests last"
    );

    // The owner notice that used to carry these findings is gone (owner 2026-11-21); the path
    // rules still ride the verify gate's red prompt.
    let rules = sloppy_guard::touched_rules(&repo, &baseline);
    println!("--- rules\n{rules}");
    assert!(rules.contains("Smoke rule: keep src functions typed."));

    // Turn 2 ends; nothing changes before turn 3: no block.
    sessions.record_turn_end(7, Some(repo_s));
    assert_eq!(
        sessions.inject_external_changes(7, "again", Some(repo_s)),
        "again"
    );

    // `post_turn` for the same repo: the scan runs, no notice reaches the channel.
    match dev_channel() {
        Some((token, channel)) => {
            drop(sessions);
            no_notice_in_discord(tmp.path(), &repo, baseline, token, channel);
        }
        None => println!("--- no .dev/config.toml: the Discord readback is skipped"),
    }
    println!("--- {} ms", started.elapsed().as_millis());
}
