//! Claude accounts: registry, labels, default, per-thread
//! pin, env, plan, setup plan, login flow, token status, panel ids, login card.

use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::claude::account::{
    AccountError, AccountHooks, AccountSettings, Accounts, LoginChild, LoginFlow, SetupKind,
    TokenStatus, apply_setup, login_command, login_url_from, plan_setup, prepare,
};
use bot::claude::account_ui;
use bot::claude::profile::model_allowed;
use serde_json::json;
use twilight_model::channel::message::Component;

struct Fx {
    d1: String,
    d2: String,
    acc: Accounts,
    cleared: Arc<Mutex<Vec<u64>>>,
    tmp: tempfile::TempDir,
}

fn write_json(path: &Path, value: serde_json::Value) {
    std::fs::write(path, value.to_string()).unwrap();
}

fn email(dir: &Path, mail: &str) {
    write_json(
        &dir.join(".claude.json"),
        json!({"oauthAccount": {"emailAddress": mail}}),
    );
}

fn accounts(tmp: &Path, settings: AccountSettings, cleared: Arc<Mutex<Vec<u64>>>) -> Accounts {
    let conn = common::store::open(&tmp.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let hooks = AccountHooks {
        clear_session: Arc::new(move |cid| cleared.lock().unwrap().push(cid)),
        ..AccountHooks::default()
    };
    Accounts::new(tmp.join("home"), settings, conn, hooks)
}

/// Default dir + one extra dir, both with a `.claude.json` email; guard off.
fn two() -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let d1 = tmp.path().join("home").join(".claude");
    let d2 = tmp.path().join("claude-2");
    for (d, mail) in [(&d1, "a@x.com"), (&d2, "b@y.com")] {
        std::fs::create_dir_all(d).unwrap();
        email(d, mail);
    }
    let (d1, d2) = (s(&d1), s(&d2));
    let settings = AccountSettings {
        config_dirs: vec![d2.clone()],
        weekly_max_pct: 0,
        ..AccountSettings::default()
    };
    let cleared = Arc::new(Mutex::new(Vec::new()));
    let acc = accounts(tmp.path(), settings, cleared.clone());
    Fx {
        tmp,
        d1,
        d2,
        acc,
        cleared,
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn creds(dir: &Path, plan: &str) {
    write_json(
        &dir.join(".credentials.json"),
        json!({"claudeAiOauth": {"subscriptionType": plan, "accessToken": "t"}}),
    );
}

// ── registry + labels ─────────────────────────────────────────────────

#[test]
fn default_only_when_no_extra_dirs() {
    let mut fx = two();
    fx.acc.settings.config_dirs.clear();
    assert_eq!(fx.acc.account_dirs(), vec![fx.d1.clone()]);
    assert!(!fx.acc.multi());
}

#[test]
fn extra_dirs_parsed_deduped_and_default_first() {
    let mut fx = two();
    fx.acc.settings.config_dirs = vec![fx.d2.clone(), fx.d1.clone(), fx.d2.clone()];
    assert_eq!(fx.acc.account_dirs(), vec![fx.d1.clone(), fx.d2.clone()]);
    assert!(fx.acc.multi());
}

#[test]
fn label_is_email_else_basename() {
    let fx = two();
    assert_eq!(fx.acc.account_label(&fx.d1), "a@x.com - .claude");
    let bare = fx.tmp.path().join("claude-3");
    std::fs::create_dir(&bare).unwrap();
    assert_eq!(fx.acc.account_label(&s(&bare)), "claude-3");
    std::fs::write(bare.join(".claude.json"), "{not json").unwrap();
    assert_eq!(fx.acc.account_label(&s(&bare)), "claude-3");
}

#[test]
fn default_dir_label_comes_from_the_sibling_claude_json() {
    let fx = two();
    std::fs::remove_file(Path::new(&fx.d1).join(".claude.json")).unwrap();
    assert_eq!(fx.acc.account_label(&fx.d1), ".claude");
    email(&fx.tmp.path().join("home"), "home@x.com");
    assert_eq!(fx.acc.account_label(&fx.d1), "home@x.com - .claude");
    assert_eq!(fx.acc.account_label(&fx.d2), "b@y.com - claude-2");
}

/// Owner 2026-10-22: a clone carrying only `.credentials.json` shares its account's token, so
/// it borrows the email of the dir whose token matches; labels stay `{email} - {folder}`.
#[test]
fn clone_without_claude_json_borrows_the_peer_email() {
    let fx = two();
    let creds = |d: &Path, tok: &str| {
        std::fs::write(
            d.join(".credentials.json"),
            json!({"claudeAiOauth": {"accessToken": tok}}).to_string(),
        )
        .unwrap()
    };
    creds(Path::new(&fx.d1), "tok-a");
    let clone = fx.tmp.path().join("home").join(".claude-7");
    std::fs::create_dir(&clone).unwrap();
    creds(&clone, "tok-a");
    let clone = fx.acc.add_dir(&s(&clone)).unwrap();
    assert_eq!(fx.acc.account_label(&clone), "a@x.com - .claude-7");
    let lone = fx.tmp.path().join("lone");
    std::fs::create_dir(&lone).unwrap();
    creds(&lone, "tok-nobody");
    assert_eq!(fx.acc.account_label(&s(&lone)), "lone");
}

#[test]
fn resolve_by_index_email_prefix_or_path() {
    let fx = two();
    assert_eq!(fx.acc.resolve("1"), Some(fx.d1.clone()));
    assert_eq!(fx.acc.resolve("2"), Some(fx.d2.clone()));
    assert_eq!(fx.acc.resolve("B@Y.COM"), Some(fx.d2.clone()));
    assert_eq!(fx.acc.resolve("b@"), Some(fx.d2.clone()));
    assert_eq!(fx.acc.resolve(&fx.d2), Some(fx.d2.clone()));
    assert_eq!(fx.acc.resolve("3"), None);
    assert_eq!(fx.acc.resolve("nobody"), None);
}

// ── bot default ──────────────────────────────────────────────────────

#[test]
fn default_roundtrip_and_invalid_falls_back() {
    let mut fx = two();
    assert_eq!(fx.acc.get_default_dir(), fx.d1);
    fx.acc.set_default_dir(&fx.d2).unwrap();
    assert_eq!(fx.acc.get_default_dir(), fx.d2);
    assert!(matches!(
        fx.acc.set_default_dir("C:/nowhere"),
        Err(AccountError::UnknownDir(_))
    ));
    fx.acc.settings.config_dirs.clear();
    assert_eq!(fx.acc.get_default_dir(), fx.d1);
}

// ── per-thread pin ───────────────────────────────────────────────────

#[test]
fn first_turn_pins_the_default_and_keeps_it() {
    let fx = two();
    assert_eq!(fx.acc.thread_dir(7), fx.d1);
    fx.acc.set_default_dir(&fx.d2).unwrap();
    assert_eq!(fx.acc.thread_dir(7), fx.d1);
    assert_eq!(fx.acc.thread_dir(8), fx.d2);
}

#[test]
fn set_thread_dir_repins_and_drops_the_session_id() {
    let fx = two();
    fx.acc.thread_dir(7);
    fx.acc.set_thread_dir(7, &fx.d2).unwrap();
    assert_eq!(fx.acc.thread_dir(7), fx.d2);
    assert_eq!(*fx.cleared.lock().unwrap(), vec![7]);
}

#[test]
fn pin_to_a_removed_dir_stays_lost_and_never_falls_back() {
    let mut fx = two();
    fx.acc.set_thread_dir(7, &fx.d2).unwrap();
    assert_eq!(fx.acc.lost_pin(7), None, "live pin");
    fx.acc.settings.config_dirs.clear();
    assert_eq!(fx.acc.lost_pin(7).as_deref(), Some(fx.d2.as_str()));
    assert_eq!(fx.acc.thread_dir(7), fx.d2, "no fallback, no re-pin");
    assert_eq!(
        fx.acc.thread_account(Some(7)),
        fx.d2,
        "badge shows the lost dir"
    );
    assert_eq!(fx.acc.lost_pin(7).as_deref(), Some(fx.d2.as_str()));
    assert_eq!(fx.acc.lost_pin(8), None, "never pinned");
}

// ── env + credentials ────────────────────────────────────────────────

#[test]
fn env_only_for_non_default_dir() {
    let fx = two();
    assert!(fx.acc.env_for(&fx.d1).is_empty());
    assert_eq!(
        fx.acc.env_for(&fx.d2),
        vec![("CLAUDE_CONFIG_DIR".to_string(), fx.d2.clone())]
    );
}

#[test]
fn credentials_path_follows_dir() {
    let fx = two();
    assert_eq!(
        Accounts::credentials_path(&fx.d2),
        Path::new(&fx.d2).join(".credentials.json")
    );
}

#[test]
fn summary_lists_default_marked() {
    let fx = two();
    fx.acc.set_default_dir(&fx.d2).unwrap();
    let text = fx.acc.summary();
    assert!(text.contains("a@x.com") && text.contains("b@y.com"));
    let b_line = text.lines().find(|l| l.contains("b@y.com")).unwrap();
    assert!(b_line.starts_with('✅'), "{text}");
}

// ── setup plan ───────────────────────────────────────────────────────

#[test]
fn setup_plan_links_shared_dirs_copies_settings_skips_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join(".claude");
    for name in ["plugins", "skills", "projects"] {
        std::fs::create_dir_all(src.join(name)).unwrap();
    }
    std::fs::write(src.join("settings.json"), "{}").unwrap();
    std::fs::write(src.join(".credentials.json"), "secret").unwrap();
    let dst = tmp.path().join("claude-2");
    let plan = plan_setup(&src, &dst);
    let kinds: Vec<(SetupKind, String)> = plan
        .iter()
        .map(|step| {
            let base = step.dst.file_name().unwrap().to_string_lossy().into_owned();
            (step.kind, base)
        })
        .collect();
    assert!(kinds.contains(&(SetupKind::Link, "plugins".into())));
    assert!(kinds.contains(&(SetupKind::Link, "skills".into())));
    assert!(kinds.contains(&(SetupKind::Copy, "settings.json".into())));
    assert!(
        kinds
            .iter()
            .all(|(_, b)| !["projects", ".credentials.json", ".claude.json"].contains(&b.as_str()))
    );
    apply_setup(&plan).unwrap();
    assert_eq!(
        std::fs::read_to_string(dst.join("settings.json")).unwrap(),
        "{}"
    );
    assert!(dst.join("plugins").exists() && !dst.join("projects").exists());
    assert!(plan_setup(&src, &dst).is_empty());
}

/// `saengharness claude-account prepare` (the account prepare script): one line
/// per step, the login command last; `--dry-run` writes nothing; a second run is a no-op.
#[test]
fn prepare_prints_each_step_then_the_login_command_and_is_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join(".claude");
    std::fs::create_dir_all(src.join("skills")).unwrap();
    std::fs::write(src.join("settings.json"), "{}").unwrap();
    let dst = tmp.path().join("claude-9");
    let dry = prepare(&src, &dst, true).unwrap();
    assert_eq!(dry[0], format!("mkdir {}", dst.display()));
    assert_eq!(
        dry[1],
        format!(
            "link  {}  <- {}",
            dst.join("skills").display(),
            src.join("skills").display()
        )
    );
    assert!(dry[2].starts_with("copy  ") && dry[2].ends_with("settings.json"));
    assert_eq!(dry.last().unwrap(), &format!("  {}", login_command(&dst)));
    assert!(!dst.exists(), "dry run writes nothing");
    assert_eq!(prepare(&src, &dst, false).unwrap()[..3], dry[..3]);
    assert!(dst.join("skills").is_dir() && dst.join("settings.json").is_file());
    let again = prepare(&src, &dst, false).unwrap();
    assert_eq!(again[0], "nothing to do (already set up)");
    assert!(login_command(&dst).contains(&format!("\"{}\"", dst.display())));
}

#[test]
fn prepare_without_a_source_dir_fails_with_one_line() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("nope");
    let err = prepare(&missing, &tmp.path().join("x"), false).unwrap_err();
    assert_eq!(err, format!("source dir not found: {}", missing.display()));
    assert!(!tmp.path().join("x").exists());
}

// ── plan (Fable needs Max) ───────────────────────────────────────────

#[test]
fn plan_of_reads_subscription_type() {
    let fx = two();
    creds(Path::new(&fx.d1), "max");
    creds(Path::new(&fx.d2), "pro");
    assert_eq!(Accounts::plan_of(&fx.d1), "max");
    assert_eq!(Accounts::plan_of(&fx.d2), "pro");
    assert_eq!(Accounts::plan_of(&s(&fx.tmp.path().join("nope"))), "");
}

#[test]
fn model_allowed_only_blocks_a_known_other_plan() {
    let fx = two();
    creds(Path::new(&fx.d1), "max");
    creds(Path::new(&fx.d2), "pro");
    assert!(model_allowed("fable", &Accounts::plan_of(&fx.d1)));
    assert!(!model_allowed("fable", &Accounts::plan_of(&fx.d2)));
    assert!(model_allowed("sonnet", &Accounts::plan_of(&fx.d2)));
    std::fs::remove_file(Path::new(&fx.d2).join(".credentials.json")).unwrap();
    assert!(model_allowed("fable", &Accounts::plan_of(&fx.d2)));
}

// ── dashboard-managed accounts ───────────────────────────────────────

#[test]
fn stored_dirs_merge_with_config_and_survive_reload() {
    let fx = two();
    // Not on disk yet (login in progress): the registry keeps it.
    let d3 = s(&fx.tmp.path().join("home").join(".claude-3"));
    assert_eq!(fx.acc.add_dir(&d3).unwrap(), d3);
    let reloaded = accounts(
        fx.tmp.path(),
        fx.acc.settings.clone(),
        Arc::new(Mutex::new(Vec::new())),
    );
    assert_eq!(
        reloaded.account_dirs(),
        vec![fx.d1.clone(), fx.d2.clone(), d3.clone()]
    );
    assert_eq!(reloaded.add_dir(&d3).unwrap(), d3);
    assert_eq!(
        reloaded.account_dirs().iter().filter(|d| **d == d3).count(),
        1
    );
}

#[test]
fn add_dir_accepts_only_a_claude_n_folder_in_home() {
    let fx = two();
    let home = fx.tmp.path().join("home");
    for bad in [
        fx.tmp.path().join("acct-3"),
        fx.tmp.path().join(".claude-3"),
        home.join(".claude-old"),
        home.join("x").join(".claude-3"),
    ] {
        std::fs::create_dir_all(&bad).unwrap();
        assert!(
            matches!(fx.acc.add_dir(&s(&bad)), Err(AccountError::NotProfile)),
            "{bad:?}"
        );
    }
    assert_eq!(fx.acc.account_dirs(), vec![fx.d1.clone(), fx.d2.clone()]);
    assert!(
        fx.acc
            .add_dir("~/.claude-4")
            .unwrap()
            .ends_with(".claude-4")
    );
}

#[test]
fn remove_dir_deletes_the_claude_n_folder_and_protects_default_dir() {
    let fx = two();
    let d3 = fx.tmp.path().join("home").join(".claude-3");
    std::fs::create_dir_all(d3.join("sub")).unwrap();
    std::fs::write(d3.join("sub").join("gone.txt"), "x").unwrap();
    let d3 = s(&d3);
    fx.acc.add_dir(&d3).unwrap();
    fx.acc.set_default_dir(&d3).unwrap();
    fx.acc.remove_dir(&d3).unwrap();
    assert!(!fx.acc.account_dirs().contains(&d3));
    assert!(!Path::new(&d3).exists(), "the folder is deleted");
    assert_eq!(fx.acc.get_default_dir(), fx.d1);
    assert!(matches!(
        fx.acc.remove_dir(&fx.d1),
        Err(AccountError::DefaultDir)
    ));
    assert!(Path::new(&fx.d1).is_dir(), "~/.claude is never deleted");
    assert!(matches!(
        fx.acc.remove_dir(&fx.d2),
        Err(AccountError::FromConfig)
    ));
}

/// A `<home>/<name>` profile with `token` in a `.credentials.json` last written `days` ago.
fn aged_profile(home: &Path, name: &str, token: &str, days: u64) -> String {
    let dir = home.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let creds = dir.join(".credentials.json");
    write_json(&creds, json!({"claudeAiOauth": {"accessToken": token}}));
    std::fs::File::options()
        .write(true)
        .open(&creds)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(days * 86_400))
        .unwrap();
    s(&dir)
}

#[test]
fn prune_stale_removes_only_old_profiles_that_need_a_login() {
    let mut fx = two();
    let home = fx.tmp.path().join("home");
    let stale = aged_profile(&home, ".claude-3", "", 10);
    let fresh = aged_profile(&home, ".claude-4", "", 3);
    let logged_in = aged_profile(&home, ".claude-5", "t", 30);
    let main = aged_profile(&home, ".claude-6", "", 30);
    let configured = aged_profile(&home, ".claude-7", "", 30);
    let not_profile = aged_profile(&home, ".claude-work", "", 30);
    // The stale profile links `skills` to ~/.claude/skills: pruning drops the link, not the target.
    let shared = Path::new(&fx.d1).join("skills");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("keep.md"), "x").unwrap();
    apply_setup(&plan_setup(Path::new(&fx.d1), Path::new(&stale))).unwrap();
    assert!(Path::new(&stale).join("skills").join("keep.md").is_file());
    fx.acc.settings.config_dirs.push(configured.clone());
    fx.acc.set_main_dir(&main).unwrap();
    fx.acc.set_default_dir(&stale).unwrap();
    assert_eq!(fx.acc.prune_stale(7), vec![stale.clone()]);
    assert!(!Path::new(&stale).exists(), "stale profile folder deleted");
    for kept in [&fresh, &logged_in, &main, &configured, &not_profile, &fx.d1] {
        assert!(Path::new(kept).is_dir(), "{kept} kept");
    }
    assert!(shared.join("keep.md").is_file(), "shared skills survive");
    assert!(!fx.acc.account_dirs().contains(&stale));
    assert_eq!(fx.acc.get_default_dir(), fx.d1, "default falls back");
    assert!(fx.acc.prune_stale(0).is_empty(), "0 = off");
}

#[tokio::test]
async fn the_prune_loop_runs_at_boot_and_stays_off_at_zero() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("home").join(".claude")).unwrap();
    let stale = aged_profile(&tmp.path().join("home"), ".claude-3", "", 10);
    let with_days = |days| {
        let settings = AccountSettings {
            prune_stale_days: days,
            ..AccountSettings::default()
        };
        Arc::new(accounts(tmp.path(), settings, Arc::default()))
    };
    bot::claude::account::run_prune_loop(with_days(0)).await;
    assert!(Path::new(&stale).is_dir(), "off: returns at once, kept");
    let task = tokio::spawn(bot::claude::account::run_prune_loop(with_days(7)));
    let deadline = Instant::now() + Duration::from_secs(10);
    while Path::new(&stale).exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    task.abort();
    assert!(!Path::new(&stale).exists(), "the boot tick pruned it");
}

#[test]
fn remove_dir_deletes_a_legacy_dir_outside_home() {
    let fx = two();
    let legacy = fx.tmp.path().join("acct-9");
    std::fs::create_dir(&legacy).unwrap();
    let legacy = s(&legacy);
    let home = s(&fx.tmp.path().join("home"));
    // Registered before `add_dir` took only `<home>/.claude-N`.
    rusqlite::Connection::open(fx.tmp.path().join("bot.db"))
        .unwrap()
        .execute(
            "INSERT INTO claude_account_state (key, value) VALUES ('dirs', ?1)",
            [json!([legacy, home]).to_string()],
        )
        .unwrap();
    assert!(matches!(
        fx.acc.remove_dir(&home),
        Err(AccountError::DefaultDir)
    ));
    assert!(
        Path::new(&fx.d1).is_dir(),
        "a folder holding ~/.claude is never deleted"
    );
    fx.acc.remove_dir(&legacy).unwrap();
    assert!(!fx.acc.account_dirs().contains(&legacy));
    assert!(
        !Path::new(&legacy).exists(),
        "every removable dir is deleted, not only <home>/.claude-N"
    );
}

#[test]
fn disk_claude_n_folders_count_only_with_an_all_digit_suffix() {
    let mut fx = two();
    fx.acc.settings.config_dirs.clear();
    let home = fx.tmp.path().join("home");
    for name in [
        ".claude-2",
        ".claude-10",
        ".claude-3",
        ".claude-old",
        ".claude-2a",
        ".claude-",
    ] {
        std::fs::create_dir_all(home.join(name)).unwrap();
    }
    std::fs::write(home.join(".claude-5"), "a file, not a profile").unwrap();
    let on_disk = |n: &str| s(&home.join(format!(".claude-{n}")));
    assert_eq!(
        fx.acc.account_dirs(),
        vec![fx.d1.clone(), on_disk("2"), on_disk("3"), on_disk("10")]
    );
    assert_eq!(
        account_ui::dashboard_title(&fx.acc),
        "📧 Claude Account (4)"
    );
    // The folder is the truth: registering it again adds nothing, removing it deletes it.
    fx.acc.add_dir(&on_disk("3")).unwrap();
    assert_eq!(fx.acc.account_dirs().len(), 4);
    assert_eq!(
        account_ui::removable_dirs(&fx.acc),
        vec![on_disk("2"), on_disk("3"), on_disk("10")]
    );
    fx.acc.remove_dir(&on_disk("3")).unwrap();
    assert!(!home.join(".claude-3").exists());
    assert!(
        home.join(".claude-old").is_dir(),
        "a non-profile folder stays"
    );
    assert_eq!(
        account_ui::dashboard_title(&fx.acc),
        "📧 Claude Account (3)"
    );
    assert!(fx.acc.next_new_dir().ends_with(".claude-3"));
}

#[test]
fn next_new_dir_picks_the_first_free_suffix() {
    let fx = two();
    let first = fx.acc.next_new_dir();
    assert_eq!(first, fx.tmp.path().join("home").join(".claude-2"));
    std::fs::create_dir_all(&first).unwrap();
    assert!(fx.acc.next_new_dir().ends_with(".claude-3"));
}

#[test]
fn login_url_from_output() {
    let line = "If the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=abc\n";
    assert_eq!(
        login_url_from(line).as_deref(),
        Some("https://claude.com/cai/oauth/authorize?code=true&state=abc")
    );
    assert_eq!(login_url_from("Opening browser to sign in…\n"), None);
}

#[test]
fn token_status() {
    let fx = two();
    assert_eq!(Accounts::token_status(&fx.d2), TokenStatus::None);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let path = Path::new(&fx.d2).join(".credentials.json");
    write_json(
        &path,
        json!({"claudeAiOauth": {"accessToken": "t", "expiresAt": now_ms + 3_600_000}}),
    );
    assert_eq!(Accounts::token_status(&fx.d2), TokenStatus::Ok);
    write_json(
        &path,
        json!({"claudeAiOauth": {"accessToken": "t", "expiresAt": now_ms - 3_600_000}}),
    );
    assert_eq!(Accounts::token_status(&fx.d2), TokenStatus::Expired);
}

#[test]
fn setup_helpers_create_links_and_copies() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join(".claude");
    std::fs::create_dir_all(src.join("plugins")).unwrap();
    std::fs::write(src.join("settings.json"), "{}").unwrap();
    let dst = tmp.path().join("claude-9");
    apply_setup(&plan_setup(&src, &dst)).unwrap();
    assert!(dst.join("plugins").exists() && dst.join("settings.json").exists());
}

// ── login flow (fake child) ──────────────────────────────────────────

/// A stdout that yields whatever the fake child sends, EOF when every sender is gone.
struct ChanReader {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
}

impl Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.buf.is_empty() {
            match self.rx.recv() {
                Ok(bytes) => self.buf = bytes,
                Err(_) => return Ok(0),
            }
        }
        let n = self.buf.len().min(out.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        self.buf.drain(..n);
        Ok(n)
    }
}

#[derive(Default)]
struct Seen {
    stdin: String,
    killed: bool,
}

struct FakeChild {
    out: Option<Sender<Vec<u8>>>,
    reader: Option<ChanReader>,
    rc: Option<i32>,
    invalid: bool,
    seen: Arc<Mutex<Seen>>,
}

impl FakeChild {
    fn new(out: &str, rc: Option<i32>, invalid: bool) -> (Self, Arc<Mutex<Seen>>) {
        let (tx, rx) = channel();
        tx.send(out.as_bytes().to_vec()).unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let child = FakeChild {
            out: Some(tx),
            reader: Some(ChanReader {
                rx,
                buf: Vec::new(),
            }),
            rc,
            invalid,
            seen: seen.clone(),
        };
        (child, seen)
    }
}

impl LoginChild for FakeChild {
    fn pid(&self) -> u32 {
        4242
    }
    fn take_output(&mut self) -> Vec<Box<dyn Read + Send>> {
        vec![Box::new(self.reader.take().unwrap())]
    }
    fn write_stdin(&mut self, data: &str) -> std::io::Result<()> {
        self.seen.lock().unwrap().stdin.push_str(data);
        if self.invalid {
            // The CLI answers a wrong paste on stdout and prompts again.
            let line = b"Paste code here if prompted > Invalid code. Please make sure the full code was copied.\n";
            self.out.as_ref().unwrap().send(line.to_vec()).unwrap();
        } else {
            self.out = None; // stdout EOF
        }
        Ok(())
    }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        let written = !self.seen.lock().unwrap().stdin.is_empty();
        Ok(if written { self.rc } else { None })
    }
    fn kill(&mut self) {
        self.seen.lock().unwrap().killed = true;
    }
}

#[test]
fn login_flow_reports_url_then_accepts_code() {
    let fx = two();
    let out = "Opening browser to sign in…\nIf the browser didn't open, visit: https://claude.com/cai/oauth/authorize?x=1\nPaste code here if prompted > ";
    let (child, seen) = FakeChild::new(out, Some(0), false);
    let mut flow = LoginFlow::start(&fx.acc, &fx.d2, |_env, _cwd| Ok(Box::new(child))).unwrap();
    assert_eq!(
        flow.wait_url(Duration::from_secs(5)).as_deref(),
        Some("https://claude.com/cai/oauth/authorize?x=1")
    );
    assert!(
        flow.env
            .contains(&("CLAUDE_CONFIG_DIR".to_string(), fx.d2.clone()))
    );
    creds(Path::new(&fx.d2), "max");
    assert!(flow.submit_code("abc#123", Duration::from_secs(5)));
    assert_eq!(seen.lock().unwrap().stdin, "abc#123\n");
    assert!(flow.finished);
}

#[test]
fn login_flow_fails_without_credentials_or_on_nonzero_exit() {
    let fx = two();
    let (child, _) = FakeChild::new(
        "visit: https://claude.com/cai/oauth/authorize?x=2\n",
        Some(1),
        false,
    );
    let mut flow = LoginFlow::start(&fx.acc, &fx.d2, |_env, _cwd| Ok(Box::new(child))).unwrap();
    flow.wait_url(Duration::from_secs(5));
    assert!(!flow.submit_code("bad", Duration::from_secs(5)));
}

#[test]
fn login_flow_invalid_code_keeps_the_process_for_another_paste() {
    let fx = two();
    let (child, seen) = FakeChild::new(
        "visit: https://claude.com/cai/oauth/authorize?x=3\n",
        None,
        true,
    );
    let mut flow = LoginFlow::start(&fx.acc, &fx.d2, |_env, _cwd| Ok(Box::new(child))).unwrap();
    flow.wait_url(Duration::from_secs(5));
    let t0 = Instant::now();
    assert!(!flow.submit_code("bad", Duration::from_secs(30)));
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert!(!flow.finished && !seen.lock().unwrap().killed);
    assert_eq!(flow.invalid_codes, 1);
}

// ── the panel ────────────────────────────────────────────────────────

fn ids(components: &[Component]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for row in components {
        if let Component::ActionRow(row) = row {
            for c in &row.components {
                match c {
                    Component::Button(b) => {
                        out.push((b.custom_id.clone().unwrap_or_default(), b.disabled))
                    }
                    Component::SelectMenu(m) => out.push((m.custom_id.clone(), m.disabled)),
                    _ => {}
                }
            }
        }
    }
    out
}

#[test]
fn panel_has_switch_only_with_two_accounts_and_remove_only_for_added() {
    let mut fx = two();
    let find = |list: &[(String, bool)], id: &str| {
        list.iter()
            .find(|(c, _)| c == id)
            .map(|(_, disabled)| *disabled)
    };
    let list = ids(&account_ui::panel_components(&fx.acc, 0));
    assert!(find(&list, "saengharness:claude_account:switch:0").is_some());
    assert_eq!(
        find(&list, "saengharness:claude_account:remove_pick"),
        Some(true)
    );
    let d3 = s(&fx.tmp.path().join("home").join(".claude-3"));
    std::fs::create_dir(&d3).unwrap();
    let list = ids(&account_ui::panel_components(&fx.acc, 0));
    assert_eq!(
        find(&list, "saengharness:claude_account:remove_pick"),
        Some(false)
    );
    assert_eq!(account_ui::removable_dirs(&fx.acc), vec![d3.clone()]);
    fx.acc.settings.config_dirs.clear();
    fx.acc.remove_dir(&d3).unwrap();
    let list = ids(&account_ui::panel_components(&fx.acc, 0));
    assert!(find(&list, "saengharness:claude_account:switch:0").is_none());
    assert!(find(&list, "saengharness:claude_account:add").is_some());
}

#[test]
fn login_card_text_has_url_and_steps() {
    let fx = two();
    let text = account_ui::login_card_text(&fx.acc, &fx.d2, "https://claude.com/x", false);
    assert!(
        text.contains("https://claude.com/x")
            && text.contains("b@y.com")
            && text.contains("วางโค้ด")
    );
}

// ── dashboard line (owner 2026-10-24, P4) ────────────────────────────

#[test]
fn mask_email_keeps_three_chars_each_side_of_the_local_part() {
    assert_eq!(
        account_ui::mask_email("ownername@example.com - .claude"),
        "own...ame@example.com - .claude"
    );
    assert_eq!(account_ui::mask_email("abcdef@x.com"), "abcdef@x.com");
    assert_eq!(account_ui::mask_email("claude-profile-2"), "cla...e-2");
}

#[test]
fn dashboard_line_reads_the_cache_and_shows_the_next_resets() {
    let fx = two();
    fx.acc.set_default_dir(&fx.d2).unwrap();
    // 2026-10-24 (Sat) 12:00 UTC; the zone is UTC+7.
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-24T12:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let tz = chrono::FixedOffset::east_opt(7 * 3600).unwrap();
    let cached = |dir: &str| {
        (dir == fx.d2).then(|| {
            json!({
                "five_hour": {"utilization": 0.0, "resets_at": "2026-10-24T18:00:00Z"},
                "seven_day": {"utilization": 43.4, "resets_at": "2026-10-29T10:00:00+00:00"},
            })
        })
    };
    let line = account_ui::dashboard_line_at(&fx.acc, &cached, now, &tz);
    assert!(
        line.starts_with("`b@y.com - claude-2` · spare · 0%/43% · 01:00/Thu\n"),
        "{line}"
    );
    assert_eq!(
        account_ui::dashboard_title(&fx.acc),
        "📧 Claude Account (2)"
    );
    let none = account_ui::dashboard_line_at(&fx.acc, &|_: &str| None, now, &tz);
    assert!(none.contains(" · ?%/?% · ?/?\n"), "{none}");
    // A reset already past is no longer "next"; its window is stale and reads 0% (2026-12-03).
    let past = |_: &str| {
        Some(json!({"five_hour": {"utilization": 9.0, "resets_at": "2026-10-24T11:00:00Z"}}))
    };
    let line = account_ui::dashboard_line_at(&fx.acc, &past, now, &tz);
    assert!(line.contains(" · 0%/?% · ?/?\n"), "{line}");
    // A plan without a 5h window says so instead of `?`.
    let weekly_only = |_: &str| {
        Some(json!({"seven_day": {"utilization": 43.4, "resets_at": "2026-10-29T10:00:00+00:00"}}))
    };
    let line = account_ui::dashboard_line_at(&fx.acc, &weekly_only, now, &tz);
    assert!(line.contains(" · ไม่มี 5h limit · 43% · Thu\n"), "{line}");
}

/// Owner 2026-11-16: the 📧 field names every account at its real cap with the capped window and
/// the reset's clock AND date (`/Thu` alone cannot tell this week from next), whether or not it
/// is the account new threads get; an account under its caps adds no line.
#[test]
fn dashboard_line_names_a_capped_account_with_its_reset_date() {
    let fx = two();
    fx.acc.set_default_dir(&fx.d2).unwrap();
    // 2026-10-24 (Sat) 12:00 UTC; the zone is UTC+7, so the reset six days out is Fri 17:00.
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-24T12:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let tz = chrono::FixedOffset::east_opt(7 * 3600).unwrap();
    let cached = |dir: &str| {
        Some(if dir == fx.d1 {
            json!({
                "five_hour": {"utilization": 12.0, "resets_at": "2026-10-24T14:00:00Z"},
                "seven_day": {"utilization": 100.0, "resets_at": "2026-10-30T10:00:00Z"},
            })
        } else {
            json!({
                "five_hour": {"utilization": 0.0, "resets_at": "2026-10-24T18:00:00Z"},
                "seven_day": {"utilization": 43.4, "resets_at": "2026-10-29T10:00:00+00:00"},
            })
        })
    };
    let line = account_ui::dashboard_line_at(&fx.acc, &cached, now, &tz);
    assert_eq!(
        line,
        "`b@y.com - claude-2` · spare · 0%/43% · 01:00/Thu\n\
         `a@x.com - .claude` ⛔ ติด cap 7 วัน · resets 17:00 (2026-10-30)\n\
         กด 👤 เพื่อดู/เปลี่ยน account"
    );
    // The capped account is the one new threads get: still one ⛔ line, naming it.
    fx.acc.set_default_dir(&fx.d1).unwrap();
    let line = account_ui::dashboard_line_at(&fx.acc, &cached, now, &tz);
    assert!(
        line.starts_with("`a@x.com - .claude` · ⭐ main · 12%/100% · 21:00/Fri\n"),
        "{line}"
    );
    assert_eq!(
        line.matches("⛔").count(),
        1,
        "one ⛔ line per capped account: {line}"
    );
    assert!(
        line.contains("\n`a@x.com - .claude` ⛔ ติด cap 7 วัน · resets 17:00 (2026-10-30)\n"),
        "{line}"
    );
    // Both windows capped: the later reset frees the account, so its window and date are named;
    // a reset on the same local day shows the clock only.
    let both = |_: &str| {
        Some(json!({
            "five_hour": {"utilization": 100.0, "resets_at": "2026-10-24T14:00:00Z"},
            "seven_day": {"utilization": 100.0, "resets_at": "2026-10-24T16:30:00Z"},
        }))
    };
    let line = account_ui::dashboard_line_at(&fx.acc, &both, now, &tz);
    assert!(
        line.contains(" ⛔ ติด cap 7 วัน · resets 23:30\n"),
        "same local day: clock only: {line}"
    );
    assert_eq!(line.matches("⛔").count(), 2, "{line}");
}

#[test]
fn usage_limits_read_the_dirs_own_payload() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let hooks = AccountHooks {
        payload: Arc::new(|dir: &str| match dir {
            "a" => Some(
                json!({"five_hour": {"utilization": 93.0}, "seven_day": {"utilization": 61.4}}),
            ),
            "b" => Some(json!({"seven_day": {"utilization": 10.0}})),
            _ => None,
        }),
        ..AccountHooks::default()
    };
    let acc = Accounts::new(
        tmp.path().join("home"),
        AccountSettings::default(),
        conn,
        hooks,
    );
    assert_eq!(
        acc.usage_limits("a"),
        Some(bot::claude::usage::Limits {
            five_hour: Some(93),
            seven_day: Some(61),
            month: None,
            scoped: None,
            resets: Default::default(),
        })
    );
    assert_eq!(
        acc.usage_limits("b"),
        Some(bot::claude::usage::Limits {
            five_hour: None,
            seven_day: Some(10),
            month: None,
            scoped: None,
            resets: Default::default(),
        }),
        "no 5h window (plan without one): weekly still shown"
    );
    assert_eq!(acc.usage_limits("c"), None, "no payload, no lines");
}
