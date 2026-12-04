//! Live smoke (docs/smoke-checks.md, docs/watch.md, docs/progress.md): the ⏳ card's status lines
//! show the running backend, the last progress and the finished call as bare spans
//! (`Running 5m0s · In progress 10s`, `Done 2m17s`), all English, no `HH:MM:SS` clock; the bot
//! phase line is a bare `🤖 System: Waiting for backend` (owner 2026-11-03: the model line names
//! the pick). The card (owner 2026-11-03) has no title and no footer: author `Working…`, one
//! `⏳ Job j1` field = model line, account + `⏱️`, a blank line, `🛠️ 2 · 📝 1` and the status lines
//! (one blank line between groups, owner 2026-11-06).
//! A real `JobPhases` + `Watch` snapshot (fake clock) builds the status lines, `progress_embed`
//! wraps them, the card is posted to the `.dev` test channel, read back and deleted.
//! Unverified: a real job ticking the card.
//! Run: `cargo test --test all -- --ignored --exact smoke_progress_status::status_field_shows_bare_spans --nocapture`.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use bot::job_phase::JobPhases;
use bot::jobs::WAITING_PHASE;
use bot::jobs::summary::Summary;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{Activity, progress_embed, working};
use bot::out::{DeleteButton, Message, MessageRef, Out, Twilight};
use bot::watch::{Limits, Watch};
use common::config;
use common::redact::SharedRedactor;
use serde_json::json;
use twilight_model::id::Id;

#[test]
#[ignore = "live: posts a ⏳ card to the test channel; run with --ignored"]
fn status_field_shows_bare_spans() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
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

    let t0 = 1_000.0;
    let now = Arc::new(Mutex::new(t0));
    let clock = now.clone();
    let phases = JobPhases::with_clock(move || *clock.lock().unwrap());
    phases.set_phase("j1", WAITING_PHASE);
    phases.backend_started("j1", "Claude");
    let mut watch = Watch::new(Limits::default(), t0);
    let text =
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "hi"}]}});
    watch.feed(&format!("{text}\n"), t0 + 290.0);
    *now.lock().unwrap() = t0 + 300.0;
    let status = phases
        .status_line("j1", None, Some(&watch.snapshot(t0 + 300.0)))
        .expect("status");
    assert_eq!(
        status,
        "🤖 System: Waiting for backend\n\
         🟢 backend (Claude) call 1: Running 5m0s · In progress 10s"
    );
    phases.backend_finished("j1", false);
    *now.lock().unwrap() = t0 + 437.0;
    let done = phases.status_line("j1", None, None).expect("done");
    let done = done.lines().last().expect("backend line").to_owned();
    assert_eq!(done, "✅ backend (Claude): Done 2m17s · busy 5m0s · 1 call");
    let want = format!(
        "🤖 Claude ▸ Opus 5.5\n👤 som...lse@example.com · 📁 .claude-2 · ⏱️ 7m17s\n\n🛠️ 2 · 📝 1\n{status}\n{done}"
    );
    let head = Summary {
        job_id: "j1".into(),
        secs: 437,
        backend: "claude".into(),
        model: Some("opus".into()),
        account: Some("som...lse@example.com - .claude-2".into()),
        ..Summary::default()
    };
    let activity = Activity {
        lines: vec!["🔧 edit 'x.py'".to_owned()],
        tool_count: 2,
        file_count: 1,
        usage: None,
    };
    let card = progress_embed(&head, Some(&activity), None, &[&status, &done]);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (author, field, footer) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let http = twilight_http::Client::new(token);
        let message = out
            .send(
                channel,
                &Message {
                    embeds: vec![card],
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
        let embed = m.embeds.first().expect("card embed read back");
        let author = embed.author.as_ref().map(|a| a.name.clone());
        let field = embed
            .fields
            .iter()
            .find(|f| f.name == "⏳ Job j1")
            .map(|f| f.value.clone())
            .expect("job field read back");
        assert!(embed.title.is_none(), "{:?}", embed.title);
        let footer = embed.footer.as_ref().map(|f| f.text.clone());
        (author, field, footer)
    });
    assert_eq!(field, want);
    assert_eq!(footer, None, "the counts moved into the job field");
    // Author line: `Working…` only.
    assert_eq!(author.as_deref(), Some(working()));
    println!(
        "read back: {author:?} {field} {footer:?} {:.1}s",
        started.elapsed().as_secs_f64()
    );
}
