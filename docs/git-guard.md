# git-guard — the git-bypass watchdog

Status: done (2026-10-29, owner order: "เช็กว่า backend commit แบบ bypass รึเปล่า ถ้าใช่ส่งข้อความแจ้งเตือน Discord"). Code: `crates/bot/src/git_guard.rs`; tests: `crates/bot/tests/git_guard.rs` (real temp repos); smoke `tests/smoke_git_guard.rs`.

## What it detects (post-hoc, from what git itself records)
- **Commit with the checks bypassed** — kind `commit`: git's `--no-verify` skips only
  pre-commit and commit-msg, so the verdict comes from a pair:
  `.githooks/pre-commit` first line touches `<git-common-dir>/git-guard-pending`, and
  `.githooks/post-commit` (which always runs) stamps the commit into
  `<git-common-dir>/git-guard.log` with flag `ok` (marker present) or `no-verify` (missing —
  the checks were bypassed; also covers `merge --no-verify`-style paths that never run
  pre-commit). One alert per commit, deduped by sha in the scan state.
- **Commit with the hooks dead** — kind `unstamped`: a commit with no log line at all (the
  hooksPath was broken mid-flight or a hook script errored). Fail-closed twin of the first.
- **`core.hooksPath` not `.githooks`** — kind `hooks_path`: every hook is off for the whole
  clone. Reported once per changed value; the pinned value resets the memory.
- **Force push** — kind `force_push`: after `git fetch origin`, `git ls-remote --heads origin`
  gives each remote tip; a tip whose move is not a fast-forward from the previous scan
  (`git merge-base --is-ancestor` fails) rewrote history. One alert per move.
- **Not detectable after the fact**: `push --no-verify` (git has no post-push hook, nothing
  records flags). A commit it carries still needs its own `ok` stamp, so the commit-side gate
  holds; the push-side `check-push` rules are only enforceable while hooks are on, which the
  `hooks_path` check polices.
- Rewritten-but-hooked commits (rebase/amend of already-stamped commits) are stamped
  `rebase` by `.githooks/post-rewrite` and never alert.

## Mechanics
- The marker log lives at `<git-common-dir>/git-guard.log` (one line per commit: `sha branch
  author epoch flag`) — the shared dir, so commits from any worktree stamp one log the bot
  reads. The pending marker is `<git-common-dir>/git-guard-pending`.
- `git_guard::scan(repo, state)` runs per tick: hooksPath check, `git log --branches
  --since=<last scan - 10 min>` vs the log, `fetch` + `ls-remote` + `merge-base` for the
  force-push check. A failed `git log` fails the scan (WARN `git_guard: scan failed`, cursor kept, retried next tick)
  instead of reading as "no commits". State (`since`, remote heads, reported shas, last reported hooksPath)
  persists as `<data>/git-guard-state.json`, so a restart does not re-report. Commits created
  just before a scan are re-read (10 min overlap) and deduped by the reported set.
- First run / unreadable state file: cursor armed at now (`State::armed_from_now`; corrupt file
  logs WARN `git_guard: state unreadable, cursor re-armed at now`) - pre-guard history is never
  reported (bug fixed 2026-10-29: `State::default` since 0 would flag every old commit `unstamped`).
- `--since` is passed as `@<epoch>` (floor `MIN_SINCE` = 1_000_000_000): bare `--since=-600` (since 0 minus overlap) is
  approxidate noise and returned 0 commits, a flaky test; `@0` also reads as no date.
  Corrected 2026-11-01: the old floor `@1` was no fix either. git 2.52 reads `@<n>` as epoch
  seconds only with 9+ digits; `@1` reads as a date relative to the wall clock (confirmed: a
  fresh commit was missed in 2 of 15 loop runs; commits backdated to 6 fixed times were missed
  6/6, `@100000000` returned them all). Symptom: flaky
  `git_guard::the_alert_lines_follow_the_ui_language` (`left: 1 right: 2`, the `--no-verify`
  commit unseen) and `the_persisted_state_survives_a_new_scanner` (`left: 0 right: 1`), about 1 run in 4, which
  blocked a pre-commit `check-tests-pass`. Both start from `State::default()` (since 0). After
  the fix: 10/10 runs green; deterministic test
  `git_guard::a_default_cursor_sees_a_backdated_commit`. Lesson: test a git date argument at the floor value itself.
- Loop: `git_guard::run_loop` (`loop_runs` name `git_guard`), started in
  `lifecycle::start_git_guard`, off without `guard_repo`. Alerts post to the **main channel**
  (same `out.send` path as the state-sync divergence notice), one message per tick listing
  every bypass: `🚨 git bypass: N รายการ ใน \`<repo>\`` (en via `t!`: `N item(s) in`) with one `- [kind] detail` line each.

## Alert
- After the Thai list: `คัดลอก prompt นี้ส่งให้ AI agent:` (en `Copy this prompt to the AI agent:`) and a ```` ```text ```` block holding `git_guard::agent_prompt(found, repo)` — English only (owner 2026-10-29: the owner pastes it to the agent that bypassed).
- Prompt = `The git watchdog found N bypass(es) of this repo's git rules in \`<repo>\`:` + one `Bypass.en` line per finding, `Rules:` one line per kind found (`commit`/`unstamped` share one: never `--no-verify`, never hooks off; `hooks_path`: never change it, restore `git config core.hooksPath .githooks`; `force_push`: only `--force-with-lease` on the own rebased work branch), then `Now:` restore hooks, re-run the skipped checks in a follow-up commit (no history rewrite), report what was bypassed and why, ask the owner when a check blocks.
- 2 findings = 1191 chars, one Discord message; a longer one splits by `out::chunk_text` (the fence may then break across messages).
- Turn it on: owner sets `guard_repo` in `config.toml` (agent never edits it) and runs `cargo xtask install`; the log shows `git_guard: loop started` instead of `git_guard: off`.

## Config ([config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings))
- `guard_repo` (`SAENGHARNESS_GUARD_REPO`, `""` = off): the working tree to watch.
- `guard_interval_s` (`SAENGHARNESS_GUARD_INTERVAL_S`, 600, clamped 60..=604800): scan period.

## Residual gaps (accepted, owner-visible here)
- A `--no-verify` commit made right after a FAILED normal commit can read the stale pending
  marker and stamp `ok` once (pre-commit wrote it, the commit aborted, post-commit never
  cleared it). The next commit refreshes it.
- Commits from other clones that never had the hooks report as `unstamped` — the owner is
  solo on one machine, so any such line is real.
- `git_guard` never scans the remote for commits that never landed locally: a clone that
  commits AND pushes elsewhere without hooks is invisible until its branch merges locally.

## Tests
- `crates/bot/tests/git_guard.rs`: real temp repos — stamp pass-through, `--no-verify`
  reported once, broken hooksPath per value until fixed, force push reported once,
  persisted state across scanners, first run / corrupt state arms at now, non-repo fails closed,
  `the_alert_carries_an_english_prompt_for_the_agent` (real `--no-verify` + hooksPath through
  `scan_once`), `the_prompt_names_each_rule_once`.
- `tests/smoke_git_guard_alert.rs` (S11.18, live): a real `--no-verify` commit + broken
  hooksPath in a temp repo -> `scan_once` alert with the prompt -> Discord test channel via
  `chunk_text` + `Out::send`, read back losslessly, deleted.
- `tests/smoke_git_guard.rs` (`--ignored`, live): the real checkout has the three hooks under
  a pinned `core.hooksPath` and a fresh-cursor scan is clean. Unverified: the running bot's
  own loop tick (needs `guard_repo`).
