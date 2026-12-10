# llm-feedback triage

Stored `llm_feedback` rows ([llm-feedback](llm-feedback.md)) grouped into themes, each theme checked
against the code, ranked by value ÷ cost. Rewritten from scratch on 2026-11-30 by owner order: only
the snapshot below counts, nothing was carried over from the earlier page. Code comments
that cite `feedback theme N` / `L#n` point at the replaced page:
`git show a8d73564:docs/llm-feedback-triage.md`.

## Snapshot
- File `feedback-all-20261130-0046.md` (`!feedback export all`, host Sun-PC), 114 rows `#1`-`#114`,
  2026-11-28 22:28 to 2026-11-30 00:46. Ids are the export's own: compare snapshots by `(ts, text)`,
  never by id ([reading the stored rows](llm-feedback.md#reading-the-stored-rows)).
- One repo (`Saengharness`), Anvil, Claude models only (Opus 5.5, Sonnet 5.5).
- Builds: `v2026.11.28.182942` #1-#32, `v2026.11.28.230412` #33-#48, `v2026.11.29.002016` #49-#74,
  `v2026.11.29.232140` #75-#114 (newest).
- Kinds: friction 57, rule 28, tool 23, suggestion 6. Roles: reviewer 47, coder 43, orchestrator 24.
- Code refs were checked on `main` `652e204b` (2026-11-30).
- Snapshot 2: `feedback-Saengharness-20261130-2016.md`, `#75`-`#134` (same ids as snapshot 1 for
  `#75`-`#114`). New rows `#115`-`#134`, 2026-11-30 20:15-20:16, build `v2026.11.30.190128` (after
  items 1-6 merged). Kinds of the new rows: friction 15, rule 3, tool 2. Code refs for them checked
  on `main` `b79dea93`.
- Snapshot 3: `feedback-cpp-20261201-1439.md`, rows `#16`-`#70` (55 rows, ids of that export),
  repo `cpp` (non-solo, Node/TypeScript), 2026-12-01 14:26-14:39, build `v2026.12.01.072052`, Grok
  and Claude models. Code refs checked on `main` `01f7b250`. Verdicts in item 28.
- Snapshot 4: `feedback-cpp-20261202-1546.md`, rows `#1`-`#5` (ids of that export), repo `cpp`,
  orchestrator, GLM-5.3-Flash (OpenCode Go), 2026-12-02 15:02, build `v2026.12.01.144112`. Code refs
  checked on `main` `e21e5aea`. Verdicts in item 29.
- Snapshot 5: `feedback-all-20261205-2122.md`, rows `#1`-`#49` (ids of that export), repos
  `saengharness` and `saengcloud` (Node/TypeScript), 2026-12-04 15:22 to 2026-12-05 20:25, builds
  `v2026.12.04.123356` (#1-#6, already triaged in item 31) and `v2026.12.05.091437` (#7-#49).
  Claude and Grok models. Code refs checked on `main` `0ea15d0`. Verdicts in item 32.

## Verdict, snapshot 2 (rows #115-#134)
- Do (S, cheap, live): item 22 (git commit timeout), item 23 (`cd` into own worktree), item 25
  (`0 passed` looks green), item 26 (drift brief file list, reviewer with no checks), item 24
  (CRLF warning noise).
- Do, folded into open items: #119 #134 into item 4 (residual), #120 #124 #127 into item 9,
  #121 #133 into item 15, #128 into item 12.
- Not worth it: #116 (the item-6 check caught it, as designed; nit in item 19), #117 (the merge
  result already says `removed`), #131 #132 (model chose a Python rewrite over the edit tool; see
  Done or stale).

## Scoring
- Value = rows × harm × still live on the newest build. Harm, high to low: strike or lost agent or
  lost report; acceptance item left unverified; extra revision round; extra tool call; noise.
- Cost: S = one file plus its test, under 1 h. M = 2-4 files or a new tool field, about half a day.
  L = needs a design doc (`docs/designs/`) and the owner's gate.
- Re-triage: `python scripts/feedback_dump.py --since 2026-11-30`, then add the new rows to the
  matching item here, or start a new item. Mark an item `DONE <date> <sha>`. Never renumber.

## Ranked

### 1. R6 refuses `cargo check` / `cargo clippy` on one package (S, highest value) — DONE 2026-11-30
- Done (`f2076415`, merged `cae276ca`): `cargo check|c|clippy` moved to `NARROWABLE`.
  `-p`/`--package` before any bare `--` narrows it; `--workspace` / `--all` / bare stay R6; `cargo
  build` stays always-R6. `segments` splits outside quotes and falls back to the naive split when
  the scan cannot be trusted: an unclosed quote, a quoted span holding a newline, or `$(` /
  backtick inside double quotes. The review found the `$'..'` and multi-line bypasses before the
  merge. A refused chain says the whole command (N segments) did not run. Tests
  `common/rule_hook::{cargo_check_and_clippy_are_narrowed_by_a_package,segments_split_only_outside_quotes,a_refused_chain_says_nothing_of_it_ran,segments_fail_closed_when_the_quote_scan_cannot_be_trusted}`
  (21 passed). Not decided: whether a workspace-wide `cargo check` should pass R6 (Owner call).
- Rows: #4 #9 #18 #23 #24 #27 #28 #32 #36 #41 #44 #50 #62 #63 #64 #66 #73 #74 (18 rows, all three
  roles, builds .182942 to .002016). In .232140, clippy ran in #81 #86 #89; suspected cause: those
  turns had the suite allowed.
- Evidence: `crates/common/src/rule_hook.rs:99-106` `SUITE_OR_BUILD` lists
  `cargo (build|b|check|c|clippy)`, so R6 fires whatever the arguments are
  ([harness rule hook](harness.md#rule-hook), line 1416). The regex is unchanged since `a3e526d7`.
  `assets/prompts/backend_rules.md:23` says a no-emit typecheck (`cargo check`) and a linter are
  always allowed. The hook and the payload disagree, so briefs ask for a clippy acceptance check
  that the child cannot run.
- Same root, found 2026-11-30: `SEGMENT_SPLIT` (`rule_hook.rs:86`, `&&|\|\||[;|\n]`) splits inside
  quotes. Result: the plain read `grep -n 'clippy\|cargo check' docs/harness.md` was refused as R6
  (`matched: cargo check' docs/harness.md`).
- Fix:
  - Move `cargo check|c|clippy` to `NARROWABLE`. `-p <pkg>` (one or more) narrows it.
    `--workspace` / `--all` / bare keeps R6. `cargo build` stays always-R6.
  - Make `segments` skip separators inside `'…'` and `"…"`.
  - A refused chained command says which segment matched and that the other segments did not
    run (#63).
  - Tests: `common` rule_hook tests. Docs: [harness rule hook](harness.md#rule-hook) classifier
    list.
- Benefit: "compiles" and "no new warnings" acceptance items become verifiable by the child itself.
  The orchestrator stops running lint by hand (#50). This removes the largest single source of
  `partial` reports.
- Owner call: is a workspace-wide `cargo check` also a "read-only check"? The payload text says yes;
  R6's intent says long builds wait.

### 2. Shell default cwd stays on the removed integration worktree (S) — DONE 2026-11-30
- Done (merged `cae276ca`): `terminal::cwd_fallback` runs the command in the nearest existing
  ancestor when the root is gone. That is the ancestor itself when it is inside a git tree, else
  the main checkout for a `<main>-wt` worktree root. The result carries `cwd_fallback`, plus an
  INFO `run_terminal_command: root gone, fell back`. A missing absolute `cwd` argument fails as
  before. `shell_guard::command_dir` uses the same resolver. Tests
  `harness/tools_exec::{a_removed_root_falls_back_to_a_live_dir,bash::a_removed_root_runs_in_the_fallback_dir_and_says_so}`.
  No red run was captured for this half: the tests needed the new function to compile.
- Rows: #37 #75 (builds .230412 and .232140, still live). `merge_main` ends every orchestrated task,
  so every task hits this.
- Evidence: `crates/harness/src/tools/terminal.rs:1058` runs in `ctx.cwd` without checking that it
  exists. The spawn then fails with `Failed to spawn command: … (os error 267)` (`terminal.rs:1000`).
  `tools/notebook.rs:1742` already handles a gone cwd, but only for the notebook's own logic.
- Fix:
  - When `ctx.cwd` is not a directory, fall back to the repo's main worktree, else to the nearest
    existing ancestor. Do this in `run_terminal_command` and in the tools that resolve paths
    against the cwd.
  - The result gains `cwd_fallback`, plus an INFO log line.
  - Test: a removed cwd still runs the command, in the fallback directory.
- Benefit: no dead turn tail after the handover, and no explicit `cwd` needed on every later call.

### 3. rustfmt turns CRLF working copies into LF (S: verify, then docs) — DONE 2026-11-30
- Done: verified in a `$TEMP` throwaway repo (git 2.52.0.windows.1). `w/crlf` rewritten LF and
  `w/lf` rewritten CRLF both `git add` to an LF blob (0 CR in HEAD). An EOL-only flip is clean
  after `git add`. Exception: a lone `\r` makes `text=auto` store the file as `i/-text`, CRs kept.
  That lone CR, not the CRLF write, caused the 2026-11-17 `docs/spikes.md` case (`865f14eb`: 978
  CRLF + 1 lone CR); the lesson is corrected. Lessons:
  [agent-lessons#line-endings](agent-lessons.md#line-endings-most-files-crlf-some-lf) and
  `assets/prompts/sub_agent_rules.md` §Build. No `rustfmt.toml`.
- Rows: #13 #26 #30 #65 #105 #110 (coder and reviewer, every build).
- Evidence (2026-11-30):
  - rustfmt 1.11.0, with its default or with `newline_style=Auto`, wrote 0 CR into a `w/crlf` copy
    of `crates/bot/src/multi_item.rs`. `newline_style=Native` kept CRLF.
  - All 1749 tracked `.rs` files are `i/lf`. Working copies: 1066 `w/crlf`, 683 `w/lf`. Settings:
    `.gitattributes` `* text=auto`, `core.autocrlf=false`.
  - A CRLF-to-LF flip of an `i/lf` file (`docs/llm-feedback-triage.md`) showed ` M` in
    `git status` but an empty `git diff --stat`, so no content change.
  - Agents restore CRLF by hand because [agent-lessons](agent-lessons.md#line-endings-most-files-crlf-some-lf)
    says "Never convert a file's endings".
- Fix:
  - First verify in a throwaway repo: commit an `i/lf` file, flip `w/` to LF, `git add`, and check
    that `git ls-files --eol` still shows `i/lf`. Also test the reverse flip, because that lesson
    records a `w/lf` file committed as CRLF on 2026-11-17.
  - Then add to agent-lessons#line-endings and `assets/prompts/sub_agent_rules.md`: rustfmt
    writing LF over an `i/lf` file is harmless, so do not convert it back. If rustfmt touched a file
    without changing its content, run `git checkout -- <file>`.
  - Not `rustfmt.toml` `newline_style = "Native"`: it would turn the 683 `w/lf` files into CRLF.
- Benefit: drops one manual EOL repair per format pass, and settles the "keep CRLF in the index or
  in the working copy?" question (#65).

### 4. Attestation noise: `::` against `.`, and a wrong "accept refused" line (S) — DONE 2026-11-30
- Done (merged `ecfb7904`): `brief::norm_symbol` folds `::`, `#`, backticks and a trailing `()`
  on both sides. The mismatch trailer now follows `tools/notebook.rs`, and the brief kind decides
  owner against reviewer (`Attestation.reviewer`), not the report's `verdict` field. The review
  caught coder reports that send `""` / `"done"`. The role-coder template states the symbol form
  and the new-side line ranges, with 5 lines of slack. Tests
  `harness/brief::{symbol_notation_differences_are_not_symbol_not_listed,the_mismatch_trailer_matches_what_the_notebook_enforces}`.
- Done #51 (commits `09a86ba2` + `ecfb7939`, merged `77aa59ab`): only an `E<digits>` id the
  system never issued is FABRICATED; `brief::id_tokens` reads ids anywhere in an entry, a defect's
  evidence is one entry, text with no id goes to `Attestation.uncited` (`<n> text entries without
  an evidence id (not checked)`, not a mismatch). Review R1 caught a skipped acceptance exit check
  for an id inside text (`see E2`), fixed in R2. Tests `harness/brief::` 34 passed (4 new). The
  fix chose "text is unchecked" over "every refusal carries an id": a refusal runs nothing, so
  an id would prove nothing. The live symptom recurred 2026-11-30 on the old build: a reviewer's
  defect evidence `diff ... and source read` gave 12 FABRICATED words.
- Rows: #40 #51 #71 #77 (orchestrator and coder, builds .230412 to .232140).
- Residual (snapshot 2, build .190128, after the fix): #119 `line range off` / `symbol not listed`
  still flood correct reports when a coder groups 25 files into two path entries; #134 a coder
  guessed ranges for a large rewritten file. Done (merged `3e67ae9e`): a dir or glob entry covers
  the changed files under it (no per-file not-listed/range/symbol check); a file with > 50% of its
  lines in hunks skips the range check; one line `<n> range/symbol checks skipped (grouped path or
  rewrite)`. Scope and FABRICATED checks unchanged. Tests
  `brief::{a_grouped_entry_covers_its_files_and_skips_are_one_line,a_rewritten_file_skips_the_range_check_a_normal_one_keeps_it}`
  (37 passed).
- Evidence:
  - `crates/harness/src/brief.rs:1061` `symbol not listed` compares against codegraph
    `Type.method` names. brief.rs does not normalise `::`.
  - `brief.rs:1187` appends "accept refused until resolved". But `notebook verdict accept` reads the
    reviewer's attestation (`tools/notebook.rs:103`), and #40 #77 saw accept go through.
  - #51: a cited hook refusal was flagged FABRICATED. #43 says a blocked command did get an id
    (E2). Check which refusal kinds get one.
- Fix:
  - Normalise `::` and `#` to `.` before comparing symbols.
  - Change the line to "the reviewer must pass; accept reads the reviewer's attestation".
  - The role-coder report template states the symbol form (`Type.method`) and the line-range basis
    (new-side hunk lines, #71).
  - Every refusal result carries an evidence id.
- Benefit: fewer `override_reason` accepts, and no revision rounds spent on notation.

### 5. A scratch write in the tree costs a strike, a wrong "restored", then a second strike (S-M) — DONE 2026-11-30
- Done (commit `5e67ebbe`, merged `5f92daf1`): (a) env `SAENGHARNESS_SCRATCH` =
  `terminal::scratch_dir(session_dir)` in every shell, layer 3 allows it for every role
  (`shell_guard::under_scratch`); (b) `undo` re-checks presence on disk (`git::presence_mismatch`),
  a BACKGROUND call's failed or incomplete restore reads `not restored:` (soft, no quarantine);
  (c) `TurnGuard.counted`: turn end restores a counted path without a refusal; (d)
  `sub_agent_rules.md` and the reviewer/scout lines name `$SAENGHARNESS_SCRATCH`. Tests
  `harness/shell_guard::` 48 passed (4 new), `tools_exec::` 59, bot `orchestrator` 41; merged
  harness suite 780 passed. Spec: [orchestrator](orchestrator.md#shell-guard-and-restore).
  Not run: a live slip on a deployed build.
- Rows: #69 #78 #85 #87 #91 #92 #93 #95 #103 (mostly coder, newest build).
- Evidence:
  - The layer-4 restore deletes a new untracked file (`crates/harness/src/shell_guard/git.rs:309`),
    yet #91 still saw the file afterwards. Suspected cause: the BACKGROUND commit still held the
    redirect handle (Windows), so the delete did not stick. Turn-end method A then judged the same
    path again (strike 2).
  - `state_line` (`shell_guard.rs:861`) says "restored" without re-checking the path.
  - No sanctioned scratch path exists. `assets/prompts/sub_agent_rules.md:87` even says "save the
    output to a file and read `$?`", which the guard then refuses inside the repo.
  - 2026-11-30: a redirect into a `$TEMP` probe repo (`f.rs`) was refused at layer 3 for the
    orchestrator (source class), so `$TEMP` is not a safe route for every file class.
- Fix:
  - (a) Env `SAENGHARNESS_SCRATCH` = a per-session directory outside the tree. Layer 3 allows
    redirects under it for every role, including read-only ones. sub_agent_rules line 87 says
    "to `$SAENGHARNESS_SCRATCH`".
  - (b) The restore re-checks the path. If the file is still there, it reports "not restored: still
    open by bg-N".
  - (c) The turn-end check skips a path already counted this turn.
  - Tests: harness shell_guard.
- Benefit: one slip costs at most one strike. One slow test run can be read several ways without a
  rerun (#85: 35 s or more per run). No agent is lost before its report (#78).

### 6. Brief quality on the orchestrator side (S skill text, M check) — DONE 2026-11-30
- Done: skill text `b4e6f447` (`assets/skills/role-orchestrator/SKILL.md` Brief step 1: three
  sub-bullets for write scope, real verify targets, review briefs with the worktree path and the
  coder's report). Check `6693b5ba` (merged `c1e4523f`): `agents::check_brief` refuses a brief
  whose verify runs `cargo test --test <t>` the tree lacks, on `agent` and `send_message`; role
  line and `GUARDS` `brief` text name it. Tests `harness/brief_wiring::` 10 passed (1 new, red
  with the check off); merged harness suite 785 passed. Spec:
  [orchestrator](orchestrator.md#wiring-phase-2). Not checked: write-scope completeness and the
  review-brief shape stay skill text only (no guard).
- Rows: #29 #45 #61 #70 #72 #96. #116 (build .190128): the new check refused a missing target as
  designed; cost one brief round trip. Nit in item 19.
- Evidence:
  - Write scopes missed a doc page (#29 #72) and the route-registry files that a drift test
    enforces (#70: one extra revision round).
  - Verify lines named test targets that do not exist (#45; this repo has one aggregated
    `--test all`).
  - Review briefs had no coder report (#61) and no exact worktree path (#96: the first grep read
    stale code).
- Fix (S): add to the Brief section of `assets/skills/role-orchestrator/SKILL.md`:
  - `files.write` includes the docs page, the README row and any registry a drift test ties to the
    change.
  - Verify commands use real targets.
  - A review brief names the path to read and carries the coder's report.
- Fix (M): the `agent` tool refuses a `cargo test --test <name>` verify line when `tests/<name>.rs`
  is missing.
- Benefit: fewer extra revision rounds and fewer reviews run on the wrong tree.

### 7. Language guard found only after the answer (S, text only) — DONE 2026-11-30
- Done: a `Format and language:` line under the report template of `assets/skills/role-{coder,reviewer,scout,writer}/SKILL.md`
  (English, backticks, 200 letters, else rewrite). `harness --test all -- skills roles system_prompt` 31 passed.
- Rows: #42 #98 (reviewer: a whole report rewritten each time).
- Evidence: `crates/harness/src/run.rs:377` rejects the answer after it is sent. The role skills'
  report templates say nothing about it. The limit is
  `common::policy::language::MAX_QUOTED_NON_ENGLISH` = 200.
- Fix: add one line to each role skill's Report section: quote non-English text only in backticks,
  at most 200 letters in total.
- Benefit: no full rewrite of a report.

### 8. A violation note and a gate card list every path (S) — DONE 2026-11-30 740ffa45
- Done: `common::text::{PATH_CAP, cap_list}` (20 + `(+n more)`) used by `shell_guard::state_line`,
  `policy_guard` (`guard_blocked` `targets` + `targets_more`, warning, `soft_blocks`), bot
  `orchestrator` notice and `turn_notice` union, `live_progress::blocked_line`. Machine records
  (violations.jsonl, soft blocks, `policy_violation` event) keep every path. No per-class grouping
  (`Refusal` holds a flat list).
- Row: #35 (thousands of paths; the gate question was cut mid-list).
- Evidence: `state_line` joins every path (`crates/harness/src/shell_guard.rs:861`).
- Fix: show the first 20 paths plus "N more", grouped by class. Apply this to `state_line`, the
  warning payload and the gate card.
- Benefit: one runaway restore no longer eats the context or truncates the owner's card.

### 9. Very long output lines (S) — DONE 2026-11-30
- Done (merged `a025f112`): stage `LineCap` (`common::efficiency::linecap`, `Config.line_chars`
  2000, 0 = off) for Exec and Search after Filter, before Collapse/Elide: `… [N chars cut]`,
  char-boundary safe, idempotent. Elide reads the capped text, stash gets the raw text. `git
  diff`/`git show` elision marker adds `page: git diff --stat, then git diff <range> -- <path>`.
  Tests `common --test all efficiency` 45 passed, `harness --test all efficiency` 41 passed. No
  test asserts stash content. read_files plain text stays an owner call.
- Rows: #57 #80 #88 #100 #104 #113; elision of long `git diff` (`[elided N lines ... full output:
  <stash>]`, `crates/harness/src/efficiency.rs`) costs a second Read: #120 #124 #127 (reviewer,
  build .190128, 388-498 elided lines). Add to the fix: the elision notice names a paging form
  (`git diff --stat` then `git diff <base> -- <path>`), since a JSON-escaped stash Read costs more
  than a per-path rerun. Not a raised cap: the cap is the token saving.
- Evidence: one doc table row of several thousand characters, or a diff of such rows, dumps tens of
  thousands of characters. The terminal and code_search have no per-line cap.
- Fix: cap each output line at 2000 characters, ending in `… [N chars cut]`, in `run_terminal_command`
  stdout and in code_search lines.
- Benefit: large token savings on doc-heavy repos.
- Owner call (M-L): make read_files return plain text instead of JSON-escaped content. Each `\r\n`
  escape costs tokens on every read, for every agent (#57 #80).

### 10. A pipe hides a failed exit (S) — DONE 2026-11-30
- Done (merged `c63d9926`): `terminal::has_unguarded_pipe` (reuses `rule_hook::segments`) adds
  `exitCode_note` when a `|` outside quotes and no `pipefail` text. Test
  `tools_exec::bash::pipe_without_pipefail_gets_an_exit_code_note`.
- Row: #56 (`exitCode 0` on a run that printed `1 failed`).
- Evidence: `crates/harness/src/tools/terminal.rs:887` reports the shell's real status, which for a
  pipe is the status of its last command. `tools/shell.rs:124` runs `bash -c` without `pipefail`.
- Fix: when the command contains a `|` outside quotes, add `exitCode_note: "last command of the
  pipe; prefix set -o pipefail"`. Not a global `-o pipefail`: `| head` would then report SIGPIPE
  141 on runs that succeeded.
- Benefit: a "tests pass" claim no longer rests on `tail`'s exit 0. This protects evidence integrity.

### 11. A batched `str_replace` with one failed entry looks successful (S) — DONE 2026-11-30
- Done (merged `c63d9926`): `k of n replacements NOT applied: …` leads the message, matched entries
  still applied, description states in-order matching. Test
  `tools_files::str_replace_partial_failure_leads_with_the_not_applied_count` (red first).
- Rows: #31 #46.
- Evidence: `process_str_replace` (`crates/harness/src/tools/edit.rs:747`) applies the entries that
  matched and pushes each failure to `messages`. The result still reads "String replace applied
  successfully." (`edit.rs:817`).
- Fix: when any entry failed, the result's first line is `k of n replacements NOT applied: …`.
  Entries apply in order, so state in the tool description that each entry matches the text the
  earlier entries produced (#46).
- Benefit: no silently missing edit (#31 found it only by a later grep).

### 12. Evidence ids lost after compaction, or never shown (M) — DONE 2026-11-30 3406fed9
- Built per [design](designs/resume-and-evidence-table.md) D2-D4: `compact::append_evidence_block`
  from `run.rs` `push_digest`; `task_output` `evidenceId` (exited with a code only, killed = none);
  `path:N` counted as `file_lines` read evidence.
- Rows: #11 #43 #58 #67 #82 #97 #99 #101 #102 #111 #112 #114 (12 rows, mostly reviewer, newest
  build); #128 (build .190128: still live, a chained call gets one id).
- Evidence:
  - Only `run_terminal_command` results carry `evidenceId` (`tools/terminal.rs:909-933`).
    read_files, code_search and task_output results carry none.
  - Ids live in `<session_dir>/evidence.jsonl` (`brief.rs:642`), but the compaction summary keeps
    only `ran command: …` stubs, without ids or output.
- Fix:
  - (a) After a compaction or rollover, inject the session's evidence table from evidence.jsonl:
    id, command (120 characters), exit code, last decisive line. Cap it at 40 rows.
  - (b) A finished `task_output` carries an evidenceId.
  - (c) Coder and reviewer reports may cite `path:N` for read evidence, as investigate reports
    already do (`f21218f2`, `cac1c3d5`). The report template says so.
- Benefit: citations stay checkable after a compaction, no reruns just to get fresh ids, and fewer
  FABRICATED flags.

### 13. A provider-error death counts as a revision (M) — DONE 2026-11-30 8ba6260e
- Built per [design](designs/resume-and-evidence-table.md) D1: brief `kind: "resume"` via
  `send_message` only, `Item.deaths` (cap `MAX_DEATHS` = 3), digest column `deaths`.
- Rows: #76 #79 #83 #84 #109 (three deaths in one task, newest build).
- Evidence:
  - The run ends on mid-stream provider errors (`error decoding response body`) after the
    `STREAM_INTERRUPTED` recoveries (`crates/common/src/llm/recovery.rs:12`).
  - A role child takes only a brief, and the brief kinds have no resume. So every resume is a
    `revision` with a made-up defect, and it counts toward the cap.
  - #84: the resume brief was built from a stale progress note.
- Fix: add brief `kind: "resume"`, which counts no revision and is rendered as "your previous run
  died on an infra error; run `git status` and `git log -3` first, then continue". The notebook
  shows the item's death count apart from its revisions.
- Benefit: no made-up defects and no cap burn, and the child re-checks the state instead of trusting
  a stale brief.

### 14. Layer-5 ref strikes on builds after the fixes (M, confirm first)
- Rows: #49 (.002016), #106 #107 (.232140). The earlier ref rows are fixed (see Done).
- Evidence:
  - `ref_violation` with `command: None` excuses only `other_worktree` and `main_pushed`
    (`crates/harness/src/shell_guard.rs:482`). That covers turn end, and every BACKGROUND command,
    which is judged at turn end only (`shell_guard.rs:11`).
  - Suspected for #49: the commit ran in BACKGROUND, and the pre-commit gate's check-branch runs
    `git fetch -q origin main` (`xtask/src/check_branch.rs:99`). That moves
    `refs/remotes/origin/main`, which is excused as `remote_not_fetched` only when the command text
    is known.
  - Suspected for #106: another session's merge moved `refs/heads/main` during the child's
    `cargo check`. D1 never excuses main except as `main_pushed`.
  - Unconfirmed: the child session's `policy: refs restored` log line is needed. It is not in
    `%LOCALAPPDATA%\Saengharness\logs\saengharness.log*` (2026-11-30).
- Fix:
  - (a) Judge a background task's ref changes with its own command text, which the bg registry has.
  - (b) The refusal names each moved ref's reflog line (`git reflog -1 --format=%gs <ref>`), e.g.
    `fetch origin main` or `merge <branch>` (#107).
  - (c) Excuse a `refs/remotes/*` move whose reflog subject is a fetch, when the child's command
    is `git commit`.
- Benefit: no lost agent context for refs the agent never moved.

### 15. Clippy: show only warnings on added lines (S-M, after item 1) — DONE 2026-11-30 719b4432
- Done: `cargo xtask clippy-new <pkg> [--base <ref>]` ([dev-scripts](dev-scripts.md#clippy-new)),
  `--keep-going --message-format=short`, base = merge-base with `origin/main`; role-coder skill
  names it. Exit 1 / exit 2 paths are unit-untested (parsing and filter are tested).
- Rows: #81 #86 #89; #133 (24 pre-existing errors on `--all-targets -D warnings`, blame by hand);
  #121 (lib lints hid 9 integration-target lints: two extra 3-min runs).
- Add for #121: the script and briefs pass `--keep-going` (stable cargo flag) so every target
  reports in one run. Until the script exists, briefs give a diff-scoped lint criterion ("no
  warning on a line this commit adds") instead of `-D warnings` on the whole package.
- Fix: `cargo xtask clippy-new <pkg> [--base <ref>]` runs clippy with `--message-format=short` and
  keeps only warnings on lines that `git diff -U0 <base>` added. Document it in
  [dev-scripts](dev-scripts.md).
- Benefit: the "no new warnings" check is one command, instead of matching hunk headers by hand.

### 16. A wrong path guess gets no suggestion (S) — DONE 2026-11-30 645f20d7
- Done: `files::did_you_mean` (`git ls-files`, basename stem substring, max 5) appended as
  `Did you mean: ...` to code_search `Invalid cwd` and to read_files `[FILE_DOES_NOT_EXIST]`
  (edit tools keep the bare marker). Non-git or git failure: old text.
- Rows: #7 #60 #94. Also 2026-11-30: code_search with `cwd` `crates/bot/src/rollover.rs` failed with
  `Invalid cwd`.
- Fix: an invalid `cwd` or path error lists up to 5 tracked files whose name matches the basename
  (`git ls-files '*<stem>*'`).
- Benefit: one call instead of a fresh search.

### 17. Reviewer git limits are not stated (S) — DONE 2026-11-30
- Done: `assets/skills/role-reviewer/SKILL.md` Shell and git step 3 (not `assets/roles/reviewer.md`,
  which holds guard text only): own cwd or the tool's `cwd`, no `cd`/`-C` into another worktree,
  the read-only git forms listed, `merge-tree` named as not to use (writes objects; a conflict is judged from `git diff`).
- Rows: #19 #20 (a strike each).
- Fix: `assets/roles/reviewer.md` lists the allowed read-only forms, run from the reviewer's own
  cwd: `git diff a..b`, `git show <ref>:<path>`, `git log <ref>`. It forbids `-C` or `cd` into
  another worktree. It allows `git merge-tree --write-tree` (writes loose objects only, no ref), or
  states that it is refused.
- Benefit: no strike for a normal conflict probe.

### 18. Persona or style against the report template (S) — DONE 2026-11-30
- Done: the persona overlay already said "your role's rules and report format still hold"
  (`prompt::brief_overlays`); the role-skill `Format and language:` line (item 7) adds that the
  template wins over any style skill or persona. `caveman` left as upstream wording.
- Rows: #59 #90.
- Fix: the persona overlay adds "the report format is the role skill's template; the persona sets
  only the angle", and the style pack says the template's fixed format wins.
- Benefit: the child does not have to guess which format wins.

### 19. Small nits (S each, low value) — DONE 2026-11-30 ed16b65c
- Done: #1 `agent`/`send_message` `aliases() = ["specialty"]` (schema unchanged), conflict refused;
  #54 overlap text names `notebook plan`; #10 ids `bg-<t>-<n>` (`t` = 4 base36 chars of the
  process start second); #116 was already done (`agents::missing_test_target` lists targets).
- #1: accept a top-level `specialty` on `agent` as an alias of `brief.specialty`. The schema
  already puts it inside `brief` (`tools/agents.rs:872`).
- #54: the scope-overlap refusal adds "narrow the active item's scope (notebook plan) or wait until
  it is merged".
- #10: bg ids restart in each turn's process (`tools/background.rs:342`). Prefix them with the turn
  (`bg-<turn>-<n>`).
- #116: the missing-test-target refusal (`agents::check_brief`) lists the targets the tree has
  (`tests/*.rs` stems, `[[test]]` names), so the next brief is right first time.

### 20. Multi-item block on a one-sentence order (S, needs the prompt) — DONE 2026-11-30 4375930a
- Reproduced from the bot log (2026-11-28): `job: start ... preview=# Self-repair` then `items=6`
  (the self-repair skill's numbered steps), and `preview=## Attachment: 01.png` then `items=3`.
- Done: `maybe_inject` skips a self-repair turn (`is_repair_turn`); `detect` stops at the first
  `## Attachment:` line (caption comes first in `attachments::prompt`). A numbered forwarded
  message still counts (it sits before the attachments).
- Row: #39.
- Evidence: `multi_item::detect` (`crates/bot/src/multi_item.rs:103`) counts ordered-marker lines
  outside ``` fences. Suspected cause: a list pasted inside the order.
- Next: get that job's prompt to reproduce it, then exclude quoted or pasted blocks.

### 21. Orchestrator context grows until a mid-task rollover (L) — IMPLEMENTED 2026-12-01 (D1-D4; measured, share target not met)
- Design: [orchestrator-result-digest](designs/orchestrator-result-digest.md) (approved; W1 shipped:
  `brief::result_digest`, one-line evidence, notebook accept note + `view agent full`,
  `[orchestrator] result_digest`). Open: rerun the `main.json` tally on a new build, target
  `task_output` under 10 % (design step 3). Measured: one orchestrator turn's tool results 332 K chars, `task_output` 29 %.
- Measured 2026-12-01 on the new build (exe 02:32, `result_digest = true`), session
  `TH28` `main.json`, tally per owner turn of tool-result chars by tool name:
  - Before (turn 2, pre-digest build): `task_output` 23.8 K of 27.1 K (87.9 %), 3 calls, avg 7.9 K;
    per result `result` 3.3-5.3 K + `attestation` 1.7-6.6 K.
  - After (turn 3, 3-item task, 2 coders + 1 reviewer with a revision): `task_output` 6.7 K of
    30.3 K (22.0 %), 4 calls, avg 1.66 K. `run_terminal_command` 50.7 %.
  - Digest log `op=orchestrator.result_digest` (harness stderr `.job_*.stderr`): raw 1766 / 3233 /
    3128 chars, sent 357 / 359 / 748. `result` field now 0.36-0.75 K.
  - Per-call size fell 4.8x (7.9 K to 1.66 K). Share target (< 10 %) not met: the `attestation`
    field is now the bulk (1.1-1.4 K per call: evidence entries, symbol list, mismatch lines).
    Next lever if wanted: drop the codegraph `symbols (...)` list and clip evidence entries to the
    id + exit + last line in the orchestrator's copy of the attestation.
  - Gotcha: harness INFO logs land in `<session>/.job_<id>.stderr`, not `logs/saengharness.log`.
- Follow-up 2026-12-01 (attestation copy, `Attestation::render_short`/`evidence_short` in
  `brief.rs`): the orchestrator copy drops `symbols (codegraph)` and the evidence command text.
  Measured live 2026-12-01 07:45 on the 07:29 build (session `TH28` turn 6, one
  read-only scout result, foreground `agent` call): tool result 1088 chars = `result` 595 +
  `attestation` 392; no `symbols (codegraph)`, evidence `E1 exit 0: <last line> (verified)`.
  Same-shape results on the old build (scout/reviewer, no diff, no symbols): attestation 521-543;
  coder results with a symbols list: 764-1361. Earlier estimate (turn 4 regex): 1938 to ~1118
  chars for 2 calls. Not measured live: a coder result on the new build (no coder ran since).
  Turn-level share: not measurable on this turn (one call; the turn is the measurement itself).
  Conclusion: < 10 % is not reachable by shrinking `task_output` alone; per call it is now
  ~0.4-0.6 K `result` + ~0.4 K attestation, the floor for a useful digest. The share depends on
  the orchestrator's own `run_terminal_command`/`read_files` (50-75 % of tool chars in every
  measured turn). Target closed as measured.
- Rows: #5 #55.
- Evidence: large agent results pile up in the context: attestation lists (71 mismatches in #71),
  and diffs.
- Partial relief: items 4, 8 and 12. The rest needs a design: an agent-result digest, with the
  notebook as the only state.

### 22. `git commit` with a slow hook hits the 30 s default timeout (S) — DONE 2026-11-30
- Row: #115 (orchestrator, build .190128). The pre-commit `cargo xtask gate` takes 10-30 s; the
  commit timed out, left the file staged only, and needed a check plus a rerun.
- Evidence: `default_timeout_seconds` (`crates/harness/src/tools/terminal.rs:657`) gives 300 s only
  when `RUNNER_PROGRAM` matches; `git` is not in it.
- Fix: treat `git commit|merge|push|rebase` (hooks run) as a runner for the default; test in
  `tools_exec`; update the tool's `timeout_seconds` description text.
- Benefit: every orchestrated task commits; no lost call or half-done commit.
- Done: `git_runs_hooks` in terminal.rs; test `terminal_default_timeout_is_longer_for_build_and_test_runners`
  (tools_exec).

### 23. A child's `cd <own worktree> && git add` costs a strike (S) — (a) DONE 2026-11-30; (b) DONE 2026-11-30 0fc8313e
- Done (b): `r7::own_toplevel`: `cd .` or `cd <absolute git toplevel>` is not a directory change;
  relative targets, any `..` segment (symlink escape, review D1), variables, `cd -`, pushd/popd,
  options still refuse. Lexical compare (case-blind on Windows, msys `/c/`).
- Done (a) (merged `976c4e66`): `assets/prompts/sub_agent_rules.md` says the shell and every tool
  start in the child's worktree, never prefix `cd`, a `cd` in a git command line is refused with a
  strike (R7 `changes_dir`). Review: `harness --test all system_prompt` 15 passed, `bot --test all
  session_rules` 14 passed. (b) open, only if rows recur.
- Rows: #118 #129 #130 (coder strike each; orchestrator added a workaround line to every brief).
- Evidence: `changes_dir` (`crates/common/src/rule_hook/r7.rs:1713`) refuses any `cd` in a child's
  git command line, whatever the target (`ponytail:` comment there names the upgrade). The Bash
  description says commands run "from the project root", so a child does not know its default
  cwd is its worktree.
- Fix: (a) text: `assets/prompts/sub_agent_rules.md` and the brief's cwd line say "the shell already
  starts in your worktree; never `cd`"; (b) code: `changes_dir` ignores a `cd` whose target resolves
  to the run's own toplevel. (a) first; (b) only if rows recur.
- Benefit: one strike and one retry per affected child; drops the brief workaround line.

### 24. CRLF warnings on every git call (S) — DONE 2026-11-30
- Done (merged `98b69d65`): `filters::git::fold_eol` folds both EOL-warning variants into a first
  line `[N CRLF warnings dropped]` in the git status/diff/log filters. Test
  `common/efficiency::git_line_ending_warnings_fold_into_one_line`. Gap closed (merged `d0a4fc64`):
  filter `git_eol` (`filters::git::eol_only`) folds them for `git add|commit|checkout|stash`, other
  lines kept, None without a warning. Test `common/efficiency::git_eol_warnings_fold_for_commit_and_add`
  (red first; 40 passed).
- Row: #122 (also #110).
- Evidence: no efficiency filter drops `warning: in the working copy of '…', LF will be replaced by
  CRLF` (grep over `crates/` finds none).
- Fix: the git filter in `crates/common/src/efficiency/filters/` folds those lines into one
  `[N CRLF warnings dropped]` line. Test in the filter's tests.
- Benefit: less noise on every git result, every role.

### 25. A test filter that matches 0 tests reads as a pass (S) — DONE 2026-11-30
- Done (merged `98b69d65`): `efficiency::compact` appends `cargo::ZERO_TESTS_NOTE` after the
  filter gate (review R1 caught the note dropped by `pays`/`never_worse` on short output), once,
  only for a `cargo_test` command. Tests `common/efficiency::{cargo_test_notes_when_every_binary_ran_zero_tests,cargo_test_note_survives_a_short_output_the_filter_gate_rejects}`
  (39 passed). Reviewer skill: `assets/skills/role-reviewer/SKILL.md` Evidence says a run of 0
  tests is not evidence (2026-11-30).
- Row: #123 (`cargo test -p bot --lib llm_feedback` printed `ok. 0 passed`).
- Fix: the cargo-test efficiency filter appends `note: 0 tests ran; the filter matched nothing`
  when every `test result:` line has `0 passed; 0 failed`. Also the role-reviewer skill: a
  verify that ran 0 tests is not evidence.
- Benefit: evidence integrity; a false green acceptance item is the worst harm class.

### 26. Drift brief names no files; reviewer with no acceptance checks (S, text) — DONE 2026-11-30
- Done (merged `976c4e66`): `notebook::drift_brief` adds a `git diff --stat <base>..HEAD` start line
  and a run-the-touched-packages'-tests / design Verification line; role-reviewer step 3 covers a
  brief with no acceptance checks. Test `harness/merge::a_drift_brief_gets_its_persona_and_the_design_diff`
  (red before, green after).
- Rows: #125 #126 (drift reviewer, build .190128).
- Evidence: `notebook::drift_brief` (`crates/harness/src/tools/notebook.rs:224`) adds the design doc
  and `git diff <base>..HEAD`, but `files.read` stays empty, rendered `(none named)`
  (`brief.rs:577`). `assets/skills/role-reviewer/SKILL.md` step 3 assumes acceptance checks exist.
- Fix: `drift_brief` adds "start with `git diff --stat <base>..HEAD`" and the design's
  Verification commands as context; reviewer skill step 3: no acceptance in the brief, run the
  unit tests of the touched packages (repo done criterion) or state "no checks named".
- Benefit: no guessing; the drift review carries test evidence.

### 27. R7 reads `>=` inside a heredoc body as a redirect (S, new 2026-11-30) — DONE 2026-12-01
- Seen 2026-11-30 (orchestrator, this repo): `python - <<'EOF' ... if i>=0 and j>i: ... EOF` was
  refused as `redirect` on targets `=0`, `i:` (strike 1).
- Evidence: R7 `lex` (`crates/common/src/rule_hook/r7.rs:49`) scans the heredoc body as shell words.
- Fix: skip the body of a quoted heredoc (`<<'X'` / `<<"X"`) up to its terminator line in `lex`;
  test in `crates/common/tests/rule_hook_r7.rs`. Workaround: pass the script through the `stdin`
  key (no shell parsing).
- Done 2026-12-01. As built: `lex` records each `<<`/`<<-` delimiter (quotes stripped) and skips the
  body through the terminator line at the next newline, for QUOTED delimiters only (`'X'`, `"X"`, `E"OF"`, backslash form; unterminated = to end of input; an unquoted body still expands `$(..)`/backticks, so it stays lexed);
  tests `heredoc_*` in `crates/common/tests/rule_hook_r7.rs`.

### 28. cpp rows #16-#70: guards, merge target, rebase, worktree deps (L, new 2026-12-01) — DONE 2026-12-01
- Done: W1-W7 merged on `2026-12-01-144112` (TODO CF section has shas and test counts). Seen live
  while building it: a reviewer's turn-end restore (old build, no compare-and-swap) put back the
  orchestrator's own uncommitted doc edit in the shared tree, row #50 exactly.
- Design: [cpp-feedback-guards](designs/cpp-feedback-guards.md) (W1-W6). Rows below use snapshot
  3 ids.
- Real, high harm: nested worktree `.worktrees/x/` read as an untracked unknown-class dir, restore
  fails (`Access is denied`, `verify: still changed`), strikes 1-3 and quarantine; a restore can
  overwrite another thread's edit (#21 #45 #50; `shell_guard/git.rs` `snapshot`/`restore_path`).
  `merge_branch` / `merge_main {repo}` merge into whatever branch is checked out, then push it
  (#46; `tools/merge.rs` ~197-235, ~722).
- Real: coder `rebase --continue` refused (detached HEAD gives `own` = ""; `targets` read after
  `rebase-merge/` is gone) (#47 #52 #53 #54); orchestrator `checkout`/`switch <branch>` judged as
  a source write (`r7.rs` ~1566, ~1600) (#16 #22 #45); revision brief replaces the write scope
  (#20 #34); `merge_branch` uses the spawn-time branch name (#18); `role_guide` lists no guard
  kinds (#24 #27 #30 #33); cwd refusal suggests `cwd: "new"` for another repo (#49); no deps in a
  new worktree (#19 #35 #51 #55 #57 #63 #66 #67); edit error for a non-JSON `replacements` string
  (#62).
- Text: child commit gate vs the brief's owner order (#31 #48 #64); orchestrator briefs coders to
  run `-C`/`switch`/`branch -m` (#17 #23 #25 #26 #28 #29 #32 #58), rebase before commit (#59);
  reviewer `cd` rule stricter than the guard (#70).
- By design: #44 (non-solo main push, unattended-run D1), #60 (cpp hook needs `master`), #68.
  Covered: #41 #56 (item 9), #43 (item 7), #69 (item 10). Wrong premise: #45 `branch -d`, #61.
  Not Saengharness's: #36 #37 #38 #39 #40 #42 #65.
- Owner gate 2026-12-01 on deps: fastest, least strict = link the main checkout's gitignored dirs.

### 29. cpp 2026-12-02 rows #1-#5: agent brief lost, no owner write grant, loop guard hides cause (M, new 2026-12-02)
- #1 (tool, diagnostics fixed 2026-12-02; root cause unconfirmed): the orchestrator's `agent` calls arrived with no `brief`/`prompt`, 13+
  times. Unknown-key and stringified-args stripping ruled out (`run.rs:840-864`,
  `tools/mod.rs:308-341`). Suspected, not verified (raw `call.arguments` not inspected):
  H1 the model omits the free-form object param; H2 the stream decoder marks a tool call finished
  at the first parsable JSON prefix and drops later deltas with no log
  (`common/src/llm/response.rs:451-455` `is_parsable_json`, `continue` at `:443`). Fix (S-M):
  log a dropped delta (op, call id, bytes) and, in `agents.rs:1245` missing-`brief` error, name the
  keys received. Do first.
- #1 done, diagnostics only: a delta dropped after the call was marked finished logs one WARN
  `op=llm.stream.delta_dropped` (call id, tool, bytes; the argument text is never logged), and the
  missing-task error of `agent`/`send_message` appends `; received keys: [agent, description]` (or
  `none`). Test `common/llm_stream::tool_call_deltas_after_the_first_parsable_prefix_are_dropped`
  pins that the emitted call keeps the first parsable prefix;
  `harness/tools_agents::a_missing_task_error_names_the_received_keys`. H1 against H2 is decided by
  the next snapshot: a dropped-delta WARN for an `agent` call means H2.
- #1 H1 confirmed 2026-12-03 (thread `TH34`, job `b76f4546`, orchestrator on
  `opencode_glm53flash`): trace `traces/job_b76f4546.jsonl` holds 10 `agent` calls with
  `received keys: [agent, cwd, description]` and zero `op=llm.stream.delta_dropped` WARN for pid
  26224, so the model omits `brief` (H2 ruled out). It repeated the same malformed call, then a
  reasoning-only step hit `RecoverySource::OutputLimit`, which is final while the guards are on
  (`recovery.rs` `is_retryable`), and the run ended: `Agent run error: The model ended after
  reasoning without producing a response.` (38 calls, 2.5M input tokens). The one-continuation
  fix is [output-limit-retry](designs/output-limit-retry.md) (built 2026-12-03: one output-limit
  continuation; a run stops after more than 3 consecutive task-less `agent`/`send_message` calls,
  `op=agent.missing_task_stop`; every format error carries `Example of a valid call:`). #1 is
  mitigated by the stop and the example; the model may still omit `brief`.
- #1 recurred 2026-12-03 15:50 after the Part B/C build (thread `TH35`, job
  `baecadda`, orchestrator `opencode_glm53flash`, repo `C:\1\Wrapper`): 4 calls `received keys:
  [agent, cwd, description]`, then `op=agent.missing_task_stop` ended the run (stop works: 4
  calls, not 38). Output tokens prove the brief was never generated (not a decoder drop): the
  first call's step emitted 1408 output tokens, ~1250 of them reasoning (5054 chars) that planned
  the brief; retries emitted 48/65/68 tokens each. The model's own reasoning said "the call went
  out without the brief (truncated)" and resent the same 3 keys, ignoring `Example of a valid
  call:`. Contributing: `brief` in the `agent` schema is `{type: object, description}` with no
  `properties`, and `required` is only `[description]`. Fix options: open owner gate 2026-12-03.
  Opt-out set: `[profile_opencode_glm53flash] orchestrator = false` in `config.example.toml`
  (`Profile.orchestrator`; threads on it resolve Direct); flat brief keys in
  [flat-brief](designs/flat-brief.md).
- #2 (tool, partly fixed): `.patch` is class `unknown`; `main` lets the orchestrator write
  `unknown` since `a35e8b73` ([orchestrator-open-shell](designs/orchestrator-open-shell.md) D3).
  Source writes stay refused by design; a chat or gate answer is no grant. An owner one-off write
  grant is an Owner call (below), not built.
- #3 (friction, fixed 2026-12-02): `efficiency.rs:485` `loop_stopped` cause said only "same arguments N
  times"; `LoopGuard::after` now keeps the first non-empty line of every result that ran (trimmed,
  at most 200 chars, char-boundary safe) and the cause appends `; last result: <line>`. A refused
  call keeps the previous line. Test
  `harness/efficiency::a_loop_stop_refusal_carries_the_last_result_first_line`; the 200-char cap
  (char-boundary safe, multibyte included): `a_loop_stop_cause_caps_the_last_result_line_at_200_chars`.
- #4: summary of #1 and #2.
- #5 (friction, fixed 2026-12-02): a refusal's route said `delegate` (`policy_guard.rs`) even
  after this turn's `agent` calls failed. `TurnLedger::agent_fails` now counts a failed `agent`
  call (its result carries `errorMessage`, `efficiency::has_error_message`) and an `agent` call
  refused before the tool (`Dispatch::Invalid`: unparsable arguments, refused keys) counts through
  `TurnLedger::note_agent_invalid`; `policy_guard::soft_block` at `AGENT_FAILS_GAP` (3) turns an
  orchestrator `next` starting with `delegate` into the `capability_gap` route plus ` (this turn's
  agent calls failed N times)`, one
  INFO `op=policy.route_override reason=agent_fails n=N`; a child keeps `REPORT_BLOCKED`. Tests
  `harness/policy_guard::{a_turn_at_the_agent_fail_gap_routes_the_soft_block_to_the_capability_gap,
  a_turn_below_the_agent_fail_gap_keeps_the_delegation_route,
  invalid_agent_calls_count_toward_the_agent_fail_gap,
  a_childs_soft_block_keeps_report_blocked_after_failed_agent_calls}`.

### 30. Saengharness 2026-12-03 rows #1-#12 (build .100745) (S each) — DONE 2026-12-03
- #2 (fixed, text): tool calls of one step run one at a time (`run.rs` loops `step.calls`); no rule
  said so, and an orchestrator briefed an unneeded race fix. Now stated in
  `assets/skills/role-orchestrator/SKILL.md` Workflow step 3, `assets/prompts/sub_agent_rules.md`
  §Build and [agent-lessons](agent-lessons.md#shell--env-host--a-harness-turn-on-windows).
- #3 (fixed, code): `symbol not listed` was a mismatch on every small change. Now an info line
  `symbols not in report (info): ...` (`brief::Attestation.unlisted_symbols`), not counted in
  mismatches ([orchestrator](orchestrator.md)). Tests `harness/brief::`.
- #6 #11 (fixed, text): `sed -i` / `cat >>` wrote LF into CRLF files and a blanket `sed` hit an
  unrelated struct literal. `sub_agent_rules.md` §Build and agent-lessons: edit source with the
  edit tools only.
- #9 (fixed, code): a brief verify named package `saengharness-harness` (real: `harness`).
  `agents::bad_cargo_verify` (was `missing_test_target`) refuses a `cargo test -p <pkg>` verify
  whose package the tree lacks and lists the real names. Test
  `harness/brief_wiring::a_verify_naming_a_cargo_package_the_tree_lacks_is_refused`.
- #10 (fixed, text): `python3` is the Windows Store stub (exit 49, checked 2026-12-03); `python`
  works. `sub_agent_rules.md` §Build and agent-lessons.
- No change:
  - #1: `Invalid cwd` already names the resolved project root and `Did you mean` (item 16).
  - #4: read_files output form is Owner call item 9; the limit cut is by design.
  - #5: the description says `cwd` takes a single file. Nit: with a file `cwd` the hit shows only
    the basename.
  - #7: write the test before the fix to see it red; breaking production code with `sed` was the
    model's choice.
  - #8: `edit::invalid_error` names each bad `replacements[i].field`. The row quotes no error text,
    so it cannot be reproduced. Recheck only if a row quotes one.
- #12 (fixed, code, 2026-12-03): confirmed: `filters::parse` returns `None` for 2+ segments, so a
  chain (`git add x && git commit -m y`) got no `git_eol` fold. `filters::run` now falls back to
  `git_chain`: every segment git, at least one `add|commit|checkout|stash` = `GIT_EOL`; a pipe or a
  non-git segment = no filter; `parse` unchanged for `is_vcs`/`is_diff_or_show`. Test
  `common/efficiency::git_eol_warnings_fold_for_git_chain_only` (red first).
- Follow-up (2026-12-03): `brief_wiring::a_verify_naming_a_cargo_package_the_tree_lacks_is_refused`
  also pins the attached form (`-pnosuch` refused, `-px` starts).
- Lesson: a read-only reviewer in the orchestrator's tree whose test run is judged to have
  rewritten docs gets those files restored by the guard, dropping the orchestrator's uncommitted
  doc edits (2026-12-03). Commit own doc edits before starting a read-only child.

### 31. saengclaw-agent + cpp 2026-12-04 rows (build .123356) — DONE 2026-12-04 (main `7b68537`)
- saengclaw #1 #6 (fixed, code): a read-only `review`/`re_review` brief of the orchestrator gets the
  owner coder's worktree as cwd plus `Run every command with cwd = ..` and ``Diff to review: `git
  diff <merge-base>..HEAD` `` (`notebook::review_brief`, `agents::review_cwd`); a wrong cwd is
  refused (`review_cwd_mismatch`). Tests `harness/tools_agents::*review_brief*`.
- saengclaw #3 (fixed, code): `.githooks` is `vcs` only as the first root-relative segment
  (`policy/class.rs`); a vendored `.githooks` takes its normal class. Test
  `common/policy::githooks_is_vcs_only_at_the_root`.
- cpp #2 (fixed, code): the suite gate line judged the raw prompt, the R6 hook
  `gate::owner_text`; both read `owner_text` now. Test
  `bot/jobs::the_suite_gate_line_ignores_the_resume_condition_of_a_gate_resumed_prompt`. Not
  confirmed from logs: the cpp thread ran under another bot whose log dir was empty.
- cpp #3: won't fix (see "Not Saengharness's, or by design").
- Not fixed, by design: saengclaw #2 (elided output: the marker names the stash path), #4
  (one-off model JSON fault), #5 (a brief cannot grant `vcs` writes); cpp #1 (`read_files` honours
  per-entry offset/limit; suspected malformed args from the model, unconfirmed).

### 32. all-repos 2026-12-05 rows #1-#49 (build .091437) (S-M each, new 2026-12-05)
Snapshot 5 ids. Confirmed = read in code on `0ea15d0`.
- Done 2026-12-05 (branch `2026-12-05-220500`): #7 #9 #12 #13 #20 (`Scope.literals`, test
  `common/policy`), #32 (`ASK_PROMPT` bullets, test `bot/llm_feedback`), #23
  (`worktree::add_free_name`, 5 attempts, `op=worktree.name_retry`, test `harness/tools_worktree`),
  #10 #29 (`on_report` keeps `accepted` when `git diff --quiet base..report_head`,
  `op=notebook.accept_kept`, test `harness/notebook`), #28 (`one_or_many` takes objects, parse
  error carries line/column, test `harness/brief`), #17 #43 (`role_guide` `Did you mean`, test
  `harness/roles`). Fixed 2026-12-05 (second batch): #31 (`task_output` `progress:
  tool_calls=N edits=M`, test `harness/agent_loop`); #25 (cause confirmed: a `&&` chain of
  `git -C` writes is NOT refused; a `cd`/`pushd` anywhere in the line (`changes_dir`) or a `GIT_*`
  env prefix refuses every git write segment; the refusal now ends `[segment: ...]`, guard
  unchanged, test `common/rule_hook_r7::full_shell_chain_names_the_tripping_segment`); diff page
  hint for chained/piped `git diff`/`show` (`filters::has_diff_or_show`, caps unchanged); #18 #19
  (refused merge runs `git merge --abort`, no staged leftovers); #22 (own non-main branch rebase
  onto a trusted ref exempt); node_modules docs hint. Open: owner-call rows below.
- Do, no downside (value order):
  - #7 #9 #12 #13 #20 (rule, highest harm: 4 agents, 3 revisions; confirmed): a `files.write`
    entry with `[..]` (Next.js `app/[id]/`) goes straight into `GlobBuilder`
    (`common/src/policy/guard.rs:97` `Scope::parse`), so `[id]` is a character class and never
    matches the literal path; `brief.rs:1695` `glob_matches` reuses it. Fix (S): a literal
    equality match before the glob (or `globset::escape` for entries with no `*`/`?`). Test: a
    scope `app/[id]/page.tsx` allows that path.
  - #32 (rule, confirmed): `bot/src/llm_feedback.rs:58` `ASK_PROMPT` holds `1.`-`4.`, so
    `multi_item::detect` counts 4 items and `jobs.rs:1805` injects the multi-item block into the
    feedback ask. Fix (S): bullets in `ASK_PROMPT`, or skip `maybe_inject` for the ask. Test:
    `detect(ASK_PROMPT) == None`.
  - #23 (tool, confirmed): `harness/src/tools/worktree.rs:248` `ponytail:` says name check then
    `worktree add` is not atomic; a concurrent spawn in another thread hit it. Fix (S): on `a
    branch named .. already exists`, retry with the next free second (bounded, e.g. 5).
  - #10 #29 (friction, confirmed): `tools/notebook.rs:1116` `on_report` sets `reported` on every
    non-reviewer report, so a commit-only revision drops `accepted` and `merge_branch` refuses.
    Fix (S-M): keep `accepted` when the report's diff against the accepted review's head is empty
    (only the commit moved). #10's scope half needs no change: `LEASE_FREE` (`notebook.rs:38`)
    already frees an accepted item's scope.
  - #28 (tool): `brief.rs:251` `one_or_many` takes a string or a string list only; an object
    fails the whole `SAENGHARNESS_REPORT` and the attestation cites zero evidence. Fix (S):
    accept a single object / object list where evidence is read, and name the failing field.
  - #17 #43 (tool): `role_guide` with an unknown action returns the whole guard-kind catalog.
    Fix (S): return the nearest kind(s) (substring/edit distance), e.g. `shell:symlink` ->
    `shell:write_class`.
  - #31 (friction): a background coder read for 90 min with zero edits; `task_output` showed
    nothing. Fix (S): `task_output` adds the child's tool-call and edit counts. Watchdog for zero
    edits after N calls: M, later.
  - #25 (rule, unconfirmed cause): an `&&` chain of two `git -C <main>` writes got
    `full_shell_form` while the same commands alone ran. `r7.rs` `hit_in`/`full_gate` refuse on
    `moved`/env redirect; root cause not traced. Fix (S): repro first; at least name the segment
    that tripped in the refusal.
- Do, with a trade-off:
  - #2 #37 #38 #41 #44 #45 (6 rows, most frequent): `common/src/efficiency/elide.rs` keeps
    head 40 + tail 30 lines; `PAGE_HINT` is added only when `filters::is_diff_or_show` parses a
    single segment, so a chained or piped diff gets no paging hint. No-downside part: hint for
    any command holding `git diff`/`git show`. A larger cap for diffs costs tokens: owner pick.
  - #22 (rule): orchestrator `git rebase origin/main` on its own work branch refused as a code
    write, though AGENTS.md prescribes it for a `check-push` behind. Fix: exempt a rebase of the
    own non-main branch onto `origin/main` like the merge/reset trusted-ref exemption. Loosens
    the guard slightly.
  - #18 #19 (rule): a guard restore mid-merge leaves the index staged without `MERGE_HEAD`.
    Fix (M): on a refused merge either `git merge --abort` fully or keep `MERGE_HEAD`.
  - #15 #16 #21 #36 (friction, saengcloud): no `node_modules` in a child worktree.
    `.worktreeinclude` entry `node_modules/` links it (`common/src/worktree_include.rs`, item 28
    D6); that repo likely lacks the entry. Docs hint in [worktrees](worktrees.md) costs nothing;
    auto-linking without the entry links what a repo did not ask for. Docs hint done
    (2026-12-05, [worktrees](worktrees.md#dev-in-a-worktree)).
- Owner call: #26 #34 #48 (commit order written in a brief counts as the owner's order for the
  commit gate: saves 2 revision rounds, but lets an orchestrator claim the owner's word); #11
  (`read_url` on loopback when the owner names the URL: SSRF surface).
- No change:
  - Done in item 31: #1 #3 #6. By design in item 31: #2 (marker names the stash), #4, #5.
  - #30 #39 #40 #46 #49: sync-docs guard, won't fix (owner 2026-12-04, see Not Saengharness's).
    Possible nit: the prompt names what armed it.
  - #42: a child's `git -C` into another tree is the orchestrator's by design; brief it to run
    the cleanup itself. #11 (dev server killed at turn end): by design; escape since 2026-12-06: keeper (docs/keeper.md).
  - #14: a doc outside the write scope is a `Blocked:` report, as designed; text nit only.
  - #27: one worktree shared by three items is misuse (one item per worktree).
  - #8: suspected covered by item 2 (shell default cwd); recheck only if it recurs.
  - #24: pipefail strictness is correct; the reviewer's own pipe. #33: covered by item 8.
  - #35 #47: low value.

### 33. saengharness 2026-12-10 rows #1-#13 (build .121321) — DONE 2026-12-10 (main `4bd2aa6`)
Design [feedback-1210-fixes](designs/feedback-1210-fixes.md). Confirmed = read in code on `97b4496`.
- Fixed: #1 (shell passes hook-only `SAENGHARNESS_HOOK_IN_PLACE`, not `SAENGHARNESS_WORKSPACE`; the
  row's "scrub every SAENGHARNESS_* var" fix would have broken the in-place check-branch exception);
  #2 (no approved design = no drift review, in place too, owner gate 2026-12-10; the row's other claim
  is wrong: `handover_blocker` already skips drift items, a drift item needs no accept); #9 #10
  (not-found error: literal `\n` hint + `File EOL:`; no auto-unescape, a guess could edit the wrong
  place); #8 #13 (`-r` no-op, `-o` explicit error, description line); #11 (warning per missing
  concrete `files.write` path; no refusal, new files are legal; no auto-widened scope);
  #6 #7 (read_files description names the outline; no gate opt-out, it would always be taken).
- Rejected: #3 (write_file is create-or-replace by contract; an overwrite flag breaks callers);
  #4 (str_replace already returns `replaced` line numbers; the model wrote a wrong newString);
  #5 #12 (`recover_string_replacements` already parses JSON strings and leaked `"oldString">`
  markup, `old_string`/`new_string` already aliases; more guessing risks wrong edits).

### 34. saengharness 2026-12-10 rows #1-#7 (build .184928) — DONE 2026-12-10 (main `79d5c38`)
Export `feedback-saengharness-20261210-1920.md` (7 rows, ids of that export; orchestrator Opus 5.5,
coder/reviewer Sonnet 5.5, in-place thread). Code refs checked on `main` `3e7ae93`+ (2026-12-10).
Design [feedback-1210b-fixes](designs/feedback-1210b-fixes.md).
- Fix: #1 #6 (one cause, P1). `shell_guard.rs::judge_call` diffs the whole tree before/after one
  command and blames every changed path on the caller; in place another agent's concurrent write
  (orchestrator `write_file` beside a read-only child, #1; a coder's edit beside a reviewer, #6) is
  struck and restored. `git.rs::restore` deletes a path absent in `pre` (untracked new file): #1 lost
  a design doc. `orchestrator.md` (shell guard, orchestrator side) names only the orchestrator's own
  git commands as a known gap, not its file tools. Design D1 (no restore-delete of an untracked
  file in place) + D2 (session write ledger excused from other agents' diffs).
  Rejected part of #6: skip the guard for "read-only utilities"; a whitelist is bypassable
  (`sed -i`, `awk` with `>`, `xargs`) and does not fix #1 (the child's command wrote nothing).
- Fix: #4 #7 (S). `edit.rs:301` says only "is a string that is not a valid JSON array". The
  recovery part of the row is already done: `recover_string_replacements` (`edit.rs:181`) parses a
  valid JSON string (item 33 #5 #12), so these strings were broken JSON. Design D3: name the
  `serde_json` error (line, column, char) and say that `Edit` and `str_replace` are the same tool.
  No auto-repair of broken JSON (a guess could edit the wrong place).
- Fix: #2 (S-M). `tools/agents.rs:586-658` returns on the first failed check (`unwritable_scope`,
  `notebook::brief_check` scope overlap, `bad_cargo_verify`); each refusal costs one re-send of the
  whole brief. Design D4: run the independent checks and refuse once with every reason. Deferred:
  plan-time warnings in `notebook plan` (needs the tree and test targets at plan time).
- Partial: #3. Fix the attestation part: in place, `brief.rs::attest` reports `not listed` /
  `out of scope` for paths staged by earlier accepted items. Cause suspected, not confirmed: in
  place the base is the spawn snapshot (`agents.rs` `agent_base_tree`, editor lock `base_tree`),
  which already holds earlier items' changes; a revision round whose base predates another item's
  accept (or a snapshot taken before that item's staging) would list them. Design D5 confirms
  with a test first. Rejected: running the repo's pre-commit gate at the
  coder's turn end (repo-specific command in a repo-agnostic harness, slow `check-tests`); the brief
  text route is already in [agent-lessons](agent-lessons.md) (session 2026-12-10, commit-gate checks
  for coder briefs).
- Rejected: #5. The elision notice already names the stash file and says "read it with read_files
  offset/limit" (`common/src/efficiency/elide.rs:75`); `harness/src/efficiency.rs::stash_dir` uses the
  parent thread's dir so a child may read it. A bigger inline limit only costs context. Optional
  wording nit: say the stash path is readable by every role.

## Owner call
- Item 29 #2/#4: an owner-approved one-off source write by the orchestrator (an approval-card key
  for `write_file`/`str_replace` on one path). Today code goes to a coder only; open-shell D3 kept it.
- Item 1: is a workspace-wide `cargo check` allowed under R6?
- Item 5: answered 2026-11-30 by the owner's order (every role may write `$SAENGHARNESS_SCRATCH`).
- Item 9: should read_files return plain text?
- #52: `docs/openapi.yaml` is `schema` class (`crates/common/src/policy/class.rs:261` checks
  `openapi.` before the `docs/` rule), so the orchestrator cannot edit it. Keep it schema (the
  binary embeds and serves it), or class `docs/openapi.*` as docs.
- #53: session reuse rules (a fresh reviewer for a replacement item, no `send_message` to a closed
  agent) work as designed. Loosening them is the owner's call.

## Done or stale (no work)
- #3 #8 #17 #33 #34 #38: layer-5 false strikes from another session's refs, the unborn HEAD, the
  `hash-object` pipe deadlock. Fixed 2026-11-28 (`106a9886`, `c180eedf`, `a067387c`, `49c453ff`;
  TODO CG.6), after builds .182942 and .230412.
- #6: the reviewer could not run tests because they write the build dir. Later reviewer rows ran
  `cargo test` (#56 #68 #79), since gitignored writes are not judged (`shell_guard.rs:9`).
- #2: the refusal already names `reason` (`tools/notebook.rs:658`, since `2341f52f` 2026-11-26).
- #12 #108: the `stdin` key already takes a script body without shell quoting. Using a heredoc was
  the model's choice.
- #48: wrong premise. Matching runs on CRLF-folded text (`tools/edit.rs:745`), so match strings
  need no `\r\n`.
- #15 #21 #25: cargo takes one positional filter, which is cargo's own rule. Briefs now say "pass
  several after `--`" (#68).
- #22: the suite was allowed that turn. The turn's suite-gate line is the source of truth.
- #131 #132: a Python rewrite through `stdin` broke escapes and endings; the edit tool matches on
  CRLF-folded text (#48) and batch edits exist. Model's choice, as #12 #108. Suspected, not
  verified: a file with mixed CRLF/LF inside one file; recheck only if a row shows the edit tool
  itself failing.
- #117: `merge_branch` already reports the worktree `removed`; diff the range from the own tree.

## Not Saengharness's, or by design
- #16 `rev` is missing in Git Bash. #14 the cwd resets per call. #47 code_search caps at 250 (narrow
  the glob). #68 compile time.
- cpp 2026-12-04 row #3 (sync-docs guard fires although docs were already touched in the same change): won't fix, owner 2026-12-04. The guard stays armed on code changes alone and does not check docs, because a small doc touch must not let a change skip the full docs pass and miss the important facts. A `docs_touched` exemption was built and reverted the same day.
