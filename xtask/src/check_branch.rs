//! `cargo xtask check-branch` / `cargo xtask check-push`: owner branch rule (2026-10-26).
//! Usage: cargo xtask check-branch (run by `.githooks/pre-commit`)
//!        cargo xtask check-push   (run by `.githooks/pre-push`, push lines on stdin)
//! (docs/dev-scripts.md#check-branch). Work branches are named `YYYY-MM-DD-HHMMSS`; `main` takes
//! no direct commit: only a merge commit (`git merge --no-ff <branch>`); a work branch push must
//! contain `origin/main` (fetched first; else rebase + `--force-with-lease`). Env
//! `SAENGHARNESS_WORKSPACE=in_place` or `SAENGHARNESS_HOOK_IN_PLACE=1` (the harness shell's
//! hook-only marker) (an in-place thread) allows direct commits on `main` and
//! their push. Checks the git repo of
//! the cwd, so the hook smoke can run it on a temp repo.

use crate::util;
use std::io::Read;
use std::path::Path;

const MAIN: &str = "main";
const FORMAT_HINT: &str = "branch name must be YYYY-MM-DD-HHMMSS (e.g. 2026-10-26-105737)";

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a:?}"));
    }
    let cwd = Path::new(".");
    // silent-ok: symbolic-ref fails on a detached HEAD, which commit_verdict rejects
    let branch = util::git(cwd, &["symbolic-ref", "--short", "-q", "HEAD"]).ok();
    let merging = util::git(cwd, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok();
    match commit_verdict(branch.as_deref().map(str::trim), merging, in_place()) {
        Ok(ok) => {
            println!("check-branch ok: {ok}");
            Ok(0)
        }
        Err(reason) => {
            println!("check-branch: {reason} (docs/dev-scripts.md#check-branch)");
            Ok(1)
        }
    }
}

pub fn run_push(_root: &Path, args: &[String]) -> Result<i32, String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a:?}"));
    }
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| format!("cannot read push lines from stdin: {e}"))?;
    let failures = push_verdicts(Path::new("."), &input, in_place())?;
    for line in &failures {
        println!("{line}");
    }
    if !failures.is_empty() {
        return Ok(1);
    }
    println!("check-push ok");
    Ok(0)
}

/// In-place thread (docs/designs/thread-settings.md P7 rev 5): the harness turn's shell, and so
/// every hook it runs, gets `SAENGHARNESS_HOOK_IN_PLACE=1` (the harness scrubs
/// `SAENGHARNESS_WORKSPACE` from shell children); non-harness backends still pass
/// `SAENGHARNESS_WORKSPACE=in_place`.
/// ponytail: the env is a convention, not a secret; the harness push card is the hard gate.
fn in_place() -> bool {
    // config-ok: per-turn signals the bot sets for a harness turn, not settings
    in_place_from(
        std::env::var("SAENGHARNESS_WORKSPACE").ok().as_deref(), // config-ok: per-turn harness signal, not a setting
        std::env::var("SAENGHARNESS_HOOK_IN_PLACE").ok().as_deref(), // config-ok: per-turn harness signal, not a setting
    )
}

fn in_place_from(workspace: Option<&str>, hook_marker: Option<&str>) -> bool {
    workspace == Some("in_place") || hook_marker == Some("1")
}

/// The per-line push verdicts of [`run_push`]: one failure line per rejected ref update.
/// `in_place` lets direct commits onto `main` through (deleting it stays refused).
fn push_verdicts(cwd: &Path, input: &str, in_place: bool) -> Result<Vec<String>, String> {
    let mut failures = Vec::new();
    for line in input.lines().filter(|l| !l.trim().is_empty()) {
        let Some(push) = parse_push_line(line) else {
            return Err(format!("unparsable push line {line:?}"));
        };
        let reason = match push.remote_ref.strip_prefix("refs/heads/") {
            Some(MAIN) if is_zero(push.local_oid) => {
                Some("deleting main is not allowed".to_owned())
            }
            Some(MAIN) if in_place => None,
            Some(MAIN) => {
                let range = if is_zero(push.remote_oid) {
                    vec![push.local_oid, "--not", "--remotes"]
                } else {
                    vec![push.local_oid, "--not", push.remote_oid]
                };
                let mut args = vec!["rev-list", "--first-parent", "--parents"];
                args.extend(range);
                let direct = non_merges(&util::git(cwd, &args)?);
                (!direct.is_empty()).then(|| {
                    format!(
                        "main takes only merge commits (git merge --no-ff <branch>); direct commit(s): {}",
                        direct.join(", ")
                    )
                })
            }
            Some(_) if is_zero(push.local_oid) => None,
            Some(name) if !branch_ok(name) => Some(format!("{name}: {FORMAT_HINT}")),
            Some(name) => behind_main(cwd, name, push.local_oid),
            None => None,
        };
        if let Some(reason) = reason {
            failures.push(format!(
                "check-push: {} rejected: {reason} (docs/dev-scripts.md#check-branch)",
                push.remote_ref
            ));
        }
    }
    Ok(failures)
}

/// Rejects a work branch push that lacks `origin/main` (fetched first; offline: the local copy).
fn behind_main(cwd: &Path, name: &str, oid: &str) -> Option<String> {
    if let Err(err) = util::git(cwd, &["fetch", "-q", "origin", "main"]) {
        println!("check-push: WARN {err}; checking against the local origin/main");
    }
    let main = "refs/remotes/origin/main";
    // silent-ok: no origin/main yet (fresh remote) = nothing to be behind
    util::git(cwd, &["rev-parse", "-q", "--verify", main]).ok()?;
    // silent-ok: exit 1 = not an ancestor, which is the verdict itself
    util::git(cwd, &["merge-base", "--is-ancestor", main, oid]).is_err().then(|| {
        format!(
            "{name} is behind origin/main: git fetch origin && git rebase origin/main, then git push --force-with-lease"
        )
    })
}

/// `YYYY-MM-DD-HHMMSS` with in-range month, day, hour, minute and second.
pub fn branch_ok(name: &str) -> bool {
    let b = name.as_bytes();
    if b.len() != 17 || [4, 7, 10].iter().any(|&i| b[i] != b'-') {
        return false;
    }
    let num = |from: usize, to: usize| -> Option<u32> {
        let s = &name[from..to];
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    let fields = [
        num(0, 4),
        num(5, 7),
        num(8, 10),
        num(11, 13),
        num(13, 15),
        num(15, 17),
    ];
    let [Some(_), Some(mo), Some(d), Some(h), Some(mi), Some(s)] = fields else {
        return false;
    };
    (1..=12).contains(&mo) && (1..=31).contains(&d) && h < 24 && mi < 60 && s < 60
}

/// Ok(summary) or Err(reason) for a commit on `branch` (None = detached HEAD); `in_place`
/// allows a direct commit on `main`.
fn commit_verdict(branch: Option<&str>, merging: bool, in_place: bool) -> Result<String, String> {
    match branch {
        None => Err("detached HEAD; commit on a YYYY-MM-DD-HHMMSS branch".to_owned()),
        Some(MAIN) if merging => Ok("merge commit on main".to_owned()),
        Some(MAIN) if in_place => Ok("in-place commit on main".to_owned()),
        Some(MAIN) => Err("direct commit on main is not allowed; commit on a YYYY-MM-DD-HHMMSS branch, then merge it into main".to_owned()),
        Some(name) if branch_ok(name) => Ok(format!("branch {name}")),
        Some(name) => Err(format!("{name}: {FORMAT_HINT}")),
    }
}

struct Push<'a> {
    local_oid: &'a str,
    remote_ref: &'a str,
    remote_oid: &'a str,
}

/// pre-push stdin line: `<local ref> <local oid> <remote ref> <remote oid>`.
fn parse_push_line(line: &str) -> Option<Push<'_>> {
    let mut parts = line.split_whitespace();
    let (_, local_oid, remote_ref, remote_oid) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    Some(Push {
        local_oid,
        remote_ref,
        remote_oid,
    })
}

fn is_zero(oid: &str) -> bool {
    oid.bytes().all(|c| c == b'0')
}

/// Short ids of commits with one parent (or none) in `rev-list --parents` output.
fn non_merges(rev_list: &str) -> Vec<String> {
    rev_list
        .lines()
        .filter_map(|l| {
            let ids: Vec<&str> = l.split_whitespace().collect();
            (!ids.is_empty() && ids.len() < 3).then(|| ids[0].chars().take(7).collect())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_place_from_workspace_or_hook_marker() {
        assert!(in_place_from(Some("in_place"), None));
        assert!(in_place_from(None, Some("1")));
        assert!(!in_place_from(None, None));
        assert!(!in_place_from(Some("worktree"), Some("0")));
    }

    #[test]
    fn branch_name_is_a_timestamp() {
        assert!(branch_ok("2026-10-26-105737"));
        assert!(branch_ok("2026-01-01-000000"));
        for bad in [
            "main",
            "feature-x",
            "2026-10-26",
            "2026-10-26-10573",
            "2026-10-26-1057377",
            "2026_10_26_105737",
            "2026-13-26-105737",
            "2026-10-00-105737",
            "2026-10-26-245737",
            "2026-10-26-106037",
            "2026-10-26-105760",
            "2026-1a-26-105737",
            "2026-10-26-+05737",
        ] {
            assert!(!branch_ok(bad), "{bad} passed");
        }
    }

    #[test]
    fn main_takes_only_a_merge_commit() {
        assert!(commit_verdict(Some("main"), true, false).is_ok());
        let err = commit_verdict(Some("main"), false, false).unwrap_err();
        assert!(
            err.starts_with("direct commit on main is not allowed"),
            "{err}"
        );
        assert!(commit_verdict(Some("2026-10-26-105737"), false, false).is_ok());
        assert!(commit_verdict(Some("2026-10-26-105737"), true, false).is_ok());
        let err = commit_verdict(Some("fix-x"), false, false).unwrap_err();
        assert!(err.starts_with("fix-x: branch name must be"), "{err}");
        assert!(
            commit_verdict(None, false, false)
                .unwrap_err()
                .starts_with("detached HEAD")
        );
    }

    #[test]
    fn in_place_commits_directly_on_main() {
        assert_eq!(
            commit_verdict(Some("main"), false, true).unwrap(),
            "in-place commit on main"
        );
        assert_eq!(
            commit_verdict(Some("main"), true, true).unwrap(),
            "merge commit on main"
        );
        // Only main gains the exception: the rest of the rule is unchanged.
        assert!(commit_verdict(Some("fix-x"), false, true).is_err());
        assert!(commit_verdict(None, false, true).is_err());
    }

    #[test]
    fn push_line_parses_four_fields() {
        let p = parse_push_line("refs/heads/a 1111 refs/heads/main 0000").unwrap();
        assert_eq!(
            (p.local_oid, p.remote_ref, p.remote_oid),
            ("1111", "refs/heads/main", "0000")
        );
        assert!(parse_push_line("refs/heads/a 1111 refs/heads/main").is_none());
        assert!(is_zero("0000000000000000000000000000000000000000"));
        assert!(!is_zero("0000000000000000000000000000000000000001"));
    }

    #[test]
    fn non_merges_lists_single_parent_commits() {
        let out = "aaaaaaaaa p1 p2\nbbbbbbbbb p1\nccccccccc\n";
        assert_eq!(non_merges(out), ["bbbbbbb", "ccccccc"]);
        assert!(non_merges("aaaaaaaaa p1 p2\n").is_empty());
        assert!(non_merges("").is_empty());
    }

    /// A temp repo: `main` with c1, work branch at c2, a merge commit m1 on main and an
    /// unrelated orphan commit; returns (root, c1, c2, m1, orphan).
    fn push_repo() -> (std::path::PathBuf, String, String, String, String) {
        let root = std::env::temp_dir().join(format!("xtask-push-verdicts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert!(util::git(&root, &["init", "-q", "-b", "main"]).is_ok());
        assert!(util::git(&root, &["config", "user.name", "t"]).is_ok());
        assert!(util::git(&root, &["config", "user.email", "t@t.invalid"]).is_ok());
        std::fs::write(root.join("a.txt"), "a").unwrap();
        assert!(util::git(&root, &["add", "."]).is_ok());
        assert!(util::git(&root, &["commit", "-q", "-m", "c1"]).is_ok());
        let c1 = util::git(&root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        assert!(util::git(&root, &["checkout", "-q", "-b", "2026-10-26-105737"]).is_ok());
        std::fs::write(root.join("b.txt"), "b").unwrap();
        assert!(util::git(&root, &["add", "."]).is_ok());
        assert!(util::git(&root, &["commit", "-q", "-m", "c2"]).is_ok());
        let c2 = util::git(&root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        assert!(util::git(&root, &["checkout", "-q", "main"]).is_ok());
        assert!(
            util::git(
                &root,
                &[
                    "merge",
                    "-q",
                    "--no-ff",
                    "-m",
                    "merge work",
                    "2026-10-26-105737"
                ]
            )
            .is_ok()
        );
        let m1 = util::git(&root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        assert!(util::git(&root, &["checkout", "-q", "--orphan", "aside"]).is_ok());
        std::fs::write(root.join("o.txt"), "o").unwrap();
        assert!(util::git(&root, &["add", "."]).is_ok());
        assert!(util::git(&root, &["commit", "-q", "-m", "orphan"]).is_ok());
        let orphan = util::git(&root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        (root, c1, c2, m1, orphan)
    }

    #[test]
    fn push_verdicts_reject_main_abuse_and_stale_branches() {
        let (root, c1, c2, m1, orphan) = push_repo();
        let zero = "0".repeat(40);
        let work = "refs/heads/2026-10-26-105737";
        // A work branch holding origin/main pushes clean; an unparsable line is a setup error.
        util::git(&root, &["update-ref", "refs/remotes/origin/main", &c1]).unwrap();
        let ok = format!("{work} {c2} {work} {zero}\n");
        assert!(push_verdicts(&root, &ok, false).unwrap().is_empty());
        assert!(push_verdicts(&root, "short line\n", false).is_err());
        // A non-heads ref and a work branch delete are not our business.
        let tag = format!("refs/tags/v1 {c2} refs/tags/v1 {zero}\n");
        assert!(push_verdicts(&root, &tag, false).unwrap().is_empty());
        let del = format!("{work} {zero} {work} {c2}\n");
        assert!(push_verdicts(&root, &del, false).unwrap().is_empty());
        // A badly named branch is rejected; deleting main too.
        let named = format!("refs/heads/feature {c2} refs/heads/feature {zero}\n");
        assert!(
            push_verdicts(&root, &named, false).unwrap()[0]
                .contains("feature: branch name must be"),
            "{named}"
        );
        let del_main = format!("refs/heads/main {zero} refs/heads/main {c1}\n");
        assert_eq!(
            push_verdicts(&root, &del_main, false).unwrap(),
            [
                "check-push: refs/heads/main rejected: deleting main is not allowed (docs/dev-scripts.md#check-branch)"
            ]
        );
        // A direct commit on main is rejected; the merge commit of it is not.
        let direct = format!("refs/heads/main {c2} refs/heads/main {c1}\n");
        let fails = push_verdicts(&root, &direct, false).unwrap();
        assert_eq!(fails.len(), 1);
        assert!(
            fails[0].contains("main takes only merge commits"),
            "{}",
            fails[0]
        );
        assert!(
            fails[0].contains(&c2[..7]),
            "the direct commit id is shown: {}",
            fails[0]
        );
        let merged = format!("refs/heads/main {m1} refs/heads/main {c1}\n");
        assert!(push_verdicts(&root, &merged, false).unwrap().is_empty());
        // A work branch without origin/main (an unrelated remote head) is behind: rebase first.
        util::git(&root, &["update-ref", "refs/remotes/origin/main", &orphan]).unwrap();
        let fails = push_verdicts(&root, &ok, false).unwrap();
        assert_eq!(fails.len(), 1);
        assert!(fails[0].contains("is behind origin/main"), "{}", fails[0]);
        // In place: direct commits on main push; deleting main and a stale branch stay refused.
        assert!(push_verdicts(&root, &direct, true).unwrap().is_empty());
        assert_eq!(push_verdicts(&root, &del_main, true).unwrap().len(), 1);
        assert_eq!(push_verdicts(&root, &ok, true).unwrap().len(), 1);
        std::fs::remove_dir_all(&root).ok();
    }
}
