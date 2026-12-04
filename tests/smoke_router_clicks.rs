//! Live smoke S11.75 (docs/smoke-checks.md, docs/router.md): the command cards' click handlers
//! (`router/clicks.rs`) driven through the real `Router` over the real Discord delivery path in
//! the test channel. The 💀 Kill card (`kill_button`) is posted, its click is routed: the reply
//! (`!kill` text, no job running) is a normal channel message, read back and deleted. The
//! Claude account panel's ⭐ main pick click posts the main select built from the real
//! `Accounts` (temp home only: `<home>/.claude` and `<home>/.claude-2`, nothing else is
//! touched), read back (text + select options = the account dirs) and deleted. No ephemeral
//! message is ever sent.
//!
//! Unverified: a real client click (the interaction is synthetic, so Discord rejects its ack:
//! the router logs that and carries on) and the in-place card edits (they need a real
//! interaction token). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_router_clicks:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::balance::Balance;
use bot::cards::Cards;
use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::account_ui;
use bot::claude::profile::{BootDefaults, ProfileStore};
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp};
use bot::dispatch::commands::{Commands, JobControl, KILL_ID, kill_button};
use bot::kill_job::{JobProcs, kill_no_job_text};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{LiveProgress, SCHEMA, Settings};
use bot::model_resolve::Models;
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{DeleteButton, Interaction, Message, MessageRef, Out, Twilight};
use bot::router::{Click, Router};
use bot::session::SessionStore;
use bot::thread_naming;
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::ActionRow;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const OWNER: u64 = 42;

fn test_channel() -> (String, Id<ChannelMarker>) {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    (token, channel)
}

/// The real session store behind the backend part of [`JobControl`]; the rest is idle (no job
/// runs, so 💀 finds nothing to kill).
struct StoreJobs(SessionStore);

impl JobControl for StoreJobs {
    fn running(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn cancel_pending(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn owner_spoke(&self, _: u64) -> bool {
        false
    }
    fn continue_on(&self, _: u64, _: u32) {}
    fn continue_take(&self, _: u64) -> bool {
        false
    }
    fn backend(&self, channel: u64) -> String {
        self.0.get_backend(channel).to_owned()
    }
    fn set_backend(&self, channel: u64, backend: &str) -> bool {
        self.0.set_backend(channel, backend)
    }
    fn display_name(&self, backend: &str) -> String {
        thread_naming::label(backend).to_owned()
    }
    fn clear_reset(&self, _: u64) {}
    fn repo(&self, _: u64) -> Option<String> {
        None
    }
    fn mute_carryover(&self, _: &str) -> bool {
        false
    }
}

struct NoHttp;

impl UsageHttp for NoHttp {
    fn get(&self, _: &str, _: &[(&str, String)]) -> HttpReply {
        HttpReply {
            status: 0,
            body: None,
            headers: Vec::new(),
        }
    }
}

/// The owner's click on `custom_id` of the posted card `card`, as the gateway would build it.
fn click(custom_id: &str, channel: Id<ChannelMarker>, card: MessageRef) -> Click {
    Click {
        custom_id: custom_id.to_owned(),
        user: Some(Id::new(OWNER)),
        channel: Some(channel),
        parent: None,
        interaction: Interaction {
            application_id: Id::new(1),
            id: Id::new(2),
            token: "smoke-token-no-such-interaction".to_owned(),
            message: Some(card),
            acknowledged: false,
        },
        components: Vec::new(),
        v2: false,
        values: Vec::new(),
    }
}

/// (custom ids, select option values) of every component in the rows.
fn ids_and_values(components: &[Component]) -> (Vec<String>, Vec<String>) {
    let (mut ids, mut values) = (Vec::new(), Vec::new());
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
#[ignore = "live: Discord test channel; run with --ignored"]
fn command_card_clicks_post_their_replies_through_the_real_router() {
    let (token, channel) = test_channel();
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let home = tmp.path().join("home");
    let main_dir = home.join(".claude");
    let second = home.join(".claude-2");
    for dir in [&main_dir, &second] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db()));
        let accounts = Arc::new(Accounts::new(
            home.clone(),
            AccountSettings::default(),
            db(),
            AccountHooks::default(),
        ));
        let live = rusqlite::Connection::open_in_memory().unwrap();
        live.execute_batch(SCHEMA).unwrap();
        let queue = EditQueue::new(out.clone(), Timing::default());
        let commands = Arc::new(Commands {
            goals: None,
            browser: Default::default(),
            bsk: None,
            forget: None,
            sessions: Arc::new(SessionStore::new(tmp.path(), "claude", db())),
            jobs: Arc::new(StoreJobs(SessionStore::new(tmp.path(), "claude", db()))),
            procs: Arc::new(JobProcs::default()),
            accounts: accounts.clone(),
            models: Arc::new(Models {
                threads: sessions,
                claude: Arc::new(ProfileStore::new(
                    tmp.path(),
                    BootDefaults {
                        model: String::new(),
                        effort: String::new(),
                    },
                    accounts.clone(),
                )),
                backends: Vec::new(),
                profiles: None,
            }),
            progress: LiveProgress::new(live, Settings::default(), queue.clone()),
            limit: None,
            usage: None,
            memory: None,
            balance: Arc::new(Balance::new(
                Arc::new(NoHttp),
                String::new(),
                UsageFetcher::monotonic(),
            )),
            skills: None,
            eval: None,
            work: None,
            ledger: None,
        });
        let (turns, _dispatcher) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new(
            queue,
            Arc::new(Cards::new(db())),
            Some(channel),
            Some(Id::new(OWNER)),
            turns,
        )
        .with_commands(commands);

        // The newest message of the channel, which must be the bot's own.
        let latest = || async {
            let found = client
                .channel_messages(channel)
                .limit(1)
                .await
                .expect("list messages")
                .models()
                .await
                .expect("decode messages");
            let posted = found.into_iter().next().expect("a message was posted");
            assert!(posted.author.bot, "latest message is not the bot's");
            posted
        };
        let delete = |id| {
            let out = out.clone();
            async move {
                out.delete(MessageRef {
                    channel,
                    message: id,
                })
                .await
                .expect("delete")
            }
        };

        // 💀 Kill: post the card with the real button, route its click.
        let step = Instant::now();
        let card = out
            .send(
                channel,
                &Message {
                    content: "smoke: ⏳ working".to_owned(),
                    components: vec![Component::ActionRow(ActionRow {
                        id: None,
                        components: vec![kill_button()],
                    })],
                    delete_button: DeleteButton::Never,
                    ..Message::default()
                },
            )
            .await
            .expect("post kill card");
        let target = MessageRef {
            channel,
            message: card,
        };
        router.click(click(KILL_ID, channel, target)).await;
        let reply = latest().await;
        assert_ne!(reply.id, card, "a reply was posted after the card");
        println!(
            "kill: read back {:?} in {} ms",
            reply.content,
            step.elapsed().as_millis()
        );
        assert_eq!(reply.content, kill_no_job_text());
        delete(reply.id).await;
        delete(card).await;

        // ⭐ main pick on the account panel: the reply is the main select over the real dirs.
        let step = Instant::now();
        let panel = out
            .send(
                channel,
                &Message {
                    content: "smoke: account panel".to_owned(),
                    delete_button: DeleteButton::Never,
                    ..Message::default()
                },
            )
            .await
            .expect("post panel");
        let target = MessageRef {
            channel,
            message: panel,
        };
        router
            .click(click(&account_ui::custom_id("main_pick"), channel, target))
            .await;
        let reply = latest().await;
        assert_ne!(reply.id, panel);
        let (ids, values) = ids_and_values(&reply.components);
        println!(
            "main_pick: read back {:?} ids={ids:?} values={values:?} in {} ms",
            reply.content,
            step.elapsed().as_millis()
        );
        assert_eq!(reply.content, account_ui::main_pick_text());
        assert!(
            ids.contains(&account_ui::custom_id("main")),
            "select id: {ids:?}"
        );
        assert_eq!(
            values,
            ["1", "2"],
            "one option per account dir ({})",
            accounts.account_dirs().len()
        );
        delete(reply.id).await;
        delete(panel).await;
    });
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
