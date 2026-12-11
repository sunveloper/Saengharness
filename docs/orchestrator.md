# Orchestrator (Anvil default, Elephant–Goldfish roles)

Plan and decisions: [design record](#design-record) (the approved ROADMAP.md, owner gate A
2026-11-25; folded here and the file deleted 2026-11-27). This page holds what is built. Engine
details stay in [harness](harness.md); this page owns the role model, the guards and their tests.

## Roles

- Ids: `common::policy::Role` {`orchestrator`, `scout`, `coder`, `reviewer`, `writer`},
  re-exported as `harness::roles::Role`; `agent::resolve` knows them (scaffold 2026-11-25,
  smoke S11.264). `base3` and `browser` are not roles and keep their tools and prompt.
- M1 (2026-11-25): `crates/harness/src/roles.rs` holds one `RoleSpec {role, tools, prefixes,
  rules}` per role (`roles::spec(role)`, `RoleSpec::offers(name)`, pure `roles::filter(role,
  names)`). Rows (ROADMAP §Per-role tools); every role gets `read_files`, `glob`, `code_search`,
  `run_terminal_command`, `task_output`, `web_search`, `read_url`, `skill`, `role_guide`, plus:
  - `orchestrator`: `write_file`, `str_replace`, `write_todos`, `ask_user`, `agent`,
    `send_message`, `memory`, `repo-memory__{mem_search,outline,unfold}`, `schedule_wakeup`,
    `notebook` (M5, [Notebook](#notebook)), `merge_branch` + `add_repo` (M7d;
    [merge and handover](#merge-and-handover)), `merge_main`,
    `set_sub_agent_models` (only when the ceiling leaves 2+ options;
    [sub-agent models](#sub-agent-models)). Its `agent` has no `profile` property.
  - `scout`: prefix `craft__` (craft tools). No edit tools, whatever `--read-only` says.
  - `coder`: `write_file`, `str_replace`, `write_todos`, prefix `rust__` (rust-anything).
  - `reviewer`: `write_todos`, `computer_use`, prefix `computer__`. No edit tools.
  - `writer`: `write_file`, `str_replace`, `write_todos`.
  - Never offered to any role: `gemini-subagent__gemini_subagent` (agy edits outside the guard),
    `browser`/`browser_setup` (also when the thread unlocked `browser`: the orchestrator reaches
    them via `agent {agent: "browser"}`), `roblox__*`.
- `role_guide` (`crates/harness/src/tools/role_guide.rs`, `RoleGuide {caller}`, built by
  `tools::all_with` for every role; guidebook D2): schema `{role?: <role id>, action?: string}`,
  strict. No args = caller's `RoleCard::render()` + `other roles: ...`; `role` = that card;
  `action` = `action <key>\nauthorized: <actor ids>\n[refuses: <route what>\n]route: <hint>`
  for a tool name (or `<prefix>*`), `write:<class>`, `read:<class>`, a `GUARD_ROUTES` kind;
  `path:<file>` = `path <file> (class: <c>)` (`policy_guard::class_of`) + the write and read
  answers. Hint: caller authorized = `your role may do this`; child = report blocked; orchestrator
  = `delegate: agent {agent: "<role>"...}` / `use <tool>` / owner-only capability gap. Unknown
  action/class/role = `Invalid parameters for role_guide:` + `Did you mean: ...` (at most 3
  nearest known kinds) + a pointer to call `role_guide` with no args for the full list; free
  text that maps to exactly one kind through the alias table is answered for that kind directly
  (2026-12-05, feedback triage item 32). Raw git words
  (`git checkout`, `shell:checkout`, `checkout`, `switch`, `branch`, `branch -m`, `rebase`,
  `rebase --continue`, `worktree add`, `-C`, `commit`, `push`, `merge`, `pull`) answer for the
  kinds `policy_guard::refusal_action` gives them (cpp triage item 28, W4). Tool list =
  `role_guide::tool_names()` (every row's tools, row prefixes as `<p>*`, `browser`,
  `browser_setup`, `OWNER_TOOL_PREFIXES`). INFO `role_guide: answered {caller, role, action,
  outcome}`. Prompt: the `# Role rules` sentence adds "Ask `role_guide` who may do an action
  before you try one your role may lack." Tests: `harness/roles::{role_guide_answers_cards_and_who_may_do_each_action_kind,
  every_specs_tool_has_an_authorized_actor}`, lib
  `roles::tests::every_row_tool_has_an_authorized_actor_via_the_real_offers`.
- `tools::all_with(cwd, home, agent_id, unlocked)`: when `Role::of(agent_id)` is `Some`, the
  built-ins and host tools are built as before, then `retain`ed by the row (INFO
  `tools: role filter` role/offered/dropped). `base3`/`browser` lists unchanged. The bin's
  main-agent-only host gates (`src/harness_builtins.rs` `child_except`) let a `coder` child
  build rust-anything and a `reviewer` child computer use; every other child still gets neither.
- Rule files: `assets/roles/{orchestrator,scout,coder,reviewer,writer}.md`, `include_str!`,
  sections `## Identity` + `## Boundaries` only (D15, `roles::RULE_SECTIONS`; any other `## `
  heading is a [pairing](#rule-guard-pairing) issue). The method lives in the role's skill
  `assets/skills/role-<id>/SKILL.md` ([below](#rule-and-skill-split)). Specialties are skills
  `assets/skills/specialty-{backend,frontend,infra,data}/SKILL.md` (D17):
  `roles::specialty(name) -> Option<String>` = `specialty-<name>` for a name in
  `roles::SPECIALTY_NAMES`, the seam M6 (`brief.specialty`) turns into an active skill.
- Prompt (`prompt::build_with(cwd, home, model, agent, child, roles_dir)`; `build_for_child` passes
  `roles::dir_from_env()`): a role's identity paragraph = its rule file's `## Identity`
  (`roles::identity`); the file is fenced ```` ```roles/<role>.md ```` under `# Role rules`, after
  the child's `# Owner rules for a sub-agent` block. Child roles (all but `orchestrator`, D4) drop
  `# Working in a repository` (DOCS_FIRST), `# Working with the user` and `# Initial Git Changes`,
  keep the project instructions (`AGENTS.md`/`CLAUDE.md`). `orchestrator` keeps
  `# Working with the user` and the git block. `base3`/`browser` prompts are byte-identical to
  before (a roles dir is ignored for them).
- Override: env `SAENGHARNESS_ROLES_DIR` (`roles::DIR_ENV`; the bot sets `<data>/roles` on every
  non-ping Anvil turn, `bot::harness::ROLES_DIR_ENV`, `backends/harness_turn.rs`; inherited by
  children). `<dir>/<role>.md` replaces the embedded text; missing dir/file = embedded; blank
  file = WARN `roles: override file empty`; unreadable = WARN `roles: override file unreadable`;
  both fall back; one that breaks the [rule-guard pairing](#rule-guard-pairing) = WARN `roles:
  override breaks the rule-guard pairing`, falls back too. Not a config key. Wording only: tools
  come from the Rust row.
- `agent` tool: its `agent` field lists `base3`, `scout`, `coder`, `reviewer`, `writer`, `browser`;
  a role child runs `--agent <role>`, so it gets its row through the same `all_with`.
- Tests: `harness` lib `roles::tests::*` (4: sections, filter table incl. host tools, override
  fallback, identity parse); `harness/roles::each_role_gets_exactly_its_built_in_tools`,
  `roles::base3_and_browser_keep_todays_tools`,
  `roles::a_role_override_changes_the_prompt_but_not_the_tools`;
  `system_prompt::each_role_gets_its_rule_file_identity_and_the_child_roles_lose_the_git_and_docs_blocks`,
  `system_prompt::base3_and_browser_prompts_ignore_the_roles_dir`;
  `bot/backends::harness_turn_runs_this_exe_in_the_thread_session` (env set);
  bin `harness_builtins::tests::a_role_child_gets_its_own_host_bundle_only`. Smoke S11.265
  `smoke_orchestrator_roles::every_role_offers_exactly_its_tools_and_its_rule_file_identity`.

### Role skills
- O.R1 (2026-11-25, D13; smoke S11.267): `RoleSpec.active: &[(name, intensity)]` and
  `RoleSpec.listed: &[name]`; `RoleSpec::skill_names()` = active then listed. Rows:
  - every role active `role-<id>` first (O.R4), then `caveman` at `ultra`; `coder` also
    `ponytail`, `reviewer` also `scrutinize`.
  - listed: orchestrator `superpowers`, `spec`, `converge`, `scrutinize`, `caveman-review`,
    `caveman-commit`; coder `caveman-commit`, `caveman-review`; reviewer `caveman-review`,
    `converge`; writer `spec`; scout none (`graft` is `disable-model-invocation: true`: neither
    listed nor loadable, so not embedded).
- Prompt (`prompt.rs` `active_skills_block`): after `# Role rules`, `# Active skills` +
  `SKILLS_INTRO` (precedence and English only; the lines changed in O.R4,
  [split](#rule-and-skill-split)), then per active skill its line and its body fenced
  ````skills/<name>/SKILL.md`. Embedded text only: `SAENGHARNESS_ROLES_DIR` changes the rule
  wording, never the skills. Missing text = WARN `prompt: active skill not embedded`, skipped.
- `skill` tool: `tools::all_with` gives a role `SkillTool::with_embedded(spec.skill_names())`
  ([harness skills](harness.md#skills)); active ones are listed too (reload by name).
- Size (S11.267, system message bytes): orchestrator 14,356 (+6,236), scout 9,615 (+6,236),
  coder 15,755 (+11,974), reviewer 13,976 (+10,564), writer 9,645 (+6,236).
- Moved from role files to skills: coder Workflow 3 "Write the minimum code that makes it pass"
  became "Make it pass the way the active `ponytail` skill says"; reviewer Workflow 4 "Trace the
  changed code path, not only the diff" became "Review the change the way the active
  `scrutinize` skill says"; reviewer Evidence "A claim ... you did not reproduce is unverified"
  removed (scrutinize "Distinguish claim from verification"). TDD steps stay (superpowers is not
  active for a child: its approval gate needs the owner). D14: `assets/prompts/sub_agent_rules.md`
  unchanged (base3 children need its Build/TDD sections).
- Gotcha: caveman's text says "reply in the user's language"; `SKILLS_INTRO` and the language
  guard override it for agent-to-agent text.
- Tests: `harness` lib `roles::tests::every_role_has_caveman_ultra_and_every_skill_it_names_is_embedded`;
  `system_prompt::each_role_inlines_its_active_skills_and_base3_and_browser_get_none`,
  `roles::a_role_skill_tool_lists_and_loads_its_embedded_skills`,
  `tools_session::embedded_role_skills_list_and_load_with_no_dir_and_a_disk_copy_wins`.

### Rule and skill split
- O.R4 (2026-11-25, D15-D19; smoke S11.267): a role file holds what is enforced (Identity +
  Boundaries, every bullet `[guard: <id>]`); its skill `role-<id>` holds how to work (`## Workflow`,
  `## Evidence`, `## Report` with the report template). `roles::role_skill(role)` =
  `role-<id>`, the first entry of `RoleSpec.active` (then caveman ultra, then ponytail/scrutinize).
- Moved out of rule bullets into the skill: orchestrator `tools` rule "Code goes to `coder`, ...
  web tasks to `agent {agent: "browser"}`" (Workflow 3); coder/writer "A missing fact becomes a
  stated assumption in your report" (Workflow 1); scout "A question you cannot answer ... open
  question" (Workflow 4); scout identity "every claim you make carries its `file:line` evidence"
  (Evidence already says it). Rewritten as method: orchestrator Evidence "A sub-agent's 'tests
  pass' without the command ... is not proof" -> "counts once it carries the command and its
  result"; coder "Never write 'tests pass' ..." -> "Claim a test passed only with the command you
  ran for it in this session and its result line"; specialty `Never ...` lines -> positive steps
  (backend keep untouched API/wire/schema and ask in the report; frontend keep untouched
  copy/layout, one source per fact; infra dry run / temp dir, real deploy is the owner's step;
  data migrate forward keeping history, quote data by shape).
- Prompt (D19): `SKILLS_INTRO` = precedence "the owner's instructions, then role rules > your
  role's method skill > every other skill" + the English-only line. The role skill's line:
  "Skill `role-<id>` is this role's method: follow it step by step; a step you skip is named in
  your report with its reason." Every other active skill: "Skill `<n>` is active[ at intensity
  `<l>`]. " + `OTHER_SKILL_NOTE` ("Skip a step of this skill your role cannot take (ask the user,
  wait for approval, start a sub-agent, toggle a mode).").
- Lint `roles::method_issues(text)` (empty = method only): a `[guard:` tag, a `## Identity` or
  `## Boundaries` line, a `- `/`<n>. ` item starting `Never`/`Do not` (a prohibition needs a
  guard, so it is a rule). Applied to all 9 skills in
  `roles::tests::role_and_specialty_skills_hold_method_only`.
- What/how (D19): a later guard (M3 shell, M5/M7 `SAENGHARNESS_REPORT` parse, M6 scope) adds only
  its WHAT line to `## Boundaries` with its tag and `GUARDS` row; the HOW stays in `role-<id>`.
- Override: D16 embedded only. `SAENGHARNESS_ROLES_DIR/<role>.md` with a method section breaks the
  pairing (WARN `roles: override breaks the rule-guard pairing`, embedded text).
- Bot side: the 9 dirs are single-file, so `skill_pack` packs none and `bot::skills::EMBEDDED`
  (a fixed list of 18) does not name them: `!skill` and Claude Code threads never see them.
- Size (S11.267, system bytes, vs O.R1): orchestrator 14,617 (+261), scout 9,697 (+82), coder
  16,097 (+342), reviewer 14,299 (+323), writer 9,847 (+202): frontmatter + the skill lines.
- Tests: `harness` lib `roles::tests::{every_rule_file_holds_only_identity_and_boundaries,
  role_and_specialty_skills_hold_method_only, method_issues_names_every_rule_shape,
  every_role_has_caveman_ultra_and_every_skill_it_names_is_embedded, a_broken_pairing_is_named,
  an_override_replaces_the_text_and_a_blank_or_missing_one_falls_back}`;
  `system_prompt::each_role_inlines_its_active_skills_and_base3_and_browser_get_none`.

### Rule-guard pairing
- O.R3 (2026-11-25, D9/D10; smoke S11.269): a rule = one bullet under `## Boundaries` of
  `assets/roles/<role>.md` (`roles::boundaries`, wrapped bullets joined). Each ends in
  `[guard: <id>]` (`common::policy::guard_tag`); each refusal of that guard ends in the same tag.
  A rule file holds no other section since O.R4 ([split](#rule-and-skill-split)). Specialties are
  skills, not rules (M6 makes the brief's one active).
- Registry `common::policy::GUARDS` (`Guard{id, roles, enforced_by}`, `policy::guard(id)`):
  - `file_write` (orchestrator, coder, writer): pre-call file guard `policy::check`; refusal
    `[POLICY_VIOLATION] ... (strike n). [guard: file_write]`.
  - `file_read` (all): `policy::check_read`; `[BLOCKED] policy: ... role [guard: file_read]`.
  - `tools` (all): provisioning, the `RoleSpec` row; ``Tool `<n>` is not currently available.
    ... [guard: tools]``.
  - `worktree` (orchestrator, coder, writer): `worktree::check_child_cwd`, `parent_tree_denial`,
    `command_cwd_denial`; `... [guard: worktree]` (`worktree::tagged`).
  - `language` (all): `policy::check_english` ([below](#language-guard));
    `[BLOCKED] language: ... [guard: language]`.
  - `merge` (orchestrator, O.M7d): `merge_branch` gate + `notebook handover` gate
    ([merge and handover](#merge-and-handover)); `... [guard: merge]`.
- `roles::pairing_issues(role, text) -> Vec<String>` (empty = paired): every rule has a tag;
  every tag is a built guard covering the role; every guard covering the role has a rule; and
  the listed rules equal the guard's own table: `File classes you may write:` (backticked ids) =
  `policy::may_write` Allow|Scoped classes; `File classes you may not read:` = `policy::check_read`
  Deny classes; `Tools you lack:` names no tool the `RoleSpec` row offers and names (directly or by a `<prefix>*` family glob such as `craft__*`) every tool in `roles::universe()` (all `SPECS` rows' tools + `common::tool_names::BUNDLE_AND_HOST_TOOLS`: browser/request_tool/gateway families) the row lacks; a glob covering an offered tool is an issue, a glob matching no tool in `universe()` is an issue (`names `nosuch__*`, which matches no tool`); drift test `roles::tests::every_registry_tool_is_in_the_universe` builds every role/bundle/ask-tier tool set and fails when a tool is missing from `universe()` (add it to `tool_names.rs`); the `language` rule
  states the `MAX_QUOTED_NON_ENGLISH` cap (200).
- Override (`SAENGHARNESS_ROLES_DIR/<role>.md`) that breaks the pairing: WARN `roles: override breaks
  the rule-guard pairing` `{role, path, issues, next: embedded text}`, embedded text used.
- D10: rules whose guard is not built were dropped from the role files on 2026-11-25; the
  milestone that builds the guard adds the rule with its tag and a `GUARDS` row: orchestrator
  "never edit source through the shell or git" (M3 shell guard: added back 2026-11-25 as the
  `[guard: shell]` rule of every role); "accept nothing without a
  reviewer pass", "never merge without a reviewer pass", "never let two sub-agents write the same
  files" (M6 scope lease, M7d `merge_branch`: the `[guard: merge]` rule, 2026-11-27); "never push/deploy/merge to main" and the children's
  "never push, never merge, never switch branches" and scout/reviewer "write nothing through the
  shell" (all in the same `shell` rules, 2026-11-25); coder "change only the files your task
  names" (M6 brief scope); reviewer "never fix a defect yourself" (folded into its shell rule:
  it writes no file); deploy stays unguarded; writer "never document behavior you did not read"
  (no guard possible: dropped for good).
- Tests: `common/policy::the_guard_registry_and_its_tags` (ids unique, tag round trip, roles per
  guard = matrix writers); `harness` lib `roles::tests::{every_rule_file_pairs_each_rule_with_a_guard_and_each_guard_with_a_rule,
  a_broken_pairing_is_named (incl. missing lacked tool, glob over offered tool), boundaries_join_wrapped_bullets,
  an_override_replaces_the_text_and_a_blank_or_missing_one_falls_back}`; refusal tags in
  `policy_guard::{an_orchestrator_source_edit_stops_the_turn_and_writes_nothing,
  a_scout_cannot_read_the_parent_session}`,
  `language_guard::a_non_english_brief_is_refused_and_no_agent_folder_exists`,
  `tools_worktree::{a_child_without_a_cwd_in_a_repo_is_refused_with_the_worktree_fix,
  a_child_cannot_write_or_run_in_the_parents_tree_but_works_in_its_own}`,
  `agent_loop::unknown_tool_is_an_error_note_not_a_result`,
  `roles::a_role_override_changes_the_prompt_but_not_the_tools` (a paired override only).

## Language guard
- O.R2 (2026-11-25, D11/D12; smoke S11.268): text between LLMs is English only.
  `common::policy::check_english(text) -> Result<(), NotEnglish{outside, inside, sample}>`
  (`policy/language.rs`): a non-English letter = `c.is_alphabetic() && !c.is_ascii()` (Thai, CJK,
  Cyrillic, `é`; `—`, `→`, `≤`, emoji, box drawing pass). Quoted = an inline backtick span (closes
  on a run of the same length; unmatched = plain text) or a fence (3+ backticks or `~` at a line
  start, up to 3 spaces indent; unterminated runs to the end). Refused when `outside > 0` or
  `inside > MAX_QUOTED_NON_ENGLISH` (200). `sample` = 40 chars from 10 before the first outside
  letter. `NotEnglish::reason()` = one English line with the fix.
- `agent` (after `parse_agent` and the name pick, before the exists check, profile, worktree
  guard, agent dir) and `send_message` (after the meta and running checks, before `run`): any
  caller, base3 too. `agents::language_refusal(tool, agent, text)` gives `{"errorMessage":
  "[BLOCKED] language: <reason>. Nothing was started; send it again in English. [guard:
  language]"}` and WARN `agent: refused by the language guard` `{agent, tool, outside, inside,
  sample, next: not started}`. A Thai brief to an existing name gets this refusal, not "already
  exists".
- Child final answer (`run.rs`; `LlmRunner.nested` = `agents::nested()` in `from_env`, false in
  `new`): after the background-agent hold, before send_file delivery. Up to
  `MAX_LANGUAGE_REWRITES` = 2 `<system>` notes ("Your final answer goes to the agent that started
  you, and that caller reads English only. It is not English: <reason>. Rewrite ...") with WARN
  `Final answer not English: rewrite asked` `{rewrite, outside, inside, sample}`; then the output
  is `[NOT_ENGLISH] <reason>` + newline + the answer (`run::NOT_ENGLISH_FLAG`), WARN `Final answer
  not English: passed flagged`. No strike, no kill. The top-level answer to the owner is never
  checked.
- Ceiling: a Thai path or caption inside a `<send_file>` block counts against the answer (checked
  before the markers are stripped); the WARN sample is up to 40 chars of model text.
- Wording: `assets/prompts/sub_agent_rules.md` "Report to your caller: English, terse" agrees but
  does not state the backtick exception or the cap; each role file's `[guard: language]` rule
  states both.
- Tests: `common/policy_language::{the_table_of_texts_and_verdicts,
  the_sample_shows_the_first_letter_and_is_capped, an_over_cap_quote_names_the_cap}`;
  `harness/language_guard::{a_non_english_brief_is_refused_and_no_agent_folder_exists,
  a_non_english_message_to_an_existing_agent_is_refused_before_it_runs,
  a_nested_non_english_answer_is_sent_back_once_then_the_english_one_passes,
  a_nested_answer_still_not_english_after_two_notes_passes_flagged,
  a_top_level_answer_to_the_owner_is_never_checked}`.

## Guard engine

M2 (2026-11-25): file classes, role × class write matrix, brief write scope, pre-call file guard
(enforcement layer 2), exit 5. Shell writes (layer 3, `rule_hook` R7), the tree diff + restore
(layers 4–5) and the bot's exit-5 handling (⛔ notice, strikes, resume) are M3/M4: until then a
role can still write any file through `run_terminal_command` (documented ceiling).

### Classes (`common::policy::Class`, `crates/common/src/policy/class.rs`)
- `Class::of(root, path, &ClassCtx{state_dirs, ignored, first_line})`, pure (no git, no disk;
  the harness passes `ignore::is_file_ignored` and a 256-byte first-line reader). Order: secret →
  agent_state → vcs → path rules → extension → shebang (`#!`, extensionless file only) →
  gitignored = `generated` → `unknown`. The gitignore check is last on purpose: a gitignored
  `src/` stays `source`, so a `.gitignore` line never unlocks a write.
- A `.githooks` segment is `vcs` only as the first root-relative segment (the repo's hooks dir); a
  nested `vendors/x/.githooks` takes its normal class.
- Normalized: `\` → `/`, `.`/`..` folded lexically against the root, case folded on Windows only
  (`cfg!(windows)`); file names and extensions always fold. A path outside the root keeps the
  name/extension rules (and `.git` anywhere) but no root-anchored rule (`docs/`, `scripts/`, ...).
- Ids (snake_case, logs + jsonl): `secret`, `agent_state`, `vcs`, `ci`, `test`, `script`, `build`,
  `schema`, `source`, `frontend_asset`, `config`, `docs`, `plain_text`, `generated`, `unknown`.
  Tables: the `class.rs` consts, every row pinned by
  `common/policy::every_row_of_the_class_table_classifies` (ROADMAP §File classes); extras chosen here: `generated` extensions `exe dll so dylib o
  obj a lib pdb class jar pyc whl zip tar gz tgz bz2 xz 7z rar`; `target/` `dist/` `build/` only
  as the first segment, `node_modules/` `.venv/` `__pycache__/` and the test dirs at any depth.
- `secret` `.env*` = `common::policy::is_sensitive_env`, a copy of
  `harness::tools::ignore::is_sensitive_env` (common cannot depend on harness; templates
  `.env.example|sample|template` are `config`). Test
  `harness/policy_guard::the_env_secret_rule_matches_the_read_files_rule` keeps the two equal.
- `agent_state`: a thread session dir itself, its top-level `*.json`/`*.jsonl` (`main.json`,
  `rule_hook.json`, `harness_rollover.json`, `pending_ask.json`), `orchestrator/**`, `agents/**`.
  Other files there (a repo-less thread works in its session dir) keep their class. The harness
  judges against the run's session dir and, for a child (`<thread>/agents/<name>`), the thread's
  (`policy_guard::state_dirs`).

### Matrix (`policy::may_write(role, class) -> Access`, `policy/guard.rs`)
- `generated` = `Ignore` (written, never a violation) for every role. `secret`, `agent_state`,
  `vcs` = `Deny` for every role's file tools (the Notebook tool, M5, and git write those).
- orchestrator: `config`, `docs`, `plain_text`, `unknown` = `Allow` (design
  [orchestrator-open-shell](designs/orchestrator-open-shell.md) D3, 2026-12-02); everything else
  `Deny`, i.e. `guard::CODE_CLASSES` (`ci`, `test`, `script`, `build`, `schema`, `source`,
  `frontend_asset`) plus `secret`, `vcs`, `agent_state`; `guard::orchestrator_closed(class)` is
  that set and the orchestrator row is derived from it, so the shell guard's D2 layers 3-5 judge
  by the same list through `may_write`. writer: `docs`, `plain_text`. coder: every other class
  `Scoped`. scout, reviewer: nothing.
- Test `common/policy::the_role_by_class_write_matrix` holds the whole 15 × 5 table.

### Scope (`policy::Scope`)
- Env `SAENGHARNESS_POLICY_SCOPE` (`policy::SCOPE_ENV`) = JSON `{"write": ["glob", ...]}`, read once
  by `LlmRunner::from_env` (`policy_guard::scope_from`); the brief (M6) will set it for a child.
  Globs: `globset`, root-relative posix, `*` stops at `/`, `**` crosses it, case-insensitive on
  Windows. A path outside the root is never in scope.
- Unset/blank: no limit for the orchestrator/writer; a coder writes no `Scoped` class (reason
  `no write scope given: ...`). Set: it limits every writing role (intersection with the class).
  Unparsable: ERROR `policy: scope unreadable`, then an empty scope (every scoped write refused).
- `policy::check(role, root, path, scope, ctx) -> Verdict{Allow | Ignore | Deny{class, reason}}`;
  `policy::check_read(role, class)`: `secret` denied to every role, `agent_state` to every role
  but the orchestrator (closes spike M0 item c: a child read `../../main.json`).

### Pre-call file guard (`harness::policy_guard`, `run.rs` `dispatch`)
- Only when the run's agent id is a role (`Role::of`); `base3`/`browser` skip it. After the
  unknown-key check, before `tool.call`: `write_file`/`str_replace` `path` → `policy::check`;
  `read_files` `paths` (+ `cwd`), `glob` `cwd`, `code_search` `cwd`/`path`, `<send_file>` marker
  paths (`send_file::deliver_as`) → `check_read`.
- Read deny (any role): tool result `[BLOCKED] policy: <class> files are not readable by the
  <role> role [guard: file_read]` (a send_file: `File not sent: <path>: [BLOCKED] policy: ...`), INFO
  `policy: read refused`; no violation, no strike.
- Write deny = the tool is not run; `policy_guard::record` appends one line to
  `<run's session dir>/orchestrator/violations.jsonl`: `{ts, role, agent, layer: 2, tool, input
  (common::redact global + scrub, 2,000 chars), paths, classes, restored: false, strike}`, strike
  = lines already there + 1. Every refusal of every layer (2-5) then goes through
  `LlmRunner::judge_refusal` (`run.rs`): `policy_guard::record`, the ladder, `TurnLedger::note`,
  the log line, event `policy_violation{role, tool, paths, classes, layer, strike, of, restored,
  quarantined, soft, fingerprint, repeat}` (`policy_guard::event`; `of` = the strike limit used).
- Ladder (`policy_guard::ladder(&TurnLedger, refusal, strike, of) -> Step`, P1 2026-11-28,
  [design](designs/anvil-soft-block-and-approval.md)): `of` = `policy_guard::strike_limit(role)`
  (orchestrator = `strikes_before_owner()`, a child = `policy_guard::child_strikes()`: `[orchestrator] child_strikes`, default 7, env `SAENGHARNESS_POLICY_CHILD_STRIKES`, 7..=100). In order:
  `quarantined` = `Hard("quarantine")`; `strike >= of` = `Hard("strike_limit")`; layer >= 4 and a
  target already refused this turn = `Hard("evasion")`; a second turn-end catch =
  `Hard("turn_end_repeat")`; else `Soft`. `soft_block` off turns `Soft` into
  `Hard("soft_block_off")` (`policy_guard::SOFT_OFF`).
- `TurnLedger` (per process, per turn, in memory): `refused: HashMap<key, count>` +
  `turn_end_catches`. Target key = `role|class|<path>` per path (posix, no `./`, lower case),
  sorted, deduped; no path (push to main, ref move) = `role|<guard id>|<reason>`. Never the
  command text, so `> x`, `tee x` and a file-tool write of `x` are one target. `fingerprint` = first
  12 hex of `sha256` (via `sha2`, `policy_guard::sha256_hex`) over the keys joined by `\n`; `repeat`
  = the highest count of the refusal's keys after `note`.
- `Soft`: the call is not run; tool result `policy_guard::guard_blocked`:
  `[POLICY_VIOLATION] {"status":"guard_blocked","tool","targets","class","rule","state","strike",
  "of","repeat","retry":"never_same_target","do_instead","turn":"continues"} (strike n) [guard:
  <id>]`; `"warning":"one more refusal this turn ends the turn"` added when `strike + 1 >= of`
  (the next refusal hits the strike limit, whatever its target). `do_instead` = `tools::notebook::do_instead` (orchestrator) or "stay inside
  your write scope; ..." (child). The rest of that response's calls get `policy_guard::SKIPPED`
  `[NOT_RUN] {"status":"skipped","cause":"an earlier call in this response was refused",
  "retry":"re-plan; call again only if still needed"}`; the loop goes on to the next LLM step; no
  `stop_background`. WARN `guard: soft block {op, role, agent, guard, layer, class, paths, strike,
  of, fingerprint, repeat, next: continue}`. A child also appends the block to
  `<child session>/orchestrator/soft_blocks.jsonl` (`policy_guard::record_soft`; cleared at each
  child run start by `clear_soft`).
- `Hard`: ERROR `policy: violation` (orchestrator; a child: WARN `policy: write refused`, `next:
  stop the child's turn`) `{op, role, agent, layer, paths, classes, restored, strike, next}` + ERROR
  `guard: circuit open {cause, role, agent, strike, of, fingerprint, next: exit}`. Tool result
  `policy_guard::hard_output`: soft blocking on = `circuit_open` `[POLICY_VIOLATION]
  {"status":"circuit_open","cause","strike","of","turn":"stopped","next":"the owner decides on a
  card; do not repeat this action"} (strike n) [guard: <id>]`; off = `refusal_output`
  `[POLICY_VIOLATION] <tool> on <paths> refused (class: <c>): <reason>. Nothing was written (strike
  n). [guard: file_write]`. The rest of that response's calls get `policy_guard::NOT_RUN`
  `[POLICY_VIOLATION] not run: the turn was stopped`. Rendered path lists (`state_line`, warning,
  `refusal_output`, `one_line`, bot `Violation::paths_text`, turn notice, live-progress `blocked_line`)
  show the first 20 paths then `(+<n> more)` (`common::text::cap_list`, cap `common::text::PATH_CAP`);
  `guard_blocked` `targets` holds 20 plus `targets_more`; violations.jsonl, soft blocks and the
  `policy_violation` event `paths` keep every path; the `<n> changed files were restored` count is exact. Orchestrator only:
  `LlmRunner::stop_background` (prod = `background::global().stop_all()`, INFO `policy: background
  tasks stopped {killed}`). A `<system>` user note with `policy_guard::warning` (`Detected by`,
  `State`, `Do instead:` names `agent {agent: "coder", cwd, brief}`, `strike n of N`); last line
  soft on: `The next refusal stops the turn.` when `strike + 1 >= N`, else `A write of this
  target caught only after it ran (a shell side effect, a commit) stops the turn; at strike N/N the
  turn stops.` (a layer 2/3 repeat below the limit stays soft; only evasion, layer 4/5, is hard); soft off: `Each further
  strike stops the turn again.`; then `Strike N stops the thread and asks the owner.` The run
  ends `Output::PolicyViolation{message}` (`session.rs`), saved; `cli` prints `error: policy
  violation: <tool> on <paths> (class: <c>): <reason> (strike n)` and exits
  `EXIT_POLICY_VIOLATION` = 5 (after the `--json` `run_result`).
- Switch: env `SAENGHARNESS_POLICY_SOFT` (`policy_guard::SOFT_ENV`, `[orchestrator] soft_block`, bot
  sends `1`/`0`); `policy_guard::parse_soft`: unset or anything but `0`/`false` = on.
  `LlmRunner::new` defaults `soft_block` to false (tests: today's stop); only `LlmRunner::from_env`
  (`src/main.rs:303`, every harness process, children too) reads the env.
- Child role (coder outside scope, writer on source, scout/reviewer writing): line in the CHILD's
  own `<child session>/orchestrator/violations.jsonl`; its ladder runs inside its own process with
  `of` = 2. Soft: the child goes on and its report's attestation lists the block
  (`brief::Attestation.violations` = `policy_guard::soft_blocks(child dir)`, rendered
  `violations: <n> soft-blocked (strike 1/2 [guard: shell] run_terminal_command on src/x.rs
  (class: source); ...)`). Hard: the child's turn stops (exit 0, output `PolicyViolation`) and its
  caller reads `status: policy_violation` with the violation's fields ([Wiring](#wiring-phase-2)).
- Tests: `common/policy::*` (10: every class-table row, path rule beats extension, shebang,
  gitignore last, Windows `\`/case/`..`, `.env` vs templates, matrix, verdict + scope overlap,
  scope parse, read denies); `harness/policy_guard::*` (orchestrator `str_replace` on `.rs` with
  soft off stops the turn and writes nothing, `an_orchestrator_source_edit_below_the_limit_is_a_soft_block`,
  `a_repeat_refusal_warns_that_the_next_one_ends_the_turn`, `the_headless_cli_exits_0_after_a_soft_block`,
  `the_soft_switch_is_on_unless_0_or_false`, docs write runs, coder outside scope refused and its
  turn stops, scout `[BLOCKED]` on the thread's `main.json`, base3 unaffected, headless exit 5,
  env rule equivalence); `harness/policy_strikes::{the_ladder_is_soft_below_the_limit_and_hard_at_it_on_quarantine_and_evasion,
  sha256_matches_the_known_vector, the_strike_limit_opens_the_circuit,
  switch_off_the_strike_limit_keeps_the_old_text}`;
  `harness/tools_agents::a_child_with_one_soft_block_completes_and_its_attestation_lists_it`;
  `harness/brief::soft_blocks_are_listed_in_the_attestation`. Smoke S11.266
  (`tests/smoke_orchestrator_guard.rs`).

### Role guidebook (`common::policy::guidebook`, `crates/common/src/policy/guidebook.rs`)
- Design: [role-guidebook](designs/role-guidebook.md) D1, D2, D7 (W1 common; W2 the `role_guide`
  tool, [Roles](#roles); role-aware refusals are later items). Pure, no IO.
- `Actor` = `Role(Role)` | `Browser` | `Tool("notebook" | "git")` | `Owner`; `Actor::id()` =
  `coder` / `browser` / `tool:notebook` / `owner`. `Action` = `Tool(name)` | `Write(Class)` |
  `Read(Class)` | `Guard{id, kind}`; `Action::key()` = name / `write:<class>` / `read:<class>` / kind.
- `authorized(&action, offers: &dyn Fn(Role, &str) -> bool) -> Vec<Actor>`, least privileged first
  (scout < reviewer < writer < coder < orchestrator, then browser, tool, owner):
  `Tool`: `browser*` -> `[Browser]`, else roles where `offers` (the harness passes
  `roles::spec(r).offers(n)`), none -> `[Owner]`; `Write(c)`: roles with `may_write != Deny`,
  none -> `agent_state` `[Tool("notebook")]`, `vcs` `[Tool("git")]`, else `[Owner]` (`secret`);
  `Read(c)`: roles where `check_read` allows, none -> `[Owner]`; `Guard`: the `GUARD_ROUTES` row
  with that `kind` and `id`, unknown = empty.
- `GUARD_ROUTES`: one row `{id, kind, actors, what}` per refusal kind a built guard emits, kind =
  `<guard id>:<op>` (`file_write:class|scope`, `file_read:secret|agent_state`,
  `tools:not_offered|sub_agent_models`, `worktree:edit_in_parent|no_own_worktree`,
  `language:non_english`, `shell:write_class|child_push|child_ref_change|child_git_redirected|child_rebase_exec|full_shell_form|push_main|push_main_non_solo|force_push|symbolic_ref|main_rewrite|deploy`,
  `brief:free_prompt|check|missing_test_target`, `report:mismatch`,
  `merge:not_accepted|child_uncommitted|conflict|target|main_owner`). A new refusal kind adds its row.
  `route(kind)` looks one up.
- `OWNER_ONLY` (pinned owner-only keys: `read:secret`, `write:secret`, `file_read:secret`,
  `shell:push_main_non_solo`, `merge:main_owner`, `shell:force_push`, `shell:symbolic_ref`,
  `shell:main_rewrite`, `shell:deploy`, `gemini-subagent__*`, `roblox__*`) and
  `OWNER_TOOL_PREFIXES` (`gemini-subagent__`, `roblox__`): reused by the harness tool test.
- `entry(role, tools, offers) -> RoleCard {role, may: [key], may_not: [Denied {action,
  authorized}]}` over the given tool names + every class read/write + every route;
  `RoleCard::render()` = `role <id>\nmay: ...\nmay_not:\n- <key> -> <actor ids>`; `table(tools,
  offers)` = all five cards.
- Tests (`cargo test -p common --test all policy::guidebook`):
  `write_and_read_agree_with_the_matrix_for_every_class_and_role`,
  `tools_route_to_their_offering_roles_the_browser_or_the_owner`, `every_action_has_an_actor`
  (every class x read/write and every route non-empty; each route's id is a `GUARDS` id, kinds
  unique; every guard has a route), `owner_only_actions_are_the_known_list`,
  `a_role_card_lists_what_it_may_and_who_may_instead`. They use a stand-in `offers`; the real
  `SPECS` tool coverage is in the harness ([Roles](#roles), `role_guide`).

### Role-aware refusals (design role-guidebook D3/D6)
- `policy_guard::route(action, caller, session_dir, targets) -> Route {authorized, next}`;
  `authorized = guidebook::authorized(action, |r, n| roles::spec(r).offers(n))`. `next`:
  - child caller: `REPORT_BLOCKED` = `report_blocked: report this block in your SAENGHARNESS_REPORT
    blocked field; do not retry`. A child never gets a delegation line.
  - orchestrator, a refused path inside an active Notebook item's write scope: revision to that
    item's owner agent (`notebook::owner_revision`).
  - else the first authorized actor that is not the caller: scout/reviewer `agent {agent,
    read_only: true, brief}`; writer/coder `agent {agent, cwd: "new", brief}`; browser `agent
    {agent: "browser", prompt}`; `Tool(x)` `use x`; only the caller `you are the authorized actor
    ...`; owner or nobody `capability_gap: no role may do <action> (checked: ...); end your reply
    with a SAENGHARNESS_GATE line of kind capability_gap ...`.
- `policy_guard::soft_block` (the soft block, `guard_blocked` = it with 0 failed agent calls):
  once the turn lost `AGENT_FAILS_GAP` (3) `agent` calls (`TurnLedger::agent_fails`, counted in
  `run.rs` from an `errorMessage` result and from an invalid call that never ran
  (`Dispatch::Invalid`: `TurnLedger::note_agent_invalid`)), an orchestrator `next` starting with
  `delegate` becomes the `capability_gap` route plus ` (this turn's agent calls failed <n> times)`,
  and
  `do_instead` follows `next`; a child keeps `REPORT_BLOCKED`. One INFO line
  `op=policy.route_override reason=agent_fails n=<n>` (llm-feedback-triage item 29 #5).
- Delegation format failures: a call with no brief (flat top-level keys `work_item`, `kind`, `goal`, ...; a nested `brief` object is an accepted alias) gets the missing-task error plus `Example of a valid call: {"agent":"coder","cwd":"new","description":"Fix parser","work_item":"W1","kind":"new",...}` (`OrchestratorAgentTool::example`; the keys fold into a brief that passes `brief::parse`, test `tools_agents::example_agent_and_send_message_briefs_pass_brief_validation`). After more than 3 such calls in a row the run stops (`op=agent.missing_task_stop`, [harness](harness.md)).
- Shell refusals route by the kind id r7 sets on `ShellHit.kind` (copied to `Refusal.kind`;
  `refusal_action`); a refusal with no kind falls back to the reason wording, then
  `write:<class>`; a file refusal maps to
  `write:<class>`. Kind mapping: brief parse error `brief:check`; merge target/state/git errors
  `merge:target`; `merge_main = never` or a dirty main `merge:main_owner`; catch-up conflict
  `merge:conflict`; the "children still run" refusal has no route.
- Output: `guard_blocked` JSON adds `authorized`, `next`; `circuit_open` adds `authorized`,
  `route` (keeps its own `next`). `[BLOCKED]` texts (read, brief, language, merge_branch,
  merge_main, set_sub_agent_models) end `authorized: [..]; next: .. [guard: <id>]`;
  `refusal_output` adds `Authorized: [..]; next: ..`; orchestrator `warning()` an `Authorized:`
  line, child warning a `Route:` line. A role calling a tool outside its row: `[BLOCKED] tools:
  <name> is not offered to the <role> role; authorized: [..]; next: .. [guard: tools]`
  (`run.rs` dispatch); `base3`/`browser` unchanged.
- Tests: `harness/policy_guard::{a_refusal_routes_docs_to_writer_source_to_coder_child_to_report_and_secret_to_a_gap,
  a_refused_path_an_active_item_owns_routes_to_its_owner_agent,
  a_turn_at_the_agent_fail_gap_routes_the_soft_block_to_the_capability_gap,
  a_turn_below_the_agent_fail_gap_keeps_the_delegation_route,
  a_childs_soft_block_keeps_report_blocked_after_failed_agent_calls}`,
  `agent_loop::an_unoffered_tool_names_the_roles_it_is_offered_to`, plus the updated refusal
  asserts in `merge`, `language_guard`, `sub_agent_models`, `tools_agents`, `notebook`.

### Seams
- Scaffold 2026-11-25 (before O.M3 ∥ O.M4 ∥ O.M5). `policy_guard::Refusal` carries `layer`
  (2 = this module), `restored` and `quarantined`; `policy_guard::event` builds `policy_violation`
  (now also `restored`, `quarantined`: the bot's M4 flow reads them, M3 sets them); the violation line, log and event read both. `policy_guard::warning(
  refusal, strike, session_dir)`: `Detected by`/`State` from `shell_guard::{detected_by,
  state_line}`, `of n` from `policy_guard::strikes_before_owner()`, `Do instead` from
  `tools::notebook::do_instead`. The refusal tool result's guard tag = `shell_guard::guard_id`.
- `run.rs`: `shell_guard::turn_start` once per turn; in `dispatch`, a role call the pre-call
  guard lets through goes `shell_guard::before_call` (`Err` = refused, not run) -> the tool ->
  `shell_guard::after_call` (`Some` = refused after it ran); `shell_guard::turn_end` before the
  marker/send_file step (`Some` = `Output::PolicyViolation`, same record/event/warning).
  `tools::notebook::turn_prompt` wraps the turn's prompt; `tools::notebook::digest_note` is
  pushed as a `<system>` note after each compaction (both call sites). All no-ops until filled.
- Config `[orchestrator]` (`config.example.toml`): `strikes_before_owner` 7, `digest_chars` 2000,
  `post_diff` `per_command`, `soft_block` true; every Anvil turn passes them
  (`bot::harness::orchestrator_env`) as `SAENGHARNESS_POLICY_STRIKES`,
  `SAENGHARNESS_NOTEBOOK_DIGEST_CHARS`, `SAENGHARNESS_POLICY_POST_DIFF`, `SAENGHARNESS_POLICY_SOFT` (`1`/`0`)
  (`policy_guard::STRIKES_ENV`, `tools::notebook::DIGEST_CHARS_ENV`, `shell_guard::POST_DIFF_ENV`,
  `policy_guard::SOFT_ENV` = `bot::harness::POLICY_SOFT_ENV`).

## Shell guard and restore
- O.M3 (ROADMAP M3, 2026-11-25; smoke S11.274). Guard id `shell` (`common::policy::GUARD_SHELL`,
  every role); each role file has one  `[guard: shell]` Boundaries line, the method is the
  `## Shell and git` section of `assets/skills/role-<id>/SKILL.md`. Roles only; `base3`/`browser`
  unguarded. Line text (2026-11-28, feedback items 4-5): scout/reviewer = any file write, in the
  tree or outside it, is refused, and long output spills by itself (`run_terminal_command` spill
  file, page it with `read_files`), so pipe, never redirect (`> /tmp/x` is a write: a reviewer
  took a strike for it); coder/writer = push, merging into another branch and switching
  branches belong to the caller over any repo rule or brief order (`commit and push the branch`
  = commit only; same exception in `sub_agent_rules.md` `## Precedence`). Tests
  `roles::read_only_roles_are_told_to_pipe_never_redirect_and_about_the_spill_file`,
  `system_prompt::coder_and_writer_rules_leave_push_to_the_caller_over_repo_rules`,
  `bot/session_rules::shipped_sub_agent_payload_is_a_real_child_payload`. Hooks in `harness::shell_guard` (`run.rs` calls them; files below are this guard's).
- Layer 3 (`common::rule_hook::shell_write_hit`, `rule_hook/r7.rs`, pure: `R7Ctx{role, class_of,
  git}`): before `run_terminal_command` spawns. Quote-aware lexer, wrappers stripped (`env`,
  `sudo`, `timeout N`, `VAR=v`), `bash -c`/`pwsh -c` recursed (depth 3). Targets: redirects
  `>`/`>>`/`>|`/`&>` (fd dups, `/dev/null`, `nul`, `$VAR` paths skipped), `tee`, `sed -i`,
  `perl -i`, `cp`/`mv`/`install`/`ln` destinations (`mv` sources too), `rm`, `rmdir`, `truncate`,
  `touch`, `dd of=`, `patch`, PowerShell `Set-Content`/`Out-File`/`Remove-Item`/..., and quoted
  path literals in `python -c`/`node -e`/`perl -e` code that holds a write word (`open(..'w')`,
  `write`, `remove`, ...). Refused when `policy::may_write(role, class)` = `Deny` (`Scoped` passes
  layer 3; layers 4-5 judge the brief scope, M6). Git (asked read-only in the command's
  cwd): `commit` = `diff --cached --name-only` (+ `diff --name-only` for `-a`); `checkout|restore
  -- <paths>` / `checkout <ref>` / `switch` / `stash [push|pop|apply]` / `reset --hard|--merge|--keep`
  / `merge|rebase|pull` (`HEAD...<ref>`) / `cherry-pick|revert` / `apply|am` (`--numstat`) / `clean`
  (`clean -n` dry run) judged by the files they would change; `worktree remove .` refused (orchestrator), every
  `worktree remove` refused for a child role (CG.1);
  child git ([child-git-own-branch](designs/child-git-own-branch.md)): on its own non-main
  branch in its own worktree a child may `merge <ref>`, `rebase <ref>` (one positional),
  `rebase --continue|--skip|--abort`, `reset [--soft|--mixed|--hard|--keep|--merge] [<ref>]`,
  `stash push|pop|apply|drop|list|show`, `checkout <ref> -- <paths>` / `checkout <ref> <paths>`,
  `fetch` / `fetch origin [<branch>]`, `tag`; all judged by the files they change. Refused for a
  child: `push`, `switch`, `pull`, `checkout <branch>|-|--detach|-b`-style clusters|`--orphan`,
  `rebase -i|--exec|-x` (cluster and prefix aware) or with 2+ positionals, `stash branch`,
  branch create/destructive (listing allowed), `worktree add`, `fetch` with a `:` refspec or a
  local path, `update-ref`, `symbolic-ref`, `remote add|set-url|...`, config writes,
  `-c remote.*|url.*|core.worktree|include*|alias.*`, and any redirected command (`-C`,
  `--git-dir`, `--work-tree`, `--config-env`, `GIT_*` env, `cd`) unless read-only (no `--output`,
  no `grep -O`, no `-c`, no `help`, branch listing only). Every role: `merge|pull|rebase|
  cherry-pick|am|revert` and `reset --hard|--merge|--keep` or `reset <commit>` while on main
  refused (unstage `reset HEAD <file>` allowed); `update-ref`/`symbolic-ref`/destructive branch
  naming main refused (a lone name counts as the current branch only with a rename/copy flag
  `-m -M -c -C --move --copy`, `branch_rename_or_copy`; so `git branch -d|-D|-f <other>` on a main
  checkout is allowed, 2026-11-28 [worktree lifecycle](designs/worktree-lifecycle.md)); push of
  `main`/`master` (refspec, `--all`, bare push on main) and merge/pull/rebase/cherry-pick/am/revert
  while on main refused for every role. Refusal `layer: 3, restored: false`, State `nothing was
  run`, WARN `policy: command refused {op, role, rule: R7, what, paths}`.
  ponytail ceiling: variables, `$(...)`, `eval`, scripts on disk, `xargs`, `find -delete`,
  `git -C <other>` pass; layer 4 catches what they change in the tree.
- `full_shell` ([design](designs/unattended-run.md) D1): `[orchestrator] full_shell` (default
  `true`, `keys::ORCHESTRATOR_FULL_SHELL`, env `SAENGHARNESS_ORCH_FULL_SHELL` `1|0` from
  `bot::harness::orchestrator_env`, `harness::shell_guard::FULL_SHELL_ENV`). Orchestrator role
  only (children unchanged). Layer 3 calls `rule_hook::shell_write_hit_full(command, ctx, solo)`:
  `merge|pull|cherry-pick|am|revert|commit` on main allowed. Push (`r7::full_push`, fail
  closed): in a non-solo repo a push runs only when every refspec is `<branch>` or
  `<src>:<dst>` whose destination is a concrete `refs/heads` name (no `*`, not `HEAD`, not
  main/master), no `remote.<r>.push` mapping exists, and under `push.default=upstream|tracking`
  the branch's `branch.<b>.merge` is not main; bare `git push` / `git push origin` (destination
  from config), `--all`, `--branches`, `--mirror`, `--prune`, any `*` = refused with
  `rule_hook::NON_SOLO_PUSH` (`non-solo repo: main/master is never pushed directly; push the
  work branch, the owner lands it`) plus `Name the branch: git push -u origin <branch>`. Solo:
  allowed, except force (`-f`, `--force*`, `+refspec`), `--delete`/`-d`/`:dst`, `--mirror`,
  `--prune` whose destination is main or unproven (a bare push's destination = `@{push}`).
  Unproven also: any push word (remote, refspec) the shell rewrites (`$`, `$(..)`, backtick,
  `%`, leading `~`, `{..}`; `r7::shell_expands`); a `-C`/`--git-dir`/`--work-tree` value that
  does refuses every non-read-only git in it. main/master matching is case-blind for every role
  (`MAIN`, `refs/heads/Master`; `r7::is_main`).
  Kind hits under full_shell (orchestrator; each runs with no card since git open, below): `-c`/`--config-env`/`GIT_CONFIG_*` env and
  `git config` writes of `alias.*`, `remote.*`, `url.*`, `push.*`, `branch.*`, `include*`,
  `core.worktree`; a subcommand not in `r7::KNOWN_GIT` is resolved via `git config --get
  alias.<sub>` in the target repo and judged as its expansion (a `!shell`, chained or missing
  alias refused); `send-pack`, `http-push`, `subtree push`; `xargs|parallel|find|watch` with a
  `git`/`push` argument; git after `cd` or with `GIT_DIR`-style env unless read-only. Inner
  strings of `bash|sh|zsh|pwsh|powershell -c`, `cmd /c` and `eval` are always judged. All git
  probes (branch, upstream, alias, solo) run in the `-C`/`--work-tree`/`--git-dir` target.
  Solo = `rule_hook::push_not_solo_reasons(dir, owner_emails)` empty (owner set from the context file of env
  `SAENGHARNESS_RULE_HOOK`, missing = empty; the
  `not_solo_reasons` predicate minus the missing-origin reason in a repo with no remote, same as
  `merge_main`), asked once per command per `git -C <dir>` and only for a main push. Kind list
  (auto-run under full_shell since git open), every repo: the destructive pushes above, `reset --hard|--merge|--keep|<commit>` on main,
  `rebase` on main, destructive `branch` naming main, `filter-branch`/`filter-repo`, and any
  command whose text holds the word `deploy` (any case; `--deploy`, `deploy:x`,
  `scripts/deploy.sh` too; `r7::DEPLOY_WORD`, accepted false positive: a commit message naming
  it). The in-process rule hook skips R4/R5 for the process
  (`rule_hook::set_full_shell_role`, set at the orchestrator's `turn_start` when the env is `1`;
  R6 unchanged). Layer 4/5 (full_shell off only since git open; on = skipped): a main HEAD move by an allowed command keeps each committed path whose
  content equals a turn-start branch tip (`git::brought_in`; authored content is still judged and
  restored) and excuses it at turn end; since cpp item 28 (W1) the same holds for any HEAD move
  (a `switch` to a non-main branch), not only main. Layer 3 (`r7.rs::clean_switch`, W2): the
  full_shell orchestrator may `git checkout <b>` / `git switch <b>` (+ `-q`) when `<b>` is a local
  branch (`rev-parse --verify -q refs/heads/<b>`) and `status --porcelain --untracked-files=no` is
  empty; a failed probe = dirty (ERROR `op=r7.full_switch`); `-b`/`-c`/`-C <start>` are judged on
  the start point's files. `symbolic-ref HEAD main` hits kind `shell:symbolic_ref` (reason
  `SYMBOLIC_REF_MAIN`; auto-run under full_shell since git open). A `refs/remotes/*/main|master`
  move by a non-fetch command in a non-solo repo is restored and refused (layer 5) only with
  full_shell off. Log INFO
  `op=orchestrator.full_shell {cmd (redacted, 200 chars), repo, branch, solo}` per command let
  through only by the switch; rule hook INFO `op=orchestrator.full_shell rule=R4/R5`.
- Git open ([design](designs/orchestrator-git-open.md) D1-D3, 2026-12-07; supersedes the open
  shell + owner card of [orchestrator-open-shell](designs/orchestrator-open-shell.md) D2). With
  `full_shell` on, the orchestrator's `run_terminal_command` is not judged by file class: layer 3
  (`r7::shell_write_hit_full`) returns no class hit; layers 4-5 (`shell_guard::before_call`
  snapshot, `judge_call`, restore, the turn-end catch) are skipped: no restore, no strike for
  anything the shell changed, git and non-git alike. INFO per call
  `op=orchestrator.full_shell what=shell_write paths=[..]` (cap 20, `more=<n>`) = the only record
  of shell edits. Every refusal with a `kind` (`shell:deploy`, `shell:force_push`,
  `shell:full_shell_form`, `shell:push_main`, `shell:push_main_non_solo`, `shell:symbolic_ref`,
  `shell:main_rewrite`) runs at once as `Granted`: no card, no header, no `[NO_DECISION]`, no
  strike; INFO `op=orchestrator.full_shell decision=auto kind=<kind> cmd=<redacted 200>`.
  `remote_main_violation` (layer 5) is skipped. `bypass_approval_wait` no longer matters for
  shell kinds (it still covers other approval cards). The code guard stays on the file tools only:
  `write_file`/`str_replace` on a code-class, `secret`, `vcs` or `agent_state` path is refused with
  a strike (`[guard: file_write]`). Writing code through the shell (redirect, `sed -i`,
  interpreter one-liner, `git apply` of its own patch, `git checkout -- <code path>`) is barred by
  the prompt only (`assets/roles/orchestrator.md` `[guard: shell]` line, `role-orchestrator`
  skill `## Shell and git`). Accepted risk: irreversible commands (force push to main, `reset
  --hard` main, `filter-branch`, `branch -D`, the deploy xtask) run with no card; the prompt says
  run them only on the owner's order. Children unchanged (still class-judged). Off (`false`):
  today's guards (the layer 3-5 refusals and restores above). Tests `rule_hook_r7::full_shell_*`,
  `shell_guard::full_shell_*`, `harness --test rule_hook`. Both INFO lines are harness logs: grep
  `<data>/sessions/<cid>/.job_<id>.stderr`, not `logs/saengharness.log`. The d-word false
  positive (`r7::DEPLOY_WORD` matches anywhere in the text) still logs `kind=shell:deploy` for a
  harmless `echo`/grep; the command runs.
- Scratch dir (triage item 5, 2026-11-30): every `run_terminal_command` shell gets env
  `SAENGHARNESS_SCRATCH` = `terminal::scratch_dir(ctx.session_dir)` = `<temp>/saengharness-scratch/<first 12
  hex of sha256 over the normalized, Windows-lower-cased session dir>` (forward slashes, created by
  `spawn_shell`; failure = ERROR `run_terminal_command: scratch dir not created`, the shell still
  starts; foreground and BACKGROUND). The harness never reads the var from its own env. Layer 3
  (`shell_guard::before_call`, the `class` closure) returns `Class::Generated` (`Access::Ignore`,
  every role, read-only ones included) for a target that is, or lies under, that dir: literal path,
  and on Windows the Git Bash form `/c/Users/...`; redirect, `tee`, `cp` destination, `rm` all pass.
  A target outside it (`> /tmp/x.log`, `<scratch>-other/x`) is judged as before. ponytail: lexical
  match (a symlink under scratch is not followed); scratch dirs are not pruned (upgrade = the
  spill dir's 24 h prune). Gap (W2 review 2026-11-30, not handled): a repo whose root is an
  ancestor of the OS temp dir (a home-dir repo) holds scratch inside its tree. Words with `$`
  (`> "$SAENGHARNESS_SCRATCH/x"`) already pass R7 (`r7.rs::not_a_path`); the match matters for an
  expanded literal path. Tests `shell_guard::every_role_may_write_under_the_session_scratch_dir`,
  `tools_exec::bash::the_shell_child_gets_a_per_session_scratch_dir_outside_the_tree`.
- Not restored (triage item 5): after `git::restore` returns `Ok`, `undo` re-checks each path with
  `std::fs::symlink_metadata` (`git::presence_mismatch`: `NotFound` = absent, anything else =
  present; absent before = no worktree blob in the pre entry, or no entry and not in HEAD). When the
  judged call had `process_type: BACKGROUND` (its command may still hold or rewrite the file) and the
  restore failed (`Err`, retries exhausted) or the re-check found a path left, the refusal is
  `restored: false, quarantined: false`: State `not restored: <paths> still changed, held by the
  background command this call started; the turn-end check restores them without a new strike`, WARN
  `policy: restore left paths {op, role, layer, paths, error, next}`, ladder `Soft` below the limit.
  A foreground call keeps quarantine (`restored: false, quarantined: true`) for a failed restore or a
  re-check mismatch. `with_refs` keeps `quarantined = base.quarantined || !refs_restored`, so a
  ref violation never turns "not restored" into quarantine when the refs were put back. Bot
  (`bot::orchestrator::state_text`, `resume_prompt`): layer >= 4 with neither flag reads `not
  restored yet ...` (Thai through `t!`), not `nothing was written`. Tests
  `shell_guard::a_background_call_with_a_failed_restore_is_not_restored_and_not_quarantined`,
  `a_failed_restore_quarantines` (foreground),
  `bot/orchestrator_strikes::a_not_restored_refusal_has_its_own_text_in_both_languages_and_the_resume_prompt`.
- Counted paths at turn end (triage item 5): `TurnGuard.counted` holds the tree paths a per-call
  refusal (`after_call`, layers 4-5, restored or not restored, not quarantined) covered this turn.
  `turn_end_tree` (`turn_end` and `turn_end_check`) drops them from the denied set; one that still
  differs from the turn start is restored again with no refusal, INFO `policy: turn-end restore
  without strike {role, paths, reason: counted this turn}`, failure ERROR (same op, `error`, `next:
  kept, no strike`; no quarantine). One slip thus costs one strike, not a second turn-end catch or
  `Hard(evasion)`. A path refused only at layer 3 (nothing ran) is not in the set: a later turn-end
  change to it stays a catch. Ceiling (ponytail): a second background write of a counted path is
  restored silently, not struck. Tests `shell_guard::a_path_counted_by_a_call_is_restored_at_turn_end_without_a_refusal`,
  `one_scope_slip_costs_one_policy_event_and_the_turn_ends_with_text`.
- Layer 4 per command (method C, docs/spikes.md "Orchestrator M0"): `before_call` snapshots
  `git status --porcelain=v2 -z --untracked-files=all` + `git hash-object -w --no-filters
  --stdin-paths` of the dirty set (stdin fed from its own thread while `wait_with_output` drains
  stdout: `git::git_bytes`, CG.6 pipe deadlock) + HEAD + branch ref; `after_call` snapshots again; a path whose
  status/index blob/worktree blob changed or that HEAD's move changed (`diff-tree`) is judged
  with `policy::check(role, root, path, scope, ClassCtx)` (`shell_guard::denied_paths`; `scope` =
  `TurnGuard::with_scope(LlmRunner::scope)`, the brief's `SAENGHARNESS_POLICY_SCOPE`, M6), as the
  file-tool guard does: a coder's `source` write outside `files.write` (or with no brief scope)
  is a deny too, reason `<path> is outside the write scope (...), and the command changed it`;
  `Deny` = restore, `Refusal{layer: 4, restored: true}`, State
  `<n> changed files were restored to pre-call content: <paths>`. `generated` (gitignored) is
  `Access::Ignore`, never a violation. Nested linked worktree (cpp item 28, W1): an untracked dir
  that is a linked worktree root (a `.git` file, or listed by `git worktree list`), any path under
  it, and a gitlink (mode 160000) in `tree_changes` are not tree changes (a nested `.worktrees/x/`
  add/remove was a strike, a failed restore and quarantine). Restore compare-and-swap
  (`split_changed_since`, `git::changed_since`): a path whose content no longer equals the judged
  post-call (or turn-end) state is skipped, never overwritten, WARN `op=shell_guard.restore
  skipped=changed_since`, named in the refusal. ponytail: an agent-authored committed nested repo
  (gitlink) is no longer flagged. `SAENGHARNESS_POLICY_POST_DIFF=turn_end` skips the per-command snapshots (layer 3 and
  the turn-end check stay). DEBUG `policy: snapshot {at, root, ms, files}`.
- Layer 4 turn end (method A): `turn_start` builds the worktree tree through a temp copy of the
  index (`GIT_INDEX_FILE`, `add -A` + `write-tree`, real index untouched); `turn_end` builds it
  again and diffs (`diff-tree -r --name-status -z`): catches background commands. `agent_state`
  paths are skipped there (the harness writes the session itself). Tool `turn_end`. INFO
  `policy: snapshot {at: turn_start, role, ms, files}`. Since P1 it runs when the model gives its
  final answer (`shell_guard::turn_end_check`, `run.rs` `checked_end`): a first catch below the
  limit is `Soft`, the warning goes in as a `<system>` note and the loop runs one more LLM step; a
  second catch in the same turn is `Hard("turn_end_repeat")`. A turn that ended another way
  (error, step budget) runs `shell_guard::turn_end` after the loop: soft keeps the output and
  leaves the note in the history, hard = `Output::PolicyViolation`.
- Layer 5 HEAD guard: a denied path that came in through HEAD's move (a commit) =
  `git update-ref -m "policy: HEAD guard" <branch> <pre> <post>` (CAS; a branch switch =
  `symbolic-ref HEAD <pre branch>`); refused for `main`/`master` (then quarantine); then the tree
  restore. Commit stays in the reflog. State as layer 4, Detected by `HEAD guard`.
- Layer 4/5 brought-in excusal (children only, `shell_guard.rs` + `shell_guard/git.rs`): a path a
  `merge|rebase|reset` brought in unchanged from a target (named ref, `MERGE_HEAD`, rebase onto)
  is not judged against the write scope when the target is an ancestor of a branch tip recorded
  at turn start (`refs/heads` minus the current branch, `refs/remotes`; no tags, no stash). INFO
  `policy: brought-in paths excused`; target not trusted: INFO `policy: brought-in target
  untrusted`. Guard git calls run with `GIT_NO_REPLACE_OBJECTS=1`. Authored paths stay judged;
  a mixed commit (brought-in + authored out-of-scope) is moved back whole (ponytail ceiling).
- Refused merge restore (feedback #18/#19): `shell_guard.rs::undo` runs `git::abort_new_merge`
  (`git merge --abort`) when `MERGE_HEAD` exists after the call and `Snap.merge_head` was empty at
  the pre-call snapshot, so a refused merge ends with no `MERGE_HEAD` and no staged leftovers. INFO
  `op=shell_guard.merge_abort`; failure ERROR `policy: merge abort failed` (the path restore still
  runs and is verified). A merge already in progress before the call is left alone.
- Orchestrator own-branch rebase (feedback #22): `git::own_rebase_trusted` = one plain `git [-c
  user.name|email=..] rebase <ref>` (no other flag, no `; & | $ ` quotes`), HEAD on a non-main branch,
  `<ref>` a commit that is an ancestor of a turn-start trusted tip (`origin/main`, other branches).
  `before_call` then drops the R7 hit (INFO `op=shell_guard.own_rebase`) and `judge_call` excuses the
  brought-in paths like a child's (`brought_in_paths`); authored content stays judged. A rebase
  onto a child-minted commit, or while on main/master, stays refused (layer 3 / untrusted target).
- Own ref (cpp item 28, W1): `Snap.own_ref` = `symbolic-ref -q HEAD`, else `rebase-merge/head-name` /
  `rebase-apply/head-name`; every `own` site (`after_call`, `adopt_outside`, `turn_end`,
  `trusted_tips`) reads it, so a child's `rebase --continue` on its own branch (detached HEAD
  mid-rebase) may move that ref. `git::targets` runs in `before_call` too and is unioned after the
  call, so a rebase that finished in this call still excuses what it brought in.
- Layer 5 ref check (children only): any change to `refs/heads` (except the current branch),
  `refs/remotes` or `refs/replace` is a violation `the <role> role may not create or move refs:
  <names>`, restored per call and at turn end. A plain `git fetch [origin]` (no refspec or branch) that fast-forwards
  `refs/remotes/origin/*` is kept (`shell_guard::plain_origin_fetch`); every other ref move is restored and refused.
  Refs are shared by every worktree, so another process (the owner's `cargo xtask merge` in the
  main checkout) moves them too (CG.5). `TurnStart.refs` is a running baseline: `before_call`
  adopts every ref changed since it (moved outside a foreground child call) with WARN
  `policy: ref moved outside child calls {op, role, refs, next: kept, not judged}`; `turn_end`
  does the same with the rest and refuses nothing. Exception `TurnGuard.judge_all` (set once
  the child starts a `process_type: BACKGROUND` command, runs with `post_diff = turn_end`, a
  pre-call ref probe fails, or a ref restore fails): no adoption, `turn_end` restores and
  refuses every ref changed since the baseline, except (CG.6) a ref checked out in another
  worktree (`git::other_worktree_branches`; main worktree's branch and `main`/`master` stay
  judged): kept, WARN `policy: ref moved outside child calls {at: turn_end, reason:
  other_worktree}`, no strike (another session's `git worktree add -b`); and (MM.7, [main move
  adoption](designs/main-move-adoption.md) D2) the pair `refs/heads/main|master` +
  `refs/remotes/<r>/<same>` when `main` fast-forwarded to a tip the remote ref moved to in the
  same window (`main_pushed`: another process's pushed merge); a remote ref moved alone stays
  judged. Ceiling (ponytail): `judge_all` stays set after
  the background command ended, so an owner merge later in that turn is still struck.
  Hole (review 2026-11-28): a foreground command that detaches (`&`, `nohup`, `start /b`) and
  moves a ref after its call returned is adopted as outside (WARN, kept, no strike); detached
  children die at turn end, which bounds the window. Upgrade = set `judge_all` on such commands.
  During one foreground call (`after_call` -> `ref_violation` with the command text;
  `shell_guard.rs::outside_reason`), a moved ref is kept, WARN `policy: ref moved outside child
  calls {at: after_call, refs, reason}` and adopted into `TurnStart.refs` when the command text
  names neither the full ref nor its short name (`sib`, `origin/main`) and: `other_worktree` =
  `refs/heads/<b>` checked out in another worktree of the repo (`git::other_worktree_branches`,
  `worktree list --porcelain` `branch` lines minus the child's own worktree and minus the main
  worktree = the first entry; a sibling coder's commit), `deleted_merged` (2026-11-28, [worktree
  lifecycle](designs/worktree-lifecycle.md)) = a ref in `pre`, absent after the call, whose old
  sha is an ancestor of a tip still present (`git::trusted_tips(post, "")` = `refs/heads` +
  `refs/remotes`, the child's own branch included; probed lazily, no extra git call on the common
  path): another process's `git branch -d` of merged work (this design's cleanup, `merge_main`,
  `cargo xtask merge`), nothing lost; a kept deletion is removed from the baseline. Or
  `remote_not_fetched` = `refs/remotes/*` and the command contains none of `fetch`, `pull`,
  `remote update`; or (triage 14c) `remote_fetched_by_hook` = `refs/remotes/*`, the command
  contains `git commit` or `git push` and the ref's newest reflog subject (`git::reflog_subject`,
  `reflog -1 --format=%gs`) starts with `fetch`/`pull` (a `pre-commit` hook ran `git fetch`; a
  foreground `git commit` hits it because the command text has no `fetch`, i.e. `fetches` false,
  so `remote_not_fetched` applies and excuses it; the new reason covers a command that does name
  `fetch`). Triage 14a: when only background calls set `judge_all` (`TurnGuard.bg_only`), the
  turn-end ref check passes their joined command texts (`bg_commands`) as `command`, so the same
  excuses apply; a failed probe, `post_diff = turn_end` or a failed restore clears `bg_only` and
  keeps the `None` judging. A ref moved by an unnamed background command (variable route) is
  still judged. Triage 14b: every ref refusal reason reads `<ref> (reflog: <subject>)`,
  `<ref> (deleted)` or `<ref> (no reflog)` (`ref_origin`, read before the restore). Order: `main_pushed` first, then (command text naming the ref judges it)
  main/master (never excused), `other_worktree`, `deleted_merged`, `remote_not_fetched`.
  `main_pushed` (MM.7, `git::main_pushed`, checked before the name check because `main` is a
  substring of many commands) = `refs/heads/main|master` moved to a tip that `refs/remotes/<r>/<same>`
  holds, from an ancestor (fast-forward), and that remote ref is unchanged in the call or itself
  excused (`remote_not_fetched`); kept with WARN `reason: main_pushed` + `evidence` (the remote
  ref), adopted. A reset back to the remote tip, a non-matching remote ref, or a command that
  fetches and moves the remote ref stays judged. Residual: a child script that moves both refs
  to its own commit without naming `fetch` is kept (R7 still refuses `update-ref`, `branch -f`,
  push to main). Tests
  `shell_guard::a_merged_branch_deleted_during_a_child_call_is_kept` and
  `a_pushed_main_merged_during_a_child_call_is_kept` (the WARN reason text is not
  asserted: no log-capture seam). Never
  excused, except `main_pushed`: `refs/heads/main`, `refs/heads/master` (`git::is_main`) and the
  branch HEAD points to in the main worktree, whatever the command text. Every other ref is judged as before, so a
  child's `git update-ref refs/heads/sib ...` / `git branch -f sib ...` is still restored and
  refused (R7 refuses those first; layer 5 is the backstop). The `judge_all` turn-end check
  applies no other exclusion. Residual hole (review 2026-11-28, accepted): the name match is literal
  text, and R7 and layer 4 do not see a script on disk, a variable (`B=sib; git update-ref
  refs/heads/$B ..`), `$(...)` or `GIT_DIR=..`; such a child route moves a sibling (non-main)
  worktree's branch or a remote-tracking ref during a non-fetch call unjudged (WARN, kept, no
  strike). Upgrade = attribute the move (reflog committer/time, or a per-worktree lock). Still
  struck: a `main` move that is not a pushed fast-forward (`main_pushed`), a
  deleted branch whose commits are reachable from no remaining ref (unmerged work), a deletion
  the command names, and `refs/remotes` when the command fetches. Write ledger (in place only, design
  feedback-1210b D2): `write_file` / `str_replace` of every agent `record`s (`write_ledger.rs`,
  `<thread session dir>/write_ledger.jsonl`, key = repo top level + repo-relative path + stamp;
  cleared at each top-level in-place turn start). `judge_call` and the turn-end check drop paths
  another agent wrote since the call/turn start before `denied_paths` (`INFO
  op=shell_guard.ledger_excused paths=N agent=...`); the caller's own entries excuse nothing; a
  ledger read/write error logs ERROR and excuses nothing. Ceiling: shell-command writes by a
  concurrent agent (`cargo fmt`, `sed -i`) and the orchestrator's `git commit` / `merge_branch` /
  `git branch -d` beside a read-only child stay unattributed and are judged as the child's
  (D1 keeps a new file on disk); wait for the child first ([agent-lessons](agent-lessons.md)).
- Restore (`shell_guard/git.rs::restore`): only the denied paths. Worktree: recorded blob
  (`cat-file blob`), else `cat-file --filters <pre HEAD>:<path>`, else delete; real index:
  recorded entry, else HEAD's (`ls-tree`), else `update-index --force-remove`
  (`update-index --add --cacheinfo`), so a `git add` is undone. Allowed paths keep the command's
  change. In place (`in_place()`, layers 4 and turn end; not layer 5) a denied path absent before
  the call and not in HEAD (`git::new_untracked`, an untracked new file another agent may own) is
  never deleted: struck, kept, refusal reason gains `kept: <path> (new file in a shared tree; not
  deleted)`, WARN `op=shell_guard.restore_skip reason=in_place_new_file`; it counts as restored.
  Applies to every role (the editor-lock holder is not checked: deviation from design D1).
  Writes retried 4 x 300 ms. Verify = a third snapshot: every restored path equals pre.
  Failure = `restored: false, quarantined: true`, State `restore failed, the thread is
  quarantined`, ERROR `policy: restore failed {op, role, layer, paths, error, next: quarantine}`.
  Unmerged (conflict) index entries are not restored (ponytail).
- Not a git repo: INFO `policy: tree diff off {role, cwd, reason, next}` once per turn; layer 3 only.
- `detected_by`: 3 `shell command guard`, 4 `post-command tree diff`, 5 `HEAD guard`; `guard_id`
  layers 3-5 = `shell`. Every refusal goes through the ladder ([Pre-call file
  guard](#pre-call-file-guard-harnesspolicy_guard-runrs-dispatch)): `Soft` = `guard_blocked`
  result (layer 4 State `<n> changed files were restored: <paths>`), the turn goes on; a layer 4/5
  catch of a target refused earlier this turn = `Hard("evasion")` at once (a shell route around a
  refused file-tool write; never for the full_shell orchestrator, whose layers 4-5 are skipped);
  quarantine is always hard. `Hard` = `circuit_open` (soft off:
  `refusal_output` `[POLICY_VIOLATION] ... [guard: shell]`), the turn stops (a child's: its caller
  reads `status: policy_violation`, [Brief and report](#brief-and-report)); orchestrator exit 5 +
  its background tasks killed.
- Test seam: `shell_guard::fail_writes_for_test(true)` makes this thread's restore writes fail.
- Tests: `common/rule_hook_r7` (3 tables), `harness/shell_guard` (real temp repos + mock
  provider; P1: `a_shell_catch_of_an_already_refused_target_is_evasion`,
  `a_first_turn_end_catch_runs_one_more_step`, `a_second_turn_end_catch_stops_the_turn`,
  `a_failed_restore_quarantines`), `common/policy::the_guard_registry_and_its_tags`; smoke S11.274
  `smoke_orchestrator_shell`.

## Kill-switch
- Built (O.M4, ROADMAP M4; smoke S11.275): `crates/bot/src/orchestrator.rs` + `Jobs::handle_violation`
  (`crates/bot/src/jobs.rs`). A harness turn whose stdout holds `policy_violation` events (or only a
  `run_result` with `output.type = policy_violation`, strike read from `(strike n)`; exit 5) is parsed
  by `orchestrator::TurnViolations::from_stdout` in `backends/harness_turn.rs` and stashed per
  channel (`Backends::take_violation`, taken after the reply like the bsk/wakeup requests).
- Reply text of a hard-stopped turn: `harness::parse_reply` maps `run_result` output
  `policy_violation` (no streamed text) to `t!` `⛔ {DISPLAY_NAME} stopped the turn: {message}`,
  never `no_reply_mark()` + the stderr dump; streamed text still wins; the card flow is unchanged.
- `TurnViolations{events, hard}` (P2, 2026-11-28): every `policy_violation` event of the turn in
  order. `hard` = the `run_result` output type is `policy_violation`, OR there are events and no
  `run_result` line at all (harness died or was cut after a refusal). A normal `run_result` = soft:
  the model recovered in the turn. `TurnViolations::next()` = `None` when soft, else the last
  event's `Violation::next()`.
- Soft turn (`Jobs::handle_violation`): one `t!` ⛔ notice (`orchestrator::turn_notice`: count,
  deduped paths and classes, last strike `n/N`, "the model recovered in the turn, no resume
  needed"), INFO `orchestrator: soft blocks recovered {channel, job, count, last_strike, of, next:
  none}`; no resume, no gate. The strike lines stay in `violations.jsonl` (they count toward N).
- Hard turn: INFO `orchestrator: violation seen` (channel, job, count, strike, of, layer,
  restored, quarantined, next), then one `t!` ⛔ notice per turn (`orchestrator::turn_notice`): one
  event = `orchestrator::notice` of it (role, tool, paths, class, layer, restored/quarantined state,
  `strike n/N`); several events = `{role} hit {N} refusals this turn on {paths} (class: {classes})
  — last one: {state}; last strike {n}/{of}` + the last event's next step (paths/classes deduped
  over all events, `state_text`/`next_text` of the last). The decision below reads the last event.
  `Violation::next()`:
  - strike < N and not quarantined: `Resume`. `Job::synthetic(ch, orchestrator::resume_prompt(v),
    TurnKind::PolicyResume)` starts at once (INFO `orchestrator: resume queued`). The prompt is the
    English warning (never `t!`). Children are not killed here.
  - strike >= N: `Owner`. quarantined (restore failed): `Quarantine`. No resume; a gate card
    (kind `orchestrator_strike` = `orchestrator::GATE_KIND`, options `resume_option()` /
    `stop_option()`, `resume_when` = the warning + stop order) is opened under the thread's repo key
    and posted by `gate_card::post_or_notice` (INFO `orchestrator: strike gate opened`). The answer
    reaches the model as the normal gate resume turn (button or typed reply); `orchestrator::attach`
    only logs it. `orchestrator::answer(text)` reads either language.
  - Failure points log ERROR with `next=`: no gate store, gate open failed, blocking task failed.
- Strike count, one source: the line count of `<session dir>/orchestrator/violations.jsonl`
  (`orchestrator::strike_count`; the harness appends and numbers it, the event carries it). Per
  thread. Reset: `Jobs::run_job` calls `orchestrator::reset_strikes` for a `TurnKind::Owner` job
  (`resets_strikes`), renaming the file to `violations-<ms>.jsonl` so the harness counts from 1; a
  `PolicyResume`, `Bot` or `GoalLoop` turn keeps it. An answered strike card runs as an owner turn,
  so it resets too.
- Limit: `[orchestrator] strikes_before_owner` (7..=100, default 7) reaches the harness as
  `SAENGHARNESS_POLICY_STRIKES` (`bot::harness::orchestrator_env`); the harness reads it with
  `policy_guard::strikes_before_owner()` (unparsable: default 7 + one WARN `policy: strikes env
  unreadable`) so the warning says `strike n of N`; the bot reads the same key for `Violation::of`.
- Soft blocking switch: `[orchestrator] soft_block` (default true) = env `SAENGHARNESS_POLICY_SOFT`
  `1`/`0` (`bot::harness::POLICY_SOFT_ENV`, `orchestrator_env`). `false` = rollback: every refusal
  is hard again, the result text is today's `refusal_output`, the warning ends `Each further strike
  stops the turn again.`, and the bot resumes or gates each turn as before.
- Tests: `bot/orchestrator_strikes` (P2: `every_event_of_a_turn_is_read_and_the_run_result_decides_hard_or_soft`,
  `events_without_a_run_result_read_as_a_hard_stop`,
  `a_soft_turn_notice_lists_count_paths_last_strike_and_recovery`), `bot/jobs` (`a_violation_*`,
  `a_quarantined_*`, `the_owners_message_resets_*`,
  `a_soft_turn_posts_one_notice_and_queues_no_resume_and_no_gate`,
  `a_hard_turn_with_several_events_posts_one_notice_and_one_resume`),
  `bot/backends::a_policy_violation_turn_*`, `bot/backends::a_normal_turn_drops_a_violation_nobody_took`,
  `bot/backends::soft_block_off_reaches_the_harness_as_policy_soft_zero`, `harness/policy_strikes`. Smoke
  S11.275 posts the notice, the strike card and a quarantine card to the test channel; a real
  client click stays unverified.
- Mutation review (2026-11-26, Opus read-only sub-agent on `ce0924a`, 23 production mutations in
  5 builds): every one of the 15 M4 tests went red under a mutation aimed at its own behaviour.
  Three gaps found and closed in the same day's change, each seen red under its mutation: the
  notice's `layer {layer}` (dropped: green before), harness_turn's `None => remove` of a stale
  violation (dropped: green before, the old test used a fresh rig), `gate_question`'s quarantine
  arm (`if false`: green before). Still untested (error paths, logged and returned): no gate
  store in `handle_violation`, `open_gate` `Ok(Err)` / `spawn_blocking` `Err`, a failed
  `reset_strikes` rename, the `attach` answer hook, jobs.rs dropping a closed thread's
  leftover violation; the Thai notice is asserted only for paths, class, layer and strike.

## Sub-agent models
Built 2026-11-28 (W2 harness side; [design](designs/sub-agent-model-selection.md)). Code
`crates/harness/src/tools/sub_agent_models.rs`; tests `crates/harness/tests/sub_agent_models.rs`.
- Ceiling: pure `options(parent, parent_effort, offered) -> Vec<Choice{profile, efforts}>`.
  Parent = env `SAENGHARNESS_AGENT_PARENT_PROFILE`, its effort = `SAENGHARNESS_LLM_EFFORT`, offered =
  `SAENGHARNESS_AGENT_PROFILES` (`Ceiling::from_env`). Candidates: the parent always; when the
  parent has a tier, every profile of the same `provider` with `tier <=` the parent's; an
  untiered non-parent never. Efforts: parent effort unset or unranked = `[None]`; else the
  candidate's `efforts` with `effort_rank <=` the parent's (`common::config::profiles::EFFORT_ORDER`,
  so an agy subset ladder ranks globally); empty `efforts` = `[None]`; a candidate left with none
  is dropped. Parent not offered = `[]` + WARN `op=sub_agent_models outcome=no_parent`.
  `count` <= 1 = bypass.
- Bypass: no tool (`sub_agent_models::tool_for` = `None`), no prompt section, every child runs the
  baseline; `sub_agents.json` is kept but not applied (D7).
- Tool `set_sub_agent_models {roles: {role: {model, effort?}}, reason?}`: pushed in
  `tools::all_with_requestable` for agent `orchestrator` only (not nested) when not bypass; row
  `ORCHESTRATOR_TOOLS`. `model` = a profile key (D6). Schema per run: `roles.propertyNames.enum` =
  `scout, coder, reviewer, writer, browser`, `model.enum` = candidate keys, `effort.enum` = union of
  candidate efforts (ladder order; absent when all are `None`).
- Proposal check (`validate_proposal`, all or nothing): role mappable, no key besides
  `model`/`effort`, `model` a candidate, `effort` in its efforts (absent only when they are
  `[None]`). Refusal = `[BLOCKED] set_sub_agent_models: <role>: <why>. Allowed: <profile: e1, e2;
  ...>` (`default` = no effort) + ERROR `op=sub_agent_models outcome=refused role= model= effort=
  parent= parent_effort= next=not_posted`; no request file.
- Card round trip (`approval::Gate::ask_models`, same files and `wait` as tool approval, never
  cached): one request per proposed role, asked concurrently (`futures_util::future::join_all`, each
  with its own `wait` and `models_card_timeout_s`; the tool returns when the last is decided). Request
  `kind = sub_agent_models`, `tool = set_sub_agent_models`, `key = models:<role>`, `reason` (shared),
  `args_preview` = `role: profile/effort` (`none`), `payload = {proposal: {role: {profile, effort}},
  active: {role: {profile, effort, by}} (that role only, if any), parent: {profile, provider, model,
  effort}}`, `approval_request` stdout event. Owner approval of a card = decision
  `once` (the bot's write) or `session`, both approve and neither is cached: no grant, no refusal
  memo, every call raises its own card; + `payload {roles: {role: {profile, effort}}, edited: [role]}`. `validate_owner`
  re-checks it with no ceiling and no same-provider rule: role mappable, profile offered, effort in
  its `efforts` (null when empty); the card's role must be in `roles`. Per role (P1): valid owner
  payload = the owner's pick (`by: owner` when the role is in `edited`, else `proposal`); every other
  outcome = the orchestrator's proposal for that role (`by: proposal`): `timeout`, `unavailable`
  (request not written, no decision), `reject` (a card of the old build), invalid payload (ERROR
  `outcome=owner_payload_invalid`). One `merge` of all roles into `sub_agents.json` at the end, INFO
  `op=sub_agent_models outcome=approved roles= edited= proposal_applied=[role: cause]`.
- Result: `<head> - active: {"coder":{"provider","model","effort"},...,"*":{baseline}}` (`"*"` =
  the parent's `{provider, model, effort}` for roles with no entry; the card payload's `active`
  (`active_payload`), this JSON (`active_json`) and the prompt section read one filter (`active`), so
  all three leave out entries whose profile is no longer offered; the file keeps them). Heads: all roles owner-approved = `[APPROVED] sub-agent models` (+ ` (owner edited: a, b)`);
  some roles on the proposal = `[APPROVED] sub-agent models (owner edited: a; proposal applied: b
  timeout, c unavailable)` (the `owner edited:` part is omitted when none edited). No `[REJECTED]`
  head. Only a failed `sub_agents.json` write keeps the previous mapping: `[NO_DECISION] unavailable`
  + ERROR `outcome=store_write_failed`.
- Unattended (`SAENGHARNESS_APPROVAL_MODE` not `attended`, incl. `bypass_approval_wait`; owner
  2026-12-03): model cards ignore it and post as on an attended turn; an unanswered card times
  out (`[anvil] models_card_timeout_s`, default 180) into the proposal, noted `<roles> auto-approved after
  timeout`. The first card of one call (`payload.round`) pings the owner once
  (`bot::models_card::first_of_round`). No gate for the turn
  (P3): the proposal is merged + ERROR `outcome=unavailable`, causes `unavailable`.
- Store `<session>/sub_agents.json` = `{"version":1,"roles":{role:{profile, effort, by:
  owner|proposal, at}}}` (`by: owner` = the role is in `edited`). `load`: missing = none, bad JSON
  or unreadable = none + WARN. `merge`: approved roles replace theirs, others kept; written temp +
  rename. The bot deletes it on `!harnessnew` (W3).
- Prompt section: added to each orchestrator turn's user prompt in `run.rs` after
  `notebook::turn_prompt`, as `<system>## Sub-agent models ...</system>`, only when the turn's tool
  list has `set_sub_agent_models`; never in the stored system prompt. Lists the parent profile and
  effort, each option `- <profile> (<display or model>, tier N): <efforts>` and `Active: role ->
  profile/effort (by), ...; other roles -> baseline.` (or `Active: none; every role -> baseline.`).
- Spawn side (mapping, baseline, bypass, effort env, `agent.json` `effort`):
  [harness](harness.md#sub-agents). `send_message` resume re-applies the current mapping to the
  child (rewrites `agent.json`, adds a `Note:` line), same page.

## Feedback in orchestrator mode
Owner 2026-11-27 ([llm-feedback](llm-feedback.md#sub-agents-orchestrator-mode)): after the
orchestrator's own `📝` feedback turn the bot resumes each sub-agent whose `agents/<name>/main.json`
changed since the thread's previous ask (max 8, newest first) read-only with the problems-only ask
and stores its rows with `role` = its `agent.json` `agent`; the orchestrator's rows carry
`orchestrator`, a direct Anvil turn `base3`. One combined confirmation line. Resumed by the bot, not
relayed through the orchestrator (a role child refuses a free `send_message`).

## Notebook
- O.M5 (2026-11-25, ROADMAP M5; smoke S11.272): `crates/harness/src/tools/notebook.rs`.
  File `<session dir>/orchestrator/notebook.json` (`notebook::file`), serde `Notebook{version: 1,
  task, items[], agents[], events[], limits{max_revisions 3, max_review_fails 3}}` = the ROADMAP
  schema; `Item` adds `last_review` (reviewer report, `accept` reads it), `acceptance`, `notes`,
  `override_reason` (all skipped when empty). `events[]` ring `EVENTS_RING` = 200.
- Write: only the orchestrator's harness process, through `notebook::update` (process `Mutex`,
  load -> change -> `save` = temp `notebook.json.tmp-<pid>-<n>` + rename). Save error: ERROR
  `notebook: write failed` `{op: notebook_write, path, error, next: keep in memory, retry at next
  update}`; the copy is kept in memory (`load` serves it) and saved at the next update. A corrupt
  file: ERROR `notebook: unreadable, moved aside` -> `notebook.json.bad`, empty notebook. Every
  write: INFO `notebook: updated` `{op: notebook_update, action, item, agent}`.
- System updates (never the model), only when the parent is the orchestrator
  (`notebook::dir_for(session, parent_id())`; base3 writes no file): `agent` after the agent folder
  -> `on_spawn` (row `{name, role = child agent id, session agents/<name>, profile, model, cwd,
  branch}`, status `spawned`, event `spawn`); `AgentTask.notebook` = the dir, so
  `background::Registry::adopt` -> `on_start` (`working`) and the exit waiter -> `on_exit`
  (`idle` + `last_report_at`, event `report`; killed = `interrupted`, event `interrupt`:
  `task_output stop`, a violation stop, the turn's end); `send_message` -> `on_message`
  (`working`, event `brief`). Restart (D5): `load` reads every `working` agent this process did
  not start (`LIVE` set) as `interrupted`, and its `working` items too.
- `task_output` of a running background agent carries `progress: "tool_calls=N edits=M"`
  (`background::progress_line`, read from the child's events file: `tool_call` lines; an edit = a
  `write_file`/`str_replace` result without `errorMessage`; unreadable file = 0 + WARN
  `op=task_progress`). Feedback #31 (a coder read 90 min with zero edits). No watchdog.
- Tool `notebook {action, item?, agent?, status?, items?, verdict?, override_reason?, text?}`
  (`NotebookTool`; `tools::all_with` registers it for `Role::Orchestrator` only; in the
  `ORCHESTRATOR_TOOLS` row). Actions:
  - `view`: no filter = the digest; `item`/`agent`/`status` = JSON `{items, agents}` rows.
  - `plan`: `items[{id, title?, scope? (write globs), acceptance?}]`, adds (status `planned`) or
    edits by id.
  - `verdict`: `accept` -> `accepted`, `revise` -> `revising` (+1 `revisions`), `reject` ->
    `rejected`. `accept` refused unless `last_review` is `pass` with `verified_evidence >= 1`, or
    `override_reason` (WARN `notebook: accept override`, stored on the item). Since M6 phase 2 a
    briefed reviewer's clean pass sets `last_review` (`brief::child_end` -> `on_report`), so
    `accept` needs no override then. A `cancelled`/`merged` item takes no verdict.
  - `note`: `text` <= `NOTE_CHARS` = 500 chars.
  - `close`: `agent` -> status `closed`, then `send_message` to it is refused before the language
    guard and the run (`notebook::closed_refusal`: `Agent "<n>" is closed in the Notebook ...`);
    `item` -> `cancelled`.
  - Refusals (unknown item/agent, accept without pass, note over cap): `{"errorMessage": ...}` +
    WARN `notebook: action refused` `{op, action, reason}`. Bad shapes (unknown action, missing
    `item`/`items`/`text`, bad `verdict`) are `Invalid parameters for notebook`.
- Brief kind `resume` (`send_message` to the holding agent only; `agent` refuses it, `brief_check`/`resume_verdict`): allowed when the item is `interrupted` or its agent's latest brief `R<seq>` has no recorded report, else `resume only follows a run that died without a report; use revision for defects`. `on_brief` raises `Item.deaths` (not `revisions`/`review_fails`), status `working`; at `deaths >= 3` (const `MAX_DEATHS`, no config key): `3 infra deaths on <item>: close the agent and brief a new one, or ask the owner`. Omitted goal/files/acceptance/context/constraints/report come from the agent's stored `brief.json` (`Brief::fill_from`). Scope (cpp item 28, W4): a `revision` or `resume` to the agent holding the same `work_item` gets `files.write` = stored globs first, then the new ones, deduped (`Brief::merge_scope`, INFO `op=brief.scope merged`); a revision cannot narrow scope.
- Digest `notebook::digest(nb, strikes, cap)`: `DIGEST_HEADER` "Notebook digest (authoritative,
  replaces anything older in this conversation)", the task line when the bot set one, active items
  (not accepted/merged/cancelled/rejected: `id | status | title | owner | reviewer | revisions |
  review fails | deaths`), active agents (not closed: `name | role | status | items`), `Open strikes: <n>`
  (= lines of `orchestrator/violations.jsonl`). Cap = env `SAENGHARNESS_NOTEBOOK_DIGEST_CHARS`
  (`DIGEST_CHARS_ENV`, `[orchestrator] digest_chars`; unset/blank/0/non-number = 2000); rows past
  the cap become `... <n> more lines: notebook {action: "view"}`, the strike line always stays.
- `digest_note(session, role)`: the digest for the orchestrator with a non-empty notebook (items,
  agents, or a task phase from `turn.json` since O.M7c), else `None`; `run.rs` `push_digest` appends it as a `<system>` user note after each
  compaction (both call sites). `turn_prompt`: the same note heads the turn's prompt
  (`<system>digest</system>` + blank line + prompt), never the system prompt (prompt cache).
  Other roles, base3, browser: unchanged.
- `do_instead(session, refusal)`: an active item with an `owner_agent` whose `scope.write` globs
  (`common::policy::Scope`) hold a refused path -> `work item W1 owns these files: send it to its
  owner with send_message {to: "<owner>", ...}`; else the M2 `delegate. For new work: agent
  {agent: "coder", ...} ...` line. `owner_agent` is set by a coder/writer brief (`on_brief`, M6).
- `agent_state`: children cannot read `orchestrator/notebook.json` (M2 read guard), and the
  orchestrator's `write_file`/`str_replace` on it is a `file_write` violation (class `agent_state`
  Deny): only the tool writes it. No new guard, so no new rule or `GUARDS` row in M5.
- Rollover / `--force-new`: `notebook.json` and `agents/<name>/` stay in the session dir; the new
  session's first prompt is headed by the digest and `send_message` resumes the same child.
- Tests `harness/notebook::*` (11: schema round trip, atomic save + corrupt file, spawn/start/
  exit/kill on a real `Registry`, restart reads `interrupted`, every action and refusal,
  `send_message` to a closed agent, digest rows + cap + env parse, `digest_note`/`turn_prompt`/
  `do_instead` per role, digest after a forced compaction (mock provider overflow), digest heads
  the orchestrator prompt and not base3's, child read + file-tool write of the notebook refused);
  `roles::each_role_gets_exactly_its_built_in_tools`, lib
  `roles::tests::the_filter_offers_each_role_exactly_its_row_host_tools_included`.
- One run per agent: `send_message` to an agent still running is refused (`agents.rs`
  `global().running_agent`: `Agent "<name>" is still running as <id>: wait for it with
  task_output first.`), and `run.rs` runs a step's tool calls one at a time. Several defects on one
  item go to its owner as ONE `revision` with `defects: [...]`.
- Not built (owner 2026-12-03): agent fork (copy an agent's history into a new agent on a worktree
  of its branch, parallel revisions on disjoint files). Why: one session file and one worktree per
  agent cannot take two runs; a fork needs multi-owner Notebook leases and per-fork merges, and
  each fork re-reads the full history. Unblock: an owner request with a revision big enough to
  split by files; write `docs/designs/agent-fork.md` first.
## Mode
- O.M7b (2026-11-26, ROADMAP M7; smoke S11.278). Key `[orchestrator] enabled`
  (`orchestrator::ENABLED_KEY` = `keys::ORCHESTRATOR_ENABLED`), default `true` since O.M7d
  (2026-11-27; was `false`); read per turn, so a config edit reaches the next turn (the dashboard
  line reads it at boot). Gotcha: repair never rewrites an existing value, so a `config.toml`
  repaired before 7d keeps `enabled = false` until it is edited.
- ONE resolver `bot::orchestrator::mode(enabled, backend, card) -> Mode`: `Orchestrator` when
  enabled, `harness::backend_profile(backend)` is `Some` (`anvil`, `anvil:<profile>`, old
  `harness`; D1: claude/agy direct) and the thread is not a card thread (`SessionStore::is_card`, set by `card_job::bind`;
  card turns edit `repo_path` themselves, orchestrator children would work in worktrees of the
  wrong repo; `Backends::agent_mode` logs INFO `orchestrator: mode forced direct reason=card_thread`); else `Direct`. `Mode::agent()` = `orchestrator` |
  `harness::AGENT` (`base3`), `Mode::label()` = `Orchestrator` | `Direct`.
- Per-thread setting (2026-12-07, [thread-settings](designs/thread-settings.md) phase 1; ends the
  old D2 "no per-thread toggle"). The resolver a turn reads is
  `bot::thread_settings::resolve(stored, enabled, backend, card, profile_ok)`, in this order:
  stored `direct` (table `thread_settings.mode`) = `Direct`; stored `orchestrator`, unknown text
  (WARN) or no row = `orchestrator::mode(...)` above, so `[orchestrator] enabled = false`, a card
  thread and an `orchestrator = false` profile still force `Direct`. A pick applies from the next
  turn, at any time, mid-task included (owner 2026-12-09). Mode switch: `Jobs::settings_press`
  `Press::Pick` compares `agent_mode` before/after `save`; a change on a started thread stores the
  one-shot `thread_settings.mode_note` (target `orchestrator|direct`, migration
  `MODE_NOTE_SCHEMA`; a second change before the next turn clears it: back where the last turn
  ran), INFO `op=thread_settings.mode`. The next turn injects block `mode_switch`
  (`thread_settings::mode_line`, `take_mode_note`): `[Mode switched: orchestrator -> direct. An
  orchestrator task is open (phase <p>, integration worktree <dir> on branch <b>): you now work
  alone in <repo>; bring any work from that worktree in yourself, or switch back to Orchestrator
  to finish the task.]`; no open task = the short line (`direct -> orchestrator`: `this message
  starts a new task`). The task is the one open before the owner's message (no intake by it). A
  Direct turn keeps cwd = the repo. The harness rebuilds the session's system prompt for the new
  `--agent` ([harness](harness.md#system-prompt)). Card, hold of the first turn, `!settings`: [dispatch](dispatch.md) `!settings` and
  `bot::thread_settings` (key `[thread_settings] enabled`). In-place workspace (phase 2, built
  2026-12-07): [Workspace](#workspace).
- `Backends::agent_mode(backend, cid)` (= `RunBackend::agent_mode`, default `Direct`) feeds it
  the stored pick, the setting and the card flag. Readers, all through it:
  - `harness_turn::run_harness`: `harness::argv(dir, mode.agent(), ...)` = `--agent`; a ping is
    always direct. INFO `orchestrator: mode resolved {channel, job, backend, agent, enabled}`.
  - `jobs::job_head` -> `Summary.mode` -> `summary::model_line` adds `🎼 Orchestrator` after the
    backend (`🤖 Anvil ▸ 🎼 Orchestrator ▸ <provider> ▸ <model>`) on the ⏳ card and the ✅ Job
    card; direct adds nothing. Sub-agent cards reset it to `Direct` (a child is never the
    orchestrator).
  - `run_job` `multi_item::maybe_inject(prompt, on, orchestrator)`: the brief form of steps 3-4
    ([multi-item](multi-item.md#block-blockn-orchestrator)).
  - Dashboard backend message: `orchestrator::dashboard_line(enabled, backend)` =
    `🎼 New thread mode: **Orchestrator|Direct**` (th `🎼 โหมด thread ใหม่:`) after the model line,
    Anvil backends only; `Dashboard::set_orchestrator(BootSettings::orchestrator)` at boot, unset
    = no line. It shows the default a NEW thread gets (no per-thread pick; G-P5).
  - Settings card (`thread_settings::card`): its Mode select `default` = `agent_mode` after the
    write; `Backends::mode_lock` greys it with a reason (config off, card thread, ge-web thread,
    profile opt-out). Test `bot/backends::thread_settings_stored_direct_reaches_the_job_card_and_the_agent_flag`
    (stored `direct` vs config on: job card no 🎼, `--agent base3`).
- Repair turns: `assets/skills/self-repair/SKILL.md` step 5 tells the orchestrator to brief a
  coder (`agent {agent: "coder", cwd, brief: {...}}`, the check as an acceptance row) and a
  reviewer.
- Tests: `bot/orchestrator_mode::*` (resolver table, dashboard line th/en),
  `bot/backends::the_agent_flag_the_job_card_and_the_dashboard_line_agree_on_the_resolved_mode`
  (stored on + card thread = resolved direct: `--agent base3`, no 🎼; another thread orchestrator),
  `bot/dashboard::the_backend_message_shows_the_resolved_mode_line_on_anvil_only`,
  `bot/jobs::an_orchestrator_turn_gets_the_brief_form_block_and_the_card_names_the_mode`,
  `bot/harness_result::argv_carries_session_agent_and_optional_flags`,
  `bot/self_repair::the_repair_step_delegates_the_fix_to_a_coder_brief_on_an_orchestrator_turn`,
  lib `multi_item::tests::an_orchestrator_turn_gets_the_brief_form_of_the_parallel_and_integrate_steps`.
  5 mutations (resolver ignores the card flag, inject ignores mode, card/job_head/dashboard drop the mode)
  each turned their tests red. Smoke S11.278 `smoke_orchestrator_mode`.
- Open: a default-on main turn loses the host tools the orchestrator row lacks (craft,
  computer, rust__, gemini, browser): it must delegate; `assets/prompts/backend_rules.md` still
  names `agent {cwd}` (owner payload, repo-agnostic).

## Workspace
Phase 2 of [thread-settings](designs/thread-settings.md) (P0-P10, built 2026-12-07). A thread is
`in_place` (every agent edits the repo's checked-out branch, `main` included; no worktree) or
`worktree` (the flow of [Merge and handover](#merge-and-handover)).
- Resolver: `bot::thread_settings::resolved_workspace(sessions, channel, ge)` (owner 2026-12-09): a
  card thread or a ge-web thread (`ge` = `Backends::thread_on_ge_web`, see GE lock below) =
  `in_place` always; else the stored `thread_settings.workspace`
  (`thread_settings::workspace(conn, channel)`, the raw value); no row or a read failure =
  `worktree`. Card, env, prompt line, multi-item block and `earlier` read it. Migration `WORKSPACE_SCHEMA` adds `workspace` and `collisions_ok`;
  phase-1 rows become `worktree`. New-thread default: [dispatch](dispatch.md) `!settings`.
- Switch and bind-time row ([workspace-switch](designs/workspace-switch.md), built 2026-12-08):
  `Jobs::run_job` calls `ensure_settings_row` for a repo-binding turn that did not park: row with
  the P8 default, `started = 1` (`thread_settings::ensure_row`, existing row untouched); an
  explorer thread (`TurnKind::Bot`, new thread) also gets the card. The card's Workspace select
  runs `Jobs::apply_workspace` -> `thread_settings::switch_checkout` (git in `spawn_blocking`):
  in-place -> worktree is refused (`Note::Busy|Dirty|SharedOffMain|NoMain|GitFailed`) while the
  task phase is not idle, tracked changes exist or another in-place thread shares a checkout off
  main/master; else it stores `return_branch` and switches the checkout to main/master.
  Worktree -> in-place is never refused (D5): it removes an empty integration worktree
  (`phase::release_integration`), restores `return_branch` when it exists and the checkout is
  clean and not shared, and hands every leftover (open task, dirty checkout, integration
  worktree `<dir>` on branch `<b>` with work, shared checkout off main, failed restore) to the
  LLM: `switch_checkout` returns `Switched { return_branch, leftovers }`, INFO
  `op=thread_settings.switch outcome=handed_to_llm reason=...`, card `Note::Handed`. Migration
  `SWITCH_SCHEMA` adds `return_branch`, `switch_note` (text: target workspace on line 1, one
  leftover per further line); the next turn injects the one-shot `workspace_switch` line
  ([prompt-injections](prompt-injections.md)) ending `Resolve these leftovers yourself: a; b.`.
  The open task is kept; an in-place orchestrator turn runs in the repo, never in its old
  `work_dir` (`phase::work_cwd`). `!work` threads: `WorkHost::ensure_settings_row` -> `JobControl::ensure_thread_row`, same row, no card.
- Card thread lock (owner 2026-12-09): card thread = `SessionStore::is_card` (`<cid>/card.txt`,
  written by `card_job::bind`): `!work` threads (`work::host::LiveHost::bind_thread`) and kanban
  threads. Explorer threads share `card_job::open_repo_thread` but never call `bind`: not card
  threads. Mode always Direct (`Lock::CardThread`); workspace always `in_place` (resolver above;
  card threads get no row: `ensure_row_for` and `settings_hold` skip them). Card:
  `Space::card_locked` shows In-place, greys the Workspace select with `card_workspace_reason()`,
  never shows the collision confirm. Presses: `thread_settings::card_refuses(is_card, press)`
  refuses a Mode pick, a Workspace pick and the collision confirm (Start and bare `!settings`
  pass); nothing stored, card `Note::CardThread`, INFO `op=thread_settings.press outcome=refused
  reason="card thread"`. Tests `thread_settings::thread_settings_card_thread_*`.
- GE lock ([ge-direct-format](designs/ge-direct-format.md) D1-D3, 2026-12-12): a thread whose
  resolved profile (stored backend, `profile.txt` pin, `ANVIL_DEFAULT_PROFILE`) runs on this bot's
  ge-web route (`Backends::thread_on_ge_web` = `on_ge_web`, provider `base_url` served under
  `/ge/v1`) is Direct and `in_place` whatever its row or the profile's `orchestrator` flag says.
  `Backends::mode_inputs` returns `profile_ok = false, ge = true` (INFO `op=agent_mode
  reason=ge_web`); `thread_settings::lock(.., ge)` = `Lock::GeWeb` (after config off and card
  thread); `resolved_workspace(.., ge = true)` = `in_place`. `RunBackend::thread_on_ge_web`
  (default false) feeds `Jobs::settings_card` (`Space::locked_by(Lock::GeWeb)`), `settings_press`
  (`card_refuses(ge, press)` -> `Note::GeWeb`, INFO `op=thread_settings.press reason=ge_web`),
  `run_job` and every `earlier(out, sessions, channel, &ge_of)` call. Tests
  `thread_settings::thread_settings_ge_web_thread_resolves_direct_and_in_place`,
  `backends::a_ge_web_thread_runs_direct_and_in_place_in_every_renderer` (card resolver, env,
  `--agent`, prompt line agree).
- Non-git thread repo in place: `on_owner_turn_at` stores no `base_tree` (INFO `orchestrator.workspace` reason=not a git repo, no ERROR); `in_place_notice` says the folder is not a git repo instead of `committed: no` (INFO `orchestrator.handover`).
- Env: `bot::harness::orchestrator_env` passes `SAENGHARNESS_WORKSPACE=in_place|worktree`
  (`WORKSPACE_ENV`) to every harness turn, orchestrator and base3; children inherit it;
  the harness shell drops it from commands and sets the hook-only `SAENGHARNESS_HOOK_IN_PLACE=1`
  (`terminal::HOOK_IN_PLACE_ENV`, since 2026-12-10: test binaries read `SAENGHARNESS_WORKSPACE` as
  in-place mode), so a hook run by an agent's `git commit` still applies the in-place exception
  ([check-branch](dev-scripts.md#check-branch)). Harness reader `shell_guard::in_place()` = `common::rule_hook::in_place()`; test seam
  `shell_guard::in_place_for_test` (also seen by R7). `shell_guard::shared_tree()` =
  `main_only() || in_place()`: child leaves changes uncommitted, diff base = tree snapshot
  (`brief::diff_facts`, `agents.rs` `main_only_line` coder text `Leave changes uncommitted: never
  commit or stash; ...`, child-commit refusal).
- Prompt line (`thread_settings::prompt_line`, header `PROMPT_HEADER` = `[Workspace:`, stripped
  from transcripts): `[Workspace: in-place on branch <b>. One editing sub-agent at a time, no cwd,
  no worktree, no merge_branch/merge_main.]`; when other listed threads of the repo work in place
  it adds `Shared with thread(s) <ids>. Other threads may edit this checkout: run git status before
  editing, never revert or commit changes you did not make, stage only your own paths.` Worktree:
  no line. Multi-item block: `multi_item::block_at(n, orchestrator, in_place)` swaps steps 3-4 for
  `ORCHESTRATOR_IN_PLACE`/`ORCHESTRATOR_INTEGRATE_IN_PLACE` (direct: `DIRECT_IN_PLACE`/
  `DIRECT_INTEGRATE_IN_PLACE`): one editor at a time, read-only beside it, no merge.
- Child spawn (`worktree::check_child_cwd`): in place an editing child with no `cwd` runs in the
  parent's tree; any `cwd` (`new` or a dir) is refused (`worktree::in_place_refusal`, kind
  `workspace:child_cwd`). Read-only children keep the worktree rules. No seed in place.
- Editor lock (`harness::tools::editor_lock`): `agents.rs` `editor_guard` calls `take(session_dir,
  cwd, agent)` for a non-read-only child in place (base3 children too). One holder per session
  dir; a second editor (fg or bg) is refused with `editor_lock::refusal` (kind
  `workspace:editor_busy`); the parent's own `write_file`/`str_replace` is refused while a holder
  runs (`edit.rs`, same kind). `EditorGuard` releases on fg return, bg finish, kill, panic (a
  holder whose task ended reads free). Take snapshots the tree (`EditorGuard::base_tree`, the
  child's Notebook `base_tree`); release diffs it against a new snapshot and
  `shell_guard::excuse`s the changed paths, so the parent's turn end does not blame them.
  Logs: INFO `op=workspace.editor_lock action=take|release|refused`, `op=workspace.excuse paths`;
  ERROR `op=workspace.excuse` when not excused.
- Advisory file `<git-common-dir>/saengharness/editors.json`: rows `{thread, session, agent, pid,
  since}` written at take, removed at release; rows whose pid is not running are dropped (Windows
  process census; elsewhere every row is kept). Never refuses; IO error = ERROR
  `op=workspace.advisory`, spawn continues.
- Editors notice (P8): `editor_lock::take` reads the live rows before adding its own; rows of other
  sessions become `EditorGuard::notice`, appended as one line to the `agent` tool result:
  `Other live editors on this checkout: <agent> (thread <thread>, since <since>). They may change files you touch: check git status before and after.`
  No other rows = no line; never refuses. INFO `op=workspace.editors_notice others=<n>`.
- Child commit: `shell_guard.rs` `main_only_hit` for a child when `shared_tree()`: `git commit`,
  `stash`, `commit-tree` refused; in place (not main-only) kind `workspace:child_commit`, else
  `shell:main_only_commit`.
- Review base (`notebook::review_brief`): in place cwd = the parent's tree, base = the coder's
  spawn snapshot (`agent_base_tree`), line `git diff <tree>`.
- Drift base: bot `orchestrator::phase::on_owner_turn_at` stores `base_tree` (a
  `common::process::snapshot_tree` of the repo, owner's uncommitted edits included) in
  `orchestrator/turn.json` at intake (INFO/ERROR `op=orchestrator.workspace`). Harness
  `notebook::task_base_tree` reads it raw (`common::orchestrator_turn::Task` has no such field);
  `drift_brief` gives `git diff <tree>` and `drift_verdict(nb, override, base_tree)` uses it over
  `task.base_sha` in the refusal text, but only with an approved design: empty `task.base_sha` = drift
  `not needed`, in place too (owner 2026-12-10; INFO `op=notebook.handover drift=not_needed`).
- `notebook verdict accept` in place sets the item `merged` directly (reviewer pass or `override_reason`
  as always; also an item with no agent); worktree mode still sets `accepted`.
- `merge_branch` in place: `notebook::merge_in_place` marks any still-`accepted` item of the agent `merged`
  (idempotent) and returns the plain success line `merge_branch: in-place: nothing to merge, the changes
  are already in the tree; items merged: <ids|none>`. `merge_main` in place: `[BLOCKED]
  merge_main: in-place: no integration branch; commit at handover per the repo's rules.` Both kind
  `workspace:no_merge`, tools still offered.
- Bot phase: in place `on_owner_turn_at` never makes an integration worktree; the close notice
  `phase::in_place_notice` = `Changes are in <checkout> on branch <b>, committed: yes|no`
  (`git status --porcelain` empty).
- Commit and push: the top-level turn commits on the checked-out branch, no card; repo hooks run
  (`check-branch`/`check-push` accept direct commits on `main` when the env says `in_place`:
  [check-branch](dev-scripts.md#check-branch)). Every top-level `git push` in place is kind
  `shell:push_in_place` (`rule_hook::r7` push arm, before `full_push`; INFO
  `op=rule_hook.push_in_place decision=card`), in `common::approval::ALWAYS_CARD_KINDS`: never
  auto-run by `full_shell` (`shell_guard::auto_run`), always the owner's card even unattended
  (`harness::approval`). Children keep `shell:child_push`.
- Push card key and grant lifetime (owner 2026-12-07): `shell_guard::owner_card` returns the kind
  alone, `shell:push_in_place`, no command hash (every push text differs). An owner "approve for
  session" click persists it in `<session>/approvals/grants.json`; `approval_card::turn_grants`
  keeps it across tasks (`common::approval::thread_wide`, not filtered by `base_sha`) for the
  whole thread until `!clear` removes the session dir. Header scope `this thread until !clear`;
  INFO `op=approval.grant scope=thread key=shell:push_in_place` when used. Only an owner click
  writes the grant; an unattended turn still cards. Every other key keeps its
  `shell_guard::approval_key` hash and per-task lifetime.
- Guard: `common::policy::GUARD_WORKSPACE` = `workspace`; routes in `guidebook::GUARD_ROUTES`
  (`workspace:editor_busy|child_cwd|child_commit|no_merge`, actor orchestrator). Rule text:
  `assets/roles/{coder,writer}.md` (`[guard: worktree] [guard: workspace]`),
  `assets/roles/orchestrator.md` and `skills/role-orchestrator/SKILL.md` `## In-place workspace`;
  repo-agnostic exceptions in `assets/prompts/{backend_rules,sub_agent_rules}.md` and
  `skills/self-repair/SKILL.md`.
- Repo branch rules in place ([repo-branch-rules](designs/repo-branch-rules.md) D1, built; no bot
  guard, the LLM follows the repo's rules): on `main`/`master` `thread_settings::prompt_line` appends
  `Edit here first. Before you commit, follow this repo's branch rules and hooks: if they forbid
  commits on <b>, create the branch they require (git switch -c <name>) and merge it the way they
  require.`; any other branch or an unknown one gets none. Same rule in SKILL `## In-place
  workspace` step 5 and `backend_rules.md`. Side effect: the owner's checkout (and every other
  in-place thread on it) moves to the new branch; the per-turn line reads the branch fresh each
  turn; switching back to `main` after the merge follows the repo's rules. A child's commit a hook
  rejects for its branch name: the coder reports `Blocked:` (`assets/roles/coder.md`), the
  orchestrator runs `git branch -m <old> <new>` and sends a revision (SKILL `## Merge and
  handover` step 7).
- Renamed integration branch ([repo-branch-rules](designs/repo-branch-rules.md) D2, built):
  `common::orchestrator_turn::live_work_branch(task)` = the live branch of `work_dir` when the
  recorded `work_branch` no longer exists and the tree is on a named non-main branch, else the
  recorded name (a plain switch to another existing branch keeps the recorded name and its
  refusals); INFO `op=orchestrator.branch_renamed old new dir`; never written back to `turn.json`.
  Callers: `merge_branch` own-tree check, `merge_main` prepare/approved merge, notebook handover
  text, bot `phase` integration cleanup. Tests: common
  `orchestrator_turn::live_work_branch_follows_a_rename_and_falls_back_to_the_recorded_name`,
  harness `merge::{merge_branch_follows_a_renamed_integration_branch,
  merge_main_lands_and_pushes_a_renamed_integration_branch}`, bot
  `orchestrator_phase::a_renamed_empty_integration_branch_is_removed_at_close`.
- Known limits: the env is a convention (a hand-set env passes the hooks; the push card is the
  hard gate); a worktree branch name `YYYY-MM-DD-HHMMSS` is hardcoded
  (`phase::integration_worktree`, `worktree::next_free_name`): a repo hook that rejects it is
  handled by the orchestrator's `git branch -m` (SKILL `## Merge and handover` step 7); owner edits
  during a task mix with the agent's (the card says so; the drift base hides only edits before
  intake).
- Tests: harness `tools_agents::{in_place_bare_editing_child_is_allowed_and_cwd_new_is_refused,
  editor_lock_refuses_a_second_editor_fg_and_bg_but_not_a_reader, editor_lock_is_released_after_kill,
  editor_lock_advisory_file_drops_stale_rows_and_never_refuses,
  in_place_parent_file_write_is_refused_while_an_editor_runs,
  in_place_review_brief_carries_the_tree_base}`, `shell_guard::{in_place_child_commit_is_refused,
  in_place_parent_turn_end_does_not_blame_excused_child_paths}`,
  `merge::{in_place_merge_branch_marks_merged_and_merge_main_is_refused, in_place_drift_uses_base_tree}`;
  common `rule_hook_r7::{push_in_place_is_the_always_card_kind_for_every_top_level_push,
  push_in_place_off_keeps_the_worktree_push_rules}`; bot
  `orchestrator_phase::orchestrator_phase_in_place_*`,
  `backends::thread_settings_env_and_prompt_line_agree_with_the_stored_workspace`,
  `thread_settings::thread_settings_prompt_line_names_the_repo_branch_rule_on_main_only`, lib
  `multi_item::tests::an_in_place_turn_gets_one_editor_at_a_time_and_no_worktree`.

## Unattended approvals
- Owner gate 2026-12-03 ([design](designs/task-unattended-approvals.md), W1): `[orchestrator]
  bypass_approval_wait` (default on, `keys::ORCHESTRATOR_BYPASS_APPROVAL_WAIT`, read per Anvil
  turn, [config](config.md)) makes one owner turn that runs the orchestrator role use the
  harness unattended approval mode ([tool approval](harness.md#tool-approval)): no in-turn
  approval card appears and an ungranted action does not run (tool result `[NO_DECISION]`,
  `cause: unattended`, no strike). Shell kinds (`shell:*`) are outside it under `full_shell`:
  they run with no card ([shell guard](#shell-guard-and-restore), git open). The orchestrator finishes its independent work and names each
  essential action it did not run in its result; such an action is never reported as done.
- It grants nothing: design gates, `merge_main = "ask"`, role scopes, policy guards, the ask-tier
  list, timeouts and the merge policy stay as they are, and `merge_main` may still ask at
  handover. `bypass_approval_wait = false` restores today's approval cards.
- Owner-ordered ([design](designs/owner-ordered-approval.md)): with the bypass on, the bot sends
  `SAENGHARNESS_APPROVAL_ORDERED` = `common::rule_hook::ordered_kinds(owner prompt)` (push words =
  `shell:push_main_non_solo`, deploy = `shell:deploy`, reset/rebase = `shell:main_rewrite`; never
  `shell:force_push`; INFO `op=orchestrator.approval ordered=<list>`). A guarded action of such a
  kind posts its normal card and waits; the words grant nothing, every other ungranted action stays
  `NO_DECISION`. Under `full_shell` the `shell:*` kinds skip this: they run with no card.
- Exempt (owner 2026-12-03): `set_sub_agent_models` cards always post and ping the owner once per
  call; a timeout applies the proposal.
- Unchanged: direct Anvil, Claude, explicit `!browser` turns, child agents, pings and
  bot-generated turns keep their turn kind's mode, and a child never raises a card.
- Open work: TODO.md W1 (the switch and its tests); `assets/roles/orchestrator.md` and
  `assets/skills/role-orchestrator/SKILL.md` carry the Git form and the not-run rule.

## Phase
- O.M7c (2026-11-26, ROADMAP M7 §State machines; smoke S11.279). The bot owns an orchestrator
  thread's task phase (gates are bot-side); lives in
  `crates/bot/src/orchestrator/phase.rs`.
- ONE source: `<session dir>/orchestrator/turn.json` = `common::orchestrator_turn::Task {title,
  phase, design_doc, base_sha}` (`read` -> `None` for missing/corrupt, ERROR `orchestrator: turn
  file unreadable|corrupt`; `write` = temp + rename). Bot writes it, harness reads it:
  `harness::tools::notebook::TaskInfo` is that type and `notebook::load` sets `nb.task` from the
  file, so the digest `Task: <title> (phase <p>, design <doc>, base <sha>)` heads each
  orchestrator turn (`has_content` counts a set phase). Class `agent_state` (`orchestrator/**`):
  no file-tool write, no child read.
- `phase::Phase {Idle, Intake, Design, Implementing, Handover}` (`as_str`/`parse`, `""` = idle).
  Moves:
  - `on_owner_turn_in(dir, prompt, repo)` (`on_owner_turn` = no repo): `run_job`,
    orchestrator mode + `TurnKind::Owner`, before the turn: idle/absent -> `intake`, title = first
    non-blank line (120 chars); any other phase kept. D1 integration worktree: when `repo` (the
    thread's bound repo) is a git work tree on `main`/`master`, `git worktree add
    <root>/<branch> -b <branch> HEAD` (`<branch>` = local `YYYY-MM-DD-HHMMSS`, `<root>` =
    `common::worktree_gc::wt_root` of the repo's MAIN worktree = `<main parent>/<main dir name>-wt`,
    so a linked-worktree repo never nests `-wt/-wt`; `phase::root_of`) and `Task.work_dir` /
    `Task.work_branch` hold them (serde default "": old files read as before). Since 2026-11-28
    ([worktree lifecycle](designs/worktree-lifecycle.md)) this runs on every owner turn, not only
    on `idle`: an open task whose `work_dir` is empty or gone gets a fresh one, phase kept
    (`ensure_integration`, INFO `orchestrator: integration worktree ensured {dir, phase, old,
    work_dir}`). The orchestrator's
    harness turn runs with `--cwd` = `work_dir` (`harness_turn.rs`, `Mode::Orchestrator` only;
    gone dir = the repo); children's worktrees are made from it, so `check_child_cwd` passes.
    Repo on a work branch or not a git tree: no worktree. Failure: ERROR `orchestrator:
    integration worktree not created {repo, branch, dir, error, next}`, the task goes on in the
    repo (`merge_branch` stays refused on main). INFO `orchestrator: integration worktree created`.
    Then the repo's `.worktreeinclude` files are copied in (`common::worktree_include`, INFO
    `op=worktree.include copied=N`; failure ERROR `orchestrator: worktree includes not copied`,
    turn continues); each child worktree gets them from the parent's tree at `agent` spawn
    ([worktrees](worktrees.md#dev-in-a-worktree)). Test
    `orchestrator_phase::the_integration_worktree_gets_the_listed_gitignored_files`.
    Removal goes through `common::worktree_gc::try_remove` (into = the main checkout's branch:
    merged, clean incl. untracked, not referenced by another session's open task, open row or
    `agents/*/agent.json` `cwd` (unless that agent's Notebook row is `closed`; `live_refs`); `git
    worktree remove` + `git branch -d`, never forced; INFO `worktree: removed`, WARN `worktree:
    kept {dir, branch, reason, next}`, INFO `orchestrator: integration worktree checked {outcome}`).
    It runs at the handover (`on_turn_end`) and, since 2026-11-28, at every orchestrator turn end
    whose Notebook has no item (`drop_unused_integration`): `Removed` clears `work_dir` /
    `work_branch` in `turn.json` (phase kept), so a question-only turn leaves nothing and the next
    owner turn ensures a fresh one. An unreadable or corrupt Notebook keeps the tree (WARN
    `orchestrator: notebook unreadable|corrupt`). A branch with commits stays for the owner (or D3
    `merge_main`, W3). `[orchestrator] worktree_cleanup = false` keeps every tree (read at boot,
    `phase::set_cleanup`; restart to change). Thread gone (`Event::ThreadDelete`, or a catch-up
    read answering HTTP 404 code 10003 `Unknown Channel`): `phase::on_thread_gone` closes an open
    task once (idle = no-op): child rows via `try_remove` into the integration branch, then the
    integration tree into main, task files archived, phase `idle`; INFO `orchestrator: task
    closed, thread gone`, ERROR with `kept` when anything stayed. `phase::branch_notice` appends
    `Handover.leftovers` (`- kept: <dir> <branch>: <reason>`, `t!` heading). Tests
    `bot/orchestrator_phase::{a_question_only_turn_drops_the_integration_worktree_and_the_next_turn_ensures_one,
    a_linked_worktree_repo_gets_its_root_from_the_main_worktree,
    on_thread_gone_closes_the_task_and_names_what_it_kept}`,
    `bot/lifecycle::a_catch_up_404_unknown_channel_closes_the_orchestrator_task`. Tests `bot/orchestrator_phase::a_task_on_main_gets_...`,
    `a_task_on_a_work_branch_gets_no_worktree_...`; smoke S11.287.
  - `on_design_gate(dir, question)`: `run_job` after the gate marker step, when this
    orchestrator turn opened a gate of a design kind -> `design`, `design_doc` = path in
    `approve design <path>?`, `base_sha` cleared.
  - `answer_design_gate(dir, question, options, answer, repo)`: in `design` only (else `None`,
    INFO `... ignored, not in design`); `is_approve` -> `implementing`, `base_sha` = `head_sha`
    (repo HEAD); other answers stay `design`. INFO `orchestrator: design gate answered`.
  - `on_turn_end(dir)` (O.M7d): `run_job` after the design-gate step on every orchestrator turn;
    a `handover.json` ([merge and handover](#merge-and-handover)) -> `handover`, then
    `orchestrator_turn::archive` moves `handover.json`, `notebook.json`, `repos.json` and
    `turn.json` (phase `handover`) to `orchestrator/history/<utc>-<label>.json`, and a fresh
    `turn.json` reads `idle`; the next owner message opens a new task. INFO `orchestrator: task
    closed {title, items, drift, overrides, head}`; an archive failure: ERROR, file left.
  - Every write: INFO `orchestrator: phase changed {op, dir, from, to, design_doc, base_sha}`;
    failed write: ERROR `orchestrator: phase not stored` (next = phase unchanged on disk).
- Gate kind: `DESIGN_GATE_KIND` = `orchestrator_design` (`is_design_kind` takes only it; an old
  open `lead_design` gate row is left to expire unanswered). `phase::attach(gates, sessions)` (wired in
  `lifecycle/wiring.rs`): answer hook on `GateStore::resolve`
  (button `gate_card::press` and typed reply alike), skips a thread with no `turn.json` (a thread
  with no orchestrator task), repo = the thread's bound repo. The approve rule is `is_approve` /
  `design_doc_in` / `head_sha`.
- Skill: `assets/skills/role-orchestrator/SKILL.md` `## Design gate` teaches the phase line, the
  design doc sections, the exact gate line (`kind: orchestrator_design`, question `approve
  design docs/designs/<name>.md?`, options `approve` / `revise: <what>`), revise vs approve,
  trivial task = plan inline. `bot/orchestrator_phase::the_role_skill_gate_line_is_the_one_the_bot_reads`
  pairs that line with the parser.
- Tests: `common/orchestrator_turn::*` (round trip, atomic, unknown field, corrupt),
  `bot/orchestrator_phase::*` (4: names + kinds, owner/gate moves + title cap, gate answer flips
  through `GateStore` by typed revise + button approve, strike
  card and no-task thread untouched, skill line), `bot/jobs::an_orchestrator_turn_records_the_task_phase_in_the_turn_file`,
  `harness/notebook::the_notebook_task_comes_from_the_bots_turn_file`. 8 mutations (no owner
  move, no gate move, mode ignored, no base, idle check dropped, load ignores
  the file, `has_content` ignores the phase) each turned their test red.
- 7d: `bot/orchestrator_phase::a_handover_closes_the_task_and_the_next_message_opens_a_new_one`.

## Merge and handover
- O.M7d (2026-11-27, ROADMAP M7 §Multi-agent safeguards `Integration`, §State machines
  `handover`; smoke S11.280). Guard `merge` (`policy::GUARD_MERGE`, orchestrator only); its rule
  is the last `## Boundaries` bullet of `assets/roles/orchestrator.md`, the method
  `role-orchestrator` `## Merge and handover`.
- Tools (`crates/harness/src/tools/merge.rs`, orchestrator row only):
  - `merge_branch {agent}`: `notebook::merge_check` = the agent's Notebook row has a branch,
    every item it owns (cancelled/rejected aside) is `accepted` or `merged`, one `accepted`.
    Target = the turn's tree, or the `add_repo` checkout when the child's worktree belongs to it
    (`extra_repo_of`). Target branch (cpp item 28, W3): own tree must be on `task.work_branch`, or,
    when that is empty, on the notebook's `into_branch` (recorded by the task's first `notebook
    plan` from the cwd's branch when not main/master); an extra checkout must be on the branch
    `add_repo` recorded; else refused `merge:target` naming both. Neither recorded (legacy) = WARN
    `merge target_unchecked`, merges. A child branch renamed after spawn: the live branch is
    merged, the row's branch updated (INFO `merge_branch renamed`). Refused: detached HEAD, `main`/`master` (`worktree::PROTECTED_BRANCHES`),
    the child's own branch, a gone worktree, uncommitted child changes, tracked changes in the
    target. Then `git merge --no-ff --no-edit -m "Merge <branch> (<items>)"`; result `{merged,
    branch, into, head, items, files}`, items -> `merged` (`notebook::on_merge`, event `merge`).
    Conflict: `git merge --abort`, items -> `conflict`, result names the files and the revision
    fix. Refusal text `[BLOCKED] merge_branch: <why> Nothing was merged. [guard: merge]`; WARN
    `orchestrator: merge refused|merge {outcome}`, INFO `orchestrator: merge`.
    Since 2026-11-28 ([worktree lifecycle](designs/worktree-lifecycle.md)): refused before any git
    call while another running agent of this process (`background::global().running_agents()`)
    works inside the target tree (its `agent.json` `cwd`, else the parent's cwd; `merge::running_in`):
    `merge_branch refused: <names> still run in <tree>; wait for them with task_output, then
    merge.` A merge under a running child made that child's turn-end tree diff blame and
    quarantine it, and the restore wrote pre-merge content back into the integration tree. After a
    merge, `notebook::cleanup_agent` runs `common::worktree_gc::try_remove` on the child's worktree
    (into = the target tree's branch name; `live` = other sessions' open refs + this session's open
    rows except the merged agent; a `working` row = `kept: running`; another running agent of this
    process working inside the child's tree = `kept: running in <names>`, the same
    `merge::running_in` check, the agent itself excluded, drift fix D-WL). `Removed` closes the
    agent row and clears its `cwd`. The result gains `cleanup: removed | kept: <reason>`.
  - `notebook close {agent}` runs the same cleanup (result `cleanup`). An unmerged branch is kept
    as `kept: unmerged into <branch>`. The handover runs it per row, and its orphan sweep adds
    each running agent's tree root to `live` (`merge::running_cwds`) and names such a kept tree
    `running in <names>` in `leftovers`.
  - `agent {cwd: "new"}` (P4): the harness makes the child's worktree and branch itself, as
    `wt_root(main)/<YYYY-MM-DD-HHMMSS>` from the caller's HEAD, then copies the includes. Refusal
    hints say `cwd: "new"`.
  - `add_repo {path}`: one extra checkout per task (absolute root, a git repo, not the thread's
    own) -> `orchestrator/repos.json` `{extra, branch}` (`branch` = the checkout's branch at
    registration; re-calling `add_repo` on the same root updates it; `merge_main {repo}` refuses
    when the current branch differs); `agent {cwd}` judges a worktree of it against that checkout
    (`agents.rs`: `extra_repo_of` -> `check_child_cwd` parent); an unregistered one is refused with
    `call add_repo {path: <its root>} first` for a caller that offers `add_repo`. Archived at
    handover.
  - `merge_main` cleanup runs `worktree_include::unlink_links` before `git worktree remove`; a
    failed unlink keeps the worktree and the branch (W7).
- Turn-end excusal: `shell_guard::excuse(dir, paths)` records the paths `merge_branch` brought
  into the turn's own tree; `turn_end` drops them from the layer-4 cross-check (spent per turn,
  keyed by toplevel). Without it the orchestrator's merge of `src/**` was restored as a source
  edit. ponytail: a later shell edit of a merged path in the same turn is excused too (layer 4
  per command still judges it).
- Drift review: a `kind: "drift"` reviewer brief (`notebook::drift_brief`, in `check_brief` for
  an orchestrator parent) gets `persona` `codebase_details` (`DRIFT_PERSONA`) unless it names
  one, and context lines `Design doc (approved): <doc>` + `` Diff to review: `git diff
  <base_sha>..HEAD` ``, then (base_sha set) `` Start with `git diff --stat <base>..HEAD` ``
  (touched files; read the design doc first) and a line to run the unit tests of the touched
  packages (`cargo test -p <pkg> <filter>`) plus the design doc's Verification commands;
  `on_brief` marks the item `drift`.
- `notebook {action: "handover", override_reason?}`: refused `handover refused: ... [guard:
  merge]` while an owned item is not `merged`/closed or an unowned one is still working; after
  an approved design (`task.base_sha` set) it needs a drift item whose `last_review` is a pass
  with >= 1 verified evidence, or `override_reason` (`drift: "override: <why>"`); no approved design
  (empty `base_sha`) = `not needed`, in place too (owner 2026-12-10). Writes `orchestrator/handover.json` = `common::orchestrator_turn::Handover {ts,
  title, design_doc, base_sha, head, items: ["<id> <status>"], drift, overrides, branch, main,
  leftovers}`; event `handover`. The bot closes the task after the turn ([phase](#phase) `on_turn_end`).
  Before writing, the handover cleans every agent row with a worktree (`cleanup_agent`; a row
  whose dir is gone is skipped). It then runs `worktree_gc::sweep_orphans` on `wt_root(main)` into
  the main checkout's branch, with an age floor of 900 s (`ORPHAN_MIN_AGE`): another thread may have
  just made a child's worktree and not yet recorded its row. `leftovers` = `<dir> <branch>:
  <reason>` per kept candidate, the integration tree excluded. The result JSON and the bot's close
  notice list them. Env `SAENGHARNESS_WORKTREE_CLEANUP` (`[orchestrator] worktree_cleanup`, `1`/`0`)
  off keeps all (`kept: cleanup off`). Tests
  `harness/merge::{an_accepted_items_branch_merges_and_the_item_reads_merged,
  a_child_dirty_after_the_merge_is_merged_and_kept,
  merge_branch_is_refused_while_another_child_runs_in_the_target_tree}`,
  `harness/notebook::{close_removes_a_merged_childs_worktree_and_keeps_an_unmerged_one,
  handover_sweeps_rows_and_old_orphans_and_records_leftovers}`, `common/worktree_gc` (6).
- D4 `handed_to_owner` (W1 2026-11-27): when the task has an integration branch
  (`Task.work_branch`), `notebook::main_outcome` makes the handover `main = "owner"` and flips
  every `merged` non-drift item to the new status `handed_to_owner` (lease-free, no verdict, not in
  the digest); no branch = `main "-"`, items stay `merged`. `Handover.branch` = the integration
  branch, `main` = `merged | merged_unpushed | owner | failed | -` (`failed` = step-3 merge failed, read from `orchestrator/merge_failed.json {branch, head, tail}`; items `handed_to_owner`; `branch_notice` tells the owner to merge by hand; a later successful `merge_main` writes `merge_done.json`, which wins; `merged`/`merged_unpushed` are set by `merge_main` via `merge_done.json` `pushed`; `merged_unpushed` = merged into local main, push failed, the owner pushes by hand: `phase::branch_notice` says so).
  The rule stays: an `accepted` (unmerged) item blocks the handover until merged or closed. The
  bot's close notice (`run_job`, after `on_turn_end`) appends the branch name when `branch` is
  set and `main != merged`. Config: `[orchestrator] merge_main` (`ask|auto|never`, other = `ask`
  + WARN once; env `SAENGHARNESS_ORCH_MERGE_MAIN`). See [config](config.md#keys-configkeys). Test
  `harness/notebook::handover_hands_merged_items_to_the_owner_and_names_the_branch`.
- D3 `merge_main {}` (W3 2026-11-27, `harness/tools/merge.rs` `merge_main`/`MergeMain`, orchestrator
  row only; design [orchestrator-merge-main](designs/orchestrator-merge-main.md)). Mode = env
  `SAENGHARNESS_ORCH_MERGE_MAIN` (unset/unreadable = `ask`), set by `bot::harness::orchestrator_env`. No merge command or worktree root config (removed 2026-11-27, [design](designs/orchestrator-no-merge-config.md)). Refused
  `[BLOCKED] merge_main: <why> [guard: merge]` + WARN `orchestrator: merge_main refused` when: the task has no
  `work_dir`/`work_branch`; an item is not merged/closed (`notebook::handover_blocker`); no passed drift review
  with `base_sha` set (`drift_verdict`, no override); the integration tree has changes; the main checkout
  (first entry of `git worktree list`) is not on `main`/`master` or has tracked changes; mode `never`.
  Step 1 `git merge --no-ff --no-edit <main>` in the integration tree; a conflict is aborted, WARN
  `orchestrator: merge_main catch-up failed`, the refusal names the files (brief a coder to run
  `git merge <main>` on its own branch, merge it, call again). Step 2 `ask`
  ([orchestrator-merge-card-no-timeout](designs/orchestrator-merge-card-no-timeout.md)): never waits in-turn. Writes
  `orchestrator/merge_request.json {branch, head, asked_at}` (head = after the catch-up, `asked_at` unix ms; INFO
  `orchestrator: merge_main asks`) and returns `merge_main: <branch> is ready (<head 8>); ... End your turn now ...`
  (no `SAENGHARNESS_GATE`; a stray `tool:merge_main` key is dropped with a WARN). The bot opens the gate card
  (kind `orchestrator_merge`, options `merge` / `keep branch`) from the request file; `phase::answer_merge_gate`
  stores `<branch>@<head>` in bot memory for `merge`; `keep branch` writes `merge_declined.json` and deletes the
  request. `bot::harness::orchestrator_env` passes the approval to each turn as env
  `SAENGHARNESS_ORCH_MERGE_APPROVED` (`MERGE_APPROVED_ENV`). Turn start (`run.rs`, orchestrator role only, before the
  Notebook digest is added): `merge::approved_merge(ctx)` with the env set and a request present: env ==
  `<branch>@<head>` of the request AND `git rev-parse HEAD` in `task.work_dir` (read before any git write) == `head` =
  `prepare` (catch-up; a moved main is fine) then `land`; the prompt gets `<system>[merge_main ran on the owner's
  approval] approved by owner, asked <ISO>, waited <s>s, branch <b>, approved head <head>` + the land JSON or the
  failure / catch-up-conflict text `</system>`. Mismatch (commit on the branch since the ask, other branch): no git
  write, block `[merge_main not run] the approval was for <env>, the branch is now at <x>: call merge_main again (a
  new card)`, WARN `orchestrator: merge approval stale`. Env set but no request: no block, WARN `orchestrator: merge
  approval without a request`. The request is deleted after every outcome (ERROR `orchestrator: merge request not
  deleted` when that fails); INFO `orchestrator: merge_main on approval {branch, head, tip, outcome}`. `notebook
  handover` is refused while the request exists (`[BLOCKED] handover: the owner has not answered the merge card yet;
  end your turn [guard: merge]`); after `keep branch` it reads `main = owner`. `approved_merge` checks `merge_declined.json` first (before the env): present = `<system>[merge_main declined] the owner chose keep branch for <branch>@<head 8> at <ISO>: main is untouched; hand over and name the branch for the owner.</system>`, no merge even with a matching env, the file deleted so the block shows once. `MERGE_FILES` (archived at task close) = `merge_request.json`, `merge_done.json`, `merge_failed.json`, `merge_declined.json`. The role/skill text tells the LLM to restate a `[merge_main ran on the owner's approval]` / `[merge_main not run]` / `[merge_main declined]` block to the owner first (approver, time, waited, each step's result), then `notebook handover`. Never a session file for the approval:
  the orchestrator could forge one through `run_terminal_command` (stdin scripts are not judged); the harness reads
  only its own process env, which a shell child cannot change. Cleared at turn end by the bot once no request remains; a
  bot restart loses it (the LLM is told to call `merge_main` again). Tests: `crates/harness/tests/merge.rs`
  (`merge_main_ask_*`, `approved_merge_*`, `the_first_user_message_of_the_turn_carries_the_merge_block`),
  `tests/notebook.rs` `handover_is_refused_while_a_merge_request_is_pending`, `tests/approval.rs`
  `a_tool_merge_main_key_is_dropped_with_a_warn`. `auto`: no question. Step 3 (fixed, argv git calls with env scrub, 60 s / push 120 s, in the main checkout): `git merge --no-ff --no-edit
  <branch>`; the branch HEAD must be an ancestor of main, else failed. Failure: ERROR `orchestrator: merge_main failed`
  (last 20 lines), `git merge --abort` when `MERGE_HEAD` exists, the result tells the orchestrator to hand over; `merge_failed.json` is written (write error: ERROR `orchestrator: merge_main failure not recorded`, result unchanged). Then
  `git push <remote> <main>` only when main has an upstream (`pushed` = `yes` | `no upstream`); a push failure never
  resets main: ERROR `orchestrator: merge_main push failed`, result `merged_unpushed`, `pushed = failed` in
  `merge_done.json`, handover `main = merged_unpushed`. Post-push main check (MM.7, [design](designs/main-move-adoption.md)
  D3, `merge.rs::check_main` -> `MainCheck {check, fix, push_error}`), whatever the push returned: `refs/heads/<main>`
  = main_head: `main_check = ok`. An ancestor of main_head and the main checkout's index = main_head's tree
  (`diff-index --cached --quiet`): CAS `update-ref refs/heads/<main> <main_head> <found>`, then a second plain push
  only when the first one succeeded; WARN `orchestrator: merge_main main moved back`; `main_check = restored` (a
  failed second push = `main_push_error`, `next` says compare `<remote>/<main>` with main_head and push by hand).
  Else (rev-parse failed, not an ancestor, index mismatch, CAS failed): ERROR `orchestrator: merge_main main moved`,
  `main_check = moved`, `next` names the owner's `git update-ref` command; never forced. `main_check` and
  `main_push_error` are in the result, `merge_done.json` and the INFO log. Tests `merge_main_puts_a_main_moved_back_after_the_push_forward_again`,
  `merge_main_reports_a_main_moved_elsewhere_and_does_not_force_it`, `merge_main_restores_main_when_only_the_second_push_fails`
  (a `pre-push` hook moves main once). Cleanup always: `git worktree remove <work_dir>`, `git branch
  -d <branch>`, `git push <remote> --delete <branch>` only when `refs/remotes/<remote>/<branch>` exists (failures
  collected in `cleanup`, WARN, never fail the merge). Success: INFO
  `orchestrator: merge_main` (branch, head, main_head, pushed, outcome=merged|merged_unpushed), `orchestrator/merge_done.json`,
  `turn.json` `work_dir`/`work_branch` cleared; `notebook::main_outcome` reads `merge_done`, so the handover is
  `main = merged` and items `merged_main` (lease-free, not in the digest). `merge_*.json` are archived with the
  task files (`phase::on_turn_end`). `merge_branch`'s conflict text says to run `git merge <into>` in the
  coder's worktree (R7 allows it with W2). `phase::on_owner_turn_in` removes a just-made worktree and branch
  when the task file cannot be stored; `phase::branch_notice` is the close notice text. Tests
  `harness/merge::merge_main_*`, `bot/orchestrator_phase::the_merge_gate_answer_...`, smoke S11.289.
  ponytail: a failed `merge_main` (step 1 or ancestor check) still hands over as `main = owner`, never `failed`.
- Tests: `harness/merge::*` (9: merge commit + `merged`, gate refusals for 5 statuses + unknown
  agent + dirty child/target + detached + main, conflict aborted, turn-end excusal (mutation:
  drop the `retain` -> red here and in S11.280), drift persona/context, handover gates, no-design
  + override, `add_repo` refusals + registration + guard, extra checkout merge),
  `common/orchestrator_turn::the_handover_record_round_trips_and_is_archived_once`,
  `common/policy::the_guard_registry_and_its_tags` (merge row), `harness/roles` pairing.
- Real model (owner gate A 2026-11-27: GLM-5.3-Flash every role, at most 3 runs, $1 total): smoke
  S11.281 `tests/smoke_orchestrator_merge_live.rs`. The harness talks to a loopback proxy that adds
  the `.dev` z.ai key, bills each call's `usage` at the embedded `glm-5.3-flash` rate and answers
  HTTP 402 past `CAP_USD` = $0.33 a run; the bot side runs as `jobs.rs` does (phase hooks, gate
  markers, resume turn after a violation). Artifacts: `.dev/smoke-orchestrator-live/` (turn
  stdout/stderr, `summary.json`); a failed run keeps its temp repo (`op=smoke.keep`).
  - Hard asserts: 2 design gates (`design` after revise), `implementing` + `base_sha`, a `merged`
    item, coder + reviewer rows, events spawn/brief/report/verdict/merge/handover, at least one
    parsed report, a merge commit in `base..HEAD`, `main` untouched, rustc-built `math::add(2, 3)`
    / `(200, 100)` = `Some(5)` / `None` (the revise asked for `checked_add`), task `idle`.
  - Recorded only (model variance): revision loop, violations, turns, calls, tokens, USD.
  - Runs 2026-11-27 (total $0.148): run 1 PASS 4 turns, 60 calls, $0.052, 520 s; run 2 PASS 3
    turns, 47 calls, $0.041, 444 s (both before the report fix: accepted on override); run 3 (fix
    in) PASS 3 turns, 52 calls, $0.055, 595 s: reviewer-1 `R1 pass, mismatches 0`, plain accept,
    `merge_branch` coder-2, drift `pass`, handover with no override. coder-1 struck out (2 strikes:
    `cargo` wrote `Cargo.lock`, then a write after the scope moved) and the orchestrator briefed a
    fresh coder-2 (the rule: a new agent at the child strike limit).
  - Found by run 1-2, fixed: every report a real model wrote attested `no report` (one-id lists
    as a string, `notes` as a list, `lines: 23`, `evidence: "E2,E3"`); `ChildReport` now takes
    those shapes and cuts `E2: <text>` to `E2` (`brief::parse_report`,
    `harness/brief::a_report_in_the_shapes_a_real_model_writes_parses_and_cites_its_ids`). The
    orchestrator then accepted on `override_reason` each time, so the gate held but the report
    check was blind.
  - Seen, not fixed (GLM-5.3-Flash behaviour, the guards held): the orchestrator ran `cargo test`
    in its own tree (wrote `Cargo.lock`, class build: strike 1, restored, resumed); a coder
    committed nothing until `merge_branch` refused the uncommitted tree; runs 1-2 handed over
    with the drift item `in_review` (drift = the override text); briefs refused for free-text
    `report.required` (`"files changed"`), a `defects` key at the brief's top level, a persona
    name outside the list; run 2's final answer was Chinese (top-level answer, not checked by the
    language guard, D12). No review fail happened in 3 runs, so the revision loop of steps 9-12
    stays proven by S11.280 only.
- Owner gate 2026-11-27 (answer A): default on everywhere, no
  per-config pin; the owner's `config.toml`, `.dev/config.toml` and installed copy had no
  `[orchestrator]` table, so the next install/boot repair adds `enabled = true`
  (`common/config_repair::adds_missing_keys_and_sections_without_touching_user_values`); only a
  file repaired between 7b and 7d keeps `enabled = false` ([mode](#mode)).

## Extra checkouts
`add_repo` (`crates/harness/src/tools/merge.rs` `AddRepo`; design [unattended-run](designs/unattended-run.md) D4):
- Storage: `orchestrator/repos.json` `{"extra": [<root>...], "branch": {<root>: <branch>}, "landed": {<root>: {branch, head, outcome}}}`;
  a legacy `{"extra": "<path>"}` reads as a list of one (`listed`). Readers: `extra_repos`, `extra_repo_of`.
- Cap: `[orchestrator] extra_repos_max` (default 3, env `SAENGHARNESS_ORCH_EXTRA_REPOS_MAX`, set by the bot). Refusals:
  `already registered: <root>.` (same repo, another work tree included) and `at most <n> extra checkouts per task`.
- `merge_main {repo}` (`repo` = a registered root, optional) lands that checkout's current non-protected branch,
  which must equal the `branch` `add_repo` recorded, else refused `merge:target`; no `repo` = the task's own branch.
  Solo repo (`common::rule_hook::push_not_solo_reasons(work, owner_emails)` empty, owner emails count as one author; a repo with no remote ignores the missing origin): merge + push main;
  an extra checkout is never removed. Non-solo: main is never merged or pushed; `git push -u origin <branch>`, outcome
  `branch_pushed`, result `{branch_pushed: true, ...}`; the handover shows `main = branch_pushed` + `pr = "open a PR: <branch>"`
  for the task's repo, and `repos` lists each extra root `landed (<b>)`, `branch_pushed: open a PR: <b>`, `failed (<b>)` or `left`.
  Log INFO `op=merge_main repo=<path> outcome=landed|branch_pushed`; ERROR `orchestrator: merge_main branch push failed`
  (repo, branch, head, tail). Test: `cargo test -p harness --test all merge::`.

## EGM personas
- The Elephant-Goldfish Model personas (google/elephant-goldfish-model, Apache 2.0; `assets/egm/NOTICE`) are copied verbatim
  to `assets/egm/agents/<stem>.md`: `bootstrap_orchestrator`, `codebase_details`, `comprehension`, `design_critic`,
  `implementation_readiness`, `inventive_catalyst`, `structural`, `style`, `synthesizer`, `zoom_out`. Only `agents/*.md` are
  used, not the EGM skills.
- The harness embeds them (`crates/harness/src/brief.rs` `PERSONAS`, `PERSONA_FILES`, `persona(name)`); `brief.persona` takes one of
  the stems on a reviewer only ([brief and report](#brief-and-report)). A `drift` brief gets `codebase_details`
  (`notebook::DRIFT_PERSONA`).
- Refresh: env `XTASK_EGM_DIR` = a local clone of the upstream repo (AGENTS.md Boundaries); bump the SHA in `assets/egm/NOTICE` in
  the same change.

## Main-only repos
Owner 2026-12-02 (option A, patch-land; [design](designs/main-only-repos.md)). For a repo whose git
hook accepts commits only on `main`/`master`: no commit is made on any work branch; the whole task
lands as ONE commit on main at `merge_main`, with the repo's hooks on. Unmarked repos keep the
branch flow of [Merge and handover](#merge-and-handover) unchanged.
- Config: `[orchestrator] main_only_repos = []` (`config.example.toml`,
  `keys::ORCHESTRATOR_MAIN_ONLY_REPOS`). Matcher `common::repo_identity::main_only_entry(repo,
  entries, git)`: first entry equal to the repo's canonical root (case-blind on Windows), else a
  case-blind substring of `git remote get-url origin`; empty entries never match; origin is read at
  most once. Bot resolver `bot::orchestrator::phase::main_only(repo, settings)` (INFO
  `op=orchestrator.main_only`).
- Env (`bot::harness::orchestrator_env`): `SAENGHARNESS_ORCH_MAIN_ONLY` `1`/`0` (the thread's repo
  matched; `ORCH_MAIN_ONLY_ENV` = `harness::tools::merge::MAIN_ONLY_ENV`), and
  `SAENGHARNESS_ORCH_MAIN_ONLY_REPOS` (raw entries, newline-joined; `MAIN_ONLY_REPOS_ENV`, read only by
  `add_repo`). Harness reader `merge::main_only()` (`== "1"` after trim); every caller reads it
  through `shell_guard::main_only()`, whose thread-local seam `main_only_for_test(Some(..))` overrides
  the env in tests.
- Snapshot: `common::process::snapshot_tree(dir) -> Result<String, String>`
  (`process/capture.rs`): `git add -A` + `git write-tree` into a temp `GIT_INDEX_FILE`
  `saengharness-snapshot-<pid>-<seq>.index` inside the repo's own git dir (`rev-parse
  --absolute-git-dir`), env scrubbed, temp file removed also on error. No commit, ref or hook; the
  worktree index is untouched; gitignored files excluded. ERROR `op=git.snapshot_tree` on failure.
- Seed (`agent {cwd: "new"}`, `agents.rs` -> `worktree::seed_pending(agent, caller, child)`): after
  `new_worktree`, `git diff --binary --no-renames <caller HEAD tree> <caller snapshot>` is written to a temp
  patch and `git apply --whitespace=nowarn` runs in the child, so a later item sees earlier merged
  items. Returns the caller snapshot = the child's `base_tree` (Notebook `AgentRow::base_tree`,
  `notebook::set_base_tree`). Nothing pending: no apply (INFO `agent: main-only seed empty`). Seed
  failure: `worktree::discard` removes the dir and its branch, ERROR `agent: main-only seed failed`,
  refusal `Refused: seeding the worktree of `<name>` from this tree's pending changes failed
  (main-only repo): <error>. The worktree was removed; nothing started.`
- Brief (`agents.rs` `main_only_line`, appended after `brief::render`): coder gets `This repo is
  main-only: never commit or stash; leave every change uncommitted in your worktree; your report lists
  the changed paths.`; reviewer gets `base tree: <base>; the coder leaves changes uncommitted; diff
  with git diff <base>` (`notebook::base_tree_of_cwd`, the row whose `cwd` is the reviewed tree);
  other roles nothing. Attestation base = the row's `base_tree`; `brief::diff_facts` diffs that tree
  against a `snapshot_tree` of the worktree.
- No-commit rule (`shell_guard.rs` `main_only_hit`, layer 3, children only: `!role.top_level()`):
  any command segment running `git commit`, `git stash` or `git commit-tree` is refused, kind
  `shell:main_only_commit` (`guidebook::GUARD_ROUTES`, route actor `merge_main`), reason `the <role>
  role never commits or stashes in a main-only repo; ...`. Fail closed: a git subcommand the
  classifier cannot read (`git $(echo commit)`) is refused under the same kind. Strike ladder as
  every other kind. The orchestrator itself keeps its shell rules.
- `merge_branch {agent}` (`merge.rs` `main_only_merge`): skips the clean-tree checks
  (`merge:child_uncommitted`, dirty target). Base = row `base_tree`, else the child's `HEAD^{tree}`,
  else refused `merge:target`. `child_tree == base` = refused `merge:empty` (`<agent> left no change
  against its base tree <sha8> in <worktree> (merge:empty); send it a revision ...`, route to the
  coder; its one WARN `orchestrator: merge refused` also carries `mode: "patch"`, `base_tree` and
  `child_tree` (`merge_refused_with`)). Else `pre = snapshot_tree(target)`, `git diff --binary --no-renames --output=<temp> <base>
  <child_tree>` (every main-only patch and path list uses `--no-renames`; the ask-card `--shortstat` does not: a rename is a delete
  plus an add, both paths unstaged, excused and restored)
  (`saengharness-merge-<pid>-<seq>.patch` in the temp dir), `git apply --3way --whitespace=nowarn
  <patch>` in the target, 120 s, env scrubbed. Success: `git reset -q -- <patch paths>` (only those;
  an earlier staged path stays staged), `shell_guard::excuse` the changed paths, items `merged`,
  `cleanup_agent` (resets the landed child worktree `reset --hard HEAD` + `clean -qfd` first,
  `notebook::clear_scratch`, only when every item it owns is merged), result `{merged, mode: "patch",
  branch, into, files, items, tree, cleanup}`, INFO `orchestrator: merge` `mode=patch`.
- Conflict or failed apply: exact restore `restore_tree(target, pre, touched)` (temp index
  `saengharness-restore-<pid>-<seq>.index` in the git dir, `git read-tree <pre>` + `git checkout-index -a
  -f`, then a touched path absent from `pre` is deleted), then `git reset -q -- <patch paths>` (only
  those; a path staged before the merge keeps its entry). Row
  `base_tree` set to `pre`, items `conflict`, ERROR `orchestrator: merge` with base/child/pre trees,
  files and git error. Result: `... the integration tree was restored and nothing changed ...
  revision: in your worktree run `git diff --binary <base> <pre> | git apply --3way`, resolve <files>,
  leave every change uncommitted; then re-review and merge again.` A failed restore = refused
  `merge:target`, `the integration tree needs the owner`.
- `merge_main` (`prepare` + `land_patch`): readiness as the branch flow minus the clean integration
  tree; `land_trees(work)` (snapshot vs `HEAD^{tree}`) equal = refused `merge:target` `nothing to land:
  ... main would get an empty commit.` before the mode switch, so `ask` writes no card. No catch-up
  merge (the integration branch has no commits). Non-solo repos still go to the main checkout (no
  branch push). `ask`: request gains `main_only: true` + `diffstat` (`git diff --shortstat <HEAD tree>
  <snapshot>`); the bot card (`phase.rs`) reads `merge <branch> (<short>) as one commit on main
  (main-only repo)? <diffstat>` (Thai variant via `t!`).
- Land (`land_patch`): `pre = snapshot_tree(main checkout)`; patch `<HEAD tree> <snapshot>` via
  temp file; `git apply --3way` in the main checkout. Failure: restore main to `pre` + `git reset -q
  -- <patch paths>` (only those); conflicts (`--diff-filter=U`) = refused `merge:conflict` `conflict on <files>: ... Brief a
  coder (a new item, its worktree cut from current `<main>`) to run `git diff --binary <base> <tree>
  | git apply --3way`, resolve <files>, leave every change uncommitted; merge it with merge_branch,
  then call merge_main again.`; no conflict list = `merge:target`. Then the touched paths are reset
  to `HEAD` (`--3way` may already have staged a deletion), `git add -- <touched>` and
  `git commit -m <task title>` (branch name when the title is empty), 120 s, hooks on (no
  `--no-verify`, no `-c`). Hook rejection: restore main to `pre`, refused `merge:hook_rejected`
  (route actor coder) quoting the last output; the change stays uncommitted in the integration tree.
- Push: solo repo (`push_not_solo_reasons` empty) with an upstream for main = `git push <remote>
  <main>` (`pushed = yes`; no upstream = `no upstream`; failure = `merged_unpushed`, `pushed =
  failed`). Non-solo = no push, `pushed = owner`, `next` = `main committed locally, owner pushes
  (non-solo repo: <reasons>); call notebook handover now`. Cleanup (own repo only): integration tree
  restored to its HEAD tree, `unlink_links`, `git worktree remove`, `git branch -d`. `merge_done.json`
  gains `mode: "patch"` and `tree`; handover reads it as for the branch flow.
- `add_repo` of a checkout an entry matches: refused `add_repo: <root> is main-only; not supported
  for an extra checkout in v1 (entry `<entry>`) [guard: merge]`.
- Hint for an unmarked repo (`efficiency.rs` `main_only_hint`, joined after the retry note by
  `LoopGuard::after`): a failed `run_terminal_command` (non-zero `exitCode`) whose command runs `git
  ... commit`, in a repo not main-only, whose output (`stdout`/`stderr`/`errorMessage`, decoded; never
  the echoed `command`) holds the word `main`/`master` plus one of
  `hook|branch|protected|allowed|only` (case-blind; `src/main.rs`, `mainline` do not count) gets
  `this repo's hook may accept commits only on main/master; the owner can add it to [orchestrator]
  main_only_repos (docs/orchestrator.md#main-only-repos). A child reports it as blocked.` INFO
  `op=efficiency.main_only_hint`. Heuristic, never changes the flow.
- Limits: one squash commit per task (per-item history lost); `add_repo` extra checkouts refused;
  a `git gc` between snapshot and apply could prune unreferenced trees (2-week default grace).
- Tests: `harness/merge::{add_repo_refuses_a_main_only_checkout,
  main_only_applies_a_childs_uncommitted_diff_and_keeps_it_unstaged,
  main_only_merges_two_children_in_sequence_from_a_seeded_base,
  a_conflicting_main_only_patch_restores_the_integration_tree_exactly,
  a_conflicting_main_only_patch_keeps_an_earlier_staged_path_staged,
  an_empty_main_only_child_is_refused_as_merge_empty,
  main_only_unstages_only_the_patch_paths_and_keeps_an_earlier_staged_one,
  a_binary_file_applies_in_main_only_mode,
  a_later_turn_does_not_restore_the_paths_a_main_only_merge_brought_in,
  main_only_merge_main_lands_one_commit_on_main_with_the_hook_running,
  main_only_merge_main_three_way_merges_a_patch_when_main_moved,
  a_main_only_conflict_restores_the_main_checkout_exactly,
  a_main_only_hook_rejection_leaves_main_clean_and_quotes_the_hook,
  main_only_merge_main_pushes_main_in_a_solo_repo_only,
  merge_main_in_a_main_only_repo_with_nothing_to_land_is_refused,
  merge_main_ask_in_a_main_only_repo_with_nothing_to_land_writes_no_card,
  main_only_merge_main_ask_records_the_diffstat_of_the_patch}`,
  `harness/tools_agents::{a_main_only_spawn_seeds_the_worktree_and_records_the_base_tree,
  a_failed_main_only_seed_refuses_the_spawn_and_removes_its_worktree_and_branch}`,
  `harness/shell_guard::a_child_commit_or_stash_is_refused_in_a_main_only_repo`,
  `harness/brief_wiring::a_main_only_brief_diffs_from_the_seeded_base_tree`, `harness/efficiency`
  (5 `*main_only_hint*` / `*src_main_rs*` / `the_retry_note_and_the_main_only_hint_join_in_one_note`),
  `common/process_git` (11 `*snapshot*`), `common/repo_identity::main_only_entries_match_a_root_path_or_an_origin_substring`,
  `common/config_getters::the_main_only_repos_key_defaults_empty`,
  `bot/orchestrator_phase::{main_only_resolves_a_root_path_or_an_origin_substring,
  the_turn_env_carries_the_main_only_flag_and_entries,
  a_main_only_merge_card_names_one_commit_on_main_and_its_diffstat}`. Run: `cargo test -p harness
  --test all merge`, `... tools_agents`, `... shell_guard`, `... brief_wiring`, `... efficiency`;
  `cargo test -p common --test all process_git`; `cargo test -p bot --test all orchestrator_phase`.

## Brief and report
- Review brief cwd: an orchestrator `agent` call with `read_only` and a brief `kind` `review` or
  `re_review` runs in the worktree of the coder that owns `brief.work_item` (Notebook item
  `owner_agent`, else the coder record of that item with the highest `seq`; its `agent.json`
  `cwd`): `agents::review_cwd` -> `notebook::review_brief` sets the child's cwd when none is
  given and adds `Run every command with cwd = <wt>` and ``Diff to review: `git diff <base>..HEAD` ``
  (`<base>` = `git merge-base <parent HEAD> HEAD` run in the coder worktree, i.e. the item's first
  base; fallback and main-only repos: the coder's `BriefRecord.base`; INFO `op=brief
  base_source=merge_base|record`) to the brief context, skipping lines already present. A `cwd` that is not that
  worktree is refused naming the right path (WARN `op=brief reason=review_cwd_mismatch`). No owner
  coder with a cwd: brief unchanged, INFO `op=brief outcome=review_no_owner`. Drift briefs are separate
  (`notebook::drift_brief`).
- Result digest (triage item 21, [design](designs/orchestrator-result-digest.md)): for an
  orchestrator parent, a role child's `task_output` / foreground `agent` result with a parseable
  `SAENGHARNESS_REPORT` line is `brief::result_digest` (status, acceptance, defects, `Blocked:`
  lines, notes, first prose paragraph; ~1.5K chars) and the full text is written once to
  `<session>/agents/<name>/result-R<seq>.md` (`brief::store_result`, never overwritten; on a write
  error WARN `op=orchestrator.result_digest` and the full text is returned). The attestation
  keeps mismatch lines capped at 10 + `(+n more)` and one-line evidence entries
  (`E4 exit 0 '<first command line, 100>' +<n> lines: <last output line>`). The orchestrator
  copy of the block (`Attestation::render_short`, built in `brief::child_end_both`, stored in
  `Task.attestation_short`) is shorter: no `symbols (codegraph)` part and evidence entries
  `E4 exit 0: <last line, 80> (verified)` without command text; the full block, the notebook
  copy and the report checks are unchanged. Off with
  `[orchestrator] result_digest = false` (`SAENGHARNESS_RESULT_DIGEST`). INFO
  `op=orchestrator.result_digest agent report raw sent file`. `notebook verdict accept` notes
  `accepted: <reviewer evidence ids> @ <head sha8>`; `notebook view agent=<name>` adds
  `result {file, digest}`, plus `text` with `full: true`.
- O.M6 (2026-11-26, ROADMAP M6; smokes S11.276 + S11.277), phase 1 = the pure layer:
  `crates/harness/src/brief.rs` plus the Notebook side in `tools/notebook.rs`; phase 2 = the
  wiring ([Wiring](#wiring-phase-2) below). Guard ids `brief` (orchestrator) and `report`
  (scout/coder/reviewer/writer): `common::policy::GUARD_BRIEF`/`GUARD_REPORT`, one Boundaries
  line each in `assets/roles/<id>.md`.
- Tool schema: `agents::brief_schema()` (one fn for `agent` and `send_message`) lists the allowed
  `report.required` values (`REPORT_FIELDS`) and `persona` values (`PERSONAS`) in its description,
  joined by `|` from the constants (+227 bytes per schema; a `properties`/`enum` form costs +387).
- `brief::parse(value, role)`: strict serde (`deny_unknown_fields`) `Brief{work_item, kind,
  specialty?, persona?, goal, context[], files{read[], write[]}, acceptance[{id, criterion,
  verify}], constraints[], report{required[]}, revision?{of_report, defects[{id, where, what,
  evidence}]}, reason?}`. Refused, each naming its field (`brief.<field>: ...`): blank
  `work_item`/`goal`; a `kind` the role does not take (coder/writer `new|revision|resume`, reviewer
  `review|re_review|design_review|drift|resume`, scout `investigate|resume`); unknown `specialty`
  (`roles::SPECIALTY_NAMES`); `persona` on a non-reviewer or not one of the 10 EGM stems
  (`brief::PERSONAS`); unknown `report.required` (`REPORT_FIELDS`); `files.write` on a role that
  writes nothing, or a glob that is absolute, has a drive or `..`, or does not compile
  (`common::policy::Scope`); an acceptance row without id or criterion; a revision without
  `of_report` and a defect.
- Missing write path (`agents::missing_write_warnings`, design feedback-1210-fixes D5): a concrete
  `files.write` entry (no `* ? [ {`) absent under the child's cwd never refuses; the spawn result
  (foreground and background) gets one line `warning: files.write path <p> does not exist (fine for a new file; check the name)`; INFO `op=agent.brief.missing_write_path`.
- `brief::render(brief, role, revision)`: English text, `# Brief W1 — coder (new)` (a revision:
  `(revision <n>)`; a resume: `(resume)` + a fixed state-check block before `## Goal`), `## Goal`, `## Context`, `## Files` (read first / may change), `## Acceptance`
  (id, criterion, `verify` command), `## Constraints`, `## Defects to fix` (revision only),
  `## Report` (the `SAENGHARNESS_REPORT {json}` fields, `required: ...`, cite only issued ids).
  `brief::scope_json` = the child's `SAENGHARNESS_POLICY_SCOPE` (`{"write": [...]}`; none = `None`).
- `brief::parse_report(text)`: the last `SAENGHARNESS_REPORT {json}` line (backtick fences
  stripped); `Ok(None)` = no line, `Err` names the marker. `ChildReport.present` = the keys the
  child wrote (not null): `report.required` is judged on them. Lenient on the shapes a real model
  writes (S11.281): a one-item list as a string (`added`, `deleted`, `symbols`, `evidence`), an
  evidence entry as an object (its `id`, else its JSON text) or a list mixing strings and objects
  (2026-12-05), a parse error with serde's line/column,
  `notes` as a list (newline-joined), `lines` as a number, a defect's `evidence` as a list, a
  defect as a plain string (MM.6: text in `what`, a leading `D<digits>` as `id`, else id empty;
  `defects_lenient`); an evidence entry `E2: <text>` keeps `E2`, `E2,E3` splits; prose with no leading id stays whole
  and is flagged as never issued (except an `investigate` citation, below).
- Evidence: `brief::issue_evidence(child session dir, command, cwd, exit, ms, stdout)` appends
  `{id: E<n>, command, cwd, exit, ms, stdout_tail}` to `<child>/evidence.jsonl` (`EVIDENCE_FILE`,
  process `Mutex`; tail = the newest `TAIL_CHARS` = 2000 chars after `redact::global().redact` and
  `redact::scrub`). Write error: ERROR `brief: evidence write failed`. `read_evidence` skips an
  unreadable line (WARN `brief: evidence line unreadable`).
- `brief::diff_facts(tree, base)`: real git (`shell_guard::git_out`): `rev-parse --verify` of the
  base (the error names it), the branch, `diff --name-status --no-renames <base>` (committed and
  uncommitted) plus `ls-files --others --exclude-standard` (untracked = added), `-U0` hunks per
  path (an untracked file = its whole length), and the codegraph symbols
  (`common::codegraph::parse_source`) whose lines a hunk touches.
- `brief::attest_parsed(brief, &parse_report(..), ..)` (what `child_end` calls): `Err(e)` =
  status `missing`, the one mismatch `report unreadable: <e>` (WARN `brief: report unreadable`,
  `next: attested as unreadable`); `Ok(r)` = `attest`.
- `brief::attest(brief, report, facts, evidence, report_id)` (pure). Mismatch classes, one line
  each: `no report` (no line at all); `evidence not issued` (the id also goes to `fabricated`).
  Which entries cite ids (2026-11-30, triage item 4 #51): `brief::cited` yields whole entries
  (report `evidence`, each acceptance's `evidence`, a defect's whole `evidence` string, no word
  split); `brief::id_tokens` reads every `E<digits>` token in an entry (bounded by the text's ends
  or a non-alphanumeric char: `E2E`, `SE2`, `e2` are none; `see E4`, `(E3)`, `E2,E3` cite them),
  each id judged once. An unissued id is `fabricated` wherever it sits. An entry with no token is
  text (a reviewer's defect text, a guard refusal that got no id: refusals before a command runs
  issue none): `Attestation.uncited` (trimmed, 80 chars, deduped), INFO `brief: evidence text
  without an id {op: attest, item, count}`, rendered `<n> text entries without an evidence id
  (not checked)`, never a mismatch, so it leaves `clean()` alone. The acceptance exit check runs
  over `id_tokens` too (`see E2` with E2 exit 1 backing a met criterion = `evidence exit 1`).
  Tests `brief::defect_evidence_text_without_an_id_is_unchecked_not_fabricated`,
  `an_id_inside_evidence_text_is_verified_and_text_without_one_is_unchecked`,
  `an_unissued_id_is_fabricated_wherever_it_sits`,
  `a_failed_run_cited_inside_acceptance_text_cannot_back_a_met_criterion`. Then
  `citation off: <token> <why>` (2026-11-28, feedback item 3: an `investigate` brief only, an
  entry that is not an issued id and whose leading token, or every `,`/`;` part, is `path:N`,
  `path:N-M` or `path:N:col`; `citation_trim` drops wrapping `` ` `` `(` `)` and trailing `,;.:`,
  prose after the token is ignored; `citation_off` checks it in `Facts.tree` (canonicalized):
  `no such file in the tree` | `path is outside the tree` | `file has <n> lines` |
  `unreadable: <err>`, WARN `brief: citation off`; never `fabricated`; a good one goes to
  `Attestation.citations`, rendered `<token> (citation checked)`; no facts = not judged; every
  other kind unchanged; tests `brief::an_investigate_file_line_citation_is_checked_not_fabricated`,
  `brief::a_bad_investigate_citation_is_off_and_a_coder_citation_is_unchecked_text`,
  `brief::an_investigate_citation_with_prose_or_in_a_list_is_checked_part_by_part`; a citation
  in mid-prose, and any other kind's `path:N` entry, is unchecked text (no `E<digits>` id), not
  fabricated); `evidence exit <n>`
  (a met acceptance backed by a failing run; not for a reviewer's `fail`); for `new`/`revision`
  briefs with facts: `not changed`, `not listed`, `line range off` (outside the file's hunk span
  by more than 5 lines; skipped for a file with > 50% of its lines in hunks, `brief::rewritten`),
  a dir or glob report entry covers every changed file under it (no per-file `not listed` /
  range / symbol check), skips summed in one line `<n> range/symbol checks skipped (grouped path or
  rewrite)`; info line, not a mismatch (2026-12-03, triage item 30, feedback #3):
  `symbols not in report (info): a, b +N more` (`Attestation.unlisted_symbols`, first 5 named;
  the orchestrator copy shows the count) for a changed codegraph symbol the report omits; the
  notation is folded first (`brief::norm_symbol`, both sides: `::` and `#` become `.`, surrounding
  backticks and a trailing `()` dropped, so `Type::method`, `crate::m::Type::method`, `Type#method`,
  `` `Type.method()` `` all list codegraph `Type.method`), then an exact or path-qualified name
  matches, and a symbol nested in a listed one, split at `.`, any depth, counts:
  listed `defects_lenient` covers `defects_lenient.Entry`, never the reverse; `brief::listed`; test
  `brief::symbol_notation_differences_are_not_symbol_not_listed`;
  test code is exempt, `brief::test_symbol`: a qualname starting `tests.` or a symbol found only
  in paths `common::policy::Class::of` calls `Test` (`Facts.file_symbols`; files still count for
  `not listed`; ceiling: a nested `x.tests.y`, `src/tests.rs`, `*_test.rs` still count; tests
  `brief::a_changed_test_symbol_is_not_a_symbol_not_listed_mismatch`,
  `brief_wiring::a_revision_is_attested_against_the_previous_reports_head`); with `files.write`: `out of scope`. Missing required fields go to
  `incomplete`. No facts (not a git tree): claims are not judged. `Attestation::render` = the
  ROADMAP block (`attestation W1/R2: status ...; diff (system): +a files, m modified, d deleted vs
  <base7> on <branch>; claims: x/y paths match; symbols (codegraph): ...; evidence: E1 `<cmd>`
  exit 0 (verified), E9 cited but not issued (FABRICATED); scope: ...; mismatches: n`) plus one
  `- ` line per mismatch. With mismatches the `mismatches: n` text mirrors `tools/notebook.rs`
  (test `brief::the_mismatch_trailer_matches_what_the_notebook_enforces`): owner vs reviewer is decided by the
  brief kind (`Attestation.reviewer`, set in `attest` from `kinds_for("reviewer")`), never by the
  report's `verdict` field (coders send `""` or `"done"`). An owner report sets the item to `reported` (`on_report`), except an item already `accepted` whose report changes no content (`git diff --quiet <record.base> <report_head>` in the child's tree, base = the reviewed head): it stays `accepted`, INFO `op=notebook.accept_kept item=.. reason=no_diff`. Any content change goes to `reported`. So the text says to check them and that
  accept still needs a clean reviewer pass with >= 1 verified evidence id, or `override_reason`;
  a reviewer `pass` that is not clean is stored `pass-unverified` (item not `reviewed`), accept
  refused until a clean reviewer pass or `override_reason`; any other reviewer verdict (or none)
  gets ` → check these`; a clean attestation adds nothing.
  In place the base is a tree snapshot taken at the editor lock; a `send_message` revision of an
  editing child takes the lock again and `agents.rs` re-sets the row's `base_tree` to the new
  snapshot (test `tools_agents::in_place_revision_refreshes_the_childs_base_tree`), so paths other
  items changed between the first spawn and the revision are not `not listed` / `out of scope`
  (feedback 2026-12-10 #3). Cause: the revision kept the first spawn's `base_tree`. A path the child
  itself changes after the new snapshot is still judged. Trade-off: the revision's attestation covers
  only the revision delta; a revision report that lists the first round's paths again reads them as
  `not changed` (the reviewer still diffs the whole item).
- `brief::defect_fp`: `<file lowercased>|<what lowercased, punctuation folded to spaces>` (the
  `:line` dropped). `brief::globs_overlap`: two globs overlap unless their literal prefixes
  diverge; a literal path is matched against the other glob exactly (`ponytail:` conservative).
- `prompt::brief_overlays(role, specialty, persona)`: a reviewer's persona first, under
  `# Reviewer persona`, the EGM file body fenced `egm/agents/<name>.md` (`brief::persona`, its own
  `include_str!` table of the 10 files, verbatim); then `Skill `specialty-<name>` is active.` with
  the skill body fenced. Unknown names: WARN `prompt: brief overlay not embedded`, skipped. Env
  seams for phase 2: `prompt::SPECIALTY_ENV`, `prompt::PERSONA_ENV`.
- Notebook side (system updates, orchestrator parent only): `on_brief` binds the item (created
  when new) to its owner (coder/writer: `scope.write` from `files.write`; `revision` = +1
  `revisions` and status `revising`, else `working`) or its reviewer (status `in_review`), adds the
  item to the agent row, event `brief`. A fresh owner on an owned item = the one re-planned cycle
  (`Item.replanned`, counts reset). Or (2026-11-28, feedback item 6) the cycle is spent as one
  extra revision to the SAME owner past a cap: `notebook::extra_revision(item, limits, brief)` =
  kind `revision`, `!replanned`, non-blank `reason`, `blocked` = cap (`Revisions`/`ReviewFails`,
  never `stuck`); `reuse_verdict` lets it through, `on_brief` (counts from before the brief)
  sets `replanned`, stores the trimmed reason in `Item.extra_revision_reason`, counts
  `revisions` as usual, WARN `notebook: extra revision past cap` `{op, item, agent, revisions,
  review_fails, reason}`; `handover` adds `<id>: extra revision: <reason>` to `overrides`. Tests
  `notebook::a_capped_item_takes_one_extra_revision_with_reason_then_only_the_owner`,
  `notebook::a_stuck_item_refuses_the_extra_revision_even_with_reason`. `on_report` (INFO `agent: report attested` `{item, agent,
  mismatches, verified, fabricated}`): owner = `last_report`, status `reported`; reviewer =
  `last_review` (`pass` only when the attestation is clean, else `pass-unverified`); a pass =
  `reviewed`; a fail = +1 `review_fails`, `defect_fps` replaced, a repeated fingerprint = `stuck`,
  else `revising`. `on_violation`: agent `violated`, `strikes` = the strike. The `verdict revise`
  action no longer counts `revisions` (the revision brief does); `accept` reads `last_review`, so
  the M5 `override_reason` ceiling ends once phase 2 calls `on_report`.
- `notebook::brief_check(session, to, role, brief)` (WARN `agent: brief refused` `{reason, item,
  kind, to, role}`) refuses: a `send_message` target at `child_strikes` strikes or more or bound to another item; a
  `revision` to anyone but the owner, or with no owner; a `new` brief for an owned item (unless the
  owner is closed, or the item is stuck/capped and not re-planned yet, then only with `reason`); a
  `re_review` to anyone but the reviewer; a fresh reviewer without `reason`; a revision of a
  `stuck` item, at `max_revisions` or at `max_review_fails` (with the re-plan choices: at a cap
  one more revision to the owner with `reason`, split, a fresh coder with `reason`, the owner;
  after the re-planned cycle only the owner); the scope lease
  (a `files.write` glob overlapping an active item's scope; accepted, merged, cancelled and
  rejected items hold none).
- Tests `harness/brief::*` (19: every parse refusal, render order + English + scope, report line,
  evidence ids + redaction + cap, diff facts on a real temp repo, each mismatch class, fabricated
  id, incomplete/missing/no facts, reviewer verdict, fingerprints, overlap table, item binding,
  the refusal table, report then accept, cap + stuck, the re-planned cycle, child violation,
  overlays); `harness/notebook::each_action_updates_the_notebook_and_refuses_what_breaks_a_rule`
  (revise no longer counts).

### Wiring (phase 2)
- `agent`/`send_message` take `brief` (an object; `prompt`/`message` or `brief`, not both:
  `agents::prompt_or_brief`; `agent` `required` = `[description]`). `agents::check_brief(session,
  tree, parent, to, child_agent, brief)` runs after the language guard (it reads every brief string,
  `task_text`) and before any folder/run: an orchestrator parent + role child (`Role::of`, not
  top level) without `brief` = refused; `brief` to a non-role child = refused; else
  `brief::parse` + (orchestrator) `notebook::brief_check`, then `agents::bad_cargo_verify`.
  Refusal = `{"errorMessage":
  "[BLOCKED] brief: <why> Nothing was started. [guard: brief]"}`, WARN `agent: brief refused`.
- Verify test targets (2026-11-30, triage item 6, feedback #45) and packages (2026-12-03, triage
  item 30, feedback #9): `bad_cargo_verify(tree, acceptance)` (was `missing_test_target`) splits each `verify` with `common::rule_hook::segments`; `cargo_test_args` reads a
  `cargo test|t` segment (program `cargo`, `*/cargo`, `*\cargo`, `*cargo.exe`; leading `VAR=v`,
  `env`, `+toolchain` skipped; quotes trimmed per word): packages from `-p X|-pX|-p=X|--package
  X|--package=X`, targets from `--test X|--test=X`, both before a bare `--`. Only a segment with
  `-p` or `--test` reads the tree (`tree_packages`, once per brief): the root `Cargo.toml` package plus
  each `[workspace] members` entry (literal or trailing `/*`); targets = `[[test]] name`s plus,
  unless `autotests = false`, `tests/<n>.rs` and `tests/<n>/main.rs`. A named package not in the
  tree = refused first: `acceptance <id> verify runs cargo test -p <pkg>, but the tree has no
  package <pkg>; packages: <sorted names>` (same kind `brief:missing_test_target`, INFO
  `agent: brief refused {op: brief, reason: missing_package, acceptance, package, packages}`).
  Independent orchestrator brief checks (scope class, notebook `brief:check`, test target) all run and are reported in one refusal, numbered `1. ..`, `2. ..` when several fail; the guard route is the first failing check's (scope class first). One failure keeps its plain text.
  No root manifest, or a program that is not cargo (`timeout 300 cargo ...`) = not judged;
  an unreadable manifest = WARN `agent: brief test-target check skipped {op, tree, error, next:
  not judged}`. Refusal `acceptance <id> verify runs cargo test --test <t>, but <pkgs|the
  workspace> has no test target <t>; its test targets: <list>. Use a real target (one aggregated
  target: --test all <filter>).` `tree` = the explicit `cwd` resolved (`agent`), `ctx.cwd` for
  `cwd: "new"` (same HEAD files) or none, the stored child cwd (`send_message`). ponytail: line
  scanner, no `**` glob, `exclude`, `[[test]] path`-only target or `--manifest-path`; a quoted
  program path with a space reads as not cargo; upgrade = `cargo metadata`. Test
  `brief_wiring::{a_verify_naming_a_cargo_test_target_the_tree_lacks_is_refused,
  a_verify_naming_a_cargo_package_the_tree_lacks_is_refused}`. The skill text
  (`role-orchestrator` Brief step 1: write scope covers docs/README/drift-test registries, real
  verify targets, a review brief names the worktree path and carries the coder's report) shipped
  with it.
  Other parents keep the free prompt. The parent id is passed in (the seam): tests never
  set the process-global `PARENT`.
- Delegation (M7a, 2026-11-26): an orchestrator parent's child is a role (with `brief`) or
  `browser` (with a prompt); any other child (`base3`, `orchestrator`; an `agent` call with no
  `agent` arg defaults to the parent's own id) is refused by the same guard (`check_brief`, before
  any folder): such a child runs with no role guard and no shell guard, so it was a way around
  every Boundaries rule. The rule is the `[guard: brief]` line of `assets/roles/orchestrator.md`.
- Parent per session (M7a): `cli` sets the process-global parent with
  `agents::set_parent_for(agent, session_dir)`; `agent`/`send_message`/the registry read it for
  a call in that session dir only (`parent_in`), any other session reads `base3`. In-process
  tests run several sessions at once: an orchestrator `run_headless` made other tests' base3
  calls read as orchestrator ones (seen 2026-11-26 as random `tools_agents::*` failures once
  M7a refused base3 children). `set_parent` (all sessions) stays for the bin's host-tool tests.
  Test: `harness/tools_agents::the_parent_is_read_per_session_and_an_orchestrator_base3_child_is_refused`.
- Warnings name the accepted form: `notebook::do_instead` (`send_message {to, brief: {work_item,
  kind: "revision", ...}}` / `agent {agent: "coder", cwd, brief: {...}}`) and the bot's
  `orchestrator::resume_prompt` (it named a nonexistent `role` arg before M7a).
- `agents::record_brief(session, parent, name, role, brief, tree)` after `on_spawn`/`on_message`:
  `agents/<name>/brief.json` = `brief::BriefRecord{brief, role, base, tree, seq, report_head}`
  (`base` for the same item = the previous record's `report_head` when set, else its `base`;
  a new item = `git rev-parse HEAD` of the child's cwd, blank outside git; `seq` +1 = report id
  `R<seq>`; `report_head` = HEAD when the run's report was attested, written by `child_end`
  before the exit waiter flips the task status, so the next `send_message` always sees it; WARN
  `brief: report head unreadable` `{op: report_head, agent, tree, error}` = next diff from the old
  base; 2026-11-28, feedback item 2: a revision diffed from the first base listed every earlier
  round's files and symbols as `not listed`; uncommitted leftovers still show in the next diff), `notebook::on_brief`, INFO `agent: briefed`
  `{item, kind, scope, base, report}`. The child's prompt = `brief::render` (revision number =
  the item's `revisions`); its env = `agents::brief_env`: `SAENGHARNESS_POLICY_SCOPE`
  (`brief::scope_json`), `SAENGHARNESS_BRIEF_SPECIALTY`, `SAENGHARNESS_BRIEF_PERSONA`; `spawn` removes
  the three first, so a child never inherits its parent's.
- Child prompt: `prompt::Child{specialty, persona}` from those env vars (`Child::from_env`);
  `build_with` appends `brief_overlays` after a role child's `# Active skills`.
- Evidence ids: `RunTerminalCommand::call` in a child session (`session_dir`'s parent dir is
  `agents`) issues one per foreground command (`brief::issue_evidence`, exit, ms, stdout tail)
  and appends `"evidenceId":"E<n>"` as the result's last key; a background start and a
  top-level session get none.
- Child end: `AgentTask.brief` = the record; the exit waiter in `background::Registry::adopt`
  runs `child_finished` once (`spawn_blocking`) when this run saved its session:
  `brief::child_end(record, agent, child dir, notebook, output)`. Text = `parse_report` +
  `diff_facts(tree, base)` + `attest` + `notebook::on_report`, block = `Attestation::render` +
  `Checked by the system against git and the issued evidence ids. [guard: report]`, kept in
  `Task.attestation` and added to every task report as `attestation` (after `result`).
  `PolicyViolation` = `brief::note_violation` (strike = the child's newest
  `violations.jsonl` line, `policy_guard::last_violation`) and no block; `Error` = nothing. A
  child with no brief (base3 parent, free prompt) that violates is still marked `violated`.
- Child violation: below `[orchestrator] child_strikes` (default 7, env `SAENGHARNESS_POLICY_CHILD_STRIKES`) a refusal is soft (P1): the child goes on and the
  attestation's `violations:` line lists it (`<child session>/orchestrator/soft_blocks.jsonl`). A
  hard step (the child strike limit, evasion, quarantine, soft off) stops the role's turn (rest of the response
  `[POLICY_VIOLATION] not run: the turn was stopped`; `Output::PolicyViolation`, so the child's
  process exits 5 too, `cli.rs` `EXIT_POLICY_VIOLATION`; the live card shows `Failed("exit code
  5")`, log ERROR `guard: circuit open cause=strike_limit`, corrected 2026-11-29); only the
  orchestrator also kills its background tasks. The child's saved `<system>` note =
  `policy_guard::warning` child form (`strike n of <child_strikes>`, 7 by default; the `policy_violation` event carries the limit as `of`; `Role: <id>`, the
  write-scope rule, `your caller` decides). The agent result: `status: policy_violation`,
  `error`, and `paths`/`classes`/`layer`/`restored`/`quarantined`/`strike` from the child's
  last violation line. Strike `child_strikes` refuses `send_message` (`brief_check`).
- Blocked routing (design role-guidebook D4/D5, W4 2026-11-30): `ChildReport.blocked` =
  optional `[{action, targets, authorized, guard}]` (`brief::Blocked`; `targets`/`authorized`
  accept one string; `brief::render` lists the field). `brief::system_blocked(child_dir, role,
  hard)` reads the child's `soft_blocks.jsonl` and, when `hard`, its newest `violations.jsonl`
  line; each becomes a `Refusal` (the lines carry `kind` + `reason`, so a shell block routes by
  its `shell:*` kind; an older line without them routes by class) -> `policy_guard::refusal_action` + `route(.., child role)`. `brief::merge_blocked`
  = system first, then the child's entries with a new action+targets (targets `\` -> `/`,
  sorted). `child_end` fills `Attestation.blocked` for a role child and appends one
  `brief::blocked_lines` line per block after the rendered block, before the `[guard: report]`
  line: `Blocked: <action> on <targets|->; authorized: [..]; next: ..` with `route(action,
  Orchestrator, notebook, targets)` (an active item owning the path = revision to its owner);
  an action unknown to the guidebook keeps the child's `authorized`, `next: unknown action; ask
  role_guide {action} for its route`; INFO `brief: blocked routed {op: blocked, count,
  actions}`. Hard stop: the registry report (`background::Task::report`, read by a
  foreground `agent`/`send_message` result and a background child's `task_output` alike) with
  `status: policy_violation` gains `blocked` for a briefed child (the same lines,
  `brief::violation_blocked(child dir, record.role, notebook)`, soft + violation line). Skills: `role-{scout,coder,reviewer,
  writer}` `## Report` name the field; `role-orchestrator` Workflow step 5 Route
  (`capability_gap` -> `SAENGHARNESS_GATE` kind `capability_gap`). Tests
  `brief::blocked_parses_merges_with_the_system_blocks_and_routes_for_the_orchestrator`,
  `tools_agents::a_child_with_one_soft_block_completes_and_its_attestation_lists_it`,
  `tools_agents::a_guard_stopped_background_child_result_carries_routed_blocked_lines`.
- Brief role-vs-scope (D5): `check_brief` (orchestrator, before `notebook::brief_check`) runs
  `agents::unwritable_scope`: each `files.write` entry that is a concrete path, or a
  `<dir>/**/*.<ext>` glob (classified as `<dir>/x.<ext>`), or a dir glob (`<dir>/*`, `<dir>/**`,
  `<dir>/**/*`; classified as extensionless `<dir>/x`: `src/**` = unknown, `docs/**` = docs; `**`
  and mid-path wildcards like `crates/*/src/**` are never judged), goes through
  `policy_guard::class_of` (cwd = the brief's tree); `may_write(role, class) == Deny` = refused
  `[BLOCKED] brief: files.write holds <path> (class: <c>), which the <role> role cannot write;
  brief an authorized role. Nothing was started. authorized: [..]; next: .. [guard: brief]`
  (route of `write:<class>` for the orchestrator), WARN `agent: brief refused {reason:
  scope_class, path, class, authorized}`. ponytail: other globs (`src/**`) are not judged; the
  write guard refuses each write after spawn. Test
  `brief_wiring::a_brief_scope_the_role_cannot_write_is_refused_with_the_authorized_role`.
- Tests `harness/brief_wiring::*` (8: brief refusals through `check_brief` incl. the M7a base3 /
  orchestrator child refusal, args, record +
  render + env + base/seq, evidence ids through the real terminal tool, `child_end` into the
  Notebook (coder fabricated E9, reviewer pass -> `reviewed`), violation not attested, the
  registry attests once + `policy_violation` fields, prompt overlays);
  `harness/policy_guard::a_coder_outside_its_scope_is_refused_and_its_turn_stops`,
  `harness/shell_guard::a_coder_child_shell_write_is_refused_and_its_turn_stops`,
  `harness/shell_guard::a_coder_shell_write_outside_its_scope_is_restored`. Smoke S11.277
  `smoke_orchestrator_brief_wiring` (real orchestrator + coder + reviewer + coder-2 children,
  scripted provider, real git worktrees; no real LLM; M7a: a base3 `agent` call refused too).
  M7a warnings: `harness/notebook::digest_note_turn_prompt_and_do_instead_serve_the_orchestrator_only`,
  `harness/policy_guard::an_orchestrator_source_edit_stops_the_turn_and_writes_nothing`,
  `bot/orchestrator_strikes::the_resume_prompt_is_the_english_warning_whatever_the_ui_language`.

## Design record
The approved plan (ROADMAP.md, owner gate A 2026-11-25), folded here on owner gate A 2026-11-27;
full text: `git show 67f2e9b:ROADMAP.md`. Open work: TODO.md `O.M7` (real-profile run), `O.M8`
(`!lead` removal, done 2026-12-04), `O.M9` (owner order only).
- Labels in code, tests and docs: `ROADMAP M<n>` = milestone `O.M<n>` (TODO.md, later
  docs/done-log.md; the section above naming it); `ROADMAP D<n>` = [decisions](#decisions);
  `ROADMAP §<Name>` = a plan section: §Roles, §Per-role tools, §Per-role rule files ->
  [roles](#roles); §Guard engine, §File classes, write matrix -> [guard engine](#guard-engine);
  §Enforcement layers, §Restore -> [layers](#enforcement-layers) +
  [shell guard](#shell-guard-and-restore); §Kill-switch -> [kill-switch](#kill-switch);
  §Orchestrator Notebook and session registry -> [notebook](#notebook) (its schema example =
  `harness/tests/notebook.rs` `EXAMPLE`); §Communication schemas (§Brief, §Report,
  §Attestation), §Session reuse rules, §Revision loops -> [brief and report](#brief-and-report);
  §Multi-agent safeguards `Integration` -> [merge and handover](#merge-and-handover); §Repair
  turns -> [mode](#mode); §State machines -> [state machines](#state-machines); §The 14-step
  scenario -> [below](#the-14-step-scenario). A numeric `ROADMAP §<n>` (`§5.1`, `§3 P2`) is the
  earlier ROADMAP.md (deleted `d5a7eb4`, 2026-11-24), not this plan.

### Architecture
- Chosen A, harness-native: the orchestrator is the top-level Anvil `harness run --agent
  orchestrator`, role sub-agents are `agent`-tool children; guards, Notebook and brief/report
  live in the harness; the bot keeps gates, strikes, Discord notices and the task phase.
  Rejected B (extend a marker loop in the bot): one backend turn per round and no tool gating on
  claude/agy, so least privilege stays soft. Deferred C (A + a bot-side SQLite Notebook mirror):
  only if the dashboard must render the Notebook live.
- Roles are permission classes, not stacks: a stack is a `specialty` overlay that never widens
  writes. No catch-all role; a recurring gap becomes a new role (one table row + one rule file).
- Config: the plan's `max_revisions`/`max_review_fails` keys were not added; the Notebook
  `limits` default 3/3 (`notebook.rs`). The built `[orchestrator]` keys: [config](config.md).

### Enforcement layers
1. Provisioning: a tool outside the role's row is never offered (`tools::all_with`; M1).
2. Pre-call file guard (`run.rs` `dispatch`; M2, [guard engine](#guard-engine)).
3. Pre-spawn command classifier (`rule_hook` R7; M3): best-effort by design.
4. Post-command tree diff + restore (per command, D8 method C; turn end method A; M3).
5. HEAD guard (`update-ref` compare-and-swap, own work branch only, never main/master; M3).
6. Bot turn-end audit (a violation layers 2-5 missed logs ERROR `policy: violation missed by
   the harness` and is handled as one): not built; dropped with `!lead` (owner 2026-12-04).
- Ceiling (no OS sandbox): writes outside the snapshotted trees, into gitignored paths, network
  side effects.

### State machines
- Task (bot-owned, `orchestrator/turn.json`). Plan: `idle -> intake -> design (draft + gate
  orchestrator_design, revise loops) -> implementing <-> verifying -> integrating -> handover ->
  idle`, `re-plan` back to design, `escalated` (stuck / cap / 3rd strike -> owner gate),
  `quarantined` (restore failed: owner only). Built (`bot::orchestrator::phase::Phase`): idle,
  intake, design, implementing, handover. Review and merge run per item inside `implementing`
  (no `verifying`/`integrating` phase); escalation = the item's `stuck` + the strike gate;
  quarantine = the violation's `quarantined` flag (owner card), not a phase.
- Design keeps the EGM stages (brainstorm, draft `docs/designs/<name>.md`, optional Goldfish
  review, gate); a trivial task may carry the plan inline in the gate (the bounded class).
- Handover: drift review (EGM `codebase_details` on a reviewer) of the design doc vs
  `git diff <base_sha>..HEAD`, Notebook closed, Thai summary to the owner, commit + merge prompt,
  follow-ups.
- Work item (Notebook `items[]`): `planned -brief-> working -report-> reported -review brief->
  in_review -pass-> accepted -merge-> merged`; fail -> `revising` (re-brief, same agent) ->
  `working`; caps or the same defects twice -> `stuck` (plan: `escalated`); `cancelled` any
  time; `rejected` by verdict; kill / turn end / restart -> `interrupted` -send_message->
  `working`; merge conflict -> `conflict`.
- Sub-agent (`agents[]`): `spawned -> working -> idle` (report in, session kept) `-> working`
  (revision) `-> ... -> closed`; `interrupted` (killed with the turn, session and worktree kept);
  `violated` (strike recorded, then idle or closed).

### The 14-step scenario
Smoke S11.280 runs it with a scripted provider; S11.281 on GLM-5.3-Flash every role, where the
model picks the calls (a review fail + revision is recorded, not forced;
[merge and handover](#merge-and-handover)).

| # | Actor | Call | Notebook / state |
|---|---|---|---|
| 1 | owner | message | phase `intake` |
| 2 | orchestrator | `read_files`/`code_search`, writes `docs/designs/x.md`, emits `SAENGHARNESS_GATE {kind: orchestrator_design}` | phase `design`, `task.design_doc` |
| 3–4 | owner rejects, orchestrator revises | gate answer "revise", new draft, new gate | stays `design` |
| 5 | owner approves | gate answer "approve" | phase `implementing`, `base_sha` = HEAD |
| 6 | orchestrator | `git worktree add …` then `agent {role: coder, cwd, brief: {work_item: W1, kind: new, …}}` | system adds item W1 `working` and agent `coder-1` |
| 7 | coder-1 | edits, tests, ends with `SAENGHARNESS_REPORT` | system attests (diff facts, evidence ids) → W1 `reported` |
| 8 | orchestrator | `agent {role: reviewer, cwd: <coder-1 tree>, read_only: true, brief: {work_item: W1, kind: review}}` | `reviewer-1`, W1 `in_review` |
| 9 | reviewer-1 | `SAENGHARNESS_REPORT {verdict: fail, defects}` | W1 `review_fails` 1, defect fingerprints stored |
| 10 | orchestrator | `send_message {to: coder-1, brief: {kind: revision, defects}}` (a fresh agent is refused) | W1 `revising`, `revisions` 1 |
| 11 | coder-1 | fix + new report | W1 `reported` |
| 12 | orchestrator | `send_message {to: reviewer-1, brief: {kind: re_review}}` | W1 `in_review` |
| 13 | reviewer-1 | `verdict: pass`, evidence verified | `notebook {action: verdict, item: W1, verdict: accept}` → `accepted` |
| 14 | orchestrator | `merge_branch {agent: coder-1}`, drift review, Notebook `handover`, Thai summary + commit/merge prompt + follow-ups | phase `handover` → `idle` |

### Decisions
Owner gate A 2026-11-25 took the default of each (D1–D8; D9–D14 inserted before M3; D15–D19 the
rule/skill split, O.R4). Alternatives kept for a later change of mind.
- D1 Scope: Anvil threads only; Claude CLI and agy threads stay direct; Claude/Gemini models
  stay reachable as sub-agents through Anvil profiles (cc-api, agy-api).
- D2 Escape hatch: none, the orchestrator is mandatory on Anvil. Alt: a per-thread "direct"
  dashboard toggle for chat-only threads.
- D3 Build manifests, CI, schemas: read-only for the orchestrator (`Cargo.toml` dependencies,
  `package.json` scripts and CI files execute code). Alt: treat them as config.
- D4 Goldfish context: soft isolation. The brief is the only injected context; the child keeps
  the repo's `AGENTS.md`/`CLAUDE.md`, loses the git-log block and the README-first rule, may read
  any repo file; parent session and Notebook denied. Alt: hard read scope (`files.read` + its
  worktree), which reverses owner gate B 2026-11-16.
- D5 Child lifetime: turn-scoped. A violation kill or the turn's end kills running children;
  sessions and worktrees survive and resume via `send_message`. Alt: detached children
  supervised by the bot (O.M9).
- D6 Strikes: auto-resume on strikes 1–2, owner gate at 3. Alt: owner gate on the first.
- D7 `!lead` removal: deleted directly (owner 2026-12-04, docs/designs/remove-lead.md); no
  retirement-notice release.
- D8 Post-diff frequency: per terminal command if M0 p95 ≤ 300 ms. M0: method C p95 261 ms runs
  per command; method A (p95 ~390 ms) at turn end only ([spikes](spikes.md)).
- D9 A "rule" = a `## Boundaries` bullet of `assets/roles/*.md`, ending `[guard: <id>]`, paired
  both ways with the guard registry; `sub_agent_rules.md` and `backend_rules.md` out of scope.
- D10 A rule whose guard is not built yet is dropped from the role file; the milestone that
  builds the guard adds the rule with it. Alt: keep it tagged `planned`.
- D11 Non-English text an i18n task needs: only inside backticks or a code fence, at most 200
  non-ASCII letters per message, no owner approval step. Alt: an owner word lifts the cap.
- D12 The English guard covers every `agent`/`send_message` caller (base3 too) and every
  child's final answer (browser too); no strike, no kill (a prompt is refused before the child
  starts; an answer gets at most 2 rewrite notes, then passes flagged `[NOT_ENGLISH]` + WARN).
  Alt: orchestrator only.
- D13 Role skills: active skills inlined in the system prompt (caveman ultra every role,
  ponytail coder, scrutinize reviewer), the rest listed in the `skill` tool from embedded
  copies; +1.6–3.3k prompt tokens per role. Alt: inline caveman only.
- D14 `sub_agent_rules.md` unchanged (base3 children still need its Build/TDD sections).
- D15 A role file holds `## Identity` + `## Boundaries` only, every bullet paired; Workflow,
  Evidence, Report and the method half of a rule go to `assets/skills/role-<id>/SKILL.md`;
  `roles::pairing_issues` flags any other section.
- D16 Role skill override: embedded text only; `SAENGHARNESS_ROLES_DIR` changes the
  Identity/Boundaries wording only. Alt: `<data>/roles/<id>.skill.md`.
- D17 Specialty overlays are `assets/skills/specialty-<name>/` (their `Never ...` lines
  rewritten as method); the brief's specialty is an active skill (M6).
- D18 `sub_agent_rules.md` unchanged (D14 stands).
- D19 Precedence: role rules > `role-<id>` skill > every other skill. A rule states WHAT is
  enforced; the role skill states HOW. A later guard adds only its WHAT line to `## Boundaries`
  with its tag. The role skill has its own prompt line (follow it step by step; a skipped step
  is named with its reason in the report).

### Non-goals
- No OS-level sandbox (AppContainer, Job-object FS ACLs, a VM): harness-level guards plus
  git-level detection and restore; writes outside the snapshotted trees are not restored.
- No tool-level control of Claude CLI `Task` or agy sub-agents (outside the harness).
- No per-repo policy file for custom classes (a later request).
- No change to the bot's gate transport or the EGM persona texts (verbatim; SHA in
  `assets/egm/NOTICE`).

### Risks
- Cost and latency: every change takes at least two child sessions (coder + reviewer) plus
  attestation; cheap profiles on the reviewer slot mitigate it.
- Weak orchestrator models may stall at the caps; the caps escalate to the owner rather than
  burn tokens.
- Snapshot cost on large repos: the fallback is D8's turn-end mode.
- Windows file locks during restore: retries, then quarantine; never a silent partial restore.
- Shell classifier false positives/negatives: `cp x.rs docs/` writes a source-class file into
  docs and is still denied by class (correct).
- Two writers to `notebook.json` if the bot ever writes it. Rule: the harness is the only
  writer; the bot passes its facts through `turn.json`.
- Default-on main turns lose the host tools the orchestrator row lacks (craft, computer,
  `rust__`, gemini, browser) and must delegate.
