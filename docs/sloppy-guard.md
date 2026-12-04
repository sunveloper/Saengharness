# sloppy guard + tree watch

Two per-turn repo checks around a backend turn (`sloppy_guard.rs`,
`tree_watch.rs`). Repo = the thread's pending repo (`SessionStore::load_pending_repo`); no repo
dir = both skip. Read-only git (`sloppy_guard::run_git`: 20 s timeout, hidden window, "" on
failure); any git failure = no block / no findings, never an error.

## Flow in `bot::jobs::run_job`
1. Turn start, after the memory suffix, before the language anchor:
   `SessionStore::inject_external_changes(cid, prompt, repo)` appends the tree-watch block;
   `sloppy_guard::capture_baseline(repo)` when the repo dir exists.
2. Backend runs (channel lock).
3. After the result (error results too): `SessionStore::record_turn_end(cid, repo)` saves the
   snapshot row.
4. After the answer is delivered, non-error turns with a baseline only: `post_turn::start`
   (the job's `bg_check` entry, [verify-gate](verify-gate.md#post-turn-wiring-cratesbotsrcpost_turnrs-m613))
   runs `sloppy_guard::scan`, which logs its findings (`sloppy-guard: diff scanned`). **No
   notice is posted** (owner 2026-11-21: the `🧹 sloppy guard เจอ N จุด …` message is gone); then
   the verify gate when `SAENGHARNESS_VERIFY=on` ([verify-gate](verify-gate.md)).
   - `held` = ask_user questions, gate opened this turn, `owner_must_answer(result)`, or an open
     gate in the thread (read at post time); the verify gate's headline reads it.
   - `touched_rules` = `path_rules::touched_rules` over the files with added lines; it rides the
     verify gate's red prompt. Empty = no block.
   - No notice, no config flag and no i18n text exists for the scan itself: the owner sees only
     the log line and the verify gate.

## tree watch (`bot::tree_watch`)
- Snapshot = `git rev-parse HEAD` + sha1 of each path in
  `git status --porcelain=v1 --untracked-files=all`; rename keeps the new path, missing file =
  `deleted`, directories skipped. Outside git = None.
- Stored: SQLite `tree_snapshot(channel_id PK, head, files JSON, saved_at)` (`tree_watch::SCHEMA`,
  last in `MIGRATIONS`). Bad JSON row = no snapshot.
- Changed = `git diff --name-only old new` when HEAD moved, plus every path whose digest differs.
  Touched-but-identical file never shows.
- Block: `[Changed outside this thread since your last turn]` + instruction line + up to
  `MAX_LISTED_FILES` (20) `- path` lines + `- ... and N more`.
- No snapshot yet (first turn) = no block.

## sloppy guard (`bot::sloppy_guard`)
- Baseline = HEAD, working diff, untracked source lines. `added_lines_since` diffs against the
  pre-run HEAD (catches commits) and subtracts lines dirty/untracked before the turn by content.
- Findings, in order: per line `path:N: <TODO|FIXME|XXX line>`, `path:N: debug leftover — <line>`
  (language-specific: print/console.log/dbg!/...), Python bare `except:` + `pass`; last
  `no test file was added or updated for N new code lines in: ...` (>= 10 added testable lines,
  no test path touched). Lines clipped to 120 chars.
- Scope: marker/debug checks on source paths only (`.md/.json/.txt/.toml` skipped); generated and
  vendored paths skipped (`is_ignored_path`); untracked read caps `Limits{200 files, 512000 B}`.
- Self-exempt basenames: `sloppy_guard.rs`, `smoke_sloppy_guard.rs` (they hold the hunted strings).
- No owner notice (owner 2026-11-21): `notice_headline` / `followup_prompt` and their `held` /
  owner suffixes are deleted. The findings go to the log only, and `touched_rules` feeds the
  verify gate's red prompt.

## Log lines
- `tree-watch: external changes injected` (path, count) / `tree-watch: checked` outcome=skipped
  reason="no external change".
- `tree-watch: snapshot saved` (channel, files) / WARN `tree-watch: snapshot not saved` (DB error;
  next turn sees no external changes) / WARN `tree-watch: turn-start task failed`.
- `sloppy-guard: diff scanned` (path, findings); no notice follows the scan (owner 2026-11-21).
- WARN `sloppy-guard: git skipped` reason="git timed out".

## Not implemented (yet)
- Codegraph caller findings merged into the scan: not in M6.7.

## Tests
- `crates/bot/tests/sloppy_guard.rs`, `crates/bot/tests/tree_watch.rs` (16); the post-turn wiring
  (`a_turn_with_findings_posts_no_notice`: the scan runs, the fake channel gets nothing) and the
  verify-gate notice in `crates/bot/tests/jobs.rs`.
- Smoke S6.6: `cargo test --test all smoke_sloppy_guard:: -- --ignored --nocapture` (real temp git
  repo, real `bot.db`, a `.claude/rules` path rule via `touched_rules`, a real `post_turn` run;
  with a `.dev/config.toml` it also reads the Discord test channel back and asserts no
  "sloppy guard" message appears).
