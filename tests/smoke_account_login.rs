//! Live smoke (docs/smoke-checks.md, docs/claude-accounts.md#login): the login flow with the
//! real `claude auth login`. Temp home only, the owner's real dirs are never touched:
//! `next_new_dir` + `plan_setup` / `apply_setup` make the new profile dir,
//! `Accounts::start_login` spawns the CLI through the `AccountHooks::login` hook `wiring`
//! installs, `wait_url` reads the OAuth URL, the login card text shows it, `cancel` kills the
//! CLI. The card (text + 📋 / 🔄 / ✖ buttons) and the `!login` offer card (text + 🔑) are
//! posted to the `.dev` test channel, read back and deleted. `Accounts::probe` then runs the
//! real `haiku`/`low` ping on the still-logged-out dir: it must fail with output, which is what
//! the 🔄 button and a failed thread open report. No code is submitted, so no login is consumed
//! and nothing is registered.
//! Unverified: a real code paste (consumes a login), the Discord modal and a real client click.
//! Run: `cargo test --test all -- --ignored --exact smoke_account_login::login_flow_shows_the_real_oauth_url --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use bot::claude::account::{
    AccountHooks, AccountSettings, Accounts, apply_setup, plan_setup, spawn_claude_login,
};
use bot::claude::account_ui;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{DeleteButton, Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

fn button_ids(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            Component::Button(button) => button.custom_id,
            _ => None,
        })
        .collect()
}

fn home() -> PathBuf {
    PathBuf::from(
        std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .expect("USERPROFILE or HOME"),
    )
}

#[test]
#[ignore = "live: spawns the real claude auth login on a temp profile, cancels at the URL; run with --ignored"]
fn login_flow_shows_the_real_oauth_url() {
    let started = Instant::now();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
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
    let main = tmp.path().join("home").join(".claude");
    std::fs::create_dir_all(&main).unwrap();
    let inputs = bot::backends::program_inputs(&settings, None, Some(&home()));
    let probe_inputs = inputs.clone();
    let slot: Arc<OnceLock<Weak<Accounts>>> = Arc::new(OnceLock::new());
    let probe_slot = slot.clone();
    let hooks = AccountHooks {
        login: Arc::new(move |env, cwd| spawn_claude_login(&inputs, env, cwd)),
        // What `lifecycle::wiring` installs: one real `usage::trigger_warmup` ping.
        probe: Arc::new(move |dir| {
            let acc = probe_slot
                .get()
                .and_then(Weak::upgrade)
                .expect("accounts alive");
            bot::claude::usage::trigger_warmup(&acc, &probe_inputs, dir)
        }),
        ..AccountHooks::default()
    };
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Arc::new(Accounts::new(
        tmp.path().join("home"),
        AccountSettings::default(),
        conn,
        hooks,
    ));
    let _ = slot.set(Arc::downgrade(&acc));
    let new = acc.next_new_dir();
    assert!(new.starts_with(tmp.path()), "{}", new.display());
    apply_setup(&plan_setup(Path::new(acc.default_dir()), &new)).unwrap();
    assert!(new.is_dir());
    let dir = new.to_string_lossy().into_owned();

    let mut flow = acc.start_login(&dir).expect("claude auth login spawned");
    let url = flow.wait_url(Duration::from_secs(60));
    let output_len = flow.output().len();
    flow.cancel();
    let url = url.unwrap_or_else(|| panic!("no login URL; output_len={output_len}"));
    assert!(url.starts_with("https://"), "url_len={}", url.len());
    assert!(url.contains("oauth"), "url_len={}", url.len());
    let card = account_ui::login_card_text(&acc, &dir, &url, true);
    assert!(card.contains(&url) && card.contains("เพิ่ม account ใหม่"));
    // The card `router::login` posts, sent the same way to the test channel and read back.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ids = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let message = out
            .send(
                channel,
                &Message {
                    content: card.clone(),
                    components: account_ui::login_card_components(1),
                    delete_button: DeleteButton::Always,
                    ..Message::default()
                },
            )
            .await
            .expect("post login card");
        let m = twilight_http::Client::new(token.clone())
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete");
        assert!(
            m.content.contains(&url),
            "card content_len={}",
            m.content.len()
        );
        button_ids(&m.components)
    });
    let has = |verb: &str| ids.iter().any(|i| i.ends_with(&format!(":{verb}:1")));
    assert!(
        has("paste") && has("check") && has("cancel"),
        "📋 / 🔄 / ✖ all accepted by Discord: {ids:?}"
    );
    // The `!login <account>` card: 🔑 carries the account's 1-based index, the only account here.
    let offer = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let message = out
            .send(
                channel,
                &Message {
                    content: account_ui::login_offer_text(&acc, &dir),
                    components: account_ui::login_offer_components(&acc, &dir),
                    delete_button: DeleteButton::Always,
                    ..Message::default()
                },
            )
            .await
            .expect("post login offer card");
        let m = twilight_http::Client::new(token.clone())
            .message(channel, message)
            .await
            .expect("fetch offer card")
            .model()
            .await
            .expect("decode offer card");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete offer card");
        (m.content, button_ids(&m.components))
    });
    assert!(offer.0.contains("login ใหม่"), "{:?}", offer.0);
    let index = acc
        .account_dirs()
        .iter()
        .position(|d| *d == dir)
        .expect("the new dir is listed")
        + 1;
    assert!(
        offer
            .1
            .iter()
            .any(|i| i.ends_with(&format!(":relogin:{index}"))),
        "🔑 carries the account index: {:?}",
        offer.1
    );
    assert!(flow.finished);
    // The 🔄 / failed-thread-open path: the real `haiku`/`low` ping on an account with no token
    // must fail and hand back the CLI's own words (what the reply shows the owner).
    let probe_started = Instant::now();
    let (ok, output) = acc.probe(&dir);
    assert!(!ok, "a logged-out dir cannot answer a ping");
    assert!(
        !output.trim().is_empty(),
        "the failed ping keeps its output"
    );
    println!(
        "probe ok={ok} output_len={} {:.1}s",
        output.len(),
        probe_started.elapsed().as_secs_f64()
    );
    assert!(
        !new.join(".credentials.json").exists(),
        "no code sent, no token written"
    );
    // The disk lists `.claude-N` folders on its own; with the folder gone, only a registry
    // entry could still list it.
    assert!(acc.account_dirs().contains(&dir), "on-disk folder listed");
    std::fs::remove_dir_all(&new).unwrap();
    assert!(!acc.account_dirs().contains(&dir), "nothing registered");
    println!(
        "url_len={} output_len={output_len} buttons={ids:?} {:.1}s",
        url.len(),
        started.elapsed().as_secs_f64()
    );
}
