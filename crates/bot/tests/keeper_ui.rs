//! `!kept` card, stop click, summary line, prompt hint and thread-close stop
//! (docs/designs/agy-usage.md Part 2, K5-K7). Uses the process-global keep service; each test
//! owns a distinct thread id.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bot::i18n::{self, Lang};
use bot::keeper::api::{self, KeepService};
use bot::keeper::{Keeper, KeeperLimits, ui};

fn svc() -> &'static Arc<KeepService> {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap());
        let keeper = Arc::new(Keeper::new(
            dir.path().join("data"),
            KeeperLimits {
                max_per_thread: 3,
                max_total: 20,
                idle_ttl: Duration::from_secs(600),
                log_max_bytes: 1 << 20,
            },
        ));
        api::install(Arc::new(KeepService::new(keeper, 1, true)));
    });
    api::service().unwrap()
}

/// Start a ~30 s process `name` for `thread`.
fn start(thread: u64, name: &str) {
    let dir = tempfile::tempdir().unwrap();
    let roots = vec![dir.path().to_path_buf()];
    let (prog, args): (&str, Vec<String>) = if cfg!(windows) {
        ("ping", vec!["-n".into(), "30".into(), "127.0.0.1".into()])
    } else {
        ("sleep", vec!["30".into()])
    };
    let env: Vec<(String, String)> = std::env::vars().collect();
    svc()
        .keeper
        .start(thread, name, dir.path(), prog, &args, &env, &roots)
        .unwrap();
}

fn text(m: &bot::out::Message) -> String {
    m.embeds[0].description.clone().unwrap()
}

#[test]
fn kept_card_empty_says_none_without_buttons() {
    let _en = i18n::scoped(Lang::En);
    svc();
    let m = ui::list_card(9001).unwrap();
    assert!(text(&m).contains("keeps no processes"), "{}", text(&m));
    assert!(m.components.is_empty());
}

#[test]
fn kept_card_lists_running_process_with_stop_button_and_click_stops_it() {
    let _en = i18n::scoped(Lang::En);
    start(9002, "dev");
    let m = ui::list_card(9002).unwrap();
    let t = text(&m);
    assert!(t.contains("`dev`") && t.contains("running"), "{t}");
    let json = serde_json::to_string(&m.components).unwrap();
    assert!(json.contains("saengharness:kept:stop:dev"), "{json}");
    assert_eq!(ui::running_count(9002), Some(1));
    assert_eq!(ui::summary_line(1), "kept: 1");

    // another thread's click: not found, process stays
    assert!(
        ui::click(9003, "saengharness:kept:stop:dev")
            .unwrap()
            .is_err()
    );
    assert_eq!(ui::running_count(9002), Some(1));

    let after = ui::click(9002, "saengharness:kept:stop:dev")
        .unwrap()
        .unwrap();
    assert!(text(&after).contains("keeps no processes"));
    assert_eq!(ui::running_count(9002), None);
    assert!(ui::click(9002, "saengharness:emails:pick:x").is_none());
}

#[test]
fn summary_line_appends_only_with_running_processes() {
    let _en = i18n::scoped(Lang::En);
    let mut card = bot::jobs::summary::summary_embed(&Default::default());
    let before = card.description.clone();
    ui::add_summary_line(&mut card, 9004);
    assert_eq!(card.description, before);
    start(9004, "w");
    ui::add_summary_line(&mut card, 9004);
    assert!(card.description.unwrap().ends_with("\nkept: 1"));
    ui::stop_on_close(9004, "test");
}

#[test]
fn thread_close_stops_its_processes_only() {
    start(9005, "a");
    start(9006, "b");
    assert_eq!(ui::stop_on_close(9005, "deleted"), 1);
    assert_eq!(ui::running_count(9005), None);
    assert_eq!(ui::running_count(9006), Some(1));
    ui::stop_on_close(9006, "test");
}

#[test]
fn prompt_line_follows_enabled() {
    assert!(api::prompt_line(false).is_none());
    let line = api::prompt_line(true).unwrap();
    assert!(line.contains("\"$SAENGHARNESS_KEEP_EXE\" keep start <name> -- <cmd>"));
    assert!(line.is_ascii());
}
