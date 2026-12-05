# rule-check

Post-turn audit of the owner's rules. `crates/bot/src/rule_check.rs`; wired in
`crates/bot/src/jobs.rs` `run_job`.

## Flow
- Before the turn (`run_job`, after the rule-hook context): `RunBackend::rule_check_trailer()`
  (`Backends::rule_check_trailer`, `crates/bot/src/backends.rs`) is `None` when
  `SAENGHARNESS_RULE_CHECK` is off; the pending repo, when it is a dir, gets
  `rule_check::Baseline::capture` (HEAD + working diff via `common::codegraph::diff`, plus line
  counts of untracked `.md`/source files) in `spawn_blocking`.
- After the turn, only when it did not error: a detached `tokio::spawn` runs `check_turn` in
  `spawn_blocking`, reads the trace `memory::experience::trace::trace_path(feed.traces_dir(), id)`
  (no feed = no trace = R5/R6/P6/P7 see no calls), logs INFO `rule check: clean|found`, posts
  `notice(job_id, &findings)` via `held_notice::post` to the job channel. WARN on a failed
  check or send. Every job is checked, continue/nudge turns included.

## Rules (`Finding.rule`, sorted)
- R1 final reply not Thai: ≥40 Thai+Latin letters in prose (code, URLs, `SAENGHARNESS_*` marker lines
  stripped), Thai share < 30 %.
- R2 polite particles ครับ/ค่ะ outside code.
- R3 a commit since the baseline lacks any line of the configured trailer. Off when
  `SAENGHARNESS_RULE_CHECK_TRAILER` is blank (default).
- R4 commit since the baseline in a repo that is not solo (`rule_hook::not_solo_reasons`), unless
  the owner asked (`rule_hook::asked_commit`). Owner emails (design `docs/designs/owner-emails.md`
  D1/D3): `owner_emails` table of bot.db (repo path -> lowercase emails, `bot::owner_emails`), read into
  `rule_check::Baseline.owner_emails` at turn start; `not_solo_reasons(repo, owner)` counts all owner
  emails as ONE author. More than 25 authors (`MAX_OWNER_AUTHORS`): the set is ignored, reason
  `ผู้เขียน N คน (เกิน 25)`. `rule_hook::Context.owner_emails` (serde default empty) carries the set to the
  hook exe and the harness; the harness (`shell_guard::solo`, `tools::merge`) reads it from the file named
  by env `SAENGHARNESS_RULE_HOOK` (`rule_hook::env_owner_emails`; missing = empty set, WARN
  `op=owner_emails.context_missing`). Addresses are never logged. Card: `owner_emails::card`/`ask` (select, custom_id `saengharness:emails:pick:<repo_slug>`, KIND `emails`, routed in `router.rs` -> `Router::owner_emails`, owner-only) posts at repo bind in `jobs.rs` (after `save_pending_repo`) only when `needs_ask`; more than 25 authors = no card. A pick saves (`click`, picks filtered to the git-log authors) and the card becomes the confirmation reading `load`. `!emails` (dispatch) posts it again whatever `needs_ask` says. Turn prompt gets `[Owner emails for this repo: a, b. Commits by these count as one contributor.]` (`prompt_line`, only with a non-empty set; next to the suite gate line). Payload Commits rules (`assets/prompts/backend_rules.md`, `sub_agent_rules.md`) say listed emails count as one contributor.
- R5/R6 from `rule_hook::command_hits` over the trace's Bash commands: destructive git (push is
  exempt in a solo repo), full suite/build without the owner asking.
  R6 narrowing (`rule_hook::is_full_suite_or_build`): `npx tsc` with an arg equal (ASCII
  case-insensitive) to `--noEmit` or `--noEmit=true` is a no-emit typecheck, not full; `npx tsc`
  without it and without a `.ts`/`.js` file arg stays full; bare `tsc` (no `npx`) is unmatched.
  Owner asked (`ASKED_SUITE`, whole English words): `test`/`build`/`compile` forms plus `tsc`,
  `typecheck`, `type-check`, `lint(s|ed|ing)`; Thai `เทส`/`บิลด์`. `typescript`/`linter` do not count.
- R7 ≥ 30 added source lines, `docs/` exists, no `.md` changed or untracked.
- R8 added `.md` lines (tracked diff + new untracked) with Thai share ≥ 30 % (first 5 files).
- P6 skill claimed without a matching call; placeholder text (`lorem`, `TBD`, ตัวอย่างประกอบ) in prose
  unless admitted.
- P7 done claim ("แก้แล้ว", "fixed") after the last `Edit`/`Write` of a code file with no passing
  test/build/push/curl after it; evidence `“<claim>” — ไม่มี test/build/push ที่ผ่านหลัง \`<tool>\` (<file>)`.

## Notice
- `notice(job_id, &findings) -> Option<held_notice::Notice>`: empty findings = `None`; else
  `Notice::detail` orange (`0xE67E22`), headline `⚠️ backend ไม่ทำตามกฎ <n> ข้อ (job <id>)`, body
  `format_report` (`❌ **R1** <title> — <evidence>` per line), folded behind ดูรายละเอียด
  ([held-notice](held-notice.md)); expanded body split by `out::embed_parts`, never truncated.
  Normal channel message, never ephemeral.

## Settings
- `SAENGHARNESS_RULE_CHECK` / `SAENGHARNESS_RULE_CHECK_TRAILER`: [config](config.md).

## Notes
- R3 trailer is a setting (repo rules may forbid a trailer), blank = off.
- R8/R7 also read untracked files created during the turn (≤200 files, ≤512000 bytes each), minus
  their pre-turn line counts.
- P7 exit-code match accepts compact JSON (`"exitCode":1`).
- `is_source_path` is a private copy; M6.7 (sloppy guard) owns the canonical one.

## Tests
- `cargo test -p bot --test all rule_check::` (65).
- Smoke S6.7: `tests/smoke_rule_check.rs` ([smoke-checks](smoke-checks.md)).
