# Skill import + skill hint

Owner 2026-12-04. Status: built (W1-W3 merged), except the oil-ui v0.34.11 update + `oil-motion-effect`: deferred (needs ~3,200 Chinese lines translated; tracked in docs/skills.md Upstreams). ui-ux-pro-max: data/scripts dropped, SKILL.md has no calls to them.

## Goals
- Import a curated set of skills from 5 upstreams into `assets/skills/` (owner: "keep only the usable ones", exe +1-2 MB zipped).
- Every non-role embedded skill reaches both backends' native skill listing (today only multi-file bundles do).
- Weak or search-shy models find and load a skill when the owner says `ใช้สกิล ...`, `หาสกิล ...`, `ใช้ skill ...`, `ใช้ทักษะ ...` (and English `use skill ...`, `find skill ...`): the bot adds an English hint to that turn naming the matching local skills and the exact call to load one. Local library only, never online.
- Harness `skill` tool gains a `query` search and a "did you mean" on a miss.

## Non-Goals
- No online skill search, no `npx skills` changes.
- No change to the Claude CLI's own `Skill` tool (we cannot add a parameter to it); Claude gets the bot hint only.
- No auto-loading of a skill body into the prompt (the hint names it; the model loads it).

## Selection (decided; owner answered scope only, the rest follows existing policy)
- License: all MIT (vercel-labs: README `## License` = MIT, no file; add a NOTICE line).
- Names: front-matter `name` must equal the dir (`harness/src/skills.rs:98`). Upstream names kept when already specific; generic names get a source prefix.
- `expo/skills` @ `1223b9b`: all 25 (`plugins/expo/skills/*`, `plugins/expo-experiments/skills/*`), names as upstream (`expo-*`, `eas-*`). Drop `agents/openai.yaml`.
- `vercel-labs/agent-skills` @ `5a37a63`: `composition-patterns`, `react-best-practices`, `react-native-skills`, `react-view-transitions` (dirs renamed to their front-matter names `vercel-*`), `web-design-guidelines`, `writing-guidelines`, `deploy-to-vercel`, `vercel-cli-with-tokens`. Skip `vercel-optimize`.
- `nextlevelbuilder/ui-ux-pro-max-skill` @ `eceaaca` (`.claude/skills/` only, skip `cli/assets/skills`): `ui-ux-pro-max` (SKILL.md + references; its data/scripts only if the dir stays <= 1 MB, else dropped and the SKILL.md lines that call them removed), `uupm-design`, `uupm-design-system`, `uupm-brand`, `uupm-slides`, `uupm-banner-design`. Skip `ui-styling`. Drop `scripts/tests/`.
- `plugin87/ux-ui-agent-skills` @ `d0ee2fa` (`.claude/skills/`): every skill except `gate`, `observe`, `ship`, `scaffold-project` and the `leaky` fixture, each renamed `uxui-<name>`; a body that names a dropped kit skill/hook gets that line removed.
- `oil-oil/oil-ui` @ `3f16d88` (v0.34.11): update `oil-ui` and add `oil-motion-effect`, same policy as v0.25.0 (docs/skills.md Upstreams): English only, `check_update.*` / `recommend_once` / Pro prompts dropped, upstream `LICENSE` dropped.
- Non-English text in any imported file is translated to English (check-lang).

## Design
### A. Import (W1)
- Files under `assets/skills/<name>/`; single-file skills = one `embedded!` line in `crates/bot/src/skills.rs`.
- `skill_pack::pack_all` packs every `assets/skills/<name>/` except `role-*` / `specialty-*` (today: only dirs with >1 file), so `extract_all` puts every skill in `<data>/skills-embedded` and the harness + Claude listings show all of them.
- Tests: `crates/bot/tests/skills.rs` counts (`EMBEDDED.len()`, names, `BUNDLED` list) updated; one test asserts every `assets/skills` dir name equals its front-matter `name` and passes `valid_name`.
### B. Bot hint (W2)
- New `crates/bot/src/skill_hint.rs`:
  - `fn trigger(owner_text) -> Option<Ask>`: regex (Thai lines marked `// lang-ok`) for `ใช้สกิล|หาสกิล|ใช้ทักษะ|หาทักษะ|ใช้ skill|หา skill|use (the )?skill|find (a )?skill|search skills?` (case-insensitive); `Ask { query: String, find: bool }` (`find` for หา/find/search).
  - `fn rank(query, skills: &[(name, description)]) -> Vec<(name, score)>`: exact name (also with `-`/space folded) = top; then token overlap on name (x3) + description (x1); ties by name. Pure, unit tested.
  - `fn hint(ask, ranked, backend) -> Option<String>`: English block `[Skill hint]`: exact match: "The owner asked for skill `X`. Load it first: <call>." Else top 5 lines `- name: description (<=120 chars)` + "Load the best fit now with <call> before answering; only if none of these fits the request, say so and continue without one." (reworded 2026-12-04: the earlier "if none fits, say so" let models skip loading, smoke S11.290/291) `<call>` = harness `skill {"name": "X"}`, claude `the Skill tool with skill "X"`. No match: "No local skill matches `q`; list them with the skill tool / `!skills`."
- Wiring: `jobs.rs` prompt assembly (next to the marker-feedback block, ~line 1934), owner turns only (`TurnKind::Owner`), source list = `Skills` library (embedded + `<data>/skills`, drafts and role/specialty excluded). INFO `op=skill_hint matched=<n> exact=<bool> query=<redacted 80>`.
- Config: `SAENGHARNESS_SKILL_HINT = "on"` (`config.example.toml`, `keys::`).
### C. Harness `skill` tool (W3)
- `crates/harness/src/tools/session_tools.rs` `SkillTool`: `name` stays; new optional `query` (string): returns up to 8 `name: description` lines ranked like B (own copy of `rank` in `crates/harness/src/skills.rs`; the bot does not depend on harness). Neither given = error naming both.
- Miss on `name`: "Skill 'x' not found. Closest: a, b, c (call skill {\"query\": \"...\"} to search)."
- `<available_skills>` descriptions cut to 160 chars (full text via `query`/load) to keep ~80 skills small; `SKILL_DESCRIPTION` adds one line: "Search: {\"query\": \"react performance\"}. When the user says use/find a skill, search or load before anything else."

## Implementation plan
- W1 (coder, assets + crates/bot/src/{skills.rs,skill_pack.rs} + crates/bot/tests/{skills.rs,skill_pack.rs} + docs/skills.md, docs/third-party-notices.md, README row): fetch each upstream at the pinned sha (`git clone` into a temp dir outside the repo), copy per Selection, rename, translate, drop listed files; update counts and tests; record shas in docs/skills.md Upstreams.
- W2 (coder, crates/bot/src/{skill_hint.rs,lib.rs,jobs.rs,backends.rs if a key reader is needed}, crates/bot/tests/skill_hint.rs + all.rs mod, config.example.toml, docs/skills.md new `## Skill hint` section, docs/config.md): runs after W1 merges (needs the final library for its test fixture only if it uses real names; else parallel with fixture names).
- W3 (coder, crates/harness/src/{skills.rs,tools/session_tools.rs}, crates/harness/tests/ skill tests, docs/harness.md#skills): parallel with W1/W2.

## Verification
- W1: `cargo test -p bot --test all skills`, `cargo test -p bot --test all skill_pack`, `cargo xtask gate --only check-lang`
- W2: `cargo test -p bot --test all skill_hint`, `cargo xtask gate --only check-config`
- W3: `cargo test -p harness --test <skills test target> skill`
- Size: `ls -l` of the zipped bundles in `OUT_DIR` vs before; target total growth <= 2 MB.
