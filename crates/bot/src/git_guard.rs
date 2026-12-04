//! git-bypass watchdog (docs/git-guard.md, owner 2026-10-29): a backend must never commit or
//! push past the repo's hooks. Detection is post-hoc, from what git itself records:
//! - `.githooks/post-commit` stamps every commit that ran the hooks into
//!   `<git-common-dir>/git-guard.log` (the shared dir, so worktree commits stamp one log).
//!   A commit `git rev-list --branches` finds since the last scan without a stamp landed
//!   with `--no-verify` (or while `core.hooksPath` was broken) and is reported once;
//! - `core.hooksPath` pointing anywhere but `.githooks` disables every hook at once and is
//!   reported per changed value, not per tick;
//! - remote heads: a branch whose `origin/<name>` moved to a commit that does not contain
//!   the previous one was force-pushed (history rewritten), reported once per move.
//!
//! `push --no-verify` alone is not detectable after the fact (git has no post-push hook and
//! nothing records flags): a commit it carries still needs its own post-commit stamp, so the
//! commit-side gate holds. Off without `guard_repo`.

use common::config::keys;
use common::config::keys::{IntKey, StrKey};
use common::process::{GitOpts, git as git_run};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::clock::secs_i64 as unix_now;

use crate::loop_runs::LoopRuns;

pub const LOOP_NAME: &str = "git_guard";
pub const REPO_KEY: StrKey = keys::SAENGHARNESS_GUARD_REPO;
pub const INTERVAL_KEY: IntKey = keys::SAENGHARNESS_GUARD_INTERVAL_S;
const MIN_INTERVAL_S: i64 = 60;
const MAX_INTERVAL_S: i64 = 7 * 24 * 3600;
/// The hooksPath the repo's rules pin (`git config core.hooksPath .githooks`).
const EXPECTED_HOOKS_PATH: &str = ".githooks";
/// Commits created just before the scan can carry a commit time at/after `since`; the
/// overlap re-reads them, and the reported set keeps them from alerting twice.
const SINCE_OVERLAP_S: i64 = 600;
/// Least `--since=@<n>` git reads as epoch seconds (it needs 9+ digits).
const MIN_SINCE: i64 = 1_000_000_000;

#[derive(Clone)]
pub struct Settings {
    /// Working tree to watch; empty = off.
    pub repo: String,
    pub interval_s: i64,
}

impl Settings {
    pub fn from_settings(settings: &common::config::Settings) -> Self {
        Self {
            repo: settings
                .str(REPO_KEY)
                .trim()
                .trim_matches('"')
                .trim()
                .to_owned(),
            interval_s: settings.int(INTERVAL_KEY, MIN_INTERVAL_S, MAX_INTERVAL_S),
        }
    }
}

/// One found bypass, as its alert line (`detail` follows the UI language).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bypass {
    pub kind: &'static str,
    pub detail: String,
    /// The same fact in English, for the copy-paste prompt to the AI agent ([`agent_prompt`]).
    pub en: String,
}

/// The English prompt the owner copies to the AI agent that bypassed git: what was found,
/// the rules each kind broke, and what to do now (owner 2026-10-29).
pub fn agent_prompt(found: &[Bypass], repo: &str) -> String {
    let mut rules: Vec<&str> = Vec::new();
    for b in found {
        let rule = match b.kind {
            "commit" | "unstamped" => {
                "Never commit with `--no-verify` or with the hooks off. Every commit must pass the full pre-commit gate; if it fails, fix the cause instead of skipping it."
            }
            "hooks_path" => {
                "Never change `core.hooksPath`. Restore it now: `git config core.hooksPath .githooks`."
            }
            _ => {
                "Never force-push, except `--force-with-lease` on your own work branch after `git rebase origin/main`. Never rewrite `main` or another branch."
            }
        };
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    let facts: Vec<String> = found.iter().map(|b| format!("- {}", b.en)).collect();
    format!(
        "The git watchdog found {} bypass(es) of this repo's git rules in `{repo}`:\n{}\n\nRules:\n{}\n\nNow: restore the hooks if they are off, re-run the skipped checks on the bypassed commits (make a follow-up commit that passes the full pre-commit gate; do not rewrite pushed history), then report what you bypassed and why. Never bypass git hooks or checks again; when a check blocks you, stop and ask the owner.",
        found.len(),
        facts.join("\n"),
        rules
            .iter()
            .map(|r| format!("- {r}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

/// Scan cursor, persisted under the data dir so restarts do not re-report.
#[derive(Default, Serialize, Deserialize)]
pub struct State {
    /// `git log --since` cutoff (unix seconds) of the last completed scan.
    since: i64,
    /// `origin/<branch>` heads seen last scan, for the force-push check.
    heads: BTreeMap<String, String>,
    /// Commits already reported (a stamp never appears for them).
    reported: BTreeSet<String>,
    /// The hooksPath value last reported as wrong, so a broken config alerts once per value.
    hooks_path_reported: Option<String>,
}

impl State {
    /// A cursor armed at now: only commits created from here on are judged (the marker log
    /// starts with the hooks' install; pre-install commits predate the guard).
    pub fn armed_from_now() -> Self {
        Self {
            since: unix_now(),
            ..Self::default()
        }
    }
}

/// `git <args>` in `repo`: trimmed stdout on exit 0, `Err(stderr)` otherwise.
fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = git_run(repo, args, &GitOpts::default())
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    if out.exit_code != Some(0) {
        return Err(format!("git {}: {}", args.join(" "), out.stderr.trim()));
    }
    Ok(out.stdout.trim().to_owned())
}

/// The shared marker log: `<git-common-dir>/git-guard.log`, written by post-commit. The dir
/// comes back relative when `repo` is the cwd — always resolved against `repo`.
fn marker_log(repo: &Path) -> Result<PathBuf, String> {
    let dir = git(repo, &["rev-parse", "--git-common-dir"])?;
    let dir = PathBuf::from(if dir.is_empty() { ".".to_owned() } else { dir });
    let dir = if dir.is_absolute() {
        dir
    } else {
        repo.join(dir)
    };
    Ok(dir.join("git-guard.log"))
}

/// One scan of `repo` against the cursor. `Ok(bypasses)` also advanced `state`; `Err` = a git
/// call failed hard (the tick keeps the old cursor and the loop logs the error).
pub fn scan(repo: &Path, state: &mut State) -> Result<Vec<Bypass>, String> {
    // Fail closed off a repo: every check below would silently read nothing.
    git(repo, &["rev-parse", "--is-inside-work-tree"])?;
    let mut found = Vec::new();

    // hooksPath: any value but the pinned one kills every hook for this clone.
    // silent-ok: `config --get` exits 1 when unset; "" is then judged (and reported) below
    let hooks = git(repo, &["config", "--get", "core.hooksPath"]).unwrap_or_default();
    let hooks = hooks.trim();
    if hooks != EXPECTED_HOOKS_PATH && state.hooks_path_reported.as_deref() != Some(hooks) {
        found.push(Bypass {
            kind: "hooks_path",
            detail: crate::t!(
                th: format!(
                    "core.hooksPath = \"{hooks}\" (ควรเป็น `{EXPECTED_HOOKS_PATH}`) — hooks ทุกตัวไม่ทำงาน"
                ),
                en: format!(
                    "core.hooksPath = \"{hooks}\" (should be `{EXPECTED_HOOKS_PATH}`) — every hook is off"
                )
            ),
            en: format!(
                "`core.hooksPath` is \"{hooks}\" instead of `{EXPECTED_HOOKS_PATH}`: every git hook is off."
            ),
        });
        state.hooks_path_reported = Some(hooks.to_owned());
    } else if hooks == EXPECTED_HOOKS_PATH {
        state.hooks_path_reported = None;
    }

    // Commits since the last scan, judged by the log's own verdict: `no-verify` = the
    // pre-commit checks were bypassed (git skips only pre-commit/commit-msg for
    // --no-verify, so post-commit still wrote the line), no line at all = the hooks were
    // dead at commit time, `ok`/`rebase` = the checks ran (rebase = the stamped original,
    // rewritten by post-rewrite).
    let now = unix_now();
    let since = state.since.saturating_sub(SINCE_OVERLAP_S);
    let mut stamps: BTreeMap<String, String> = BTreeMap::new();
    // silent-ok: no marker log = no stamps, so every commit reads unstamped (fails closed)
    if let Ok(log) = marker_log(repo) {
        // silent-ok: same as above, an unreadable log leaves the commits unstamped
        for line in std::fs::read_to_string(log).unwrap_or_default().lines() {
            if let Some((sha, flag)) = line
                .split_whitespace()
                .next()
                .zip(line.split_whitespace().nth(4))
            {
                stamps.insert(sha.to_owned(), flag.to_owned());
            }
        }
    }
    let log = git(
        repo,
        &[
            "log",
            "--branches",
            // `@<epoch>` pins the unit: a bare negative like `-600` is approxidate noise
            // (0 commits). git reads `@<n>` as epoch seconds only for n of 9+ digits; `@1`
            // is a date fragment relative to now (flaky 0 commits, 2026-11-01), so the floor
            // is 2001-09-09.
            &format!("--since=@{}", since.max(MIN_SINCE)),
            "--format=%H|%h|%ae|%s",
        ],
    )?;
    for line in log.lines() {
        let Some((sha, short, author, subject)) = split4(line) else {
            continue;
        };
        if state.reported.contains(sha) {
            continue;
        }
        let bypass = match stamps.get(sha).map(String::as_str) {
            Some("ok") | Some("rebase") => None,
            Some("no-verify") => Some("commit"),
            _ => Some("unstamped"),
        };
        let Some(kind) = bypass else {
            continue;
        };
        state.reported.insert(sha.to_owned());
        found.push(Bypass {
            kind,
            en: if kind == "commit" {
                format!("Commit {short} \"{subject}\" ({author}) skipped the pre-commit checks (`--no-verify` or a merge).")
            } else {
                format!("Commit {short} \"{subject}\" ({author}) has no hook stamp: the hooks were off or broken when it was made.")
            },
            detail: if kind == "commit" {
                crate::t!(
                    th: format!(
                        "commit {short} \"{subject}\" ({author}) ข้าม pre-commit (--no-verify หรือ merge) — gate ไม่ได้รัน"
                    ),
                    en: format!(
                        "commit {short} \"{subject}\" ({author}) skipped pre-commit (--no-verify or a merge) — the gate did not run"
                    )
                )
            } else {
                crate::t!(
                    th: format!(
                        "commit {short} \"{subject}\" ({author}) ไม่มี stamp เลย — hooks ตายตอน commit (hooksPath ถูกเปลี่ยน? สคริปต์ hook พัง?)"
                    ),
                    en: format!(
                        "commit {short} \"{subject}\" ({author}) has no stamp — the hooks were dead at commit time (hooksPath changed? hook script broken?)"
                    )
                )
            },
        });
    }

    // Force push: the remote branch tip moved off the previous history. `ls-remote` reads the
    // remote's own refs (no local ref-name guessing); the fetch beforehand makes the new
    // commits merge-base-checkable. A failed fetch/ls-remote (offline, no origin) skips only
    // this check.
    if git(repo, &["fetch", "origin", "--quiet"]).is_ok()
        && let Ok(ls) = git(repo, &["ls-remote", "--heads", "origin"])
    {
        let mut current = BTreeMap::new();
        for line in ls.lines() {
            let mut parts = line.split_whitespace();
            let (Some(sha), Some(refname)) = (parts.next(), parts.next()) else {
                continue;
            };
            let branch = refname.strip_prefix("refs/heads/").unwrap_or(refname);
            current.insert(branch.to_owned(), sha.to_owned());
            let Some(old) = state.heads.get(branch) else {
                continue;
            };
            if old == sha {
                continue;
            }
            // exit 1 = not an ancestor: history was rewritten. A vanished commit errors with
            // `not a valid` — also a rewrite from the owner's point of view.
            if git(repo, &["merge-base", "--is-ancestor", old, sha]).is_err() {
                found.push(Bypass {
                    kind: "force_push",
                    detail: crate::t!(
                        th: format!(
                            "origin/{branch} ถูก force-push: {} → {} (ประวัติถูกเขียนใหม่)",
                            &old[..7.min(old.len())],
                            &sha[..7.min(sha.len())]
                        ),
                        en: format!(
                            "origin/{branch} was force-pushed: {} → {} (history rewritten)",
                            &old[..7.min(old.len())],
                            &sha[..7.min(sha.len())]
                        )
                    ),
                    en: format!(
                        "`origin/{branch}` was force-pushed: {} -> {} (history rewritten).",
                        &old[..7.min(old.len())],
                        &sha[..7.min(sha.len())]
                    ),
                });
            }
        }
        state.heads = current;
    }

    state.since = now;
    Ok(found)
}

fn split4(line: &str) -> Option<(&str, &str, &str, &str)> {
    let mut it = line.splitn(4, '|');
    Some((it.next()?, it.next()?, it.next()?, it.next()?))
}

/// The owner-facing alert: one block listing every bypass this scan found, or `None` when
/// clean. State persists next to the database so a restart does not re-report.
pub struct GitGuard {
    pub settings: Settings,
    state_path: PathBuf,
    runs: LoopRuns,
}

impl GitGuard {
    pub fn new(settings: Settings, data_dir: &Path, runs: LoopRuns) -> Self {
        Self {
            settings,
            state_path: data_dir.join("git-guard-state.json"),
            runs,
        }
    }

    /// The persisted cursor; none or unreadable = armed at now, so pre-guard history is never
    /// reported as bypasses.
    fn load_state(&self) -> State {
        let Ok(bytes) = std::fs::read(&self.state_path) else {
            return State::armed_from_now(); // silent-ok: first run has no state file yet
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            tracing::warn!(%error, "git_guard: state unreadable, cursor re-armed at now");
            State::armed_from_now()
        })
    }

    fn save_state(&self, state: &State) {
        // silent-ok: State is plain data; serialising it cannot fail
        if let Ok(json) = serde_json::to_vec_pretty(state) {
            let _ = std::fs::write(&self.state_path, json); // silent-ok: a lost cursor re-reports once
        }
    }

    /// One tick: scan, persist the cursor, and return the alert text when something bypassed.
    pub fn scan_once(&self) -> Option<String> {
        let repo = PathBuf::from(&self.settings.repo);
        let mut state = self.load_state();
        let found = match scan(&repo, &mut state) {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(%error, "git_guard: scan failed");
                return None;
            }
        };
        self.save_state(&state);
        self.runs.mark(LOOP_NAME, unix_now());
        if found.is_empty() {
            return None;
        }
        let lines: Vec<String> = found
            .iter()
            .map(|b| format!("- [{}] {}", b.kind, b.detail))
            .collect();
        let (items, within, copy) = crate::t!(
            th: ("รายการ", "ใน", "คัดลอก prompt นี้ส่งให้ AI agent:"),
            en: ("item(s)", "in", "Copy this prompt to the AI agent:"),
        );
        Some(format!(
            "🚨 git bypass: {} {items} {within} `{}`\n{}\n\n{copy}\n```text\n{}\n```",
            found.len(),
            self.settings.repo,
            lines.join("\n"),
            agent_prompt(&found, &self.settings.repo)
        ))
    }

    fn wait_s(&self) -> i64 {
        self.runs
            .wait_s(LOOP_NAME, self.settings.interval_s, unix_now())
    }
}

/// The tick loop: sleeps for the `loop_runs` due time, scans off the runtime, posts the alert
/// through `send`. Never ends (a scan failure logs and retries next tick).
pub async fn run_loop<F, Fut>(guard: Arc<GitGuard>, mut send: F)
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = ()>,
{
    tracing::info!(
        repo = %guard.settings.repo,
        interval_s = guard.settings.interval_s,
        "git_guard: loop started"
    );
    loop {
        let wait = guard.wait_s();
        tokio::time::sleep(Duration::from_secs(wait.unsigned_abs())).await;
        let tick = guard.clone();
        let alert = tokio::task::spawn_blocking(move || tick.scan_once())
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "git_guard: tick panicked");
                None
            });
        if let Some(text) = alert {
            send(text).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::config::keys::Key;

    fn config(pairs: &[(&str, &str)]) -> common::config::Settings {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        common::config::load(&dir.path().join("config.toml"), move |k| {
            map.get(k).cloned()
        })
        .unwrap()
    }

    #[test]
    fn split4_splits_on_the_first_three_pipes() {
        assert_eq!(split4("sha|a|b|c|d|e"), Some(("sha", "a", "b", "c|d|e")));
        assert_eq!(split4("sha|a|b"), None);
    }

    #[test]
    fn settings_reads_and_clamps() {
        let s = Settings::from_settings(&config(&[
            (REPO_KEY.name(), " C:/repo "),
            (INTERVAL_KEY.name(), "5"),
        ]));
        assert_eq!(s.repo, "C:/repo");
        assert_eq!(s.interval_s, MIN_INTERVAL_S, "below the floor clamps up");
        let off = Settings::from_settings(&config(&[]));
        assert_eq!(off.repo, "", "empty repo = the loop never starts");
    }
}
