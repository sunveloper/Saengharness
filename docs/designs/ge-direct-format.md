# ge-direct-format: GE threads run Direct + in place; tool_call repair; per-send reminder

Owner 2026-12-12 (gate answer: all of it). Evidence: thread `TH` on profile `ge_neon`, 2026-12-12 00:11-00:18,
`%LOCALAPPDATA%/Saengharness/logs/saengharness.log`.

## Problem
- Orchestrator mode on GE: a one-line `package.json` edit took 194 s; the coder child opened a new GE chat and
  pasted 48 215 chars (`op=ge_web.page.send chars=48215`). GE has one tab and no parallel chats (owner exception
  2026-12-10), so children never run in parallel anyway; worktrees buy nothing without children.
- `WARN ge-web: malformed tool_call ... cause=trailing characters at line 1 column 156` (00:15:23): one retry
  round-trip (~8 s). The raw answer was not logged, so the cause cannot be inspected.
- A retry that fails again silently turns the raw text into content (`route.rs` `exchange`).
- Every GE turn logged `memory.obs marker=missing`; the last turn answered in English to a Thai message. The rules
  sit only at the top of a long chat (`render_first`); incremental sends (`plan_send`, `new_chat=false`) carry none.

## Goals
- D1 A thread whose profile runs on the ge_web provider resolves to `Mode::Direct` always.
- D2 Same thread resolves to `Workspace::InPlace` always.
- D3 The settings card shows both selects greyed with a reason line for such a thread (as a card thread today).
- D4 `codec::parse_answer` repairs a `tool_call` body that holds one valid JSON object followed by extra text
  (serde "trailing characters"): take the first JSON value; no retry when the repair yields a well-shaped call.
- D5 Every malformed answer (repaired or not) logs the raw answer: WARN `op=ge_web.codec step=repaired|malformed
  cause= raw=<first 2000 chars>`; a failed retry logs ERROR `op=ge_web.chat step=retry_failed raw= next=content`.
- D6 Every incremental send (`plan_send` with `new_chat=false`) ends with a short English reminder: tool calls only
  as `tool_call` blocks per the rule; end the final answer with the marker lines the instructions require; reply in
  the language of the user's latest message. First sends already carry `RULE`; append the same reminder there too.

## Non-Goals
- No change for other providers or profiles. No change to the retry count (still one).
- No new config key: the rule is fixed by provider.

## Design
- D1: `profile_ge_neon` gets `orchestrator = false` in `config.example.toml` (existing opt-out path:
  `Backends::mode_inputs` -> `profile_ok = false` -> `orchestrator::mode` = Direct; `thread_settings::lock` =
  `Lock::ProfileOptOut`). Also a code-level guard so a profile edited back to true still runs Direct on GE:
  `mode_inputs` treats a resolved profile whose provider is this bot's ge_web route (`on_ge_web`) as
  `profile_ok = false`, logging INFO `op=agent_mode reason=ge_web`.
- D2: the one workspace resolver gets the same fact. `thread_settings::resolved_workspace(sessions, channel)` is
  called from `jobs.rs` without the profile; add a session-level check alongside `sessions.is_card(channel)`:
  the thread's resolved profile is on ge_web. Implementation choice for the coder: either pass a
  `ge: bool` computed by `Backends` (preferred when all callers can reach it) or read the thread's pinned profile
  (`profile.txt`) + provider base url. Every caller of `resolved_workspace` must agree (AGENTS.md "UI state comes
  from one source"): one test asserting the card renderer and the turn env agree for a GE thread whose stored
  workspace is `worktree`.
- D3: `thread_settings::Lock` gains `GeWeb` (`t!` th/en reason "Gemini Enterprise (aipass): Direct + In-place
  only"); the workspace select greys like for a card thread.
- D4/D5: `codec.rs` `finish_block`: on `Err(e)` for a `tool_call` block, try
  `serde_json::Deserializer::from_str(&body).into_iter::<Value>().next()`; an object with string `name` is a call,
  `Parsed` gets a new field `repaired: Option<String>` (the cause) instead of `error`. `route.rs` logs D5 lines.
- D6: `codec::REMINDER` const (English), appended in `plan_send` / `render_first`.

## Implementation plan
1. `crates/bot/src/ge_web/codec.rs` + `crates/bot/tests/ge_web_*.rs`: D4 repair (tests: trailing text after the
   object = 1 call no error; two objects in one block = first taken, repaired set; garbage = error as today), D6
   reminder (test: incremental send ends with REMINDER).
2. `crates/bot/src/ge_web/route.rs`: D5 logs (raw truncated to 2000 chars, char-boundary safe).
3. `crates/bot/src/backends.rs`, `crates/bot/src/thread_settings.rs`, `crates/bot/src/jobs.rs` (callers),
   tests in `crates/bot/tests/`: D1 guard, D2 resolver, D3 lock; agreement test.
4. `config.example.toml`: `orchestrator = false` on `[profile_ge_neon]` with a comment. Owner's `config.toml`
   (root + installed) gets the same line (not staged).
5. Docs: `docs/ge-web.md` (Direct + in place rule, repair, reminder, log lines), `docs/orchestrator.md` and
   `docs/dispatch.md` lock lines, design As built.

## As built (D1-D3, 2026-12-12)
- D2 choice: `ge: bool` from `Backends`. `Backends::thread_on_ge_web(cid)` resolves the thread's
  profile from its stored backend (`SessionStore::get_backend`) the same way `mode_inputs` does
  (`Backends::thread_profile`) and checks `on_ge_web`. `resolved_workspace(sessions, channel, ge)`
  stays the one resolver; `Backends::workspace` (harness env, tests) passes it, `jobs.rs` callers
  read `RunBackend::thread_on_ge_web` (default false); `thread_settings::earlier` takes a
  `ge: &dyn Fn(u64) -> bool` per listed thread.
- D1: `mode_inputs` returns `(enabled, card, profile_ok = false, ge = true)` for a ge-web profile
  before the opt-out check, INFO `op=agent_mode reason=ge_web`. `config.example.toml`
  `[profile_ge_neon] orchestrator = false`.
- D3: `Lock::GeWeb` (checked after `ConfigOff` and `CardThread`); `Space.locked: Option<Lock>`,
  `Space::locked_by(lock)`, `workspace_reason(lock)`; presses refused via `card_refuses(ge, ..)`
  with `Note::GeWeb`.
- Tests: `bot/thread_settings::thread_settings_ge_web_thread_resolves_direct_and_in_place`,
  `bot/backends::a_ge_web_thread_runs_direct_and_in_place_in_every_renderer` (stored
  orchestrator + worktree, profile `orchestrator = true`: Direct, `Lock::GeWeb`, workspace,
  `SAENGHARNESS_WORKSPACE` and prompt line agree on `in_place`).

## Verification
- `cargo test -p bot --test all ge_web`
- `cargo test -p bot --test all thread_settings`
- `cargo test -p bot --test all orchestrator`
- `cargo xtask gate --only check-config`
- Live (owner, after install): new GE thread: card greyed Direct + In-place; a small edit finishes with no
  `op=ge_web.page.new_chat` mid-turn; reply ends with markers, in Thai.
