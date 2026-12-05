# agy quota (5h / weekly) on the cards; kept background processes

Two parts, one approval: Part 1 (quota bars, below) and Part 2 (background processes that must
outlive a turn, [Part 2](#part-2-kept-processes-outlive-the-turn)). Each part ships as its own
work item; Part 1 first.

Owner request 2026-12-06 (TH thread on backend Gemini/agy): the summary card and the live progress
card show no 5h% / 7d% for an agy thread. Root cause (scout, confirmed): `Backends::usage_limits`
(`crates/bot/src/backends.rs` ~1152) has no agy branch and the bot reads no Google quota source.

## Goals
- An agy thread's summary card (and the live card meter, if cheap) shows `5h` and `7d` bars with
  their reset time, like codex/claude, from the agy CLI's own quota report.
- Source = the unmodified CLI's headless slash command `agy -p /usage --output-format json`
  (allowed by the Antigravity terms per [agy-api](../agy-api.md#terms-compliant-path-study-of-nightly-labsopenbot-2026-12-04):
  "headless CLI" is a supported interface). Same call OpenBot makes
  (`src/backend/antigravity-usage.ts`, local reference only).

## Non-Goals
- No Cloud Code (`cloudcode-pa`, `v1internal`) call, no token file read, no OAuth reuse
  (terms clause (a)). No account pooling/rotation.
- No per-model scoped bar in this change (the answer has per-model groups; we show one group).
- No new config key unless the probe TTL needs tuning (reuse `OPENCODE_PROBE_TTL`).

## Design
- D1 Probe: `crate::agy::usage::probe(cmd: &Path, home: Option<&Path>) -> Option<Quota>` runs
  `<AGY_COMMAND> -p /usage --output-format json --print-timeout 20s --log-file <null device>`
  (argument list, no shell), env as the bot's agy runs get it (same account home) plus
  `AGY_CLI_DISABLE_AUTO_UPDATE=true`; hard timeout 30 s, kill the process tree on timeout
  (existing process helpers). Runs off the reactor on a plain thread, like `grok_probe`.
- D2 Billed-prompt guard: parse stdout as JSON; when it has `num_turns > 0` or a non-empty
  `conversation_id`, the CLI treated `/usage` as a prompt (billed): discard, ERROR
  `op=agy.usage outcome=billed_prompt`, and stop probing for the process lifetime (a flag), so a
  CLI change never bills the owner repeatedly.
- D3 Parse: accept only `{status: "SUCCESS", command: {name: "usage", data: {groups: [{name,
  buckets: [{id, description?, window, remaining_fraction, reset_time?, disabled?}]}]}}}`.
  Window `"5h"` = five_hour, `"weekly"` = seven_day; other windows ignored. used% =
  `round(100 - remaining_fraction*100)` clamped 0..=100. Several buckets on one window in the
  chosen group: the binding one (highest used%). Group choice: the group whose bucket ids name
  the thread's model family (`gemini`, else first group with any window). `reset_time` RFC 3339
  to unix seconds; an untouched bucket (remaining 1.0, no description, reset ~ now + window) gets
  no reset suffix. Unknown shape = `None` + WARN `op=agy.usage outcome=unparsed` with the
  top-level keys only.
- D4 Wire: `Backends::agy_limits(backend, channel_id) -> Option<Limits>` (cached per agy
  account home for `OPENCODE_PROBE_TTL`, like `grok_limits`), called in `usage_limits` before
  the Claude fallback when the backend is `agy`. Live card: `card_meter` takes the same cached
  value for an agy job if the meter path allows a static snapshot (as OpenCode Go does: answer A
  of 2026-11-12, snapshot at job start, summary re-reads at end); else summary card only.
- D5 Logging: INFO `op=agy.usage outcome=ok five_hour=N seven_day=N ms=N`; ERROR on spawn
  failure/timeout/non-zero exit with exit code and stderr tail (no tokens; stderr redacted of
  emails). Never logs account email.
- D6 Fixture: one recorded answer in `crates/bot/tests/fixtures/agy_usage.json` (redacted), plus
  hand-made cases: billed-prompt answer, unknown shape, untouched bucket, two buckets same window.

## Spike result (2026-12-06, owner machine, agy on PATH)
- Run from Git Bash without `MSYS_NO_PATHCONV=1`: MSYS rewrote `/usage` to
  `C:/Program Files/Git/usage`, the CLI took it as a prompt: `num_turns: 1`, non-empty
  `conversation_id`, 17,960 tokens billed. D2 caught exactly this shape. The bot spawns with an
  argument list (no MSYS), so it passes `/usage` verbatim; tests must too.
- Correct run: exit 0, ~0 s, `num_turns: 0`, `conversation_id: ""` (empty string, not absent),
  `usage.total_tokens: 0`, `response` = tab-separated text table, `command.data.groups` = two
  groups: `Gemini Models` (bucket ids `gemini-weekly`, `gemini-5h`) and `Claude and GPT models`
  (`3p-weekly`, `3p-5h`). Shape matches D3.
- Untouched bucket: `remaining_fraction: 1` (integer JSON) and `reset_time:
  "1970-01-01T00:00:00Z"`: treat a reset at or before unix 0 as no reset.
- Group choice refined: a thread whose agy model is a Claude/GPT model reads the group whose
  bucket ids start with `3p-`; otherwise the group with ids starting `gemini-`; else the first
  group with a 5h or weekly bucket.
- Fixture: the correct run's stdout, unchanged (no email, no account id in it).

## As built (drift review 2026-12-06)
- `agy::usage::probe` takes a `third_party: bool` (Claude/GPT agy model) instead of a home
  path; it inherits the bot's env, so it reads the one agy account the bot's runs use.
- `Backends::agy_limits` caches per quota group (`gemini` / `3p`), not per account home: the
  bot runs one agy account. Per-account keying waits until agy gets multi-account support.

## Implementation plan
1. Spike (orchestrator/owner machine, read-only): run the D1 command once with the owner's
   signed-in agy, confirm the JSON shape and that it reports `num_turns` 0 / no
   `conversation_id`; save the redacted answer as the fixture. If the CLI treats `/usage` as a
   prompt, stop and report (no implementation).
2. W1 coder: `crates/bot/src/agy/usage.rs` (D1-D3, D5) + `crates/bot/tests/agy_usage.rs` (D6,
   pure parse tests + a fake-CLI probe test for timeout and billed prompt).
3. W1 same coder: `backends.rs` `agy_limits` + `usage_limits` branch + card meter (D4); test that
   an agy thread's summary card limits come from the probe (fake CLI) and a non-agy thread never
   runs it.
4. Docs: `docs/agy.md` (quota section), `docs/agy-api.md` note that the path is now used,
   README row if it lists card bars.

## Verification
- `cargo test -p bot --test all agy_usage`
- `cargo test -p bot --test all backends`
- Manual (owner, after install): an agy thread's summary card shows 5h / 7d bars matching
  `agy -p /usage` run by hand.

## Risks
- `/usage` output shape is undocumented and may change: parse strictly, show nothing on change.
- A CLI version that bills `/usage` as a prompt: D2 guard stops after one call.
- Each probe spawns the CLI (~1-3 s); the TTL cache bounds it to once per TTL per account.

# Part 2: kept processes (outlive the turn)

Owner request 2026-12-06 (revise of this gate): agy (and other backends) start a dev server,
watcher, emulator bridge or daemon in the background; the turn ends and the bot kills it, so the
next turn (or the owner) finds it gone.

Root cause (confirmed in code):
- `crate::agy::acp::spawn_program` (`crates/bot/src/agy/acp.rs` ~253) puts `agy acp` in a
  per-turn `JobObject` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`); `agy_turn.rs` ~235 calls
  `(conn.kill)()` at turn end: `job.kill()` + `kill_process_tree(pid)`. Every descendant dies,
  detached ones included (`&`, `start /b`, `nohup`). Same for CLI backends via
  `runner::kill_tree` (`crates/bot/src/runner.rs` ~404).
- That kill is wanted: it is the only thing that stops a hung tool, an orphaned `git` or a
  runaway loop ([process](../process.md#job-object)). Triage item 32 #11 calls it "by design".
- The harness has a workaround for its own agents only: `terminal::BACKGROUND_STARTED` tells the
  model to use `schtasks` (Windows only, never cleaned up, invisible to the owner). agy runs its
  own tools, so it gets nothing.

## Goals (Part 2)
- A backend can ask the bot to run a named long-lived process that survives turn end, with its
  output in a log file it can read next turn.
- The bot still owns and cleans it: it dies on `stop`, on an idle TTL, when its thread is
  closed/archived, and when the bot exits or restarts. Nothing leaks like `schtasks`.
- The owner sees what is kept and can stop it from Discord.
- Works for every backend that runs shell commands (agy, claude, grok, codex, harness), Windows
  and Linux.

## Non-Goals (Part 2)
- No change to the turn-end kill: everything not started through the keeper still dies.
- No auto-detection of "this child looks like a server" (guessing would keep hung tools alive).
- No survival across a bot restart (the bot job kills members on restart; a restart re-asks).
- No port management, no health checks, no auto-restart of a crashed kept process.

## Options considered
- A. Keep the turn's job open between turns, kill only the backend root process. Rejected:
  keeps every leftover too (hung `git`, half-finished builds); no names, no logs, no owner view.
- B. Bot-side keeper (chosen): the agent runs `saengharness keep start ...`; the bot itself
  spawns the process outside the turn job, inside the bot job. Explicit, owned, visible.
- C. Extend the `schtasks` hint to all backends. Rejected: Windows only, outlives the bot,
  nobody stops it, the owner cannot see it.

## Design (Part 2)
- K1 CLI: subcommand of the bot exe the backend already reaches (same as `ctx`:
  `$SAENGHARNESS_KEEP_EXE`, set in the turn env next to `SAENGHARNESS_CTX_EXE`):
  - `keep start <name> [--cwd <dir>] -- <program> [args...]` prints `kept <name> pid=<n>
    log=<path>`; same name already running = error naming its pid (stop it first).
  - `keep list` (name, pid, state, uptime, log path), `keep stop <name>`, `keep log <name>
    [--tail N]` (default 50 lines).
  - Exit non-zero with a one-line reason on any refusal. Argument list, never a shell string.
- K2 Transport: the CLI posts to the bot's loopback HTTP API (the pattern of
  [memory-api](../memory-api.md): 127.0.0.1, per-launch random token, constant-time compare).
  Turn env `SAENGHARNESS_KEEP_URL` + `SAENGHARNESS_KEEP_TOKEN`; the token is minted per thread
  and maps to that thread id, so an agent manages only its own thread's processes.
- K3 Spawn: `bot::keeper::Keeper` (new module) spawns with `common::process::std_command`
  (program resolution as backends get it, `.cmd` shims included), env = the thread's turn env
  minus `SAENGHARNESS_KEEP_TOKEN`, stdout+stderr to `<data>/kept/<thread>/<name>.log`
  (truncated at start, capped at `KEEP_LOG_MAX_MB`, oldest half dropped when over).
  Own `JobObject` per kept process (tree kill on stop); the bot job still holds it, so a bot
  exit or crash kills it (Windows: KILL_ON_JOB_CLOSE; Linux: own process group, killed in the
  bot's shutdown path and by `PR_SET_PDEATHSIG` on the leader).
- K4 Guards: `--cwd` must sit inside the thread's repo or one of its worktrees (default = the
  turn cwd); name `[A-Za-z0-9._-]{1,40}`; at most `KEEP_MAX_PER_THREAD` running (default 3)
  and `KEEP_MAX_TOTAL` (default 10); the command goes through the same shell guard /
  rule-hook check a turn's shell command gets (no `git push`, no deploy word, ...).
- K5 Lifetime: stopped on `keep stop`, on idle TTL `KEEP_IDLE_TTL_MIN` (default 240; idle =
  no turn in its thread and no `keep` call for that long), on thread close/archive, on `!kept
  stop`, on bot exit/restart. `!kill` (stop the turn) does not stop kept processes. A process
  that exits by itself stays listed as `exited code=N` until the next start/stop of that name.
- K6 Owner view: `!kept` lists the thread's kept processes (name, pid, uptime, state) with one
  stop button each (`t!` text, components registered like other buttons); the summary card
  adds one line `kept: <n>` when n > 0.
- K7 Model hint: one English line in the turn prompt for every backend when the keeper is on:
  "Processes you start end with this turn. To keep one running (dev server, watcher), run
  `$SAENGHARNESS_KEEP_EXE keep start <name> -- <cmd>`; read its output with `keep log <name>`;
  stop it with `keep stop <name>` when done." The harness's `BACKGROUND_STARTED` drops the
  `schtasks` advice and points at `keep start` instead.
- K8 Config: `KEEP_ENABLED` (default true), `KEEP_MAX_PER_THREAD`, `KEEP_MAX_TOTAL`,
  `KEEP_IDLE_TTL_MIN`, `KEEP_LOG_MAX_MB` (default 20), all in `config.example.toml`, read via
  `keys::`.
- K9 Logging: INFO `op=keep.start thread=<alias> name=<n> pid=<p> program=<exe> cwd=<dir>`,
  `op=keep.stop ... reason=stop|ttl|thread_closed|owner|shutdown`, `op=keep.exit ... code=N`;
  ERROR `op=keep.start outcome=refused reason=<guard>` / spawn failure with the error chain. No
  token, no env values in logs.

## Implementation plan (Part 2)
1. K1 coder: `crates/bot/src/keeper.rs` (registry, spawn, stop, TTL sweep, log cap) +
   `crates/bot/tests/keeper.rs`: start/list/stop on a real child (ping/sleep), duplicate name
   refused, cwd outside repo refused, cap refused, TTL sweep stops it, stop kills the
   grandchild too.
2. Same coder: HTTP route + token map (K2), CLI subcommand (K1), turn env wiring for every
   backend (K2, K7), tests: wrong-thread token gets 403, CLI exit codes.
3. Same coder: `!kept` + stop button + summary line (K6), thread close hook (K5), shutdown hook
   (K3), `BACKGROUND_STARTED` text (K7), config keys (K8); component fixture test.
4. Docs: new `docs/keeper.md` (+ README row), `docs/process.md` (kept processes vs the turn
   job), `docs/agy.md`, `docs/config.md`, `config.example.toml`; triage item 32 #11 updated.

## Verification (Part 2)
- `cargo test -p bot --test all keeper`
- `cargo test -p harness --test all terminal` (hint text)
- Manual (owner, after install): in an agy thread ask for `keep start web -- npx http-server`;
  the turn ends, `!kept` shows it, the URL still answers; `!kept` stop button kills it.

## Risks (Part 2)
- A model may still start servers with `&` out of habit: the hint only helps; they keep dying
  as today (no regression).
- A kept process holds files/ports a later turn wants (`cargo build` locks): `keep list` and
  the summary line make it visible; TTL bounds it.
- Linux cleanup on a bot crash relies on `PR_SET_PDEATHSIG` of the group leader only; a
  grandchild that re-parents may survive (documented ceiling).
