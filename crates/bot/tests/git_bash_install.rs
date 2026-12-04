//! Git Bash auto-install at boot (design `docs/designs/orchestrator-open-shell.md` D5, W3): Git for
//! Windows is installed headless with winget only on Windows, with `[anvil] auto_install_git_bash`
//! on, Git Bash unresolved and no owner-chosen bash. The runner is not run here (no winget in tests).

use bot::git_bash_install::{should_install, winget_args};

/// Every cause must hold; each false input blocks the install on its own.
#[test]
fn install_only_when_windows_the_switch_is_on_git_bash_is_missing_and_no_bash_is_chosen() {
    assert!(should_install(true, true, false, false));
    assert!(!should_install(false, true, false, false), "not Windows");
    assert!(
        !should_install(true, false, false, false),
        "[anvil] auto_install_git_bash = false"
    );
    assert!(!should_install(true, true, true, false), "Git Bash found");
    assert!(
        !should_install(true, true, false, true),
        "SAENGHARNESS_GIT_BASH_PATH set = the owner chose a bash"
    );
}

#[test]
fn the_winget_arguments_are_the_headless_git_for_windows_install() {
    assert_eq!(
        winget_args(),
        [
            "install",
            "-e",
            "--id",
            "Git.Git",
            "--silent",
            "--accept-package-agreements",
            "--accept-source-agreements",
            "--disable-interactivity",
        ]
    );
}
