//! `cli_update`: busy detection, argv, outcomes, retry set, lock. A fake runner; no real CLI runs.

use bot::cli_update::{
    Leases, Outcome, Output, Runner, is_busy, parse_version, round, update_argv, update_one,
};
use common::process::ProcEntry;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn leases() -> &'static Leases {
    Box::leak(Box::new(Leases::default()))
}

#[derive(Default)]
struct Fake {
    missing: Vec<&'static str>,
    procs: Vec<ProcEntry>,
    /// cli -> (update exit, update stderr); default exit Some(0).
    update: HashMap<&'static str, Option<i32>>,
    panic_on: Option<&'static str>,
    calls: Mutex<Vec<String>>,
    /// Version after an update.
    updated: Mutex<Vec<String>>,
}

impl Runner for Fake {
    fn installed(&self, cli: &str) -> bool {
        !self.missing.contains(&cli)
    }
    fn snapshot(&self) -> Vec<ProcEntry> {
        self.procs.clone()
    }
    fn run(&self, cli: &str, args: &[&str], _t: Duration) -> Result<Output, String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{cli} {}", args.join(" ")));
        if self.panic_on == Some(cli) {
            panic!("boom {cli}");
        }
        let ok = |s: &str| Output {
            exit: Some(0),
            stdout: s.into(),
            stderr: String::new(),
        };
        if args == ["--version"] {
            let done = self.updated.lock().unwrap().contains(&cli.to_string());
            return Ok(ok(if done { "tool 2.0.0\n" } else { "tool 1.0.0\n" }));
        }
        let exit = self.update.get(cli).copied().unwrap_or(Some(0));
        if exit == Some(0) {
            self.updated.lock().unwrap().push(cli.into());
        }
        Ok(Output {
            exit,
            stdout: String::new(),
            stderr: "bad thing".into(),
        })
    }
}

fn proc(image: &str) -> ProcEntry {
    ProcEntry::new(10, 1, image)
}

#[test]
fn busy_from_snapshot_image_case_insensitive() {
    let snap = [proc("Claude.EXE")];
    assert!(is_busy(&snap, "claude", &[]));
    assert!(!is_busy(&snap, "codex", &[]));
    assert!(!is_busy(&[proc("claude-helper.exe")], "claude", &[]));
}

#[test]
fn grok_also_busy_on_agent_exe() {
    assert!(is_busy(&[proc("agent.exe")], "grok", &[]));
    assert!(!is_busy(&[proc("agent.exe")], "codex", &[]));
}

#[test]
fn busy_from_running_backend() {
    assert!(is_busy(&[], "codex", &["codex".into()]));
    assert!(!is_busy(&[], "codex", &["agy".into()]));
}

#[test]
fn argv_and_version_parse() {
    for cli in ["agy", "claude", "codex", "grok"] {
        assert_eq!(update_argv(cli), ["update"]);
    }
    assert_eq!(
        parse_version("codex-cli 0.173.0\n").as_deref(),
        Some("0.173.0")
    );
    assert_eq!(
        parse_version("2.1.334 (Claude Code)").as_deref(),
        Some("2.1.334")
    );
    assert_eq!(
        parse_version("grok v1.0.97-beta.1").as_deref(),
        Some("v1.0.97-beta.1".trim_start_matches('v'))
    );
    assert_eq!(parse_version("no version here"), None);
}

#[tokio::test]
async fn idle_cli_runs_update_with_argv() {
    let fake = Arc::new(Fake::default());
    let r: Arc<dyn Runner> = fake.clone();
    let out = update_one("codex", r, leases(), Duration::from_secs(5)).await;
    assert_eq!(out, Outcome::Done);
    assert_eq!(
        *fake.calls.lock().unwrap(),
        ["codex --version", "codex update", "codex --version"]
    );
}

#[tokio::test]
async fn busy_cli_is_skipped_and_retried() {
    let fake = Arc::new(Fake {
        procs: vec![proc("grok.exe")],
        ..Fake::default()
    });
    let r: Arc<dyn Runner> = fake.clone();
    let left = round(
        &["grok".into(), "agy".into()],
        &r,
        leases(),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(left, ["grok"]);
    assert!(
        !fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("grok"))
    );
}

#[tokio::test]
async fn running_job_lease_blocks_update() {
    let l = leases();
    let guard = l.lease("claude").await;
    assert!(guard.is_some());
    let fake = Arc::new(Fake::default());
    let r: Arc<dyn Runner> = fake.clone();
    assert_eq!(
        update_one("claude", r.clone(), l, Duration::from_secs(5)).await,
        Outcome::Busy
    );
    drop(guard);
    assert_eq!(
        update_one("claude", r, l, Duration::from_secs(5)).await,
        Outcome::Done
    );
}

#[tokio::test]
async fn failing_update_does_not_stop_others() {
    let fake = Arc::new(Fake {
        update: HashMap::from([("claude", Some(1))]),
        ..Fake::default()
    });
    let r: Arc<dyn Runner> = fake.clone();
    let all: Vec<String> = ["agy", "claude", "codex", "grok"]
        .map(String::from)
        .to_vec();
    let left = round(&all, &r, leases(), Duration::from_secs(5)).await;
    assert_eq!(left, ["claude"]);
    let calls = fake.calls.lock().unwrap();
    assert!(calls.contains(&"codex update".to_string()));
    assert!(calls.contains(&"grok update".to_string()));
}

#[tokio::test]
async fn timeout_is_failed_and_retried() {
    let fake = Arc::new(Fake {
        update: HashMap::from([("agy", None)]),
        ..Fake::default()
    });
    let r: Arc<dyn Runner> = fake;
    assert_eq!(
        update_one("agy", r, leases(), Duration::from_secs(1)).await,
        Outcome::Failed
    );
}

#[tokio::test]
async fn panic_is_guarded() {
    let fake = Arc::new(Fake {
        panic_on: Some("agy"),
        ..Fake::default()
    });
    let r: Arc<dyn Runner> = fake.clone();
    let left = round(
        &["agy".into(), "codex".into()],
        &r,
        leases(),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(left, ["agy"]);
    assert!(
        fake.calls
            .lock()
            .unwrap()
            .contains(&"codex update".to_string())
    );
}

#[tokio::test]
async fn not_installed_is_skipped_for_good() {
    let fake = Arc::new(Fake {
        missing: vec!["grok"],
        ..Fake::default()
    });
    let r: Arc<dyn Runner> = fake.clone();
    let left = round(&["grok".into()], &r, leases(), Duration::from_secs(5)).await;
    assert!(left.is_empty());
    assert!(fake.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn unknown_backend_has_no_lease() {
    assert!(leases().lease("nope").await.is_none());
}
