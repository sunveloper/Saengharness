//! Live smoke for the git-bypass watchdog (docs/git-guard.md): the real checkout has the
//! guard hooks installed and pinned, and a scan armed from now finds nothing. Re-run after the
//! 2026-11-01 `--since` floor fix (`git_guard::MIN_SINCE`; S11.16).

use std::path::PathBuf;
use std::process::Command;

#[test]
#[ignore = "live: needs the real repo checkout with core.hooksPath=.githooks; run with --ignored"]
fn the_guard_is_armed_on_the_real_repo() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };

    // The clone obeys the hook rule: hooks on, all three git-guard hooks present.
    assert_eq!(git(&["config", "--get", "core.hooksPath"]), ".githooks");
    for hook in ["pre-commit", "post-commit", "post-rewrite"] {
        let body = std::fs::read_to_string(repo.join(".githooks").join(hook))
            .unwrap_or_else(|e| panic!(".githooks/{hook}: {e}"));
        assert!(
            body.contains("git-guard"),
            ".githooks/{hook} lost its git-guard part"
        );
    }

    // Armed from now: a scan with a fresh cursor judges only future commits — clean.
    let mut state = bot::git_guard::State::armed_from_now();
    let found = bot::git_guard::scan(&repo, &mut state).unwrap();
    assert!(found.is_empty(), "unexpected bypasses: {found:?}");
    println!("git_guard smoke: armed, scan clean");
}
