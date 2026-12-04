//! Background check, machinery half: the job registry (cancel by repo,
//! by thread, self-cleaning) and the suite limits (global cap, per-repo lock that outlives a
//! cancelled caller). The verify-gate cases (green/red/sloppy/held) belong to M6.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::bg_check::{BgCheck, repo_key};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

fn ch(raw: u64) -> Id<ChannelMarker> {
    Id::new(raw)
}

fn block() -> impl std::future::Future<Output = ()> + Send + 'static {
    std::future::pending()
}

#[test]
fn repo_key_normalizes_trailing_separators_and_case() {
    assert_eq!(repo_key("C:/repo/x/"), repo_key("C:/repo/x"));
    if cfg!(windows) {
        assert_eq!(repo_key("c:/repo/x/"), repo_key("C:/Repo/X"));
        assert_eq!(repo_key("C:/Repo/X"), "c:\\repo\\x");
    }
}

#[tokio::test]
async fn new_job_in_the_same_repo_cancels_only_that_repos_check() {
    let checks = BgCheck::new(2);
    let a = checks.start("jobC", ch(1), "C:/Repo/X", block());
    let b = checks.start("jobD", ch(2), "C:/repo/y", block());
    tokio::task::yield_now().await;
    let spelled = if cfg!(windows) {
        "c:/repo/x/"
    } else {
        "C:/Repo/X/"
    };
    assert_eq!(checks.cancel_repo(spelled, None), ["jobC"]);
    assert!(a.await.unwrap_err().is_cancelled());
    assert!(!b.is_finished());
    assert_eq!(checks.jobs(), ["jobD"]);
    b.abort();
    let _ = b.await;
    assert!(checks.jobs().is_empty(), "registry cleans itself up");
}

#[tokio::test]
async fn a_job_in_the_same_thread_never_cancels_its_check() {
    let checks = BgCheck::new(2);
    let a = checks.start("jobE", ch(7), "C:/repo/z", block());
    tokio::task::yield_now().await;
    assert!(checks.cancel_repo("C:/repo/z", Some(ch(7))).is_empty());
    assert!(!a.is_finished());
    assert_eq!(checks.cancel_repo("C:/repo/z", Some(ch(8))), ["jobE"]);
    let _ = a.await;
    assert!(checks.jobs().is_empty());
}

#[tokio::test]
async fn kill_cancels_the_threads_background_check() {
    let checks = BgCheck::new(2);
    let a = checks.start("jobE", ch(55), "C:/repoE", block());
    let b = checks.start("jobF", ch(56), "C:/repoE", block());
    assert_eq!(checks.cancel_channel(ch(55)), ["jobE"]);
    assert!(a.await.unwrap_err().is_cancelled());
    assert_eq!(checks.jobs(), ["jobF"]);
    b.abort();
}

#[tokio::test]
async fn a_finished_check_leaves_the_registry() {
    let checks = BgCheck::new(2);
    checks.start("done", ch(1), "C:/r", async {}).await.unwrap();
    assert!(checks.jobs().is_empty());
}

async fn peak(repos: &[&str], cap: usize) -> usize {
    let checks = BgCheck::new(cap);
    let counts = Arc::new(Mutex::new((0usize, 0usize)));
    let mut runs = Vec::new();
    for repo in repos {
        let (checks, counts, repo) = (checks.clone(), counts.clone(), repo.to_string());
        runs.push(tokio::spawn(async move {
            checks
                .run_suite(&repo, move || {
                    {
                        let mut c = counts.lock().unwrap();
                        c.0 += 1;
                        c.1 = c.1.max(c.0);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    counts.lock().unwrap().0 -= 1;
                    "done"
                })
                .await
        }));
    }
    for run in runs {
        assert_eq!(run.await.unwrap().unwrap(), "done");
    }
    counts.lock().unwrap().1
}

#[tokio::test]
async fn semaphore_caps_concurrent_suites() {
    assert_eq!(peak(&["C:/a", "C:/b", "C:/c", "C:/d"], 2).await, 2);
}

#[tokio::test]
async fn per_repo_lock_serializes_one_repo() {
    let same = if cfg!(windows) { "C:/SAME" } else { "C:/same/" };
    assert_eq!(peak(&["C:/same", "C:/same", same], 5).await, 1);
}

#[tokio::test]
async fn a_cancelled_suite_holds_the_repo_until_it_really_exits() {
    let checks = BgCheck::new(5);
    let order = Arc::new(Mutex::new(Vec::new()));
    let (open, gate) = std::sync::mpsc::channel::<()>();
    let first = {
        let (checks, order) = (checks.clone(), order.clone());
        tokio::spawn(async move {
            checks
                .run_suite("C:/r", move || {
                    let _ = gate.recv_timeout(Duration::from_secs(5));
                    order.lock().unwrap().push("first exited");
                })
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    first.abort();
    let _ = first.await;
    let next = {
        let (checks, order) = (checks.clone(), order.clone());
        tokio::spawn(async move {
            checks
                .run_suite("C:/r", move || order.lock().unwrap().push("second ran"))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(order.lock().unwrap().is_empty());
    open.send(()).unwrap();
    next.await.unwrap().unwrap();
    assert_eq!(*order.lock().unwrap(), ["first exited", "second ran"]);
}

#[test]
fn concurrency_setting_has_a_floor_of_one() {
    use common::config;
    let dir = tempfile::tempdir().unwrap();
    let load = |value: &'static str| {
        config::load(&dir.path().join("config.toml"), move |key: &str| {
            (key == "SAENGHARNESS_VERIFY_CONCURRENCY").then(|| value.to_owned())
        })
        .unwrap()
    };
    assert_eq!(BgCheck::concurrency(&load("0")), 1);
    assert_eq!(BgCheck::concurrency(&load("3")), 3);
    assert_eq!(BgCheck::concurrency(&load("")), 2);
}
