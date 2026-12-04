# Skill hint

Design: [skill-import-and-hint B](designs/skill-import-and-hint.md#b-bot-hint-w2). Code: `crates/bot/src/skill_hint.rs`, wired in `crates/bot/src/jobs.rs` (prompt assembly, before the new-thread language anchor/folded rules and the marker-feedback block). Tests: `crates/bot/tests/skill_hint.rs` (`cargo test -p bot --test all skill_hint`).

## What
- An owner turn (`TurnKind::Owner` only) whose text matches the trigger gets an English `[Skill hint]` block prepended to its prompt, naming matching local skills and the exact call that loads one. Never searches online; never loads a skill body itself.
- Backends: `anvil` (call `skill {"name": "X"}`) and `claude` (call `the Skill tool with skill "X"`). Any other backend: no hint.

## Trigger (`skill_hint::trigger`)
- Regex, case-insensitive: Thai `ใช้|หา` + optional space + `สกิล|ทักษะ|skill`; English `use (the )?skill`, `find (a )?skill`, `search skills?` (word-bounded: `reuse skill` does not match).
- `Ask.query` = text after the trigger, first line, trimmed of whitespace, backticks, quotes, `:`. Empty query = no hint.
- `Ask.find` = search verb (`find`, `search`, Thai `หา`); not used for the text yet.

## Source and ranking
- List: `Backends::skill_hint_skills` = `skills::Library::list()` (embedded + `<data>/skills`); `None` when `[saengharness] skill_hint` is falsy (`off`, `false`, `0`, `no`, `""`) or no `Skills` store is wired.
- Excluded in `for_turn`: names `role-*`, `specialty-*`, descriptions ending `⏳ draft`.
- `skill_hint::rank` (copy of `harness::skills::rank`; bot does not depend on harness): exact name, also with `-`/whitespace folded, scores 1000; else per distinct query token: name hit x3 + description hit x1; score 0 dropped; ties by name.

## Text
- Exact: `[Skill hint] The owner asked for skill `X`. Load it first: <call>.`
- Fuzzy: `[Skill hint] Local skills matching `q`:` + top 5 `- name: description` (description cut to 120 chars) + `Load the best fit now with <call> before answering; only if none of these fits the request, say so and continue without one.` (`<call>` names `<name>`). Loading is the default: the earlier ending `if none fits, say so.` let models skip the load (S11.290/S11.291 runs, 2026-12-04: no skill call on either backend).
- None: `[Skill hint] No local skill matches `q`; list them with the skill tool or `!skills`.`

## Log
- INFO `skill-hint: block added` with `op=skill_hint matched=<n> exact=<bool> query=<scrubbed, 80 chars>` (`common::redact::scrub`). WARN `skill-hint: task failed, no hint` on a join error.

## Smoke
- S11.290 (claude) / S11.291 (anvil) `tests/smoke_skill_hint.rs` (`cargo test --test all smoke_skill_hint:: -- --ignored --nocapture`): hint built by `for_turn` over the real embedded library, sent with the owner text to a real backend, no Discord. Asserts: the use ask loads exactly `expo-router`; the find ask, run 3 times, loads a skill the fuzzy hint lists every time. Measured 2026-12-04 with the reworded fuzzy ending: claude (haiku) `ใช้สกิล expo-router` -> `Skill` `expo-router`; `หาสกิล react performance` -> `vercel-react-best-practices` 3/3. anvil (z.ai) `expo-router`; find `vercel-react-best-practices` 3/3. Before the reword (ending `if none fits, say so.`) the find ask loaded no skill on either backend.

## Transcript
- The stored transcript drops the block: `session::transcript::INJECTED_PREFIXES` entry `(skill_hint::HEADER, "\n\n")`, innermost (after the folded new-thread rules). The hint text must stay one paragraph (no blank line inside).
