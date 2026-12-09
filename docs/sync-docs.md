# sync docs

Owner 2026-12-03 (design: [designs/sync-docs.md](designs/sync-docs.md)); owner 2026-12-07: the
automatic commit/merge/push guard is removed (no config switch left), replaced by a post-turn
button. Nothing injects the prompt by itself any more.

## What it does
- `!sync-docs`, `!sync-doc`, `!syncdocs`, `!syncdoc` (`dispatch::COMMANDS`, `Rule::Word`, any
  case): `Commands::mark_synced(cid)`, then `Job::synthetic(channel, sync_docs::PROMPT,
  TurnKind::Bot)`.
- `!work` runs it automatically per card (`[azdo] sync_docs_turn`, default true): one turn with
  `PROMPT` after the implementation turn, before the commit on the card branch, so the docs ride in
  the card's commit and merge ([daily-work](daily-work.md) step 7d). No `mark_synced` there.
- Post-turn button `📚 sync docs` / `📚 Sync docs` (`llm_feedback::SYNC_DOCS_CUSTOM_ID` =
  `saengharness:syncdocs:run`, kind `llm_feedback::SYNC_DOCS_KIND` = `syncdocs`): shown when the
  turn changed the repo (`post_turn::check` `changed`) and `offer_feedback` is true (not a goal
  loop turn). `changed` implies `llm_feedback::qualifies`, so the button always rides in the
  feedback card's one `ActionRow` (`llm_feedback::card_with_sync_docs()`); a turn that only
  verified green gets the plain `llm_feedback::card()`.
- Click (`router::Router::sync_docs`): no channel / no `Commands` / unknown action = ack only,
  WARN `op=sync_docs.button outcome=skipped error=.. next=..`. Else `Commands::mark_synced`
  (the same helper as the command), send `router::Turn{channel, text: PROMPT, kind: Bot}`; a
  dropped turn = WARN `outcome=dropped`, ack, button left enabled. Sent: INFO
  `op=sync_docs.button outcome=started channel=..`, then only that button is disabled
  (`router::disable_one`); the feedback button stays pressable, and pressing feedback leaves the
  sync button pressable too.

## Code
- `crates/common/src/rule_hook/sync_docs.rs`: `PROMPT` (English, to the LLM), `STATE_NAME`
  (`sync_docs.json`), `State {synced, sync_head}`, `load/save`, `mark_synced(path, repo)`.
- `crates/bot/src/dispatch/commands.rs`: `Commands::mark_synced(channel)` (session dir +
  `JobControl::repo`), `Dispatcher::sync_docs` (command).
- `crates/bot/src/llm_feedback.rs`: `card_with_sync_docs`, `SYNC_DOCS_*` consts.
- `crates/bot/src/post_turn.rs`: picks the card; `crates/bot/src/router.rs`: routes the click.

## State `<data>/sessions/<cid>/sync_docs.json`
- `{synced, sync_head}`: written by `mark_synced` (`sync_head` = repo HEAD, `""` = no repo /
  unborn). Failed write: WARN `op=sync_docs.state .. next="sync turn still starts"`. Nothing
  reads it to decide anything today; it records the last sync point.
- Older files with the guard's fields (`sync_turn`, `turn`, `sync_dirty`) still load (serde
  ignores unknown fields); older `rule_hook.json` contexts with `sync_docs` /
  `sync_docs_min_turns` still parse and nothing is refused.

## Tests
- `cargo test -p common --test all rule_hook` (`crates/common/tests/rule_hook.rs`): no refusal
  after a code change, old context/state files parse, `mark_synced` records HEAD.
- `cargo test -p bot --test all sync_docs`: `commands::sync_docs_aliases_*` (each alias starts
  the job, state synced), `commands::sync_docs_button_*` (click: Bot turn with `PROMPT`, state
  synced, only the sync button disabled), `llm_feedback::sync_docs_card_*` (one row, both ids).
