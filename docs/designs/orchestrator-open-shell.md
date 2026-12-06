# Design: orchestrator open shell, approval for dangerous commands, strike floor 7, shell fallback order

Owner request 2026-12-02 (Anvil backend):
1. Raise the strike floor (block/strike limit) to at least 7, orchestrator and children.
2. The orchestrator may do almost anything a sub-agent role cannot: run any command (git
   first); dangerous commands are not refused but wait on the owner's approval card.
3. Its file tools (`write_file`/`str_replace`) may write any file except code files.
4. Every Anvil agent (orchestrator and children) runs its terminal in the first shell found:
   Git Bash, then `bash`/`sh` on PATH, then PowerShell. Env `SAENGHARNESS_SHELL` is removed.
5. Git Bash missing: install Git for Windows headless, automatically.

Revision 2 (owner answer to the design gate, 2026-12-02): shell order and its scope, env removal,
auto-install, file tools opened.
Revision 3 (owner, 2026-12-02, option B): the orchestrator's shell may not write code files either;
the existing layer 3-5 checks keep refusing the code classes, every other class is open.

## As built (2026-12-02, drift review DRIFT/R1)
- No `Refusal.approvable` field: `run.rs` derives the card key from the layer-3 refusal's kind via
  `shell_guard::ask_key`; a class refusal has no kind, so a code write never becomes a card.
- Key shape `shell:<kind>-<12 hex>` (passes `common::approval::is_valid_key`): approve-for-session
  persists for that exact command text only.
- New kind `shell:main_rewrite` (reset/rebase of main under `full_shell`), registered in
  `GUARD_ROUTES` as owner-only; it was mislabelled `shell:force_push`.
- `STRIKE_FLOOR` is one const per crate (`harness::policy_guard`, `bot::harness`; bot does not
  depend on harness); tests pin both to 7.
- winget is resolved through `Program::McpServer` (path or PATH+PATHEXT search; no `Program::Winget`).
- D2 "`full_shell = false`: today's behavior bit for bit" is amended: the shell guard reads the same
  `may_write` matrix as the file tools, so with `full_shell` off the orchestrator's shell may also
  write `unknown`-class files (D3 holds in both modes; shell and file tools agree). The rest of
  the off mode (git rules, refusals instead of cards) is unchanged.
- Open nits: role_guide `GIT_ALIASES` `rebase` row omits `shell:main_rewrite`; the layer 4-5
  `refusal_action` reason fallback maps a rebase-on-main to `shell:push_main`.

## Evidence (traced on `main` 2026-12-02)
- Strike limits: `crates/harness/src/policy_guard.rs` `STRIKES_BEFORE_OWNER = 3`,
  `CHILD_STRIKES_DEFAULT = 5`, `parse_strikes`/`parse_child_strikes` clamp `1..=100`; the bot passes
  `[orchestrator] strikes_before_owner` / `child_strikes` through `crates/bot/src/harness.rs:224-232`
  and `crates/bot/src/backends/harness_turn.rs:1009` (`.int(key, 1, 100)`); `config.example.toml`
  `[orchestrator]` has 3 and 5.
- Shell guard: `crates/harness/src/shell_guard.rs` `before_call` (layer 3, R7 via
  `common::rule_hook::r7::shell_write_hit_full` when `full_shell`) and `after_call`
  (layers 4-5: `judge_call` class diff + restore, `remote_main_violation`). Under `full_shell`
  the orchestrator is still refused: the `deploy` word, force/destructive push of main or of an
  unknown destination, push of main in a non-solo repo, reset/rebase on main, `branch -D main`,
  `filter-branch`/`filter-repo`, locked config keys (`alias.`/`remote.`/`url.`/`push.`/`branch.`/
  `include`/`core.worktree`), git redirected by `cd`/`GIT_*` env, `send-pack`/`http-push`/
  `subtree push`, plus every class deny (a shell write to source/test/script/build/CI files).
- File tools: `policy_guard::judge` (role x class matrix, `common::policy`); the orchestrator may
  write `config`, `docs`, `plain_text` only. Classes: `common::policy::class::Class`.
- Approval card: `crates/harness/src/approval.rs` `Gate::ask(key, tool, preview, reason,
  do_instead)` -> `Granted | Approved{session,..} | Refused(text)`; unattended turns never wait
  (`approval_timeout cause unattended`); used today from `run.rs` `call_tool` for listed
  `tool:<name>` keys and from `request_tool`. Bot card: `crates/bot/src/approval_card.rs`.
- Shell pick: `crates/harness/src/tools/shell.rs` `detect`: env `SAENGHARNESS_SHELL` forces one; else
  Git Bash (`Program::GitBash`, `common::process::program::git_bash`: `SAENGHARNESS_GIT_BASH_PATH`,
  beside `git`, `%ProgramFiles%`/`%ProgramFiles(x86)%`), else (Windows only)
  `Program::TerminalShell` (pwsh, else powershell). One pick per process (`OnceLock`).
  `SAENGHARNESS_SHELL` users: `shell.rs`, `crates/harness/tests/tools_exec.rs`,
  `tests/smoke_harness_shell.rs`, `docs/harness.md`, `docs/config.md`, `docs/smoke-checks.md`.
- winget install precedent: `install.ps1` step 1 (`winget install -e --id Git.Git`).

## Goals
- G1 Both strike limits have a floor of 7: default 7, a configured value below 7 reads as 7.
- G2 Orchestrator with `full_shell = true`: every shell command runs, except (a) a write to a
  code-class file, refused as today, and (b) the dangerous set (D2), which raises one approval
  card and runs only on the owner's approve.
- G3 Orchestrator file tools write every class except the code classes (D3).
- G4 Every Anvil process picks Git Bash, then `bash`/`sh` on PATH, then PowerShell; no env forces
  a shell kind.
- G5 Windows host without Git Bash: the bot installs Git for Windows headless once, in the
  background; turns before it finishes use the next shell in the order.
- G6 Children keep today's guards (strike floor aside).

## Non-Goals
- The orchestrator's tool list is unchanged (`browser`, `computer_use`, `craft__craft_call`,
  `rust__call`, `gemini-subagent__gemini_subagent` stay with their agents); "almost everything"
  here = shell, git and non-code files.
- No change to child guards, `merge_branch`, `merge_main` or the merge card.
- No LLM judge; the dangerous set is the existing R7 refusal list, no new heuristics.
- No auto-install on Linux/macOS (needs root and a distro package manager; `bash`/`sh` exist there).
- No `cmd.exe` shell kind (PowerShell ships with every Windows).

## Design

### D1 Strike floor 7
- `policy_guard.rs`: `STRIKES_BEFORE_OWNER = 7`, `CHILD_STRIKES_DEFAULT = 7`, new
  `pub const STRIKE_FLOOR: u32 = 7`; both parsers clamp `STRIKE_FLOOR..=100`. A raised value logs
  one WARN `op=policy.strikes value=<n> floor=7 next="floor used"`.
- Bot: both `.int(key, 1, 100)` calls read `.int(key, STRIKE_FLOOR, 100)` (one const, shared).
- `config.example.toml`: `strikes_before_owner = 7`, `child_strikes = 7`, comments say `7..=100`.
  Repair keeps an owner's existing value; the floor lifts a lower one at read time.

### D2 Open shell with an approval tier (orchestrator, `full_shell` on)
- Superseded 2026-12-07 by [orchestrator-git-open](orchestrator-git-open.md): no class deny and no approval card for the orchestrator's shell under `full_shell`; the text below is history.
- Layer 3 (`before_call`): in full mode `shell_write_hit_full` results split in two:
  - class denies: kept only for the code classes (`CODE_CLASSES` = `source`, `test`, `script`,
    `build`, `schema`, `ci`, `frontend_asset`) and for `secret`, `vcs`, `agent_state`; a write
    to any other class (`config`, `docs`, `plain_text`, `generated`, `unknown`) runs. One shared
    const in `common::policy` used by both D2 and D3, so the shell and the file tools agree;
  - every `full_refused` / R7 git hit with a `kind` (the dangerous set above): returned as
    `Err(Refusal)` with new field `approvable: Some(key)`.
  - key = `shell:<kind>:<first 12 hex of sha256(redacted command)>`: a grant covers that one
    command text only (reuse `policy_guard::sha256_hex`).
- `run.rs` dispatch: a refusal with `approvable` for the orchestrator goes to the approval gate
  instead of `Dispatch::Refused`:
  - `gate.ask(key, "run_terminal_command", preview, refusal.reason, "run it another way or ask the owner")`.
  - `Granted`/`Approved`: run the call through `call_tool`; the after-call ref check
    (`remote_main_violation`) is skipped for that call (the owner approved the move); the result
    gets `approval::approved_header`.
  - `Refused(text)` (reject, timeout, unattended, unavailable): not run; the text is the tool
    result; no strike (asking is the allowed route). A repeat of the same key in the turn answers
    from the gate cache (no new card).
  - No gate for the turn: `approval::unavailable`, not run, ERROR log with key and command.
- Layers 4-5 for the orchestrator in full mode: `judge_call` restores and strikes only paths in
  the classes D3 refuses (code, secret, vcs, agent_state), the same set as layer 3; other
  changed paths stay. This catches code writes layer 3 could not parse (scripts, unknown tools).
- Known blind spots (unchanged from today, accepted): gitignored paths, paths outside the repo,
  nested worktrees, code in an extension the class table maps to `unknown`.
- Secret-class reads stay refused. `full_shell = false`: today's git rules and refusals (no
  card); the class set follows D3 (see As built).
- Logs: INFO `op=orchestrator.full_shell decision=ask key=.. kind=..`, then the gate's own
  `approval: decision` line.

### D3 Orchestrator file tools: every class but code
- Matrix row `orchestrator` (`common::policy`, write side) allows: `config`, `docs`, `plain_text`
  (today) plus `generated`, `unknown`.
- Still refused (code): `source`, `test`, `script`, `build`, `schema`, `ci`, `frontend_asset`.
- Still refused (not files the model should edit): `secret`, `vcs` (`.git/`), `agent_state`
  (notebook and session files go through their tools).
- Holds with `full_shell` on or off (it is the file-tool matrix, not the shell switch).
- `assets/roles/orchestrator.md` Boundaries line and `RoleGuide` cards follow the matrix (they are
  generated from it; check the guidebook test).

### D4 Shell fallback order (every Anvil process)
- `shell::detect(windows, bash, path_shell, powershell)`: Git Bash (`Program::GitBash`), then the
  first of `bash`, `sh` on PATH (new lookup, `resolve_cmd` style; on Windows skip
  `C:\Windows\System32\bash.exe`, the WSL launcher), then `Program::TerminalShell` (pwsh, else
  powershell; Windows only). None: error `no shell: <each cause>`.
- `SAENGHARNESS_SHELL` and `SHELL_ENV` removed from code, tests and docs. `SAENGHARNESS_GIT_BASH_PATH`
  stays: set and broken = error (the owner's config), no fallback.
- A `bash`/`sh` from PATH is `Kind::Bash`. The prompt and tool descriptions already follow
  `shell::is_powershell()`.
- `tests/smoke_harness_shell.rs` forced PowerShell through the env: rewrite it to inject the
  lookups through `detect` (unit) or drop the smoke and its `docs/smoke-checks.md` row.

### D5 Headless Git for Windows install (bot, Windows)
- Where: bot boot (`crates/bot/src/lifecycle`), one background task; never inside a turn (an
  install takes minutes; a turn would stall).
- When: `cfg!(windows)`, `[anvil] auto_install_git_bash = true` (default true), and
  `Program::GitBash.resolve` fails while `SAENGHARNESS_GIT_BASH_PATH` is unset.
- How: `winget install -e --id Git.Git --silent --accept-package-agreements
  --accept-source-agreements --disable-interactivity` (args as a list, `common::process`); winget
  missing: ERROR `op=git_bash.install error="winget not found" next="fallback shell"`.
- After: re-resolve `Program::GitBash` (program dirs, no PATH refresh needed); INFO
  `op=git_bash.install exit=<code> found=<path|none> elapsed_ms=..`. Harness processes started
  after that pick Git Bash; earlier ones keep their pick.
- One attempt per bot process (a failed install is not retried until restart).
- Config key `ANVIL_AUTO_INSTALL_GIT_BASH` in `config.example.toml` + `docs/config.md`.

## Risks
- PowerShell or `sh` command shapes R7 does not parse may hide a dangerous git call. Mitigation:
  R7 cases for `&`, `;`, `|`, `Invoke-Expression`, `sh -c`; unknown forms fail closed to the card.
- A code write into a gitignored path or outside the repo is not seen by layers 4-5 (as today).
- winget runs elevated installers: `--silent` may still raise a UAC prompt on some hosts; the
  install then fails or waits; turns keep the fallback shell.
- Card fatigue: one card per distinct dangerous command; reject is cached per turn.

## Implementation plan
- W1 Strike floor (D1): `crates/harness/src/policy_guard.rs`, `crates/bot/src/harness.rs`,
  `crates/bot/src/backends/harness_turn.rs`, `config.example.toml`, `docs/config.md`,
  `crates/harness/tests/policy_strikes.rs` (unset=7, "3"=7, "50"=50, "500"=100, "x"=7).
- W2 Shell order + env removal (D4): `crates/harness/src/tools/shell.rs`,
  `crates/common/src/process/program.rs` (PATH bash/sh lookup), `crates/harness/tests/tools_exec.rs`,
  `tests/smoke_harness_shell.rs`, `docs/harness.md`, `docs/config.md`, `docs/smoke-checks.md`.
- W3 Git Bash auto-install (D5): `crates/bot/src/lifecycle/*` (new `git_bash_install.rs`),
  `crates/common/src/config/keys.rs`, `config.example.toml`, `docs/config.md`, `docs/harness.md#shell`;
  unit test on the decision function (windows/switch/found/path-set) and the winget arg list.
- W4 Open shell + approval (D2) + file tools (D3): `crates/common/src/rule_hook/r7.rs`,
  `crates/common/src/policy/*` (matrix), `crates/harness/src/shell_guard.rs`,
  `crates/harness/src/policy_guard.rs` (`Refusal.approvable`), `crates/harness/src/run.rs`,
  `assets/roles/orchestrator.md`, `assets/skills/role-orchestrator/SKILL.md`, `docs/orchestrator.md`,
  `TODO.md`; tests in `crates/common/tests/rule_hook_r7.rs`, `crates/harness/tests/shell_guard.rs`,
  `crates/harness/tests/policy_guard.rs`: shell write of a docs/unknown file runs; shell write of
  a `.rs` / test file is refused (layer 3) and an unparsed one restored (layer 5); each dangerous kind returns
  `approvable`; approved runs, no strike; rejected/unattended does not run, no strike; file tool
  write of `generated`/`unknown` passes, `source`/`test`/`secret` refused; `full_shell=false`
  unchanged; children unchanged.
- Order: W1, W2 in parallel (disjoint files except `docs/config.md`: W2 edits only its shell rows;
  W1 its strike rows; merge conflicts resolved by the second). W3 after W2 (same docs/config
  files). W4 after W1 (`policy_guard.rs`).

## Verification
- `cargo test -p harness --test policy_strikes`
- `cargo test -p harness --test tools_exec shell`
- `cargo test -p harness --test shell_guard`, `--test policy_guard`
- `cargo test -p common --test rule_hook_r7`, `cargo test -p common policy`, `cargo test -p common process`
- `cargo test -p bot git_bash_install`, `cargo test -p bot --test backends`
- `cargo xtask gate --only check-config`
