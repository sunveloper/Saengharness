//! Claude main account: main account, weekly + 5h guard,
//! overrides, the one resolver every renderer reads (`effective_dir`), and the account panel.
//! The usage-fetch half of that file lives in `claude_usage.rs`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::account_ui::{self, Pick};
use bot::claude::usage::dashboard::{self, UsageDashboard};
use bot::claude::usage::{self, HttpReply, UsageFetcher, UsageHttp};
use serde_json::{Map, Value, json};
use twilight_model::channel::message::Component;

type Usage = Arc<Mutex<HashMap<String, (Option<f64>, Option<f64>)>>>;
/// Probe hook record: the dirs pinged so far, and what the next ping answers.
type Probes = Arc<Mutex<(Vec<String>, bool)>>;

struct Fx {
    d1: String,
    d2: String,
    d3: String,
    acc: Accounts,
    usage: Usage,
    probes: Probes,
    tmp: tempfile::TempDir,
}

impl Fx {
    fn weekly(&self, dir: &str, pct: Option<f64>) {
        self.usage.lock().unwrap().entry(dir.into()).or_default().0 = pct;
    }
    fn session(&self, dir: &str, pct: Option<f64>) {
        self.usage.lock().unwrap().entry(dir.into()).or_default().1 = pct;
    }
    /// A second `Accounts` on the same db: what a bot restart sees.
    fn restart(&self) -> Accounts {
        build(
            self.tmp.path(),
            self.acc.settings.clone(),
            self.usage.clone(),
            self.probes.clone(),
        )
    }
}

fn build(tmp: &Path, settings: AccountSettings, usage: Usage, probes: Probes) -> Accounts {
    let conn = common::store::open(&tmp.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let hooks = AccountHooks {
        payload: payload_of(usage),
        probe: Arc::new(move |dir: &str| {
            let mut p = probes.lock().unwrap();
            p.0.push(dir.to_owned());
            (p.1, String::new())
        }),
        session_id: Arc::new({
            let sessions = tmp.join("sessions");
            move |cid| {
                let text = std::fs::read_to_string(sid_file(&sessions, cid)).ok()?;
                Some(text.trim().to_owned()).filter(|s| !s.is_empty())
            }
        }),
        clear_session: Arc::new({
            let sessions = tmp.join("sessions");
            move |cid| {
                let _ = std::fs::remove_file(sid_file(&sessions, cid));
            }
        }),
        ..AccountHooks::default()
    };
    Accounts::new(tmp.join("home"), settings, conn, hooks)
}

/// The session store's id file (`SESSION_ID_FILE`), as `wiring` reads it.
fn sid_file(sessions: &Path, cid: u64) -> std::path::PathBuf {
    sessions.join(cid.to_string()).join("claude_session_id.txt")
}

fn payload_of(usage: Usage) -> bot::claude::account::PayloadHook {
    Arc::new(move |dir: &str| {
        let (weekly, session) = usage.lock().unwrap().get(dir).copied().unwrap_or_default();
        let mut data = Map::new();
        if let Some(w) = weekly {
            data.insert("seven_day".into(), json!({"utilization": w}));
        }
        if let Some(s) = session {
            data.insert("five_hour".into(), json!({"utilization": s}));
        }
        (!data.is_empty()).then_some(Value::Object(data))
    })
}

fn fx() -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let d1 = tmp.path().join("home").join(".claude");
    let d2 = tmp.path().join("c2");
    let d3 = tmp.path().join("c3");
    for (d, mail) in [(&d1, "a@x.com"), (&d2, "b@y.com"), (&d3, "c@z.com")] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(
            d.join(".claude.json"),
            json!({"oauthAccount": {"emailAddress": mail}}).to_string(),
        )
        .unwrap();
        std::fs::write(
            d.join(".credentials.json"),
            json!({"claudeAiOauth": {"accessToken": format!("tok-{mail}")}}).to_string(),
        )
        .unwrap();
    }
    let [d1, d2, d3] = [&d1, &d2, &d3].map(|p| p.to_string_lossy().into_owned());
    let settings = AccountSettings {
        config_dirs: vec![d2.clone(), d3.clone()],
        weekly_max_pct: 90,
        session_max_pct: 100,
        ..AccountSettings::default()
    };
    let usage = Usage::default();
    let probes: Probes = Arc::new(Mutex::new((Vec::new(), true)));
    let acc = build(tmp.path(), settings, usage.clone(), probes.clone());
    Fx {
        tmp,
        d1,
        d2,
        d3,
        acc,
        usage,
        probes,
    }
}

fn chosen(acc: &Accounts) -> (String, &'static str) {
    let (dir, reason) = acc.choose_default();
    (dir, reason.as_str())
}

#[test]
fn main_defaults_to_account_one_and_can_be_set() {
    let f = fx();
    assert_eq!(f.acc.get_main_dir(), f.d1);
    f.acc.set_main_dir("b@y.com").unwrap();
    assert_eq!(f.restart().get_main_dir(), f.d2);
    assert!(f.acc.set_main_dir("nobody").is_err());
}

#[test]
fn guard_off_uses_the_manual_default() {
    let mut f = fx();
    f.acc.settings.weekly_max_pct = 0;
    f.acc.set_default_dir(&f.d3).unwrap();
    assert_eq!(chosen(&f.acc), (f.d3.clone(), "manual"));
}

#[test]
fn main_under_threshold_wins() {
    let f = fx();
    f.acc.set_main_dir(&f.d2).unwrap();
    f.weekly(&f.d2, Some(42.0));
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "main_ok"));
    assert_eq!(f.acc.thread_dir(5), f.d2);
}

#[test]
fn unknown_usage_trusts_main() {
    let f = fx();
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
}

#[test]
fn main_over_threshold_picks_the_least_used_spare() {
    let f = fx();
    f.weekly(&f.d1, Some(95.0));
    f.weekly(&f.d2, Some(70.0));
    f.weekly(&f.d3, Some(30.0));
    assert_eq!(chosen(&f.acc), (f.d3.clone(), "main_over"));
    f.weekly(&f.d3, None);
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "main_over"));
}

#[test]
fn main_over_with_no_spare_stays_on_main() {
    let mut f = fx();
    f.acc.settings.config_dirs.clear();
    f.weekly(&f.d1, Some(99.0));
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_over_no_spare"));
}

#[test]
fn switch_away_while_main_is_fine_needs_confirm_and_then_overrides() {
    let f = fx();
    f.weekly(&f.d1, Some(42.0));
    let (applied, warning) = f.acc.request_switch(&f.d2).unwrap();
    let warning = warning.unwrap();
    assert!(
        !applied
            && warning.contains("42%")
            && warning.contains("90%")
            && warning.contains("a@x.com")
    );
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
    f.acc.set_override(&f.d2, false).unwrap();
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "override"));
    assert_eq!(f.acc.thread_dir(6), f.d2);
}

#[test]
fn switch_to_main_never_warns_and_clears_the_override() {
    let f = fx();
    f.weekly(&f.d1, Some(42.0));
    f.acc.set_override(&f.d2, false).unwrap();
    assert_eq!(f.acc.request_switch(&f.d1).unwrap(), (true, None));
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
}

#[test]
fn switch_when_main_is_over_applies_without_warning() {
    let f = fx();
    f.weekly(&f.d1, Some(95.0));
    assert_eq!(f.acc.request_switch(&f.d3).unwrap(), (true, None));
    assert_eq!(chosen(&f.acc), (f.d3.clone(), "override"));
}

#[test]
fn override_expires_when_main_weekly_resets() {
    let f = fx();
    f.weekly(&f.d1, Some(60.0));
    f.acc.set_override(&f.d2, false).unwrap();
    f.weekly(&f.d1, Some(75.0));
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "override"));
    f.weekly(&f.d1, Some(3.0));
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
    assert!(f.acc.get_override().is_none());
}

#[test]
fn summary_marks_main_effective_and_weekly() {
    let f = fx();
    f.weekly(&f.d1, Some(42.0));
    f.weekly(&f.d2, Some(10.0));
    f.session(&f.d1, Some(77.0));
    assert_eq!(f.acc.rows().0[0].session, Some(77.0));
    let text = f.acc.summary();
    assert!(
        text.contains('⭐') && text.contains("42%") && text.contains("10%") && text.contains('✅')
    );
    // Both windows come from rows(); 5h% listed above weekly% (owner 2026-10-22).
    assert!(text.contains("5h 77%") && text.find("5h 77%") < text.find("weekly 42%"));
}

#[test]
fn panel_embed_has_one_field_per_account_plus_rule_and_controls() {
    let f = fx();
    f.weekly(&f.d1, Some(42.0));
    let embed = account_ui::panel_embed(&f.acc, 0);
    let names: Vec<&str> = embed.fields.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(
        names[..3],
        ["1. a@x.com - .claude", "2. b@y.com - c2", "3. c@z.com - c3"]
    );
    assert!(names[3].starts_with('📏') && names[4].starts_with('🛠'));
    let first = &embed.fields[0].value;
    assert!(first.contains("⭐ main") && first.contains('✅') && first.contains("42%"));
    assert!(embed.fields[1].value.contains("ไม่ทราบ"));
}

/// `n` logged-in accounts with long labels and usage bars (`config_dirs`), plus `~/.claude`.
fn many(n: usize) -> (tempfile::TempDir, Accounts) {
    let tmp = tempfile::tempdir().unwrap();
    let usage = Usage::default();
    let mut dirs = Vec::new();
    for i in 0..=n {
        let d = if i == 0 {
            tmp.path().join("home").join(".claude")
        } else {
            tmp.path().join(format!("claude-account-folder-{i:02}"))
        };
        std::fs::create_dir_all(&d).unwrap();
        let mail = format!("owner.account.number.{i:02}@example-workspace.com");
        std::fs::write(
            d.join(".claude.json"),
            json!({"oauthAccount": {"emailAddress": mail}}).to_string(),
        )
        .unwrap();
        std::fs::write(
            d.join(".credentials.json"),
            json!({"claudeAiOauth": {"accessToken": "tok", "expiresAt": 1}}).to_string(),
        )
        .unwrap();
        let d = d.to_string_lossy().into_owned();
        usage
            .lock()
            .unwrap()
            .insert(d.clone(), (Some(55.0), Some(66.0)));
        if i > 0 {
            dirs.push(d);
        }
    }
    let settings = AccountSettings {
        config_dirs: dirs,
        weekly_max_pct: 90,
        session_max_pct: 100,
        ..AccountSettings::default()
    };
    let probes: Probes = Arc::new(Mutex::new((Vec::new(), true)));
    let acc = build(tmp.path(), settings, usage, probes);
    (tmp, acc)
}

/// 23 accounts posted nothing live (2026-10-25 `dashboard: account panel failed error=request
/// fields have invalid values: embed at index 0 is invalid`): twilight sums the 6000 embed
/// budget in UTF-8 bytes and every account was one Thai field on one embed. Every page of a
/// 31-account panel passes twilight's embed and component checks; the select and the fields
/// are that page's accounts, ◀ ▶ point at the pages around it.
#[test]
fn every_panel_page_fits_discords_limits_with_many_accounts() {
    let (_tmp, acc) = many(30);
    let pages = account_ui::pages(&acc);
    assert_eq!(pages, 31usize.div_ceil(account_ui::PAGE));
    for page in 0..pages {
        let embed = account_ui::panel_embed(&acc, page);
        let first = embed.fields[0].name.clone();
        let footer = embed.footer.clone().map(|f| f.text);
        let valid = twilight_validate::message::embeds(&[embed]).map_err(|e| e.to_string());
        assert_eq!(valid, Ok(()), "page {page}");
        assert!(first.starts_with(&format!("{}. ", page * account_ui::PAGE + 1)));
        assert_eq!(
            footer.as_deref(),
            Some(format!("หน้า {}/{pages} — ทั้งหมด 31 account", page + 1).as_str())
        );
        let components = account_ui::panel_components(&acc, page);
        let valid =
            twilight_validate::message::components(&components, false).map_err(|e| e.to_string());
        assert_eq!(valid, Ok(()), "page {page}");
        let options = account_ui::switch_options(&acc, page);
        assert!(!options.is_empty() && options.len() <= account_ui::PAGE);
        let ids: Vec<String> = components
            .iter()
            .filter_map(|c| match c {
                Component::ActionRow(r) => Some(r.components.iter()),
                _ => None,
            })
            .flatten()
            .filter_map(|c| match c {
                Component::Button(b) => b.custom_id.clone(),
                Component::SelectMenu(m) => Some(m.custom_id.clone()),
                _ => None,
            })
            .collect();
        let id = |a: String| format!("saengharness:claude_account:{a}");
        assert!(ids.contains(&id(format!("switch:{page}"))));
        assert!(ids.contains(&id(format!("page:{}", page + 1))));
    }
    // An index past the end shows the last page.
    let last = account_ui::panel_embed(&acc, 99).footer.map(|f| f.text);
    assert_eq!(
        last,
        Some(format!("หน้า {pages}/{pages} — ทั้งหมด 31 account"))
    );
}

/// AGENTS.md one-resolver rule: the stored default (account 2) differs from the resolved
/// account (1: main over its cap, spare 1 is the least used). The switch select's `default`
/// option, the ✅ row of the panel embed and the ✅ row of the summary all name account 1.
#[test]
fn renderers_agree_on_the_effective_account_when_stored_differs() {
    let f = fx();
    f.acc.set_main_dir(&f.d2).unwrap();
    f.acc.set_default_dir(&f.d2).unwrap();
    f.weekly(&f.d1, Some(5.0));
    f.weekly(&f.d2, Some(100.0));
    f.weekly(&f.d3, Some(100.0));
    assert_eq!(f.acc.get_default_dir(), f.d2);
    assert_eq!(f.acc.effective_dir(), f.d1);
    let selected: Vec<String> = account_ui::switch_options(&f.acc, 0)
        .into_iter()
        .filter(|o| o.default)
        .map(|o| o.value)
        .collect();
    assert_eq!(selected, ["1"]);
    let embed = account_ui::panel_embed(&f.acc, 0);
    let ticked: Vec<&str> = embed
        .fields
        .iter()
        .filter(|x| x.value.starts_with('✅'))
        .map(|x| x.name.as_str())
        .collect();
    assert_eq!(ticked, ["1. a@x.com - .claude"]);
    let summary = f.acc.summary();
    let tick_line = summary.lines().find(|l| l.starts_with('✅')).unwrap();
    assert!(tick_line.contains("1. `a@x.com - .claude`"), "{summary}");
}

#[test]
fn picking_main_while_over_its_cap_warns_and_can_be_forced() {
    let f = fx();
    f.acc.set_main_dir(&f.d2).unwrap();
    f.weekly(&f.d1, Some(5.0));
    f.weekly(&f.d2, Some(100.0));
    let (applied, warning) = f.acc.request_switch(&f.d2).unwrap();
    assert!(!applied && warning.unwrap().contains("100%"));
    assert_eq!(f.acc.effective_dir(), f.d1);
    let view = account_ui::confirm_switch_view(&f.acc, &f.d2);
    assert!(view.force_main && view.confirm_label == "บังคับใช้ main");
    f.acc.set_override(&f.d2, true).unwrap();
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "override"));
    f.weekly(&f.d2, Some(3.0));
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "main_ok"));
}

/// After a change, a repainted panel reads the resolver: account 2 becomes the ✅ row and
/// the select's default (the Discord edit of every open panel is M3.10 wiring).
#[test]
fn a_repainted_panel_follows_the_new_effective_account() {
    let f = fx();
    f.acc.set_main_dir(&f.d2).unwrap();
    f.weekly(&f.d1, Some(5.0));
    f.weekly(&f.d2, Some(100.0));
    f.acc.set_override(&f.d2, true).unwrap();
    let embed = account_ui::panel_embed(&f.acc, 0);
    assert!(embed.fields[1].value.starts_with('✅'));
    let selected: Vec<String> = account_ui::switch_options(&f.acc, 0)
        .into_iter()
        .filter(|o| o.default)
        .map(|o| o.value)
        .collect();
    assert_eq!(selected, ["2"]);
}

#[test]
fn login_card_default_button_goes_through_the_guard() {
    let f = fx();
    f.weekly(&f.d1, Some(42.0));
    let outcome = account_ui::pick_default(&f.acc, &f.d2).unwrap();
    assert_eq!(f.acc.effective_dir(), f.d1);
    assert_ne!(f.acc.get_default_dir(), f.d2);
    let Pick::Confirm { text, view } = outcome else {
        panic!("expected the confirm question, got {outcome:?}")
    };
    assert!(text.contains("a@x.com") && text.contains("42%") && text.contains("90%"));
    assert_eq!(view.dir, f.d2);
}

#[test]
fn main_reply_names_the_account_threads_actually_get() {
    let f = fx();
    f.weekly(&f.d1, Some(5.0));
    f.weekly(&f.d2, Some(100.0));
    let text = account_ui::main_selected(&f.acc, "2").unwrap();
    assert_eq!(f.acc.get_main_dir(), f.d2);
    assert_eq!(f.acc.effective_dir(), f.d1);
    assert!(text.contains("a@x.com"), "{text}");
    assert_eq!(
        f.acc.new_thread_account_text(),
        format!(
            "thread ใหม่ใช้ Claude account `{}`",
            f.acc.account_label(&f.d1)
        )
    );
}

#[test]
fn thread_a_keeps_account_after_switch_and_restart() {
    let f = fx();
    f.weekly(&f.d1, Some(10.0));
    assert_eq!(f.acc.thread_dir(11), f.d1);
    let (applied, warning) = f.acc.request_switch(&f.d2).unwrap();
    assert!(!applied && warning.is_some());
    f.acc.set_override(&f.d2, false).unwrap();

    let after = f.restart();
    assert_eq!(chosen(&after), (f.d2.clone(), "override"));
    let back = after.thread_dir(11);
    assert_eq!(back, f.d1);
    assert!(after.env_for(&back).is_empty());
    assert_eq!(after.thread_pin(11), Some(f.d1.clone()));
    assert_eq!(after.thread_pin(12), None);
    let new = after.thread_dir(12);
    assert_eq!(new, f.d2);
    assert_eq!(
        after.env_for(&new),
        vec![("CLAUDE_CONFIG_DIR".to_string(), f.d2.clone())]
    );
}

// ── 5h (session) window ──────────────────────────────────────────────

#[test]
fn main_over_five_hour_window_sends_new_threads_to_a_spare() {
    let f = fx();
    f.weekly(&f.d1, Some(50.0));
    f.weekly(&f.d2, Some(20.0));
    f.session(&f.d1, Some(100.0));
    assert_eq!(f.acc.main_is_fine(), (false, Some(50.0), Some(100.0)));
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "main_over"));
    assert_eq!(f.acc.effective_dir(), f.d2);
}

#[test]
fn five_hour_under_cap_or_unknown_keeps_main() {
    let f = fx();
    f.weekly(&f.d1, Some(50.0));
    f.session(&f.d1, Some(99.0));
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
    f.session(&f.d1, None);
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
}

#[test]
fn five_hour_dimension_off_while_main_weekly_is_fine() {
    let mut f = fx();
    f.acc.settings.session_max_pct = 0;
    f.weekly(&f.d1, Some(50.0));
    f.session(&f.d1, Some(100.0));
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
}

#[test]
fn spare_must_pass_both_windows_before_lowest_weekly_wins() {
    let f = fx();
    f.weekly(&f.d1, Some(100.0));
    f.session(&f.d1, Some(10.0));
    f.weekly(&f.d2, Some(5.0));
    f.session(&f.d2, Some(100.0));
    f.weekly(&f.d3, Some(40.0));
    f.session(&f.d3, Some(0.0));
    assert_eq!(chosen(&f.acc), (f.d3.clone(), "main_over"));
}

#[test]
fn override_from_a_five_hour_trip_lapses_when_that_window_resets() {
    let f = fx();
    f.weekly(&f.d1, Some(50.0));
    f.session(&f.d1, Some(100.0));
    assert_eq!(f.acc.request_switch(&f.d2).unwrap(), (true, None));
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "override"));
    f.session(&f.d1, Some(20.0));
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
    assert!(f.acc.get_override().is_none());
}

#[test]
fn replies_name_the_window_that_put_main_over() {
    let f = fx();
    f.weekly(&f.d1, Some(50.0));
    f.session(&f.d1, Some(100.0));
    let (applied, warning) = f.acc.request_switch(&f.d1).unwrap();
    let warning = warning.unwrap();
    assert!(!applied && warning.contains("5 ชม.") && !warning.contains("weekly"));
}

#[test]
fn rule_line_states_both_caps_for_every_renderer() {
    let mut f = fx();
    let rule = f.acc.guard_rule_text().unwrap();
    assert!(rule.contains("weekly < 90%") && rule.contains("5 ชม. < 100%"));
    assert!(f.acc.rows().1.unwrap().starts_with(&rule));
    f.acc.settings.session_max_pct = 0;
    assert!(!f.acc.guard_rule_text().unwrap().contains("5 ชม."));
}

/// Guard off (`main_guard = false`): no rule anywhere, and a switch applies at once even while
/// main is fine (guard on would ask to confirm).
#[test]
fn guard_off_shows_no_rule_and_switches_without_asking() {
    let mut f = fx();
    f.acc.settings.weekly_max_pct = 0;
    f.weekly(&f.d1, Some(10.0));
    assert_eq!(f.acc.guard_rule_text(), None);
    assert_eq!(f.acc.rows().1, None);
    assert!(!f.acc.summary().contains("guard"), "{}", f.acc.summary());
    let embed = account_ui::panel_embed(&f.acc, 0);
    assert!(!embed.fields.iter().any(|x| x.name.starts_with('📏')));
    assert!(!embed.fields.iter().any(|x| x.value.contains("เตือนก่อน")));
    assert_eq!(f.acc.request_switch(&f.d2).unwrap(), (true, None));
    assert_eq!(f.acc.effective_dir(), f.d2);
}

/// A pre-thread ping proves the account a NEW thread gets (`effective_dir`), and asking for it
/// never touches the parent channel's own pin.
#[test]
fn effective_dir_never_touches_a_channel_pin() {
    let f = fx();
    f.acc.set_thread_dir(42, &f.d1).unwrap();
    f.weekly(&f.d1, Some(100.0));
    f.weekly(&f.d2, Some(10.0));
    f.acc.set_main_dir("b@y.com").unwrap();
    let dir = f.acc.effective_dir();
    assert_eq!(dir, f.d2);
    assert_eq!(
        f.acc.env_for(&dir),
        vec![("CLAUDE_CONFIG_DIR".to_string(), f.d2.clone())]
    );
    assert_eq!(f.acc.thread_pin(42), Some(f.d1.clone()));
}

#[test]
fn guard_watch_reports_only_a_change_after_the_first_tick() {
    let f = fx();
    let mut watch = bot::claude::account::GuardWatch::default();
    assert_eq!(watch.tick(&f.acc, f.acc.choose_default()), None);
    assert_eq!(watch.tick(&f.acc, f.acc.choose_default()), None);
    f.weekly(&f.d1, Some(95.0));
    f.weekly(&f.d2, Some(10.0));
    // A guard change is logged (and the caller repaints); never a channel message.
    let said = watch.tick(&f.acc, f.acc.choose_default()).unwrap();
    assert_eq!(
        said,
        "Claude account for new threads: b@y.com - c2 (main_over)"
    );
}

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

#[test]
fn account_settings_read_the_claude_section_with_clamps() {
    // `main_guard` defaults to false: guard off, whatever `main_weekly_max_pct` says.
    let s = AccountSettings::from_settings(&settings(&[]));
    assert_eq!(
        (s.weekly_max_pct, s.session_max_pct, s.check_interval_s),
        (0, 100, 300)
    );
    assert!(s.config_dirs.is_empty());
    assert_eq!(s.prune_stale_days, 7, "example default");
    let off = AccountSettings::from_settings(&settings(&[("CLAUDE_PRUNE_STALE_DAYS", "0")]));
    assert_eq!(off.prune_stale_days, 0);
    let s = AccountSettings::from_settings(&settings(&[("CLAUDE_MAIN_GUARD", "true")]));
    assert_eq!(s.weekly_max_pct, 90);
    let s = AccountSettings::from_settings(&settings(&[
        ("CLAUDE_MAIN_GUARD", "true"),
        ("CLAUDE_CONFIG_DIRS", "C:/a, C:/b"),
        ("CLAUDE_MAIN_WEEKLY_MAX_PCT", "150"),
        ("CLAUDE_MAIN_SESSION_MAX_PCT", "80"),
        ("CLAUDE_MAIN_CHECK_INTERVAL_S", "5"),
    ]));
    assert_eq!(s.config_dirs, vec!["C:/a".to_string(), "C:/b".to_string()]);
    assert_eq!(
        (s.weekly_max_pct, s.session_max_pct, s.check_interval_s),
        (100, 80, 60)
    );
}

#[test]
fn main_over_but_no_spare_fits_stays_on_main() {
    let f = fx();
    f.weekly(&f.d1, Some(95.0));
    f.weekly(&f.d2, Some(100.0));
    f.weekly(&f.d3, Some(100.0));
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_over_no_spare"));
    assert_eq!(
        f.acc.new_thread_account_text(),
        "thread ใหม่ใช้ Claude account `a@x.com - .claude`"
    );
    assert!(
        f.acc
            .rows()
            .0
            .iter()
            .any(|r| r.is_effective && r.label == "a@x.com - .claude")
    );
    f.weekly(&f.d3, Some(30.0)); // a spare that fits still wins
    assert_eq!(chosen(&f.acc), (f.d3.clone(), "main_over"));
}

#[test]
fn switch_to_main_applies_when_no_spare_fits() {
    let f = fx();
    f.weekly(&f.d1, Some(95.0));
    f.weekly(&f.d2, Some(100.0));
    f.weekly(&f.d3, Some(100.0));
    let (applied, warning) = f.acc.request_switch(&f.d1).unwrap();
    assert!(applied && warning.is_none(), "{warning:?}");
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_over_no_spare"));
}

/// Owner 2026-10-22: the 5h% bar goes above the weekly% bar in the panel.
#[test]
fn panel_embed_shows_5h_bar_above_weekly_bar() {
    let f = fx();
    f.weekly(&f.d1, Some(42.0));
    f.session(&f.d1, Some(77.0));
    let embed = account_ui::panel_embed(&f.acc, 0);
    let lines: Vec<&str> = embed.fields[0].value.lines().collect();
    let five = lines.iter().position(|l| l.starts_with("5h:")).unwrap();
    let week = lines.iter().position(|l| l.starts_with("weekly:")).unwrap();
    assert!(week == five + 1 && lines[five].contains("77%") && lines[week].contains("42%"));
    assert!(embed.fields[1].value.contains("5h: ไม่ทราบ"));
}

/// Owner 2026-10-22: the switch select edits the panel back and the dashboard repaints with
/// the ✅ row, so a clean switch posts nothing.
#[test]
fn clean_switch_on_the_panel_posts_nothing() {
    let f = fx();
    f.weekly(&f.d1, Some(95.0)); // main over cap, spare fine: the switch applies cleanly
    let post = account_ui::switch_selected(&f.acc, "2").unwrap();
    assert_eq!(f.acc.effective_dir(), f.d2);
    assert!(
        post.is_none(),
        "no ✅ reply: panel + dashboard already show it"
    );
    f.weekly(&f.d1, Some(10.0)); // main fine: the confirm question is still posted
    let (text, view) = account_ui::switch_selected(&f.acc, "3").unwrap().unwrap();
    assert!(text.contains("a@x.com") && view.dir == f.d3);
}

/// Usage reply from the fake endpoint; records the bearer token of each call.
struct TokenHttp {
    tokens: Mutex<Vec<String>>,
}

impl UsageHttp for TokenHttp {
    fn get(&self, _url: &str, headers: &[(&str, String)]) -> HttpReply {
        let token = headers
            .iter()
            .find(|(k, _)| *k == "Authorization")
            .map(|(_, v)| v.trim_start_matches("Bearer ").to_string())
            .unwrap();
        self.tokens.lock().unwrap().push(token);
        HttpReply {
            status: 200,
            body: Some(json!({"five_hour": {"utilization": 10}, "seven_day": {"utilization": 40}})),
            headers: Vec::new(),
        }
    }
}

fn token_fetcher(f: &Fx, db: &str) -> (Arc<TokenHttp>, UsageFetcher) {
    let http = Arc::new(TokenHttp {
        tokens: Mutex::new(Vec::new()),
    });
    let conn = common::store::open(&f.tmp.path().join(db), &[bot::MIGRATIONS]).unwrap();
    let fetcher = UsageFetcher::new(http.clone(), conn, Arc::new(|| 1_000.0));
    (http, fetcher)
}

/// Manual default account 1 is over its cap; the guard routes new threads to account 2.
fn dead_main() -> Fx {
    let f = fx();
    f.weekly(&f.d1, Some(95.0));
    f.weekly(&f.d2, Some(10.0));
    f.weekly(&f.d3, Some(50.0));
    f.acc.set_default_dir(&f.d1).unwrap();
    f
}

#[test]
fn thread_account_is_pin_or_effective_never_default() {
    let f = dead_main();
    assert_eq!(f.acc.effective_dir(), f.d2);
    // No pin: the account in use is what a new thread gets, never the manual default.
    assert_eq!(f.acc.thread_account(Some(111)), f.d2);
    assert_eq!(f.acc.thread_account(None), f.d2);
    assert_eq!(f.acc.thread_pin(111), None, "the resolver never pins");
    // A pinned thread keeps its own account.
    f.acc.set_thread_dir(111, &f.d3).unwrap();
    assert_eq!(f.acc.thread_account(Some(111)), f.d3);
}

/// AGENTS.md one-resolver rule: stored default (account 1) != resolved (account 2). The panel's
/// ✅ row, the usage snapshot and the warmup all name account 2.
#[test]
fn usage_readers_agree_with_the_panel_when_stored_default_differs() {
    let f = dead_main();
    assert_eq!(f.acc.get_default_dir(), f.d1);
    let embed = account_ui::panel_embed(&f.acc, 0);
    assert!(embed.fields[1].value.starts_with('✅'));
    let (http, fetcher) = token_fetcher(&f, "usage.db");
    dashboard::current_snapshot(&f.acc, &fetcher, None, None);
    assert_eq!(*http.tokens.lock().unwrap(), ["tok-b@y.com"]);
    assert_eq!(
        usage::warmup_env(&f.acc, None),
        vec![("CLAUDE_CONFIG_DIR".to_string(), f.d2.clone())],
        "warmup must ping the account new threads get, not the dead manual default"
    );
    assert_eq!(
        usage::warmup_env(&f.acc, Some(&f.d3)),
        vec![("CLAUDE_CONFIG_DIR".to_string(), f.d3.clone())],
        "a given profile is pinged as-is, never the effective dir"
    );
}

#[test]
fn usage_snapshot_in_a_pinned_thread_fetches_the_pin() {
    let f = dead_main();
    f.acc.set_thread_dir(222, &f.d3).unwrap(); // pinned away from the effective account 2
    let (http, fetcher) = token_fetcher(&f, "usage.db");
    // The dashboard (effective account) must not answer for a thread pinned elsewhere.
    let mut dash = UsageDashboard::new(
        Box::new(|_force| panic!("dashboard fetch used for a pinned thread")),
        Arc::new(|| 1_000.0),
    );
    let snap = dashboard::current_snapshot(&f.acc, &fetcher, Some(&mut dash), Some(222));
    assert_eq!(*http.tokens.lock().unwrap(), ["tok-c@z.com"]);
    assert_eq!(snap.data.unwrap()["seven_day"]["utilization"], 40);
    // No channel and no dashboard: one fetch of the effective account.
    let (http, fetcher) = token_fetcher(&f, "usage2.db");
    dashboard::current_snapshot(&f.acc, &fetcher, None, None);
    assert_eq!(*http.tokens.lock().unwrap(), ["tok-b@y.com"]);
}

// ── dashboard line (owner 2026-10-24, P4) ────────────────────────────

#[test]
fn dashboard_line_and_panel_tick_agree_on_the_guard_resolved_account() {
    let f = fx();
    f.weekly(&f.d1, Some(50.0));
    f.weekly(&f.d2, Some(20.0));
    f.session(&f.d1, Some(100.0));
    assert_eq!(f.acc.get_default_dir(), f.d1, "stored default");
    let cached = |dir: &str| {
        let weekly = f.usage.lock().unwrap().get(dir).and_then(|u| u.0)?;
        Some(json!({"seven_day": {"utilization": weekly}}))
    };
    let line = account_ui::dashboard_line(&f.acc, &cached);
    assert!(line.starts_with("`b@y.com - c2`"), "{line}");
    assert!(line.contains(" · ไม่มี 5h limit · 20% · "), "{line}");
    assert!(!line.contains("⭐ main"), "a spare is not main: {line}");
    let (rows, _) = f.acc.rows();
    let ticked = rows.iter().find(|r| r.is_effective).expect("✅ row");
    assert_eq!(ticked.label, f.acc.account_label(&f.d2));
}

#[test]
fn dashboard_line_marks_the_main_account_when_it_runs_new_threads() {
    let f = fx();
    f.weekly(&f.d1, Some(10.0));
    f.weekly(&f.d2, Some(20.0));
    assert_eq!(f.acc.effective_dir(), f.d1, "main fits");
    let line = account_ui::dashboard_line(&f.acc, &|_: &str| None);
    let label = account_ui::mask_email(&f.acc.account_label(&f.d1));
    assert!(
        line.starts_with(&format!("`{label}` · ⭐ main · ?%/?% · ")),
        "{line}"
    );
}

#[test]
fn dashboard_line_marks_a_spare_when_it_runs_new_threads() {
    let f = fx();
    main_over(&f);
    assert_eq!(f.acc.effective_dir(), f.d2, "main over cap: spare d2");
    let line = account_ui::dashboard_line(&f.acc, &|_: &str| None);
    let label = account_ui::mask_email(&f.acc.account_label(&f.d2));
    assert!(
        line.starts_with(&format!("`{label}` · spare · ?%/?% · ")),
        "{line}"
    );
}

fn set_creds(dir: &str, oauth: Value) {
    std::fs::write(
        Path::new(dir).join(".credentials.json"),
        json!({"claudeAiOauth": oauth}).to_string(),
    )
    .unwrap();
}

/// What the CLI leaves after a failed refresh: blank tokens, `expiresAt` 0.
fn wipe(dir: &str) {
    set_creds(
        dir,
        json!({"accessToken": "", "refreshToken": "", "expiresAt": 0}),
    );
}

fn expire(dir: &str) {
    set_creds(dir, json!({"accessToken": "old", "expiresAt": 1_000}));
}

/// Main over its cap; d2 is the least-used spare, d3 also fits.
fn main_over(f: &Fx) {
    f.weekly(&f.d1, Some(95.0));
    f.weekly(&f.d2, Some(10.0));
    f.weekly(&f.d3, Some(50.0));
}

fn option_values(acc: &Accounts) -> Vec<String> {
    account_ui::switch_options(acc, 0)
        .into_iter()
        .map(|o| o.value)
        .collect()
}

fn panel_value(acc: &Accounts, name_prefix: &str) -> String {
    account_ui::panel_embed(acc, 0)
        .fields
        .into_iter()
        .find(|x| x.name.starts_with(name_prefix))
        .unwrap()
        .value
}

#[test]
fn guard_skips_a_wiped_spare_without_probing_it() {
    let f = fx();
    main_over(&f);
    wipe(&f.d2);
    assert_eq!(chosen(&f.acc), (f.d3.clone(), "main_over"));
    assert!(f.probes.lock().unwrap().0.is_empty());
}

#[test]
fn guard_probes_an_expired_spare_once_and_skips_it_when_the_ping_fails() {
    let f = fx();
    main_over(&f);
    expire(&f.d2);
    f.probes.lock().unwrap().1 = false;
    assert_eq!(chosen(&f.acc), (f.d3.clone(), "main_over"));
    assert_eq!(chosen(&f.acc), (f.d3.clone(), "main_over"));
    assert_eq!(f.probes.lock().unwrap().0, std::slice::from_ref(&f.d2));
}

#[test]
fn guard_keeps_an_expired_spare_whose_probe_succeeds() {
    let f = fx();
    main_over(&f);
    expire(&f.d2);
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "main_over"));
    assert_eq!(chosen(&f.acc), (f.d2.clone(), "main_over"));
    assert_eq!(f.probes.lock().unwrap().0, std::slice::from_ref(&f.d2));
}

#[test]
fn a_new_login_reopens_a_dir_whose_probe_failed() {
    let f = fx();
    main_over(&f);
    expire(&f.d2);
    f.probes.lock().unwrap().1 = false;
    assert_eq!(chosen(&f.acc).0, f.d3);
    set_creds(&f.d2, json!({"accessToken": "fresh"}));
    assert_eq!(chosen(&f.acc).0, f.d2);
}

#[test]
fn guard_never_skips_or_probes_main() {
    let f = fx();
    expire(&f.d1);
    assert_eq!(chosen(&f.acc), (f.d1.clone(), "main_ok"));
    assert!(f.probes.lock().unwrap().0.is_empty());
}

#[test]
fn renderers_agree_a_dir_needs_login_when_its_token_looks_merely_expired() {
    // Stored (file) status: expired token, still present. Resolved: the probe failed, so the
    // dir needs a login. Panel, `!account` summary and the switch select must all say so.
    let f = fx();
    main_over(&f);
    expire(&f.d2);
    f.probes.lock().unwrap().1 = false;
    f.acc.choose_default();
    assert!(f.acc.needs_login(&f.d2));
    assert!(panel_value(&f.acc, "2.").contains("ต้อง login ใหม่"));
    let line = f
        .acc
        .summary()
        .lines()
        .find(|l| l.contains("2. `"))
        .unwrap()
        .to_owned();
    assert!(line.contains("ต้อง login ใหม่"), "{line}");
    assert_eq!(option_values(&f.acc), ["1", "3"]);
}

#[test]
fn expired_but_unprobed_dir_stays_selectable_and_says_the_cli_refreshes_it() {
    let f = fx();
    expire(&f.d2);
    assert!(!f.acc.needs_login(&f.d2));
    assert_eq!(option_values(&f.acc), ["1", "2", "3"]);
    assert!(panel_value(&f.acc, "2.").contains("CLI ต่ออายุเอง"));
}

#[test]
fn switch_to_a_dir_that_needs_login_is_refused() {
    let f = fx();
    wipe(&f.d2);
    let err = f.acc.request_switch(&f.d2).unwrap_err();
    assert!(err.to_string().contains("needs a new login"), "{err}");
    let reply = account_ui::switch_refused_text(&err);
    assert!(
        reply.contains("ต้อง login ใหม่") && reply.contains("b@y.com - c2"),
        "{reply}"
    );
    assert_eq!(f.acc.effective_dir(), f.d1);
}

// ── failover: a pinned thread over a real cap moves to a spare ───────

/// Thread 7 pinned to d1 with session `sid-1`, its CLI file under d1's `projects/`.
fn pinned_with_session(f: &Fx) -> std::path::PathBuf {
    f.acc.set_thread_dir(7, &f.d1).unwrap();
    let sid = sid_file(&f.tmp.path().join("sessions"), 7);
    std::fs::create_dir_all(sid.parent().unwrap()).unwrap();
    std::fs::write(
        &sid, "sid-1
",
    )
    .unwrap();
    let jsonl = Path::new(&f.d1)
        .join("projects")
        .join("C--work")
        .join("sid-1.jsonl");
    std::fs::create_dir_all(jsonl.parent().unwrap()).unwrap();
    std::fs::write(
        &jsonl,
        "{\"type\":\"user\"}
",
    )
    .unwrap();
    sid
}

#[test]
fn move_to_a_spare_copies_the_session_and_keeps_the_id_for_resume() {
    let f = fx();
    let sid = pinned_with_session(&f);
    main_over(&f);
    f.weekly(&f.d1, Some(100.0));
    assert_eq!(
        f.acc.spares(7),
        [f.d2.clone(), f.d3.clone()],
        "least used first"
    );
    let moved = f.acc.move_to(7, &f.d2).expect("moves");
    assert_eq!(
        (
            moved.from.as_str(),
            moved.to.as_str(),
            moved.resumed,
            moved.back
        ),
        (f.d1.as_str(), f.d2.as_str(), true, false)
    );
    assert_eq!(f.acc.thread_pin(7), Some(f.d2.clone()));
    let copied = Path::new(&f.d2)
        .join("projects")
        .join("C--work")
        .join("sid-1.jsonl");
    assert_eq!(
        std::fs::read_to_string(copied).unwrap(),
        "{\"type\":\"user\"}
"
    );
    assert!(sid.exists(), "session id kept for --resume");
}

#[test]
fn cap_hit_is_the_real_cap_of_the_pin_never_the_guard() {
    let f = fx();
    pinned_with_session(&f);
    main_over(&f);
    assert_eq!(f.acc.cap_hit(7), None, "95% is over the guard, not the cap");
    f.session(&f.d1, Some(100.0));
    let hit = f.acc.cap_hit(7).expect("5h cap counts");
    assert_eq!((hit.dir.as_str(), hit.reset_at), (f.d1.as_str(), None));
    assert_eq!(
        f.acc.thread_pin(7),
        Some(f.d1.clone()),
        "never moves by itself"
    );
    assert_eq!(f.acc.cap_hit(8), None, "unpinned");
}

#[test]
fn cap_hit_carries_the_reset_of_the_capped_window() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    // Future resets: a window past its reset reads 0% (incident 2026-12-03).
    let five = (bot::lounge::now() + 3_600.0).floor();
    let iso = |t: f64| {
        chrono::DateTime::from_timestamp(t as i64, 0)
            .unwrap()
            .to_rfc3339()
    };
    let (five_iso, seven_iso) = (iso(five), iso(five + 5.0 * 86_400.0));
    let hooks = AccountHooks {
        payload: Arc::new(move |_: &str| {
            Some(json!({
                "five_hour": {"utilization": 100.0, "resets_at": five_iso},
                "seven_day": {"utilization": 40.0, "resets_at": seven_iso}
            }))
        }),
        ..AccountHooks::default()
    };
    let acc = Accounts::new(home.clone(), AccountSettings::default(), conn, hooks);
    let d1 = home.join(".claude").to_string_lossy().into_owned();
    acc.set_thread_dir(7, &d1).unwrap();
    let hit = acc.cap_hit(7).expect("5h at 100%");
    assert_eq!(hit.reset_at, Some(five), "the 5h reset, not the 7d one");
    // The cc-api's refusal: 429 with retry-after = seconds to that reset.
    use bot::cc_api::AccountDir;
    let refused = acc.dir(Some(7)).expect_err("capped");
    assert_eq!(refused.status.as_u16(), 429);
    assert!(
        refused
            .retry_after_secs
            .is_some_and(|s| s > 3_000 && s <= 3_600)
    );
}

/// Incident 2026-12-03: a cached 100% window whose `resets_at` is past is a new window, not a cap.
#[test]
fn cap_hit_ignores_a_window_past_its_reset() {
    for (offset, capped) in [(-60.0, false), (3_600.0, true)] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let iso = chrono::DateTime::from_timestamp((bot::lounge::now() + offset) as i64, 0)
            .unwrap()
            .to_rfc3339();
        let hooks = AccountHooks {
            payload: Arc::new(move |_: &str| {
                Some(json!({"five_hour": {"utilization": 100.0, "resets_at": iso}}))
            }),
            ..AccountHooks::default()
        };
        let acc = Accounts::new(home.clone(), AccountSettings::default(), conn, hooks);
        let d1 = home.join(".claude").to_string_lossy().into_owned();
        acc.set_thread_dir(7, &d1).unwrap();
        assert_eq!(acc.cap_hit(7).is_some(), capped, "cap_hit, offset {offset}");
        assert_eq!(acc.over_cap(&d1), capped, "over_cap, offset {offset}");
    }
}

/// Owner 2026-11-16 (task 3): an account at its 7-day cap shows the reset DATE in every account
/// row — the 👤 panel field, `!account`, the dashboard 📧 line — and the thread refusal names
/// the same cap: one resolver (`Accounts::cap_of`) behind `Row.cap`, `cap_hit` and the 📧 line,
/// one note (`CapHit::note`). An account under its caps shows no ⛔.
#[test]
fn every_account_row_names_the_seven_day_cap_with_its_reset_date() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let d1 = home.join(".claude");
    let d2 = tmp.path().join("c2");
    for (d, mail) in [(&d1, "a@x.com"), (&d2, "b@y.com")] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(
            d.join(".claude.json"),
            json!({"oauthAccount": {"emailAddress": mail}}).to_string(),
        )
        .unwrap();
    }
    let (d1, d2) = (
        d1.to_string_lossy().into_owned(),
        d2.to_string_lossy().into_owned(),
    );
    let reset_at = (bot::lounge::now() + 6.0 * 86_400.0 + 1_800.0).floor();
    let reset_iso = chrono::DateTime::from_timestamp(reset_at as i64, 0)
        .unwrap()
        .to_rfc3339();
    let capped = d1.clone();
    let payload: bot::claude::account::PayloadHook = Arc::new(move |dir: &str| {
        Some(if dir == capped {
            json!({
                "five_hour": {"utilization": 30.0},
                "seven_day": {"utilization": 100.0, "resets_at": reset_iso},
            })
        } else {
            json!({"five_hour": {"utilization": 3.0}, "seven_day": {"utilization": 20.0}})
        })
    });
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Accounts::new(
        home,
        AccountSettings {
            config_dirs: vec![d2.clone()],
            weekly_max_pct: 0,
            ..AccountSettings::default()
        },
        conn,
        AccountHooks {
            payload: payload.clone(),
            ..AccountHooks::default()
        },
    );
    acc.set_thread_dir(7, &d1).unwrap();
    let hit = acc.cap_hit(7).expect("the pin is at its 7-day cap");
    assert_eq!((hit.window, hit.reset_at), ("seven_day", Some(reset_at)));
    let note = hit.note(bot::lounge::now());
    let clock = bot::claude::session_limit::hhmm(reset_at);
    let date = chrono::DateTime::from_timestamp(reset_at as i64, 0)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d")
        .to_string();
    assert_eq!(
        note,
        format!("⛔ ติด cap 7 วัน · resets {clock} ({date})"),
        "the note carries the window, the clock and the date"
    );
    // Row: the same cap as the thread refusal.
    let (rows, _) = acc.rows();
    assert_eq!(rows[0].cap.as_ref(), Some(&hit), "row 1 = `.claude`");
    assert_eq!(rows[1].cap, None, "c2 is under both caps");
    // 👤 panel: the capped account's field carries the note; the other does not.
    let embed = account_ui::panel_embed(&acc, 0);
    assert!(
        embed.fields[0].value.contains(&format!("\n{note}\n")),
        "{}",
        embed.fields[0].value
    );
    assert!(
        !embed.fields[1].value.contains('⛔'),
        "{}",
        embed.fields[1].value
    );
    // `!account`: the capped row ends with the note.
    let summary = acc.summary();
    let row1 = summary.lines().next().unwrap();
    assert!(
        row1.contains("a@x.com") && row1.ends_with(&format!(" · {note}")),
        "{row1}"
    );
    assert!(!summary.lines().nth(1).unwrap().contains('⛔'), "{summary}");
    // Dashboard 📧 line (cache-only payload): the capped account named with the note.
    let line = account_ui::dashboard_line(&acc, &|dir: &str| payload(dir));
    assert!(
        line.contains(&format!("\n`a@x.com - .claude` {note}\n")),
        "{line}"
    );
    // The thread refusal names the same window and clock.
    let refusal = bot::claude::run::cap_text(&hit, bot::lounge::now());
    assert!(
        refusal.contains(&format!("(7 วัน) · resets {clock} ({date})")),
        "{refusal}"
    );
}

/// Owner 2026-11-16: the cc-api's 429 for a capped pin carries `retry-after` = the seconds until
/// the capped window resets (six days here), so the harness's client gives up at once instead
/// of retrying, and never reads the refusal as an unsupported request field.
#[test]
fn cc_api_cap_refusal_carries_the_seconds_to_the_reset() {
    use bot::cc_api::AccountDir;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let reset_at = bot::lounge::now() + 6.0 * 86_400.0;
    let iso = chrono::DateTime::<chrono::Utc>::from_timestamp(reset_at as i64, 0)
        .unwrap()
        .to_rfc3339();
    let hooks = AccountHooks {
        payload: Arc::new(move |_: &str| {
            Some(json!({
                "five_hour": {"utilization": 12.0},
                "seven_day": {"utilization": 100.0, "resets_at": iso}
            }))
        }),
        ..AccountHooks::default()
    };
    let acc = Accounts::new(home.clone(), AccountSettings::default(), conn, hooks);
    let d1 = home.join(".claude").to_string_lossy().into_owned();
    acc.set_thread_dir(7, &d1).unwrap();
    let refused = acc.dir(Some(7)).expect_err("7d at 100%");
    assert_eq!(refused.status.as_u16(), 429);
    let secs = refused.retry_after_secs.expect("seconds to the reset");
    assert!(
        (6 * 86_400 - 5..=6 * 86_400 + 5).contains(&secs),
        "about six days: {secs}"
    );
    assert!(
        refused.message.contains("session limit"),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("7-day") || refused.message.contains("7 วัน"),
        "{}",
        refused.message
    );
}

#[test]
fn spares_skip_the_pin_and_every_capped_account() {
    let f = fx();
    pinned_with_session(&f);
    f.weekly(&f.d1, Some(100.0));
    f.weekly(&f.d2, Some(100.0));
    assert_eq!(f.acc.spares(7), std::slice::from_ref(&f.d3));
    f.session(&f.d3, Some(100.0));
    assert!(f.acc.spares(7).is_empty());
    assert!(f.acc.move_to(7, &f.d3).is_none(), "a capped dir is refused");
    assert!(
        f.acc.move_to(7, "/nowhere").is_none(),
        "an unknown dir is refused"
    );
    assert_eq!(f.acc.thread_pin(7), Some(f.d1.clone()));
}

#[test]
fn move_to_without_the_session_file_starts_fresh() {
    let f = fx();
    let sid = pinned_with_session(&f);
    std::fs::remove_dir_all(Path::new(&f.d1).join("projects")).unwrap();
    f.weekly(&f.d1, Some(100.0));
    let moved = f.acc.move_to(7, &f.d2).expect("moves");
    assert!(!moved.resumed);
    assert!(!sid.exists(), "session id dropped: next turn starts fresh");
}

#[test]
fn move_to_never_moves_a_lost_or_missing_pin() {
    let mut f = fx();
    f.weekly(&f.d1, Some(100.0));
    assert!(f.acc.move_to(8, &f.d2).is_none(), "unpinned");
    f.acc.set_thread_dir(7, &f.d3).unwrap();
    let d3 = f.d3.clone();
    f.acc.settings.config_dirs.retain(|d| *d != d3);
    assert!(f.acc.move_to(7, &f.d2).is_none());
    assert_eq!(f.acc.lost_pin(7), Some(f.d3.clone()));
}

// ── failback (owner 2026-11-04): a failed-over thread returns home once home is under its cap ──

#[test]
fn failback_returns_a_failed_over_thread_home_once_its_cap_resets() {
    let f = fx();
    pinned_with_session(&f);
    f.session(&f.d1, Some(100.0));
    let moved = f.acc.move_to(7, &f.d2).expect("moves off d1");
    assert!(!moved.back);
    assert_eq!(f.acc.thread_pin(7), Some(f.d2.clone()));
    assert!(f.acc.failback(7).is_none(), "d1 still capped: stays on d2");
    f.session(&f.d1, Some(3.0));
    let back = f.acc.failback(7).expect("goes home");
    assert_eq!(
        (
            back.from.as_str(),
            back.to.as_str(),
            back.back,
            back.resumed
        ),
        (f.d2.as_str(), f.d1.as_str(), true, true)
    );
    assert_eq!(f.acc.thread_pin(7), Some(f.d1.clone()));
    assert!(f.acc.failback(7).is_none(), "home: nothing to do");
}

#[test]
fn failback_goes_to_the_first_home_after_a_chain_of_failovers() {
    let f = fx();
    pinned_with_session(&f);
    f.weekly(&f.d1, Some(100.0));
    f.acc.move_to(7, &f.d2).expect("d1 -> d2");
    f.session(&f.d2, Some(100.0));
    let second = f.acc.move_to(7, &f.d3).expect("d2 -> d3");
    assert_eq!(second.to, f.d3);
    f.weekly(&f.d1, Some(40.0));
    let back = f.restart().failback(7).expect("home survives a restart");
    assert_eq!((back.to.as_str(), back.back), (f.d1.as_str(), true));
}

#[test]
fn failback_never_undoes_the_owners_own_account_pick() {
    let f = fx();
    pinned_with_session(&f);
    f.weekly(&f.d1, Some(100.0));
    f.acc.move_to(7, &f.d2).expect("d1 -> d2");
    f.acc.set_thread_dir(7, &f.d3).unwrap();
    f.weekly(&f.d1, Some(10.0));
    assert!(f.acc.failback(7).is_none());
    assert_eq!(f.acc.thread_pin(7), Some(f.d3.clone()));
}

// ── cc-api account (2026-10-27): the claude backend's lost-pin refusal and cap failover ──

#[test]
fn cc_api_refuses_a_capped_thread_and_fails_back_like_the_claude_backend() {
    use bot::cc_api::AccountDir;
    let f = fx();
    f.acc.set_thread_dir(7, &f.d1).unwrap();
    assert_eq!(f.acc.dir(Some(7)), Ok(f.d1.clone()), "under cap: the pin");
    f.weekly(&f.d1, Some(100.0));
    let refused = f
        .acc
        .dir(Some(7))
        .expect_err("capped: refused, no silent move");
    assert!(refused.message.contains("session limit"), "{refused:?}");
    // Owner 2026-11-16: a cap is a 429 (the harness's client stops guessing at optional fields
    // and, past a minute, stops retrying); this payload has no `resets_at`, so no retry-after.
    assert_eq!(refused.status, axum::http::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        refused.retry_after_secs, None,
        "no resets_at in the payload"
    );
    assert_eq!(f.acc.thread_pin(7), Some(f.d1.clone()));
    f.acc.move_to(7, &f.d2).expect("the owner's card pick");
    f.weekly(&f.d1, Some(5.0));
    assert_eq!(f.acc.dir(Some(7)), Ok(f.d1.clone()), "home again");
}

#[test]
fn cc_api_refuses_a_thread_pinned_to_a_removed_account() {
    use bot::cc_api::AccountDir;
    let mut f = fx();
    f.acc.set_thread_dir(7, &f.d3).unwrap();
    let d3 = f.d3.clone();
    f.acc.settings.config_dirs.retain(|d| *d != d3);
    assert_eq!(
        f.acc.dir(Some(7)),
        Err(bot::cc_api::Refusal::gone(
            bot::claude::run::account_gone_text(&f.d3)
        )),
        "a lost pin is the caller's 400, no retry-after"
    );
    assert_eq!(
        f.acc.dir(None),
        Ok(f.acc.effective_dir()),
        "no key: effective_dir"
    );
}

// ── synthetic channels (learning, sub-channel ids, eval, work rank) never pin (2026-10-27) ──

#[test]
fn synthetic_channels_follow_the_new_thread_account_and_never_pin() {
    let f = fx();
    let synthetic = [
        bot::learning::LEARNING_CHANNEL,
        bot::budget::SUB_CHANNEL_BASE
            + 1_564_307_095_891_877_969 % 1_000_000_000_000
            + 1_000_000_000_000,
        bot::prompt_eval::TARGET_CHANNEL_BASE + 3,
        bot::work::RANK_CHANNEL_BASE + 3,
    ];
    for cid in synthetic {
        assert_eq!(f.acc.thread_dir(cid), f.d1, "{cid}");
    }
    // The fixture's guard is on: the dashboard pick is the main account.
    f.acc.set_main_dir(&f.d2).unwrap();
    for cid in synthetic {
        assert_eq!(f.acc.thread_dir(cid), f.d2, "{cid}: follows the dashboard");
        assert_eq!(f.acc.thread_pin(cid), None, "{cid}: never pinned");
    }
    // A real thread still pins on first use.
    assert_eq!(f.acc.thread_dir(1_564_307_095_891_877_969), f.d2);
    assert_eq!(
        f.acc.thread_pin(1_564_307_095_891_877_969),
        Some(f.d2.clone())
    );
}

#[test]
fn boot_drops_the_main_channel_pin_and_old_synthetic_pins() {
    let f = fx();
    let (main, thread) = (1_561_971_937_138_311_219, 1_564_307_095_891_877_969);
    for cid in [main, thread] {
        f.acc.set_thread_dir(cid, &f.d2).unwrap();
    }
    let conn = common::store::open(&f.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    conn.execute(
        "INSERT INTO claude_account_pin (channel_id, dir) VALUES (999, ?1)",
        [&f.d2],
    )
    .unwrap();
    assert_eq!(f.acc.drop_stale_pins(Some(main)), 2);
    assert_eq!(f.acc.thread_pin(main), None);
    assert_eq!(
        f.acc.thread_pin(thread),
        Some(f.d2.clone()),
        "real threads keep theirs"
    );
    let left: i64 = conn
        .query_row("SELECT COUNT(*) FROM claude_account_pin", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 1);
}
