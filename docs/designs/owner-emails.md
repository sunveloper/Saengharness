# Owner emails per repo (solo-repo guard)

Owner request 2026-12-05. A repo the owner commits to from two addresses (e.g. a work and a
private email) counts as "not solo" today, so the bot and the guard refuse commit/push there.

## Goals
- At thread start, when the bound repo has more than one author email in `git log` and the
  owner has not answered for this repo, the bot posts a Discord multi-select card listing every
  author email; the owner ticks the ones that are theirs.
- The answer is stored per repo in the DB and reused by every later thread on that repo.
- Every solo check (`common::rule_hook::not_solo_reasons`, `push_not_solo_reasons`) counts all
  owner-marked emails as ONE author. Solo = origin on `github.com/sunveloper` (unchanged) AND
  authors not marked as the owner's + (1 if any marked one is present) <= 1.
- The LLM's own Commits rule (payload `assets/prompts/backend_rules.md`,
  `assets/prompts/sub_agent_rules.md`) agrees with the guard: the turn prompt tells the model
  which emails count as the owner's.
- `!emails` in a thread re-opens the card to change the answer.
- A repo with more than 25 author emails (Discord's select option cap) gets no card and stays
  not solo (owner revise 2026-12-05).

## Non-Goals
- No change to the origin check (`OWNER_ORIGIN`).
- No global (all-repo) email list in config.
- No history rewrite, no `.mailmap` support.
- The card never blocks a turn (no gate): until answered, the stored set is empty and the
  current one-author rule applies (non-solo: branch push only, no main push).

## Design
- D1 Store: new bot migration step (append to `bot::MIGRATIONS`, `crates/bot/src/lib.rs`)
  `owner_emails (repo TEXT NOT NULL, email TEXT NOT NULL, PRIMARY KEY (repo, email))` plus
  `owner_emails_asked (repo TEXT PRIMARY KEY, asked_at REAL, seen TEXT)`: `seen` = JSON list of
  the author emails shown on the last card. Repo key = the path as `pending_repo.txt` holds it
  (same as `carryover_mute`, `crates/bot/src/clear.rs`). Emails stored lowercased.
  Module `crates/bot/src/owner_emails.rs`: `load(db, repo) -> Vec<String>`,
  `save(db, repo, chosen, seen)` (one transaction: delete + insert + upsert asked),
  `needs_ask(db, repo, authors) -> bool` = authors.len() > 1 AND (no asked row OR an author not
  in `seen`).
- D2 Card: posted once per thread start where the repo binds (the shared point after
  `sessions.save_pending_repo` in `crates/bot/src/jobs.rs`), only when `needs_ask`. Select type 3,
  `min_values 0`, `max_values n`, one option per email (most commits first), `default` = stored
  ones. More than 25 author emails (Discord select cap): no card; the repo is not solo by
  default (owner revise 2026-12-05): `needs_ask` = false, INFO `op=owner_emails.too_many
  repo=<slug> authors=N`, and the guard ignores any stored set for that repo while the author
  count is > 25 (`not_solo_reasons` reason `ผู้เขียน N คน (เกิน 25)`).
  custom_id `saengharness:emails:pick:<repo_slug>` (pattern `goal_ui.rs`). Routed in
  `router.rs` on `KIND = "emails"`; owner-only like the other cards. Text `t!(th, en)`.
  Pick: `save`, edit the card to the confirmation reading `load` after the write (UI state rule:
  one resolver). Fixture `crates/bot/tests/fixtures/components/owner_emails.json`, pinned in
  `crates/bot/tests/components.rs`.
- D3 Guard input: `rule_hook::Context` gains `owner_emails: Vec<String>` (serde default empty);
  the bot fills it in `write_context_full` (`jobs.rs`) from `owner_emails::load`.
  `not_solo_reasons(repo, owner: &[String])` and `push_not_solo_reasons(repo, owner)` take the
  set; reason text when not solo names the non-owner author count. Callers:
  - `bot::rule_check::check_commits` (reads DB directly).
  - `rule_hook::command_hits` (hook exe and harness terminal: `Context` already loaded).
  - `harness::shell_guard::solo` and `harness::tools::merge` (merge_main): load the context from
    env `SAENGHARNESS_RULE_HOOK` (`rule_hook::load_context`); missing/unreadable = empty set
    (fail closed: current rule), WARN `op=owner_emails.context_missing`.
  - Role children must inherit `SAENGHARNESS_RULE_HOOK`; verify, else pass it.
- D4 Prompt: when the set is non-empty, the turn prompt carries one English line
  `[Owner emails for this repo: a@x, b@y. Commits by these count as one contributor.]`
  (next to the other per-turn notes the bot appends); payload Commits rule gains: "author emails
  the bot lists as the owner's count as one contributor".
- D5 Logging: INFO `op=owner_emails.ask repo=<slug> authors=N`, `op=owner_emails.save
  repo=<slug> chosen=N`; never log the addresses (personal data). ERROR on DB failure with the
  repo slug and cause; the card then says it was not saved.
- D6 `!emails`: in a thread with a repo, posts the card again whatever `needs_ask` says; with
  more than 25 authors it replies that the repo stays not solo instead of a card.

## Implementation plan
1. W1 store + guard (common, harness, bot rule_check): D1 module and migration, D3 signature and
   all callers, D5 logs. Tests: `crates/common/tests/rule_hook.rs` (two marked emails = solo;
   one marked + one unmarked = not solo; empty set = current behaviour; 26 authors with all
   marked = not solo), `crates/bot/tests/`
   new `owner_emails.rs` (load/save/needs_ask incl. new author after an answer), harness
   `shell_guard` test that a context with the set makes a two-author repo solo.
2. W2 card + `!emails` + prompt line (bot): D2, D4, D6. Tests: component fixture pin, router
   click saves and confirmation reads the stored set, `needs_ask` false = no card, 26 authors =
   no card, prompt line
   present only with a non-empty set. Depends on W1 (merge W1 first).
3. Docs in the same changes: `docs/rule-check.md`, `docs/harness.md` (solo line),
   `docs/orchestrator.md` solo lines, `docs/designs/unattended-run.md` note, payload files,
   README row for the new card, `docs/commands.md` (or the page listing `!` commands).

## Verification
- `cargo test -p common --test all rule_hook`
- `cargo test -p harness --test all shell_guard`
- `cargo test -p bot --test all owner_emails`
- `cargo test -p bot --test all components`
- Manual (owner, after install): start a thread on the Saengcloud repo, tick both emails, ask
  the model to commit and push a branch.
