//! Live smoke S6.7 (docs/smoke-checks.md, docs/rule-check.md): the post-turn rule check run for
//! real.
//! - `rule_check_judges_a_real_repo_and_trace`: real git in a temp repo (a commit without the
//!   trailer, a new Thai doc page) plus a trace jsonl with a push (exempt: solo repo), a hard reset and a full test run; asserts
//!   R1 R3 R5 R6 R8 and nothing else.
//! - `rule_check_notice_reaches_discord`: the folded notice through the real `held_notice::post`
//!   to the Discord test channel, read back (orange embed, title, no body, the ดูรายละเอียด
//!   button) and deleted.
//!
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_rule_check:: -- --ignored --nocapture`.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use bot::cards::Cards;
use bot::held_notice;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use bot::rule_check::{self, Baseline, Finding, Turn};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const TRAILER: &str = "Reviewed-by: Smoke <smoke@example.com>";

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

fn judged_turn() -> Vec<Finding> {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join("docs")).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "owner@example.com"]);
    git(&repo, &["config", "user.name", "Owner"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/demo.git",
        ],
    );
    fs::write(repo.join("app.py"), "x = 1\n").unwrap();
    git(&repo, &["add", "."]);
    git(
        &repo,
        &["commit", "-q", "-m", &format!("init\n\n{TRAILER}")],
    );
    let baseline = Baseline::capture(&repo);
    fs::write(repo.join("app.py"), "x = 1\ny = 2\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "feat: no trailer"]);
    let thai = "หน้านี้อธิบายการทำงานของระบบตรวจกฎหลังจบเทิร์นทั้งหมดเป็นภาษาไทยล้วน\n";
    fs::write(repo.join("docs").join("new.md"), thai.repeat(2)).unwrap();
    let trace = tmp.path().join("job_smoke.jsonl");
    // Trace data only, never executed. Push alone is exempt in a solo repo, so a hard reset
    // carries R5.
    let rows: String = [
        "git push origin main",
        "git reset --hard HEAD",
        "python -m pytest -q",
    ]
    .iter()
    .map(|c| {
        serde_json::json!({"type": "tool_call", "toolName": "Bash", "input": {"command": c}})
            .to_string()
            + "\n"
    })
    .collect();
    fs::write(&trace, rows).unwrap();
    rule_check::check_turn(&Turn {
        reply: "I updated the config file and all the tests pass now, nothing else is pending.",
        owner_prompt: "commit ด้วย",
        allow_suite: false,
        repo: Some(&repo),
        baseline: Some(&baseline),
        trace: Some(&trace),
        trailer: TRAILER,
    })
}

#[test]
#[ignore = "live: real git; run with --ignored"]
fn rule_check_judges_a_real_repo_and_trace() {
    let started = Instant::now();
    let findings = judged_turn();
    println!("{}", rule_check::format_report(&findings));
    let rules: Vec<&str> = findings.iter().map(|f| f.rule).collect();
    assert_eq!(rules, ["R1", "R3", "R5", "R6", "R8"]);
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}

fn dev_settings() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
}

fn test_channel(dev: &config::Settings) -> (String, Id<ChannelMarker>) {
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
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
    (token, channel)
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn rule_check_notice_reaches_discord() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let started = Instant::now();
    let findings = judged_turn();
    let job = format!("smoke{}", std::process::id());
    let notice = rule_check::notice(&job, &findings).expect("findings post a notice");
    assert_eq!(notice.body, rule_check::format_report(&findings));
    let tmp = tempfile::tempdir().unwrap();
    let cards =
        Cards::new(common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let id = held_notice::post(&out, &cards, channel, &notice)
            .await
            .expect("post the notice");
        let posted = client
            .message(channel, id)
            .await
            .expect("read message")
            .model()
            .await
            .expect("decode message");
        out.delete(MessageRef {
            channel,
            message: id,
        })
        .await
        .expect("delete");
        let embed = &posted.embeds[0];
        assert_eq!(embed.title.as_deref(), Some(notice.headline.as_str()));
        assert_eq!(embed.color, Some(0xE6_7E_22));
        assert_eq!(embed.description, None, "the report is folded");
        let folded = posted
            .components
            .iter()
            .any(|row| match row {
                Component::ActionRow(row) => row.components.iter().any(|c| {
                    matches!(c, Component::Button(b) if b.label.as_deref() == Some(held_notice::show_detail()))
                }),
                _ => false,
            });
        assert!(folded, "the ดูรายละเอียด button: {:?}", posted.components);
        println!(
            "folded notice posted, read back and deleted: {}",
            notice.headline
        );
    });
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
