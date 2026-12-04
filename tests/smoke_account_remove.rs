//! Live smoke (docs/smoke-checks.md, docs/claude-accounts.md#remove): the account panel's ➖
//! remove flow. Temp home only, the owner's real dirs are never touched: `add_dir` takes only
//! `<home>/.claude-N` (a dir outside home = `NotProfile`); the pick card (`remove_select`) and the
//! confirm card (`remove_confirm_components`) are posted to the `.dev` test channel the way
//! `router/clicks.rs` does, read back (select lists every `.claude-N`, never account 1 or a
//! config dir; button carries the dir path) and deleted; `remove_confirmed` deletes the folder,
//! the default falls back to account 1. On-disk `.claude-N` folders (N all digits) count in the
//! dashboard title posted and read back (`.claude-old` does not and stays on disk).
//! Unverified: a real client click; the title inside the real dashboard embed.
//! Run: `cargo test --test all -- --ignored --exact smoke_account_remove::remove_flow_cards_post_and_delete_the_folder --nocapture`.

use std::sync::Arc;
use std::time::Instant;

use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::account_ui;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{DeleteButton, Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

/// (custom ids, select option values) of every component in the rows.
fn ids_and_values(components: &[Component]) -> (Vec<String>, Vec<String>) {
    let mut ids = Vec::new();
    let mut values = Vec::new();
    for c in components.iter().flat_map(|c| match c {
        Component::ActionRow(row) => row.components.clone(),
        _ => Vec::new(),
    }) {
        match c {
            Component::Button(b) => ids.extend(b.custom_id),
            Component::SelectMenu(s) => {
                ids.push(s.custom_id);
                values.extend(s.options.unwrap_or_default().into_iter().map(|o| o.value));
            }
            _ => {}
        }
    }
    (ids, values)
}

#[test]
#[ignore = "live: posts the remove pick + confirm cards to the test channel; run with --ignored"]
fn remove_flow_cards_post_and_delete_the_folder() {
    let started = Instant::now();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings =
        config::load(&root.join(".dev").join("config.toml"), |_| None).expect(".dev/config.toml");
    let token = settings.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = settings.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let main = home.join(".claude");
    let config_dir = tmp.path().join("from-config");
    let added = home.join(".claude-2");
    let on_disk = home.join(".claude-5");
    let outside = tmp.path().join("acct-9");
    for d in [
        &main,
        &config_dir,
        &added,
        &on_disk,
        &outside,
        &home.join(".claude-old"),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Accounts::new(
        home.clone(),
        AccountSettings {
            config_dirs: vec![config_dir.to_string_lossy().into_owned()],
            ..AccountSettings::default()
        },
        conn,
        AccountHooks::default(),
    );
    assert!(matches!(
        acc.add_dir(&outside.to_string_lossy()),
        Err(bot::claude::account::AccountError::NotProfile)
    ));
    let dir = acc.add_dir(&added.to_string_lossy()).expect("add_dir");
    std::fs::write(added.join(".credentials.json"), "{}").unwrap();
    acc.set_default_dir(&dir).expect("default on the added dir");
    const THREAD: u64 = 4242;
    acc.set_thread_dir(THREAD, &dir)
        .expect("thread bound to .claude-2");

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (pick, confirm) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let http = twilight_http::Client::new(token.clone());
        let mut seen = Vec::new();
        let title = format!(
            "{}
{}",
            account_ui::dashboard_title(&acc),
            account_ui::dashboard_line(&acc, &|_| None)
        );
        assert!(title.starts_with("📧 Claude Account (4)\n"), "{title}");
        println!("title read back: {title}");
        for (content, components) in [
            (title, Vec::new()),
            (
                account_ui::remove_pick_text().to_owned(),
                account_ui::remove_select(&acc),
            ),
            (
                account_ui::remove_confirm_text(&acc, &dir),
                account_ui::remove_confirm_components(&dir),
            ),
        ] {
            let message = out
                .send(
                    channel,
                    &Message {
                        content: content.clone(),
                        components,
                        delete_button: DeleteButton::Always,
                        ..Message::default()
                    },
                )
                .await
                .expect("post card");
            let m = http
                .message(channel, message)
                .await
                .expect("fetch card")
                .model()
                .await
                .expect("decode card");
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
            assert_eq!(m.content, content);
            seen.push(ids_and_values(&m.components));
        }
        seen.remove(0);
        (seen.remove(0), seen.remove(0))
    });
    assert!(
        pick.0.iter().any(|i| i == &account_ui::custom_id("remove")),
        "{pick:?}"
    );
    assert_eq!(
        acc.account_dirs().len(),
        4,
        "main, .claude-2, .claude-5, config"
    );
    assert_eq!(pick.1, ["2", "3"], "every .claude-N, never main or config");
    let confirm_id = account_ui::custom_id(&format!("remove_confirm:{dir}"));
    assert!(confirm.0.contains(&confirm_id), "{confirm:?}");

    let reply = account_ui::remove_confirmed(&acc, &dir);
    assert!(reply.starts_with("✅ ลบ"), "{reply}");
    assert_eq!(acc.find(&dir), None, "unregistered");
    assert_eq!(
        acc.effective_dir(),
        acc.default_dir(),
        "default back to account 1"
    );
    assert!(!added.exists(), "folder deleted");
    assert!(on_disk.is_dir() && main.is_dir() && home.join(".claude-old").is_dir());
    let again = account_ui::remove_confirmed(&acc, &dir);
    assert!(
        again.starts_with("❌"),
        "a stale confirm is refused: {again}"
    );

    // The thread bound to the deleted account stays bound: no fallback, the turn is refused.
    assert_eq!(acc.lost_pin(THREAD).as_deref(), Some(dir.as_str()));
    assert_eq!(acc.thread_dir(THREAD), dir, "never re-pinned");
    assert_eq!(acc.lost_pin(THREAD).as_deref(), Some(dir.as_str()));
    let gone = bot::claude::run::account_gone_text(&dir);
    let read_back = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let message = out
            .send(
                channel,
                &Message {
                    content: gone.clone(),
                    delete_button: DeleteButton::Always,
                    ..Message::default()
                },
            )
            .await
            .expect("post refusal");
        let m = twilight_http::Client::new(token.clone())
            .message(channel, message)
            .await
            .expect("fetch refusal")
            .model()
            .await
            .expect("decode refusal");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete");
        m.content
    });
    assert_eq!(read_back, gone);
    assert!(read_back.contains("`.claude-2`") && read_back.contains("เปิด thread ใหม่"));
    println!("refusal read back: {read_back}");
    println!(
        "pick={pick:?} confirm_id_len={} {:.1}s",
        confirm_id.len(),
        started.elapsed().as_secs_f64()
    );
}
