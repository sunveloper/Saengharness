# Link the parent and child cards to the card commit and the merge commit

Owner 2026-12-09. Status: implemented 2026-12-09 (commit 984c7f8). Unverified against the real org:
the `vstfs:///Git/Commit/...` URI and the 400 `already exists` text; check `work: merge link added`
in the log and the parent card's Development section after the first merge. The work repo is on Azure Repos (owner answer). Touches the
merge flow of [daily-work](../daily-work.md) (`Work::run`, after `git::merge_into_base`).

## Goals
- A: commit and merge messages mention the parent and every child with Azure Repos' `#<id>`
  syntax.
  - Card commit body: `#<parent> #<c1> #<c2>` on one line. Today it is `AB#<c1> AB#<c2>`;
    `AB#` is the GitHub-to-Boards syntax and does nothing on Azure Repos.
  - Merge commit message: `Merge branch '<name>'`, a blank line, then the same `#...` line.
- B: after the merge push, the app writes a real `ArtifactLink` relation pointing at the merge
  commit on the parent card and on every child card. This is the same link type the Azure UI shows
  under Development, like a PR. It does not depend on the repo's "commit mention linking" setting.

## Non-Goals
- No pull request is created; the flow still merges with `--no-ff` and pushes.
- The existing `Hyperlink` to the card commit (`add_links`) stays as it is.
- No link to the card's branch commit. B links only the merge commit, which is the commit on the
  base branch.
- No new config key. Azure Repos is the only host in use. A GitHub host is out of scope.

## Design
### Parent id
- One card (`run.group` None): `run.parent.map(|p| p.id)`. A card with no parent gets no parent
  mention.
- A group (`run.group` Some): `run.head.id`, since the head is the parent P.
- Helper `fn mention_ids(run) -> Vec<i64>`: the parent first (when present), then the target ids,
  deduplicated, in order. A function returns `mention_line(ids) -> "#1 #2"`. Both are pure and
  unit-tested.

### A: messages
- `work.rs` commit body: replace the `AB#{c}` refs with `mention_line(mention_ids(run))`. The
  rest of the body (urls, `branch ... · backend ...`) is unchanged.
- `git::merge_into_base(dir, base, name, trailer: &str)`: the merge `-m` becomes
  `Merge branch '<name>'` plus `\n\n<trailer>` when `trailer` is not empty. The single caller
  passes the mention line.

### B: ArtifactLink
- Commit artifact URI:
  `vstfs:///Git/Commit/{projectId}%2F{repositoryId}%2F{fullSha}`. Relation:
  `{"rel": "ArtifactLink", "url": <uri>, "attributes": {"name": "Fixed in Commit"}}`.
- Ids: new `Azdo::repository(name) -> {id, project.id}` from
  `GET {org}/{project}/_apis/git/repositories/{repo_name}?api-version=7.1`. It is called once,
  cached in a `OnceCell` on `Work`. `repo_name` is the existing `AZDO_REPO_NAME`.
- Full sha: `merge_into_base` today returns `rev-parse --short HEAD`. It is changed to return the
  full sha. Short display (`merge \`{merge_sha}\``, notes, `own_build` prefix match) keeps
  working: `own_build` already matches by prefix, and the Discord text shortens to 7 chars at the
  render site.
- New `Azdo::add_commit_link(id, project_id, repo_id, sha)`: one JSON-patch `add` on
  `/relations/-`, sent through the existing `write`.
- `Work::add_merge_links(run, thread, merge_sha)`: runs right after `work: merged`, in both the
  deploy-gate path and the direct path, before `arm_deploy` or `link_and_review`. For each id in
  `mention_ids(run)`:
  - Success: INFO `work: merge link added id=.. sha=..`.
  - HTTP 400 whose message contains `already exists`: INFO `work: merge link exists`, not an
    error.
  - Any other error: ERROR `work: merge link failed id=.. sha=.. error=..` and one ⚠️ line in the
    thread (`t!` th/en). The card flow continues; a link failure never fails the row.
- `repo_name` empty, or the repository lookup failed: one WARN
  `work: merge link skipped reason=..`, no thread message per card, flow continues.

### Permissions
- The PAT needs Code (Read) for the repository lookup and Work Items (Read & write) for the
  relation. Both are already used: the bot clones over the PAT and writes card state.

## Implementation plan
1. `crates/bot/src/work.rs`: `mention_ids`, `mention_line`; commit body uses them; call
   `merge_into_base` with the trailer; `add_merge_links` after `work: merged`; the repository
   `OnceCell`; shorten `merge_sha` where it is shown.
2. `crates/bot/src/work/git.rs`: `merge_into_base` takes `trailer`, returns the full sha.
3. `crates/bot/src/work/azdo.rs`: `repository`, `add_commit_link`.
4. Tests in `crates/bot/tests/daily_work.rs` with `crates/bot/tests/azdo_fake/mod.rs`:
   - Single card with a parent: commit body starts with `#<parent> #<child>`; the merge commit
     message holds the same line; the fake records an `ArtifactLink` PATCH on parent and child
     whose url ends with `%2F<full merge sha>`.
   - Group of two children: one line `#P #c1 #c2`; three ArtifactLink PATCHes.
   - Card without a parent: only `#<child>`; one PATCH.
   - The fake answers 400 `already exists`: the row still reaches `deploying` or `codes_review`,
     with no ⚠️ message.
   - The fake answers 500 on the link: the row still proceeds; one ⚠️ message.
   - Update the two existing `AB#` assertions (`AB#42`, `AB#42 AB#43`) to the `#` form.
5. Docs: `docs/daily-work.md` commit body and merge sections (lines with `AB#`), plus a link
   section. Set this doc's status to implemented.

## Verification
- `cargo test -p bot --test all daily_work`
- `cargo test -p bot --test all deploy`
- `cargo fmt -p bot -- --check`
- `cargo clippy -p bot --tests`
- `cargo xtask gate --only check-silent`

## Risks
- `#<id>` mention links need the repo setting "Commit mention linking" on. B covers the case
  where it is off.
- The `already exists` text for a duplicate relation has not been verified on the org. When the
  text differs, a re-run logs ERROR and shows a ⚠️ line but does no harm.
- A target repo `commit-msg` hook may reject the new body. The existing hook-fix round handles
  that.

## Addendum 2026-12-11 (owner): mention only in the merge message, no bot link writes
- Rule: a `!work` card ends with exactly one commit link, the `--no-ff` merge commit on the base
  branch, created by Azure Repos' own `#id` mention auto-link. The `#<parent> #<child>` mention
  line is only the merge message trailer (`push_and_merge`). The card commit, the sync-docs commit
  and the wrapper commits carry no `#id`; the sync-docs subject is `docs: sync docs (WI 7, 8)`.
- Why: Azure Repos auto-links every pushed commit whose message mentions `#id`. WI 404789 showed
  several hashes: the card commit before the rebase (left on the remote card branch because a
  target-repo hook refused the force-push), the same commit after the rebase, and the merge
  commit. The bot's `Hyperlink` write to the card branch head (not on main after a rebase) hit
  HTTP 409 TF26071 (conflict with Azure's own auto-link write); the `ArtifactLink` write was
  skipped because the PAT got 401 on the repository lookup.
- Superseded: part B (the `ArtifactLink`, `Work::add_merge_links`, `Azdo::repository`,
  `Azdo::add_commit_link`, `Work::repo_ids`, the `work: merge link ...` logs and the thread
  warning), the `Hyperlink` of `add_links` / `Azdo::add_link` (line "stays as it is" above), and
  the mention line as first body line of the card commit. All removed. Part A (the merge trailer)
  stands. `Work::land` and `link_and_review` still set `deploying` / Code Review as before.
- Tests: the `daily_work` merge-mention tests assert the trailer on the merge message, no `#id` on
  the card commit and no `/relations/-` PATCH.
