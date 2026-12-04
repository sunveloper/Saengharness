//! The git-bypass watchdog over real git repos (docs/git-guard.md): stamps, `--no-verify`
//! commits, a broken `core.hooksPath` and force pushes are each found once and not repeated.

use bot::git_guard::{State, scan};
use std::path::{Path, PathBuf};
use std::process::Command;

/// `git <args>` in `dir`, asserting success.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap_or_else(|e| panic!("git {:?}: {e}", args.join(" ")));
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

struct Repo {
    dir: PathBuf,
    state: State,
    /// Owns `dir`; removed when the repo drops (last field: `dir` holds no handle).
    _tmp: tempfile::TempDir,
}
impl Repo {
    /// A repo whose hooks mirror the shipped git-guard mechanism (docs/git-guard.md): the
    /// pre-commit pending marker, the post-commit verdict stamp, the post-rewrite stamp —
    /// but none of the repo's own checks (those gate the real repo, not a scratch one).
    fn with_hooks() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        git(&dir, &["init", "--initial-branch=main"]);
        git(&dir, &["config", "core.hooksPath", ".githooks"]);
        let hooks = dir.join(".githooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(
            hooks.join("pre-commit"),
            "#!/bin/sh\ntouch \"$(git rev-parse --git-common-dir)/git-guard-pending\"\nexit 0\n",
        )
        .unwrap();
        std::fs::write(
            hooks.join("post-commit"),
            concat!(
                "#!/bin/sh\n",
                "pending=\"$(git rev-parse --git-common-dir)/git-guard-pending\"\n",
                "if [ -f \"$pending\" ]; then flag=ok; else flag=no-verify; fi\n",
                "rm -f \"$pending\"\n",
                "printf '%s %s %s %s %s\\n' \"$(git rev-parse HEAD)\" \"$(git rev-parse --abbrev-ref HEAD)\"",
                " \"$(git log -1 --format=%ae)\" \"$(date +%s)\" \"$flag\"",
                " >>\"$(git rev-parse --git-common-dir)/git-guard.log\"\n",
                "exit 0\n"
            ),
        )
        .unwrap();
        std::fs::write(
            hooks.join("post-rewrite"),
            concat!(
                "#!/bin/sh\n",
                "log=\"$(git rev-parse --git-common-dir)/git-guard.log\"\n",
                "branch=\"$(git rev-parse --abbrev-ref HEAD)\"\n",
                "author=\"$(git log -1 --format=%ae)\"\n",
                "now=\"$(date +%s)\"\n",
                "while read -r sha _; do\n",
                "  [ -n \"$sha\" ] || continue\n",
                "  printf '%s %s %s %s rebase\\n' \"$sha\" \"$branch\" \"$author\" \"$now\" >>\"$log\"\n",
                "done\n",
                "exit 0\n"
            ),
        )
        .unwrap();
        Self {
            dir,
            state: State::default(),
            _tmp: tmp,
        }
    }

    fn commit(&self, file: &str, body: &str, extra: &[&str]) {
        std::fs::write(self.dir.join(file), body).unwrap();
        git(&self.dir, &["add", file]);
        let mut args = vec![
            "commit".to_owned(),
            "-m".to_owned(),
            body.to_owned(),
            "--no-gpg-sign".to_owned(),
        ];
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        git(&self.dir, &refs);
    }

    fn scan(&mut self) -> Vec<bot::git_guard::Bypass> {
        scan(&self.dir, &mut self.state).unwrap()
    }
}

#[test]
fn a_stamped_commit_passes_and_a_no_verify_commit_is_reported_once() {
    let mut repo = Repo::with_hooks();
    repo.commit("a.txt", "stamped", &[]);
    assert!(repo.scan().is_empty(), "the stamp covers the commit");

    // --no-verify skips pre-commit, so the pending marker is missing and post-commit stamps
    // `no-verify`: the scan names the commit and its author once.
    repo.commit("b.txt", "bypassed", &["--no-verify"]);
    let found = repo.scan();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "commit");
    assert!(found[0].detail.contains("bypassed"), "{found:?}");
    assert!(found[0].detail.contains("t@example.com"), "{found:?}");
    assert!(repo.scan().is_empty(), "reported once: {found:?}");
}

#[test]
fn a_broken_hooks_path_is_reported_per_value_until_fixed() {
    let mut repo = Repo::with_hooks();
    git(&repo.dir, &["config", "core.hooksPath", ""]);
    let found = repo.scan();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "hooks_path");
    // Same broken value: no repeat. A different one: reported again.
    assert!(repo.scan().is_empty());
    git(&repo.dir, &["config", "core.hooksPath", "nowhere"]);
    assert_eq!(repo.scan().len(), 1);
    // The pinned value resets the report, and a later break reports again.
    git(&repo.dir, &["config", "core.hooksPath", ".githooks"]);
    assert!(repo.scan().is_empty());
    git(&repo.dir, &["config", "core.hooksPath", "nowhere"]);
    assert_eq!(repo.scan().len(), 1);
}

/// The alert lines are Discord text: they follow the UI language (2026-10-31).
#[test]
fn the_alert_lines_follow_the_ui_language() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let mut repo = Repo::with_hooks();
    git(&repo.dir, &["config", "core.hooksPath", "nowhere"]);
    repo.commit("b.txt", "bypassed", &["--no-verify"]);
    let found = repo.scan();
    assert_eq!(found.len(), 2, "{found:?}");
    for b in &found {
        assert!(
            !b.detail
                .chars()
                .any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)),
            "{found:?}"
        );
    }
    assert!(found[0].detail.contains("every hook is off"), "{found:?}");
}

#[test]
fn a_force_push_is_reported_once() {
    let mut repo = Repo::with_hooks();
    let origin_tmp = tempfile::tempdir().unwrap();
    let origin = origin_tmp.path().to_path_buf();
    git(&origin, &["init", "--bare", "--initial-branch=main"]);
    git(
        &repo.dir,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    repo.commit("a.txt", "one", &[]);
    repo.commit("two.txt", "two", &[]);
    git(&repo.dir, &["push", "-q", "origin", "main"]);
    assert!(
        repo.scan().is_empty(),
        "first sighting only records the head"
    );

    // Rewrite the branch and force it: HEAD~1 drops `two`, so the remote tip no longer has
    // the old head as an ancestor — a real history rewrite, not a fast-forward.
    git(&repo.dir, &["reset", "--hard", "HEAD~1"]);
    repo.commit("c.txt", "rewritten", &[]);
    git(&repo.dir, &["push", "--force", "-q", "origin", "main"]);
    let found = repo.scan();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "force_push");
    assert!(found[0].detail.contains("origin/main"), "{found:?}");
    assert!(repo.scan().is_empty(), "reported once: {found:?}");
}

#[test]
fn the_persisted_state_survives_a_new_scanner() {
    let dir_tmp = tempfile::tempdir().unwrap();
    let dir = dir_tmp.path().to_path_buf();
    git(&dir, &["init", "--initial-branch=main"]);
    git(&dir, &["config", "user.name", "t"]);
    git(&dir, &["config", "user.email", "t@example.com"]);
    // hooksPath pinned so the only bypass is the stamp-less commit.
    git(&dir, &["config", "core.hooksPath", ".githooks"]);
    std::fs::create_dir_all(dir.join(".githooks")).unwrap();
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-m", "no hooks at all", "--no-gpg-sign"]);

    // Two scanners over one state file: the bypass reports once across both.
    let state_path = dir.join("state.json");
    let load = || -> State {
        std::fs::read(&state_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    };
    let save = |s: &State| {
        std::fs::write(&state_path, serde_json::to_vec(s).unwrap()).unwrap();
    };
    let mut state = load();
    let found = scan(&dir, &mut state).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    save(&state);
    let mut state = load();
    assert!(scan(&dir, &mut state).unwrap().is_empty());
}

#[test]
fn a_first_run_arms_at_now_instead_of_reporting_history() {
    // A repo full of stamp-less commits from before the guard was installed.
    let dir_tmp = tempfile::tempdir().unwrap();
    let dir = dir_tmp.path().to_path_buf();
    git(&dir, &["init", "--initial-branch=main"]);
    git(&dir, &["config", "core.hooksPath", ".githooks"]);
    std::fs::create_dir_all(dir.join(".githooks")).unwrap();
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    git(&dir, &["add", "."]);
    // An hour old: past the scan's 10-minute overlap, so only the cursor can report it.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let old = format!("@{} +0000", now - 3600);
    let out = Command::new("git")
        .args(["commit", "-m", "pre-guard history", "--no-gpg-sign"])
        .current_dir(&dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_DATE", &old)
        .env("GIT_AUTHOR_DATE", &old)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    // No state file yet, then a corrupt one: both start the cursor at now.
    for state in [None, Some("{not json")] {
        let data_tmp = tempfile::tempdir().unwrap();
        let data = data_tmp.path().to_path_buf();
        if let Some(body) = state {
            std::fs::write(data.join("git-guard-state.json"), body).unwrap();
        }
        let runs = bot::loop_runs::LoopRuns::new(
            common::store::open(&data.join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        );
        let settings = bot::git_guard::Settings {
            repo: dir.to_string_lossy().into_owned(),
            interval_s: 60,
        };
        let guard = bot::git_guard::GitGuard::new(settings, &data, runs);
        assert_eq!(guard.scan_once(), None, "state {state:?}");
    }
}

#[test]
fn the_alert_carries_an_english_prompt_for_the_agent() {
    let repo = Repo::with_hooks();
    repo.commit("a.txt", "skipped checks", &["--no-verify"]);
    git(&repo.dir, &["config", "core.hooksPath", "off"]);
    let data_tmp = tempfile::tempdir().unwrap();
    let data = data_tmp.path().to_path_buf();
    let runs = bot::loop_runs::LoopRuns::new(
        common::store::open(&data.join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let settings = bot::git_guard::Settings {
        repo: repo.dir.to_string_lossy().into_owned(),
        interval_s: 60,
    };
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let alert = bot::git_guard::GitGuard::new(settings, &data, runs)
        .scan_once()
        .expect("alert");
    let (head, prompt) = alert.split_once("```text\n").expect("prompt block");
    assert!(head.starts_with("🚨 git bypass: 2 รายการ"), "{alert}");
    assert!(head.contains("คัดลอก prompt นี้ส่งให้ AI agent:"), "{alert}");
    let prompt = prompt.strip_suffix("\n```").expect("closed block");
    assert!(prompt.is_ascii(), "English only: {prompt}");
    assert!(prompt.contains("found 2 bypass(es)"), "{prompt}");
    assert!(
        prompt.contains("\"skipped checks\" (t@example.com) skipped the pre-commit checks"),
        "{prompt}"
    );
    assert!(prompt.contains("`core.hooksPath` is \"off\""), "{prompt}");
    assert!(
        prompt.contains("Never commit with `--no-verify`"),
        "{prompt}"
    );
    assert!(
        prompt.contains("git config core.hooksPath .githooks"),
        "{prompt}"
    );
    assert!(
        !prompt.contains("force-push,"),
        "no rule for a kind not found: {prompt}"
    );
}

#[test]
fn the_prompt_names_each_rule_once() {
    use bot::git_guard::{Bypass, agent_prompt};
    let b = |kind, en: &str| Bypass {
        kind,
        detail: String::new(),
        en: en.into(),
    };
    let p = agent_prompt(
        &[
            b("commit", "c1"),
            b("unstamped", "c2"),
            b("force_push", "f1"),
        ],
        "R",
    );
    assert_eq!(p.matches("Never commit with").count(), 1, "{p}");
    assert!(p.contains("- c1\n- c2\n- f1"), "{p}");
    assert!(p.contains("--force-with-lease"), "{p}");
    assert!(p.contains("in `R`"), "{p}");
}

#[test]
fn scan_of_a_non_repo_fails_loudly() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::default();
    assert!(scan(dir.path(), &mut state).is_err());
}

/// 2026-11-01: `--since=@1` (the old floor for a default cursor) is no epoch to git (it needs
/// 9+ digits) and found no commit at all. A stamp-less commit at a fixed time must be seen.
#[test]
fn a_default_cursor_sees_a_backdated_commit() {
    let dir_tmp = tempfile::tempdir().unwrap();
    let dir = dir_tmp.path().to_path_buf();
    git(&dir, &["init", "--initial-branch=main"]);
    git(&dir, &["config", "core.hooksPath", ".githooks"]);
    std::fs::create_dir_all(dir.join(".githooks")).unwrap();
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    git(&dir, &["add", "."]);
    let out = Command::new("git")
        .args(["commit", "-m", "backdated", "--no-gpg-sign"])
        .current_dir(&dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_DATE", "@1700000000 +0000")
        .env("GIT_AUTHOR_DATE", "@1700000000 +0000")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let found = scan(&dir, &mut State::default()).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "unstamped");
}
