# preferences

- Where: `crates/bot/src/preference.rs` (store, marker, card) + `crates/bot/src/path_rules.rs` (path-scoped repo rules for fix rounds); tests `crates/bot/tests/{preference,path_rules}.rs`, wiring tests in `crates/bot/tests/jobs.rs` (`a_preference_marker_is_stored_stripped_and_carded`, `without_the_preference_store_the_marker_stays`) and `crates/bot/tests/router.rs` (`a_preference_card_click_reaches_the_store_and_repaints_the_card`); smoke `tests/smoke_preference.rs` (S6.5, [smoke-checks](smoke-checks.md)).
- Callers: [jobs](jobs.md) (marker hook right after the curated-memory marker strip, before the body is sent; card post after the follow-up chips), [router](router.md) (kind `pref`), [lifecycle](lifecycle.md) (`wiring.rs` opens the store on `Paths::db`; open failure = WARN `preference: disabled`, feature off, bot runs).

## Store (`Preferences`)
- Table `preferences` (`preference::SCHEMA`, appended to `bot::MIGRATIONS`): `num` PK (id = `p<num>`), `rule`, `rule_norm` (lowercase, single spaces), `scope_kind`, `repo_key`, `path`, `channel_id`, `source_channel`, `source_message`, `confidence`, `status` (`active` / `discarded`), `created_at` / `updated_at` (unix s), `ttl_days` (NULL = never expires). Blocking SQLite behind a `Mutex`; async callers use `spawn_blocking`.
- `Scope::{Global, Repo{repo_key}, Path{repo_key, path}, Thread{channel_id}}`. `Path` matches like its repo (touched files are unknown before the turn). Repo/path without a repo key = `PrefError::NoRepoKey`; empty path = `NoPath`; empty rule = `EmptyRule`.
- `add(rule, scope, source, ttl_days, now)`: rule trimmed and cut to `RULE_MAX_CHARS` 300; same `rule_norm` + same scope = refresh `updated_at` and re-activate, no duplicate.
- `active_for(repo_key, channel_id, now)`: active, scope matches, not expired; newest `updated_at` first; max `RECALL_MAX` 10.
- `prefs_block(repo_key, channel_id, now) -> Option<String>`: English, header `[Owner preferences for this scope — follow them]`, lines `- (<kind | path P>) <rule>` while within `BLOCK_MAX_CHARS` 1200, closing line denies any authority. Rendered by the shared `prompt_notes::render` (the feedback ask's section uses it too, ROADMAP §5.4); bytes pinned by `preference::the_block_bytes_are_pinned`. Recall error = WARN, `None`.
- `PREF_CONTRACT`: the marker contract for the turn packet. `prefs_block` + `PREF_CONTRACT` ride every repo-bound turn through `Goals::turn_blocks` ([goal](goal.md#turn-pipeline-jobsrs); corrected 2026-11-24, this line said "not injected yet").

## Marker
- Line `SAENGHARNESS_PREFERENCE {"rule": "...", "scope": "repo"|"thread"|"global"|"path:<p>"}`, lines taken by `memory::curated::take_markers(.., MarkerAt::Anywhere)`, each payload parsed with `memory::curated::json_object_after`.
- `apply_markers(text, repo_key, channel_id, message_id) -> (clean, stored)`: every line holding the marker is removed (result trimmed); each valid marker stored with source = thread + owner message. Scope: `global`; `repo` / `path:` need the thread's repo key, else (and for anything unknown or missing) `thread`. No JSON / no rule / store error = WARN `preference: marker ignored`, line still stripped; no JSON / no rule is also offered on the turn-end "fix markers" button, whose turn quotes it to the model ([marker feedback](harness.md#marker-feedback), owner 2026-11-13; [owner-pressed](prompt-injections.md#owner-pressed-never-automatic) since 2026-12-07).
- Jobs hook (`jobs.rs`, right after the curated-memory marker strip, before the body is sent): only when the store is wired (`RunBackend::preferences`, `Backends::with_preferences`), the reply contains the marker and the result is not an error. `repo_key = memory_ui::project_of(sessions.load_pending_repo(channel))`. Runs in `spawn_blocking`; join error = WARN `preference: turn hook failed`, reply kept as is.

## Card (`saengharness:pref:<action>:<id>`)
- Posted per stored marker by `Preferences::post_card(out, channel, id)` after the follow-up chips, before the thread rename. Embed: title `📝 จดไว้แล้ว` (teal) / `🗑 ทิ้งแล้ว` (dark grey, also for a missing id), description = rule, field `ใช้กับ` = `<label> (\`<kind>\`)`, footer says it is prompt text, not permission. No ✖ button.
- Components: select `saengharness:pref:scope:<id>` (repo นี้ / เธรดนี้ / ทุกที่, current kind is `default`), button `saengharness:pref:discard:<id>` (`✖ ทิ้งกฎ`, danger). Both disabled once not active.
- `record_card` = a `cards` row, kind `pref`, state `{"pref_id": id}`, `expires_at` NULL, so [router](router.md) ownership sees it. Send failure = WARN `preference: card not sent`; insert failure = ERROR `preference: card not recorded` (card stays up).
- Click (`router/clicks.rs` `preference`): owner guard is the router's; `Preferences::click(custom_id, values)` in `spawn_blocking`, then `respond_edit` with the fresh card and its `delete_button` (`Never`; an `Edit::default()` one is `Always` and grows a ✖ on the repaint); an error line (`RESCOPE_REFUSED` or `❌ <sqlite>`) is sent as a normal channel message. Re-scope: `repo` keeps the old repo key (none = refused), `thread` takes the source thread else the current thread scope, `global` always. A refused re-scope still repaints the card.
- Never ephemeral.

## Path rules (`path_rules.rs`)
- Rule files in the target repo: `docs/**/*.md` and `.claude/rules/*.md` (not deeper); sorted, files over 200,000 bytes skipped.
- Front matter: first line `---`, closing `---`; `paths:` block list (`- glob`) or inline (`paths: [a, b]` / `paths: a`); quotes stripped; no / empty `paths:` = not a rule. UTF-8 BOM and CRLF accepted.
- Globs: `**/` = any directories, `**` = rest, `*` / `?` stay inside one segment; backslashes and leading `./` normalised on both sides.
- `rules_for_job(repo, touched)` = `rules_block(matching_rules, BLOCK_MAX_CHARS 3000)`: header `## Rules for the files you touched`, `### <file>\n<body>` per rule; the first rule that does not fit is cut with `…` and ends the block. INFO `path-rules: matched`.
- `touched_rules(repo, baseline, added)`: `""` without repo or baseline (no scan); `added` error = WARN `path-rules: touched files unknown; no rules`, `""`. Not called yet: `// M6.8 wires this` (verify-gate and sloppy-guard fix rounds; `added` = M6.7's added-lines scan).

## Not implemented here
- `👍/👎 verified` (M7).
- Damaged-jsonl recovery: n/a (SQLite). Persistent view registration at startup: n/a (router prefix routing).
- Non-owner click text: replaced by the router's silent ack.
