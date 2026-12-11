# Design — `!work` card scope by card area, and an "already fixed" outcome

Status: built 2026-12-03 (owner gate: fix both; revision 1: B writes to the child cards and
ends in `code_review_state`, not `done_state`). Built as `work::scope_for` / `scope_union`,
`prompt::parse_already_done`, `git::verify_on_base`, `azdo::Azdo::add_comment`,
`Work::already_done` + the shared `Work::link_and_review`; the claim's link and row `sha` use the
short sha (9 chars). Feature doc: [daily-work](../daily-work.md).

## Evidence (measured 2026-12-03)

- Thread `TH37`, job `790fb258`, card WI #395866 (Bug, tag `frontend`, title
  `[Frontend] ...`), child WI #395867.
- Prompt (`sessions/<thread>/main.json`, message 6) said `Only change files under apps/api` while
  the card names `apps/web/stores/businessUnitStore.ts`. Cause (confirmed): `prompt::impl_prompt`
  (~272) and `prompt::group_prompt` (~352) read the single `cfg.scope_path` (`[azdo] scope_path =
  "apps/api"`) for every card.
- The model found the fix already on `origin/main` (`6a6be96e8`, 2026-11-29), changed nothing, ran
  the two jest files green. `work.rs` ~3040: empty diff -> thread line `⚠️ จบงานแล้วแต่ไม่มีไฟล์เปลี่ยน`
  -> `fail_all(.., "no changes in working tree")`; `fail()` only patches the bot's DB row
  (`FAILED`), nothing is written to Azure DevOps, the card stays `To Do`.

## Goals

- G1: each card's prompt and thread lines name the scope that fits the card: a frontend card gets
  `apps/web`, a backend card `apps/api`, an unmatched card keeps `scope_path`.
- G2: the prompt orders the model, when the work already sits on `origin/<base>` and it changes
  nothing, to report the commit hash that fixed it. The bot verifies the hash, then on every child
  target (`run.targets`; the parent only when it is the sole card, same rule as today) writes a
  comment naming the commit, adds the commit link under Related Work and sets
  `code_review_state` — the same end state as a normal run, so the reviewer checks it and the
  Impediment watch applies as usual.
- G3: an empty diff without a verified claim keeps today's behavior (thread warning, row `failed`,
  no AzDO write).

## Non-Goals

- No path enforcement on the diff (the scope stays a prompt instruction, as today).
- No auto-detection of "already fixed" by the bot itself (git archaeology); the model claims it,
  the bot only verifies the sha.
- No change to the normal commit/push/merge/Code Review path.
- The model never writes to Azure DevOps itself (it has no AzDO tool; the prompt keeps "do not
  write to Azure DevOps yourself"): it only reports the hash, the bot writes it to the children.

## Design

### A. Scope per card
- New key `[azdo] scope_map` (`keys::AZDO_SCOPE_MAP`), default `"frontend=apps/web;backend=apps/api"`;
  same `a=b;c=d` shape as `branch_type_map`. Empty = off (every card uses `scope_path`).
- `work::scope_for(cfg, item) -> Vec<String>` (pure, unit-tested): for each map entry, the key
  matches case-insensitively as a whole tag in `item.tags` (`;`-separated) or as a `[key]` bracket
  in `item.title`. All matched paths, map order, deduped; none = `[scope_path]`.
- Group run: union of `scope_for` over the parent and every target, deduped, map order.
- `impl_prompt` / `group_prompt` take the resolved scope list: one path renders as today
  (`` `apps/web` ``), several as `` `apps/web` or `apps/api` ``.
- Thread head lines (`work.rs` ~2600, ~2644) render the same resolved scope (one resolver, every
  renderer — AGENTS.md "UI state comes from one source").
- INFO `work: scope resolved id=<id> scope=<paths> matched=<keys|none>`.

### B. "Already fixed" outcome
- Both implementation prompts gain one rule: when the work is already on `origin/<base>` and the
  turn changes nothing, find the commit that delivered it (`git log`/`git blame`) and end the reply
  with one line `SAENGHARNESS_ALREADY_DONE {"commit": "<sha>", "reason": "<one line>"}`; the bot
  puts that commit on the child cards and sends them to Code Review.
- `prompt::parse_already_done(reply) -> Option<(String, String)>` (last valid line wins, sha
  `[0-9a-f]{7,40}`; like `parse_gate`).
- `git::verify_on_base(dir, sha, base) -> Result<(String /*full sha*/, String /*subject*/), String>`
  (built: runs `git fetch origin <base>` first so a fresh base commit counts):
  `git rev-parse --verify <sha>^{commit}` and `git merge-base --is-ancestor <sha> origin/<base>`.
- `azdo::Client::add_comment(id, text)`: `POST wit/workItems/{id}/comments?api-version=<comments_version>`,
  body `{"text": ...}`.
- Flow at the empty-diff branch (`work.rs` ~3040), only when `full` is empty AND the marker parses
  AND `verify_on_base` succeeds:
  1. `git::discard_to(repo, base, branch)` (drop the unused branch; WARN on failure, go on).
  2. Per target: `add_comment` (text, `t!` UI language: commit short sha + subject, base branch,
     the model's reason), then the existing link + `code_review_state` step the normal run uses
     after a merge (`work.rs` ~3146-3210, extracted into one helper both paths call, so the
     `reviewed` list and the Impediment bookkeeping stay identical). Comment failure: ERROR
     `work: already-done comment failed id= error=`, thread warning, link + state still run.
     Link/state failures keep today's handling of that helper.
  3. Rows that reached Code Review: same status/note the normal path sets, note adds
     `already fixed in <short sha>`.
  4. Thread line: `✅ งานนี้มีอยู่แล้วใน <base> (<sha> <subject>) — ใส่ commit ใน child แล้วส่ง <code_review_state>`.
  5. INFO `work: already done id= sha= subject= targets=`.
- Marker present but verify fails: WARN `work: already-done claim rejected sha= error=`, thread
  line naming the reason, then today's failure path (G3).
- The reply itself still posts to the thread first (unchanged `self.say(reply)`), marker line
  stripped from the posted text.

## Implementation plan (one coder, one branch)

1. `config.example.toml` `[azdo] scope_map` with comment; read in `work::Config` as `scope_map`
   (`keys::AZDO_SCOPE_MAP`). `scope_for` + group union in `work.rs`. Tests: `crates/bot/tests/daily_work.rs`
   — tag match, `[Frontend]` title match, no match falls back, both match in map order, empty map.
2. `prompt.rs`: scope list parameter in `impl_prompt` / `group_prompt`; `ALREADY_DONE` rule text;
   `parse_already_done`. Tests: prompt renders `apps/web` for a frontend card; marker parse (valid,
   bad sha, missing commit, last wins).
3. `git.rs` `verify_on_base`; test with a temp repo (ancestor ok, unknown sha err, sha not on base err)
   following the existing git tests' setup.
4. `azdo.rs` `add_comment`; `work.rs`: extract the post-merge link + Code Review step into a helper
   (normal path unchanged in behavior), empty-diff branch flow B calls it. Tests in `daily_work.rs`
   with the fake board: claim verified -> POST comment and PATCH Hyperlink (removed 2026-12-11, see work-parent-link addendum) + state `Code Review` on
   the child only, never the parent; claim on a sha not on base -> no AzDO write, row `failed`; no
   marker -> today's behavior; existing normal-path tests stay green.
5. Docs: `docs/daily-work.md` (Settings `scope_map`, Prompts scope + marker, flow step for the
   empty diff, log lines), `docs/config.md` if it lists `[azdo]` keys.

## Verification

- `cargo test -p bot --test all daily_work`
- `cargo test -p bot --lib work::` (unit tests inside `src/work*`, if any were added there)
- `cargo xtask gate --only check-config`
