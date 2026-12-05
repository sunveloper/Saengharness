# efficiency (tool-output compaction)

Design: [designs/token-efficiency.md](designs/token-efficiency.md). Code: `crates/common/src/efficiency/`
(`mod.rs`, `normalize.rs`, `collapse.rs`, `elide.rs`, `filters/`). Design of the filters:
[designs/token-efficiency-p1-filters.md](designs/token-efficiency-p1-filters.md). Pure: no I/O, no clock, no randomness, no
global state. The harness call is [Wiring](#wiring).

## API
`compact(&Input, &Config, tokens: &dyn Fn(&str) -> usize) -> Output`.
- `Input { tool, class, command, text, stash_dir: Option<&str> }`; `stash_dir` is the display
  path only. `command` = the call's shell command (Exec only); it picks a [filter](#filters) and the
  VCS rule.
- `Output { text, stages: Vec<StageReport{stage, before, after}> (tokens), elided: Option<Elided{full, hash12}> }`.
  The caller writes `elided.full` to `<stash_dir>/<hash12>.log`. `hash12` = first 12 lowercase
  hex of sha256 of the raw input text.
- Guards are public: `never_worse(before, after, tokens)` (tokens and bytes not larger),
  `pays(before, after)` (`after * 10 <= before * 9`, tokens), `needles_survive(before, after)`.

## Classes (`ToolClass::of(name)`)
The part after the last `__` names the tool (`repo-memory__unfold` = `unfold`).
- Exec: `run_terminal_command`, `task_output`.
- Search: `code_search`, `glob`.
- Web: `read_url`, `web_search`.
- Mcp: `craft_find|schema|call`, `computer_use`, and the host bundles `craft__*`, `rust__*`,
  `roblox__*`, `computer__*` and `repo-memory__mem_search`.
- Exact (never touched by the pipeline stages; `read_files` only by [read dedup](#read-dedup)):
  `read_files`, `write_file`, `str_replace`, `agent`, `send_message`, `ask_user`, `outline`,
  `unfold` (code-graph source text).
- Other: any unknown name, including any other `<server>__<tool>` (e.g.
  `roblox__execute_luau` on a third-party server, an unknown MCP server): ANSI strip only, never
  collapse or elide (unknown output may need its whitespace).

## Stages and guards
Order Normalize, Filter, LineCap, Collapse, Elide. A stage that fails its guard is skipped; the next stage
sees the previous text. Each kept stage adds a `StageReport` (`Stage::Filter(label)`, label
`filter:<name>`).
- Normalize (guard: never_worse, and only when it changes the text). Exec: strip CSI / OSC / 2-byte ESC,
  CRLF to LF, a line with bare CR keeps its last non-empty segment, trailing whitespace, 3+ blank
  lines to 1. Mcp, Web: same without the CR step. Search, Other: ANSI strip only. An incomplete
  escape stays.
- Filter (Exec with a `command` and `filters` on; see [Filters](#filters)). Skipped when the text
  already holds a `[filter ` marker line.
- LineCap (Exec, Search; `crates/common/src/efficiency/linecap.rs`; guard: never_worse, only when it
  changes the text; `Stage::LineCap`, harness label `linecap`). Runs after Filter so filters see whole
  lines. A line longer than `line_chars` chars keeps its first `line_chars` chars (char boundary,
  never splits UTF-8) plus `… [N chars cut]` (N = chars removed). A line already so cut is left
  alone (idempotent). `line_chars` 0 = off. The stash still gets the raw text when Elide runs.
- Collapse (Exec, Mcp, Web; guard: never_worse && pays; skipped when the text already holds an
  elide marker, so a second pass cannot merge the needle lines elide kept). A run of >= 3 identical lines becomes the
  line plus `[x{N} identical lines]` (N = run length). Input already holding a marker-shaped line
  is returned unchanged. `collapse::expand` is the exact inverse (tests); a marker with N < 3 is
  literal text to it (no underflow).
- Elide (Exec, Mcp, Search; guard: never_worse && pays && needles_survive). Only when
  `tokens(text) > elide_tokens`, `elide_tokens > 0` and `stash_dir` is `Some`. Text that already
  holds a marker line is not elided again (idempotent).
  - Class Search (`code_search`: `Found N matches`, `<path>:`, `  Line N: ..`; `glob`: `Found N file(s)
    ..` then bare paths), whatever the line shape, and any other elidable class whose text is
    `path:line:` shaped (>= 20 lines, >= 90% match): keep a contiguous prefix of
    `head_lines + tail_lines` lines plus the marker; never samples the middle, never rescues needles
    (dropped needles are counted in the marker). At most `head_lines + tail_lines` lines: no cut,
    no marker.
  - VCS output (the parsed program of `command` is `git`, `gh`, `glab`, `hg` or `jj`; see
    [VCS rule](#vcs-rule)): the same contiguous prefix, no needle rescue, no `K more error lines`, and
    no `needles_survive` check. Holds whatever `filters` is.
  - Otherwise: first `head_lines`, marker, up to `needle_lines` needle lines from the middle (original
    order), last `tail_lines`.
  - Needles (`elide::is_needle`): `error:`, `error[E....]`, `ERROR`, `FAILED`, `panicked at`,
    `Traceback`, `*Exception`, `<Word>Error:` (`TypeError:`, `ValueError:`), a line starting `FAIL`
    (`FAIL src/a.test.js`), `fatal:`, `npm ERR!`, `assertion .. failed`; word-boundary matched,
    so `thiserror` and `error_handler.rs` are not needles.
  - Marker: `[elided N lines, M tokens; full output: <stash_dir>/<hash12>.log; read it with read_files offset/limit or code_search]`;
    for any command with a `git diff` / `git show` segment, also chained (`&&`, `;`) or piped (`| head`), incl. `git -C x diff` (`filters::has_diff_or_show`; filters still use the single-command `is_diff_or_show`) `; page: git diff --stat, then git diff <range> -- <path>` follows `code_search`;
    when middle needles past the cap were dropped the tail before `]` reads `; K more error lines in the stash`.
  - `needles_survive`: every needle line of the stage input is in the output, or the marker's K
    covers every missing one.

## Config defaults (`Config::default()`)
`normalize` true, `collapse` true, `filters` true, `elide_tokens` 4000, `head_lines` 40, `tail_lines` 30,
`needle_lines` 40, `line_chars` 2000. The `[efficiency]` config keys are under Wiring.

## Filters
`crates/common/src/efficiency/filters/{mod,git,cargo,pytest,npm,docker}.rs`. Config
`[efficiency] command_filters` (`Config.filters`, default true). Ideas only from rtk CLI filter
shapes (no code copied, [third-party-notices](third-party-notices.md)).
- Parse (`filters::parse(command) -> Option<Cmd{program, sub, args}>`): split on top-level `&&`, `||`,
  `;` and newline; leading `cd` / `pushd` segments and leading `NAME=value` words drop; `2>&1` and
  other fd redirects are ignored. `None` (no filter) for a `|` pipe, more than one command left, a
  subshell / `$(..)` / backtick / background `&`, an unterminated quote, a program that is still
  `$VAR`. Program = basename, quotes stripped, lowercase, `.exe` / `.cmd` dropped
  (`"$USERPROFILE/.cargo/bin/cargo.exe" test` = `cargo test`); `python|python3|py -m pytest` =
  `pytest`. Subcommand = first non-flag word (git skips `-C <dir>`, `-c <k=v>`, `--no-pager`; cargo
  skips `+<toolchain>`).
- Guard: kept only when never_worse && pays (>= 10% fewer tokens); non-VCS filters also
  `needles_survive`. A filter that does not know the shape, drops nothing, fails its guard, or is
  lossy with no `stash_dir` leaves the text unchanged; Collapse and Elide still run.
- Lossy filter: the raw text goes to the stash (`Output.elided`, same `hash12` file as Elide) and the
  last line is `[filter <name>: N lines not shown; full output: <stash>/<hash12>.log]` (a note in
  parens after `shown` where the filter has one: npm `K deprecated warnings`). Lossless filter: no
  stash, no marker. A filter marker is not an elide marker, so Elide may still cut a long filtered
  text; its marker names the same stash file. Deterministic and idempotent (output of a filter is not
  filtered again: marker check, and the filters drop only what they recognise).

### VCS rule
`filters::is_vcs(command)`: the parsed program (so `cd X && git log` counts) is `git`, `gh`, `glab`,
`hg` or `jj`. Only its own VCS filter runs, never a build or test filter, and Elide cuts a plain
prefix (see [Stages](#stages-and-guards)): a commit subject `fix: error in parser` is not an error
line. The flag is read from the raw command, so it holds with `filters = false` too (idea: lean-ctx
`has_vcs_owner`).

### The 9 filters (selected by `filters::select`)
| filter | command | keeps | drops | lossy |
|---|---|---|---|---|
| `git_status` | `git status` without `-s` / `--short` / `--porcelain` | branch lines and every file line | `(use "git ...")` / `(create/copy files ...)` hints, blank lines; text not opening with a branch line stays ; every `warning: in the working copy of '<p>', LF will be replaced by CRLF ...` line (and the CRLF-by-LF variant) folds into one first line `[N CRLF warnings dropped]` | no |
| `git_diff` | `git diff` patch (not `--stat`, `--name-only`, `--name-status`, `--numstat`, `--shortstat`, `--summary`, `--check`, `--raw`) | `diff --git`, every hunk header and body line, `new file` / `deleted file` / `rename` / `similarity` / `mode` lines, `/dev/null` sides | `index <a>..<b>` lines; `--- a/<p>` and `+++ b/<p>` when `<p>` equals the `diff --git` path (only lines before the first `@@` of a file) ; every `warning: in the working copy of '<p>', LF will be replaced by CRLF ...` line (and the CRLF-by-LF variant) folds into one first line `[N CRLF warnings dropped]` | no |
| `git_eol` | `git add`, `git commit`, `git checkout`, `git stash`; also a pipe-free chain (`&&`, `;`) of git commands holding one of them (`filters::git_chain`) | every other line unchanged | every `warning: in the working copy of '<p>', LF will be replaced by CRLF ...` line (and the CRLF-by-LF variant) folds into one first line `[N CRLF warnings dropped]`; no such warning leaves the text whole | no |
| `git_log` | `git log` in the default format (not `--oneline`, `--format`, `--pretty`, `-p`, `--stat`, `--graph`, ...) | one line per commit `<hash12>[ (refs)] <YYYY-MM-DD> <author name>: <subject>`, body lines, `Merge:` line | author email, time and zone, hash tail, blank lines, `Signed-off-by` / `Co-authored-by` trailers; other header lines (`AuthorDate:`) or another date format leave the text whole ; every `warning: in the working copy of '<p>', LF will be replaced by CRLF ...` line (and the CRLF-by-LF variant) folds into one first line `[N CRLF warnings dropped]` | yes |
| `cargo_build` | `cargo build|b|check|c|clippy` | every `warning` / `error` block, `Finished`, `error: could not compile`, `generated N warnings` | `Compiling`, `Checking`, `Downloaded`, `Downloading`, `Updating`, `Locking`, `Adding`, `Blocking waiting` lines (needs at least one) | yes |
| `cargo_test` | `cargo test|t` | `Running` / `Doc-tests` lines, every `test` line not ending `... ok`, from a `failures:` or `---- <name> stdout ----` line to the next `test result:` line untouched, `test result:` lines, compile blocks | progress lines, `running N tests`, `test <name> ... ok`; text without a `running N tests` line (build failed) stays; the pipeline (`efficiency/mod.rs`, after the filter gate, so also when the filter result is rejected) appends `note: 0 tests ran; the test filter matched nothing` once when every `test result:` line reads `0 passed; 0 failed` | yes |
| `pytest` | `pytest`, `python -m pytest` | `collected` line, progress lines holding `F` / `E`, every section after the session banner (FAILURES, ERRORS, warnings, short summary, result line) verbatim | header lines (`platform`, `rootdir`, `plugins`, `cachedir`, `configfile`, `testpaths`), `PASSED` lines, all-pass progress lines; needs the session banner or a result line | yes |
| `npm_install` | `npm install|i|ci|add`, `pnpm install|i|add` | `npm ERR!` / `npm error` / `ERR_PNPM` lines, other warnings, `added N packages`, `Packages: +N`, `Done in`, audit text, the last `Progress:` line | `npm notice`, funding text, `Progress:` lines but the last, `+++---` bars, `deprecated` warnings (count in the marker note) | yes |
| `docker_build` | `docker build`, `docker buildx build` | `#N [i/n] ...` header per step, `#N DONE` / `CACHED`, every line of a step that reported `ERROR`, lines outside steps (the `ERROR: failed to solve` block, `------` excerpt) | output lines of `DONE` steps, `[internal] load` steps, `transferring` / `sha256:` / `resolve` / `extracting` chatter; blank lines left behind | yes |

## Wiring
`crates/harness/src/efficiency.rs`, called from `run.rs` `Dispatch::Done` after the write_todos
and media handling, before `host.emit(ToolResult)` (design C1: transform once, before history).
- `efficiency::process(cfg, tool, input, output, session_dir, tokens, emit) -> Processed {text, raw,
  sent, class, stages, stashed}`. The `ToolResult` event, the `Message::Tool` and the
  `SAENGHARNESS_EFFICIENCY {"tool","class","raw","sent","stages","stashed"}` line all use that one
  value. `command` for `Input` = the call input's `command` string for Exec tools, else `None`.
- Unwrap (`unwrap_fields`, design D1): `run_terminal_command`, `task_output` and `code_search` return a
  JSON object `{"command":..,"stdout":"<text>","exitCode":N}` (`tools/terminal.rs` `obj`), so
  the text is a JSON string (newline = `\n` escape, ESC = `\u001b`) and every stage was a no-op on
  it before this. For class Exec / Search, output that parses as a JSON object holding a string
  `stdout` runs `compact` on `stdout` and, separately, on a string `stderr` (same `command`); each
  result goes back under its key (`serde_json` `preserve_order`: key order and the compact form
  stay). No stage kept on either part: the original string is returned byte for byte. The stash
  holds the raw field text (real lines, pageable by `read_files offset/limit`), its marker sits
  inside the JSON string. `raw` / `sent` are token counts of the whole result string; `stages` is
  the union over the parts (Debug stage lines add `field=stdout|stderr`). Any other output (plain
  text, an array, an object without a string `stdout`, `stderr` alone) keeps the whole-text path.
  Evidence ids are unaffected (`with_evidence` reads stdout inside the tool, before `process`).
- Stash: when `Output.elided` is `Some`, `<thread session dir>/stash/<hash12>.log` is written
  (dir created; an existing file is the same content, left as is) BEFORE the text is used;
  `stash_dir` given to `compact` = that dir, absolute, forward slashes. A sub-agent
  (`<thread>/agents/<name>`) stashes in the thread's dir (`policy_guard::state_dirs`), because the
  policy guard blocks a role's read of anything under `agents/` as agent state; the thread dir's
  `stash/` is not state (no `.json`/`.jsonl` leaf, not `orchestrator`/`agents`), so
  `read_files <abs path> offset/limit` passes the guard for every role (test
  `a_stash_path_is_readable_by_a_coder_role_and_a_child_uses_the_thread_dir`).
- Fail-open: a stash write error logs ERROR `op=efficiency.stash tool=.. path=.. err=.. next=original_output`
  and the original output goes on; a panic in `compact` (`catch_unwind`) logs ERROR
  `op=efficiency.fallback tool=.. err=..` and does the same. Each kept stage logs Debug
  `op=efficiency.stage tool=.. stage=.. before=.. after=..` (behind `HARNESS_LOG_LEVEL`).
- Class names on the line: `exec|search|web|mcp|exact|other` (`class_name`). Exact tools
  (`read_files`, `str_replace`, ...) come back byte for byte. Class Other (unknown tools and every
  unknown `<server>__<tool>`): normalize only.
- Config (`[efficiency]` in `config.example.toml`, `keys::EFFICIENCY_*`): `bot::harness::efficiency_env`
  turns them into env pairs, added in `backends/harness_turn.rs` next to `orchestrator_env`;
  `Config::from_env` reads them: `SAENGHARNESS_EFFICIENCY_ENABLED|NORMALIZE|COLLAPSE_REPEATS|COMMAND_FILTERS|READ_DEDUP|LOOP_WARN|LOOP_STOP|ELIDE_TOKENS|ELIDE_HEAD_LINES|ELIDE_TAIL_LINES|ELIDE_NEEDLE_LINES`.
  Booleans `1|0|true|false`, counts non-negative integers; unset = the default above, an unparsable
  value = WARN `op=efficiency.config key=.. value=.. want=.. used=default` + the default.
  `enabled = false`: the output passes unchanged, `raw == sent`. Sub-agents inherit the parent's
  env (`agents.rs` only strips the profile, scope, specialty and persona names).
- `drop_unanswered` on the usage line now comes from the pre-loop drop of the stored session (the
  in-loop drop is a no-op); see [harness](harness.md) ("Usage on stderr").

## Read dedup
P0.3, design [Read cache](designs/token-efficiency.md#read-cache-l3). `efficiency::ReadLedger`
(`crates/harness/src/efficiency.rs`), one per `LlmRunner::run` (`run.rs` local `reads`; a child is
its own process, so its ledger is separate). Hook: `Dispatch::Done`, `read_files` only, after the
media split and BEFORE `efficiency::process` and the push (C1: only the new result changes, a
message already in history is never rewritten, C5).
- Key = (entry `path` string, sha256 of the entry `content`); value = (tool_call_id, sha256 of
  the whole tool message as pushed). It keys on the delivered bytes: any window that returns the
  same bytes matches, a changed file never does (fail closed). `record` runs after the final
  message text is known and stores only full (non-stub) entries.
- `stub` replaces an entry's `content` only if ALL hold: `[efficiency] enabled` and `read_dedup`
  on; the call input has no `fresh: true`; the content is a real file text (not `[FILE_TOO_LARGE]`
  anywhere in it, not `[BLOCKED]`, `[FILE_DOES_NOT_EXIST]`, `[FILE_OUTSIDE_PROJECT]`,
  `[FILE_READ_ERROR]`, not already a stub); the ledger has the key; `history` still holds a
  `Message::Tool` with the recorded id whose content hashes to the recorded message sha (a
  compaction that removed or summarized it, or a changed message, disables the stub).
  Output that is not a JSON array of `{path, content}` (error text, a parts array of an image
  read: `has_picture`) is left whole and not recorded.
- Stub: `[unchanged since your read in tool call <id> (sha <first 8 hex of the content sha>); content is above. Pass fresh: true to read it again]`.
  `path` and `referencedBy` stay. A stubbed entry never replaces the original record; a later
  identical read still names the first full delivery.
- `forget` (same arm, `write_file` / `str_replace` result without `errorMessage`): drops every
  record whose path equals `paths::resolve(ctx.cwd, input.path).display`, the string read_files
  shows. A write the ledger cannot parse still forgets (fail closed).
- Telemetry: the efficiency line of a stubbed result has `raw` = tokens before stubbing, `sent` =
  after, `stages` = `["read_dedup", ..]` (`READ_DEDUP_STAGE`); class stays `exact`. Info per stubbed
  entry `op=efficiency.read_dedup path=".." of=<tool_call_id>`; Info on forget
  `op=efficiency.read_forget path=".." dropped=<n>`.
- Config: `[efficiency] read_dedup` (default true) -> env `SAENGHARNESS_EFFICIENCY_READ_DEDUP`
  (`READ_DEDUP_ENV`, `Config.read_dedup`); `enabled = false` turns it off too.
- Schema: `read_files` gains top-level `fresh` (boolean, default false); the tool ignores it.
- Not covered: a file changed on disk by something else gives full text only because its bytes
  differ; a stat/mtime check is not used. A same-path read through another cwd spelling keys on
  the displayed path, so it may miss (full text), never mis-hit.
- Tests (`crates/harness/tests/efficiency.rs`, `tools_files.rs`): `a_second_identical_read_is_a_stub_naming_the_first_call`,
  `a_write_or_edit_between_reads_gives_the_full_text`, `an_external_change_between_reads_gives_the_full_new_text`,
  `a_compaction_of_the_delivering_message_disables_the_stub`, `a_truncated_read_is_never_stubbed_and_never_recorded`,
  `fresh_true_and_read_dedup_off_give_the_full_text`, `a_multi_file_read_stubs_only_the_unchanged_entry`,
  `a_result_that_is_not_a_file_list_is_never_stubbed`, `read_dedup_config_defaults_on_and_reads_its_env`,
  `read_files_accepts_the_fresh_flag`.

## Loop guard
`LoopGuard` in `crates/harness/src/efficiency.rs` (design P0.6), one per `LlmRunner::run` (`run.rs`
local `loops`). `before` runs in the per-call loop ahead of `dispatch`; `after` runs in the
`Dispatch::Done` arm on the raw result, before `efficiency::process`.
- Identity of a call = tool name + sha256 of the input with every object's keys sorted
  (`canonical`; the workspace `serde_json` has `preserve_order`, so key order would otherwise
  matter). The input is parsed from the raw `arguments` like `dispatch` does (`call_input`). The
  previous call of the run (across steps and within a step) with the same identity extends the run
  length; any other call (an invalid one too) restarts it at 1. The run length counts the call
  being judged.
- Identical calls: at run length >= `loop_warn` (4) the call runs and a `Message::User(<system>..)`
  note is appended after the step's results (`notes`; append-only, C5): `You have called <tool>
  with the same arguments <N> times in a row. If you are waiting on something, use task_output ..`. At >= `loop_stop` (8) the tool does not run; its
  `Message::Tool` (and `ToolResult` event) is `[NOT_RUN] {"status":"loop_stopped","cause":..,"retry":..}`.
  The refused call still counts, so repeating it stays refused. Not a policy strike, not a turn end.
- The `loop_stopped` cause appends `; last result: <line>`: `after` keeps the first non-empty line
  of every result that ran, trimmed and capped at 200 characters (char-boundary safe,
  `LAST_RESULT_CHARS`), so the cause names what the repeated call last gave. A refused call keeps
  the previous line.
- Failing command (`run_terminal_command` only): key = sha256 of the call's `command`; a result
  fails when its JSON has an integer `exitCode` != 0 (the key `tools/terminal.rs` appends after
  `stdout`; a timeout, spawn error or background start has none and is not counted). The same
  command failing `RETRY_WARN` (3) times in a row (a success or another command resets) appends a
  note `The same command has failed <N> times in a row ..` after each further failure; with
  `RETRY_STOP` (5) - 1 = 4 failures behind it, the next identical command is refused with
  `[NOT_RUN] {"status":"retry_stopped",..}`. Constants, not config. Other tools never count failures.
- Reset: a successful `write_file` / `str_replace` (a JSON object without `errorMessage`) clears the
  run length and the failure streak; a failed edit does not.
- Delegation resets the failure streak: a non-error result of `agent`, `send_message` or
  `merge_branch` (`DELEGATION`) clears it, because the code a verify command checks may have
  changed (a child ran, a branch merged). Error shape = a JSON object with `errorMessage`
  (`tools::terminal::error_message`, what those tools return on failure); any other text counts as
  success (fail toward reset). It does not break the identical-call run (other calls already do).
- `LOOP_EXEMPT` tools are never judged (each only breaks an identical run of another tool):
  - `write_todos`: its own ladder (`TODO_LOOP_RECOVER_AT` 3 / `TODO_LOOP_STOP_AT` 6 in `run.rs`; a sub-agent is warned from 6 and stops at `TODO_LOOP_CHILD_STOP_AT` 12)
    stays the only guard for it.
  - `task_output` (`tools::background::TASK_OUTPUT`): a polling tool; an orchestrator waiting on a
    long background child repeats `{task_id, wait_seconds}` by design.
  - `browser`, `computer_use` and every `computer__*` name (`LOOP_EXEMPT_PREFIX`: the
    `computer__find|schema|call` gateway): stateful host bundles polled with the same input
    (`{action: "capture"}`, a snapshot) while a page or the desktop settles. Their names live in
    `bot`, so `efficiency.rs` names them.
  - Tests `identical_task_output_polls_are_never_noted_or_refused`,
    `identical_browser_and_computer_polls_are_never_noted_or_refused`,
    `a_successful_delegation_resets_the_failure_streak`,
    `a_failed_delegation_does_not_reset_the_failure_streak`.
- Config: `[efficiency] loop_warn` (4) / `loop_stop` (8) -> env `SAENGHARNESS_EFFICIENCY_LOOP_WARN` /
  `_LOOP_STOP` (`LOOP_WARN_ENV`, `LOOP_STOP_ENV`; `Config.loop_warn` / `loop_stop`, `keys::EFFICIENCY_LOOP_*`).
  `loop_warn = 0` or `enabled = false`: the whole guard is off (the failing-command rule too);
  `loop_stop = 0`: notes only, no refusal. A `loop_stop` below `loop_warn` refuses before it warns.
- Main-only hint (`main_only_hint`, design main-only-repos D8): `after` also appends
  `MAIN_ONLY_HINT` to a failed `run_terminal_command` running `git ... commit` in a repo not marked
  main-only whose output (`stdout`/`stderr`/`errorMessage`, decoded; the echoed `command` is never
  scanned) names `main`/`master` as a word plus `hook|branch|protected|allowed|only`;
  joined with a retry note into one note. Never refuses. Log Info `op=efficiency.main_only_hint`.
  [orchestrator](orchestrator.md#main-only-repos).
- Logs (Info): `op=efficiency.loop_guard kind=identical|retry tool=.. run=N action=note|refuse`.
  A refused call prints no `SAENGHARNESS_EFFICIENCY` line ([harness](harness.md)).
- Tests (`crates/harness/tests/efficiency.rs`): `the_4th_identical_call_gets_a_note_and_the_8th_is_refused`,
  `a_different_argument_or_a_successful_edit_restarts_the_count`,
  `loop_warn_zero_or_enabled_false_turns_the_guard_off`,
  `loop_stop_zero_never_refuses_and_custom_thresholds_apply`,
  `a_loop_stop_refusal_carries_the_last_result_first_line`,
  `the_same_command_failing_gets_a_note_at_3_and_is_refused_at_5`,
  `a_success_or_a_good_edit_resets_the_failure_streak_but_a_failed_edit_does_not`,
  `write_todos_repeats_follow_only_the_old_ladder`, `loop_guard_config_defaults_and_env`; prefix
  stability: `agent_loop::request_prefix_is_stable_across_tool_steps`.

## Tests
`crates/harness/tests/efficiency.rs` (wiring) and `crates/common/tests/efficiency.rs` (module of `tests/all.rs`), fixtures in
`crates/common/tests/fixtures/efficiency/` (git_status, git_diff, git_log, cargo_test_pass, cargo_clippy_warn
are real captures of this repo, emails redacted; the rest hand-written; `<ESC>` / `<CR>` placeholders; its
README line 1 names the real captures).
`cargo test -p common --test all efficiency`. Per fixture: never larger, idempotent,
deterministic, needles kept or counted; Exact byte for byte; `expand(collapse(x)) == x`.
Filters: `command_parse_table`, `filter_selection_table`, `vcs_owner_rule_reads_the_parsed_program`,
`every_filter_fixture_saves_keeps_its_failure_blocks_and_is_idempotent` (per fixture: saved >= 20% of
the normalized tokens, `git_diff` >= 10%, `npm_install.txt` >= 10%; every failure block verbatim;
lossy = stash + one marker as last line, lossless = none; idempotent), `git_filters_keep_what_the_model_needs`,
`an_unrecognised_shape_is_left_to_the_other_stages`, `vcs_output_is_elided_as_a_prefix_without_rescue_whatever_the_switch`.
Harness: real-shape results (`real_result` builds the `obj()` JSON) and one run through the real
`RunTerminalCommand` (`the_real_terminal_tool_output_is_compacted_inside_stdout`).

## Lessons
- `cargo clippy -p common --all-targets -- -D warnings` fails on `crates/common/src/clock.rs:9`
  (`map_or_identity`) on the base branch, 2026-11-29; not part of this module.
