# claude backend core (M3.4)

Claude parsers and `run_claude`, rollover, claude profile, `model_resolve`, `model_pick`. Accounts / usage / session limit are
M3.5 (`claude/{account,account_ui,usage,session_limit}.rs`); session store + transcript + memory
M3.9; MCP config + hooks M3.8; spawn = [runner](runner.md). Settings: [config](config.md#claude-turn-settings-botclauderunclaudesettingsfrom_settings).

## Files
- `crates/bot/src/claude/stream.rs`: pure stdout/stderr parsers. `scan_stream_json_result`,
  `parse_claude_result` -> `ClaudeResult{reply,chips,finished,session_id,usage}`,
  `claude_resume_rejected`, `last_call_prefix_tokens`, `turn_pushed`, `compacted`,
  `compact_notice`, `is_error_result` (re-export of `kill_job`), `NO_REPLY`, `ERROR_PREFIX`.
- `crates/bot/src/claude/rollover.rs`: `should_rollover(turns, prefix, pushed, &Limits)`,
  `fit_seed` / `seed_digest`, `RolloverState` in `<session>/claude_rollover.json`
  (`CLAUDE_STATE_FILE`), `HANDOFF_PROMPT_TEMPLATE` / `handoff_prompt(max_chars)` (first heading
  `## Latest owner instruction`: the owner's last request quoted verbatim + the task to continue at
  once; a "go into the repo and wait" order and the handoff ask itself never count; owner
  2026-11-07, smoke S11.147), seed header `DISK_SENTENCE` ("not a new thread ... continue at once"), `repo_reread_directive`, `REPO_RULES_FILES`. Lengths in
  chars, never bytes.
- `crates/bot/src/claude/profile.rs`: model table (`CLAUDE_MODEL_CHOICES`, `model_spec`,
  `claude_effort_choices`, `model_allowed` plan gate), `ProfileStore` = dashboard pick per config
  dir in `sessions/_claude_profile.json`, `AccountSource` trait (M3.5 implements), `BootDefaults`.
- `crates/bot/src/model_resolve.rs`: `Models::resolve(backend, cid, pin, account) -> Pick`, the ONE
  resolver of model/effort/account per run. `ThreadStore` (M3.9 implements), `ModelStore` (agy
  profile M3.6, harness stores), `Backend{key,kind,env_default,store}`.
  Store backends (agy; owner 2026-10-27): order thread `!model` > thread pin `<backend>_model.txt`
  (`SOURCE_PIN`) > dashboard store > env default; a turn (`pin = true`) on no pin writes the model
  and effort it resolved (`<backend>_effort.txt`), so a dashboard change reaches new threads only.
  `pin = false` (badges, previews) never writes. Test `model_resolve::agy_thread_pins_its_first_model_and_effort`, smoke S10.19.
- `crates/bot/src/model_pick.rs`: select options for every model picker (`model_choices`,
  `select_options`, `model_options`, `effort_options`, `ladder_options` (any effort list: the harness ⚡ select), `parse_choice`, `is_offered`,
  `apply_to_thread`). claude list is plan-filtered by the account NEW threads get; `is_offered`
  stays table-wide.
- `crates/bot/src/claude/run.rs`: one turn. `run_turn(&Models, &ClaudeSettings, &mut dyn TurnEnv,
  cid, prompt, account) -> TurnOutcome{result, pick}`; `TurnEnv` = every side effect.
- `crates/bot/src/claude/handoff_usage.rs`: rollover handoff cost read from Claude's JSONL
  ([handoff usage](#handoff-usage)).

## Turn flow (`run::turn`)
1. `session_dir()` (Err = reply), `resolve("claude", cid, pin=true, account)`, `use_account`.
2. argv: `-p --output-format stream-json --verbose [--model m] [--effort e] [--autocompact N]
   <CLAUDE_FLAGS> <mcp_args> --strict-mcp-config`.
3. Prompt `ping` (trimmed): run once, parse, return. No `--resume`, no session save, no add-dir,
   hooks, memory, state, inject (a saved probe id would cold-start the
   pinned account's next turn).
4. Granted repo that is a dir: `--add-dir <repo>`; then `--add-dir <data>/claude-skills` (`skill_dirs`, [skills](skills.md#claude-listing)); `settings_args(session, repo,
   repo_rules_context)`; context = directive + inlined `AGENTS.md`/`CLAUDE.md` (shared 6000-char
   budget, duplicates once, cut note `… [cut — read the rest of {name} from disk]`).
5. Stored id matching `(?i)^[a-f0-9\-]+$`:
   - warm (idle <= `CLAUDE_CACHE_TTL_MIN`): `should_rollover`; none = `--resume id`; else handoff run
     (`--resume id --max-turns 1`, stdin `handoff_prompt(CLAUDE_HANDOFF_MAX_CHARS)`, tag `.handoff`), seed, drop id, reset
     `turn_base`, fresh seeded prompt (`reread` + `seed_then_prompt(seed, prompt)`: a
     `[Gate resolved …]` block in the prompt moves before the seed, feedback theme 9), size/push
     notice + digest. The seed carries the handoff summary or, without one, the compacted
     transcript, never both (`fit_seed`, feedback theme 8). The handoff template's headings add
     `## Shell snippets` (every command used 3+ times verbatim, then the last 20 command lines). Owner kill during the handoff
     (`TurnEnv::owner_killed("handoff")`) = return `OWNER_KILLED_RESULT` at once: no seed, id and
     state kept, the next turn retries the rollover.
   - cold: compacted transcript + reread prefix, drop id, reset state.
6. Not resumed: `with_session_memory`. Inject block = `TurnEnv::inject_block` (production:
   `Backends::turn_inject_block` = `Goals::turn_blocks`, the goal / gates / preferences block
   `Jobs` appended; `""` for a ping, no goal store or no repo); `dedupe_inject` hashes it (sha256,
   only when the prompt carries it); resumed turn whose block hash equals the state's = block
   replaced once with `INJECT_UNCHANGED_STUB` (INFO `inject: block stubbed`). The same helper
   serves the Anvil turn ([runner](runner.md)). Before 2026-11-24 the production block was
   always `""`, so nothing was ever stubbed. Test
   `backends::claude_resumed_turn_stubs_the_unchanged_goal_block`.
7. Main run. Resumed, result id != resume id, `claude_resume_rejected`, not owner-killed
   (`owner_killed("main")`): seed "resume failed",
   drop id, reset state, retry fresh (tag `.retry`, no `--resume`, reread + seed + memory).
8. Save result id; state: prefix tokens, `inject_hash` (the block's hash whenever the prompt
   carried it, whole or stubbed, and no compaction), `pushed`. Notices (resume / size / push, compaction) before the reply, after it
   on an error reply. `with_plan_hint` adds one 🔒 line on an error the account plan explains.

## SDK protocol client (claude/sdk.rs)
Design [claude-sdk-protocol](designs/claude-sdk-protocol.md) CS.2; not wired into `run.rs` yet (CS.3). Wire facts: [spikes](spikes.md#claude-agent-sdk-protocol-2026-12-05).
- `sdk::SDK_ARGS` = `-p --input-format stream-json --output-format stream-json --verbose --permission-prompt-tool stdio`.
- `SdkClient::new(reader, writer, Policy)`: generic over BufRead/Write like `agy/acp.rs`; stdout read on thread `claude-sdk-reader`. Own request ids `req_<n>`.
- `initialize(extra, timeout)` -> `InitInfo{models[{value,resolved_model,display_name}], commands, version, permission_mode}` (request `{subtype:"initialize",hooks:null}` + `extra` fields).
- `request(subtype, body, timeout)`: any control request (`set_model`, `set_permission_mode`, ...); CLI `subtype:"error"` = `SdkError::Control{subtype,message}`.
- `prompt(text, timeout, on_event)` -> `TurnOutcome{result: ClaudeResult (stream::parse_claude_result), subtype, system: SystemInit{session_id,model,tools,permission_mode}, stdout}`; `stdout` = the turn's non-control lines for the other `stream.rs` parsers. Past `timeout`: `interrupt` control request, wait `interrupt_grace` (`INTERRUPT_GRACE` 5 s) for the `result`, then `SdkError::Timeout{answered}`; the caller kills the process.
- CLI control requests: `can_use_tool` answered by `permission::Policy` (allow = `{behavior:"allow",updatedInput:<input>}`, deny = `{behavior:"deny",message}`); any other subtype (`hook_callback`, `mcp_message`, unknown) = `control_response` `subtype:"error"`.
- `claude/permission.rs`: `Policy::allow_all()` (today's behaviour) | `Policy::deny_list([...])`; entry `Tool` or `Tool(arg)`, arg matched against the input's first of `subagent_type, command, file_path, notebook_path, url, pattern, skill, query`; trailing `*`/`:*` = prefix (`Bash(git push:*)`). `Agent` and `Task` are the same tool. Malformed entry skipped (WARN). The default deny list (`CLAUDE_DISALLOWED_TOOLS`) is CS.4.
- Spike finding: the CLI asks `can_use_tool` only for tools its own rules do not already allow (a read-only `echo` Bash ran unasked).

## Interfaces other tasks implement
- `AccountSource` (M3.5): `effective_dir`, `default_dir`, `plan_of(dir)`, `thread_dir(cid)`,
  `thread_pin(cid)`.
- `ThreadStore` (M3.9): `thread_model`, `thread_effort`, `set_thread_model`, `set_thread_effort`,
  `read_pin`, `pin`.
- `ModelStore` (M3.6 agy profile): `table`, `model`, `effort(model)`, `set(model, effort)`.
- `TurnEnv` production adapter: `backends/claude_env.rs` (see [runner](runner.md#backends)).
  Session id = `claude_session_id.txt` in the session dir (trimmed, blank = none); drop marks the
  channel for `Backends::take_invalidated`. Account env = `AccountEnv::env_for` + `ctx_env`;
  `use_account` syncs global rules into the account dir. `with_session_memory` /
  `end_memory_session` / `inject_block` are no-ops until M4 / M5.
- Ping (`prompt.trim() == "ping"`): fresh `%TEMP%\saengharness-ping-<cid>-<nanos>` dir (removed
  after), account = the thread's (`resolve(.., account: None)` = `thread_dir`), like any
  in-thread ping (session-limit probe, an owner's literal `ping`); no `--resume`, no id save.
  Pre-open ping: `Backends::ping_new_thread` passes `account = effective_dir()` into
  `run_turn` (`run_claude(.., account)`), the account a new thread gets, not the pin. Tests:
  `claude_ping_runs_in_a_temp_session_on_the_thread_account`,
  `claude_pre_open_ping_forces_the_new_thread_account` (red: `CLAUDE_CONFIG_DIR` = the pin).
  Live: S9.28 — main over its 5h cap, the CLI writes
  `<spare>/projects/C--...-Temp-saengharness-ping-<cid>-<nanos>`, none under `~/.claude/projects`.
- `CLAUDE_COMMAND` (trimmed, blank = PATH search) -> `ProgramInputs.claude_command`
  (`backends::claude_command`); not in `config.example.toml` yet.

## Notes
- Plan hint uses the run's own pick, not a second `pin=false` resolve (same values; one resolver).
- Empty `CLAUDE_AUTOCOMPACT` / `CLAUDE_ROLLOVER_PUSH_TOKENS` = default (`Settings::int`), not 0.
- `git_diff_stat`: no 10 s timeout (`ponytail:` comment).
- Dashboard model / effort selects read `Models::new_thread_pick(CLAUDE)` (effective account, plan-filtered) for the embed line and `default=`; picks go to `ProfileStore` per account ([dashboard](dashboard.md)).
- Boot model default `opus` (`DEFAULT_CLAUDE_MODEL`), `""` = default, not "no `--model`" (owner, 2026-10-24; [config](config.md)).

## Handoff usage
`saengharness diag handoff-usage [--root DIR]... [--since YYYY-MM-DD] [--rows]` (M9.1). Read only.
- Roots: each `--root` (missing dir: `error: no such dir: <dir>`, exit 1); none = `~/.claude/projects`
  + every `~/.claude-N/projects` (`profile_suffix`, by N).
  Scans `<root>/*/*.jsonl`; broken lines and unreadable files skipped.
- Handoff = user entry whose text starts with `HANDOFF_START` (opening of
  `rollover::HANDOFF_PROMPT_TEMPLATE`; test `the_marker_is_the_rollover_prompt_opening` guards drift).
  Idle = prompt time minus last assistant entry before it; usage = first assistant entry after it.
  Warm = cache read > cache write, else cold. Compacted = `system`/`compact_boundary` between them.
- Cost in input-token equivalents: input 1, cache read 0.1, 5m write 1.25, 1h write 2, output 5; no
  5m/1h split = all writes priced 5m. Buckets `<5m`, `5-45m`, `>45m`, `?` (idle unknown).
- Output: `handoffs: N  warm: ..  cold: ..  compacted: ..  write_5m: ..  write_1h: ..  cost(input-eq): ..`,
  then one `idle <bucket>: n= warm= cold= compacted= cost= avg_cold= avg_warm=` line per bucket;
  `--rows` first prints one line per handoff.
- Exit: 0 found; 1 `error: no handoff found`; 2 bad `--since` (clap).
- Tests: `crates/bot/tests/handoff_usage.rs` 5, `tests/diag_cli.rs`
  `handoff_usage_reads_every_profile_and_exits_1_on_none`; smoke S9.33.

## Not done yet
- `_strip_injected_blocks` (M3.9), rule hook context / read gate (M3.8), llama `/health` ping (M5).

## Tests
- `crates/bot/tests/`: `claude_stream.rs` 34, `rollover.rs` 27, `claude_profile.rs` 14,
  `model_resolve.rs` 12, `model_pick.rs` 11, `claude_run.rs` 50 (fake `TurnEnv`), `claude_sdk.rs` 14
  (scripted CLI over `std::io::pipe` + replays of `tests/fixtures/claude_sdk/*.jsonl`).
  Shared fakes: `tests/models_fake/mod.rs`.
- Run: `cargo test -p bot --test all claude_run::` (each file separately).

## Fixed issues
- **`!clear` kept the old context (L3.7, 2026-10-22).** Symptom: after `!clear` the next turn still
  remembered the dropped conversation; thread name kept the old session id. Root cause (confirmed):
  the `/clear` job makes claude start a new session, but `thread_naming::sync` pins the id in the
  thread name back over the reported one unless the channel is in `Backends::invalidated`; nothing
  inserted it, so the old id was resumed. Fix: `Backends::run_on` (`crates/bot/src/backends.rs`) inserts the channel into
  `invalidated` when the claude prompt is `/clear`; log `claude: session invalidated`. Test:
  `claude_clear_invalidates_the_session_so_the_name_follows_the_new_id` (`crates/bot/tests/backends.rs`).
  Lesson: any path that starts a new backend session on purpose must invalidate, or the name pin wins.
  Verify live with `saengharness diag thread <channel>` (log lines + session files).

## Log lines
Convention: [logging](logging.md#agent-log-convention-owner-2026-10-22). Helpers: `claude::profile::account_tag` (account dir leaf, `-` for none: the masked `account` field), `claude::run::log_preview` (<=120 chars, control chars to spaces), `claude::run::argv_summary` (flag names + values of `--model --effort --resume --autocompact --max-turns` only; never inline JSON, never the prompt).
- `backends.rs` `run_on`: INFO `backend: run start` (`backend`, `channel`, `job`, `forced_account`, `len`, `preview`); WARN `backend: run refused` (retired / unknown key); INFO `claude: session invalidated` (`/clear`); INFO `backend: auth hint added`; INFO `backend: run done` (`ms`, `outcome`, `len`, `preview` on error). Also INFO `backend: ping new thread`, `rules: new-thread section` (`via`, `len`), `backend: chips stashed` (`count`).
- `spawn_watched`: INFO `backend: cli exit` (`backend`, `job`, `tag`, `ms`, `code`, `outcome` = exited / finish-grace-killed / killed, `reason`, `len`, `stderr_len`); WARN `backend: cli failed`, `backend: watchdog trip stashed`, `job: pending marker pid not recorded`.
- `claude_env.rs`: INFO `claude: ping` (throwaway dir), `claude: account chosen` (`source` = pick / effective_dir), `claude: session saved`, `claude: session save skipped` (ping), `claude: session dropped`; ERROR `claude: session save failed` (lost data); WARN `claude: ping dir not removed`, `claude: session id file not removed`.
- `run.rs` `run_turn`: INFO `claude: turn start` (`account`, `model`, `effort`, `source`, `ping`, `len`, `preview`), `claude: plan hint added`, `claude: turn done` (`ms`, `outcome`, `session`, `len`, `count` = chips); WARN `claude: session dir failed`.
- `run.rs` `turn`: INFO `claude: session fresh` (no stored id) | `claude: session resume` (`session`, `idle_s`, `turns`, `prefix_tokens`) | `claude: rollover; session id invalidated, starting fresh` (`reason`, `summary_len`, `seed_len`) | `claude: session fresh; session id invalidated` (cold cache); INFO `claude: handoff summary requested`, `inject: block stubbed`, `rollover: gate answer placed before the seed`, `claude: argv` / `claude: ping argv` (`argv` = `argv_summary`); WARN `claude: stored session id invalid`, `claude: handoff summary failed`, `claude: run failed`, `claude: resume rejected` (`session`, stderr preview, `reason`), `claude: retry run failed`, `claude: ping run failed`, `claude: git diff stat failed`, `claude: rollover state save failed`; INFO `claude: rollover seed empty; nothing to carry`.
- `rollover.rs`: WARN `claude: rollover state unreadable`. `profile.rs`: INFO `claude: model set` / `claude: effort set`, WARN `... set rejected` (`reason`), WARN `claude: profile file unreadable`, INFO `claude: profile file missing; boot defaults used`, WARN `claude: profile save failed`.
- `model_resolve.rs`: INFO `backend: model resolved` (`backend`, `channel`, `pin`, `model`, `effort`, `account`, `source` = `SOURCE_*`) on every resolve; WARN `backend: model store missing`; INFO `backend: profile set`, WARN `backend: profile set rejected`. `model_pick.rs`: INFO `backend: thread model override` (`effort_saved`), WARN `backend: thread effort not saved`, WARN `dashboard: model choice not offered`.
- `agy_turn.rs`: INFO `agy: global rules sync` (`synced`), `agy: turn start` (`model`, `effort`, `source`, `session`, `resume`, `reason`), `agy: turn done`; WARN `agy: turn failed`, `agy: ping dir failed`, `agy: session dir failed`, `agy: ping dir not removed`.
- `sdk.rs`: INFO `claude: sdk initialized` (`models`, `commands`, `version`), `claude: sdk request done` (`subtype`, `request_id`, `ms`, `outcome`), `claude: sdk permission answered` (`subtype`, `request_id`, `tool`, `decision`), `claude: sdk turn done` (`ms`, `subtype`, `session`, `len`); WARN `claude: sdk request failed` (`error`), `claude: sdk cli request refused` (`subtype`, `request_id`), `claude: sdk turn timed out, interrupt sent` (`request_id`, `ms`), `claude: sdk interrupt done` (`answered`), `claude: sdk read failed`; ERROR `claude: sdk write failed`, `claude: sdk reader spawn failed`. Never prompt text. `permission.rs`: WARN `claude: sdk permission rule malformed` (`entry`).
- `stream.rs` (parser) and `claude.rs` (module list) stay silent.
- WARN `claude: watched job not started`: `reason`; `limit_live.rs` job manager gone, empty job id returned.
- WARN `session-limit: deadline not scheduled`: `channel`, `reason`; `session_limit.rs` no tokio runtime, deadline timer not spawned.
