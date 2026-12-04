# Unattended run (orchestrator finishes every action without the owner at the PC)

Status: built 2026-11-30 (integration branch 2026-11-30-113411); approved rev 2 (owner 2026-11-30: option B, `full_shell` default ON, every repo; a
non-solo repo never gets a direct push of `main`/`master`).

Trigger: thread `TH27` (PBI-05-01, repos `C:\1\Wrapper` + `Demo Project` +
`cost-production-api`) ended with shell blocks the owner had to run by hand: merge + push main
in 3 repos, copy files out of a worktree and commit on main, `tsc --noEmit` refused after a gate
approval.

## Goals
- G1. No orchestrator reply ends with "run these commands yourself". Each step either runs (on
  its own or after review) or becomes a Discord gate card that the owner can answer from a phone.
- G2. `[orchestrator] full_shell` (default `true`): in EVERY repo the orchestrator's own shell
  may run any command except the hard list (Non-Goals): commit (R4 lifted), push a work branch
  (R5 lifted), merge/commit on `main`/`master` (R7 on-main arm lifted). Push of
  `main`/`master`: solo repo only (origin on `github.com/sunveloper`, one author,
  `rule_hook::not_solo_reasons` empty); a non-solo repo refuses it. Every command let through
  by the switch is logged.
- G3. A gate approval counts as owner text for the rule hook (R4 commit, R5 push, R6 suite) in
  the turn it resumes.
- G4. `tsc --noEmit` (and `-p <tsconfig>` with `--noEmit`) is a no-emit typecheck: not R6.
- G5. One task may register several extra checkouts; `merge_main {repo}` lands each one.
- G6. A repo whose own hook allows commits only on `main` (the wrapper) can finish: the
  orchestrator commits the reviewed child diff on main itself (via G2) instead of telling the
  owner.

## Non-Goals
- Children keep every current guard: no push, no edit on `main`/`master`, own worktree.
- `full_shell` never allows `git reset --hard`, `git push --force`/`-f`/`--force-with-lease`
  on main/master, `git branch -D main`, history rewrite of main (`rebase`/`filter-branch` while
  on main), or `cargo xtask deploy` / any `deploy` command. These stay refused.
- No change to drift review, item accept or reviewer rules.
- Non-solo repo, `main`/`master` never pushed by any path (shell or `merge_main`): the work
  branch is pushed and the owner (or a PR) lands it. In the trigger thread `Demo Project`
  (Azure DevOps, 23 authors) and `cost-production-api` (bkg-digital, 4 authors) are non-solo;
  `C:\1\Wrapper` (sunveloper, 1 author) is solo.

## Design

### D1. `full_shell` (G2, G6)
- Key `[orchestrator] full_shell = true` in `config.example.toml`, `keys::ORCHESTRATOR_FULL_SHELL`.
- `bot::harness::orchestrator_env` passes env `SAENGHARNESS_ORCH_FULL_SHELL=1|0`.
- `common::rule_hook::r7::R7Ctx` gains `full_shell: bool` and `solo: bool`; the harness sets
  `full_shell = env on && role == orchestrator` and `solo =
  rule_hook::not_solo_reasons(repo).is_empty()` (computed once per command's repo; `git -C`
  respected).
- `r7::git_hit` when `full_shell`:
  - `merge|pull|cherry-pick|am|revert` on main: `None` (allowed).
  - `push`: allowed unless it targets main/master (`--all`, `--mirror`, a main refspec, or bare
    push on main); that case is allowed only when `solo`, else refused with
    `"non-solo repo: main/master is never pushed directly; push the work branch, the owner lands it"`.
  - Hard list still refused in every repo: force push (`-f`, `--force`, `--force-with-lease`,
    `+refspec`) of main/master, `reset --hard|--merge|--keep` or `reset <commit>` on main,
    `rebase` on main, `branch -D|-d --force` of main/master, `filter-branch`/`filter-repo`.
- `rule_hook` R4 (commit) and R5 (push) do not fire for the orchestrator when `full_shell` is on
  (`suite_allowed`-style predicate `full_shell_role`); R6 (suite/build) is unchanged (cost, not
  safety; G3/G4 cover it). R5 `deploy` words: any `deploy` command is refused (hard list).
- Shell guard layer 4/5 (`crates/harness/src/shell_guard.rs`): a HEAD move of main by an
  allowed command is not restored when `full_shell` holds; a remote ref move of main in a
  non-solo repo is restored and refused (layer 5 ref check). The orchestrator
  file-class guard stays: the orchestrator still never writes source with file tools; on main it
  only merges or commits content a child produced and a reviewer passed.
- Log: every command let through by `full_shell` logs INFO `op=orchestrator.full_shell
  cmd=<redacted> repo=<path> branch=<b>`.
- Role text: `assets/roles/orchestrator.md` and `assets/skills/role-orchestrator/SKILL.md` state the
  switch: on: merge/commit yourself after the reviewer pass in any repo; push main only in a
  solo repo, else push the work branch and name it for the owner's PR; never hand the owner a
  shell block to run.

### D2. Gate approval feeds the rule hook (G3)
- `crates/bot/src/jobs.rs` (~1575): `write_context_with` gets the owner text of the turn. When the
  job prompt starts with `[Gate resolved` (`bot::gate` constant, `gate.rs:670`), the owner text =
  the `Owner answer:` line plus the question (the question names the action; the answer is
  "approve all"). Today only `job.prompt` raw is passed: the answer is in it, but ASKED_SUITE
  misses `tsc`/`typecheck`.
- `ASKED_SUITE` (`rule_hook.rs:68`) adds `tsc|typecheck|type-check|lint` and Thai `รัน`-less
  forms are unchanged.
- ASKED_PUSH / ASKED_COMMIT unchanged (already match `commit`, `push`).

### D3. `tsc --noEmit` is narrow (G4)
- `is_full_suite_or_build` (`rule_hook.rs:308`), `npx` arm: `tsc` with `--noEmit` (any case)
  returns `false`.

### D4. Several extra checkouts, `merge_main {repo}` (G5)
- `crates/harness/src/tools/merge.rs`: `repos.json` holds a list; `add_repo` appends up to
  `[orchestrator] extra_repos_max` (default `3`), refusing a duplicate.
- `extra_repo` / `extra_repo_of` (`merge.rs:51,69`) return the match from the list;
  `bot/src/lead/extra_repo.rs` reads the list (column stays, JSON array; one plain path = list of one).
- `merge_main` gains optional `repo` (absolute root of a registered checkout). `prepare` /
  `land` run against that repo's main checkout and its integration branch (the branch the
  orchestrator merged children into in that repo). No `repo` = today's behaviour.
- Gate per `merge_main` mode, unchanged: `auto` lands, `ask` posts the card (one per repo).
- Non-solo repo: `land` skips the main merge and push; it pushes the integration branch (`git push -u origin
  <branch>`) and records `branch_pushed` (new notebook state beside `merged_unpushed`) with the
  branch name for the owner's PR. Solo repo: today's merge + push.
- Handover requires every registered repo either landed or named as left.

## Implementation plan
1. W1 (S) D3 + D2 regex: `crates/common/src/rule_hook.rs`; tests in
   `crates/common/tests/rule_hook.rs` (`npx tsc --noEmit -p apps/api/tsconfig.json` not full;
   `npx tsc` full; owner text `approve tsc` allows suite).
2. W2 (S) D2 gate owner text: `crates/bot/src/jobs.rs`, `crates/bot/src/gate.rs` (helper
   `owner_text(prompt) -> String`); test in `crates/bot/tests/orchestrator_phase.rs` or a new
   `crates/bot/tests/gate_owner_text.rs`.
3. W3 (M) D1 `full_shell`: `config.example.toml`, `crates/common/src/config/keys.rs`,
   `crates/bot/src/harness.rs`, `crates/common/src/rule_hook/r7.rs`,
   `crates/harness/src/shell_guard.rs` (+ where R7Ctx is built), `assets/roles/orchestrator.md`,
   `assets/skills/role-orchestrator/SKILL.md`; tests in `crates/common/tests/rule_hook_r7.rs`
   (on+solo: push main allowed; on+non-solo: push main refused, push work branch allowed, merge
   and commit on main allowed; on, any repo: force push main, reset --hard on main, rebase on
   main, deploy refused; off: everything as today; child role: unchanged) and `crates/harness/tests/shell_guard.rs`
   (allowed main merge not restored).
4. W4 (L) D4 multi repo: `crates/harness/src/tools/merge.rs`, `crates/bot/src/lead/extra_repo.rs`,
   `config.example.toml`, keys; tests in `crates/harness/tests/merge.rs` (two extra repos
   registered, fourth over cap refused, `merge_main {repo}` lands the second repo, non-solo repo
   pushes the integration branch and never main, legacy single path read as list).
5. Docs (same change per item): `docs/orchestrator.md`, `docs/rule-check.md`,
   `docs/lead.md#extra-checkout-anvil-lead`, `docs/config.md`, TODO.md
   tick.

W1, W3, W4 touch disjoint files and run in parallel; W2 after W1 (shares the regex intent, not
files; may also run parallel).

## Verification
- `cargo test -p common --test rule_hook --test rule_hook_r7`
- `cargo test -p harness --test shell_guard --test merge`
- `cargo test -p bot --test orchestrator_phase` (or the new gate test)
- `cargo xtask check-config`

## As built
- A1. Repo with no remote counts as solo (missing origin ignored; two authors still non-solo), so local fixtures and local-only repos behave as before.
- A2. Non-solo full_shell push is fail-closed: only explicit concrete non-main dst; bare `git push`, `--all|--mirror|--prune|--branches`, `*`, `$`/backtick/`%`/`{}`/leading `~` words refused; main/master matched case-blind for every role.
- A3. Also refused under full_shell: `-c`/`--config-env`/`GIT_CONFIG_*` overrides, `git config` writes of `alias.* remote.* url.* push.* branch.* include* core.worktree`, unknown subcommand resolved via one-level alias (`!shell` refused), `send-pack`/`http-push`/`subtree push`, `xargs|parallel|find|watch` with git/push, git after `cd` or with `GIT_DIR` env unless read-only, every `-c`/`cmd /c`/`eval` inner string judged, `deploy` word anywhere (commit message too: accepted false positive).
- A4. R4/R5 skip set once per harness process at orchestrator `turn_start` (children are separate processes and gate on role). `R7Ctx` is unchanged: full_shell goes through `shell_write_hit_full` + a `SoloFn` probe in the command's target dir, and an atomic `FULL_SHELL_ROLE` in `rule_hook.rs` (drift review nits D1, D2).
- A5. `merge.rs` keeps its own inline non-solo filter (TODO UR.5).
- A6. Integration branch of an extra repo = its checkout's current non-protected branch, read at `merge_main` time.

## Risks
- Default ON means a wrong orchestrator merge lands on main of a solo repo without a card
  (non-solo: only a pushed work branch, main untouched remotely).
  Net: reviewer pass + drift review still required by the role method; force push and
  `reset --hard` stay refused, so a bad merge is revertable with `git revert -m 1`.
- Prompt injection reaching the orchestrator can now push a solo repo's main. Mitigation: log
  line per command; off switch `full_shell = false`.
