# Orchestrator shell open: code guard on file tools only, full_shell = approve everything

Status: rev 2 approved 2026-12-06 (owner: also sync the role .md rules with the guardrail); implemented 2026-12-07 (W1 code `r7.rs`/`shell_guard.rs`/`run.rs`, W2 texts in `assets/roles/orchestrator.md`, `assets/skills/role-orchestrator/SKILL.md`, `config.example.toml`, `docs/orchestrator.md`), drift review pass, merged to main `761d0e6`. Removed: `ask_command`, `before_call_approved`, `remote_main_violation`; `shell/git.rs` needed no change.
Live check 2026-12-07 (bot `v2026.12.06.234945`): `echo probe > fullshell-probe.txt` kept, no strike, INFO `what=shell_write paths=["fullshell-probe.txt"]`; an `echo` holding the d-word ran with INFO `decision=auto kind=shell:deploy`. Both lines are in `<data>/sessions/<cid>/.job_<id>.stderr`, not `logs/saengharness.log`.

Owner answers (gate 2026-12-06):
- rev 1: (1) exempt file writes that come from git; (2) `[orchestrator] full_shell` default true, and true = everything approved, no exception; (3) everything else as today.
- rev 2: the orchestrator's "no code" guard should block the direct file-write tools, not shell commands.

Current rules: [orchestrator.md "Shell guard and restore"](../orchestrator.md#shell-guard-and-restore).

## Evidence: how coders write code
- Source: events.jsonl of 41 coder sessions in `%LOCALAPPDATA%/Saengharness/sessions/*/agents/`, measured 2026-12-06.
- Tool calls: `code_search` 341, `run_terminal_command` 311, `str_replace` 282, `read_files` 240, `write_file` 23.
- File edits: about 305 go through the file tools (`str_replace` + `write_file`). About 11 go through the shell: `cat >> f <<EOF`, a `python - <<EOF` with `open(..)`, or `sed -i`.
- So about 96% of code writes use the file tools. The shell is mainly for tests, builds and git.

## Goals
- G1: the orchestrator's code guard lives on the file tools only. `write_file` / `str_replace` on a
  code-class path (`source`, `test`, `script`, `build`, `schema`, `ci`, `frontend_asset`, `secret`,
  `vcs`, `agent_state`) stay refused with a strike, as today (`[guard: file_write]`).
- G2: with `full_shell = true`, `run_terminal_command` of the orchestrator is not judged by file class:
  - layer 3 has no class hit;
  - layers 4-5 do no restore and give no strike for anything the shell changed;
  - git and non-git commands are treated alike.
- G3: with `full_shell = true`, every approval kind runs at once, with no card, no `[NO_DECISION]` and no strike. The kinds:
  - `shell:deploy`, `shell:force_push`, `shell:push_main`, `shell:push_main_non_solo`;
  - `shell:main_rewrite`, `shell:symbolic_ref`;
  - `shell:full_shell_form`: `cd`+git, `GIT_*` env, `-c`, alias, `xargs|find`+git, `send-pack`.
- G4: `full_shell` stays one key, default `true`; `false` = today's guards unchanged.

## Non-goals (unchanged)
- Child roles (scout/coder/reviewer/writer) keep every guard. Their shell is still class-judged.
- The `file_write` guard on the file tools, `file_read` (secret), tools list, brief guard, worktree guard, `merge_branch`/`merge_main`/notebook/handover rules.
- Rule hook R6. R4/R5 are already skipped under full_shell.

## Design
### D1 orchestrator shell unjudged (G2)
- Layer 3 (`common::rule_hook::r7::shell_write_hit_full`): for the orchestrator with full_shell, return no class hit.
- Layers 4-5 (`harness::shell_guard` `before_call` snapshot, `judge_call`, restore, the turn-end catch for paths changed by the shell): skip them for the orchestrator with full_shell. Keep one INFO per call, `op=orchestrator.full_shell what=shell_write paths=[..]` (cap 20, `more=<n>`), so the log still shows what the shell changed.
- Turn-end catch for edits the file tools could not make: the shell's changes no longer count as violations.

### D2 approve all (G3)
- `shell_guard::ask_key` / `run.rs` dispatch: full_shell on and a refusal with a `kind` returns run-now (as `Granted`, no card, no header).
- Log INFO `op=orchestrator.full_shell decision=auto kind=<kind> cmd=<redacted 200>`.
- `remote_main_violation` (layer 5) is skipped under full_shell.
- `bypass_approval_wait` no longer matters for shell kinds; it still covers other approval cards.

### D3 prompt text
- `assets/roles/orchestrator.md`:
  - the `[guard: shell]` line, with full_shell on: the shell runs any command (git included, force push, reset main, deploy) with no card and no strike;
  - code files are still written only by a coder: never write code through the shell (redirect, `sed -i`, interpreter, `git apply` of your own patch);
  - the `[guard: file_write]` line unchanged.
- `assets/skills/role-orchestrator/SKILL.md` "Shell and git": same rule, short.
- `config.example.toml` `full_shell` comment: "true = the orchestrator's shell is not judged by file class and every approval kind runs with no card; code writes stay blocked on write_file/str_replace only".

## Risks (owner accepts by approving)
- Shell loophole: the orchestrator can write code through the shell (`cat > src/x.rs`, `sed -i`, `git apply`, `git checkout -- src/`) and skip the coder and the reviewer. Only the prompt stops it. Coders do this in about 3% of their edits, so a model will reach for it sometimes.
- Irreversible actions run with no card: force push to main, `reset --hard` main, `filter-branch`, `branch -D`, `cargo xtask` + the d-word. "Owner only: that xtask" (AGENTS.md) becomes a prompt rule only.
- Lost commits: recovery is `git reflog` on the local clone only. A force-pushed remote has none.
- Audit: the INFO log `what=shell_write` is the only record of shell edits.

## Implementation plan
1. W1 (coder): D1 + D2.
   - Files: `crates/common/src/rule_hook/r7.rs`, `crates/harness/src/shell_guard.rs`, `crates/harness/src/shell_guard/git.rs`, `crates/harness/src/run.rs`.
   - Tests: `crates/common/tests/rule_hook_r7*.rs` (`full_shell_*`) and harness tests (`shell_guard`, `--test rule_hook`).
   - Cases, all for the orchestrator with full_shell on:
     - `git reset --hard` and `sed -i src/x.rs` run, with no restore and no strike;
     - the kinds deploy, force_push, main_rewrite and full_shell_form run with no ask;
     - `write_file src/x.rs` is still refused.
   - Cases outside it: a coder's `sed -i` outside its scope is still refused, and full_shell off gives today's result.
2. W2 (coder, after W1): D3 text in `assets/roles/orchestrator.md`, `assets/skills/role-orchestrator/SKILL.md`, `config.example.toml`, `docs/orchestrator.md` (Shell guard section), plus the role prompt tests that pin those lines.
3. Drift review, then merge_main.

## Verification
- `cargo test -q -p common --test all -- rule_hook_r7` (or the target that holds the r7 tests)
- `cargo test -q -p harness --test all -- shell_guard` and `cargo test -q -p harness --test rule_hook`
- `cargo test -q -p harness --test all -- roles system_prompt`
