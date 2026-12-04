# Main move adoption: a running child's ref guard keeps a pushed `main` (TODO MM.7)

Status: built 2026-11-29 (W1 guard, W2 merge check; as-built notes at the end), owner request (follow-up of the [agent-lessons](../agent-lessons.md) entry
"A running child's ref guard reverted local `main` after a merge, twice").

## Evidence (traced 2026-11-29, `fab8e02`)
- `crates/harness/src/shell_guard.rs` `ref_violation` -> `outside_reason` (~L448): a ref the command
  text names (full or short name) is judged; else `git::is_main(name)` (`refs/heads/main|master`)
  is judged (D1 of child-git-own-branch: a script or variable route moves a ref without naming it).
  Judged refs go to `git::restore_refs` (`update-ref <ref> <pre sha>`).
- A child's `pre` is taken before each foreground `run_terminal_command`. `merge_main`
  (`tools/merge.rs` `land`) or `cargo xtask merge` moving `main` during that call = `main` judged
  and set back. Seen twice: `a0fe3a7` (10:50, coder-wn1) and `a18916e` (12:54, coder-wn2, command
  `cargo check --tests -p saengharness`), both back to `259380d`; `soft_blocks.jsonl`
  `"paths":["refs/heads/main"],"layer":5,"restored":true`. The main checkout's index kept the merged
  tree: the merge showed up as staged changes there.
- The short-name check excuses nothing for `main` today, and `main` is a common substring of child
  commands (`src/main.rs`, `origin/main..HEAD`), so a fix that keeps the name check first would
  still revert `main` on many calls.
- `judge_all` turn end (`turn_end_all`, `ref_violation(.., None, None)`): excuses only
  `other_worktree` (not `main`); every other moved ref, `refs/remotes/*` included, is restored.
- `land` pushes `git push <remote> <main>` (updates `refs/remotes/<remote>/<main>`) and never reads
  `main` again. The push reads local `main` when it starts, then runs the `pre-push` hook
  (`check-push`, tens of seconds); the remote-tracking ref moves only when the push ends.
  - 10:50 case: merge 10:50:16, revert 10:50:23, push done 10:51:00. The revert fell inside the
    push window: `origin/main` still held the old tip, so a remote-equality test alone (D1) would
    not have excused it; only a post-push check (D3) catches it.
  - 12:54 case: merge 12:54:29, push done 12:54:43, revert 12:54:57: D1 excuses it.
  - 11:25 `fetch` logged `forced-update` of `origin/main` back to `259380d`: out of scope here
    (who pushed is unknown; the guard never pushes).

## Goals
- G1 A `main`/`master` move made by a merge that was pushed is kept by every running child's layer 5
  check (per call and `judge_all` turn end): no restore, no strike, WARN with a reason.
- G2 A child's own move of `main` stays judged unless it is exactly the harmless case: a fast-forward
  to the tip its remote-tracking ref already holds, that ref itself not judged.
- G3 `merge_main` checks local `main` = its merge commit after the push; a moved-back `main` is put
  forward again and pushed again; anything else is reported, never forced.

## Non-Goals
- No network call in the guard (`ls-remote`): the evidence is the local remote-tracking ref.
- (Lifted 2026-11-29, owner request: was "`cargo xtask merge` gets no post-push check".)
  `xtask/src/merge.rs::check_main` now runs the D3 check right after its push, before cleanup:
  CAS forward + second push, or exit 1 with the owner's `git update-ref` command
  ([merge](../dev-scripts.md#merge)). Tests `merge_puts_a_main_moved_back_during_the_push_forward_again`,
  `merge_reports_a_main_moved_elsewhere_and_does_not_force_it`.
- Branches other than `main`/`master`, tags, `refs/replace`: unchanged.
- No new config key.

## Design
### D1 `main_pushed` excuse (per call, `outside_reason`)
- New reason `main_pushed`, checked first for `git::is_main(name)`, before the command-text check:
  - `post[name]` exists and equals `post[refs/remotes/<r>/<short>]` for some remote `<r>`
    (`<short>` = `main`|`master`); and
  - `pre[name]` exists and is an ancestor of `post[name]` (fast-forward; `git::is_trusted(root,
    pre, &[post])`, one git call, only when `main` moved); and
  - that remote-tracking ref is unchanged in this call (`pre == post`) or is itself excused by
    `outside_reason` (`remote_not_fetched`). A command that names or fetches the remote ref and
    moves it keeps both judged.
- Excused = kept, WARN `policy: ref moved outside child calls {.., reason: main_pushed}`, adopted
  into `TurnStart.refs` (the existing `kept` path).
- Otherwise the current order runs unchanged (name check, D1 never-excused `main`, ...).
- Residual (accepted, same class as the documented script/variable hole): a child script that
  fast-forwards both `refs/heads/main` and `refs/remotes/origin/main` to its own commit without
  naming `fetch` is kept. R7 still refuses the visible forms (`update-ref`, `branch -f`, push to main).

### D2 `judge_all` turn end
- `ref_violation(.., command: None, ..)` excuses, besides `other_worktree`, the pair:
  `refs/heads/<m>` (`is_main`) under the D1 fast-forward + equality test against the baseline, and
  the remote-tracking ref `refs/remotes/<r>/<m>` it equals (moved since the baseline, same tip).
  Both reason `main_pushed`. A remote ref moved alone stays judged as today.
- Residual (W1 review 2026-11-29, accepted): turn end has no command text, so a child's own
  background `git fetch` + `git merge --ff-only origin/main` (both refs at the same tip) is kept.
  Two remotes holding the new tip: only the first found is excused, the other is restored (false
  positive, no hole). Untested: a remote ref moved alone at turn end, `main` deleted.

### D3 `merge_main` post-push check (`tools/merge.rs` `land`)
- Right after the push step (before cleanup), whatever the push returned (the second push below only
  when the first one succeeded): `rev-parse refs/heads/<main>` vs `main_head`.
  - Equal: `main_check = "ok"`.
  - Found an ancestor of `main_head` and the main checkout's index equals `main_head`'s tree
    (`git diff-index --cached --quiet <main_head>`; amendment 2026-11-29 at brief time: a guard's
    `update-ref` restore leaves the index at the merged tree, anything else is not ours to fix):
    `git update-ref refs/heads/<main> <main_head> <found>`
    (compare-and-swap), then the push again when main has an upstream; WARN
    `orchestrator: merge_main main moved back {op, branch, main_head, found, next: restored}`;
    `main_check = "restored"`.
  - Else (not an ancestor, or the CAS / second push fails): ERROR
    `orchestrator: merge_main main moved {op, branch, main_head, found, error, next: owner}`,
    `main_check = "moved"`, and the result's `next` names `git update-ref refs/heads/<main>
    <main_head> <found>` for the owner. Outcome stays `merged` / `merged_unpushed` as today.
- `main_check` is added to the result JSON and `merge_done.json`.

## Implementation plan
- W1 guard (one coder): `crates/harness/src/shell_guard.rs`, `crates/harness/src/shell_guard/git.rs`
  (helper `main_pushed(root, name, pre, post) -> Option<String>` returning the evidence remote ref),
  tests in `crates/harness/tests/shell_guard.rs`, red first (seen failing on today's code):
  - `a_pushed_main_merged_during_a_child_call_is_kept` (`call_while`: outside = a merge commit on
    `main` + `update-ref refs/remotes/origin/main` to it; command `cargo test -p x main`): `None`,
    `main` stays, turn end `None`.
  - `a_main_move_without_a_matching_remote_ref_is_still_judged` (fast-forward, remote unchanged and
    unequal) and `a_main_reset_back_to_the_remote_tip_is_still_judged` (not a fast-forward).
  - `a_fetch_that_moves_the_remote_ref_with_main_is_judged` (command `git fetch origin`, both
    moved): both refused, restored.
  - `a_pushed_main_during_a_judge_all_turn_is_kept_at_turn_end` (background command first).
  - Docs: `docs/orchestrator.md` layer 5 paragraph (reason list and order).
- W2 merge check (one coder, disjoint files): `crates/harness/src/tools/merge.rs`, tests in
  `crates/harness/tests/merge.rs`, red first:
  - `merge_main_puts_a_main_moved_back_after_the_push_forward_again`: a `reference-transaction`
    hook (or `pre-push`) in the rig's main repo sets `refs/heads/main` back to its pre-merge tip
    once (env guard against recursion); result `main_check = "restored"`, local main = origin main
    = merge head.
  - `merge_main_reports_a_main_moved_elsewhere_and_does_not_force_it`: the hook moves `main` to an
    unrelated commit; `main_check = "moved"`, main untouched by the tool.
  - Existing push tests assert `main_check = "ok"`.
- Orchestrator (docs, after both merge): `docs/orchestrator.md` merge_main paragraph (`main_check`),
  `docs/agent-lessons.md` entry Fix line (corrected), `TODO.md` MM.7 tick.

## Verification
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p harness --test all shell_guard`
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p harness --test all merge`
- `"$USERPROFILE/.cargo/bin/cargo.exe" clippy -p harness --tests -- -D warnings`
- the commit gate (`cargo xtask gate`)

## As built (2026-11-29)
- A1 `git::main_pushed(root, name, pre, post, remote_ok)`: a fifth argument, the caller's rule for
  the remote ref (per call: unchanged or `outside_reason` excuses it; turn end: moved since the
  baseline). The WARN carries `evidence` = main ref -> remote ref.
- A2 D3 `check_main` returns `MainCheck {check, fix, push_error}`: CAS ok + failed second push =
  `restored` with `main_push_error` (review D2), not `moved`. `moved` = rev-parse failed, not an
  ancestor, index mismatch, CAS failed.
- A3 Test seam: a `pre-push` hook with a marker file moves main once (no `reference-transaction`).
- A4 Clippy: `--no-deps` is the check for this change; the workspace run stops on a pre-existing
  `map_or_identity` in `crates/common/src/clock.rs:9` (toolchain 1.100.0) and 12 pre-existing
  needless-borrow lines in `tools/merge.rs` `land` (blamed to `43f46fd8`, `5371e0b3`). Fixed
  2026-11-29 (lint-only, [agent-lessons](../agent-lessons.md#clippy-on-harness-tests-hid-lints-behind-a-dependency-crate-2026-11-29)):
  `cargo clippy -p harness --tests -- -D warnings` exits 0.
- A5 Untested: `merged_unpushed` + `main_check`, the index-mismatch refusal, a remote ref moved
  alone at turn end, `main` deleted.
- A6 Drift review nits (pass): per call the excused remote ref is logged `main_pushed`, not
  `remote_not_fetched` (same outcome: kept, adopted); a failed `rev-parse` of main gives `moved`
  with no `fix` command (no `found` sha to name).
- Verify run on the merged tree: `cargo test -p harness --test all -- shell_guard merge` = 91
  passed, 0 failed, 2 ignored.
