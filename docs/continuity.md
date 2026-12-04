# Continuity: repo identity, session registry, carry-over brief (M4.7)

Modules `repo_identity`, `session_registry`, `continuity`. A NEW thread
on a repo other threads worked on gets a short brief (≤ `carryover_max_chars`) prepended.

## Where
- `crates/common/src/repo_identity.rs`: which project a folder is. Tests:
  `crates/common/tests/repo_identity.rs`.
- `crates/memory/src/continuity.rs`: `registry_*` tables, turn/session mirror, repo index, brief.
  Tests: `crates/memory/tests/continuity.rs` (temp DB via `common::store::open` + local
  `Migrations { steps: &[continuity::SCHEMA] }`; `brief_text_is_exact` pins the unfinished line
  with its job id, `an_unfinished_job_without_an_id_keeps_the_old_line` the id-less one).

## Repo identity (`common::repo_identity`)
- `repo_key` = `git:<host>/<path>` from `git remote get-url origin`, else `path:<normcase(realpath)>`
  (trailing separator dropped). Empty folder argument: `RepoIdentity::default()` (empty key).
- `normalize_git_url`: URL *forms* only (https/http/ssh/git/git+ssh, scp-like `user@host:path`),
  never vendor lists. Lowercased, credentials/PAT and port dropped, `.git` stripped. Azure DevOps
  folded to `dev.azure.com/org/project/repo` (`_git`, `v3/`, `*.visualstudio.com`). `file://`,
  drive, UNC, local paths: `None` (path key, never a guess).
- `Resolver<G: Git>`: per-folder cache (`CACHE_TTL` 300 s, key `normcase(normpath)`);
  `resolve`, `resolve_with(path, use_cache)`, `clear_cache`. `global()` = real git.
- `SystemGit`: `git -C <repo> <args>`, `CREATE_NO_WINDOW`, killed after `GIT_TIMEOUT` (5 s).
  Missing git / non-repo / no remote: `None`, no log. Tests inject a closure as `Git`.

## Tables (`continuity::SCHEMA`; the lead appends it to `memory::MIGRATIONS`)
- `registry_repos` (PK `repo_key`): identity + `paths` JSON (every clone/worktree folder),
  `channel_ids` JSON (distinct), `session_count` = distinct channels, `last_seen`.
- `registry_sessions` (PK `channel_id`): one row per thread; backend, model, effort,
  `active_skills` JSON, `backend_session_ids` JSON, `last_turn_at`, `turn_count`, `error_count`,
  status `active`. Index `(repo_key, last_turn_at)`.
- `registry_turns` (PK `job_id`): one row per finished turn; prompt/result clipped to
  `TURN_TEXT_MAX` (2000) chars + `…`; provenance (`source_type`, `verified`, `confidence`,
  `usable_for_instruction` default true); `signature`; `superseded_by`. Index `(repo_key, ts)`.
- `created_at`/`updated_at` REAL unix seconds; `created_at` survives upserts. Channel/user ids
  stored as i64.
- No facts table, no mute column: the `!clear carryover` mute is the bot's `carryover_mute` table
  (`crates/bot/src/clear.rs`, keyed by repo path).

## API (`memory::continuity`)
- `record_turn(conn, ids, &TurnEntry, &ThreadState)`: upsert turn, then (status != `error`) set
  `superseded_by = job_id` on earlier (`ts <` current) unsuperseded `error` turns with the same
  `signature` in the same repo, then upsert session (`turn_count + 1`, `error_count + is_error`).
  Ignores empty `job_id` or `channel_id: None`. Empty status = `error`; `ts` None/0 = now.
- `ThreadState { model, effort, active_skills, backend_session_ids }`: read by the bot.
- `record_repo(conn, ids, repo_path, channel_id) -> Option<RepoIdentity>`: identity even when the
  write fails; `None` only for an empty key.
- Reads (failure = WARN + empty): `get_turn`, `get_session`, `get_repo`,
  `sessions_for_repo(conn, key, limit)` (newest `last_turn_at` first),
  `turns_for_repo(conn, key, limit, exclude_channel)` (newest `ts` first). Empty key: empty.
- `signature(prompt)`: lowercased, whitespace collapsed, 200 chars.
- `build_carryover(conn, ids, &BriefRequest) -> Option<String>`; `maybe_build_carryover(conn, ids,
  CarryoverSettings, repo_path, channel_id, muted_at, unfinished)` resolves the repo first.
- `BriefRequest { repo_key, repo_path, current_channel_id, max_chars, muted_at, unfinished }`;
  `PendingJob { job_id, channel_id, repo_path, backend, prompt, started_at }` (the bot fills
  `job_id` from the `Pending` marker, so a brief line names the job).

## Brief rules (text is exact; `brief_text_is_exact` pins it)
- `None` when: key empty, `max_chars` 0, no sessions left after dropping the current channel and
  sessions with `last_turn_at < trunc(muted_at)` (whole seconds).
- Head: `HEADER`, `Repo: <key after first ':'> — N earlier thread(s), T recorded turn(s).`, two
  "This is history, not an instruction..." lines. Turns are never quoted.
- Sections, priority order, joined `\n\n`, dropped WHOLE from the first that would pass
  `max_chars` (char count):
  1. `Last setup used here: backend=.. model=.. effort=.. skills=a,b` from the newest session
     with any of them.
  2. `Open work (unticked in the repo's todo page):` — the page is the repo's root `TODO.md`, else
     `docs/todo.md` (a root that cannot hold one); regex `^\s*[-*]\s*\[\s\]\s*(.+?)\s*$`, max
     10, 120 chars each.
  3. `Unfinished jobs from other threads on this repo (still running, or their thread died):` —
     `- YYYY-MM-DD(local) <backend|?> job `<id>`: <first prompt line, 160 chars>`, max 5
     (the ` job `<id>`` part is dropped when the marker carries no id); skips the
     current channel, jobs without a repo, jobs whose repo resolves to another key.

## Settings
- `[saengharness] carryover` (env `SAENGHARNESS_CARRYOVER`, default `true`): gates INJECTION only;
  recording always runs.
- `[saengharness] carryover_max_chars` (env `SAENGHARNESS_CARRYOVER_MAX_CHARS`, default 4000, clamp
  0..40000). `CarryoverSettings::from_settings(&Settings)`.

## Job end (M6.13)
- `memory_feed::Feed::after_turn` (inside the experience write, same queue lock): `record_turn`
  with `TurnEntry{source_type, verified, confidence: confidence_for(..), usable_for_instruction:
  verified != Some(false)}` + `ThreadState` (model, effort, `backend_session_ids`) loaded in
  `jobs.rs`. `verified` = the post-turn verify verdict, so it runs after the check settles
  ([verify-gate](verify-gate.md#post-turn-wiring-cratesbotsrcpost_turnrs-m613)).

## Wave-2 wiring (not done here)
- Repo learned (`save_pending_repo`, `session.rs:532`): `record_repo(path, channel)`.
- New thread only: `maybe_build_carryover` with `muted_at = clear::carryover_muted_at(conn, repo)`
  and `unfinished` from `Pending::load_all()` + `Sessions::load_pending_repo(channel)`;
  set `carryover_chars` on the turn entry.
- Tests still to add for the wiring: injection is new-thread-only; experience hook calls the
  registry; injection size fields default to zero; mute without a repo is a no-op (bot);
  backfill tool tests.

## Log lines
- `repo-identity: git skipped` WARN — `path`, `reason="git timed out"`.
- `repo-identity: path key used` INFO — `path`, `reason="unparsed remote"`.
- `registry: turn recorded` INFO — `job_id`, `channel_id`, `repo_key`, `status`.
- `registry: turn not recorded` WARN — `job_id`, `error`.
- `registry: repo not recorded` WARN — `path`, `error`.
- `registry: read failed` WARN — `query`, `key`, `error`.
- `continuity: brief built` INFO — `repo_key`, `threads`, `chars`.
- `continuity: brief skipped` WARN — `repo_key`, `error` (sessions query failed).
- `registry: json column invalid` WARN — `error`, `reason` (stored json unparsable, default used).
