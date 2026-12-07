//! `bot::components` (ROADMAP §5.8; docs/architecture.md#shared-helpers): the shared builders,
//! plus golden pins of every card that moved onto them. A pin is the card's components as JSON,
//! recorded before the swap (`tests/fixtures/components/<name>.json`); rerecord only on purpose:
//! `COMPONENTS_BLESS=1 cargo test -p bot --test all components`.

use std::path::Path;

use bot::components::{button, option, row, select};
use bot::i18n::{self, Lang};
use serde::Serialize;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::ButtonStyle;

/// Compares `value` as pretty JSON with its golden file; each `scrub` string (a temp path) reads
/// `<tmp>`, in raw and JSON-escaped form.
pub fn pin(name: &str, value: &impl Serialize, scrub: &[&str]) {
    let mut json = serde_json::to_string_pretty(value).unwrap();
    for s in scrub {
        json = json
            .replace(&s.replace('\\', "\\\\"), "<tmp>")
            .replace(s, "<tmp>");
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/components")
        .join(format!("{name}.json"));
    if std::env::var_os("COMPONENTS_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("{json}\n")).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (record with COMPONENTS_BLESS=1)", path.display()));
    assert_eq!(
        json,
        want.replace("\r\n", "\n").trim_end(),
        "pin {name} changed"
    );
}

#[test]
fn a_button_carries_its_id_label_emoji_style_and_state() {
    let b = serde_json::to_value(button(
        "saengharness:x:go".into(),
        "Go",
        Some("▶"),
        ButtonStyle::Success,
        true,
    ))
    .unwrap();
    assert_eq!(b["custom_id"], "saengharness:x:go");
    assert_eq!(b["label"], "Go");
    assert_eq!(b["emoji"]["name"], "▶");
    assert_eq!(b["style"], 3);
    assert_eq!(b["disabled"], true);
    assert!(b.get("url").is_none() && b.get("id").is_none(), "{b}");
    let bare =
        serde_json::to_value(button("i".into(), "L", None, ButtonStyle::Primary, false)).unwrap();
    assert!(bare.get("emoji").is_none(), "{bare}");
}

#[test]
fn a_select_takes_one_value_and_a_row_wraps_it() {
    let opts = vec![
        option(
            "A".into(),
            "a".into(),
            Some("first".into()),
            Some("🅰".into()),
            true,
        ),
        option("B".into(), "b".into(), None, None, false),
    ];
    let r = row(vec![select("sel".into(), "Pick".into(), opts, false)]);
    let Component::ActionRow(r) = r else {
        panic!("not a row")
    };
    let s = serde_json::to_value(&r.components[0]).unwrap();
    assert_eq!(
        (s["min_values"].clone(), s["max_values"].clone()),
        (1.into(), 1.into())
    );
    assert_eq!(s["placeholder"], "Pick");
    assert_eq!(s["options"][0]["description"], "first");
    assert_eq!(s["options"][0]["emoji"]["name"], "🅰");
    assert_eq!(s["options"][0]["default"], true);
    assert!(s["options"][1].get("description").is_none(), "{s}");
}

// ── pins of the migrated cards (Thai pinned: `t!` reads the thread's language) ──

#[test]
fn pin_job_hold_update_followup_and_eval_buttons() {
    let _th = i18n::scoped(Lang::Th);
    pin("job_hold", &bot::job_hold::components(42, "j1"), &[]);
    pin("update", &bot::update::components(7), &[]);
    pin(
        "followup",
        &(
            bot::jobs::followup::card_buttons(2, false),
            bot::jobs::followup::card_buttons(3, true),
        ),
        &[],
    );
    pin(
        "prompt_eval_button",
        &bot::prompt_eval_ui::dashboard_button(),
        &[],
    );
}

#[test]
fn pin_key_entry_card() {
    let _th = i18n::scoped(Lang::Th);
    let provider = common::config::profiles::Provider {
        name: "ds".into(),
        display: None,
        base_url: "https://x".into(),
        api_key: String::new(),
        peak: None,
        efforts: Vec::new(),
        last_profile: None,
    };
    pin(
        "key_entry",
        &bot::key_entry::card(&provider).components,
        &[],
    );
}

#[test]
fn pin_goal_card() {
    let _th = i18n::scoped(Lang::Th);
    let goal: bot::goal::Goal = serde_json::from_value(serde_json::json!({
        "repo_key": "r1", "objective": "ship", "boundary": "", "status": "proposed",
        "source_channel": null, "updated_at": 0,
        "acceptance": [{"id": "a1", "text": "one", "met": true}, {"id": "a2", "text": "two", "met": false}]
    }))
    .unwrap();
    pin("goal", &bot::goal_ui::card_components(Some(&goal)), &[]);
}

#[test]
fn pin_owner_emails_card() {
    let _th = i18n::scoped(Lang::Th);
    let m = bot::owner_emails::card(
        "r1",
        &["a@example.com".to_owned(), "b@example.com".to_owned()],
        &["b@example.com".to_owned()],
    );
    pin("owner_emails", &m.components, &[]);
}

#[test]
fn pin_thread_settings_card() {
    let _th = i18n::scoped(Lang::Th);
    use bot::thread_settings::{Earlier, Space, Workspace};
    let m = bot::thread_settings::card(
        42,
        bot::orchestrator::Mode::Orchestrator,
        None,
        false,
        None,
        &Space::new(Workspace::InPlace, Earlier::default(), false, None),
    );
    let locked = bot::thread_settings::card(
        42,
        bot::orchestrator::Mode::Direct,
        Some(bot::thread_settings::Lock::ConfigOff),
        true,
        None,
        &Space::new(Workspace::Worktree, Earlier::default(), false, None),
    );
    // P8: in-place beside an in-place earlier thread: Start becomes the collision confirm.
    let confirm = bot::thread_settings::card(
        42,
        bot::orchestrator::Mode::Orchestrator,
        None,
        false,
        None,
        &Space::new(
            Workspace::InPlace,
            Earlier {
                threads: vec![(43, Workspace::InPlace)],
                failed: false,
            },
            false,
            None,
        ),
    );
    pin(
        "thread_settings",
        &(m.components, locked.components, confirm.components),
        &[],
    );
}

#[test]
fn pin_kept_card() {
    let _th = i18n::scoped(Lang::Th);
    let rows = [bot::keeper::KeptInfo {
        name: "dev".into(),
        pid: 1,
        state: bot::keeper::KeptState::Running,
        started: std::time::SystemTime::now(),
        log: "x.log".into(),
    }];
    pin("kept", &bot::keeper::ui::card(&rows).components, &[]);
}

#[test]
fn pin_account_cards() {
    use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
    use bot::claude::account_ui;
    let _th = i18n::scoped(Lang::Th);
    let tmp = tempfile::tempdir().unwrap();
    let d2 = tmp.path().join("claude-2");
    std::fs::create_dir_all(tmp.path().join("home/.claude")).unwrap();
    std::fs::create_dir_all(&d2).unwrap();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let settings = AccountSettings {
        config_dirs: vec![d2.to_string_lossy().into_owned()],
        ..AccountSettings::default()
    };
    let acc = Accounts::new(
        tmp.path().join("home"),
        settings,
        conn,
        AccountHooks::default(),
    );
    let view = account_ui::ConfirmView {
        dir: "d".into(),
        index: 2,
        force_main: false,
        confirm_label: "yes".into(),
        confirm_emoji: "✅",
        keep_label: "no".into(),
        keep_emoji: "↩",
    };
    let all = vec![
        account_ui::panel_components(&acc, 0),
        account_ui::main_select(&acc),
        account_ui::relogin_select(&acc),
        account_ui::remove_select(&acc),
        account_ui::remove_confirm_components("C:/x"),
        account_ui::login_card_components(5),
        view.components(),
    ];
    let t = tmp.path().to_string_lossy().into_owned();
    pin("account", &all, &[&t]);
    drop(acc);
}

#[test]
fn pin_session_limit_view() {
    use bot::claude::session_limit::LimitView;
    let _th = i18n::scoped(Lang::Th);
    let fake = crate::session_limit::Fake::new();
    let pick = (Some("opus".to_string()), None);
    let views: Vec<Vec<Component>> = [None, Some("agy".to_string())]
        .into_iter()
        .map(|chosen| {
            LimitView {
                limited: "claude".into(),
                spares: Vec::new(),
                chosen,
                pick: pick.clone(),
                disabled: false,
            }
            .components(fake.as_ref())
        })
        .collect();
    pin("session_limit", &views, &[]);
}

#[test]
fn pin_profile_panel_card() {
    let _th = i18n::scoped(Lang::Th);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[anvil]\ndefault_profile = \"a\"\n\n[provider_p]\nbase_url = \"http://p\"\napi_key = \"\"\n\n[profile_a]\nprovider = \"p\"\nmodel = \"m-a\"\neffort = \"high\"\n",
    )
    .unwrap();
    let catalog = common::config::profiles::read(&path).unwrap();
    let card = bot::profile_panel::card(&catalog, Some("a"), None);
    pin("profile_panel", &card.components, &[]);
}
