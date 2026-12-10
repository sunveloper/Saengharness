# Third-party notices

## Licence texts
- This repo's own code: MIT OR Apache-2.0, root `LICENSE-MIT` + `LICENSE-APACHE`.
- `docs/licenses/<slug>.txt` holds each upstream LICENSE verbatim (fetched from the upstream `main` branch 2026-12-04). A text already shipped in-tree is not copied again. Sections below that carry a full MIT block (ccusage, mcpsurfr, ammonia, ddgs, rust-anything) stay as written.
- Skill dir(s) -> upstream, SPDX, licence file:
  - `oil-ui`, `oil-motion-effect` -> oil-oil/oil-ui, MIT (Copyright (c) 2026 oil-oil), `licenses/oil-ui.txt`. No LICENSE file ships in the skill dirs (owner 2026-11-03; `tests/skills.rs` asserts it); this page is the notice.
  - `caveman`, `caveman-commit`, `caveman-review`, `caveman-help`, `caveman-compress`, `caveman-stats`, `cavecrew` -> JuliusBrussee/caveman, Apache-2.0, `licenses/caveman.txt` + `licenses/caveman-NOTICE.txt`.
  - `superpowers` -> obra/superpowers, MIT (Copyright (c) 2025 Jesse Vincent), `licenses/superpowers.txt`.
  - `graft` -> NanoNets/Graft (redirects to trailhq/Trail-Code), MIT (Copyright (c) 2026 Context Graph Engine contributors), `licenses/graft.txt`.
  - `spec`, `converge` -> github/spec-kit, MIT (Copyright GitHub, Inc.), `licenses/spec-kit.txt`.
  - `expo-*`, `eas-*` -> expo/skills, MIT, `licenses/expo.txt`.
  - `ui-ux-pro-max`, `uupm-*` -> nextlevelbuilder/ui-ux-pro-max-skill, MIT, `licenses/ui-ux-pro-max.txt`.
  - `uxui-*` -> plugin87/ux-ui-agent-skills, MIT, `licenses/ux-ui-agent-skills.txt`.
  - `leanrea` -> aicodeking/leanrea, MIT, `licenses/leanrea.txt`.
  - `ponytail` -> DietrichGebert/ponytail, MIT, `licenses/ponytail.txt`.
  - `diagram-design` -> cathrynlavery/diagram-design, MIT (Copyright (c) 2025 Cathryn Lavery per the audit), `licenses/diagram-design.txt`.
  - `i-have-adhd` -> ayghri/i-have-adhd, MIT, `licenses/i-have-adhd.txt`.
  - `logo-design` -> kaankiziltug/logo-design-skill, MIT, `assets/skills/logo-design/LICENSE` (in-tree, identical to upstream).
  - `vercel-*`, `web-design-guidelines`, `writing-guidelines`, `deploy-to-vercel` -> vercel-labs/agent-skills, MIT per its README only, no licence file (see below).
  - `scrutinize` -> thananon/9arm-skills, NO licence published (see below).
  - `egm` personas (`assets/egm/`) -> google/elephant-goldfish-model, Apache-2.0, `assets/egm/LICENSE` (in-tree, identical to upstream).
  - rust-anything (downloaded release `v5.1.1` binary, no in-tree source) -> erkamyaman/rust-anything, MIT OR Apache-2.0, MIT text in § rust-anything below, `LICENSE-APACHE` in the release zip.
  - `vendors/craft-anything-patched` -> storytold/craft-anything, MIT OR Apache-2.0, `licenses/craft-anything-MIT.txt` + `licenses/craft-anything-APACHE.txt`.
  - `token-efficiency` (prompt rules, no skill dir) -> undefdev/token-efficiency, MIT, `licenses/token-efficiency.txt`.
- Code adapted into this repo's Rust crates (translated from TypeScript / Python and modified) -> upstream, SPDX, licence file; one section each at the end of this page. Every file from an Apache-2.0 upstream says so in its first line (licence section 4(b)); keep that line, and add it to a new file adapted from one:
  - memory store and search -> thedotmack/claude-mem, Apache-2.0, `licenses/claude-mem.txt` + `licenses/claude-mem-NOTICE.txt`.
  - in-process harness and LLM client -> CodebuffAI/freebuff (formerly codebuff), Apache-2.0, `licenses/codebuff.txt` + `licenses/codebuff-NOTICE.txt`.
  - subscription API proxies -> cheaper-inference/OmniRoute (formerly diegosouzapw/OmniRoute), MIT, `licenses/omniroute.txt` (text of the adapted commit, not `main`).
  - computer use, curated memory -> NousResearch/hermes-agent, MIT, `licenses/hermes-agent.txt` (text of the adapted commit, not `main`).
- Own work, no upstream: `self-repair`, `role-*`, `specialty-*`.
- Open items for the owner: `scrutinize` (no upstream licence); `diagram-design` and `i-have-adhd` origin is inferred, not recorded by the original import (see their sections).

## ccusage
- Source: https://github.com/ccusage/ccusage @ `b40f511`
- Used in: `crates/common/src/usage/` (pricing + cost logic adapted from
  `rust/crates/ccusage-core/src/{pricing,cost}.rs`; `models-dev-pricing.json` copied from
  `rust/crates/ccusage-pricing-snapshots/src/`), `crates/common/tests/usage_cost.rs` (adapted tests).

```
MIT License

Copyright (c) 2025 ryoppippi

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## mcpsurfr
- Source: https://github.com/nkapila6/mcpsurfr @ `c85c335`
- Used in: `crates/harness/src/tools/surf/` (search -> pages -> extract -> passages pipeline adapted from `src/mcpsurfr/main.py`, `utils/{fetch,extract,passages}.py`).

```
MIT License

Copyright (c) 2025 Nikhil Kapila

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## ammonia
- Source: crates.io `ammonia` 4.2.5 (https://github.com/rust-ammonia/ammonia), license
  `MIT OR Apache-2.0` (MIT chosen below); pulls `maplit` 1.0.2 (`MIT/Apache-2.0`).
- Used in: `crates/bot/src/work_board_api.rs` `sanitize_html` (HTML allow-list sanitizer for the
  `/work` page's Azure DevOps fields and comments). Dependency only, no source copied.

```
Copyright (c) 2015-2022 The ammonia Developers

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## ddgs
- Source: https://github.com/deedy5/ddgs @ `8e74959`
- Used in: `crates/harness/src/tools/surf/engines.rs` (request shapes and result selectors of `ddgs/engines/{wikipedia,bing,mojeek,brave,duckduckgo}.py`).

```
MIT License

Copyright (c) 2022 deedy5

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## rust-anything
- Source: https://github.com/erkamyaman/rust-anything release `v5.1.1` (binary zip `rust-anything-v5.1.1-x86_64-pc-windows-msvc.zip`)
- License: MIT OR Apache-2.0. The MIT text is below. Apache-2.0: `LICENSE-APACHE` inside the release zip (not pasted here).
- Used as the downloaded `rust-anything.exe` the bot embeds and extracts (`vendored_build::PINNED_RUST_ANYTHING`; no source in the repo since 2026-12-04; [rust-anything](rust-anything.md)).

```
MIT License

Copyright (c) 2026 Erkam Yaman (erkamyaman)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Token-efficiency pipeline ideas (no code copied)
- `crates/common/src/efficiency/` was written from the spec in `docs/designs/token-efficiency.md`: no upstream source file was copied. Ideas credited: never-worse / pays guards and stash marker (tokenade, MIT OR Apache-2.0), safety needles, lossless collapse and VCS passthrough (lean-ctx, Apache-2.0), scrub/elide tool policy (Chisle, MIT), search-shaped prefix cut (lean-ctx GH#1663). rtk engine (BUSL-1.1) and serena (GPL-3.0+) were not used.
- Command filters (`crates/common/src/efficiency/filters/`, `docs/designs/token-efficiency-p1-filters.md`): ideas only, no code copied. Which output lines of `git status|diff|log`, `cargo build|test`, `pytest`, `npm|pnpm install` and `docker build` are noise comes from the rtk CLI filter shapes (rtk, Apache-2.0 files under `src/cmds/{git,rust,python,js}`); the VCS-owner rule (a VCS command's output is never judged by build/test needles) is lean-ctx `has_vcs_owner` (Apache-2.0). The rtk engine and proxy (BUSL-1.1) were not read or used.
- A later item that copies upstream code adds that repo's own section here in the same change.

## ponytail
- Source: https://github.com/DietrichGebert/ponytail (`skills/ponytail/SKILL.md`, v5)
- License: MIT, Copyright (c) 2026 DietrichGebert; full text `licenses/ponytail.txt`.
- Used in: `assets/skills/ponytail/SKILL.md` (v5 text; marker `shortcut:` kept as `ponytail:`; modified), the Build sections of `assets/prompts/{backend_rules,sub_agent_rules}.md`.

## caveman
- Source: https://github.com/JuliusBrussee/caveman (`plugins/caveman/skills/caveman/SKILL.md`, 3.2 wording)
- License: Apache License 2.0 (https://www.apache.org/licenses/LICENSE-2.0); the upstream LICENSE file is in the repository above.
- Copyright: `Copyright 2026 Julius Brussee` (upstream `NOTICE`).
- Used in: `assets/skills/caveman/SKILL.md` (modified: upstream wording merged into this repo's text, intensity levels and wenyan modes kept), the Talk section of `assets/prompts/backend_rules.md`.

## token-efficiency
- Source: https://github.com/undefdev/token-efficiency (`skills/token-efficiency/CORE.md`)
- License: MIT, Copyright (c) 2026 Tarek Sabet; full text `licenses/token-efficiency.txt`.
- Used in: three rules (a capped search does not prove absence, keep the exit status when piping, no polling loops) in the token-discipline sections of `assets/prompts/{backend_rules,sub_agent_rules}.md`.

## leanrea
- Source: https://github.com/aicodeking/leanrea (`leanrea/SKILL.md`)
- License: MIT, Copyright (c) 2026 AICodeKing; full text `licenses/leanrea.txt`.
- Used in: `assets/skills/leanrea/SKILL.md` (verbatim body plus front matter), `assets/skills/leanrea/NOTICE.md`.

## expo/skills
- Source: https://github.com/expo/skills @ `1223b9b` (`plugins/expo/skills/*`, `plugins/expo-experiments/skills/*`)
- Used in: `assets/skills/expo-*`, `assets/skills/eas-*` (25 skills; `agents/openai.yaml` and `eas-workflows/scripts/` dropped, one Japanese sample replaced; modified). `assets/skills/expo-animation/LICENSE` (MIT, Copyright (c) 2026 Emil Kowalski) kept as shipped.
- License: MIT, Copyright (c) 2025-present 650 Industries, Inc. (aka Expo); full text `licenses/expo.txt`.

## vercel-labs/agent-skills
- Source: https://github.com/vercel-labs/agent-skills @ `5a37a63` (`skills/*`)
- License: MIT, stated only in the upstream README `## License` section (https://github.com/vercel-labs/agent-skills/blob/5a37a63/README.md); the repository ships no LICENSE file and names no copyright holder, so none is claimed here and no text is stored in `licenses/`.
- Used in: `assets/skills/vercel-composition-patterns`, `vercel-react-best-practices`, `vercel-react-native-skills`, `vercel-react-view-transitions` (dirs renamed to their front-matter names), `web-design-guidelines`, `writing-guidelines`, `deploy-to-vercel`, `vercel-cli-with-tokens` (`README.md`, `metadata.json` dropped).

## nextlevelbuilder/ui-ux-pro-max-skill
- Source: https://github.com/nextlevelbuilder/ui-ux-pro-max-skill @ `eceaaca` (`.claude/skills/*`)
- Used in: `assets/skills/ui-ux-pro-max` (SKILL.md rewritten without the search scripts, references kept), `assets/skills/uupm-{design,design-system,brand,slides,banner-design}` (renamed; tests and AI image-generation scripts dropped; modified).
- License: MIT, Copyright (c) 2024 Next Level Builder; full text `licenses/ui-ux-pro-max.txt`.

## plugin87/ux-ui-agent-skills
- Source: https://github.com/plugin87/ux-ui-agent-skills @ `d0ee2fa` (`.claude/skills/*`)
- Used in: `assets/skills/uxui-*` (22 skills renamed `uxui-<name>`; `gate`, `observe`, `ship`, `scaffold-project` not imported; cross references and one Thai description reworded; modified).
- License: MIT, Copyright (c) 2026 Thientan Soparat; full text `licenses/ux-ui-agent-skills.txt`.

## oil-ui, oil-motion-effect
- Source: https://github.com/oil-oil/oil-ui v0.34.11 @ `3f16d88` (2026-12-04).
- License: MIT, Copyright (c) 2026 oil-oil; full text `licenses/oil-ui.txt`.
- Used in: `assets/skills/oil-ui`, `assets/skills/oil-motion-effect` (translated to English; modified). Dropped from the skill dirs: the upstream `LICENSE` file and MIT note (owner 2026-11-03; `tests/skills.rs` asserts no `LICENSE` in `oil-ui`; this page is the notice), `scripts/check_update.{py,sh}`, `recommend_once.py`, `scripts/oiloil-image.mjs`, `assets/readme/*.webp`, `README*`, `.github/`, `tests/`. Details: [skills](skills.md).

## caveman family
- Source: https://github.com/JuliusBrussee/caveman. Upstream has all seven skills: `caveman`, `caveman-compress`, `caveman-stats`, `cavecrew` under `plugins/caveman/skills/`; `caveman-commit`, `caveman-review`, `caveman-help` under `skills/` (checked 2026-12-04, `main`).
- License: Apache-2.0; full text `licenses/caveman.txt`, upstream `NOTICE` (Copyright 2026 Julius Brussee) `licenses/caveman-NOTICE.txt`.
- Used in: `assets/skills/{caveman-commit,caveman-review,caveman-help,caveman-compress,caveman-stats,cavecrew}` (this repo's text differs from upstream `main`; modified; difflib similarity of SKILL.md measured 2026-12-04: `caveman-commit` 0.92, `caveman-review` 0.91, `caveman-compress` 0.87, `cavecrew` 0.79, `caveman-help` 0.59, `caveman-stats` 0.07; `caveman-stats` is effectively rewritten, same name only). `caveman` itself: see the caveman section above.

## obra/superpowers
- Source: https://github.com/obra/superpowers
- License: MIT, Copyright (c) 2025 Jesse Vincent; full text `licenses/superpowers.txt`.
- Used in: `assets/skills/superpowers/SKILL.md` (adapted for a chat-driven bot: no subagents, no worktrees, no plan-mode UI; modified).

## graft
- Source: https://github.com/NanoNets/Graft, now redirecting to https://github.com/trailhq/Trail-Code (text fetched from the redirect target).
- License: MIT, Copyright (c) 2026 Context Graph Engine contributors; full text `licenses/graft.txt`.
- Used in: `assets/skills/graft/SKILL.md`.

## github/spec-kit
- Source: https://github.com/github/spec-kit
- License: MIT, Copyright GitHub, Inc.; full text `licenses/spec-kit.txt`.
- Used in: `assets/skills/spec`, `assets/skills/converge` (adapted; modified).

## kaankiziltug/logo-design-skill
- Source: https://github.com/kaankiziltug/logo-design-skill
- License: MIT; text shipped in-tree as `assets/skills/logo-design/LICENSE` (identical to upstream, audit 2026-12-04).
- Used in: `assets/skills/logo-design`.

## google/elephant-goldfish-model
- Source: https://github.com/google/elephant-goldfish-model (SHA in `assets/egm/NOTICE`)
- License: Apache-2.0; text shipped in-tree as `assets/egm/LICENSE` (identical to upstream, audit 2026-12-04).
- Used in: `assets/egm/` personas (copied verbatim).

## storytold/craft-anything
- Source: https://github.com/storytold/craft-anything v0.6.1
- License: MIT OR Apache-2.0, Copyright (c) 2026 ArtCraft Team and the Craft Anything contributors; texts `licenses/craft-anything-MIT.txt`, `licenses/craft-anything-APACHE.txt`. Upstream v0.6.1 declares MIT OR Apache-2.0; the vendor carries `LICENSE-MIT` and `LICENSE-APACHE`.
- Used in: `vendors/craft-anything-patched/` (built into the bot; [craft](craft.md)).

## thananon/9arm-skills (open item)
- Source: https://github.com/thananon/9arm-skills (`skills/engineering/scrutinize/SKILL.md`, per the "Imported from" line in the skill).
- License: none published upstream: no LICENSE file, no statement in the README or `.claude-plugin/plugin.json`. All rights reserved by default; permission to redistribute not verified.
- Used in: `assets/skills/scrutinize/SKILL.md`. Owner decision pending: obtain permission, or remove the skill. Not deleted.

## cathrynlavery/diagram-design
- Source: https://github.com/cathrynlavery/diagram-design (`skills/diagram-design/SKILL.md`)
- License: MIT, Copyright (c) 2025 Cathryn Lavery; full text `licenses/diagram-design.txt`.
- Origin: confirmed 2026-12-04. Local file has name `diagram-design`, `license: MIT`, `metadata.version: "2.6"` and the same description opening and structure as upstream `main` (also 2.6); upstream has since gained diagram types. The import did not record the origin.
- Used in: `assets/skills/diagram-design/SKILL.md` (modified).

## ayghri/i-have-adhd
- Source: https://github.com/ayghri/i-have-adhd (`skills/i-have-adhd/SKILL.md`)
- License: MIT, Copyright (c) 2026 Ayoub Ghriss; full text `licenses/i-have-adhd.txt`.
- Origin: confirmed 2026-12-04. Same name, description and ten rules as upstream `main`; minor differences (front matter `hermes:` nesting, one example, rule 9 wording). The import did not record the origin.
- Used in: `assets/skills/i-have-adhd/SKILL.md` (modified).

## thedotmack/claude-mem
- Source: https://github.com/thedotmack/claude-mem (`src/sdk/{prompts,parser,output-classifier}.ts`, `src/shared/progressive-search.ts` and the worker's queue, store and search); adapted commit not recorded, licence texts from `1b4532d1`.
- License: Apache License 2.0, full text `licenses/claude-mem.txt`; upstream `NOTICE` (Copyright 2026 Alex Newman) `licenses/claude-mem-NOTICE.txt`.
- Rule: adapt only from upstream `36b0929f` (2026-05-08) or later, the Apache-2.0 versions.
- Reviewed up to: `19472b6abfe79a308849ae102cc9cfa4d8c25eb5` (`main`, 2026-12-10; release tag `v17.3.2` = `295342a8`). Surveyed in full at this commit for design memory-upstream-picks; P1-P31 ported 2026-12-10 (Ported line below; the original port recorded no commit). Next review: `git diff 19472b6a..<new>` on upstream, port what is worth it, then bump this line with the date and what was taken.
- Ported (2026-12-10, from 19472b6a): P1-P4 and P5 capture side of memory-upstream-picks (tool skip, retrieval-tool skip, segment-aware shell skip, private-only prompt skip, excluded projects); W2: P6 security types, P7 recall recency window, P11 budget fit; W3: P5 inject side; W4: P8 normalized-title dedup with identity guard (`dedup/normalize.ts`, `dedup-store.ts`), P9 ACT-R reinforcement (`reinforcement/strength.ts`, `rank.ts`); W5: P10 specificity-ranked by-file notes (`cli/handlers/file-context.ts` `deduplicateObservations`, in `crates/memory/src/lookup.rs`); W6: P12 bounded FTS merge (`FtsMaintenance.ts`), `journal_size_limit` (`sqlite/connection.ts`), in `crates/memory/src/maint.rs`, `crates/common/src/store.rs`; W7: P13 doctor checks (`worker-service.ts` doctor, `DataRoutes.ts`) and FTS repair at open (`SessionSearch.ts`), in `crates/memory/src/doctor.rs`; W8: P14 RRF tie-break (`reciprocal-rank-fusion.ts`), P15 any-term cap and rare tokens (`SessionSearch.ts`), P16 candidate window (`ProgressiveMemorySearch.ts`), P17 prompt BM25 (`SessionSearch.ts`), P18 per-session recall cap (`SearchRoutes.ts`), in `crates/memory/src/{search,mem_search,inject}.rs`; W9: P19 failed-call skip (`ResponseProcessor.ts`), P20 `./` paths (`observations/get.ts`), P21 grapheme cut and one-line titles (`sdk/parser.ts`, `file-context.ts`), P25 payload elision and P26 head-tail (`sdk/prompts.ts`, `text-truncation.ts`), in `crates/memory/src/{obs,store,lookup}.rs`, `experience/trace.rs`; W10: P22 secret patterns, P23 keyed values, P24 bounded input (`utils/redaction.ts`), in `crates/common/src/redact.rs`, `crates/memory/src/store.rs`; W12: P28 deny floor and ungated extensions, P29 whole-file range (`cli/handlers/file-context.ts`), in `crates/bot/src/read_gate.rs`; W13: P30 forget one observation (`DataRoutes.ts`), in `crates/bot/src/forget.rs`, `memory_ui.rs`; W14: P31 folder lookup (`SessionSearch.ts` `findByFile`, `hasDirectChildFile`), in `crates/memory/src/lookup.rs`. Used in: `crates/memory/src/dedup.rs`, `crates/memory/src/obs.rs` filters, `crates/memory/src/inject.rs`, `crates/bot/src/memory_feed.rs`.
- Local clone (owner, 2026-12-10): `F:\1\_TypeScript\claude-mem`, read-only reference, HEAD `19472b6a`.
- Feature surveys at `19472b6a` (2026-12-10, three passes; third pass = 7 scouts CMS4-CMS10 over storage/sqlite/dedup/reinforcement, context/shared, worker/server/MCP, cli/sdk/utils/hooks, ui/npx-cli/CHANGELOG to v17.3.2, plus gap reads of `SessionSearch.ts` 820-end, `memory-substring-index.ts`, `file-context.ts`): picks in [memory-upstream-picks](designs/memory-upstream-picks.md) (P1-P31, not approved yet, nothing ported). Not read at all (infrastructure or rejected): `storage/postgres`, `services/{vector,telemetry,backup,sync,auto-update,work-view}`, `plugin/scripts`, `plugin/skills`, most of `SessionStore.ts` (sync outbox, FK rebuilds, hub plumbing).
- Never port (owner, 2026-12-10; the next review skips these without asking). Rule: a feature is out when it spends extra LLM tokens (an extra LLM call, or a bigger per-turn prompt); code size, columns and config keys do not count against it.
  - LLM-spending: observer providers and observer recovery/usage (`services/worker/*Provider*`); LLM field condense (`field-optimizer.ts`); knowledge/corpus agents (`services/worker/knowledge/*`, `build_corpus`/`query_corpus`); deep-search child; LLM-written session summaries.
  - Bigger prompts: per-row `~Nt` token columns in context (`AgentFormatter.ts`, `TokenCalculator.ts`); `work_state` entries injected as a block (`services/sqlite/work-state.ts`); multi-mode/localized mode files and concept taxonomies in the marker.
  - No adjudicator without an LLM: IDF-cosine near-duplicate tier (`dedup/nearDuplicate.ts`, `token_df`).
  - Infrastructure we do not run: Chroma/vector search (`services/vector`, `ChromaSearchStrategy`, `HybridSearchStrategy`); context read worker/cache and invalidation (`ContextReadWorkerClient`, `shared/context-cache.ts`); SSE broadcaster, viewer UI, backup, auto-update, telemetry, team (`TeamBrain`), cloud sync, Notion, Grok index.
  - Already native or covered: smart-file-read tree-sitter (native `outline`/`unfold`); FTS match query builder and substring index (`search-query.ts`, `memory-substring-index.ts`); worktree adoption and project merge (native `repo_identity` folds clones/worktrees); time ditto and day headers; system-reminder/tag stripping (`privacy.rs` covers more); listing offset cap (mem_search 64 KiB + signed continuations); read-gate "file changed since the notes" rule; token savings line.
  - Host-specific: Claude/Codex transcript import and watcher, `PostCompact`/subagent-context hooks, Codex/Grok/`<task-notification>` prompt filters, Cursor/IDE integrations, Docker, installers.
  - Not worth it here: MCP write tools `save_memory` and `get_tool_uses` (native MCP is read-only; curated memory uses the `SAENGHARNESS_MEMORY` marker; raw tool payloads are a privacy surface); per-session file-context claim gate (`file-context-dedupe.ts`: native read gate injects nothing on allow); line anchors; prompt dedupe window (hook retries only); subagent observation skip (observer fan-out only); observation retention (upstream has none either).
  - Third pass skips (2026-12-10): MCP search filters `obs_type`/`dateStart`/`orderBy`/`offset` and date bounds on `mem_search` (more tool-schema tokens every turn); search tips footer and "Previously" prior-reply / last-summary sections (bigger prompt); `important_workflow`/`dumb_search` tools; observer session queue, output recovery, tier routing, transport resume (observer only); `apply_patch` path parser (Codex only; revisit if a backend emits it); MCP tool-name `mcp_<server>_<tool>` normalization (revisit if agy traces show it); per-row provenance tag `[via ...]` (tokens per row); details hash with facts, NUL-safe hash, truncation byte marker, `tool_uses` COALESCE upsert (hook retries only); per-row `generated_by_model` column (doctor counters cover it); `memory-substring-index.ts` case-fold edge cases (native trigram covers it); RRF over keyword+vector (vector rejected); settings validation schema, rate limiting, DB init retry, pagination `hasMore` (covered or hosted-only); prompt min length 20 (native `recall_hint` gate); concept normalization (marker has no concepts); mem0/supermemory import, backup/restore CLI.

## CodebuffAI/freebuff (Codebuff)
- Source: https://github.com/CodebuffAI/freebuff (formerly `CodebuffAI/codebuff`; `agents/`, `common/src/`, `packages/agent-runtime/src/`, `packages/llm-providers/src/`, `sdk/src/`); adapted commit not recorded, licence texts from `08e6e90f`.
- License: Apache License 2.0, Copyright 2025 Freebuff, Inc., full text `licenses/codebuff.txt`; upstream `NOTICE` (Copyright 2025 Codebuff) `licenses/codebuff-NOTICE.txt`.
- Origin: inferred 2026-12-04 from matching file names, tool descriptions, error strings and test cases; the port recorded its source only as "TS harness".
- Used in: translated from TypeScript to Rust and modified: `crates/harness/src/{agent,cli,compact,events,log,prompt,run,session,skills}.rs`, `crates/harness/src/tools/{edit,file_tree,files,ignore,listing,mod,paths,search,session_tools,terminal,web}.rs`, `crates/common/src/llm/{client,error,guards,recovery,response,think,wire}.rs`, `crates/bot/src/{mcp_memory,memory_tool}.rs`, `crates/harness/tests/{compact_history,headless,read_gate,rule_hook,system_prompt,tools_exec,tools_files,tools_image,tools_listing,tools_session,tools_web}.rs`.

## cheaper-inference/OmniRoute
- Source: https://github.com/cheaper-inference/OmniRoute (formerly `diegosouzapw/OmniRoute`) @ `6874a5c4` ([cc-api](cc-api.md)) and `1ac00b05` ([agy-api](agy-api.md)), `open-sse/`.
- License: MIT, Copyright (c) 2026 diegosouzapw (both commits); full text `licenses/omniroute.txt`.
- Used in: translated from TypeScript to Rust and modified: `crates/bot/src/cc_api/{cch,identity,mod,request,stream,token}.rs`, `crates/bot/src/claude_api/mod.rs`, `crates/bot/src/opencode_go.rs`.

## NousResearch/hermes-agent
- Source: https://github.com/NousResearch/hermes-agent @ `396fe52b` (`tools/computer_use/{schema,tool}.py`, [computer](computer.md)); curated memory matches `tools/memory_tool.py`, `tools/memory_tool_store.py`, `approval/threat_patterns.py` (commit not recorded).
- License: MIT, Copyright (c) 2025 Nous Research; full text `licenses/hermes-agent.txt`.
- Origin: `computer.rs` recorded by the port; curated memory inferred 2026-12-04 from matching text (it came through the earlier Python bot's `memory.py`).
- Used in: translated from Python to Rust and modified: `crates/bot/src/computer.rs`, `crates/memory/src/curated.rs`, `crates/memory/src/curated/{marker,threat}.rs`, `crates/memory/tests/fixtures/curated-vectors.json`.
