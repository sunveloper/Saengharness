//! Display-language pick: resolve order, toggle persistence, `t!` arms.

use bot::i18n::{self, Lang};

fn open(dir: &tempfile::TempDir) -> rusqlite::Connection {
    common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db")
}

#[test]
fn stored_pick_wins_over_config() {
    assert_eq!(i18n::resolve(Some("th"), "en"), Lang::Th);
    assert_eq!(i18n::resolve(Some("en"), "th"), Lang::En);
}

#[test]
fn config_used_without_stored_pick() {
    assert_eq!(i18n::resolve(None, "th"), Lang::Th);
    assert_eq!(i18n::resolve(None, " EN "), Lang::En);
}

#[test]
fn unknown_values_fall_back_to_en() {
    assert_eq!(i18n::resolve(Some("fr"), "th"), Lang::Th);
    assert_eq!(i18n::resolve(None, "fr"), Lang::En);
    assert_eq!(i18n::resolve(None, ""), Lang::En);
}

#[test]
fn toggle_persists_and_survives_reload() {
    let _pin = i18n::scoped(Lang::Th);
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(&dir);
    assert_eq!(i18n::load(&conn, "th").unwrap(), Lang::Th);
    assert_eq!(i18n::toggle(&mut conn).unwrap(), Lang::En);
    assert_eq!(i18n::lang(), Lang::En);
    drop(conn);
    // A restart: the stored pick beats config `th`.
    let conn = open(&dir);
    i18n::set(Lang::Th);
    assert_eq!(i18n::load(&conn, "th").unwrap(), Lang::En);
    assert_eq!(i18n::lang(), Lang::En);
}

#[test]
fn macro_follows_current_pick() {
    let _pin = i18n::scoped(Lang::En);
    assert_eq!(bot::t!(th: "เสร็จ", en: "Done"), "Done");
    i18n::set(Lang::Th);
    assert_eq!(bot::t!(th: "เสร็จ", en: "Done"), "เสร็จ");
}

fn thai(text: &str) -> bool {
    text.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c))
}

/// Batch 1 (2026-10-31): every render below is Thai under `Th` and English, Thai-free, under `En`.
#[test]
fn batch1_texts_render_in_english_without_thai() {
    use bot::claude::profile::{
        CLAUDE_MODEL_CHOICES, claude_model_label, effort_label, model_description,
    };
    use bot::kill_job::{KillReport, kill_no_job_text, kill_reply_text, owner_killed_result};

    let report = KillReport {
        killed: vec!["`job1` (pid 7)".into()],
        any_running: true,
        any_pid_missing: true,
    };
    let renders = || {
        let lines = ["a".to_owned()];
        vec![
            kill_reply_text(&report),
            kill_no_job_text().to_owned(),
            owner_killed_result().to_owned(),
            bot::terminal::card_parts("pwsh", "C:\\x", &lines, None, Some("closed"), 10).header,
            bot::terminal::card_parts("pwsh", "C:\\x", &lines, None, None, 10).footer,
            bot::state_sync::diverged_text("C:/r", "main", "0123456789"),
            bot::harness::degenerate_notice("Anvil"),
            bot::harness::idle_retry_notice().to_owned(),
            effort_label("high").unwrap().1.to_owned(),
            model_description(&CLAUDE_MODEL_CHOICES[1]).to_owned(),
            claude_model_label(""),
        ]
    };
    let th = {
        let _th = i18n::scoped(Lang::Th);
        renders()
    };
    assert!(th.iter().all(|t| thai(t)), "{th:?}");
    let _en = i18n::scoped(Lang::En);
    let en = renders();
    assert!(en.iter().all(|t| !thai(t)), "{en:?}");
    assert!(
        en[0].starts_with("🔴 Kill sent: `job1` (pid 7)"),
        "{}",
        en[0]
    );
    assert!(en[3].contains("Closed — closed"), "{}", en[3]);
    assert_eq!(en[8], "High — more thinking, slower");
}

fn has_thai(text: &str) -> bool {
    text.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c))
}

/// Batch 2 (docs/i18n.md Phases): the account panel pieces, held-notice labels, verify notes,
/// skill notices and the small fixed texts render English with no Thai char once pinned En.
#[test]
fn batch2_texts_render_in_english() {
    use bot::claude::account_ui as ui;
    let _en = i18n::scoped(Lang::En);
    let outcome = bot::verify_gate::VerifyOutcome {
        command: "cargo test".to_owned(),
        ok: false,
        timed_out: true,
        exit_code: None,
        output: String::new(),
        env_error: false,
    };
    let texts = [
        ui::invalid_code_text().to_owned(),
        ui::gone_text().to_owned(),
        ui::main_pick_text().to_owned(),
        ui::remove_pick_text().to_owned(),
        ui::start_failed_text(&std::io::Error::other("boom")),
        ui::preparing_text("dir", true),
        ui::keep_text(&ui::ConfirmView {
            dir: String::new(),
            index: 1,
            force_main: true,
            confirm_label: String::new(),
            confirm_emoji: "",
            keep_label: String::new(),
            keep_emoji: "",
        })
        .to_owned(),
        bot::held_notice::show_prompt().to_owned(),
        bot::held_notice::show_detail().to_owned(),
        bot::held_notice::hide().to_owned(),
        bot::held_notice::gone_text().to_owned(),
        bot::verify_gate::held_suffix().to_owned(),
        bot::verify_gate::owner_suffix().to_owned(),
        bot::verify_gate::not_verified_note().to_owned(),
        bot::verify_gate::verify_timeout_note(&outcome, 30),
        bot::verify_gate::verify_env_error_note(&outcome),
        bot::idle_restart::ram_warn_text(900.0, 300.0),
        bot::out::outbox::late_note().to_owned(),
        bot::claude::stream::no_reply_text().to_owned(),
        bot::claude::stream::compact_notice("\"pre_tokens\": 90000"),
        bot::model_pick::default_label().to_owned(),
        bot::agy::run::install_hint().to_owned(),
        bot::agy::profile::MODELS[0].description().to_owned(),
        bot::agy::profile::model_label(None),
    ];
    for text in &texts {
        assert!(!text.is_empty() && !has_thai(text), "not English: {text}");
    }
    assert!(ui::invalid_code_text().contains("Invalid code"));
    assert!(bot::held_notice::show_prompt() == "Show prompt");
    drop(_en);
    let _th = i18n::scoped(Lang::Th);
    assert!(has_thai(bot::held_notice::show_prompt()));
}

struct NoHost;

impl bot::work::WorkHost for NoHost {
    fn run(&self, _backend: &str, _prompt: &str, _channel: u64, _job: &str) -> String {
        String::new()
    }
    fn prepare_session(&self, _channel: u64) -> Result<std::path::PathBuf, String> {
        Ok(std::env::temp_dir())
    }
    fn bind_thread(&self, _thread: u64, _backend: &str, _repo: &str) {}
    fn kill_job(&self, _job: &str) {}
}

/// Batch 3 (docs/i18n.md Phases): the retired-command replies, `!memory` texts,
/// account reasons, reset ETA, the daily report, the eval/agy/recovery notices and the `!work`
/// help + status render English with no Thai char once pinned En.
#[tokio::test]
async fn batch3_texts_render_in_english() {
    use std::sync::Arc;
    let _en = i18n::scoped(Lang::En);

    // work: `!work help` + `!work status` through the fake Discord.
    let dir = tempfile::tempdir().unwrap();
    let settings = common::config::load(&dir.path().join("config.toml"), |_| None).unwrap();
    let discord = crate::fake::Fake::new();
    let conn = common::store::open(&dir.path().join("work.db"), &[bot::MIGRATIONS]).unwrap();
    let work = bot::work::Work::new(
        bot::work::Config::from_settings(&settings),
        Arc::new(bot::work::Store::new(conn)),
        Arc::new(NoHost),
        crate::fake::new_queue(&discord),
        Some(900),
    );
    work.handle_command(twilight_model::id::Id::new(900), "help")
        .await;
    work.handle_command(twilight_model::id::Id::new(900), "status")
        .await;
    work.handle_command(twilight_model::id::Id::new(900), "approve abc")
        .await;
    let sent = discord.lock().sent_contents();
    assert!(sent[0].contains("daily Azure DevOps work"), "{}", sent[0]);
    assert!(sent[1].contains("poll: "), "{}", sent[1]);
    assert!(
        sent[1].contains("No cards in the system yet"),
        "{}",
        sent[1]
    );
    // `approve` is gone: an unknown argument answers the help text, which names no approval step.
    assert!(
        sent[2].contains("`!work now` — post one card per parent for you to confirm")
            && !sent[2].contains("approve"),
        "{}",
        sent[2]
    );

    // memory pending card, daily report.
    let pending = bot::memory_ui::pending_embed(&[]);
    let turn = bot::report::Turn {
        job_id: "j1".to_owned(),
        repo_key: String::new(),
        backend: Some("claude".to_owned()),
        status: "done".to_owned(),
        ts: 1_800_000_010,
        prompt: "fix the bug".to_owned(),
        tokens: serde_json::json!({}),
    };
    let repo = bot::report::Repo {
        label: "acme/app".to_owned(),
        acceptance: Vec::new(),
        turns: vec![turn],
        gates: Vec::new(),
    };
    let report = bot::report::build_report(&[repo], &[], 1_800_000_000, 1_800_086_400).unwrap();
    assert!(report.starts_with("📊 **Daily report**"), "{report}");

    let texts = vec![
        sent.join(
            "
",
        ),
        report,
        pending.description.clone().unwrap(),
        pending.footer.clone().unwrap().text,
        pending.title.clone().unwrap(),
        bot::retired::research().to_owned(),
        bot::retired::usage().to_owned(),
        bot::retired::reply("copilot").unwrap(),
        bot::memory_ui::usage().to_owned(),
        bot::memory_ui::none_pending().to_owned(),
        bot::claude::account::Reason::MainOver.text().to_owned(),
        bot::claude::account::TokenStatus::Expired.icon().to_owned(),
        bot::agy::stream::no_reply().to_owned(),
        bot::jobs::recovery::recovery_empty().to_owned(),
        bot::prompt_eval::run::busy().to_owned(),
        bot::prompt_eval::run::stopped_reason().to_owned(),
    ];
    for text in &texts {
        assert!(!text.is_empty() && !has_thai(text), "not English: {text}");
    }
    assert_eq!(
        bot::retired::research(),
        "❌ `!research` was removed from Saengharness — use `!learn <topic>` instead"
    );
    assert!(texts[7].contains("left: "), "{}", texts[7]);
    drop(_en);
    let _th = i18n::scoped(Lang::Th);
    assert!(has_thai(bot::retired::research()));
    assert!(has_thai(bot::prompt_eval::run::busy()));
}

/// Batch 4 (docs/i18n.md Phases): session-limit card, rule-check report, `!key` card, goal card
/// and notice, gate card, peak ask, profile refusals.
#[test]
fn batch4_texts_render_in_english() {
    use bot::claude::session_limit as sl;
    use bot::gate::{Gate, Status as GateStatus};
    use bot::goal::{EventKind, Goal, GoalEvent, Item, Status as GoalStatus};
    let _en = i18n::scoped(Lang::En);
    let embed_text = |e: &twilight_model::channel::message::Embed| {
        let mut out = e.title.clone().unwrap_or_default();
        out.push('\n');
        out.push_str(e.description.as_deref().unwrap_or_default());
        for f in &e.fields {
            out.push_str(&format!(
                "\n{} {}",
                f.name,
                f.value.replace(sl::CONTINUE_TEXT, "")
            ));
        }
        out
    };
    let offer = embed_text(&sl::offer_embed("Claude", 4_000_000_000.0, true, 0.0));
    assert!(offer.contains("hit its session limit"), "{offer}");
    let past = embed_text(&sl::past_reset_embed("Claude", 4_000_000_000.0));
    let bound = embed_text(&sl::bound_embed("Claude"));

    let findings = bot::rule_check::check_turn(&bot::rule_check::Turn {
        reply: "This final reply is written in plain English only, long enough to pass the letter floor of rule one.",
        owner_prompt: "fix",
        allow_suite: false,
        repo: None,
        baseline: None,
        trace: None,
        trailer: "",
    });
    let report = bot::rule_check::format_report(&findings);
    assert!(
        report.contains("The final reply is not in Thai"),
        "{report}"
    );
    let notice = bot::rule_check::notice("j1", &findings)
        .expect("notice")
        .headline;

    let provider = common::config::profiles::Provider {
        name: "ds".into(),
        display: None,
        base_url: "https://x".into(),
        api_key: String::new(),
        peak: None,
        efforts: Vec::new(),
        last_profile: None,
    };
    let key = bot::key_entry::card(&provider);
    let mut key_text = key.content.clone();
    for row in &key.components {
        if let twilight_model::channel::message::Component::ActionRow(r) = row {
            for c in &r.components {
                if let twilight_model::channel::message::Component::Button(b) = c {
                    key_text.push_str(b.label.as_deref().unwrap_or_default());
                }
            }
        }
    }
    assert!(
        key_text.contains("Enter in Discord") && key_text.contains("not set"),
        "{key_text}"
    );

    let goal = Goal {
        repo_key: "r".into(),
        objective: "ship".into(),
        acceptance: vec![Item {
            id: "a1".into(),
            text: "t".into(),
            met: false,
            met_at: None,
            progress: None,
        }],
        boundary: "b".into(),
        status: GoalStatus::Proposed,
        source_channel: None,
        card: None,
        loop_on: false,
        continuations: 0,
        loop_cap: 3,
        loop_errors: 0,
        loop_until: 0,
        loop_started: 0,
        loop_stall: 0,
        loop_channel: None,
        updated_at: 0,
    };
    let goal_card = embed_text(&bot::goal_ui::card_embed(Some(&goal)));
    assert!(goal_card.contains("awaiting confirmation"), "{goal_card}");
    let goal_line = bot::goal::goal_notice(Some(&GoalEvent {
        kind: EventKind::Proposed,
        goal: goal.clone(),
    }))
    .expect("notice");
    assert!(goal_line.contains("New goal proposed"), "{goal_line}");

    let gate = Gate {
        id: "g1".into(),
        repo_key: "r".into(),
        channel_id: 1,
        question: "Which?".into(),
        options: vec!["a".into(), "b".into()],
        resume_when: "answered".into(),
        status: GateStatus::Open,
        answer: None,
        kind: String::new(),
        message_id: None,
        reminded_at: None,
        created_at: 0,
        resolved_at: None,
    };
    let gate_text = bot::gate_card::card_text(&gate);
    assert!(
        gate_text.contains("Waiting for the owner's answer"),
        "{gate_text}"
    );

    let peak = bot::peak::ask_text(
        &provider,
        chrono::Utc::now(),
        std::time::Duration::from_secs(60),
    );
    assert!(peak.contains("peak time"), "{peak}");
    let known = bot::profiles::known(&common::config::profiles::Catalog::default(), "x")
        .expect_err("unknown profile");

    let texts = [
        offer,
        past,
        bound,
        report,
        notice,
        key_text,
        goal_card,
        goal_line,
        gate_text,
        peak,
        known,
        sl::expired_text().to_owned(),
        sl::busy_text().to_owned(),
        sl::foreign_model_text().to_owned(),
        sl::not_chosen_text().to_owned(),
        sl::thread_gone_text().to_owned(),
        sl::same_repo_reason().to_owned(),
        sl::toggle_off_text().to_owned(),
        sl::toggle_on_text().to_owned(),
        sl::window_line(4_000_000_000.0, false, 0.0),
        bot::gate_card::already().to_owned(),
        bot::gate_card::footer_text().to_owned(),
    ];
    for text in &texts {
        assert!(!text.is_empty() && !has_thai(text), "not English: {text}");
    }
    drop(_en);
    let _th = i18n::scoped(Lang::Th);
    assert!(has_thai(sl::expired_text()));
    assert!(has_thai(bot::gate_card::already()));
}

/// Batch 5 (docs/i18n.md Phases): prompt-eval cards, balance / budget / clear / rollover texts,
/// the job answer header and the preference card render English with no Thai char once pinned En.
#[test]
fn batch5_texts_render_in_english() {
    use bot::prompt_eval::embeds;
    use serde_json::json;
    let _en = i18n::scoped(Lang::En);
    let embed_text = |e: &twilight_model::channel::message::Embed| {
        let mut out = e.title.clone().unwrap_or_default();
        out.push('\n');
        out.push_str(e.description.as_deref().unwrap_or_default());
        for f in &e.fields {
            out.push_str(&format!("\n{}: {}", f.name, f.value));
        }
        out
    };
    let summary = embeds::summary_embed(&[]);
    let start = embeds::start_embed(bot::prompt_eval::MODE_SUITE, std::path::Path::new("suite"));
    let calibration =
        embeds::calibration_embed(&[json!({"prompt": "p", "calibration_ok": false})], &[], 80);
    let pref = bot::preference::card_embed(None);
    let failover = bot::claude::profile::Failover {
        from: "a".to_owned(),
        to: "b".to_owned(),
        resumed: true,
        back: false,
    };
    let texts = [
        embed_text(&summary),
        embed_text(&start),
        embed_text(&calibration),
        embed_text(&pref),
        embeds::phase_text("judge").unwrap().to_owned(),
        embeds::prompt_list_value(
            &["1. a".to_owned(), "2. b".to_owned(), "3. c".to_owned()],
            1,
            12,
        ),
        bot::balance::no_key_text().to_owned(),
        bot::balance::failed_text().to_owned(),
        bot::budget::raise_option().to_owned(),
        bot::budget::stop_option().to_owned(),
        bot::clear::confirmation_text("repo", 3),
        bot::clear::carryover_text(Some("repo"), true),
        bot::clear::carryover_text(None, true),
        bot::claude::run::rollover_notice_resume().to_owned(),
        bot::claude::run::size_notice("turns", "summary"),
        bot::claude::run::failover_text(&failover),
        bot::claude::run::account_gone_text("dir"),
    ];
    for text in &texts {
        assert!(!text.is_empty() && !has_thai(text), "not English: {text}");
    }
    assert!(texts[0].contains("No prompt got a score"), "{}", texts[0]);
    assert!(texts[1].contains("starting"), "{}", texts[1]);
    assert!(texts[2].contains("suspect the rubric"), "{}", texts[2]);
    assert!(texts[3].contains("Discarded"), "{}", texts[3]);
    assert!(texts[8] == "Raise the cap by 1x and continue");
    drop(_en);
    let _th = i18n::scoped(Lang::Th);
    assert!(has_thai(bot::budget::raise_option()));
}

/// Batch 6 (docs/i18n.md Phases): the `!help` body, the profile panel, the follow-up card, the
/// usage dashboard replies, the health report, self-repair, the runner errors and the suite
/// problem render English with no Thai char once pinned En.
#[test]
fn batch6_texts_render_in_english() {
    use bot::profile_panel::{self, Target};
    let _en = i18n::scoped(Lang::En);
    let empty = common::config::profiles::Catalog::default();
    let card = profile_panel::card(&empty, None, Some(&Target::Profile("p".into())));
    let modal = profile_panel::profile_modal(None);
    let failing = [bot::capabilities::CheckResult::new("agy", false, "down")];
    let missing = std::path::Path::new("no-such-suite-folder");
    let texts = [
        bot::dispatch::help_text(true),
        bot::dispatch::help_text(false),
        card.content.clone(),
        modal.title.clone(),
        modal.inputs[0].label.clone(),
        modal.inputs[1].placeholder.clone(),
        bot::jobs::followup::chain_done().to_owned(),
        bot::jobs::followup::card_status(1, 120.0),
        bot::jobs::followup::checking_note(2, true),
        match bot::claude::usage::dashboard::parse_command(Some(1), 2, "!usagedash", true) {
            bot::claude::usage::dashboard::Command::Reply(text) => text,
            other => panic!("expected a reply: {other:?}"),
        },
        bot::claude::usage::dashboard::post_failed_text("boom"),
        bot::capabilities::boot_report(&failing).expect("a report"),
        bot::self_repair::gone().to_owned(),
        bot::runner::RunError::Other("boom".into()).to_string(),
        bot::prompt_eval::suite::suite_problem(missing).expect("a problem"),
        bot::backends::auth_hint("❌ Not logged in · Please run /login", "claude"),
    ];
    for text in &texts {
        assert!(!text.is_empty() && !has_thai(text), "not English: {text}");
    }
    assert!(texts[0].starts_with("**How to use:**"), "{}", texts[0]);
    assert!(texts[1].contains("Type `/agy <message>`"), "{}", texts[1]);
    assert!(texts[2].contains("Remove profile `p`?"), "{}", texts[2]);
    assert!(texts[9].contains("Only the bot's owner"), "{}", texts[9]);
    assert!(
        texts[11].contains("Health check at bot start"),
        "{}",
        texts[11]
    );
    assert_eq!(texts[13], "❌ Error: boom");
    drop(_en);
    let _th = i18n::scoped(Lang::Th);
    assert!(has_thai(&bot::dispatch::help_text(true)));
    assert!(has_thai(bot::jobs::followup::chain_done()));
}
