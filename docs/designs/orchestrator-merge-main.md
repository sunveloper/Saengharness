# Design: orchestrator merges into main itself; coders resolve their own conflicts

> Superseded in part by [orchestrator-no-merge-config](orchestrator-no-merge-config.md) (owner
> 2026-11-27): `merge_command` and `worktree_root` are gone; D1 root and D3 step 3 are fixed.

Owner request 2026-11-27; owner gate answer C: `[orchestrator] merge_main = "ask" | "auto" |
"never"`, default `ask`. Owner page after the change: [orchestrator](../orchestrator.md)
(§Merge and handover, §Shell guard and restore).

## Evidence (traced 2026-11-27, `9a11a54`..`b733e2b`)
- `crates/harness/src/tools/merge.rs:105`: `merge_branch` refuses any target on
  `PROTECTED_BRANCHES` (`worktree.rs:25`, `main`/`master`): "the owner merges into main".
- `crates/common/src/rule_hook/r7.rs` `git_hit`: `merge|pull|rebase|cherry-pick|am|revert` on
  main refused for every role; `push` to main refused for every role; a child (`!top_level()`)
  may never `switch|merge|pull|rebase`, on any branch.
- An orchestrator thread bound to the main checkout runs with `cwd` on `main` for the whole task,
  so `merge_branch` can never succeed there (this session: W1/W2 accepted, merge refused, items
  closed as `cancelled` only to pass `notebook handover`).
- Bug: on a conflict `merge_branch` tells the orchestrator to send the coder a revision "to rebase
  `<branch>` onto `<into>`", but R7 refuses every child `rebase`/`merge`: the documented conflict
  path cannot run.

## Goals
- G1 An orchestrator task never works on `main`/`master`: it gets its own integration worktree
  and branch, so `merge_branch` works and the orchestrator can commit its own docs.
- G2 A coder resolves a conflict itself on its own branch (`git merge <integration branch>`),
  driven by the existing revision brief.
- G3 After the drift review passes, the orchestrator brings the integration branch into
  `main` per `[orchestrator] merge_main`: `ask` (owner gate card, default), `auto` (no question),
  `never` (today's behaviour: the owner merges).
- G4 Work that passed review but did not reach `main` reads `handed_to_owner`, never
  `cancelled`; the handover names the branch.

## Non-Goals
- No push by the bot unless the configured merge command pushes (the repo's own command decides;
  the generic default does not push).
- Main itself stays protected for every role's shell: no `git merge`/`push` on main from a shell
  command. Only the `merge_main` tool, a system action, touches main.
- Not here (separate follow-ups, session feedback P1.3, P2.4–P2.6): the drift report that read
  `no report`, `report.required` enum in the brief schema, attestation "symbol not listed" noise,
  `.dev` copy into child worktrees.

## Design

### D1 Integration worktree (bot, `crates/bot/src/orchestrator/phase.rs`, `jobs.rs`, harness turn cwd)
- `Task` (`crates/common/src/orchestrator_turn.rs`) gains `work_dir: String`,
  `work_branch: String` (serde default "", old files read as today).
- `phase::on_owner_turn` (`idle` -> `intake`): when the thread's repo (`load_pending_repo`) is a
  git work tree on a protected branch, create `git worktree add <root>/<branch> -b <branch> HEAD`
  with `<branch>` = local `YYYY-MM-DD-HHMMSS`, `<root>` = `[orchestrator] worktree_root`
  ("" = `<repo parent>/<repo dir name>-wt`). Store both in `Task`. Failure: ERROR
  `orchestrator: integration worktree not created` (repo, branch, git error, `next = "turn runs in
  the repo, merge_branch stays refused"`), task continues as today.
- The orchestrator's harness turn runs with `cwd = task.work_dir` when set
  (`backends/harness_turn.rs` where it reads `load_pending_repo`; only for
  `Mode::Orchestrator`). Children's worktrees are made from it (`git worktree add <dir> -b <b>
  HEAD` in that cwd), so `check_child_cwd` (same `common_dir`) passes unchanged.
- Repo not on a protected branch (owner already on a work branch): no worktree, today's
  behaviour.
- Task close (`on_turn_end`): integration branch with no commit beyond its start and a clean
  tree (a question-only task) is removed (`git worktree remove`, `git branch -d`); INFO
  `orchestrator: empty integration branch removed`. A branch with commits stays until D3 merges
  it or the owner does.

### D2 Coders resolve conflicts (`r7.rs`, `merge.rs`, role texts)
- R7, child roles: allow `git merge <ref>`, `git merge --abort|--continue`, `git rebase --abort`
  when the current branch is not protected (the child's own branch). Still refused for a child:
  `switch`, `checkout <branch>`, `pull`, `push`, `rebase <ref>` (merge only: no history rewrite,
  no force push needed).
- `merge_branch` conflict message: "send `<agent>` a revision (send_message, kind `revision`):
  in its worktree run `git merge <into>`, resolve <files>, commit; then re-review and merge
  again." The notebook item stays `conflict` until the next merge.
- `assets/roles/coder.md` and `writer.md` boundary line and `assets/skills/role-orchestrator/SKILL.md`
  §Merge and handover step 2 say the same.

### D3 `merge_main` tool (harness, new `crates/harness/src/tools/merge.rs` `MergeMain`)
- Offered to the orchestrator only, after D1 gave it a work branch. Schema: `{}` (no args).
- Mode from env `SAENGHARNESS_ORCH_MERGE_MAIN` (set by the bot from `[orchestrator] merge_main`, like
  `STRIKES_ENV`); unreadable = `ask`.
- Preconditions (each refusal `[BLOCKED] merge_main: <why> [guard: merge]`, WARN
  `orchestrator: merge_main refused`): every item merged or closed; a drift review passed when
  the task had a design (`base_sha` set); integration tree clean; the main checkout (the
  thread's repo) clean for tracked files and on `main`/`master`.
- Step 1, catch up: `git merge --no-ff <main>` into the integration branch (allowed: not
  protected). Conflict: abort, return the files; the orchestrator briefs a coder (new item) to
  resolve on its own branch per D2, merges it, and calls `merge_main` again.
- Step 2 by mode:
  - `never`: refused with "`[orchestrator] merge_main = never`: name `<branch>` in your
    handover"; items read `handed_to_owner` at handover (D4).
  - (amended 2026-11-29: the LLM writes no gate line; the bot opens the card from the request, the harness merges at the next turn start; [merge card with no timeout](orchestrator-merge-card-no-timeout.md))
  - `ask`: no merge yet. Writes `orchestrator/merge_request.json` (`branch`, `head`), returns the
    gate line to end the reply with:
    `SAENGHARNESS_GATE {"question": "merge <branch> (<head, 8 chars>) into main?", "options": ["merge", "keep branch"], "kind": "orchestrator_merge", ...}`.
    Bot gate hook (`phase::attach`, new kind `orchestrator_merge`): `merge` stores
    `<branch>@<head>` in bot memory (changed 2026-11-27, MM.4: no `merge_approved.json`, the agent could forge
    it); the bot passes it to each turn as env `SAENGHARNESS_ORCH_MERGE_APPROVED`; the resumed turn calls
    `merge_main` again, which reads only its own process env and, when it equals `<branch>@<head>` of the
    caught-up branch, runs step 3 (docs/orchestrator.md merge-and-handover).
    `keep branch`: items `handed_to_owner`. A stale approval (head moved) asks again.
  - `auto`: step 3 at once.
- Step 3, merge: run `[orchestrator] merge_command` in the main checkout with `{branch}`
  replaced; "" = `git merge --no-ff --no-edit <branch>` then `git worktree remove <work_dir>` and
  `git branch -d <branch>` (no push). This repo's config sets `cargo xtask merge {branch}` (its
  own rule: merge, push main, delete branch and worktree). Command runs as an argv list (split
  with the existing shell-words helper, no shell string). Exit != 0: ERROR
  `orchestrator: merge_main failed` (command, exit, last 20 lines), `git merge --abort` in the main
  checkout when a merge is in progress, result tells the orchestrator to hand over with
  `handed_to_owner`. Success: INFO `orchestrator: merge_main` (branch, head, main_head, command,
  outcome = merged), notebook items -> `merged_main`, task `work_dir`/`work_branch` cleared.
- The main checkout is not the run's tree, so the turn-end tree diff is not involved; R7 is not
  involved (no shell command).

### D4 `handed_to_owner` (harness notebook, `common::orchestrator_turn::Handover`)
- New item status `handed_to_owner`: set by `notebook handover` for every item that is accepted
  and merged into the integration branch when `merge_main` did not merge (mode `never`, owner
  answered `keep branch`, merge failed, or the tree was on no work branch). Accepted items no
  longer need `close` to hand over.
- `Handover` gains `branch` (integration branch, "" = none) and `main: "merged" | "owner" |
  "failed" | "-"`. The bot's close notice (`on_turn_end`) names the branch when `main != merged`.
- Handover refused, as today, while an item is `working`/`reported`/`in_review`/`conflict`.

### Config (`config.example.toml` `[orchestrator]`, `keys::`)
- `merge_main = "ask"` (`ask|auto|never`; anything else = `ask`, WARN once at load).
- `merge_command = ""` (`{branch}` placeholder; "" = generic git merge, no push).
- `worktree_root = ""` ("" = `<repo parent>/<repo dir name>-wt`).
- This install: owner sets `merge_command = "cargo xtask merge {branch}"`,
  `worktree_root = "C:/1/_Rust/saengharness-wt"` (matches AGENTS.md); the bot never edits
  `config.toml` itself.

### Text changes
- `assets/roles/orchestrator.md` Boundaries: merge line becomes "`merge_branch` merges into your
  integration branch ...; `merge_main` brings it into main per `[orchestrator] merge_main`;
  no shell command merges or pushes to main".
- `assets/skills/role-orchestrator/SKILL.md`: Workflow 6 and §Merge and handover: drift review,
  then `merge_main`, then handover; §Shell and git 3 replaced.
- `crates/bot/src/multi_item.rs` block text: "merging source changes is not yours to run"
  replaced by the `merge_main` rule.

## Implementation plan
Order: W1 first (D1 + D4 need the work branch), then W2 and W3 in parallel (disjoint files).
- W1 integration worktree + statuses. Files: `crates/common/src/orchestrator_turn.rs`,
  `crates/bot/src/orchestrator/phase.rs`, `crates/bot/src/backends/harness_turn.rs`,
  `crates/harness/src/tools/notebook.rs`, `crates/common/src/config/keys.rs` (+ the config
  struct file), `config.example.toml`, `docs/config.md`, tests
  `crates/bot/tests/orchestrator_phase.rs` (or the module holding phase tests),
  `crates/harness/tests/notebook.rs`, smoke `tests/smoke_orchestrator_merge.rs` (extend).
  Tests: owner turn on a main checkout creates the worktree + branch and stores them; on a work
  branch creates none; empty branch removed at close; harness turn cwd = work_dir; handover with
  accepted-merged items and no main merge gives `handed_to_owner` (red first: today refused).
- W2 coder conflict path. Files: `crates/common/src/rule_hook/r7.rs`,
  `crates/harness/src/tools/merge.rs` (conflict message only), `assets/roles/coder.md`,
  `assets/roles/writer.md`, tests `crates/common/tests/rule_hook*.rs` (the R7 table),
  `crates/harness/tests/merge.rs`, smoke row in `tests/smoke_orchestrator_merge.rs` is W3's (W2
  adds `tests/smoke_r7_child_merge.rs` if no existing smoke fits).
  Tests: child `git merge <ref>` on own branch allowed; on main refused; child `rebase <ref>`,
  `switch`, `pull`, `push` still refused; conflict message names `git merge <into>`.
- W3 `merge_main` + gate kind. Files: `crates/harness/src/tools/merge.rs` (new `MergeMain`; W2
  touches only the conflict string: W3 starts after W2 merges, or W2's string edit moves to W3),
  `crates/harness/src/tools/mod.rs` (register), `crates/bot/src/orchestrator/phase.rs` (gate
  hook for `orchestrator_merge`; after W1), `crates/bot/src/harness.rs` (env),
  `assets/roles/orchestrator.md`, `assets/skills/role-orchestrator/SKILL.md`,
  `crates/bot/src/multi_item.rs`, `docs/orchestrator.md`, tests `crates/harness/tests/merge.rs`,
  `crates/bot/tests/orchestrator_phase.rs`, smoke `tests/smoke_orchestrator_merge.rs`.
  Tests (temp git repos): `never` refused + handover `handed_to_owner`; `ask` writes the request,
  gate answer `merge` writes the approval, second call merges (`--no-ff` commit on main, branch
  and worktree gone); stale approval asks again; `auto` merges at once; main moved -> catch-up
  merge; catch-up conflict aborted with files named; failing `merge_command` -> main untouched,
  ERROR logged; dirty main checkout refused.
- Because W1 and W3 both touch `phase.rs` and W2/W3 both touch `merge.rs`: one coder does W1
  then W3 serially; a second coder does W2 in parallel, and W3 rebases nothing (merge only).
- Docs in the same change: `docs/orchestrator.md` (§Merge and handover, §Shell guard, §Phase),
  `docs/config.md`, `docs/smoke-checks.md` rows (next free S11.284+), README row only if the index text changes.

## Verification commands
- `cargo test -p common --test all rule_hook::` (R7 table), `cargo test -p harness --test all merge::
  notebook::`, `cargo test -p bot --test all orchestrator` (module filters; every crate's tests are
  target `all`).
- `cargo xtask check-config`, `cargo fmt --check`.
- Smokes: `cargo test -p saengharness --test all smoke_orchestrator_merge:: -- --ignored` (temp repos,
  scripted provider), plus one live run on the test bot: an orchestrator thread on a throwaway repo
  with `merge_main = "ask"`, press `merge`, read `main` back.
- Before the owner merge: `cargo xtask check-tests-pass`.
