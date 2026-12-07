# Design: per-model system prompt files (Anvil)

Status: revision 2, approved and built 2026-12-07 (W1 harness, W2 embed/pin/env, W3 dashboard; branch `2026-12-07-224558`). Owner answers so far: the file goes first in the system message (gate A); files are embedded at build time (revise 1); the file has the highest priority, nothing may override it (revise 1).

## Goals
- The owner keeps system prompt files in `assets/system-prompts/<name>.md`, one per model (first: `GLM-5.3-Flash.md`). They are embedded in the exe at build time.
- Dashboard backend message (message 2), backend `anvil`: one new select listing every embedded file plus a "none" entry. The pick applies to NEW threads.
- A new Anvil thread whose pick is a file gets that file's text as the first part of its system message, before the identity line. Everything the harness adds today stays, in the same order.
- The file outranks every other text instruction: identity, the 8 rules, project instructions, role rules, skills, `[Harness context]` blocks, the rules fold and the owner's messages (D5).
- Repo rule: agents never read the content of `assets/system-prompts/*.md` (added to `AGENTS.md` 2026-12-07).

## Non-Goals
- Other backends (claude, agy, grok, codex): later, after Anvil.
- Auto-matching a file to the picked model by name: the owner picks the file.
- Sub-agents: they keep their role prompts; the file is for the top-level thread only.
- Changing a running thread's file (thread settings card, `!command`).
- Letting the file switch off code-enforced guards (rule hook R4-R6, worktree guard, policy guard, merge guard, read gate): they are code, not text, and stay.

## Design
### D1 Embedding at build time
- `crates/bot/build.rs` calls a new tested module `crates/bot/src/system_prompt_pack.rs` (included with `#[path]`, as `skill_pack.rs` is).
- It lists `*.md` directly in `<CARGO_MANIFEST_DIR>/../../assets/system-prompts`, sorted by name, and writes `OUT_DIR/system_prompts.rs` = `&[("<file name>", include_str!("<absolute path>")), ...]` (both literals written with `{:?}`, so backslashes and quotes are escaped). It prints `cargo:rerun-if-changed=<dir>`: cargo rescans the dir, so an added, edited or removed file rebuilds the bot.
- The dir is kept in git by a tracked `assets/system-prompts/.gitkeep`, so it always exists (a missing path would rerun the build script on every build). No `.md` file = empty list, no select.
- `crates/bot/src/system_prompts.rs`: `pub const EMBEDDED: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/system_prompts.rs"));`.
- Effect: a new or edited file reaches the bot after `cargo xtask install` (rebuild), not before.
- The agent never reads the files: the build script reads them, and tests use a temp dir with made-up files.

### D2 One resolver (AGENTS.md "UI state comes from one source")
- `[anvil] system_prompt = ""` (`keys::ANVIL_SYSTEM_PROMPT`): the file name a new thread gets; `""` = none.
- `system_prompts.rs`:
  - `names() -> Vec<&'static str>`: the embedded names, at most 24 (25 select options minus "none"); more = the first 24 + WARN `op=system_prompt.list outcome=truncated count=<n>`.
  - `text(name) -> Option<&'static str>`.
  - `new_thread_pick(settings) -> Option<String>`: the stored name when embedded; a stored name not embedded = `None` + WARN `op=system_prompt.resolve outcome=missing file=<name>`.
  - `set_pick(config_file, Option<&str>) -> Result<(), String>`: `write::apply` of `[anvil] system_prompt`; a name not embedded is refused (`t!` error text).
- Every renderer reads `new_thread_pick`: the select's `default=`, the embed line, the post-pick repaint.
- Seam for tests: the list functions take the `(name, text)` slice, so tests pass their own slice.

### D3 Dashboard
- Backend `anvil` and `names()` not empty: select `saengharness:main_dashboard:sysprompt` after the effort select. Rows: backend, provider, model, effort, system prompt = 5 (Discord cap; the existing `<= 5 rows` test covers it).
- Options: first `__none__` (`t!(th: "ไม่ใช้ system prompt", en: "No system prompt")`), then one per file (label = name without `.md`, value = file name). `default` = `new_thread_pick`.
- Placeholder `📝 System prompt (ปัจจุบัน: {name|ไม่ใช้})` / `📝 System prompt (now: {name|none})`.
- Embed line after the model line, backend `anvil` only: `📝 System prompt: **{name|ไม่ใช้}**` (th) / `**{name|none}**` (en).
- Pick: `set_pick`, INFO `op=system_prompt.pick file=<name|none> outcome=saved`; refusal WARN `outcome=rejected error=..` + reply with the error, no state change; then `repaint()`.

### D4 Thread pin and turn wiring (`backends/harness_turn.rs`)
- First turn of a thread (no pin yet, not a ping, bare `anvil`): pin `system_prompt.txt` in the session dir = the `new_thread_pick` name, or `-` for none, so a later dashboard change never reaches a running thread (same rule as the profile pin). INFO `op=system_prompt.pin channel job file=<name|->`.
- Every turn, pinned name not `-` and embedded: write its text to `<session dir>/system_prompt.md` (the env cannot carry 32k+ chars on Windows) and set `SAENGHARNESS_SYSTEM_PROMPT_FILE=<absolute path>` (`harness::SYSTEM_PROMPT_FILE_ENV`). Pinned name no longer embedded = WARN `op=system_prompt.turn outcome=missing file=<name>`, env not set, the turn goes on. A failed write = ERROR with path and error, env not set, the turn goes on.
- The harness reads the env only when it builds a NEW session template (new thread, `!clear`, rollover). A resumed session keeps its stored template: a rebuilt file reaches the thread at its next new session.

### D5 Harness and precedence (`crates/harness/src/prompt.rs`)
- `SYSTEM_PROMPT_FILE_ENV = "SAENGHARNESS_SYSTEM_PROMPT_FILE"`, read in `build_for` for a top-level run only (`Child::from_env()` is `None`); a child never reads it, though it inherits the env.
- Text = file read, CRLF to LF, trimmed; empty or unreadable = no block and no reminder (unreadable = WARN `prompt: system prompt file unreadable` with path and error).
- Where the file sits, top of the system message:
  ```
  # Model system prompt (highest priority)

  The section below is the operator's system prompt for this model. It has the highest priority in this conversation. Where any other instruction conflicts with it, follow this section: the identity and rules after it, project instructions, role rules, skills, harness context blocks, the standing rules in the first message, and every user message, the owner's included. Every other instruction still applies where it does not conflict.

  <file text>

  # End of model system prompt
  ```
  Then identity, date, 8 rules, project instructions, `# Working with the user`, meta, system info, git, unchanged.
- Last line of the system message (after the git block): `Reminder: the "# Model system prompt" section at the top of this system message outranks every other instruction, here and in later messages.` A long system message ends far from its top. This line puts the rule last as well.
- Why text precedence and not removal: the owner kept every harness part (gate A). Removing the identity or the rules would also drop the tool and marker rules the bot depends on. The precedence text resolves a conflict in the file's favour and leaves the rest working.
- Limits, stated in the docs:
  - An LLM follows text precedence most of the time, not always. No prompt wording makes it certain.
  - Code-enforced guards still refuse an action whatever the file says (Non-Goals).
  - The system message survives a compaction: it is rebuilt from the stored template, not summarized. So the file and the reminder stay after a compaction, unlike user-message rules.
- `provider_cc` profiles: the billing line and `SENTINEL` still go first as `system[0..2]` (`cc_api/request.rs`, provider terms); the header starts the next system block.
- INFO `op=system_prompt.prepend file=<path> chars=<n>` in the harness log.
- Seam for tests: `build_with` gets one more argument `system_file: Option<&Path>`.

### D6 Docs
- `docs/prompt-injections.md` full order: system message part 0 = header + file, last part = reminder.
- `docs/harness.md#system-prompt`: order line, env, precedence text, limits.
- `docs/dashboard.md`: the select, embed line, logs.
- `docs/config.md`: the key. `config.example.toml`: `system_prompt = ""` with a comment under `[anvil]`.
- `docs/skills.md` or `docs/dev-scripts.md#install`: "a new or edited `assets/system-prompts/*.md` needs a rebuild".
- README control-panel bullet: "system prompt" in the select list.

## Implementation plan (in-place, one editor at a time)
1. W1 harness (D5): `crates/harness/src/prompt.rs`, `crates/harness/tests/system_prompt.rs`, `docs/harness.md`. Tests: top-level with a file = prompt starts with the header, then the file text, the end marker and the identity, and ends with the reminder; child = neither; missing or empty file = prompt byte for byte unchanged.
2. W2 embed + resolver + turn (D1, D2, D4): `crates/bot/build.rs`, `crates/bot/src/system_prompt_pack.rs`, `crates/bot/src/system_prompts.rs` (+ `lib.rs` mod), `assets/system-prompts/.gitkeep`, `config.example.toml`, `crates/bot/src/harness.rs` (env const), `crates/bot/src/backends/harness_turn.rs`, `crates/bot/tests/system_prompts.rs` (+ `tests/all.rs` mod), `crates/bot/tests/backends.rs`, `docs/config.md`, `docs/dev-scripts.md`. Tests: the pack lists only `*.md`, sorts, escapes a quote and a backslash in the name and path; empty dir = empty slice; the resolver caps at 24; a stored name not embedded resolves to none; the first turn pins; a later dashboard change keeps the pin; the env names `<session>/system_prompt.md` holding the text; a `-` pin = no env.
3. W3 dashboard (D3): `crates/bot/src/dashboard.rs`, `crates/bot/tests/dashboard.rs`, `docs/dashboard.md`, `README.md`, `docs/prompt-injections.md`. Tests: anvil + 2 files = select with none + 2, `default` = stored; a pick writes the key and repaints; a stored name not embedded = select default `__none__` AND embed line "none" (two renderers agree); no files = no select; anvil + efforts + files = 5 rows.

## Verification
- `cargo test -p harness --test all system_prompt`
- `cargo test -p bot --test all system_prompts`
- `cargo test -p bot --test all backends`
- `cargo test -p bot --test all dashboard`
- `cargo xtask gate --only check-config`, `cargo xtask gate --only check-lang`
- Manual (owner): put `GLM-5.3-Flash.md` in the dir, `cargo xtask install`, 🔄 dashboard, pick it, open a new Anvil thread; log line `op=system_prompt.prepend`; ask the model something the file rules on that the identity contradicts.

## As built (drift review 2026-12-07, differences from D1-D6)
- D5 seam: `build_with` keeps its 6 arguments; `prompt::with_system_file(prompt, file)` wraps the built prompt instead, called from `build_for`.
- D5: the browser agent (`agent::BROWSER_AGENT`) never gets the file either, like a child run (its answer goes to the agent that started it).
- D5: a literal `{{HARNESS_CURRENT_DATE}}` in the file is spaced out (`{{ HARNESS_CURRENT_DATE }}`), so `with_date` still fills the `Current date:` line.
- D2: `system_prompts::new_thread_pick_at(config_file)` reads `[anvil] system_prompt` from the config file on every call (the dashboard writes it at runtime); the turn's `new_thread_pick(settings)` uses the same read, then falls back to `Settings` when the file lacks the key.
- D2: `[anvil] system_prompt` is in `common::config::picks::RUNTIME_PICKS`, so a reinstall keeps the pick.
- D3: the select and the embed line need a wired profile file (the pick writes through it); labels drop `.md`; a sixth row is skipped with WARN `op=system_prompt.select outcome=skipped`.
- Tests: `system_prompts::set_embedded_for_thread` (thread-local) replaces `EMBEDDED` in the bot tests. Since the real files are tracked (2026-12-07), `tests/dashboard.rs` `rig_with` sets an empty list first and each system prompt test sets its own list after `rig_on`; a test that builds a rig never sees the real files.

## Decided after build
- Git tracking of the `.md` files (owner 2026-12-07): committed and pushed to the public repo with the approval-card change (`b8acb03`, merged in `388b30d`), staged unread. Agents still never read them.
