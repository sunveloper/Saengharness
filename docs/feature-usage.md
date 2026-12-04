# Feature usage
- Where: `crates/bot/src/feature_usage.rs` (`FeatureUsage::hit_at` / `rows` / `first_day`, `known`, `click_name`, `render`, global `install` / `hit`); table `feature_usage` in the bot db (`bot::MIGRATIONS`); report `saengharness diag usage` (`diag_usage` in `src/main.rs`).
- Purpose: owner decides which features to cut. Collect ≥30 days (M9 soak) before cutting anything; a feature used once a month still shows.

## Counting
- Row per local day + name: `count`, `first`, `last` (epoch s). Write failure = WARN, never fails the turn.
- Global counter installed only by the production boot (`src/main.rs`, wiring closure, after the instance lock). Tests and `diag` never install, so their `hit` is a no-op.
- Names and where they are counted:
  - `cmd:!<command>`: `Dispatcher::message`, every chain command from `dispatch::parse` (retired `!research` included).
  - `short:<key>`: `Dispatcher::message`, fuzzy shorthand hit (`dispatch::shorthand`).
  - `click:<kind>[:<action>]`: `Router::click` after the owner guard; `:<action>` only when the second id segment is `[a-z_]+` (dashboard actions), ids dropped (`click_name`).
  - `backend:<name>`: `jobs.rs`, phase `backend` of every job turn.
  - `tool:<name>`: `memory_feed::Feed::after_turn`, every tool call in the job trace.

## Report
```
saengharness [--config <file>] diag usage [--days 30]
```
- Window: the last `--days` local days, today included. Rows least used first (count, then name), columns `count`, `last` (local day), `name`.
- Then `never used in <days> days (<n>):` = `known()` names (all chain commands, shorthands, backends) with no hit in the window. Clicks and tools appear only once used.
- No hit ever: `feature-usage: no hits recorded yet`.
- Exit: 0; 1 `error: no db at <path>` (bot never ran on that data dir).

## Tests
- `crates/bot/tests/feature_usage.rs` (7); `tests/diag_cli.rs` `usage_*` (2); smoke S9.9 `tests/smoke_feature_usage.rs` (global `install` + `hit` into a temp db, built binary reads it back).

## Log lines
- WARN `feature-usage: hit not saved` (feature, error); `feature-usage: read failed` (error); `feature-usage: store not opened` (error, boot); `feature-usage: already installed, kept the first`.
