//! Live smoke (S6.5): the preference card through real Discord, and path rules on a real git
//! repo. `preference_card_posts_rescopes_and_discards` stores a preference from a real
//! `SAENGHARNESS_PREFERENCE` reply line, posts its card to the test channel, reads it back, applies
//! a re-scope and a discard through `Preferences::click` (the router's path; a bot cannot press
//! its own select), edits the card as the router does, reads it again, then deletes it.
//! Unverified: a real client click. Needs `.dev/config.toml` with
//! `DISCORD_BOT_TOKEN` and the test channel; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's
//! channel). `path_rules_reach_a_fix_round_on_a_real_repo` needs only `git` on PATH.
//! Run: `cargo test --test all smoke_preference:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Edit, MessageRef, Out, Twilight};
use bot::path_rules::touched_rules;
use bot::preference::{self, MARKER, Preferences, Scope};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::Message;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

/// Token and test channel from `.dev/`, the files the test bot reads; process env is ignored
/// so the hosting bot's values never leak in.
fn discord() -> (String, Id<ChannelMarker>) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    let settings = config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it");
    let token = settings.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = settings.str(CHANNEL_KEY);
    let hosting = std::env::var(CHANNEL_KEY.name).unwrap_or_default();
    assert!(
        channel.trim() != hosting.trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let id: u64 = channel
        .trim()
        .parse()
        .expect("test channel id is not a number");
    (token, Id::new(id))
}

/// `(custom id, disabled)` of every button and select.
fn controls(message: &Message) -> Vec<(String, bool)> {
    message
        .components
        .iter()
        .flat_map(|row| match row {
            Component::ActionRow(row) => row.components.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|c| match c {
            Component::Button(b) => Some((b.custom_id?, b.disabled)),
            Component::SelectMenu(s) => Some((s.custom_id, s.disabled)),
            _ => None,
        })
        .collect()
}

fn embed_text(message: &Message) -> String {
    message
        .embeds
        .iter()
        .map(|e| {
            let fields: Vec<&str> = e.fields.iter().map(|f| f.value.as_str()).collect();
            format!(
                "{} | {} | {}",
                e.title.as_deref().unwrap_or_default(),
                e.description.as_deref().unwrap_or_default(),
                fields.join(" ")
            )
        })
        .collect()
}

async fn fetch(
    client: &twilight_http::Client,
    channel: Id<ChannelMarker>,
    id: Id<MessageMarker>,
) -> Message {
    client
        .message(channel, id)
        .await
        .expect("fetch card")
        .model()
        .await
        .expect("decode card")
}

#[test]
#[ignore = "live: real Discord test channel; run with --ignored"]
fn preference_card_posts_rescopes_and_discards() {
    let (token, channel) = discord();
    let dir = tempfile::tempdir().unwrap();
    let prefs = Arc::new(Preferences::open(&dir.path().join("saengharness.db")).unwrap());
    let rule = format!("smoke rule {}", std::process::id());
    let reply = format!("noted\n{MARKER} {{\"rule\": \"{rule}\", \"scope\": \"repo\"}}");
    let (clean, stored) = prefs.apply_markers(
        &reply,
        Some("git:example.com/owner/smoke"),
        channel.get(),
        None,
    );
    assert_eq!(clean, "noted");
    let id = stored.first().expect("marker stored").id.clone();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, rescoped, discarded) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let card = prefs.card(&id);
        let message = out.send(channel, &card).await.expect("post card");
        prefs
            .record_card(channel.get(), message.get(), &id)
            .expect("record card");
        let target = MessageRef { channel, message };
        let posted = fetch(&client, channel, message).await;
        let mut after = Vec::new();
        for (action, values) in [("scope", vec!["thread".to_owned()]), ("discard", vec![])] {
            let click = prefs
                .click(&format!("saengharness:pref:{action}:{id}"), &values)
                .expect("a preference card id");
            assert!(click.error.is_none(), "{action}: {:?}", click.error);
            let edit = Edit {
                embeds: Some(click.card.embeds.clone()),
                components: Some(click.card.components.clone()),
                delete_button: click.card.delete_button,
                ..Edit::default()
            };
            out.edit(target, &edit).await.expect("edit card");
            after.push(fetch(&client, channel, message).await);
        }
        out.delete(target).await.expect("delete card");
        let discarded = after.pop().unwrap();
        (posted, after.pop().unwrap(), discarded)
    });

    let report = format!(
        "id {id}\nposted: {:?} {:?}\nrescoped: {:?}\ndiscarded: {:?} {:?}",
        embed_text(&posted),
        controls(&posted),
        embed_text(&rescoped),
        embed_text(&discarded),
        controls(&discarded),
    );
    println!("{report}");
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    let text = embed_text(&posted);
    assert!(
        text.starts_with("📝 จดไว้แล้ว") && text.contains(&rule) && text.contains("(`repo`)"),
        "posted card:\n{report}"
    );
    let want = [
        (format!("saengharness:pref:scope:{id}"), false),
        (format!("saengharness:pref:discard:{id}"), false),
    ];
    assert_eq!(controls(&posted), want, "{report}");
    assert!(
        embed_text(&rescoped).contains("(`thread`)"),
        "rescope not shown:\n{report}"
    );
    assert!(
        embed_text(&discarded).starts_with("🗑 ทิ้งแล้ว"),
        "discard not shown:\n{report}"
    );
    assert!(
        controls(&discarded).iter().all(|(_, disabled)| *disabled),
        "discarded card keeps live controls:\n{report}"
    );
    let pref = prefs.get(&id).unwrap().unwrap();
    assert_eq!(
        pref.scope,
        Scope::Thread {
            channel_id: channel.get()
        }
    );
    assert_eq!(pref.status, preference::Status::Discarded);
}

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=smoke",
            "-c",
            "user.email=smoke@example.com",
        ])
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git on PATH");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
#[ignore = "live: real git repo; run with --ignored"]
fn path_rules_reach_a_fix_round_on_a_real_repo() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q"]);
    let write = |rel: &str, text: &str| {
        let path = repo.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    // A Windows editor's BOM + CRLF rule file, a recursive docs rule, and one that never matches.
    write(
        ".claude/rules/rust.md",
        "\u{FEFF}---\r\npaths:\r\n  - src/**/*.rs\r\n---\r\nNo unwrap in library code.\r\n",
    );
    write(
        "docs/sub/api.md",
        "---\npaths: [src/api/*.rs]\n---\nKeep the API stable.\n",
    );
    write(
        "docs/web.md",
        "---\npaths:\n  - web/**\n---\nNever matches.\n",
    );
    write("src/api/v1.rs", "fn a() {}\n");
    write("README.md", "x\n");
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "base"]);
    let baseline = git(repo, &["rev-parse", "HEAD"]).trim().to_owned();
    write("src/api/v1.rs", "fn a() { b() }\n");
    write("README.md", "y\n");

    let started = std::time::Instant::now();
    let block = touched_rules(Some(repo), Some(&baseline), |repo, base: &String| {
        let out = Command::new("git")
            .args(["diff", "--name-only", base.as_str()])
            .current_dir(repo)
            .output()
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_owned)
                .collect(),
        )
    });
    println!("{block}\n({} ms)", started.elapsed().as_millis());
    assert!(
        block.starts_with("## Rules for the files you touched"),
        "{block}"
    );
    assert!(
        block.contains("### .claude/rules/rust.md\nNo unwrap in library code."),
        "{block}"
    );
    assert!(
        block.contains("### docs/sub/api.md\nKeep the API stable."),
        "{block}"
    );
    assert!(!block.contains("Never matches"), "{block}");
}
