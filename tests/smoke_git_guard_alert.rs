//! Live smoke S11.18 (docs/smoke-checks.md, docs/git-guard.md#alert): a real temp repo with
//! the git-guard stamp hooks gets a real `git commit --no-verify` and a broken
//! `core.hooksPath`; `GitGuard::scan_once` builds the alert (Thai head + the English
//! copy-paste prompt for the AI agent), which goes to the Discord test channel through the
//! main-channel path (`chunk_text` + `Out::send`, as `lifecycle::say`), is read back losslessly
//! and deleted. Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's). Unverified: the running
//! bot's own loop tick on the real repo (`guard_repo` set by the owner).
//! Run: `cargo test --test all smoke_git_guard_alert:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{DISCORD_CHUNK_SIZE, Message, MessageRef, Out, Twilight, chunk_text};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "smoke")
        .env("GIT_AUTHOR_EMAIL", "smoke@example.com")
        .env("GIT_COMMITTER_NAME", "smoke")
        .env("GIT_COMMITTER_EMAIL", "smoke@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

#[test]
#[ignore = "live: real git + Discord test channel; run with --ignored"]
fn a_no_verify_commit_alert_with_the_agent_prompt_reaches_discord() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join(".githooks")).unwrap();
    git(&repo, &["init", "-q", "--initial-branch=main"]);
    git(&repo, &["config", "core.hooksPath", ".githooks"]);
    std::fs::write(
        repo.join(".githooks").join("pre-commit"),
        "#!/bin/sh\ntouch \"$(git rev-parse --git-common-dir)/git-guard-pending\"\n",
    )
    .unwrap();
    std::fs::write(
        repo.join(".githooks").join("post-commit"),
        concat!(
            "#!/bin/sh\n",
            "p=\"$(git rev-parse --git-common-dir)/git-guard-pending\"\n",
            "if [ -f \"$p\" ]; then f=ok; else f=no-verify; fi\nrm -f \"$p\"\n",
            "echo \"$(git rev-parse HEAD) main x $(date +%s) $f\" >>\"$(git rev-parse --git-common-dir)/git-guard.log\"\n"
        ),
    )
    .unwrap();
    std::fs::write(repo.join("a.txt"), "x").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(
        &repo,
        &[
            "commit",
            "-q",
            "-m",
            "smoke bypass",
            "--no-gpg-sign",
            "--no-verify",
        ],
    );
    git(&repo, &["config", "core.hooksPath", "off"]);

    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let runs = bot::loop_runs::LoopRuns::new(
        common::store::open(&data.join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let settings = bot::git_guard::Settings {
        repo: repo.to_string_lossy().into_owned(),
        interval_s: 60,
    };
    let alert = bot::git_guard::GitGuard::new(settings, &data, runs)
        .scan_once()
        .expect("alert");
    println!("alert ({} chars):\n{alert}", alert.chars().count());
    assert!(
        alert.contains("[commit]") && alert.contains("[hooks_path]"),
        "{alert}"
    );
    assert!(
        alert.contains("```text\nThe git watchdog found 2 bypass(es)"),
        "{alert}"
    );

    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    assert_ne!(
        channel.trim(),
        std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let parts = chunk_text(&alert, DISCORD_CHUNK_SIZE);
        let mut read = Vec::new();
        for part in &parts {
            let message = Message {
                content: part.clone(),
                ..Message::default()
            };
            let id = out.send(channel, &message).await.expect("send");
            let got = client.message(channel, id).await.expect("fetch");
            read.push(got.model().await.expect("decode").content);
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
        }
        println!("posted {} message(s), read back losslessly", parts.len());
        assert_eq!(read, parts);
    });
}
