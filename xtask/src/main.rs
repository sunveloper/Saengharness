//! Dev tasks: `cargo xtask <task> [options]`; docs/dev-scripts.md documents each task.
//! Exit codes: 0 pass, 1 rule failure (one stdout line per failure), 2 usage or setup error.

mod changes;
mod check_author;
mod check_branch;
mod check_config;
mod check_fmt;
mod check_lang;
mod check_runtime;
mod check_silent;
mod check_smoke;
mod check_tests;
mod check_tests_pass;
mod checks_doc;
mod clippy_new;
mod config_set;
mod cov_limits;
mod craft_build;
mod disk;
mod gate;
mod install;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod install_linux;
mod merge;
mod smoke;
mod soak;
mod test_bot;
mod test_task;
mod util;
mod worktree;

use std::path::Path;

type Task = fn(&Path, &[String]) -> Result<i32, String>;

const TASKS: &str = "test, test-bot, changes, clippy-new, gate, check-runtime, check-branch, check-push, check-fmt, check-config, check-lang, check-silent, check-smoke, check-tests, check-tests-pass, config-set, craft-build, disk, install, merge, smoke, soak, worktree";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(dispatch(&args));
}

/// Runs `args[0]` with the rest; the exit code (2 = unknown task or a task's `Err`).
fn dispatch(args: &[String]) -> i32 {
    let (task, rest) = match args.split_first() {
        Some((task, rest)) => (task.as_str(), rest),
        None => ("", &[][..]),
    };
    let Some(run) = task_for(task) else {
        eprintln!("xtask: unknown task {task:?}; tasks: {TASKS}");
        return 2;
    };
    run(&util::repo_root(), rest).unwrap_or_else(|e| {
        eprintln!("xtask {task}: {e}");
        2
    })
}

/// The task named `task`, `None` = unknown.
fn task_for(task: &str) -> Option<Task> {
    let run: Task = match task {
        "test" => test_task::run,
        "test-bot" => test_bot::run,
        "changes" => changes::run,
        "clippy-new" => clippy_new::run,
        "gate" => gate::run,
        "check-runtime" => check_runtime::run,
        "check-branch" => check_branch::run,
        "check-author" => check_author::run,
        "check-push" => check_branch::run_push,
        "check-fmt" => check_fmt::run,
        "check-config" => check_config::run,
        "check-lang" => check_lang::run,
        "check-silent" => check_silent::run,
        "check-smoke" => check_smoke::run,
        "check-tests" => check_tests::run,
        "check-tests-pass" => check_tests_pass::run,
        "config-set" => config_set::run,
        "craft-build" => craft_build::run,
        "disk" => disk::run,
        "install" => install::run,
        "merge" => merge::run,
        "smoke" => smoke::run,
        "soak" => soak::run,
        "worktree" => worktree::run,
        _ => return None,
    };
    Some(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_task_resolves_and_an_unknown_one_does_not() {
        for task in TASKS.split(", ") {
            assert!(task_for(task).is_some(), "{task} listed but not wired");
        }
        assert!(task_for("check-fmt").is_some());
        assert!(task_for("check-author").is_some(), "wired though unlisted");
        assert!(task_for("nope").is_none());
        assert!(task_for("").is_none());
    }

    #[test]
    fn dispatch_exits_2_on_an_unknown_task_or_a_task_error() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(dispatch(&args(&[])), 2);
        assert_eq!(dispatch(&args(&["nope"])), 2);
        assert_eq!(
            dispatch(&args(&["check-fmt", "--bogus"])),
            2,
            "a task's Err"
        );
    }
}
