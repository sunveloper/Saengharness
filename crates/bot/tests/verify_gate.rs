//! Verify gate (`bot::verify_gate`): detection, real runs through `cmd /C`, the output cap, the
//! prompts, remembered green trees, the docs-only skip and the post-turn check flow.
//! No Discord, no backend: runs shell out to real short commands.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::bg_check::BgCheck;
use bot::verify_gate::{
    self, Notice, VERIFY_OUTPUT_CAP_CHARS, VerifyDeps, VerifyOutcome, VerifySettings,
    detect_verify_command, run_verify, verify_command_for, verify_followup_prompt,
};

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

fn detect(dir: &Path) -> Option<String> {
    detect_verify_command(&dir.to_string_lossy())
}

fn run(dir: &Path, command: &str) -> VerifyOutcome {
    run_verify(&dir.to_string_lossy(), command, Duration::from_secs(60))
}

fn outcome(command: &str, exit_code: i32, output: &str) -> VerifyOutcome {
    VerifyOutcome {
        command: command.into(),
        ok: false,
        timed_out: false,
        exit_code: Some(exit_code),
        output: output.into(),
        env_error: false,
    }
}

// ── detection ────────────────────────────────────────────────────────────

#[test]
fn no_test_setup_detects_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("main.py"), "print(1)\n");
    assert_eq!(detect(dir.path()), None);
}

#[test]
fn missing_directory_detects_nothing() {
    assert_eq!(detect_verify_command(""), None);
    assert_eq!(detect_verify_command("C:/definitely/not/here"), None);
}

#[test]
fn pytest_config_detects_pytest() {
    for (path, content) in [
        ("pytest.ini", "[pytest]\n"),
        ("pyproject.toml", "[tool.pytest.ini_options]\n"),
        ("setup.cfg", "[tool:pytest]\n"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join(path), content);
        assert_eq!(
            detect(dir.path()).as_deref(),
            Some("python -m pytest -q"),
            "{path}"
        );
    }
}

#[test]
fn tests_dir_with_test_files_detects_pytest() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("tests").join("test_thing.py"),
        "def test_x(): pass\n",
    );
    assert_eq!(detect(dir.path()).as_deref(), Some("python -m pytest -q"));
}

#[test]
fn empty_tests_dir_detects_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("tests").join("conftest.py"), "");
    assert_eq!(detect(dir.path()), None);
}

#[test]
fn npm_placeholder_test_script_detects_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("package.json"),
        r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#,
    );
    assert_eq!(detect(dir.path()), None);
}

#[test]
fn node_runner_follows_the_lockfile() {
    for (lockfile, expected) in [
        (Some("bun.lock"), "bun run test"),
        (Some("bun.lockb"), "bun run test"),
        (Some("pnpm-lock.yaml"), "pnpm test"),
        (Some("yarn.lock"), "yarn test"),
        (None, "npm test --silent"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("package.json"),
            r#"{"scripts": {"test": "vitest run"}}"#,
        );
        if let Some(lock) = lockfile {
            write(&dir.path().join(lock), "");
        }
        assert_eq!(
            detect(dir.path()).as_deref(),
            Some(expected),
            "{lockfile:?}"
        );
    }
}

#[test]
fn broken_package_json_detects_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("package.json"), "{not json");
    assert_eq!(detect(dir.path()), None);
}

#[test]
fn cargo_and_go() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("Cargo.toml"), "[package]\n");
    assert_eq!(detect(dir.path()).as_deref(), Some("cargo test"));
    let go = dir.path().join("go");
    write(&go.join("go.mod"), "module x\n");
    assert_eq!(detect(&go).as_deref(), Some("go test ./..."));
}

#[test]
fn python_wins_over_node() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("pytest.ini"), "[pytest]\n");
    write(
        &dir.path().join("package.json"),
        r#"{"scripts": {"test": "vitest"}}"#,
    );
    assert_eq!(detect(dir.path()).as_deref(), Some("python -m pytest -q"));
}

#[test]
fn python_repo_with_a_venv_runs_pytest_with_its_interpreter() {
    for venv in [".venv", "venv"] {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("pytest.ini"), "[pytest]\n");
        let exe = if cfg!(windows) {
            format!("{venv}\\Scripts\\python.exe")
        } else {
            format!("{venv}/bin/python")
        };
        write(&dir.path().join(&exe), "");
        assert_eq!(
            detect(dir.path()),
            Some(format!("\"{exe}\" -m pytest -q")),
            "{venv}"
        );
    }
}

// ── settings + config gates ──────────────────────────────────────────────

#[test]
fn settings_defaults_and_overrides() {
    let d = VerifySettings::from_settings(&settings(&[]));
    assert!(!d.enabled, "off by default");
    assert_eq!(d.command, None);
    assert_eq!(d.timeout_s, 600);
    let o = VerifySettings::from_settings(&settings(&[
        ("SAENGHARNESS_VERIFY", "on"),
        ("SAENGHARNESS_VERIFY_COMMAND", "  make check "),
        ("SAENGHARNESS_VERIFY_TIMEOUT_S", "5"),
    ]));
    assert!(o.enabled);
    assert_eq!(o.command.as_deref(), Some("make check"));
    assert_eq!(o.timeout_s, 30, "floor 30 s");
}

#[test]
fn gate_off_means_no_command() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("pytest.ini"), "[pytest]\n");
    let off = VerifySettings::from_settings(&settings(&[("SAENGHARNESS_VERIFY_COMMAND", "make")]));
    assert_eq!(
        verify_command_for(&off, &dir.path().to_string_lossy()),
        None
    );
}

#[test]
fn override_beats_detection() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("pytest.ini"), "[pytest]\n");
    let on = VerifySettings::from_settings(&settings(&[
        ("SAENGHARNESS_VERIFY", "on"),
        ("SAENGHARNESS_VERIFY_COMMAND", "make check"),
    ]));
    assert_eq!(
        verify_command_for(&on, &dir.path().to_string_lossy()).as_deref(),
        Some("make check")
    );
    let detect_only = VerifySettings::from_settings(&settings(&[("SAENGHARNESS_VERIFY", "on")]));
    assert_eq!(
        verify_command_for(&detect_only, &dir.path().to_string_lossy()).as_deref(),
        Some("python -m pytest -q")
    );
}

// ── running ──────────────────────────────────────────────────────────────

#[test]
fn passing_command_is_ok() {
    let dir = tempfile::tempdir().unwrap();
    let o = run(dir.path(), "exit /b 0");
    assert!(o.ok && !o.inconclusive(), "{o:?}");
    assert_eq!(o.exit_code, Some(0));
}

#[test]
fn failing_command_is_not_ok_and_keeps_output() {
    let dir = tempfile::tempdir().unwrap();
    let o = run(dir.path(), "echo BOOM& exit /b 3");
    assert!(!o.ok && !o.inconclusive(), "{o:?}");
    assert_eq!(o.exit_code, Some(3));
    assert!(o.output.contains("BOOM"), "{o:?}");
}

#[test]
fn timeout_is_inconclusive_not_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let o = run_verify(
        &dir.path().to_string_lossy(),
        "ping -n 30 -w 1000 127.0.0.1 >nul",
        Duration::from_secs(1),
    );
    assert!(!o.ok && o.inconclusive() && o.timed_out, "{o:?}");
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn unrunnable_command_never_raises() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!run(dir.path(), "definitely-not-a-real-binary-xyz").ok);
    let gone = dir.path().join("gone");
    assert!(
        !run(&gone, "exit /b 0").ok,
        "a missing cwd is reported, not raised"
    );
}

#[test]
fn windows_missing_binary_is_inconclusive_not_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let o = run(
        dir.path(),
        "echo 'pnpm' is not recognized as an internal or external command,& exit /b 1",
    );
    assert!(!o.ok && o.env_error && o.inconclusive(), "{o:?}");
}

#[test]
fn posix_missing_binary_is_inconclusive() {
    let dir = tempfile::tempdir().unwrap();
    let o = run(
        dir.path(),
        "echo bash: pnpm: command not found& exit /b 127",
    );
    assert!(!o.ok && o.env_error && o.inconclusive(), "{o:?}");
}

#[test]
fn pytest_missing_from_the_interpreter_is_inconclusive() {
    let dir = tempfile::tempdir().unwrap();
    let o = run(dir.path(), "echo No module named pytest 1>&2& exit /b 1");
    assert!(!o.ok && o.inconclusive(), "{o:?}");
}

#[test]
fn a_real_assertion_failure_is_not_an_env_error() {
    let dir = tempfile::tempdir().unwrap();
    let o = run(dir.path(), "echo AssertionError: 1 != 2& exit /b 1");
    assert!(!o.ok && !o.env_error && !o.inconclusive(), "{o:?}");
}

#[test]
fn long_output_keeps_the_tail() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("noisy.txt"),
        &format!(
            "{}\nFAILED tests/test_z.py::test_last\n",
            "X".repeat(20_000)
        ),
    );
    let o = run(dir.path(), "type noisy.txt& exit /b 1");
    assert!(!o.ok);
    assert!(
        o.output.contains("FAILED tests/test_z.py::test_last"),
        "{o:?}"
    );
    assert!(o.output.chars().count() <= VERIFY_OUTPUT_CAP_CHARS + 200);
}

#[test]
fn cap_keeps_only_the_decisive_pytest_lines() {
    let noisy = [
        "============================= test session starts =============================",
        "collected 3 items",
        "",
        "tests/test_a.py F.                                                       [ 66%]",
        "tests/test_b.py .                                                        [100%]",
        "",
        "=================================== FAILURES ===================================",
        "___________________________________ test_x _____________________________________",
        "",
        "    def test_x():",
        ">       assert add(1, 1) == 3",
        "E       assert 2 == 3",
        "E        +  where 2 = add(1, 1)",
        "",
        "tests/test_a.py:4: AssertionError",
        "=========================== short test summary info ============================",
        "FAILED tests/test_a.py::test_x - assert 2 == 3",
        "========================= 1 failed, 2 passed in 0.05s ==========================",
    ]
    .join("\n");
    assert_eq!(
        verify_gate::cap(&noisy),
        [
            "E       assert 2 == 3",
            "E        +  where 2 = add(1, 1)",
            "FAILED tests/test_a.py::test_x - assert 2 == 3",
            "========================= 1 failed, 2 passed in 0.05s ==========================",
        ]
        .join("\n")
    );
    assert_eq!(verify_gate::cap("a\nb"), "a\nb");
    let tail = verify_gate::cap(&"x".repeat(5000));
    assert!(tail.starts_with("... (earlier output trimmed)"));
    assert!(tail.chars().count() <= VERIFY_OUTPUT_CAP_CHARS + 40);
}

#[test]
fn cap_fits_the_fix_prompt_in_one_discord_message() {
    let output = (0..80)
        .map(|i| format!("FAILED tests/test_{i}.py::test_{i} - assert {i} == 0"))
        .collect::<Vec<_>>()
        .join("\n");
    let o = outcome("pytest -q", 1, &verify_gate::cap(&output));
    assert!(verify_followup_prompt(&o, 1, 1).chars().count() <= 1_900);
}

#[test]
fn a_timeout_kills_the_whole_tree_instead_of_hanging_on_the_pipes() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("grandchild.pid");
    let command = format!(
        "powershell -NoProfile -Command \"$p = Start-Process ping -ArgumentList '-n','120','127.0.0.1' -PassThru -NoNewWindow -RedirectStandardOutput '{out}'; Set-Content -Path '{pid}' -Value $p.Id; Start-Sleep 120\"",
        out = dir.path().join("ping.out").display(),
        pid = pid_file.display(),
    );
    let repo = dir.path().to_string_lossy().into_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run_verify(&repo, &command, Duration::from_secs(8)));
    });
    let o = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("run_verify never returned after its timeout");
    assert!(o.inconclusive(), "{o:?}");
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("the grandchild started before the timeout")
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let alive = || {
        common::process::process_snapshot()
            .iter()
            .any(|p| p.pid == pid)
    };
    while alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(!alive(), "the timed-out run left an orphan behind");
}

// ── the prompts ──────────────────────────────────────────────────────────

#[test]
fn followup_prompt_carries_the_evidence() {
    let o = outcome("python -m pytest -q", 1, "E   assert 1 == 2");
    let prompt = verify_followup_prompt(&o, 3, 7);
    assert!(prompt.contains("python -m pytest -q"));
    assert!(prompt.contains("assert 1 == 2"));
    assert!(prompt.contains("Exit code: 1"));
    assert!(prompt.contains("round 3 of 7"));
    let lower = prompt.to_lowercase();
    assert!(lower.contains("do not claim"));
    assert!(prompt.contains("weaken a test"));
    assert!(lower.contains("mandatory"));
    assert!(lower.contains("not an option"));
    assert!(verify_followup_prompt(&outcome("x", 1, ""), 1, 1).contains("(no output)"));
}

#[test]
fn env_error_note_says_it_is_a_machine_problem_not_code() {
    let mut o = outcome(
        "pnpm test",
        1,
        "'pnpm' is not recognized as an internal or external command",
    );
    o.env_error = true;
    let note = verify_gate::verify_env_error_note(&o);
    assert!(note.contains("pnpm test"));
    assert!(note.contains("ไม่ใช่บั๊กโค้ด"));
}

#[test]
fn timeout_note_names_the_limit() {
    let note = verify_gate::verify_timeout_note(&outcome("npm test", 1, ""), 600);
    assert!(note.contains("รันเทสต์ไม่จบใน 600s") && note.contains("`npm test`"));
}

// ── remembered green runs + the docs-only skip ───────────────────────────

fn git(repo: &Path, args: &[&str]) {
    let st = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(st.status.success(), "git {args:?}: {st:?}");
}

fn git_repo(root: &Path) -> std::path::PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    write(&repo.join("app.py"), "print(1)\n");
    write(&repo.join("README.md"), "hi\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    repo
}

#[test]
fn remember_green_skips_identical_tree_only() {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let repo = git_repo(dir.path());
    let repo = repo.to_string_lossy();
    let command = "python -m pytest -q";
    assert!(!verify_gate::tree_matches_last_green(&conn, &repo, command));
    verify_gate::remember_green(&conn, &repo, command);
    assert!(verify_gate::tree_matches_last_green(&conn, &repo, command));
    assert!(
        verify_gate::tree_matches_last_green(&conn, &format!("{repo}/"), command),
        "two spellings of one repo share the memory"
    );
    assert!(!verify_gate::tree_matches_last_green(
        &conn, &repo, "npm test"
    ));
    write(&Path::new(&*repo).join("app.py"), "print(2)\n");
    assert!(!verify_gate::tree_matches_last_green(&conn, &repo, command));
}

#[test]
fn tree_key_is_none_without_a_commit() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(verify_gate::tree_key(&dir.path().to_string_lossy()), None);
}

#[test]
fn only_docs_changed_true_for_docs_false_for_code() {
    let dir = tempfile::tempdir().unwrap();
    let repo = git_repo(dir.path());
    let baseline = common::codegraph::diff::capture_baseline(&repo);
    let r = repo.to_string_lossy();
    assert!(
        !verify_gate::only_docs_changed(&r, Some(&baseline), &[]),
        "nothing changed = unknown"
    );
    write(&repo.join("docs").join("guide.md"), "x\n");
    write(&repo.join("NOTES.md"), "y\n");
    write(&repo.join("scripts").join("deploy.sh"), "echo hi\n");
    assert!(verify_gate::only_docs_changed(&r, Some(&baseline), &[]));
    write(&repo.join("app.py"), "print(2)\n");
    assert!(!verify_gate::only_docs_changed(&r, Some(&baseline), &[]));
    assert!(!verify_gate::only_docs_changed(&r, None, &[]));
}

#[test]
fn files_dirty_before_the_turn_do_not_count() {
    let dir = tempfile::tempdir().unwrap();
    let repo = git_repo(dir.path());
    write(&repo.join("app.py"), "print(9)\n");
    write(&repo.join("scratch.py"), "x = 1\n");
    let baseline = common::codegraph::diff::capture_baseline(&repo);
    write(&repo.join("docs").join("guide.md"), "x\n");
    let r = repo.to_string_lossy();
    assert!(
        verify_gate::only_docs_changed(&r, Some(&baseline), &["scratch.py".into()]),
        "{:?}",
        verify_gate::changed_files_since(&r, Some(&baseline), &["scratch.py".into()])
    );
}

#[test]
fn is_doc_scripts_root_only_and_build_manifests_are_code() {
    use verify_gate::is_doc;
    assert!(is_doc("scripts/deploy.sh"));
    assert!(is_doc("NOTES.txt"));
    assert!(is_doc("docs/requirements.txt"));
    assert!(is_doc("guide.RST"));
    assert!(!is_doc("src/scripts/app.js"));
    assert!(!is_doc("web/scripts/build.ts"));
    assert!(!is_doc("requirements.txt"));
    assert!(!is_doc("requirements-dev.txt"));
    assert!(!is_doc("backend/requirements.txt"));
    assert!(!is_doc("constraints.txt"));
    assert!(!is_doc("CMakeLists.txt"));
}

#[test]
fn only_docs_changed_unknown_when_a_commit_landed() {
    let dir = tempfile::tempdir().unwrap();
    let repo = git_repo(dir.path());
    let baseline = common::codegraph::diff::capture_baseline(&repo);
    write(&repo.join("docs").join("guide.md"), "x\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "docs"]);
    assert!(!verify_gate::only_docs_changed(
        &repo.to_string_lossy(),
        Some(&baseline),
        &[]
    ));
}

// ── the post-turn check flow ─────────────────────────────────────────────

#[derive(Default)]
struct Fake {
    unchanged: bool,
    command: Option<String>,
    green_before: bool,
    docs_only: bool,
    /// `tree_key` answers in order; the last repeats.
    keys: Mutex<Vec<String>>,
    outcome: Option<VerifyOutcome>,
    panic_in_run: bool,
    rules: String,
    calls: Mutex<Vec<&'static str>>,
}

impl Fake {
    fn red() -> Self {
        Self {
            command: Some("pytest -q".into()),
            outcome: Some(outcome("pytest -q", 1, "E   assert 1 == 2")),
            ..Self::default()
        }
    }
    fn with(mut self, f: impl FnOnce(&mut Self)) -> Self {
        f(&mut self);
        self
    }
    fn called(&self, what: &str) -> bool {
        self.calls.lock().unwrap().contains(&what)
    }
    fn note(&self, what: &'static str) {
        self.calls.lock().unwrap().push(what);
    }
}

impl VerifyDeps for Fake {
    fn repo_changed(&self, _repo: &str) -> bool {
        self.note("repo_changed");
        !self.unchanged
    }
    fn command(&self, _repo: &str) -> Option<String> {
        self.note("command");
        self.command.clone()
    }
    fn matches_last_green(&self, _repo: &str, _command: &str) -> bool {
        self.green_before
    }
    fn only_docs_changed(&self, _repo: &str) -> bool {
        self.docs_only
    }
    fn tree_key(&self, _repo: &str) -> Option<String> {
        let mut keys = self.keys.lock().unwrap();
        if keys.len() > 1 {
            Some(keys.remove(0))
        } else {
            Some(keys.first().cloned().unwrap_or_else(|| "k".into()))
        }
    }
    fn run(&self, _repo: &str, _command: &str) -> VerifyOutcome {
        self.note("run");
        assert!(!self.panic_in_run, "boom");
        self.outcome.clone().expect("run not expected")
    }
    fn remember_green(&self, _repo: &str, _command: &str) {
        self.note("remember_green");
    }
    fn touched_rules(&self, _repo: &str) -> String {
        self.note("touched_rules");
        self.rules.clone()
    }
}

async fn check(fake: Fake, held: bool) -> (verify_gate::CheckResult, Arc<Fake>) {
    let fake = Arc::new(fake);
    let checks = BgCheck::new(2);
    let result = verify_gate::check(&checks, "job1", "C:/repo", fake.clone(), held).await;
    (result, fake)
}

#[tokio::test]
async fn green_run_is_silent_and_remembered() {
    let fake = Fake::red().with(|f| {
        f.outcome = Some(VerifyOutcome {
            ok: true,
            exit_code: Some(0),
            ..outcome("pytest -q", 0, "")
        })
    });
    let (r, fake) = check(fake, false).await;
    assert_eq!(r.verdict, Some(true));
    assert!(r.notice.is_none());
    assert!(fake.called("remember_green"));
    assert!(
        !fake.called("touched_rules"),
        "only a red run pays for rules"
    );
}

#[tokio::test]
async fn no_command_skips() {
    let (r, fake) = check(Fake::red().with(|f| f.command = None), false).await;
    assert_eq!(r.verdict, None);
    assert!(r.notice.is_none() && !fake.called("run"));
}

#[tokio::test]
async fn unchanged_repo_skips() {
    let (r, fake) = check(Fake::red().with(|f| f.unchanged = true), false).await;
    assert_eq!(r.verdict, None);
    assert!(!fake.called("command") && !fake.called("run"));
}

#[tokio::test]
async fn remembered_green_tree_skips_the_run() {
    let (r, fake) = check(Fake::red().with(|f| f.green_before = true), false).await;
    assert_eq!(r.verdict, Some(true));
    assert!(r.notice.is_none() && !fake.called("run"));
}

#[tokio::test]
async fn docs_only_change_skips_the_run() {
    let (r, fake) = check(Fake::red().with(|f| f.docs_only = true), false).await;
    assert_eq!(r.verdict, None);
    assert!(r.notice.is_none() && !fake.called("run"));
}

#[tokio::test]
async fn red_run_posts_the_fix_prompt_with_rules_for_the_owner() {
    let (r, _) = check(
        Fake::red().with(|f| f.rules = "RULE: keep it".into()),
        false,
    )
    .await;
    assert_eq!(r.verdict, Some(false));
    let Some(Notice::Red { headline, prompt }) = r.notice else {
        panic!("expected a red notice: {:?}", r.notice);
    };
    assert_eq!(
        headline,
        format!("⚠️ เทสต์ไม่ผ่าน{}", verify_gate::owner_suffix())
    );
    assert!(prompt.contains("Fix round 1 of 1") && prompt.contains("assert 1 == 2"));
    assert!(prompt.ends_with("\n\nRULE: keep it"), "{prompt}");
}

#[tokio::test]
async fn held_turn_marks_the_prompt_paused() {
    let (r, _) = check(Fake::red(), true).await;
    let Some(Notice::Red { headline, prompt }) = r.notice else {
        panic!("expected a red notice: {:?}", r.notice);
    };
    assert_eq!(
        headline,
        format!("⏸️ เทสต์ไม่ผ่าน{}", verify_gate::held_suffix())
    );
    assert!(headline.contains("backend รอคำตอบอยู่"));
    assert!(!prompt.ends_with("\n\n"), "no rules, no trailing gap");
}

#[tokio::test]
async fn tree_moved_mid_run_drops_the_result() {
    let fake = Fake::red().with(|f| {
        f.outcome = Some(VerifyOutcome {
            ok: true,
            exit_code: Some(0),
            ..outcome("pytest -q", 0, "")
        });
        f.keys = Mutex::new(vec!["before".into(), "after".into()]);
    });
    let (r, fake) = check(fake, false).await;
    assert_eq!(r.verdict, None);
    assert!(r.notice.is_none() && !fake.called("remember_green"));
}

#[tokio::test]
async fn timeout_posts_the_inconclusive_note() {
    let fake = Fake::red().with(|f| {
        f.outcome = Some(VerifyOutcome {
            timed_out: true,
            exit_code: None,
            ..outcome("pytest -q", 0, "")
        })
    });
    let (r, _) = check(fake, false).await;
    assert_eq!(r.verdict, None);
    let Some(Notice::Inconclusive(note)) = r.notice else {
        panic!("expected a note: {:?}", r.notice);
    };
    assert!(note.contains("รันเทสต์ไม่จบ"), "{note}");
}

#[tokio::test]
async fn missing_binary_posts_the_machine_note() {
    let fake = Fake::red().with(|f| {
        f.outcome = Some(VerifyOutcome {
            env_error: true,
            ..outcome("pnpm test", 1, "'pnpm' is not recognized")
        })
    });
    let (r, _) = check(fake, false).await;
    assert_eq!(r.verdict, None);
    let Some(Notice::Inconclusive(note)) = r.notice else {
        panic!("expected a note: {:?}", r.notice);
    };
    assert!(note.contains("ไม่ใช่บั๊กโค้ด"), "{note}");
}

#[tokio::test]
async fn a_crashed_run_reads_as_unverified() {
    let (r, _) = check(Fake::red().with(|f| f.panic_in_run = true), false).await;
    assert_eq!(r.verdict, None);
    assert!(r.notice.is_none());
}

#[test]
fn not_verified_note_text() {
    assert!(verify_gate::not_verified_note().starts_with("⚪ ยังไม่ได้ verify"));
}
