# harness

`crates/harness`: the agent harness, run as a subprocess `saengharness harness run --headless ...`;
the bot never links it. Headless CLI entry.
Task list: TODO.md `## M5 harness`.

## Entry
- `src/main.rs` `Command::Harness { args }` forwards every word after `harness` (help included)
  to `harness::cli::main(args, runner)`; handled before config resolution, no lock; env `SAENGHARNESS_LOGS_DIR` set (the bot passes
  `log::child_env()` in `backends/harness_turn.rs`) = `init_tool_log` appends in-process tool
  logs (`craft: *`) to the bot log file, else no log file. With `SAENGHARNESS_LOG_WEBHOOK` too
  (2026-11-17) every `error` line of `harness::log::Logger` is also a `tracing` ERROR posted to the
  error webhook as `Saengharness harness` ([error-webhook](error-webhook.md#child-processes)).
- `harness::cli::run_headless(args, stdin, out, err, runner) -> u8`: the testable core; `main`
  wraps it with real stdio and a tokio runtime.
- Runner seam: `harness::agent::Runner::run(Turn, &mut dyn Host) -> Result<RunState, String>`;
  `Host::emit(&Event)` writes events, `Host::snapshot(&RunState)` saves mid-turn (failure =
  stderr `[headless] warning: failed to persist session snapshot: ...`).
- Production runner: `run::LlmRunner::from_env(tools)` (no tools until TODO M5.5), prompt from
  `prompt::build`. Missing URL = exit 4 `error: agent run failed: SAENGHARNESS_LLM_BASE_URL is not
  set: ...` ([providers](#providers)).

## Flags
`--headless --session-id <id> --session-dir <dir> --agent <id> --model <id> --cwd <dir> --json
--force-new --prompt <text> --read-allow <dir>... --read-allow-all`; usage text =
`harness::cli::USAGE`. Leading `run` and extra words ignored. Empty flag value = absent.
The bot passes `--read-allow-all` on every turn (`bot::harness::argv`, owner 2026-11-16 gate B:
[file guards](#file-guards-owner-2026-11-16-gate-b)); `agent` children inherit it (`child_args`).

## Order and exit codes
`EXIT_OK 0`, `EXIT_INTERNAL 1`, `EXIT_USAGE 2`, `EXIT_SESSION_CORRUPT 3`, `EXIT_RUN_FAILED 4`,
`EXIT_POLICY_VIOLATION 5` (an orchestrator refusal the ladder made hard: strike limit, evasion,
quarantine, a second turn-end catch, or any refusal with `SAENGHARNESS_POLICY_SOFT=0`; a soft block
exits 0; output
`policy_violation`, stderr `error: policy violation: <one line>`;
[guard engine](orchestrator.md#guard-engine)).
1. Parse: `--help` = USAGE on stdout, 0; bad flag = clap error on stderr, 2; no flag at all =
   USAGE on stderr, 2; no `--session-id` = `error: --session-id <id> is required. ...`, 2.
2. Prompt: `--prompt`, else stdin (terminal = empty), trimmed; blank =
   `error: no prompt provided. Pass --prompt <text> or pipe the prompt via stdin.`, 2.
3. Session id `^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$` (`session::check_id`), else
   `error: Invalid --session-id "<id>": ...`, 2.
4. `--cwd` must be a directory (`error: cannot use --cwd "<dir>": ...`, 2). Never chdir'd: the
   cwd is passed to the runner (deviation from TS `process.chdir`, keeps tests parallel-safe).
5. Session load unless `--force-new` (which prints
   `[headless] --force-new: discarding existing session "<id>" (<file>)` when a file exists);
   corrupt = `error: Session file <file> is corrupted (invalid JSON|not a valid RunState). Use
   --force-new to discard it and start over.`, 3, file untouched.
6. Agent: `agent::resolve(id, model)`; default `base3` = `deepseek/deepseek-flash`; `--model`
   replaces the model. Unknown agent = `error: agent "<id>" not found. Known agents: ...`, 2
   (TS only failed this with `--model`; here always). Known: `base3`, `browser` and the
   orchestrator roles `orchestrator`, `scout`, `coder`, `reviewer`, `writer`
   (`common::policy::Role`, re-exported as `harness::roles::Role`, 2026-11-25,
   [orchestrator](orchestrator.md#roles); their tools and prompts land in ROADMAP M1, until then a role runs as `base3` does).
   Tests `providers::base3_browser_and_the_roles_are_bundled_and_the_default_model_is_a_bare_id`,
   `common::policy::tests::every_role_id_round_trips_and_other_agents_are_not_roles`; smoke
   S11.264.
7. Run: `Err(msg)` = `error: agent run failed: <msg>`, 4.
8. Final save (fail = `error: failed to persist session state to <file>: ...`, 4); `--json`
   prints `{"type":"run_result","sessionId","sessionFile","output"}`; `output.type == "error"`
   = `error: agent run failed: <message>`, 4; else 0.

## Agent loop
`run.rs` (TS `run-agent-step.ts` `loopAgentSteps`, `stream-parser.ts`, `sdk/src/run.ts`).
- Provider: `Connect(model)` builds the `LlmClient` from the profile env
  ([providers](#providers)); the model id goes to the API as is.
- Turn: `start` event, user prompt appended, snapshot, then steps. Request per step =
  `[System(prompt), ...drop_unanswered_tool_calls(history)]`, all tool defs, `tool_choice` auto;
  `CallOptions{max_tokens: None, max_retries: 3}`.
- Step budget `MAX_AGENT_STEPS` 2000 (`LlmRunner::max_steps`): exhausted = `text` event
  `STEP_WARNING`, assistant `STEP_WARNING` + user `<system>The assistant has responded too many
  times in a row. ...</system>`, output text `STEP_WARNING`.
- Step end: text only = turn ends, output = text with `<think>` scaffolding stripped
  (`strip_think_scaffolding`); empty reply ends too; think-only reply = another step (owner 2026-10-23: keep the TS 2000-step cap, no early stop). Any tool call
  = run tools, another step.
- History after a tool step: assistant (raw text with tags, reasoning, only the calls that got a
  result), `Tool` messages, then error notes `<system>Error during tool call: <msg>. Please check
  the tool name and arguments and try again.</system>`.
- Tools (`tools.rs`): `Tool{def(), call(input: object, &ToolCtx) -> Result<String, ToolError>}`,
  run in order after the stream ends. Errors (event `error`, note, no result): unknown name =
  `Tool `<n>` is not currently available. ...`; arguments not JSON = `Invalid parameters for <n>:
  expected the tool arguments to be an object, but received a string. Parsing as JSON failed: ...`
  (double-encoded strings unwrapped up to 3 times); `ToolError::Invalid(msg)` = msg +
  `

Original tool call input:
<pretty JSON>`. `ToolError::Crash(r)` = result `Error: tool `<n>`
  crashed: <r>` + event `Tool `<n>` crashed: <r>. The tool result below records the failure — ...`.
- Events per step: `reasoning_chunk` (native reasoning and `<think>` segments via
  `ThinkTagStream`, implicit open when `history_leaks_think_tags`), one `text` (stripped, non-blank),
  then `tool_call` + `tool_result` per run call; `finish{totalCost: 0}` at the end (cost = M5.10).
- Recovery: stream end / error classified by `common::llm` (`classify_stream_end`,
  `classify_provider_error`, `classify_thrown`; guard trip = its source + `GuardTrip::message()`).
  Event `error{message, source}`; partial assistant kept. Retryable (`retry_cap(true)`: `stream-interrupted`,
  `provider-error` 3; `output-limit` 1, counted apart in `output_limit_streak`; guard trips 0) and
  streak < the source's cap = user note
  `<system><recovery message></system>`, sleep `delay`, retry. Else output error = give-up text
  (`The connection kept dropping ...` / `The model provider kept returning errors ...` / `The model
  ended after reasoning ...` / the guard text) + `

Last error: <detail>`; prefix `Agent run
  error: ` except stream-interrupted, provider-error, timeout. Streak resets after a clean step.
  An exhausted `with_retries` (`Failed after 4 attempts. Last error: ...`) classifies by its last
  error: 4 x 503/429 = one `provider-error` recovery, not the end of the run (S11.165).
- Other `LlmError` (401, config, non-retryable): output error `Agent run error: <error>`.
  Errors in the output are saved to the session and exit 4.
- Usage on stderr (bot parses, TODO M5.6): `SAENGHARNESS_USAGE {"input","output","tok_per_s",
  "prompt_n","prompt_tok_per_s","cache_hit","cache_write","schema_tokens","estimate","prefix_break"}`
  per call (absent fields skipped, none if no input/output). The last three are the harness's own
  (token-efficiency L6, [design](designs/token-efficiency.md#telemetry-l6)): `schema_tokens` =
  `compact::schema_tokens(tools)` of that request, `estimate` = its `compact::context_tokens` (after
  any compaction of the step), `prefix_break` = the events that changed the request prefix since the
  previous usage line, `+`-joined in event order, reported once then cleared (absent on a plain call):
  `compaction:<trigger>` (`Trigger::as_str`, both `maybe_compact` sites), `trim_images`,
  `drop_unanswered` (only when messages or tool calls were removed; reported on the first usage line of a turn, from the pre-loop `drop_unanswered_tool_calls` of the stored session, the in-loop call finds nothing to drop), `tool_unlock` (`request_tool`
  bundle added), `extra_body_retry` (400 retry without optional fields). The design's `date` reason is
  not emitted: `RunState` keeps the system template, not the date it was rendered with. Each event
  also logs INFO `op=efficiency.prefix_break reason=..`. One `SAENGHARNESS_EFFICIENCY
  {"tool","class","raw","sent","stages":[..],"stashed"}` stderr line per tool result (`Dispatch::Done`,
  `run.rs` `efficiency_line`): the result went through `efficiency::process` first
  ([wiring](efficiency.md#wiring)); `class` = `exec|search|web|mcp|exact|other`, `raw` / `sent` =
  `count_tokens` before / after (the pushed text, also the `ToolResult` event's), `stages` = kept stages
  (`normalize`, `collapse`, `elide`), `stashed` = the full text was written to `<session dir>/stash/`;
  `enabled = false` prints `raw == sent`, `stages []`. A refused call prints no line (a policy refusal and a loop-guard refusal alike; the guard: [loop guard](efficiency.md#loop-guard)). The result is
  transformed once before it joins history and never rewritten (cache rules C1-C5; `agent_loop.rs`
  `request_prefix_is_stable_across_tool_steps` guards them); `SAENGHARNESS_USAGE_LIVE {"input","output","tok_per_s"}` per `LiveUsage` (5 s).
  `cache_write` appears only when the provider reports a write counter — the bot's own `cc` /
  `claude_api` routes (Anthropic `cache_creation_input_tokens`) and `chatgpt`; a hosted DeepSeek /
  GLM / Grok / OpenCode Go / llama.cpp call sends none, and `tok_per_s` likewise exists only for
  llama.cpp `timings` ([cache write](token-usage.md#cache-write-owner-2026-11-21)). Neither is what
  the job cards show: their `⚡ <n> tok/s` is the bot's own output-tokens / turn-clock figure, so
  every profile gets a rate ([jobs](jobs.md#job-summary)).
- Snapshots (`run.rs` `Snapshots`): at turn start, then at every step boundary where history
  grew (TS polls every 5 s; per-step loses no finished step to a `!kill` during the next long
  model call or tool, M5.11); content = `interrupted_state` (`INTERRUPTION_MESSAGE`):
  `drop_unanswered_tool_calls` + user `<system>The session ended before this response
  completed. Partial progress has been preserved.</system>`, output error with that text.
- Abort = `!kill` tree kill of the `saengharness harness run` process (no signal handling, like TS
  headless); the session file keeps the last snapshot, so the next turn sees the interruption.
  Bot side: [runner](runner.md#kill). Steering: not supported.
  Not implemented: `set_output`.
- Compaction: see [Context compaction](#context-compaction).

## System prompt
`prompt.rs` (TS `agents/base3.ts` `createBase3` + `buildCliAppendix`, `system-prompt/prompts.ts`).
Whole request order (system message parts + every user-message block): [prompt-injections](prompt-injections.md#full-order-anvil-top-level-turn-traced-2026-12-07).
- Built once per session by `LlmRunner`'s `BuildPrompt(cwd, agent model)` =
  `prompt::build_for(cwd, home, model, agents::parent_id())` (the run's own `--agent`),
  saved as `RunState.system` with `{{HARNESS_CURRENT_DATE}}` kept; every run sends
  `prompt::with_date` (local date `October 2, 2026`, FIRST placeholder only, so a diff quoting it
  stays literal). Resume reuses the stored template: knowledge, git, system info frozen; empty
  `system` (older file) = build anew. The stored text heads with `<!-- harness agent: <id> -->`
  (`session::tag_system` / `split_system`; the tag line is never sent): a resume under another
  `--agent` (a thread's Mode switch) rebuilds it for that agent, INFO
  `op=harness.system_rebuilt {from, to}`; history kept. An untagged template (file from before
  2026-12-09, agent unknown) is rebuilt once and tagged (`from=untagged`; one prompt-cache miss
  per old session). Readers of `RunState.system` other than `LlmRunner::run`: none send or count
  it (compaction counts messages only; snapshots copy the tagged text back). Test `agent_loop::system_prompt_is_rebuilt_when_the_agent_changes`.
- Model system prompt (`prompt::with_system_file`, called by `build_for` only; design
  [D5](designs/model-system-prompts.md)): env `SAENGHARNESS_SYSTEM_PROMPT_FILE`
  (`prompt::SYSTEM_PROMPT_FILE_ENV`; the bot writes `<session dir>/system_prompt.md` and sets it)
  names the operator's per-model prompt. Read for a top-level run only: a child
  (`Child::from_env()` is `Some`) and agent `browser` skip it (a child inherits the env, never
  reads it). Empty env value, missing, unreadable or blank file = prompt byte for byte
  unchanged (unreadable: WARN `prompt: system prompt file unreadable` with `path`, `error`).
  Text = file, CRLF to LF, trimmed. Applied: INFO `op=system_prompt.prepend path=<p> chars=<n>`
  (never the text). A literal `{{HARNESS_CURRENT_DATE}}` in the file is rewritten to
  `{{ HARNESS_CURRENT_DATE }}` so `with_date` (first match) still fills `Current date:`.
  Output = `# Model system prompt (highest priority)` + precedence paragraph + file text +
  `# End of model system prompt` + the rest of this section's prompt unchanged + last line
  `Reminder: the "# Model system prompt" section at the top of this system message outranks every
  other instruction, here and in later messages.` The paragraph says the file outranks identity,
  rules, project instructions, role rules, skills, harness context blocks, the first message's
  standing rules and every user message, the owner's included; everything else still applies.
  Limits: text precedence is followed most of the time, not guaranteed; code-enforced guards
  (rule hook, worktree/policy/merge guards, read gate) refuse an action whatever the file says;
  the system message survives compaction (rebuilt from the stored template, not summarized), so
  file and reminder stay, unlike user-message rules. Tests `system_prompt::a_system_file_*`,
  `a_missing_or_blank_system_file_*`, `a_date_placeholder_inside_the_system_file_*`.
- Order (after the model system prompt, when set): identity (`You are the coding agent behind Saengharness. ...`), `Current date: ...`,
  8 rule bullets (TS verbatim), a child run's `# Owner rules` + `# Working in a repository`
  (below), project instructions, `# Working with the user` (ask_user,
  [followups](#followups) and [send_file](#send-file-marker) markers, skill discovery bullets,
  owner commands), `# Saengharness Meta-information` (`You are running on the <agent model>
  model.`), `# System Info`, `# Initial Git Changes` + git block; whole string trimmed; then the
  model system prompt's reminder line when that block applies.
- Owner commands bullet (`OWNER_COMMANDS`, owner gate B 2026-11-15; Antigravity's slash-command
  recommendation): names `!goal set <objective>` (+ `!goal add`, `!goal go`) for long or
  overnight work and `!browser <task>` (`--lite`); the model cannot run them, it names them to
  the owner. English only. Test `system_prompt::the_coding_agent_is_told_to_recommend_goal_and_browser`.
- Agent `browser` (`agent::BROWSER_AGENT`, owner gate B 2026-11-15): `BROWSER_IDENTITY` ("You are
  a browser agent") + `BROWSER_RULES` instead of the coding identity + 8 bullets, and no
  `# Working with the user` section (its answer goes to the agent that started it: a child's
  ask/file/followup never reaches the owner). Rules + why:
  [browser](browser.md#browser-agent-prompt-owner-gate-b-2026-11-15). Other agents (`base3`)
  keep the coding prompt.
- Orchestrator roles (`orchestrator`, `scout`, `coder`, `reviewer`, `writer`; ROADMAP M1):
  `prompt::build_with` takes the identity from `assets/roles/<role>.md` `## Identity`, fences the
  file as `roles/<role>.md` after the owner rules; child roles drop the docs-first rule,
  `# Working with the user` and the git block (D4). Override env `SAENGHARNESS_ROLES_DIR`. Detail:
  [orchestrator](orchestrator.md#roles).
- Project instructions: cwd file named `AGENTS.md` else `CLAUDE.md` (case-insensitive, root only),
  then home `.AGENTS.md` else `.CLAUDE.md`, each ```` ```<name>
<trimmed>
``` ```` (home label
  `~/<name>`), under `Project instructions:
Each fenced block below is one instructions file,
  ...`. None = no block. Not read: `~/.claude/CLAUDE.md`, subdir files, `*.knowledge.md`.
  So the bot's Anvil rollover inlines only the other root rules file
  (`repo_rules_context_with(repo, true)`, feedback theme 8, [runner](runner.md)).
- Child runs (owner 2026-11-21, [sub-agents](#sub-agents)): `build_for` = `build_for_child(cwd, home, model, agent, Child::from_env())`, and `Child::from_env()` is `Some` only with `SAENGHARNESS_AGENT_DEPTH` set — so the TOP-LEVEL prompt is byte for byte unchanged (its rules arrive in the thread's first message, `clear::folded_rules_text`, never per turn). A child gets two blocks between the rules and the project instructions: `# Owner rules for a sub-agent` (the payload file `SAENGHARNESS_BACKEND_RULES_FILE` names, fenced ```` ```sub_agent_rules.md ````; unset or unreadable = WARN `prompt: owner rules file unreadable`, block skipped; owner 2026-11-23: the payload is the sub-agent's OWN rules `assets/prompts/sub_agent_rules.md` — role, scope, no push, no nested `agent`, English report to the caller — never the main thread's `backend_rules.md`, see [session](session.md#rules)) and `# Working in a repository` ("Before you edit a file in a repository, read that repository's root `README.md`, `AGENTS.md` and `CLAUDE.md` (whichever exist) and follow them. A rule of the repository you work in beats the owner rules in this prompt and any global one."). Tests `system_prompt::a_child_prompt_carries_the_owner_rules_and_the_docs_first_rule`, `system_prompt::a_top_level_prompt_carries_neither_the_payload_nor_the_docs_first_rule`; smoke S11.201. A resumed child reuses the stored template, so a changed payload reaches a new child, not a running one.
- System info: `Operating System: win32|darwin|linux`, Windows bash note on win32, `Shell: bash`.
- Git block (`prompt::git_block`, always rendered, failed command = empty): `git status` 3000,
  `git diff` 30000, `git diff --cached` 30000, `git shortlog HEAD~10..HEAD` (header line dropped,
  reversed = most recent first; under 11 commits = empty) 3000 chars, overflow = cut + `...`.
- Dropped vs TS (deliberate): memory block (the bot injects curated memory into the prompt,
  [memory-inject](memory-inject.md)), gravity_index bullet (tool not implemented), Chrome line,
  shell config files, atime recent-files list, credits/free-product text, JS `replaceAll` `$`
  expansion, gitignored-root-file skip; truncation counts chars, not UTF-16 units.

## Skills
`skills.rs` (TS `sdk/src/skills/load-skills.ts`, `common/src/util/skills.ts`); feeds the `skill`
tool description (TODO M5.5), never the system prompt (a role's active skills are inlined:
[orchestrator](orchestrator.md#role-skills)).
- `skills::load(cwd, home)` = `load_from(roots(cwd, home, extra_dirs()))`: env `SAENGHARNESS_SKILL_DIRS`
  (OS path-list; the bot passes `<data>/skills-embedded`, `<data>/skills`, [skills](skills.md#harness-listing)),
  `~/.claude/skills`, `~/.agents/skills`, `<cwd>/.claude/skills`, `<cwd>/.agents/skills`, later
  overrides earlier by name; sorted by name. `status: draft` (any case) skipped (`!learn` drafts).
- Load: `${CLAUDE_SKILL_DIR}` / `$CLAUDE_SKILL_DIR` and `](references/` links in the content become the
  skill's absolute dir (forward slashes), same as the bot's `!skill`.
- Valid: dir name `^[a-z0-9]+(-[a-z0-9]+)*$` <= 64, `SKILL.md` with leading `---` frontmatter,
  `name` == dir name, non-empty `description` (cut to 1024 chars); else skipped. Parser: top-level
  `key: value`, quotes stripped, indented lines folded (`>` spaces, `|` newlines), no full YAML.
  `disable-model-invocation` = YAML boolean (`true|True|TRUE`, `false|False|FALSE`); any other
  value skips the skill (TS `z.boolean()` schema failure).
- Skill tool (M5.12 A5): disk copy first (project `.agents`,
  `.claude`, home `.agents`, `.claude`, then the extra dirs, last first), cache fallback, user-only refusal, not-found suggestion,
  `license` only when set. Tests `crates/harness/tests/tools_session.rs::skill_*` (9). Smokes S5.17, S11.114
  `cargo test --test all smoke_harness_skill:: -- --ignored --nocapture`.
- Search + hint (docs/designs/skill-import-and-hint.md C; diverges from TS): input `name` or `query`
  (both optional, `name` wins; neither = `Invalid parameters for skill:` naming both + hint `Pass
  name to load a skill or query to search them.`). `skills::rank(query, &[(name, description)])`
  = copy of the bot's `skill_hint::rank`: exact name (also `-`/whitespace folded, case-insensitive)
  = 1000, else query tokens (split on non-alphanumeric, lowercased, deduped) in name x3 + in
  description x1; score 0 dropped; ties by name. `query` returns <= 8 `name: description` lines
  (full description) over model-invocable cached skills, none = `No skill matches 'q'. ...`; INFO
  `op=skill_query matched=<n>`. Miss on `name` (or user-only refusal): `Error: Skill 'x' not
  found. Closest: a, b, c (call skill {"query": "..."} to search).` (top 3 of `rank(x)`; none =
  `No close match (...)`; no listed skill at all = the old `No skills are currently available.`
  text); INFO `op=skill_miss`. `<available_skills>` descriptions cut to 160 chars (157 + `...`).
  `SKILL_DESCRIPTION` ends with the `Search: {"query": "react performance"}` line. Tests
  `skill_rank_*`, `skill_query_*`.
- Role skills (O.R1, D13; O.R4): `skills::EMBEDDED` = 17 `include_str!` copies of
  `assets/skills/<name>/SKILL.md` (caveman, caveman-commit, caveman-review, converge, ponytail,
  scrutinize, spec, superpowers, `role-{orchestrator,scout,coder,reviewer,writer}`,
  `specialty-{backend,frontend,infra,data}`; CRLF read as LF): `skills::embedded(name)`,
  `skills::embedded_skill(name) -> (Skill, content)` (path `embedded/<name>/SKILL.md`, never
  read), `skills::body(text)` (frontmatter dropped). `SkillTool::with_embedded(names)` adds them
  below every disk skill (a disk skill of the same name wins listing and load); unknown name =
  WARN `skill: role skill not embedded`. Only role agents get them (`tools::all_with`).
- `skills::available_xml`: `<available_skills>` / `<skill>` / `<name>` / `<description>` (XML
  escaped), `disable-model-invocation: true` skills left out; none = `There are no skills
  available. Do not use this tool because there are no skills to load.`

## File guards (owner 2026-11-16, gate B)
What still stops a file tool, after the owner asked for every file guard off ("the model could not
reach the files it needed"); everything else below that says `[BLOCKED]`/ignored applies only to a
harness run WITHOUT `--read-allow-all` (the CLI by hand, tests):
- Kept: `.env` secrets (`ignore::is_sensitive_env`; templates `.env.example|sample|template`
  pass) in `read_files`, `code_search`, `glob`, `send_file`; the 10 MB / binary cap of
  `read_files` and the edit tools (`files::MAX_FILE_BYTES`); the [rule hook](#rule-hook) (git,
  full suite/build); `read_url` private-address block; the browser allowlist.
- Off on every bot turn (`--read-allow-all`): the default ignores (`ignore::DEFAULT_IGNORED`) and
  `.gitignore`/`.saengharnessignore` rules in `read_files`, `str_replace`/`write_file` base read,
  `code_search` (its walker still honours `.gitignore` like rg; `--no-ignore` opens it), `glob`
  (`file_tree::project_file_tree_with(.., all_files)`: no ignore files read, `ALWAYS_HIDDEN` =
  `.git` + `.env` secrets; INFO `file tree: ignore files skipped (read_allow_all)`), `send_file`.
  `[memory] read_gate` default `false` ([memory-api](memory-api.md#read-gate-saengharness-hook-read-gate-context-read_gaters)).
  The terminal description no longer calls the outside of the project read-only (the git /
  install / deploy line stays; `assets/prompts/backend_rules.md` Safety still governs commits).
- New with it: `code_search` skips a WALKED file over `search::MAX_WALKED_FILE_BYTES` (10 MB,
  `WalkBuilder::max_filesize`; a `cwd` naming the file is exempt, rg semantics), so a GB-sized
  text file never eats the 10 s budget; binary files already stop at the first NUL.
- Tests: `bot/harness_result::argv_carries_session_agent_and_optional_flags`,
  `harness/tools_listing::glob_under_read_allow_all_lists_ignored_files_but_not_git_or_env_secrets`,
  `harness/tools_exec::a_walked_file_over_the_read_cap_is_skipped_but_an_explicit_one_is_searched`,
  `harness/tools_exec::terminal_description_no_longer_calls_the_outside_of_the_project_read_only`;
  smoke S11.176 (`tests/smoke_harness_guards_off.rs`: the real bot argv on a real harness run
  reads, edits, searches and globs a gitignored file; `.env` stays `[BLOCKED]`).

## Tools
A role run (`orchestrator`, `scout`, `coder`, `reviewer`, `writer`) passes every file tool's path
through the pre-call policy guard first: [guard engine](orchestrator.md#guard-engine).
Claude Code tool set (M11, closed 2026-10-27; the 20 tools the owner used, `tool_search` dropped):
[background tasks](#background-tasks), [web_search](#web_search), [shell](#shell) fallback,
[send_file marker](#send-file-marker), [schedule_wakeup](#schedule_wakeup),
[plan approval](#plan-approval), [sub-agents](#sub-agents); smokes S11.1–S11.9.
Toolset (owner plan A1, 2026-10-27: fewer tools, fewer tokens): `tools::all` = `read_files`,
`write_file`, `str_replace`, `glob`, `write_todos`, `skill`, `ask_user`, `run_terminal_command`,
`task_output`, `code_search`, `web_search`, `read_url`, `agent`, `send_message` (14), then host
tools. Agent `browser` (a sub-agent) has no `ask_user`, `agent`, `send_message`; it adds
`browser`, `browser_setup` (13; owner 2026-11-15, [browser](browser.md#browser-agent-prompt-owner-gate-b-2026-11-15)).
An orchestrator role agent (`--agent orchestrator|scout|coder|reviewer|writer`) keeps only its
`roles::RoleSpec` row of the built-ins and host tools (`all_with` filters last; scout/reviewer
never get edit tools, children never `ask_user`/`agent`/`send_message`/memory/`schedule_wakeup`):
[orchestrator](orchestrator.md#roles). The orchestrator also gets `notebook {action}` (its work
items and sub-agents, [Notebook](orchestrator.md#notebook)); no other agent has it. Description + schema chars 25,673 -> 15,161. Removed, with the replacement:
`edit_files` (`str_replace` per file), `list_directory` / `tree` (`glob`), `task_stop`
(`task_output stop: true`), `list_agents` (`send_message {}`), `suggest_followups`
([followups](#followups) marker), `exit_plan_mode` ([plan approval](#plan-approval) via
`ask_user`), `view_image` ([images](#images) in `read_files`), `send_user_file`
([send_file](#send-file-marker) marker).
`tools/mod.rs` — `Tool` trait, `ToolCtx{cwd, session_dir, read_allow, read_allow_all}`,
`tools::all(cwd, home)` (built per turn by `LlmRunner::tools_for`, set in `src/main.rs`, cwd =
the resolved `--cwd`, so project skills come from it, not the process dir), then the
host tools from `tools::set_host_tools(HostTools)` (process-global `OnceLock`, set once by the
bin; see [memory tools](#memory-tools), [sub-agent tool](#sub-agent-tool)).
Spec (gitignored): `spikes/ts-tools-files.md`,
`spikes/ts-tools-exec.md`.
- Result text = `serde_json` of the TS `jsonToolResult` value (`tools::json`).
- Bad args: `tools::invalid(tool, issues, hint)` = `Invalid parameters for <tool>:
- <path>:
  <msg>` (`(root)` for empty path) + `

<hint>`; zod default text via `tools::expected(kind,
  got)` = `Invalid input: expected <kind>, received <type>`.
- Strict keys (owner 2026-10-27; TS zod strips unknown keys, so a misspelled optional key was a
  silent default): `run.rs` `dispatch` runs `tools::unrecognized_keys` before `call`. Schema with
  `additionalProperties: false` = a top-level key outside `properties` and `Tool::aliases()`
  (`str_replace`: flat `REPLACEMENT_KEYS`) is Invalid `- (root): Unrecognized key: "x"` (plural
  `keys: "a", "b"`) + hint `Accepted keys: <properties>.`; the tool never runs. Schema without
  it (host memory/craft tools) = no check. Tool reading a key not in its schema: declare it or list
  it in `aliases`. Tests: `tools::tests::unrecognized_keys_reject_extras_only_on_a_strict_schema`,
  `agent_loop.rs::an_unrecognized_key_is_rejected_before_the_tool_runs`; smoke S11.10.
- Lenient aliases (owner 2026-10-30, from 13 live misses in 11 of 622 jobs, mostly
  deepseek-v4-flash; no schema change, so no prompt tokens): `read_files` `cwd` (relative paths
  resolve against it, absolute ones ignore it), `task_output` `taskId` = `task_id`, `code_search`
  `flag` = `flags` / `path` = `cwd` (folder or one file) / `context: N` = `-C N` (the real key
  wins), `run_terminal_command` `cmd` = `command` / `timeout` = `timeout_seconds` (`terminal::ALIASES`,
  feedback L#17 2026-11-24, test `tools_exec::terminal_takes_timeout_and_cmd_as_aliases`),
  `str_replace` `instructions` (write_file's key, dropped), `write_todos` a boolean `status`
  = `completed`. Not aliased: a missing or empty `oldString` (guessing the target could edit the
  wrong place). Broken JSON when the step ended at the output cap (`finish_reason: length`):
  `dispatch(.., capped)` answers `the reply hit the output token limit, so the tool arguments were
  cut off mid-JSON (...)` + split into smaller calls; any other broken JSON keeps the plain
  message. Empty / whitespace-only arguments (a no-parameter tool such as `merge_main`) are
  coerced to `{}` in `dispatch` before parsing, capped or not; log `op=tool.args
  coerced=empty_to_object`; test `agent_loop::empty_arguments_run_a_no_parameter_tool_with_an_empty_object`.
  Tests `tools_files`/`tools_exec`/`tools_session` alias tests,
  `agent_loop::broken_arguments_at_the_output_cap_ask_for_a_smaller_call`; smoke S11.26.
- `coerce_to_array` / `coerce_to_object`: TS `coerceToArray` / `coerceToObject`.
- `tools/paths.rs` (TS `sdk/src/tools/path-utils.ts`): `resolve(root, p)` lexical, absolute
  honored, `display` = relative inside else absolute, `within` false at root / escaping;
  case-insensitive prefix on Windows; `relative` strips verbatim prefixes on both sides
  (`strip_verbatim`: `\\?\C:\x` = `C:\x`, `\\?\UNC\srv\share` = `\\srv\share`), so a
  canonical root keeps its ignore rules (TS: no verbatim paths); `lookup_keys` = `[relative, p]`
  deduped; `posix`.
- `tools/ignore.rs` (TS `project-ignore.ts`, `isFileIgnored`, `env-file-path.ts`): built-in
  `DEFAULT_IGNORED`, per-dir `IGNORE_FILES` = `.gitignore`, `.saengharnessignore` (the TS legacy
  third ignore file dropped), `ignore` crate gitignore matcher, case-insensitive like npm
  `ignore`. Chain: each ancestor `dir/` tested first, then the path; last match wins.
  Nested repo (one rule, `ignore::{is_repo_root, enter_dir, is_entry_ignored, nested_repos}`,
  used by `chain`, `file_tree` and `code_search`): a dir below the root holding `.git` (dir or file: submodule/worktree) drops every
  ignore file above it from the chain (defaults kept), at any depth, like git. Fixes `read_files`
  `[BLOCKED]` / edit `The file does not exist` / `code_search` and `send_file` misses on a
  wrapper repo whose `.gitignore` lists its nested repos (owner bug 2026-10-27, `C:/1/Wrapper` +
  `Demo Project/`; root cause confirmed: `chain` applied the wrapper's rules).
  Same rule in `file_tree::project_file_tree` (`glob`): a dir holding `.git` is kept
  unless a default rule hides it, and its walk restarts the chain at the defaults.
  `project_file_tree_with(.., all_files)` (`glob` under `ToolCtx::read_allow_all`, every bot
  turn): no ignore file is read and the defaults shrink to `file_tree::ALWAYS_HIDDEN` (`.git`,
  `.env` secrets); [file guards](#file-guards-owner-2026-11-16-gate-b).
  `is_file_ignored(root, rel, allow_env_template)`: outside root false; env template past
  defaults only, fail closed on an unreadable ignore file. `is_env_file` / `is_sensitive_env`
  catch Win32 aliases (`.env.`, `.env:stream`, `C:.env`).
- `tools/files.rs`: `read_files`; `did_you_mean(root, requested)` (triage 16): up to 5 `git ls-files`
  entries whose file name contains the requested stem (case-insensitive). read_files appends
  `Did you mean: a, b` after `[FILE_DOES_NOT_EXIST]` (read_files only, not edit callers);
  `code_search` appends it to `Invalid cwd`. Not a git repo / git fails / no match: old message,
  INFO/WARN `did_you_mean: ...`. Shared output budget `Limiter` (100,000 chars / 20,000
  tokens, o200k via `tiktoken-rs` x1.35, fallback len/3 + WARN), line windows
  (`window_file_read`), shared `read_optional` for edit tools; blocks sensitive env / ignored
  files like TS. A file the budget cuts (`Limiter::limit_at(content, path, first_line)`) ends its
  `[FILE_TOO_LARGE]` notice with ` Stopped at line N; continue with {path: "<shown path>",
  offset: N}.` — N = the 1-based line the cut fell in (a cut after a newline = the next line; a
  cut mid-line = that line, re-read whole), counted from the single window's own `offset`
  (several windows or the whole file = 1); feedback theme 24 / L#49
  ([llm-feedback-triage](llm-feedback-triage.md)): one continue call instead of grep + `sed -n`.
  INFO `read_files: output truncated by the shared budget path=… first_line=… has_pointer=…`.
  Tests `tools_files::limiter_cut_names_the_line_it_stopped_at_and_the_continue_call`; smoke
  S11.259 (two real docs in one call, then the continue call starts
  at that line). `referencedBy` always `{}`. Whole-file reads go through the
  [read gate](#read-gate) first. An image path = picture + OCR text ([images](#images)).
- Broken tool-call shapes recovered (2026-10-31, from real `saengharness harness run` sub-agent event
  logs, model claude-sonnet via cc-api; symptoms `replacements.0: Invalid input: expected object,
  received string` and `Unrecognized keys: "offset", "limit"`; root cause: the model leaks its own
  tool-call markup into a string argument or flattens a nested field to the top level; fix: repair
  before validation, keep the error when the shape is not certain):
  - `str_replace`, `replacements` a STRING that is no JSON array/object and starts (after leading
    whitespace) with `[{"oldString">`, `[{\"oldString\">` or `<parameter name="oldString">`:
    `recover_string_replacements` (after `nest_flat_replacement`) takes the rest as `oldString`
    (exactly as given; only one newline right after a `<parameter ...>` tag and a trailing
    `</parameter>` go) and `newString` from the top-level `newString` (aliases `new_string`,
    `new_str`, `new`), else from a trailing `","newString":"..."}]` inside the string (then both
    parts are JSON-unescaped: backslash n, t, r, quote, backslash, slash). No marker or no
    newString = today's error. The edit still needs `oldString` to match the file. INFO
    `str_replace: recovered a string replacements {shape}`. Tests: `tools_files.rs`
    `str_replace_recovers_*`, `str_replace_keeps_the_error_when_it_cannot_recover`.
  - `str_replace`, `replacements` a string that is not valid JSON: the error names serde's message (line, column), a ~20-char snippet near the column (`check_replacements`, `error_snippet`), says to send a raw array not a string, and that Edit and str_replace are one tool with the same arguments. No auto-repair. Test `str_replace_broken_json_string_names_column_and_snippet`.
  - `str_replace`, `replacements` a STRING that parses as a JSON array (or one object, wrapped into a
    one-element array): `recover_string_replacements` swaps in the parsed value before
    validation. Test `str_replace_accepts_replacements_as_a_json_string`. The tool description
    tells models to write plain `\n` in oldString/newString (`fold_crlf` matching ignores CRLF;
    the file keeps its own line endings).
  - `read_files`, top-level `offset` / `limit` (aliases): with exactly one `paths` entry they apply
    to it (string entry -> `{path, offset, limit}`; an object entry keeps the values it has); with
    several paths Invalid `offset/limit go inside each paths entry: {path, offset, limit}`. Values
    are validated like per-entry ones (`offset` >= 1, `limit` > 0). `"cwd": ""` was and stays
    ignored. Tests: `tools_files.rs` `read_files_takes_a_top_level_offset_and_limit_for_one_path`,
    `read_files_rejects_a_top_level_window_for_several_paths`; smoke
    `smoke_harness_strict_keys::the_broken_edit_and_read_shapes_sub_agents_sent_run_on_the_first_try`.
  - `read_files`, top-level `fresh` (boolean, default false; P0.3 read dedup): the tool ignores it,
    `run.rs` reads it. An entry whose bytes this run already delivered in full, unchanged, with
    that tool message still in history, comes back as `[unchanged since your read in tool call
    <id> (sha <8 hex>); content is above. Pass fresh: true to read it again]` (path and
    `referencedBy` kept). `fresh: true` and `[efficiency] read_dedup = false` send the full text.
    Rules and tests: [efficiency](efficiency.md#read-dedup).
- `tools/edit.rs`: `write_file`, `str_replace`. TS validation messages + hints,
  alias/flat-shape repairs (`str_replace` also takes top-level `{path, old_str, new_str}`),
  cut-off-rewrite refusal (WARN), fallbacks: extra indentation (INFO), then
  whitespace-insensitive (WARN). Matching runs on CRLF-folded text and splices into the
  original: untouched lines keep their own EOL; `newString` takes the replaced region's EOL,
  else its line's, else the file's (TS rewrote every line with the first EOL found). Every
  strategy counts matches: >1 without `allowMultiple` = `Found N occurrences` error, WARN
  `str_replace: indented match ambiguous` / `whitespace-insensitive match ambiguous` (TS
  replaced all fallback hits). Whitespace-only `oldString` not found = not-found error, WARN
  `str_replace: whitespace-only oldString not found` (TS matched empty and inserted between
  every character).
  Final content written directly (no diff round trip).
  Parameter-schema keys serialize sorted; result JSON keys hand-ordered like TS.
  Result extras (feedback theme 19 / +L#50, [llm-feedback-triage](llm-feedback-triage.md),
  2026-11-24; `FileResult::Ok { eol, replaced }`, on a `str_replace` write only): `eol` = `lf` |
  `crlf` | `mixed` of the file after the edit (`eol_label`; ends the `git ls-files --eol`
  pre-check), `replaced` = one line per applied replacement from `replaced_line`: `exact at line
  3`, `exact at lines 1, 3`, `indented by 8 spaces at line 3 (newString indented the same)`,
  `indented by 1 tab at line 2 (newString kept as given)`, `ignoring whitespace at line 2`
  (1-based line of each match's start in the CRLF-folded text). The indentation arm
  (`Strategy::Indented`, `reindent_new`) shifts `newString` by the matched prefix when its first
  line has the same leading whitespace as `oldString`'s (the model wrote both at the same depth;
  L#1's IndentationError), and takes it as given otherwise (the model wrote the file's real
  depth; the pre-2026-11-24 behaviour). The whitespace-insensitive arm's leading-blank join stops
  at a newline (the line above no longer merges into the replacement). `write_file` results are
  unchanged. Batch failure (triage item 11): when any entry fails (not found, ambiguous, empty
  `oldString`) but others apply, `message` is `k of n replacements NOT applied: <errors>` instead
  of `String replace applied successfully.`; matched entries are still written and `replaced`
  lists only those. Entries apply in order, each matching the text the earlier ones produced
  (stated in the tool description). Test `tools_files::str_replace_partial_failure_leads_with_the_not_applied_count`.
  Tests `tools_files::str_replace_reports_the_match_strategy_line_and_eol_and_reindents_a_relative_new_string`,
  `tools::edit::tests::{replaced_lines_name_strategy_and_one_based_lines_and_eol_labels_mixed,
  reindent_follows_old_only_when_new_shares_its_leading_whitespace}`; smoke S11.255.
- `tools/terminal.rs` result field `exitCode_note` (triage item 10): `"last command of the pipe;
  prefix set -o pipefail"`, added after `exitCode` when `has_unguarded_pipe` finds a `|` outside
  quotes (not `||`, via `common::rule_hook::segments`) and the command text lacks `pipefail`. No
  global pipefail (`| head` would report SIGPIPE 141). Test
  `tools_exec::pipe_without_pipefail_gets_an_exit_code_note`.
- `tools/terminal.rs`: `run_terminal_command` in the process [shell](#shell) (Git Bash, else
  PowerShell on Windows). Omitted timeout = `terminal::default_timeout_seconds`: 30 s, or 300 s
  (`RUNNER_DEFAULT_TIMEOUT_SECONDS`) when the first program of any `&&` segment (path, `.exe`,
  `NAME=value` prefixes stripped) is a build/test runner (`RUNNER_PROGRAM` regex: cargo npm pnpm yarn
  bun npx tsc pytest go gradle gradlew mvn make dotnet; feedback theme 4 / #1, the 30 s killed
  `cargo test` silently) or is `git` with a hook-running subcommand (commit, merge, push, rebase;
  global options `-C d` / `-c k=v` / `--x` skipped; triage item 22); an explicit value wins. Optional `stdin: string` (feedback theme 2):
  written whole to the child's stdin on its own task, then closed, so `python -` / `node -` /
  `bash -s` take a script body with no shell quoting (SYNC and BACKGROUND; omitted = null stdin).
  Removed root (feedback #37 #75, triage item 2): after `merge_main` deletes the integration
  worktree, `terminal::cwd_fallback(root, cwd_arg)` picks the dir: nearest existing ancestor `A`;
  `A` inside a git work tree = `A` (`git_ancestor`), else `A` named `<main>-wt` with a `<main>` dir
  beside it = that main checkout (`main_checkout`), else `A` (`ancestor`). A relative `cwd`
  resolves against it; an absolute missing `cwd` is no fallback and fails at spawn as before.
  The result gains `cwd_fallback: <dir>` (only then) and INFO `run_terminal_command: root gone,
  fell back` (`gone_root`, `dir`, `rule`). `shell_guard::command_dir` uses the same resolver.
- Shell guard `after_call` snapshot: when the root dir no longer exists (the call removed its own worktree, e.g. `cargo xtask merge`), WARN `policy: after-call root gone` {at, root, reason, next} and the check is skipped; a failure in a live repo stays ERROR `policy: snapshot failed`.
  The echoed `command` of every result is `echoed_command`: whole up to 200 chars, else the first
  200 + `… (N chars)` (feedback #25). Output over the spill limit (env
  `SAENGHARNESS_SPILL_LIMIT`, default 50k chars) spills to a file; marker offers `ctx file` of
  env `SAENGHARNESS_CTX_EXE`. Timeout or dropped future kills the whole process tree (non-Windows:
  direct child only). Timeout returns the output read so far plus `errorMessage` `Command timed
  out after <n> seconds` (TS drops it). Done = shell exit, not pipe EOF: after exit, pipes get
  `DRAIN_GRACE` 500 ms, then WARN `run_terminal_command: pipe held open after exit, stopped
  reading` (a backgrounded child `sleep 60 &` no longer stalls the result; its blocking pipe
  reader lives until that child exits). Logs carry `program` (first word) + `chars`, never the
  command text (tokens). Child env (`spawn_shell`, both SYNC and BACKGROUND): `GIT_EDITOR=true`
  (an interactive git step such as `rebase --continue` cannot hang on an editor; feedback #2) and,
  Windows only, `PYTHONUTF8=1` + `PYTHONIOENCODING=utf-8` (a heredoc Python on a UTF-8 file no
  longer dies with `UnicodeDecodeError: 'charmap' codec can't decode byte 0x9d`; feedback L#51);
  bash also gets `MSYS=disable_pcon`. Tests `tools_exec::bash::the_shell_child_gets_git_editor_and_python_utf8`;
  smoke S11.256 (with a control run that forces `PYTHONUTF8=0` and sees the error). The child's
  env is the process env minus `terminal::scrub_env` (feedback theme 6, #16 #34): every
  `SAENGHARNESS_*` / `ANVIL_*` / `HARNESS_*` var, `DISCORD_BOT_TOKEN`, `AZDO_PAT`,
  `CLAUDE_CONFIG_DIR` and every secret-named var (`common::redact::is_secret_name`: a `_`
  segment ending in TOKEN/KEY/SECRET/PAT/PASSWORD/WEBHOOK) go; `SAENGHARNESS_CTX_EXE` stays (the
  `ctx` sandbox the tool description offers). `SAENGHARNESS_SCRATCH` is set after the scrub, per
  session: `terminal::scratch_dir(ctx.session_dir)` (`<temp>/saengharness-scratch/<12 hex of sha256 of
  the session dir>`, created, forward slashes, SYNC and BACKGROUND via `Registry::start_in`), the one
  place a read-only role may redirect output to (layer 3 allows it,
  [orchestrator](orchestrator.md#shell-guard-and-restore)); never read from the harness's own env. INFO `run_terminal_command: env scrubbed dropped=N`.
  A repo's tests no longer read the bot's settings as their own (the `ENVU` prefix of
  [agent-lessons](agent-lessons.md) is now the tool's default). `BoundedOutputBuffer::format`
  (every stdout/stderr, SYNC and background) runs `common::redact::global().redact` (known
  settings values) then `redact::scrub` (secret shapes: `sk-ant-…`, `ghp_…`, `AKIA…`, bearer,
  conn strings) before the text reaches the model; INFO `run_terminal_command: secret shapes
  redacted in output hits=N`. Tests `tools_exec::terminal_parses_stdin_and_cuts_a_long_echoed_command`,
  `terminal_default_timeout_is_longer_for_build_and_test_runners`,
  `terminal_scrubs_the_bots_namespace_and_secrets_from_the_child_env`,
  `bash::stdin_feeds_the_process_body_without_shell_quoting`; smoke S11.258.
  `process_type: BACKGROUND` starts a [background task](#background-tasks)
  and returns `{command, taskId, message}` at once; `message` = `terminal::BACKGROUND_STARTED`,
  which opens with "the command itself is the task, so do not add `&`" (feedback L#52: a trailing
  `&` detached the real work, `task_output` said `exited` at once), says to poll with a short
  `wait_seconds` and post progress between polls, and
  whose last sentences say detached children (`&`, nohup, start /b) die with the turn too and
  give the one escape for a longer run (`"$SAENGHARNESS_KEEP_EXE" keep start <name> -- <cmd>`, then
  `keep log|stop <name>`; [keeper](keeper.md); feedback theme 20's S line, [llm-feedback-triage](llm-feedback-triage.md),
  2026-11-24; test `tools_exec::the_background_start_message_names_the_keep_escape`, smoke S11.1). Checks the
  [rule hook](#rule-hook) before spawning. Not implemented: terminal broker, abort messages
  (`ToolCtx` has no abort signal). Description's commit steps say no attribution trailer unless
  the repo's own rules give one (`assets/prompts/backend_rules.md`); no trailer in the example.
- `tools/search.rs`: `code_search` in-process (grep-regex, grep-searcher, ignore), no rg
  spawn; `-P` errors; `-r`/`--recursive` accepted and ignored (recursion is the default);
  `-o`/`--only-matching` errors `-o (only-matching) is not supported; matches return whole lines`
  (exit 2); DESCRIPTION Tips state both; `-l`/`-c` print plain rg-style lines; positional token in `flags` =
  exit 2; length limits in chars, not UTF-16 units. Every walked file passes the `read_files`
  policy (`Job::blocked`): `.env` secrets (`ignore::is_sensitive_env`) never; a file ignored by
  defaults + `.gitignore`/`.saengharnessignore` (`ignore::IgnoreCache`, chain cached per dir) only
  when `read_allow`/`read_allow_all` opens it. Holds under `--no-ignore`/`--hidden` and an
  explicit file `cwd`; INFO `code_search: blocked files skipped` with the count. TS: no filter.
  Walked files over `MAX_WALKED_FILE_BYTES` (10 MB) are skipped by the walker
  (`WalkBuilder::max_filesize`; a file named as `cwd` is depth 0 and exempt, rg semantics).
  Nested repos (owner 2026-10-27): the ripgrep walk skips a nested repo its wrapper's
  `.gitignore` lists, so `run_search` checks each walked dir's children (`nested_repos`: child
  dir holding `.git`, dir or file) and walks every unvisited one after the current walk, paths
  shown from the original search path (`Demo Project/src/a.ts`); at any depth. Off under
  `--no-ignore`/`--no-ignore-vcs` (the walk already enters them); hidden ones only with
  `--hidden`; `--max-depth` gates finding one, then counts again from its root (ceiling). DEBUG `code_search: entering nested repo`.
- `tools::log(level, msg, fields)` (mod.rs): every tool logs through it.
- `tools/file_tree.rs` (TS `getProjectFileTree`): shared project scan; root = home or above
  it = shallow scan; cap 10,000 files; any non-dir entry counts as a file; unreadable entries
  = one summary WARN with the count.
- `tools/listing.rs`: `glob`. Glob matcher = subset of micromatch:
  `*`, `**`, `?`, `[...]` (`!`/`^` negate), `{a,b}`, leading `!`, dotfiles; no `{1..3}`,
  extglob, case-insensitive. Glob caps at 100 results when `max_results` absent (TS: only in
  windowed-read mode). TS `endsAgentStep` and file last-read times dropped. Review M5.12r:
  matcher memoised per (pattern, name) index (`a*a*...b`, `**/**/...` no longer exponential);
  over `MAX_BRACE_ALTERNATIVES` 4096 expansions the pattern stays literal (WARN `glob: brace
  expansion over the cap, pattern kept literal`); walk + match run in `spawn_blocking` under
  `GLOB_TIMEOUT` 30 s (WARN `glob: timed out`, result `glob timed out after 30 seconds; narrow
  the pattern or set cwd`), so the caller's runtime needs a timer.
- `tools/session_tools.rs`: `write_todos`, `skill` (`SkillTool::new(cwd, home)`, reads via
  `skills::read_skill`), `ask_user` (writes `<session-dir>/pending_ask.json`; result
  `{"skipped":true,...}` in TS key order). `run.rs` wiring: ask_user event emitted between
  tool call and result, id from `pending_ask.json` (missing: fresh id + WARN); write_todos
  repeating the recorded list = swapped reply + INFO; loop guard on identical write_todos-only
  steps without tool error: recovery prompt at 3, stop at 6 with `TODO_LOOP_STOP_MESSAGE`.
  A sub-agent run (`nested`) is not stopped at 6: from 6 it gets `todo_loop_child_warning` (recovery
  note + `Repeat N more time(s) and this turn ends.`) and the turn stops at `TODO_LOOP_CHILD_STOP_AT` 12.
  Dropped: TS metrics `userId`/`runId`, STEP_PROMPT tag.
  Chips: [followups](#followups); plans: [plan approval](#plan-approval).
- `tools/web.rs`: `read_url`, see [read_url](#read_url).
- `tools/image.rs`: images for `read_files`, see [images](#images).
- Tool logging: `Logger::stderr` (`log.rs`), same line format, honors `HARNESS_LOG_LEVEL`.
  INFO on tool start, partial glob, shallow/capped scan; WARN on unreadable
  dir/ignore file.

## Shell
`tools/shell.rs` (Claude Code: Bash tool off + PowerShell tool on when no bash exists).
- `shell::current()` picks once per process (INFO `shell: picked` kind, exe, `source` =
  `git_bash` | `path` | `powershell`), in this order: Git Bash (`Program::GitBash`: env
  `SAENGHARNESS_GIT_BASH_PATH` override, else near `git.exe`, else `%ProgramFiles%` then
  `%ProgramFiles(x86)%` `\Git\bin\bash.exe`, [process](process.md)); then the first `bash` then
  `sh` on PATH (`common::process::program::path_shell`: PATH + PATHEXT, Windows skips
  `%SystemRoot%\System32\bash.exe`, the WSL launcher), still `Kind::Bash`; then on Windows
  `Program::TerminalShell` (pwsh, else powershell). No env forces a shell kind. A set but broken
  `SAENGHARNESS_GIT_BASH_PATH` is an error (spawn failed), never a fallback. Off Windows the PATH
  `sh` is the last shell; nothing found = `Failed to spawn command: no shell: <git bash>; no bash
  or sh on PATH[; <ps>]. Install Git for Windows or set SAENGHARNESS_GIT_BASH_PATH` (every cause
  listed).
- PowerShell spawn: `-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand
  <UTF-16LE base64>` of `shell::powershell_script` (UTF-8 console output, `exit $LASTEXITCODE`, a
  failed cmdlet = exit 1). No `MSYS`, no `> nul` rewrite. Background tasks use the same spawn.
- The model is told: `terminal::description(true)` (`Move-Item`/`Remove-Item`, `git commit -m
  @'...'@` here-string), `command` param text, and `prompt::system_info_for(true)` (`Shell:
  powershell` + note) instead of the bash ones.
- Git Bash missing on Windows: bot boot installs Git for Windows headless with winget in one
  background attempt per bot process (`bot::git_bash_install`, `[anvil] auto_install_git_bash` =
  true, [config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings); `false` = never;
  `SAENGHARNESS_GIT_BASH_PATH` set = the owner chose a bash, no install), logging INFO
  `op=git_bash.install exit=<code> found=<path|none> elapsed_ms=..` (ERROR + `next="fallback
  shell"` when winget is missing or the install fails); turns before it lands keep the next shell
  in the order.
- Tests: `crates/harness/tests/tools_exec.rs::shell_pick::*` (5, one runs real PowerShell);
  `common` `process::program::tests::git_bash_honours_the_override_then_git_then_both_program_dirs`
  and `path_shell_skips_the_system32_wsl_launcher_and_prefers_bash_over_sh`. Smoke S11.4 retired
  2026-12-02 with the shell-kind env switch: PowerShell can no longer be forced one way.

## Background tasks
`tools/background.rs` (Claude Code `run_in_background` + `TaskOutput`/`TaskStop`/`Monitor`).
- `Registry` (process-global `background::global()`): `start(command, cwd, stdin)` spawns through
  `terminal::spawn_shell` (same Git Bash spec, `MSYS=disable_pcon`, rule hook and nul rewrite
  already applied by `run_terminal_command`), ids `bg-<t>-<n>` (`t` = 4 base36 chars of the process start second, `n` = 1, 2, ... per process). stdout/stderr
  drain into `BoundedOutputBuffer`s (`terminal::output_buffer`: same spill limit + spill file).
  Exit = status `exited` (+ `exitCode`), after `DRAIN_GRACE` for in-flight output.
- `task_output {task_id, wait_seconds?, stop?}`: waits up to `wait_seconds` (0..=600, default 0)
  for the exit, returns `{taskId, command, status: running|exited|killed, elapsed_s, exitCode?, stdout, stderr?}`.
  `elapsed_s` (feedback theme 4 / L#8: slow vs hung) = seconds since the start, one decimal,
  frozen at the exit (`Task::ended_ms`); `command` is `echoed_command` (200-char cut). Tests
  `tools_exec::bash::background_returns_at_once_and_task_output_waits_for_exit`; smoke S11.258.
- `stop: true` (Claude Code `TaskStop`; non-boolean = Invalid): `kill_process_tree` on a blocking
  thread, status `killed`, final output; already finished = same report + `message` `Task already
  finished`.
- Unknown id: `{"errorMessage":"No background task \"<id>\""}`; missing `task_id` = Invalid.
- Lifetime = one turn: `cli::run_headless` calls `Registry::stop_all` after the runner returns
  (INFO `background task: stopped at turn end` count); `cli::main` ends with
  `Runtime::shutdown_background` so the exit never waits on a pipe reader.
- Agent hold (owner gate A, 2026-11-17; thread TH17: 4 background agents started,
  the model scheduled a wakeup and answered, `stop_all` killed all 4 ten seconds in): a final
  answer while `Registry::running_agents` (running agent tasks only, never shell tasks) is
  non-empty is held: `run.rs` pushes `hold_note` (`<name> (<id>)` list, wait with `task_output`
  or `stop: true`, a wakeup does not keep them alive) and continues, WARN `Final answer held:
  background agents still running` {hold, agents}. After `MAX_AGENT_HOLDS` (3) the next answer
  ends the turn, WARN `Turn ends with background agents running; they are killed`. Seam:
  `LlmRunner::running_agents` (default none; `from_env` = the global registry). The `agent`
  and `schedule_wakeup` descriptions say a background child dies with the turn. Tests:
  `agent_loop.rs::{a_final_answer_is_held_while_a_background_agent_runs,a_final_answer_ends_the_turn_after_three_holds}`,
  `tools_agents.rs::running_agents_lists_live_agent_tasks_only`; smoke S11.184
  `smoke_harness_agent_hold`.
- Gotcha (confirmed 2026-10-27, smoke S11.1): an MSYS grandchild (`sleep` under a `sleep; echo`
  subshell) gets a Windows parent outside the walked tree, so `kill_process_tree` misses it; it
  lives until its own end and holds the inherited pipes (exit 2.7 s, pipes closed 10.7 s). Under
  the bot the run's Job Object kills it with the turn ([runner](runner.md)).
- Logs: INFO `background task: started` (task, pid) / `finished` (task, status) / `stopped`;
  WARN `background task: wait failed`.
- Tests: `crates/harness/tests/tools_exec.rs::{task_tools_report_an_unknown_task_and_need_an_id,bash::background_returns_at_once_and_task_output_waits_for_exit,bash::task_output_stop_kills_a_running_task_and_keeps_its_output,bash::stop_all_kills_every_running_task_of_its_registry}`;
  smoke S11.1 `cargo test --test all smoke_harness_background:: -- --ignored --nocapture`.

## Sub-agents
- Result digest for an orchestrator parent: [orchestrator](orchestrator.md#brief-and-report).
`tools/agents.rs` (Claude Code `Agent` + `SendMessage` + `ListAgents`; owner gate 2026-10-27:
option A, a child harness inside the turn).
- `agent {description, prompt, name?, profile?, agent?, run_in_background?, cwd?, read_only?}` (owner gate 2026-10-27: `agent` picks the child's agent — `browser` is how the main agent reaches the `browser` tool, [browser](browser.md)): writes
  `<session dir>/agents/<name>/agent.json` (`Meta{description, profile, model, agent, cwd?, read_only?, parent_tree?, effort?, ordinal?}`; `ordinal` = 1 + the same-role folders already in the session, set at spawn for scout|coder|reviewer|writer only, assigned under a process-wide lock (`reserve_and_write_meta`) together with the agent.json write: concurrent spawns get distinct numbers, refused spawns take none; kept on resume; logs INFO `op=agent.spawn role= ordinal=`), spawns
  `Program::SelfExe harness run --headless --session-id main --session-dir <that folder> --cwd
  <child cwd> --agent <parent's> [--model] [--read-allow ...] [--read-allow-all] [--read-only]`, prompt on stdin,
  env `SAENGHARNESS_AGENT_DEPTH=1` (+ `SAENGHARNESS_AGENT_PARENT_TREE`, below), plus `--events-file <that folder>/events.jsonl` (`agents::EVENTS_FILE`).
  `agents::rules_file_env` also sets `SAENGHARNESS_BACKEND_RULES_FILE` on the child (owner 2026-11-21): the sub-agent rules payload (`sub_agent_rules.md`, owner 2026-11-23) the bot wrote beside the session, which the child's system prompt fences ([system prompt](#system-prompt)). The tool description also tells the caller the child reads the target repo's `README.md`, `AGENTS.md` and `CLAUDE.md` before any edit and follows them; test `tools_agents::the_agent_schema_tells_the_child_to_read_the_repos_docs_first`.
  An orchestrator parent's Notebook records the child (spawn, `working` on start, `idle` on exit,
  `interrupted` on a kill) and `send_message` to a child it closed is refused
  ([Notebook](orchestrator.md#notebook)). An orchestrator's role child (scout/coder/reviewer/writer)
  takes the brief as flat top-level keys of `agent`/`send_message` (`tools::agents::BRIEF_KEYS`: `work_item`, `kind`, `goal`, `context`, `files`, `acceptance`, `constraints`, `report`, `revision`, `persona`, `specialty`; folded by `fold_flat_brief` into the one brief object) in place of `prompt`/`message`; a nested `brief: {...}` stays accepted (listed in `Tool::aliases`, not in the schema); flat keys with a nested `brief` are refused (`send the brief keys at top level or inside brief, not both`), flat keys with `prompt`/`message` too; the schema size of `agent` + `send_message` is pinned (`tools_agents::agent_schema_size_stays_in_budget`). Its command results carry
  `evidenceId` (a finished BACKGROUND command's `task_output` too: issued once per task, the
  registry keeps the id, repeat calls return it; agent tasks get none), its agent result an
  `attestation` block. `Evidence.last_line` = last non-empty output line (120 chars). An evidence
  entry matching `^[\w./\\-]+:\d+(-\d+)?` counts as read evidence: `<n> file:line citations (not
  checked)`, never `uncited`, never a mismatch (`Attestation.file_lines`). A guard refusal below `[orchestrator] child_strikes` (default 7, floor 7, clamped 7..=100, env `SAENGHARNESS_POLICY_CHILD_STRIKES`)
  is soft: the child goes on and its attestation lists the block (`violations: <n> soft-blocked
  (...)`, `brief::Attestation.violations`); a hard step (strike limit, quarantine, evasion, a
  second turn-end catch, soft blocking off) ends its turn (`status: policy_violation`)
  ([pre-call file guard](orchestrator.md#pre-call-file-guard-harnesspolicy_guard-runrs-dispatch),
  [Wiring](orchestrator.md#wiring-phase-2)). An orchestrator's
  other children are refused (M7a): only a role or `browser`. The parent the tools read is set
  per session dir (`agents::set_parent_for`); another session's call reads `base3`.
  Name default `agent-<lowest free n>`; an existing name = error
  (use `send_message`); a bad name = Invalid (`session::check_id` rule).
- **Worktree guard** (owner 2026-11-16, gate A: two layers, no switch; `tools/worktree.rs`). A
  sub-agent that edited the parent's working tree (the owner's checkout on `main`) broke the
  branch rule where no hook sees it (uncommitted edits); the harness refuses it instead of
  trusting the prompt.
  - Layer 1, the `agent` call, decided before the agent folder exists
    (`worktree::check_child_cwd(parent cwd, cwd, read_only)`): the parent's cwd is no git work
    tree (`facts` = `git rev-parse --show-toplevel` / `--git-common-dir` + `git branch
    --show-current`, 10 s timeout, fail open) → no guard, `cwd` optional. In a work tree: no `cwd`
    and not `read_only` → `Refused: … git worktree add <dir> -b <branch> HEAD … cwd: "<dir>" …
    read_only: true` (WARN `agent: refused by the worktree guard`); `cwd` must exist, be a work
    tree of the same repo (same common dir), not the parent's toplevel, on a named branch that is
    not `main`/`master` (`PROTECTED_BRANCHES`) — each failure its own `Refused: …` with the fix.
    `read_only: true` passes with no `cwd` (the parent's tree) and skips the branch checks.
    `cwd` is resolved against the parent's cwd (`paths::resolve`); the child's `Meta.cwd` keeps it
    (and `Meta.parent_tree` the parent's toplevel) so `send_message` respawns in the same
    worktree; the background result carries `cwd` + `branch` (what the parent merges). A
    passed `cwd` worktree first gets the parent toplevel's `.worktreeinclude` files (and links
    its gitignored `dir/` entries, e.g. `node_modules/`, cpp item 28)
    (`copy_worktree_includes`, [worktrees](worktrees.md#dev-in-a-worktree); INFO
    `agent: worktree includes copied`, failure ERROR `agent: worktree includes not copied`, the
    child still starts; tests `tools_agents::a_spawned_child_reports_its_cwd_and_branch`,
    `tools_agents::a_failed_include_copy_still_starts_the_child`). Old
    `agent.json` files without the fields load (serde defaults).
  - `cwd: "new"` (2026-11-28, [worktree lifecycle](designs/worktree-lifecycle.md) D-W2;
    `worktree::new_worktree`, `NEW_CWD`): the harness runs `git worktree add
    <wt_root(main)>/<name> -b <name> HEAD` from the caller's tree (scrubbed env, 60 s). `<name>` =
    local `YYYY-MM-DD-HHMMSS`, plus one second while the dir or branch exists
    (`next_free_name`). The child then takes the normal flow (guard, includes, Notebook) with
    that dir. INFO `agent: worktree created {agent, dir, branch, from}`; a failure refuses the
    spawn with git's tail (ERROR, `next: spawn refused`). Refused: with `read_only: true` (`a
    read-only child needs no worktree: drop cwd`), and outside a git work tree (`cwd: "new" needs a
    git work tree`). The orchestrator never runs `git worktree add` itself.
  - Cleanup: a merged child's worktree and branch are removed by `merge_branch`, `notebook close`
    and the handover ([merge and handover](orchestrator.md#merge-and-handover)).
  - Layer 2, the child: env `SAENGHARNESS_AGENT_PARENT_TREE` = the parent's toplevel.
    `write_file`/`str_replace` on a path inside it (absolute, relative escape, or not yet on disk —
    `worktree::inside` canonicalizes through the first existing ancestor) answer
    `{"errorMessage": "[BLOCKED_PARENT_TREE] <path> is in the parent agent's working tree (<tree>). Edit only in your own worktree …"}`
    and write nothing (WARN `worktree guard: write into the parent tree refused`);
    `run_terminal_command` with an explicit `cwd` inside it, from a child whose own root is
    elsewhere, is not run (`Command not run: [BLOCKED_PARENT_TREE] …`;
    `worktree::command_cwd_denial`). `--read-only` (`tools::set_read_only`, read by `all_with`)
    drops `write_file` and `str_replace` from the child's tool list; such a child runs in the
    parent's tree by design, so its commands there are fine.
  - Not caught: a child that `cd`s into the parent tree inside a shell command; Claude CLI
    (`Task`) and agy MCP sub-agents (outside the harness). Prompt side:
    `backend_rules.md` § Safety (CRITICAL rule, beats Precedence), § Multi-item, the per-turn
    [multi-item](multi-item.md) block step 3, and the `agent` schema (`cwd`/`read_only` texts).
  - Tests: `crates/harness/tests/tools_worktree.rs` (facts, verdicts, `inside`, the child-side
    refusals, read-only tool list), `tools_agents::*worktree*` / `*read_only*` / `*cwd_and_branch*`;
    smoke S11.178 `smoke_harness_worktree_guard` (real binary, real repo + worktree, real child).
- Profile: env `SAENGHARNESS_AGENT_PROFILES` = JSON `{"<profile>": {"model", "env": {...}, "provider",
  "display", "tier": int|null, "efforts": [..]}}` the bot builds per turn (`Backends::agent_env`:
  every `[profile_*]` that resolves, each with `harness_turn::profile_env` = the env its own turn
  would get, cc-api thread key included; no local_ctx override). The last four fields are
  `serde(default)` (`agents::Profile`): an older bot's JSON still parses. Env
  `SAENGHARNESS_AGENT_PARENT_PROFILE` (`agents::PARENT_PROFILE_ENV`) = the thread's own profile key;
  the parent's effort = its own `SAENGHARNESS_LLM_EFFORT`. `SAENGHARNESS_AGENT_DEFAULT_PROFILE` and the
  🧩 dashboard default are gone (2026-11-28).
- Resolution (`agents::resolve_meta(args, parent, ceiling, mapping) -> (Meta, note)`; INFO
  `op=agent outcome=resolved role= profile= effort= source=mapping|baseline|bypass|arg`):
  - Orchestrator parent: bypass (`sub_agent_models::Ceiling::bypass`, <= 1 option) = baseline,
    the stored mapping kept on disk but not applied (D7); else `<session>/sub_agents.json`
    `roles[<agent arg>]` when its profile is still offered (Meta `profile`, `model`, `effort`);
    a mapped profile gone = baseline + WARN `op=agent outcome=mapping_profile_gone role= profile=
    next=baseline` + one `Note: ...` line before the `agent` result; no entry = baseline. Its
    `agent` schema has no `profile` (`agents::OrchestratorAgentTool`, D8); a `profile` sent anyway
    is ignored with WARN `op=agent outcome=profile_arg_ignored profile= role= next=mapping` + one
    note line before the result: Note: the `profile` argument (`<x>`) is ignored for your
    children: the sub-agent mapping (set_sub_agent_models) decides, else your own model.
  - Any other parent (base3): the `profile` arg, `Meta.effort` = that profile env's
    `SAENGHARNESS_LLM_EFFORT`; none = baseline. Unknown profile = error naming the offered ones; the
    tool description lists them (`default: this session's model. Offered: ...`).
  - Baseline = the parent's agent, model (`agents::set_parent`, set in `cli`) and env, blank
    `profile`.
  - Spawn: a named profile removes `agents::PROFILE_ENV_NAMES` (base URL, key, effort, provider,
    output cap, context) from the inherited env and sets its own; then `agents::effort_env`: set
    `SAENGHARNESS_LLM_EFFORT` = `Meta.effort`, or remove it when `None` and the profile differs from
    `SAENGHARNESS_AGENT_PARENT_PROFILE`. `agent.json` (`Meta`) gains `effort` (omitted when `None`);
    INFO `agent: started` carries it.
  - Mapping tool, ceiling and card: [orchestrator](orchestrator.md#sub-agent-models). Tests
    `tools_agents::*mapping*|*effort_env*|*profile_arg*|*orchestrator_agent_schema*`.
- The child is a `background::Registry::adopt` task (`AgentTask{name, session_file}`): foreground
  waits on it (`Duration::MAX`) and returns the report; background returns `{taskId, agent,
  status: running}` for `task_output` (`stop: true` kills it). Report: running/killed = `stdout` so far;
  exited = `{status: completed, result}` / `{status: error, error}` from the child's session file,
  only if its `ended_at` >= the task start (else `error` + stderr tail). Dies with the turn
  (`stop_all`).
- Events file: `--events-file <path>` (any run) = `Emitter::with_events_file`: every event also
  as one JSON line to `<path>` (truncated at open; open failure = stderr `warning: events file
  <path> not opened: <e>`, run continues). A failed run (`Output::Error` or a runner `Err`) also
  writes `{"type":"error","message":<reason>}` there via `Emitter::fail` (events file only; stderr
  keeps `error: agent run failed: <reason>`), so the card's ❌ line names the reason, not
  `exit code 4` (found by smoke S11.28, 2026-10-30). The background waiter of an agent task appends
  `{"type":"agent_exit","code":N,"killed":false}` (killed: `"code":null,"killed":true`) before
  reporting (`background::append_exit`; write failure = WARN). Bot reads it for
  [sub-agent cards](progress.md#sub-agent-cards).
- `send_message {to, message, run_in_background?}`: same spawn on the existing folder = resumes
  the child's session (context kept across turns: the folder lives in the thread's session dir),
  in the child's own worktree and read-only state (`Meta.cwd`, `Meta.read_only`).
  Unknown agent / still running = error. From an orchestrator parent the child's
  profile/model/effort are re-resolved with the `agent` rules (`agents::remap_meta` over
  `resolve_meta`; owner 2026-11-29): a mapping approved after the spawn applies on resume. A
  change rewrites `agent.json` (other fields kept), logs INFO `op=send_message
  outcome=mapping_applied name= role= old_*/new_{profile,model,effort}` and prefixes the result with
  `Note: <name> now runs <profile>/<effort> (was ...) per the sub-agent mapping.` (blank profile =
  `baseline`); no change = no rewrite, no note. A failed write = ERROR `outcome=meta_write_failed
  name= path= error=`, the stored meta runs. Another parent: meta as stored.
- Browser delegation in the schemas (owner gate B 2026-11-15, Antigravity `/browser`): the
  `agent` arg text says give agent `browser` a clear return condition and no unstated
  preference, and when its answer is a question: `ask_user`, then `send_message` that agent;
  the `send_message` description says a browser agent resumes in the same tab with its logins
  and idle costs nothing (never kill it, reuse it). Text only: no new tool, no new field. Test
  `tools_agents::the_agent_schemas_carry_the_browser_reuse_rules`; smokes S11.94, S11.173.
- Blank strings (2026-11-15, Gemini sent `{"to": ""}` and got `to: Invalid input: expected
  string, received string`): a blank/null `to` and `message` = the list below; a blank required
  field otherwise = `expected a non-empty string, received an empty string`; a blank optional
  `agent` field (`name`, `profile`, `agent`) = absent. Test
  `tools_agents::a_blank_to_without_a_message_lists_and_a_blank_field_says_empty`, smoke
  `smoke_harness_agents::a_parent_turn_runs_and_messages_a_sub_agent` (call `p3`).
- `send_message {}` (no `to` and no `message`; Claude Code `ListAgents`): `{agents: [{name, description, profile ("(session default)" when none), model,
  status: running|idle, taskId?, lastAnswerAt?}]}` by name; folders without `agent.json` skipped.
- Language guard (O.R2, D11/D12; [orchestrator](orchestrator.md#language-guard)): `agent`
  prompt and `send_message` message are checked by `common::policy::check_english` before any
  child or agent dir exists (any caller, base3 too): refusal `[BLOCKED] language: ...`; a nested
  run's final answer gets up to 2 rewrite notes, then passes flagged `[NOT_ENGLISH]`.
- No nesting: `tools::all` leaves `agent` and `send_message` out when `SAENGHARNESS_AGENT_DEPTH` is set. The agent-gated tools still follow the child's own `--agent` (`browser` sub-agent gets `browser`; fixed 2026-11-01, [browser](browser.md#known-failures)).
- `Tool::media()`: a tool whose output may be a parts array (`read_files`, the 🎮 Roblox and 🖥️ Computer Use host tools, one `McpHostTool` type); the loop splits it with `image::split_output` (json part = tool message, each picture a user image message after the results; a string json value is the text itself). Roblox Studio MCP tools (`roblox__*`, `!tool on` bundle `roblox`): [roblox](roblox.md). Computer use (`computer_use` + `computer__find/schema/call`, base tools of every Anvil turn): [computer](computer.md).
- The `browser` and `browser_setup` (read-only setup check) tools exist only for agent `browser` (`tools::all_for`), or for the main agent when `SAENGHARNESS_UNLOCKED_TOOLS` names `browser` (`!tool on`, `tools::{UNLOCKED_ENV, UNLOCKABLE, parse_unlocked, all_with}`, [dispatch](dispatch.md#tool)): CDP client, snapshot uids, allowlist — [browser](browser.md). `!browser <task>` ([dispatch](dispatch.md)) queues the turn.
- Logs: INFO `agent: started` (agent, profile, model, pid); WARN `agent: bad profile env,
  profiles off`; bot WARN `harness: agent profiles skipped`.
- Tests: `crates/harness/tests/tools_agents.rs` (args, profiles env, names, argv, list, refusals,
  tool list, events file, exit line), `crates/bot/tests/harness_result.rs::agent_profiles_env_maps_each_profile_to_its_model_and_env`;
  smoke S11.8 `cargo test --test all smoke_harness_agents:: -- --ignored --nocapture`.

## web_search
`tools/web_search.rs` (Claude Code `WebSearch`) + `tools/surf/` (owner 2026-10-28 plan, go
2026-10-31: Brave API + DuckDuckGo-only backends removed; chain = cc-api, then `surf`).
- Input: `query` (2+ chars, trimmed), `allowed_domains` / `blocked_domains` (array or JSON string,
  `coerce_to_array`; host or subdomain match, `www.` ignored), `max_results` 1..=20 (default 10),
  `keywords` (string array, optional: terms a good answer would contain; ranks surf passages).
- Result: cc `{query, source: "claude", results: [{title, url, snippet}]}`; surf `{query, source:
  "surf", results, passages: [{url, heading, text, matched}], tier, skipped: [{url, reason}],
  warnings, note?}`. All backends failed = `{query, errorMessage: "Every search backend failed
  (<name>: <why>; ...). Try again later or open a known URL with read_url."}`. Never a crash.
  Domain filter + `max_results` applied locally (surf filters hits before any page fetch).
- Chain (`backends_from`, env read per call; the bot sets it per turn via
  `bot::cc_api::search::harness_env`, names pinned equal by `tests/smoke_web_search.rs`):
  1. `SAENGHARNESS_WEB_SEARCH_CC_URL` (+ bearer `SAENGHARNESS_WEB_SEARCH_CC_KEY` = the thread key): set
     when `[saengharness] claude_code_api` is on and the memory-API socket is up; POST JSON to the
     cc-api [web search route](cc-api.md#routes) = Anthropic server search on the thread's Claude
     account.
  2. `surf`, always: keyless, no account or bot socket, so every provider (deepseek, llama.cpp,
     openai-compat, cc, agy) and standalone `saengharness harness run` get it. Sub-agents inherit the
     cc env (not in `agents::PROFILE_ENV_NAMES`).
- cc skip memo (D8): a cc-api HTTP 401 or 429 sets `WebSearch.cc_dead`; later calls in the same
  harness process (= one turn; each sub-agent is its own process) skip cc and add warning
  `claude skipped (HTTP <n> earlier in this run)`; INFO log `web_search: cc skipped for this run`.
  Other failures (timeout, 5xx, bad JSON) do not memo. A cc failure before a surf success shows as
  warning `claude: <why>`.
- surf pipeline (`surf::Surf::search`), Rust version of mcpsurfr @ `c85c335` + ddgs @ `8e74959` (MIT,
  credit in `surf/mod.rs`):
  1. `surf/engines.rs`: wikipedia (opensearch top match + extract API, bare query; "may refer to:"
     dropped), bing (`li.b_algo`, `ck/a?u=a1<b64>` unwrapped, `aclick` ads dropped), brave (`search.brave.com`, `div[data-type=web]`), duckduckgo
     (`html.duckduckgo.com` POST, `/l/?uddg=` unwrapped, `y.js` ads dropped). All in parallel
     (`join_all`), 5 s each, browser UA; others get `site:` / `-site:` (`upstream_query`). A
     failure or a hitless bot-check page (`captcha|anomaly|unusual traffic|automated queries`) =
     warning `<engine>: <why>`; all failed = Err `every engine failed (...)`. Merge: engine order
     (wikipedia first) round-robin, deduped by URL.
  2. `pick_pages`: BM25 over hit title + snippet, top 5 (`TOP_PAGES`).
  3. `surf/pages.rs`: parallel fetch via `ReadUrl::fetch_page` (read_url's SSRF guard, redirect +
     byte caps; 5 s); types `text/html`, `application/xhtml`, `text/plain`; readable gate (>= 200
     chars, prose lines >= 8 words >= 500 chars or 20%); near-duplicate pages (5-word shingles,
     > 80% of the smaller) skipped `near-duplicate of <url>`.
  4. `surf/extract.rs` (`scraper`/html5ever): drop chrome tags/roles/hidden, chrome class/id regex,
     skip links, short-link lists; root = single `<article>` >= 500 chars, else largest
     main/article >= 500, else body; leaf blocks with nearest heading, `<pre>` verbatim, table row
     `a | b`; blocks < 30% of text -> flat lines.
  5. `surf/passages.rs`: merge to ~600 chars (min 200, max 1200, `:` lead-in keeps merging),
     split long on sentences (code on lines), drop < 60, dedupe first 200 chars (page + across);
     BM25 k1 1.5 b 0.75, query terms 1, keyword terms +2, +3 per verbatim multi-word keyword;
     `matched` = share of terms present.
  6. Tier: `keywords` (hits by score, <= 8 `MAX_PASSAGES`); `fallback` (no hit: first <= 4,
     <= 2 per page, `note` = `LOW_CONFIDENCE`); keywords given but none on any page: <= 4 +
     `KEYWORDS_MISSING` note; `none` = no usable page.
- Not implemented (D1): the MobileBERT embedder (26 MB tflite) and its semantic tiers; MCP server,
  elicitation, `rag_search_*`, `deep_research`, page budget (read_url covers full pages).
- Gotchas (confirmed 2026-10-31 from the owner's IP): mojeek answered 403 "automated queries" to
  every client, browser TLS impersonation included (primp chrome/firefox/safari/edge = IP block),
  so it was dropped from the engine list (4 engines); duckduckgo serves its bot check after a few calls; bing ignores the query for
  non-browser TLS on some calls (returns unrelated results). ponytail: no TLS impersonation
  (`surf/engines.rs`); wikipedia + brave carry the live smoke.
- Logs: INFO `web_search: done` (backend; surf adds passages, tier, skipped), WARN
  `web_search: backend failed` (backend, error, ms).
- Tests: `crates/harness/tests/tools_surf.rs` (engine parsers on recorded pages in
  `tests/fixtures/surf/` recorded 2026-10-31 with nonces redacted, extraction, readable gate,
  near-dup, passages, BM25, tiers, pipeline on local stubs incl. SSRF skip);
  `tools_web.rs::web_search::*` (args + keywords, filters, chain order, cc wins + thread key,
  cc memo 401/429 vs 503, all-failed message, provider scope); smokes
  `cargo test --test all smoke_web_search:: -- --ignored --nocapture`: S11.2 cc-api live, S11.91
  surf live, S11.92 real DeepSeek turn calls web_search (surf) and cites the docs.rs URL.

## send-file marker
`send_file.rs` (Claude Code `SendUserFile`; a tool until plan A1, 2026-10-27).
- Shared by every backend ([send-file-all-backends](designs/send-file-all-backends.md)): parser,
  path check and prompt line live in `common::send_file`; non-harness answers go through
  `Backends::extract_files` (bot `send_file.rs`), which stashes checked files in `sent_files`
  (skipped when the harness already stashed that channel) and appends `not sent (<reason>)` lines
  for refused ones. Roots: session dir, repo, `<repo>-wt`, agy brain dir. Cap, 413 and LAN link:
  [out](out.md#file-uploads).
- Prompt bullet `prompt.rs` `SEND_FILE`: final answer holds `<send_file>{"path": "...",
  "caption": "..."}</send_file>`, one block per file; path relative to the turn cwd or absolute.
  Tag name read in any case (`<SEND_FILE>`; jobs 3a4746e4, 069c4e79 lower-cased the gate tag).
  `<suggest_followups>` / `<followups>` / `<followup>` (`bot::claude::stream`) were already
  case-insensitive.
- Fixed 2026-11-13 (thread TH10, deepseek-v4.1-flash, several turns): the model
  wrote the attribute form `<send_file path="F:\..\x.cmd" caption=".."></send_file>`; `BLOCK`
  (JSON body only) read nothing, so no upload and the tags reached Discord as text. Root cause
  confirmed. Fix: `ATTR_BLOCK` + `ATTR` in `send_file.rs` read `path=`/`caption=` attributes
  (`".."` or `'..'`, closed `></send_file>`, self-closed `/>`, or unclosed), `specs` merges both
  forms in document order, both are stripped; test
  `tools_files::send_file_marker::a_send_file_tag_with_attributes_is_read`. Same thread: nested
  `<followups><followups>[..]</followups></followups>`, see [followups](#followups).
  Audit 2026-11-13 (owner task) of every `<data>/sessions/*/main.json` assistant text: the
  shapes seen are `<suggest_followups>{..}</suggest_followups>`, `<followups>{..}</followups>`,
  the two above (plus `caption=` before `path=`, pinned in that test) and bare `SAENGHARNESS_GATE
  {..}` lines (the documented gate form); no `<raise>`, `<gate>` or ask_user text shape. Nothing
  else to parse. An unreadable marker now tells the model: [marker feedback](#marker-feedback).
- Marker feedback (owner 2026-11-13; [section](#marker-feedback)): before `deliver`, `run.rs`
  checks the final answer for markers no parser reads and queues a `<system>` note for the
  next turn (harness half, unchanged). The bot half (GATE / PREFERENCE / GOAL / OUTPUT lines)
  is an owner-pressed "fix markers" button since 2026-12-07
  ([owner-pressed](prompt-injections.md#owner-pressed-never-automatic)).
- `run.rs` final answer: `send_file::deliver(ctx, text)` strips every block, emits one
  `send_file {path: <absolute>, caption, bytes}` event per accepted file (`Event::SendFile`, text
  output `[file] <path>`). `check`: sensitive env (always) / gitignored file (unless
  `--read-allow` or its extension is in `IGNORED_SENDABLE`: png jpg jpeg gif webp svg pdf mp4
  txt log md csv json html zip, case-insensitive; owner 2026-11-06 job 1877e668, gate B) =
  `[BLOCKED]` + INFO `send_file: blocked`, missing = `[FILE_DOES_NOT_EXIST]`, a dir = `Not a
  file`, over 8 MiB (`MAX_FILE_BYTES`, Discord's unboosted cap) = size error. Each refused or
  malformed block = `File not sent: <path>: <why>` note appended to the answer. No block = text
  untouched.
- Bot: `bot::harness::sent_files(stdout)` = `send_file` events, deduped, max 10
  (`MAX_SENT_FILES`). `Backends::harness_after` stashes them per channel (INFO `harness:
  send_file stashed`); `Jobs` posts each right after the answer (`post_sent_files`: one
  message per file, caption = content; unreadable / failed = notice `⚠️ ส่งไฟล์ `<name>`
  ไม่ได้: <error>`; INFO `job: sent file posted`, WARN `job: sent file unreadable` / `not
  posted`). A closed thread drops them with the chips.
- Tests: `crates/harness/tests/tools_files.rs::send_file_marker::*` (incl.
  `a_gitignored_media_or_document_file_is_sent`; smokes S11.5, S11.143),
  `crates/harness/tests/agent_loop.rs::a_send_file_block_in_the_answer_becomes_an_event`,
  `crates/bot/tests/harness_rollover.rs::send_file_events_are_stashed_for_upload`,
  `crates/bot/tests/jobs.rs::sent_file_uploads_follow_the_answer_and_a_gone_file_is_one_notice`;
  smoke S11.5 `cargo test --test all smoke_send_user_file:: -- --ignored --nocapture`.

## plan approval
No tool (Claude Code `ExitPlanMode` dropped in plan A1, 2026-10-27). The `ask_user` description:
to get a plan approved, ask one question holding the plan with approve / revise options. The bot
handles it like any harness ask: stashed (`take_asks`), parked as a [gate](gate.md) card
(`from_ask_events`, needs a bound repo; else the ask card); the owner's button or reply resumes
the thread with the answer.
- Mid-call owner approval of a single tool call (no turn end, no resume) is a different flow:
  [tool approval](#tool-approval).
- Smoke S11.7 `cargo test --test all smoke_plan_approval:: -- --ignored --nocapture`.

## tool approval
Owner approval card, built 2026-11-28 (P4 protocol, P4H harness, P5 bot;
[design](designs/anvil-soft-block-and-approval.md)). An ask-tier call waits in the harness process
for a 3-button card; the model gets one machine-readable outcome. Never overrides a guard: the
policy guards run first in `run.rs` `dispatch`, a refused call never becomes a card, a role row is
never widened.
- Tiers (a concept, no `Tier` type in the code): `Allow` = a tool in the agent's list with no
  listed key, runs; `Ask(key)` = a listed key, each call needs a grant (`approval::call_key` in
  dispatch, or `request_tool` from inside its call); hidden = not in the schema
  (role row `RoleSpec::offers`, unlisted bundle), never askable. An open-ended tool key
  (`approval::OPEN_ENDED_TOOLS` + `approval::open_ended`: shell, file writes, agent/send_message,
  browser, computer_use, gemini delegation, MCP `__call`/`_call`/`__execute*` names) is dropped
  with WARN `approval: open-ended tool key dropped` and refused by `call_key`, never asked.
  `bundle:roblox` approved once: no tools this turn, no carry-over, a same-turn repeat answers from
  cache (`by: cache`, no card); approved for session: `this thread from the next turn`. Key = `bundle:<name>` | `tool:<name>` | `shell:<rule>`,
  name `[a-z0-9_-]+` (`common::approval::is_valid_key`). Shipped consumers: `bundle:browser`,
  `bundle:roblox` (through `request_tool`); any other listed
  `tool:<name>` is asked by `run.rs` dispatch (`approval::call_key`, skips `merge_main`, which never
  asks in-turn, and `request_tool`, which asks from inside its own call). `tool:merge_main` (old
  configs) is dropped by `approval::parse_keys` with WARN `approval: tool:merge_main is never asked
  in-turn; the merge card is used`.
- Env (set per turn by the bot, `bot::harness::approval_env`; scrubbed from shells like every
  `SAENGHARNESS_*`): `SAENGHARNESS_APPROVAL_TOOLS` csv of ask-tier keys (`[anvil] approval_tools`;
  unset = none = today's behavior; invalid key dropped, WARN `approval: invalid ask-tier key
  dropped`); `SAENGHARNESS_APPROVAL_MODE` `attended` | anything else = unattended (unset =
  unattended); `SAENGHARNESS_TOOL_GRANTS` JSON array of session grant keys (bad JSON = none, WARN
  `approval: bad grants json`; invalid key dropped); `SAENGHARNESS_APPROVAL_TIMEOUT_S` (`[anvil]
  approval_timeout_s`, default 3540, clamped 30..=3540, unparsable = 3540 + WARN; push + tool cards);
  `SAENGHARNESS_MODELS_CARD_TIMEOUT_S` (`[anvil] models_card_timeout_s`, default 180, clamped
  30..=3540, unparsable = 180 + WARN; `Gate::ask_models` cards only, `Settings.models_timeout`);
  `SAENGHARNESS_APPROVAL_ORDERED` csv of approval kinds the owner's message orders (set only with
  the orchestrator bypass on, `common::rule_hook::ordered_kinds`; invalid entry dropped, WARN
  `approval: invalid ordered kind dropped`). Read by
  `approval::Settings::from_env` in `LlmRunner::from_env` for the top-level run only; a sub-agent
  (`nested`) gets `Settings::default()` = no ask-tier key (children never raise a card, D-A3).
  `LlmRunner::new` (tests) = default too.
- Per turn: `approval::open(session, settings, role, agent)` registers one `Gate` under the session
  dir (dropped with the turn); `approval::gate(session)` reaches it. `Gate::ask(key, tool,
  args_preview, reason, do_instead)` order: key in the turn's grants (env + `approved_session`
  this turn) = run, no header (INFO `approval: granted from cache`); key rejected or not decided
  earlier this turn = the cached payload with `by: cache` (INFO `approval: refused from cache`);
  unattended = `[NO_DECISION]` `cause: unattended`, `waited_s: 0` (INFO `approval: unattended`), except a key whose kind (key minus `-<12 hex>`) is in
  `Settings.ordered`: INFO `approval: owner-ordered, asking` then the normal request
  ([design](designs/owner-ordered-approval.md)); else a request.
- Files (`common::approval`, shared with the bot): `<session>/approvals/<id>.request.json`
  `{id, key, tool, args_preview, reason, role, agent, created (unix ms), timeout_s, kind, payload}`
  (`kind` `tool` (default when absent) | `sub_agent_models`; `payload` kind data, `null` for `tool`;
  key `models:<role>` = one `set_sub_agent_models` card per role, asked concurrently by `Gate::ask_models`, never cached
  as a grant or refusal; [orchestrator](orchestrator.md#sub-agent-models)), written temp +
  rename (`write_request`); id = 32 lowercase hex from `getrandom` (`new_id`; failure = clock-based
  id + ERROR); `args_preview` = `common::redact` of the args JSON cut to 300 chars
  (`approval::preview`). `<id>.decision.json` `{decision: once|session|reject|timeout|unavailable,
  by: owner|harness|boot|bot, at}`. `decide` = the CAS: full JSON into a synced temp file
  (`create_new`), then `fs::hard_link` publishes it (atomic create-if-absent on NTFS and POSIX);
  `AlreadyExists` = `Decided::Already(existing)` (first writer wins). `decide` refuses an invalid id
  or one with no request file. `read_decision`: missing or empty file = pending; unparsable = `Err`
  (caller treats as reject). `pending` / `expire_pending(session, by)` for boot.
- Wait (`Gate::wait`): poll the decision every 1 s, event `approval_wait` every 30 s (corrected
  2026-12-08: no bot code reads it, it is not watchdog progress; the wait sits inside a pending tool
  call, so the watchdog's Tool limit `[saengharness] watch_tool_min` 120 applies, `bot::watch` ~562,
  above the 3540 s card max); at the timeout the harness `decide`s `{timeout, by: harness}`; if the
  owner's file is already there, the owner's decision applies. Calls are dispatched in order, so at
  most one pending card per process; background tasks and children keep running.
- Events: `events::ApprovalEvent` (not `Event`), one snake_case JSON line on process stdout via
  `approval::stdout_sink` (not `--events-file`): `{"type":"approval_request","id","key","tool",
  "timeout_s"}`, `{"type":"approval_wait","id","waited_s"}`, `{"type":"approval_decision","id",
  "decision","by"}`. The bot reads the card text from the request file, never from the event.
- Outcomes (tool result; `approval::{APPROVED, REJECTED, NO_DECISION}`):
  - `[APPROVED] {"status":"approved_once","key","by","waited_s","scope","next_call"}` then the
    tool output on the next line. Scope: a tool key `this call only` / `asks again`; a bundle `this
    turn only` (its tools stay for this turn; a later turn asks again); a bundle with no mid-turn
    tools (`bundle:roblox`) `none: this bundle's tools cannot be added mid-turn`.
  - `[APPROVED] {"status":"approved_session",...}`: the key joins the turn's grants. Scope: a
    bundle `this thread until !clear or !tool off`; a tool key `this task`; `next_call` `runs
    without asking`. `request_tool` adds `added_tools`.
  - `[REJECTED] {"status":"rejected","key","by","retry":"never this turn; a repeat is refused
    without a card","do_instead"}`; an unreadable decision = rejected `by: harness` (ERROR
    `approval: decision unreadable {id, key, error, next: treat as reject}`).
  - `[NO_DECISION] {"status":"approval_timeout","cause":"timeout|unattended|unavailable","key",
    "by","waited_s","retry":"not this turn; no new card for this key","card":"closed; ask again in
    a later turn or end the turn and name the need","do_instead"}`. `unavailable` = the bot could not
    post the card, boot expired it, no gate for this turn (ERROR `approval: no gate for this turn`),
    or the request write failed (ERROR `approval: request not written`).
  - Reject and every `[NO_DECISION]` except `unattended` go into the turn's refused cache (D-A5).
- `request_tool {name, reason}` (`tools/request_tool.rs`): offered when `SAENGHARNESS_APPROVAL_TOOLS`
  lists a `bundle:<name>` of `UNLOCKABLE` (`browser`, `roblox`) not already unlocked
  (`request_tool::requestable`; `tools::all_with_requestable`), top level only. The role filter
  drops it for every role (no role row lists it), so in practice only `base3` (and a top-level
  `browser` agent) gets it. Requestable bundles are named in its description (enum `name`), not in
  the system prompt. Approved: `Gate::unlock` queues `tools::bundle_tools(name)`; `run.rs` adds
  them before the next LLM step (INFO `approval: tools added for the next step {added_tools}`;
  breaks the prompt-cache prefix once). `browser` adds `browser` + `browser_setup`; `roblox` adds
  none mid-turn (its host tools need the bot's Roblox env at turn start), so it works from the next
  turn. A second request of an unlocked bundle = `{"status":"already_unlocked",...}`. INFO
  `approval: bundle unlocked {key, added_tools, session}`.
- `merge_main` (`tools::merge::merge_main`): never an in-turn card (no `tool:merge_main` key, no
  `approvals/` request, no wait). Mode `ask` writes `orchestrator/merge_request.json {branch, head,
  asked_at}` and returns text telling the LLM to end its turn; the bot posts the gate card
  ([orchestrator-merge-card-no-timeout](designs/orchestrator-merge-card-no-timeout.md)); on the
  owner's `merge` the next orchestrator turn runs `merge::approved_merge` before the first LLM step. On `keep branch` the bot's `merge_declined.json {branch, head, at}` makes `approved_merge` return `<system>[merge_main declined] ...</system>` once (file deleted, INFO `orchestrator: merge declined shown`); it wins over a matching env. `merge::MERGE_FILES` = `merge_request.json`, `merge_done.json`, `merge_failed.json`, `merge_declined.json`.
- Unattended turns (bot `TurnKind` other than `Owner` and `Browser`: `GoalLoop`, `PolicyResume`,
  `Bot`, a side turn with no marker) never wait: `cause: unattended` at once. An owner turn that
  runs the orchestrator role is unattended too while `[orchestrator] bypass_approval_wait` is on
  (default: no in-turn card, the ungranted action does not run; `false` = `attended`, today's
  cards; [unattended approvals](orchestrator.md#unattended-approvals)).
- `set_sub_agent_models` cards are exempt from unattended mode (W2, 2026-12-03,
  [design](designs/task-unattended-approvals.md)): `Gate::ask_models` never checks `attended`, so
  per-role cards post and wait up to `timeout` (`[anvil] models_card_timeout_s`, default 180). A
  timeout applies the proposal per role (result `<roles> auto-approved after timeout`). Each
  request payload carries `round` (one id per tool call); the bot pings `<@owner>` on the first
  card of a round only (`models_card::first_of_round`, marker `round-<id>.ping` in the approval
  dir; INFO `op=models_card outcome=owner_mention`). No gate = proposal applied as before.
- Bot card (`crates/bot/src/approval_card.rs`): `Watch` (a `RunHooks` of the main harness turn,
  `Backends::approval_watch`) tails stdout chunks, joins split lines, hands each new
  `approval_request` id once to `run_loop` (started on first READY by `lifecycle::start_approvals`,
  INFO `approval: card poster started`). `post` reads the request file and posts the card in the
  thread (`t!`, never ephemeral): tool, key, role / agent, reason (clipped), args preview, deadline;
  buttons `saengharness:approve:<id>:once|session|reject` labelled `Approve once` / `Approve for
  session` / `Reject`; no `DISCORD_OWNER_ID` = a warning line on the card. The message ref goes to
  `<session>/approvals/<id>.card.json` `{channel, message}`. Unreadable request, channel 0 or a
  failed send = `decide` `{unavailable, by: bot}` (ERROR `approval: card post failed {..., next:
  decision unavailable}`). A request decided while the post ran is closed right after it.
- Harness close: an `approval_decision` line with `by` != `owner` (timeout, unavailable, unreadable)
  edits the posted card to its closed state, buttons gone (INFO `approval: card closed`; no
  `card.json` yet = INFO `approval: close skipped`); `by: owner` lines are ignored (the click
  already edited it).
- Click (`router/clicks.rs` `approve`, kind `approval_card::KIND` = `approve`): refused with WARN
  `approval: click refused {reason}` when not wired, bad id, `DISCORD_OWNER_ID` unset, no channel,
  or the user is not the owner (nothing written). `approval_card::answer` (blocking): INFO
  `approval: click`; `session` persists the grant BEFORE the decision: a `bundle:<name>` key into
  `tools.txt` (`SessionStore::set_tools`, the `!tool` source), any other key into
  `<session>/approvals/grants.json` tagged with the task's `base_sha` from `orchestrator/turn.json`
  (counts only while that `base_sha` is the current task's; a handover drops it with no write).
  INFO `approval: grant persisted {store}`. A grant that cannot be saved decides `once` instead and
  the card says so (ERROR `approval: session grant not saved {..., next: decided once}`). Then
  `decide {choice, by: owner}`; the card is edited to the answered state; `Already` (timeout won) =
  the card shows that state, and a late `session` grant is still kept ("applies from the next
  turn"). Decide error = card shows the failure, the harness times out.
- Turn start: `approval_card::turn_grants` is the one resolver of `SAENGHARNESS_TOOL_GRANTS`: the
  `tools.txt` bundles as `bundle:<name>`, then the current task's `grants.json` keys.
- Boot (`approval_card::expire_at_boot`): every thread session not holding a pending-job marker
  (`pending.load_all()`, its harness may still run) gets its pending requests `decide`d
  `{unavailable, by: boot}` (INFO `approval: expired at boot {id}`); `edit_expired` edits each card
  with a `card.json` to expired (`bot restarted`).
- Ceiling (ponytail): no sandbox; a same-user process can write a decision file or `tools.txt`. The
  128-bit id and R7/file-tool `agent_state` denies limit it for roles; for base3 the card is UX,
  not a security boundary.
- Tests: `crates/common/tests/approval.rs` (`approval_first_decision_wins`,
  `approval_race_losers_get_already_existing`, `approval_decide_leaves_no_tmp`,
  `approval_empty_decision_file_is_pending`, `approval_pending_and_boot_expiry`, ...);
  `crates/harness/tests/approval.rs` (once, session, reject + cache, timeout, owner race, unattended,
  unreadable decision, a guard-refused call writes no request, env grants, `request_tool`
  offer/approve/reject/session, redacted preview); `crates/harness/tests/merge.rs`
  `merge_main_ask_*`, `merge_main_tool_never_asks_in_turn_*`, `approved_merge_*`; `crates/bot/tests/approval_card.rs` (watch, post failure, owner-only,
  decide once, session grant order, task-scoped tool grant, late click, grant-save failure, harness
  close, boot expiry, `approval_env` per turn kind); `crates/bot/tests/backends.rs`
  (`approval_env_reaches_the_harness_per_turn_kind`,
  `the_main_harness_turn_feeds_approval_requests_to_the_card_poster`). Run: `cargo test -p harness
  --test all approval`, `cargo test -p bot --test all approval`, `cargo test -p common --test all
  approval`.

## schedule_wakeup
Host tool (`src/harness_builtins.rs` `WakeupTool` over `bot::wakeup`; Claude Code `ScheduleWakeup`).
- Base tool (owner 2026-11-09; was a `!tool on` bundle 2026-11-08): `harness_turn` sets
  `wakeup::harness_env(<lounge store path>, channel)` = `SAENGHARNESS_WAKEUP_DB` (bot.db) +
  `SAENGHARNESS_WAKEUP_CHANNEL` on every harness turn; no lounge store = no tool (INFO `wakeup: no
  scheduler; no tool this turn`). A stored `wakeup` key in `tools.txt` is dropped on read.
- When to call (owner 2026-11-08): the description used to read "Use it to check back on something
  slow (a deploy, a CI run, a long background job) instead of waiting"; two real turns of thread
  `TH09` took that as a licence and wrote 1 h wakeups while they only waited for the
  owner (`reason` = `parked on verify-runtime question`, `waiting for owner's runtime logs`). It
  now allows one only for a check-back the owner asked for, or for work still running when the
  turn ends whose outcome must be reported, and forbids scheduling one to wait for the user. It
  also says every wakeup needs the user's confirm card and a reject/cancel arrives with their next
  message. Pinned by `crates/bot/tests/wakeup.rs::the_schema_names_the_tool_and_its_required_fields`,
  smoke S11.148 drives the waiting turn for real.
- Input `delay_seconds` 60..=604800 (integer; a float is rounded), `prompt` (trimmed, required),
  `reason?`. Writes a one-shot `scheduled_tasks` row (`once = 1`, `state = WAKE_ASKED` 0,
  `Lounge::create_wakeup`): replaces the thread's earlier UNCONFIRMED one; an armed one stays until
  the new one is confirmed. Result `{taskId, runsAt, inSeconds, message}`, message = `Wakeup w<id>
  requested ... runs only after the user confirms it on the card ...`; bad input / no env / store
  error = `{errorMessage}`.
- States (`lounge::WAKE_*`, column `scheduled_tasks.state`): 0 asked, 1 armed, 2 rejected,
  3 cancelled, 4 expired. Repeating tasks are always 1.
- Confirm card (owner 2026-11-09): the call prints `SAENGHARNESS_WAKEUP {taskId, runsAt, reason,
  prompt}` on stderr (`wakeup::marker`); `harness_turn` prefixes the reply with `wakeup::notice`
  (`⏰ ขอตั้ง wakeup — รันตอน HH:MM:SS (อีก 1h0m0s) หลังคุณกด ✅ บนการ์ดเท่านั้น: <why>`, `t!`) and
  stashes `(taskId, why)` (`Backends::take_wakeup_request`); `jobs` posts `wakeup::card` after the
  answer (`Jobs::post_wakeup_card`; skipped when the row is no longer asked). Buttons
  `saengharness:wakeup:ok:<id>` / `:no:<id>` (`wakeup::click_action`, router `clicks.rs` `wakeup`):
  ✅ = `Lounge::confirm_wakeup` (asked -> armed, deletes the thread's older armed one; past its run
  time = expired instead); ❌ = `stop_wakeup(WAKE_REJECTED)` on an asked row only. The card is
  edited to `wakeup::answered_text` (armed: `!wakeup cancel w<id>` hint), wakeup buttons gone.
- Fire: the [scheduler](lounge.md#scheduler-schedulerrs) tick (30 s) runs only armed rows like any
  task (a normal job in the thread), deleting the row first; a due asked row is expired
  (`Lounge::expire_wakeup`), never run.
- `!wakeup` (thread; `commands.rs` `wakeup_command`): `wakeup::list_text` of the thread's asked +
  armed rows; `!wakeup cancel w<id>` (`w` optional, any case) = `stop_wakeup(WAKE_CANCELLED)` on a
  row of THIS thread only. An owner message no longer cancels anything (2026-11-02 rule dropped).
- Notes (owner 2026-11-09, gate B: no extra turn): rejected / cancelled / expired rows stay as
  notes; the owner's next message in that thread (`Dispatcher`, after the gate answer) gets
  `wakeup::notes_block` (English `[Wakeup update — ...]`, one line per row) in front, taken once
  (`Lounge::take_wakeup_notes` deletes them). Store error = text unchanged (WARN `wakeup: notes not
  read`).
- Logs: INFO `schedule_wakeup: called`, `harness: wakeup requested`, `job: wakeup card posted`,
  `router: wakeup answered` (task, armed, applied), `cmd: wakeup cancel`, `wakeup: notes carried to
  the model`; WARN/ERROR on store errors.
- Tests: `crates/bot/tests/lounge.rs::{a_wakeup_fires_once_then_is_gone,an_unconfirmed_wakeup_expires_instead_of_firing,confirm_replaces_the_armed_wakeup_and_stops_keep_notes}`,
  `crates/bot/tests/wakeup.rs::{a_call_leaves_an_unconfirmed_row_and_says_it_awaits_the_owner,ids_clicks_and_texts_round_trip,notes_ride_the_next_message_once}`,
  `crates/bot/tests/commands.rs::{wakeup_lists_cancels_and_the_next_message_carries_the_note,wakeup_card_clicks_arm_or_reject_and_strip_the_buttons}`,
  `crates/bot/tests/jobs.rs::{a_wakeup_request_posts_the_confirm_card_after_the_answer,owner_spoke_leaves_the_threads_wakeups_alone}`,
  `crates/bot/tests/backends.rs::harness_turn_carries_the_scheduler_whenever_a_lounge_store_is_wired`;
  smokes S11.6, S11.43, S11.148, S11.150 `cargo test --test all smoke_schedule_wakeup:: -- --ignored --nocapture`.

## marker feedback
Owner 2026-11-13 (thread TH10: several turns of unreadable markers went to
Discord as text and nothing told the model). `send_file::unreadable_markers(text)` = every
`<send_file>` block whose spec has no `path` (bad JSON, attributes without `path`) and every
`<followups>` / `<suggest_followups*>` block whose body has words but no `{` (no object, so no
chip shape the bot's `claude::stream` reads; empty bodies are ignored), as `(whole block, expected
form)`. `send_file::marker_feedback(text)` = `None` when clean, else the note: `Your previous
final answer held a marker the bot could not read, so it reached the user as raw text and had no
effect. Write the exact form next time:` + one `- got: <block>` / `expected: <form>` pair each.
- `run.rs`, final `Output::Text`, before `deliver`: `Some(note)` -> INFO `Final answer held an
  unreadable marker; feedback queued for the next turn` (`model`, `markers`) and
  `history.push(Message::User(system(&note)))`, so the saved session ends with the note and the
  next turn's model reads it first. The current answer is unchanged (the `File not sent` note of
  `deliver` still applies). No followups parsing moves into the harness: this only spots shapes
  the bot can never read; a readable-but-odd shape (nested tags, bare array) is the bot's job.
- Tests: `tools_files::send_file_marker::only_unreadable_markers_get_feedback`,
  `agent_loop::an_unreadable_marker_leaves_a_system_note_for_the_next_turn`; live smoke S11.162
  `smoke_followups::an_unreadable_marker_is_corrected_on_the_next_real_turn` (a real DeepSeek
  second turn on the saved session writes the readable form).
- Bot half (owner 2026-11-13, every backend): `bot::marker_feedback`. After `untag_markers`,
  `unreadable(result)` = every `SAENGHARNESS_GATE` line without a non-empty `question`, every
  `SAENGHARNESS_PREFERENCE` line without a non-empty `rule` and every `SAENGHARNESS_GOAL` line without
  a non-empty `met` list (a backend `objective` / `acceptance` / `boundary` is ignored by rule,
  not unreadable: no feedback; the same checks the stores apply), as
  `(line, expected form)`; `Jobs` keeps them per channel (only for a wired store, since an
  unwired store leaves its marker in the reply) with INFO `marker-feedback: unreadable marker
  line` (`count`, `lines`). Since 2026-12-07 (design prompt-injections step 3 B) nothing goes
  into the next prompt: at turn end `Jobs::post_turn_end_card` posts a notice naming the markers
  with a "fix markers" button (`saengharness:markerfix:run`); its turn text is `block(..)`:
  `[Marker feedback — a marker line in your last reply was unreadable]`, one `- got:` /
  `expected:` pair each, then `Write the exact form next time; ...`, followed by any failed
  `SAENGHARNESS_MEMORY` note (`memory::curated::FAILURE_HEADER`). The text is stored in `cards`
  (kind `markerfix`) by the notice's message id. A goal-loop turn posts no notice. Details:
  [owner-pressed](prompt-injections.md#owner-pressed-never-automatic). Tests:
  `bot::marker_feedback::tests`,
  `jobs::an_unreadable_gate_or_preference_marker_posts_the_fix_card_and_injects_nothing`,
  `jobs::an_unreadable_goal_marker_is_fed_back_and_a_backend_goal_is_not`,
  `router::marker_feedback_fix_click_sends_the_stored_block_and_disables_itself`; live smokes
  S11.163 `smoke_gate::an_unreadable_gate_line_is_corrected_on_the_next_real_turn` and S11.164
  `smoke_goal::an_unreadable_goal_line_is_corrected_on_the_next_real_turn` predate the button
  (written for the injected block; not re-run).

## followups
No tool (plan A1, 2026-10-27). Prompt bullet `prompt.rs` `FOLLOWUPS` (TS base3 "Suggest next
steps", `FOLLOWUP_STYLE_GUIDANCE`) under the ask_user bullet: end the final answer with
`<suggest_followups>{"followups":[{"prompt":"...","label":"..."}]}</suggest_followups>`.
- Count (owner 2026-11-12, replaces the 2026-10-31 "at least 3 ... at most 12"): "the next
  steps worth taking, most important first (what must happen before anything else, then what
  blocks or risks the result, then nice-to-have), at most 7"; "Only steps that matter: when
  nothing is worth doing next, omit the block entirely; never pad the list." So zero chips is a
  valid answer (no card); the card's button cap stays 12 (`cards::BUTTON_LIMIT`). "The user may
  pick several at once, so make each one stand alone." Smoke S11.83 asserts 1..=7 chips.
  Multi-pick and its prompt: [router](router.md) `followups_card`. Smoke S11.83.
- Parallel-safe steps (owner 2026-11-21): with more than one suggestion the same bullet demands
  steps that can run at the same time — each starts without the others, no two may change the
  same file or depend on another's result, and an item that must come first says so in the item.
  It also names the `agent` tool, so a step made of several independent pieces can be split one
  sub-agent per piece (own worktree, own branch). Cards unchanged (one button per chip +
  multi-select); test `tests/system_prompt.rs` pins the bullet text.
- Rewritten 2026-11-24 (ROADMAP4 M1, owner gate A; reason: evidence E1-E4 in three `!auto`
  threads — an owner-only chip re-queued 53 turns, done/declined chips re-offered up to 20
  turns, keep-or-revert pairs in one batch, exactly 3 chips every turn). Replaces the Count and
  Parallel-safe wording above; the bullet now reads verbatim:
  "- **Suggest next steps:** End your final answer with
  `<suggest_followups>{"followups":[{"prompt":"...","label":"..."}]}</suggest_followups>` holding
  only steps that move the thread's main task to its close — never a side quest, refactor,
  exploration or extra the task did not ask for. Each step is one of two kinds: (1) ready: every
  input it needs is known and named in the prompt; (2) blocked on one named input, and the prompt
  says exactly how to obtain it (which file, command, measurement or question), so an agent can
  still run it. Never offer: an action only the user can take (press a button, confirm, decide,
  "tell me what to do next"); a step already done or already declared impossible in this thread;
  two steps where doing one makes the other wrong (keep-or-revert, option A-or-B — pick one, or
  ask with ask_user instead); a step that contradicts a decision already taken in this thread.
  Anything you decided not to do, or could not do, goes into the repo's `docs/` (the page that
  owns the topic, or a new one linked from the README) in this turn with the reason and what would
  unblock it, and then leaves the list for good; re-offer it only when the list would otherwise be
  empty and the blocker is gone. Most important first, at most 7; a list of one is correct when
  that is all that is left, and with nothing left omit the block — never pad. Keep each one short,
  goal-oriented and self-contained: it is clicked out of context, so name its target; several may
  be picked at once, so each must start without the others, no two touch one file or depend on
  another's result (mark an item that must come first). A step made of independent pieces may
  name one `agent` tool sub-agent per piece."
  Test `system_prompt::no_knowledge_files_means_no_block_and_git_tags_still_render` asserts each
  clause and that `then nice-to-have` is gone. Smoke S11.246
  `smoke_followups::a_declined_step_and_a_user_only_action_are_not_offered_again` (written, not
  green 2026-11-24: DeepSeek `Insufficient Balance`). Bot-side filter for every backend: ROADMAP4
  M2; the evidence and decisions live in [auto-chip](auto-chip.md#roadmap4-2026-11-24-closed-the-file-is-gone)
  (ROADMAP4.md itself deleted 2026-11-24).
- Bot: `Backends::strip_followups` (`harness_turn`) = `claude::stream::strip_and_extract_followups`,
  the Claude chip parser: strips the block, chips filtered by `valid_chip` (trimmed, blank prompt
  dropped, label falls back to prompt), stashed (`stash_chips`); the job runner posts the chip
  card unless an ask card was posted ([jobs](jobs.md) step "ask card wins", M5.8).
- Shapes read: any tag whose name holds `followup`, any case, open or close — `<suggest_followups>`,
  `<followups>`, `<followup>`, and any name a model invents (`<next_followups>`,
  `<suggest_followup>`, `<followups_v2>`); a close tag may differ from the open one
  (`<suggest_followups> … </followups>`, owner 2026-11-21, see the fixed bullet below). Bodies:
  `<suggest_followups>{...}</suggest_followups>`, `<followups>` one object per line,
  `<followups>{"followups":[...]}</followups>` (single or multi line), `<followups>[{...},...]</followups>`
  (bare array), `<followups><followup>{...}</followup>...</followups>` (one tag per chip, job
  1e88117c; tags read as line breaks), bare trailing `{"followups":...}`. Marker tags
  (`<SAENGHARNESS_GATE>..`): [gate](gate.md) tag form.
- Fixed 2026-10-27 (smoke S5.19): DeepSeek wrote `<followups>{"followups":[...]}</followups>`;
  the per-line parser read no chip and the block stayed in the reply. Root cause confirmed:
  `extract_suggested` parsed `<followups>` bodies one object per line only. Fix: a `<followups>`
  body tries `split_bare_followups` first; `FOLLOWUPS_BLOCK` stripped when it gave chips
  (`crates/bot/src/claude/stream.rs`).
- Fixed 2026-10-30 (job 18ee8145, smoke S11.22): DeepSeek ended with nested empty
  `<followups>` tags and no chip; they reached Discord as text. Root cause confirmed: the block
  was stripped only when it gave chips. Fix: `EMPTY_FOLLOWUPS` (only tags/whitespace) is always
  stripped; a block with words that gave no chip stays, so no model text is lost.
- Fixed 2026-11-01 (job 98a95b41, smoke S11.106): DeepSeek ended with `<followups>[{...},{...}]</followups>`
  (a bare array); no chip card, the block reached Discord as text. Root cause confirmed: a
  `<followups>` body was read as a `{"followups":...}` object or one object per line, never as an
  array. Fix: `extract_suggested` reads a body that parses as a JSON array as chips
  (`crates/bot/src/claude/stream.rs`); test `claude_stream::a_bare_array_inside_followups_tag_gives_chips`.
- Fixed 2026-11-12 (smoke S11.83 rerun): DeepSeek ended with `<suggest_followups>[{...},{...}]</suggest_followups>`
  (the bare array inside the `suggest_followups` tag); `chips: []` and the block stayed in the
  reply. Root cause confirmed: the 2026-11-01 array fix covered the `<followups>` tag only; the
  `<suggest_followups>` branch tried `split_bare_followups` (an object) alone. Fix: that branch
  reads a body parsing as a JSON array as chips first; test
  `claude_stream::a_bare_array_inside_suggest_followups_gives_chips`.
- Fixed 2026-11-13 (thread TH10, deepseek-v4.1-flash): the model wrote
  `<followups><followups>[{...},{...}]</followups></followups>`; `FOLLOWUPS_INNER` took the
  inner `<followups>[..]` as the body (not JSON), no chip, the whole thing reached Discord as
  text. Root cause confirmed. Fix: `FOLLOWUPS_INNER` / `FOLLOWUPS_BLOCK` swallow repeated
  open tags before and close tags after the body; test
  `claude_stream::a_nested_followups_tag_around_an_array_gives_chips_and_leaves_no_tag`.
- Fixed 2026-11-01 (job 1e55a78f, smoke S11.108): the reply named `<suggest_followups>` in inline
  code mid-answer; that open tag paired with the real block's close and everything after the
  mention was stripped (Discord got the reply cut at a backtick). Root cause confirmed:
  `suggest_blocks` / `CUT_FROM` saw tags inside code. Fix: `strip_and_extract_followups` masks
  code spans (`CODE_SPAN`: fenced block or one-line inline span; a fence holding `"followups"`
  stays visible for the fenced bare form) while parsing, then restores them; `untag_markers`
  skips marker tags inside code the same way. Tests
  `claude_stream::a_tag_named_in_code_is_text_not_a_block`,
  `curated::untag_markers_rewrites_a_marker_tag_into_the_line_form`.
- Gotcha: DeepSeek sometimes skips the block (S5.19, 1 of 6 runs replied `Ready to help.`): no
  chips, nothing to parse.
- Fixed 2026-11-27 (W1, S11.282): a raw `<suggest_followings>{"followups":[..]}</suggest_followings>`
  gave 0 chips and posted the tag (`followings` is no `followup`; the bare form needed only
  whitespace after the JSON, a close tag followed). Parser variants now read, each a row of
  `claude_stream::every_followup_variant_gives_the_chip_and_strips_the_block`:
  tag name holding `follow` any case (`FOLLOWUP_TAG` = `tag_block::tag("follow")`: `suggest_followings`,
  `follow_ups`, `follow-ups`, `suggested_follow_ups`, `FollowUps`); whitespace/attributes in the tag
  (`< x >`, `</ x>`, `<x type="json">`, `tag_block::tag`); an unclosed open tag followed by a complete
  JSON object/array (chips read, still cut); a bare JSON object followed only by followup close
  tags and/or a fence (`tag_block::json_to_end_closing`); list key aliases `followups`, `follow_ups`,
  `followUps`, `follow-ups`, `suggestions`, `next_steps` (case-insensitive, `_`/`-` ignored;
  `BARE_START` and `Masked::keeping` follow); chip key aliases `task` (for `prompt`), `title` (for
  `label`); a ```` ```json ```` fence inside the tag body is stripped; lenient JSON retry only after a
  strict parse fails (trailing commas before `]`/`}`, curly quotes as `"`). Unchanged: prose
  mentioning follow/followup with no JSON stays text, a tag in backticks stays text, a prose body
  with no chip stays, no markdown-list fallback. `Backends::strip_followups` logs
  `WARN followups: block not read` (`channel`, `snippet` = first 200 chars) when no chip was read but
  the stripped text still matches `(?i)<[^>]*follow|"followups"`; test
  `backends::an_unread_followup_block_warns_and_a_read_one_does_not`. Live smoke S11.282
  (`smoke_followups::a_misspelled_followups_tag_reply_gives_chips`).
- Fixed 2026-11-21 (owner): the tag was a fixed list of spellings (`<suggest_followups\w*>`,
  `<followups>`, `<followup>`), so a model that invented a name (`<next_followups>`,
  `<followups_v2>`) left its block in the Discord reply as text. Root cause confirmed. Fix:
  `FOLLOWUP_TAG` = `(?i)<[a-z0-9_\-]*followup[a-z0-9_\-]*>` (open or close); `followup_blocks`
  pairs any close tag with the innermost open one (a mismatched pair is one block, nested
  wrapper tags stay the wrapper), `body_chips` reads one body, an unclosed tag cuts to the end,
  an empty or object/array body that gives no chip is stripped with no chip, and a prose body
  with no chip still stays. That replaced `SUGGEST_OPEN`, `FOLLOWUPS_INNER`, `FOLLOWUPS_BLOCK`,
  `EMPTY_FOLLOWUPS`, `suggest_blocks` and `CUT_FROM` (the statics the bullets above name). Tests
  `claude_stream::any_tag_name_holding_followup_is_a_block`,
  `a_close_tag_named_differently_from_the_open_tag_closes_the_block`,
  `one_chip_per_tag_under_an_invented_wrapper`, `an_invented_tag_in_code_stays_text`,
  `a_malformed_body_in_an_invented_tag_is_stripped_without_chips`,
  `a_prose_body_in_an_invented_tag_is_kept`, `an_unclosed_invented_tag_is_cut_to_the_end`,
  `a_stray_close_tag_leaves_no_tag`; smoke S11.201.
- Logs (bot log): INFO `backend: chips stashed` (`count`), INFO `job: follow-up chips` (`count`), INFO
  `job: follow-up chips dropped` (ask card wins), WARN `job: follow-up chips not sent` (`error`).
- Tests: `crates/bot/tests/claude_stream.rs` (incl. `followups_object_inside_top_level_followups_tag`),
  `system_prompt.rs` bullet check,
  `crates/bot/tests/harness_rollover.rs::a_suggest_followups_block_in_the_reply_is_stashed_as_chips`.
  Smoke S5.19 `cargo test --test all smoke_followups:: -- --ignored --nocapture` (DeepSeek + Discord test
  channel).

## read_url
- Tool: `tools/web.rs` `ReadUrl` (TS `sdk/src/tools/read-url.ts` + `ssrf.ts`, params
  `common/src/tools/params/tool/read-url.ts`), registered in `tools::all`. Description verbatim
  (names [web_search](#web_search)). Errors are results `{"url","errorMessage"}`, never a crash.
- Args: `url` trimmed; unparseable = `- url: Invalid URL` + `- url: URL must use http:// or
  https://`; other scheme = second line only. `max_chars` default 20000, clamped to 1000..=50000,
  fraction = `expected int`, non-number = `expected number`.
- Fetch (`reqwest`, client per call): 20 s timeout over the whole read (`Timed out after 20000
  ms`); redirects by hand, max 5 (`Too many redirects (>5)`, 6 requests), each hop re-checked;
  bad `Location` = `Invalid redirect location: <loc>`; non-2xx = `Failed to fetch URL: <code>
  <canonical reason>`; body cap 2,000,000 bytes (`Response is too large (<n> bytes)` from
  Content-Length, `Response exceeded 2000000 bytes` while streaming); UTF-8 lossy, BOM dropped.
  UA `Mozilla/5.0 (compatible; SaengharnessResearchBot/1.0)`; system proxy env ignored.
- Content types: `text/*`, `application/{json,*+json,xhtml+xml,xml,rss+xml,atom+xml}`, or none;
  else `Unsupported content type: <ct>`. HTML: title, meta `description` then `og:description`,
  strip comments/doctype/script/style/svg/canvas/iframe/noscript/nav/header/footer/form/button/select,
  longest `<article>` else `<main>` else page. JSON: pretty 2-space, key order kept
  (`serde_json/preserve_order`). Markdown: frontmatter `title`/`description` lifted out.
- SSRF (`is_blocked_address`, ipaddr.js 1.9.1 ranges): anything but public unicast blocked;
  IPv4-mapped IPv6 judged as IPv4; unparseable blocked. IP-literal host: `Refusing to fetch private
  or reserved address: <ip>`. Hostname: `tokio::net::lookup_host`, any blocked address = `Host
  "<h>" resolves to a private or reserved address (<ip>)`. DNS-rebinding guard (TS has none):
  each hop builds its client with `resolve_to_addrs(host, <checked addrs>)`, so the fetch never
  does a second lookup (test `the_fetch_connects_to_the_address_that_passed_the_check`, smoke
  S5.27). Nothing pinned for IP-literal hosts or `Dns::Skip`; a proxy (tests) connects to itself.
- Deviations: lengths in chars, not UTF-16 units; numeric entity on a surrogate = U+FFFD; no user
  abort message (`ToolCtx` has no abort signal; a dropped future cancels); `endsAgentStep` dropped.
  Test seam `ReadUrl::with(proxy, Dns::{System,Skip,Fixed})`: proxy = plain-HTTP proxy addr.
- Logs (harness stderr, INFO needs `HARNESS_LOG_LEVEL=info`): INFO `read_url: start {host,max_chars}`,
  INFO `read_url: done {host,finalHost,status,chars,truncated,ms}`, WARN `read_url: failed
  {host,error,ms}` (blocked, timeout, bad status ...). Host only, never the full URL: path/query
  can carry tokens (review M5.12r; test `logs_carry_the_host_never_the_full_url`).
- Tests: `crates/harness/tests/tools_web.rs` (22: the 18 TS `read-url.test.ts` cases, key order, host-only logs, DNS pinning,
  status/type/size/empty limits) vs an axum proxy. Smoke S5.20 `cargo test --test all smoke_read_url::
  -- --ignored --nocapture` (real `https://example.com/`, `localhost` refused, DeepSeek turn).

## images
`tools/image.rs` `ViewImage` (TS `sdk/src/tools/view-image.ts`); no tool of its own since plan A1
(2026-10-27).
- `read_files`: a path with an image extension (`image::is_image`; edit callers excluded) skips
  the text read (`IMAGE_PENDING`), after the ignore/env block and the 10 MB cap; its `content` =
  the OCR json text (`image::content_and_media`), the picture rides as media. No read gate (TS
  has none). Errors land in `content` (`{"errorMessage"}`), never a crash.
- Flow: extension in `.jpg .jpeg .png .webp .gif .bmp .tiff .tif` else `Unsupported image format:
  <path>. Supported: ...`; `File not found: <path>` / `Path is not a file: <path>` / `File too large:
  10.6MB (max 10.0MB): <path>` (cap 10 MiB); OCR; vision off = `[{"json":{"ocrText"}}]` only; else
  media type sniffed from the bytes (`image::guess_format`, never the extension: a PNG named
  `.jpg` goes as `image/png`; unknown bytes take the decode path and fail there);
  png/jpeg/gif/webp with base64 <= 1 MiB (`MAX_IMAGE_BASE64_SIZE`) sent as-is, otherwise JPEG
  re-encode (`image` crate) at max side 1500/1200/800/600 x quality 85/70/50/30, first fit wins;
  nothing fits = `[ocrText]` if OCR found text, else `Image too large even after ...`; decode error
  = `Could not load image <path>: <err>` (TS catch, even with OCR text).
- OCR (`Ocr::WinRt`): Windows PowerShell 5.1 (`Builtin::PowerShell` =
  `System32\WindowsPowerShell\v1.0\powershell.exe`, no window, 20 s timeout) runs the TS WinRT
  `OcrEngine` script verbatim, path in env `HARNESS_OCR_PATH`; off Windows `""`. OCR
  failure = `ocrText ""` + WARN.
- Vision switch: env `HARNESS_VISION` (`vision_enabled`: unset/blank/other = on; `0 false no
  off` = off). Bot sets it on every profile from `[anvil] vision` (old names `[harness] vision`,
  `openai_vision` still read, [config](config.md#old-names-legacyrs); the env keeps the engine's
  name, owner 2026-11-05; default
  `true`, [runner](runner.md), M10.4b); DeepSeek Flash takes `image_url` (checked live).
  Text-only models get `false` whatever the switch says: `harness_turn::TEXT_ONLY_MODELS` =
  `deepseek-v4-pro` (DeepSeek docs: Vision "Not supported"; checked live 2026-11-06: an
  `image_url` part returns HTTP 200 and the model sees `[Unsupported Image]`, a silent drop), so
  `view_image` sends OCR text only (test `backends.rs::a_text_only_model_gets_vision_off_whatever_the_switch_says`).
- Loop (`run.rs`): `image::split_output` turns the result into the tool message text (the json
  part, e.g. `{"ocrText":"..."}`) + one `Message::Image {media_type,data}` pushed after all tool
  results of the step, before notes. Wire (`common::llm::wire`): Image = user message with an
  `image_url` part `data:<type>;base64,<data>`. `tool_result` event output = text only, no base64.
  Compaction: Image counts 1600 tokens, skipped in the summary text; the newest summarized Image
  is carried right after the summary message (TS `lastUserImageParts`).
- Trim (`compact::trim_images`, run before every step after `drop_unanswered_tool_calls`; new,
  no TS counterpart): history holds > `MAX_IMAGES` 20 pictures or > `MAX_IMAGE_BYTES` 6 MiB
  base64 = keep the newest within `KEEP_IMAGES` 10 and `KEEP_IMAGE_BYTES` 3 MiB (the newest
  always), each older one replaced in place by user `TRIMMED_IMAGE_NOTE` (`<system>An earlier
  picture was removed ...</system>`; summaries skip it). The trigger/keep gap means one prompt
  cache break per ~10 pictures, not one per step. Logged INFO `Images trimmed
  {removed,kept,bytes_before,bytes_after}`; the session snapshot is rewritten.
  Why: job 09bdfabf (2026-11-04) `Payload Too Large`, 16 screenshots = 7.9 MB request
  ([cc-api body cap](cc-api.md#body-cap)).
- Deviations: media type from the bytes, not the extension (TS trusts the extension); BMP/TIFF always re-encoded (never sent raw, as TS); `endsAgentStep` dropped.
- Logs (harness stderr, INFO needs `HARNESS_LOG_LEVEL=info`): INFO `read_files: image start
  {path}`, INFO `read_files: image done {path,bytes,ocr_chars,media,ms}`, WARN `read_files: image
  failed {path,error}`, WARN `read_files: image ocr failed, ocrText empty {path,error}`, WARN
  `read_files: image too large, ocrText only {path,error}`.
- Tests: `crates/harness/tests/tools_image.rs` (15, incl.
  `read_files_returns_an_image_as_the_picture_plus_ocr_text`; 1 Windows-only real WinRT OCR on a
  rendered PNG), `agent_loop.rs::read_files_image_result_is_text_then_a_user_image_message`,
  `agent_loop.rs::a_history_past_the_picture_limit_sends_only_the_newest_ten`,
  `compact_history.rs` (+3 image, incl. `trim_images_keeps_the_newest_within_the_byte_budget`),
  `common` unit `llm::wire` image part,
  `crates/bot/tests/backends.rs::harness_forwards_the_vision_switch_on_every_profile`. Smoke S5.21
  `cargo test --test all smoke_view_image:: -- --ignored --nocapture` (Windows; WinRT OCR + DeepSeek).
  Trim S11.124-S11.126 `cargo test --test all smoke_harness_images:: -- --ignored --nocapture`.

## Read gate
- `READ_FILES_DESCRIPTION` tells the model a whole-file read of a big source file may return a folded
  outline (gate note); read the part needed with `offset`/`limit`.
- Seam: `harness::tools::files::set_read_gate(ReadGate)` (process-global `OnceLock`, set once).
  `ReadGate = Fn(&[abs path], cwd) -> {abs path: note}`; must fail open itself.
- `get_files` (read_files only): one gate call per read_files call with the absolute, deduped
  paths whose windows all lack `offset`/`limit` (TS `readGateNotes`); none -> no call. Note keys
  matched lexically, lowercased on Windows. A note replaces the content after the `.env`,
  ignore and 10 MB checks, before reading; it skips the output `Limiter`. INFO `read_files:
  gated` (`asked`, `notes`). Edit callers (`read_optional`) never gated.
- Wiring: `src/harness_builtins.rs::install` (called before `harness::tools::all`) sets the gate
  to `bot::read_gate::harness_notes` over env `SAENGHARNESS_READ_GATE` (context path) + token env
  `SAENGHARNESS_MEMORY_TOKEN`, `CodegraphFolds`. Env unset -> inert; context missing -> WARN
  `read_files: read gate skipped` on stderr. Bot side: `harness_turn` sets the context via
  `claude_env::read_gate_context` (shared with the claude hook; setting `MEMORY_READ_GATE`, needs
  a granted repo), the token via `mcp_memory::harness_env`. Gate rules: [memory-api](memory-api.md#read-gate-saengharness-hook-read-gate-context-read_gaters).
- `harness_notes` runs the batch `respond` on a scoped std thread: the gate builds its own tokio
  runtime and nesting it in the agent's runtime panics (caught, silently fails open).
- Tests: `crates/harness/tests/read_gate.rs` (6),
  `crates/bot/tests/read_gate.rs::harness_notes_work_inside_a_runtime_and_fail_open`,
  `crates/bot/tests/harness_rollover.rs::the_read_gate_context_reaches_the_harness_env_only_with_a_repo_and_the_setting_on`.
  Smoke S5.13 `cargo test --test all smoke_read_gate:: -- --ignored --nocapture` (needs
  `DEEPSEEK_API_KEY`).

## Memory tools
- `repo-memory__mem_search`, `repo-memory__outline`, `repo-memory__unfold`: the harness
  name of an MCP tool (`<server>__<tool>`), server `repo-memory`. Defs and behavior =
  [memory-api MCP server](memory-api.md#mcp-server-saengharness-mcp-memory-mcp_memoryrs).
- Bin: `src/harness_builtins.rs::host_tools` adds them only when env `SAENGHARNESS_MEMORY_URL` is
  set (else INFO `memory tools: skipped`); each call = `bot::mcp_memory::harness_call(tool,
  input, Config::from_env(), CodegraphFolds)`. INFO `memory tools: called` (`tool`, `error`);
  no answer -> WARN `memory tools: no answer` + tool crash.
- Result like the TS MCP client: the text item as a JSON string (`isError` ignored, the failure
  text stays), a JSON-RPC error as `{"errorMessage": ...}`. `harness_call` runs `handle` on a
  scoped std thread (`memory_api::http` builds its own runtime).
- Bot side: `harness_turn` sets `mcp_memory::harness_env(memory_api::endpoint(), repo root,
  project)` = URL, token, project, repo root; none when the memory API is down.
- Tests: `crates/harness/tests/host_tools.rs`, `crates/bot/tests/mcp_memory.rs::{harness_tools_carry_the_ts_harness_mcp_names_and_schemas,harness_call_answers_inside_a_runtime_with_the_text_as_a_json_string,harness_env_needs_the_api_and_carries_the_turn_repo}`.
  Smoke S5.14 `cargo test --test all smoke_memory_tools:: -- --ignored --nocapture` (needs
  `DEEPSEEK_API_KEY`).

## Craft tools
- `craft__craft_find`, `craft__craft_schema`, `craft__craft_call`: on when the resolved provider
  (Craft Anything or REA) has a command; `host_tools` adds them only when env
  `SAENGHARNESS_CRAFT_ARGV` is set (else INFO `craft tools: skipped`). Gateway, env, logs, tests =
  [craft](craft.md#harness-backend).

## Memory tool
- `memory`: the harness curated-memory tool (`target` memory|user, `action`/`content`/
  `old_text`/`new_text` or an `operations` batch; a JSON-string batch is parsed like TS
  `coerceToArray`). Store semantics = [curated memory](curated-memory.md); description + schema
  = `bot::memory_tool::harness_tool`.
- Bin: `src/harness_builtins.rs::host_tools` adds `CuratedMemoryTool` only when env
  `SAENGHARNESS_MEMORY_DB` is set (else INFO `memory tool: skipped`); call =
  `bot::memory_tool::harness_call(input, &mut ToolTurn, env)` in `block_in_place`: own SQLite
  connection per call, origin `harness`, then `ToolTurn::cap` (TS `applyConsolidationCap`: the
  4th consolidation failure in one run = terminal `done:true`; a done success resets). Log INFO
  `memory tool: called` (`success`, `staged`, `error`); WARN when `error` starts `Memory store
  error` (no env, DB open failure).
- Approval on (`MemoryUi::approval()`, the one resolver, sent as `SAENGHARNESS_MEMORY_WRITE_APPROVAL`):
  every write lands in `memory_pending`; no card is auto-posted, the owner
  reviews with `!memory pending`.
- Bot side: `harness_turn` sets `MemoryUi::harness_env(project_of(repo))` = DB, project (`""` =
  no repo), approval, enabled flags, char limits; none when `Deps.memory` is `None`.
- Review (design prompt-injections step 3 B, 2026-12-07; was the TS `reviewNudge` auto-append):
  the nudge is an owner-pressed "review memory" button on the turn-end card
  ([owner-pressed](prompt-injections.md#owner-pressed-never-automatic)). The bot decides when
  it is due (`MemoryUi::review_due`): env/setting `SAENGHARNESS_MEMORY_NUDGE_INTERVAL` > 0, a
  store on (project set + memory enabled, or user enabled) and `turns_since_memory(history of
  <session dir>/main.json)` >= interval (owner `User` messages back to the last `memory` tool
  call or `[Memory review]` prompt; `<system>` notes, summary and continuation text skipped;
  the coming turn counts). An unpressed button comes back next turn. Harness threads get
  `saengharness:memreview:tool`; pressing it starts a Bot turn whose text is
  `memory_tool::NUDGE_BODY` (starts `[Memory review]`), which also resets the count.
- Hook: `LlmRunner::prompt_hook` (`run::PromptHook`, once per turn with prompt, history, tool
  names) = `harness_builtins::prompt_hook` = `bot::memory_tool::review_nudge`. It appends only
  on a pressed review turn (prompt holds `NUDGE_TAG`, `memory` offered, a store on):
  `"{prompt}\n\n{NUDGE_GATE}"` (`In this turn an add is saved at once; a replace or remove is
  staged for the owner's approval.`) and `REVIEW_TURN` = true, so a replace/remove stages
  (`proposal_staged`). Any other turn: `None`. INFO `memory tool: review nudge added`
  (`history`). Test: `harness_builtins::tests::prompt_hook_appends_the_gate_only_on_a_pressed_review_turn`.
- Tests: `crates/bot/tests/memory_tool.rs` (11), `crates/harness/tests/agent_loop.rs::prompt_hook_appends_its_block_to_this_turns_prompt`, `crates/memory/tests/curated.rs::the_fourth_consecutive_consolidation_failure_is_terminal_and_a_success_resets`,
  `crates/bot/tests/harness_rollover.rs::the_memory_tool_env_reaches_the_harness_env`. Smoke
  S5.16 `cargo test --test all smoke_memory_tool:: -- --ignored --nocapture` (needs `DEEPSEEK_API_KEY`,
  `.dev` Discord token + test channel); S5.18 `cargo test --test all smoke_memory_nudge:: -- --ignored
  --nocapture` (needs `DEEPSEEK_API_KEY`; written for the auto-append nudge, not re-run since
  step 3 B).

## Sub-agent tool
- **Retired 2026-12-02: Gemini/agy is disabled.** `gemini-subagent__gemini_subagent` is not
  registered any more (`src/harness_builtins.rs::host_tools` logs `subagent tool: skipped` with
  `reason = "Gemini (agy) is disabled"` whenever the env is set) and no `gemini-subagent` server
  is written into the claude MCP config, so no turn can reach an agy spawn. The retained
  `bot::mcp_subagent::AgyCall` refuses in `call` with
  `Gemini error: Gemini (agy) is disabled` (`mcp_subagent::DISABLED`); its real body is
  `AgyCall::call_agy`, reachable only from tests. The paragraph below documents the code as it
  was; only that refusal path is live.
- `gemini-subagent__gemini_subagent`: MCP name, server `gemini-subagent` (the claude
  MCP config's), tool = [MCP sub-agent](ctx.md#mcp-sub-agent-mcp_subagentrs) (`prompt`).
- Bin: `src/harness_builtins.rs::host_tools` adds it only when env
  `SAENGHARNESS_SUBAGENT_SESSION_DIR` is set (else INFO `subagent tool: skipped`); call =
  `bot::mcp_subagent::harness_call(input, AgyCall::from_env().call)` inside
  `tokio::task::block_in_place` (agy runs up to `AGY_SUBAGENT_TIMEOUT_S` + 15 s). Log `subagent
  tool: called` (`ms`, `model`, `error`, `len`): INFO, WARN when the text is `Gemini error...` or
  `prompt is required`. The text goes back as a JSON string (`isError` ignored, like the TS MCP
  client); agy's conversation id lands in `<session>/agy_subagent_conversation_id.txt`.
- Bot side: `harness_turn` sets `hooks::subagent_env(session dir, Subagent)` via
  `Backends::with_subagent` (AGY_COMMAND, AGY_MODEL always blank since 2026-12-03: no agy resolve per turn, AGY_SUBAGENT_TIMEOUT_S, session
  dir, lounge URL; the env seam is retained, no tool reads it any more).
- Tests: `crates/bot/tests/mcp_subagent.rs::{harness_tool_carries_the_ts_harness_mcp_name_and_schema,harness_call_returns_the_reply_text_and_ignores_is_error,harness_env_is_the_claude_mcp_server_env}`,
  `crates/bot/tests/harness_rollover.rs::the_subagent_env_reaches_the_harness_env`. Smoke S5.15
  `cargo test --test all smoke_subagent_tool:: -- --ignored --nocapture` (needs `DEEPSEEK_API_KEY`, a
  signed-in `agy`).

## Rule hook
- No sync-docs guard since 2026-12-07 ([sync-docs](sync-docs.md): `!sync-docs` and a post-turn
  button instead); older contexts with `sync_docs` fields still parse and are ignored.
- `common::rule_hook`: one classifier for R4
  (commit in a non-solo repo, not asked), R5 (`git push` / `git reset --hard`, not asked; push
  allowed in the owner's solo repo), R6 (full suite / build, not asked; pytest with a file or
  node id passes). Solo = origin contains `github.com/sunveloper` and one author email, owner-marked emails (`Context.owner_emails`) counting as one (git,
  10 s timeout, asked only on a hit).
- Classifier details:
  - Owner grant words match whole English words only (ASCII boundaries, `fn asked`): `latest`,
    `rebuilder`, `pushover`, `commitment` grant nothing; inflections (`tests`, `pushed`,
    `rebuild`, `compiling`) and Thai glued to the word (`รันtestทั้งหมด`) still grant. Thai
    words (`เทส`, `บิลด์`, `พุช`, `คอมมิต`) match anywhere.
  - `GIT` prefix allows global options before the subcommand: `git -C dir`, `-c k=v`,
    `--no-pager`, `--git-dir x`, `-p`; reset needs `--hard` in the same segment.
  - R6 strips leading `VAR=value` and wrappers (`env`, `sudo`, `time`, `nohup`, `nice -n N`,
    `command`, `exec`, `stdbuf`, `timeout [flags] N`) before classifying (`strip_prefixes`).
  - Always R6: `npm|pnpm|yarn [run] test|build`, `npm t`, `dotnet build|test`, `mvn`,
    `gradle`/`./gradlew`, `cargo [+tc] build|b`.
  - R6 unless narrowed (`NARROWABLE`): `cargo test|t` (narrowed by a filter, `-p`, `--test`,
    `--lib`, `--bin`, `--doc`, `--example`); `cargo [+tc] check|c|clippy` (narrowed only by
    `-p <n>` / `--package <n>` / `-p<n>` / `--package=<n>` with neither `--workspace` nor
    `--all`; args after a bare `--` are the lint's own and never narrow; a positional does not
    narrow; `cargo_lint_narrowed`); `npx jest|vitest|mocha|ava|playwright test|tsc|
    webpack|vite build|next build` (narrowed by a `.js/.ts/...` file arg); `go build|test|vet`
    (full on `./...` or no package); `make` (full when bare or target in `test tests check
    build all compile`; value after `-C/-f/-I/-o/-W` is not a target).
  - Segments (`segments`): split on `&&`, `||`, `;`, `|`, newline only outside single and double
    quotes (backslash escapes a char outside single quotes; inside `$'..'` it escapes too), so
    `grep 'cargo check\|x' f` is one segment and not R6. Fail closed (review W1/R1 D1-D3): an
    unclosed quote, a quoted span holding a newline (heredoc body, comment apostrophe) or a
    double-quoted span with `$(` or a backtick makes `segments` split the whole command naively
    (quotes ignored), so a runner behind such a quote is still R6. `cd ...` and blank segments
    are dropped.
  - A refusal of a command with more than one segment adds `The whole command (N segments) was
    not run: run the other segments on their own, without the matched one.` (feedback #63);
    a one-segment refusal is unchanged.
  - Context: bot `jobs::run_job` writes `<session_dir>/rule_hook.json`
  (`{"owner_prompt","repo","allow_suite"}`, `write_context_with`) every turn; WARN `rule hook:
  context not written` on failure. `allow_suite` = a goal loop turn (`Job.kind.allows_suite()`, `TurnKind::GoalLoop`; owner
  2026-11-19): R6 off whatever the prompt says ([goal](goal.md#stall-progress-and-r6-owner-2026-11-19)).
  `command_hits(.., allow_suite)` is shared with `rule_check`. The prompt says it too (feedback
  theme 22, [llm-feedback-triage](llm-feedback-triage.md), 2026-11-24): on a repo-bound thread
  (`load_pending_repo` is `Some`; a bare chat thread has no suite to gate) `jobs::run_job` adds
  `rule_check::suite_gate_line(rule_hook::suite_allowed(owner_prompt, allow_suite))` to the
  `[Harness context ...]` section after the workspace line — `[This turn: full suite and builds allowed (the owner asked, or this is a
  goal loop turn); run them without asking]` or `[This turn: full suite and builds blocked (run
  only the test files you touch); …]` — the same predicate R6 uses (`suite_allowed` =
  `allow_suite || ASKED_SUITE`) on the same owner text the hook judges (`gate::owner_text`: a
  gate-resumed prompt drops its header and `Resume condition:` line), INFO
  `rule hook: suite gate line allowed=<bool>`; test
  `jobs.rs::the_suite_gate_line_ignores_the_resume_condition_of_a_gate_resumed_prompt`;
  `rule_check::SUITE_GATE_HEADER` sits in `transcript::INJECTED_BLOCK_HEADERS`. Test
  `crates/bot/tests/jobs.rs::the_prompt_names_the_suite_gate_from_the_same_flag_the_hook_reads`;
  smoke S11.257. `claude_env::rule_hook_context` returns its path only when
  `SAENGHARNESS_RULE_CHECK` (`[saengharness] rule_check`, default on) is on and the file exists.
- claude: PreToolUse Bash `saengharness hook rule <ctx>` (`respond`): deny JSON or "".
- harness: `harness_turn` sets env `SAENGHARNESS_RULE_HOOK=<ctx>`; `run_terminal_command` returns
  `{"command","message":"Command blocked by the Saengharness rule hook, not run: <reason>"}`
  before spawning (INFO `run_terminal_command: rule hook denied`).
- Fail open everywhere: env unset = off; unreadable context = WARN `run_terminal_command: rule
  hook skipped` / `rule hook: skipped`, command runs.
- Tests: `crates/common/tests/rule_hook.rs` (16), `crates/harness/tests/rule_hook.rs` (1),
  `tests/ctx_cli.rs::hook_rule_denies_through_the_context_file_and_fails_open`,
  `crates/bot/tests/harness_rollover.rs::the_rule_hook_context_reaches_the_harness_env_unless_the_check_is_off`,
  `crates/harness/tests/tools_exec.rs::terminal_description_has_no_attribution_trailer`.
  Smoke S5.12 `cargo test --test all smoke_rule_hook:: -- --ignored --nocapture` (needs
  `DEEPSEEK_API_KEY`). Smoke uses R6: DeepSeek refuses to send a push at all. Smoke S5.29
  `hook_rule_cli_catches_wrapped_runners_and_git_global_options`: real `saengharness hook rule`,
  no model.

## Context compaction
`compact.rs`, called by `LlmRunner::run` before every step.
- Estimate `context_tokens(system, history, tools)`: o200k x1.35, image 1600, +8/message
  (`count_message_tokens`). No LRU cache (ponytail).
- Max context `model_budget(env)` = env `SAENGHARNESS_CONTEXT_TOKENS` (`CONTEXT_TOKENS_ENV`,
  positive int; unset/0/junk = `DEFAULT_CONTEXT_TOKENS` 400000, no cap); default summary budgets
  for every profile (M10.3: the local 131072 summary budgets are gone). The bot sends it per
  profile ([runner](runner.md#backends)).

## Providers
`run.rs` `client_config(model, env)`: one OpenAI-compatible endpoint per process (a profile).
- Env `SAENGHARNESS_LLM_BASE_URL` (`BASE_URL_ENV`, required) + `SAENGHARNESS_LLM_API_KEY`
  (`API_KEY_ENV`, optional; unset/blank = no auth header). Missing URL = hard error
  `SAENGHARNESS_LLM_BASE_URL is not set: the harness needs the profile's provider URL`.
- `SAENGHARNESS_LLM_EFFORT` (`EFFORT_ENV`, M10.4a): trimmed non-blank value goes in the request body
  as `reasoning_effort` (`LlmClientConfig.extra_body`, the only setter); unset/blank = no field.
  Env, not a flag (design rev 3 said `--effort`): matches the other profile envs.
  Profile `cc` (2026-10-26): `effort` works; cc-api maps `reasoning_effort` to Anthropic
  `output_config.effort` (`low|medium|high|xhigh|max`, [cc-api](cc-api.md#effort)). Written by the
  dashboard ⚡ select ([dashboard](dashboard.md)) through `Profiles::set_effort` or the ⚙️ panel.
  A thread's turns send its effort pin instead ([Profiles](#profiles) Thread effort pin).
  Profile `agy` (2026-10-27): `effort` works; agy-api maps `reasoning_effort` to the wire model
  tier (`gemini-3.8-flash-low|medium|high`, [agy-api](agy-api.md)).
- `SAENGHARNESS_LLM_PROVIDER` (`PROVIDER_ENV`, M10.6): provider name, only for the unsupported-field
  warning ([agent loop](#agent-loop)).
- `--model` = raw API id (`deepseek-v4-pro`, `GLM-5.3-Flash`, `default`); no `provider/` prefix
  parsing. The system prompt names that bare id. DeepSeek wire tweaks key on the model name.
- `LLM_IDLE_TIMEOUT_SECONDS` (`IDLE_TIMEOUT_ENV`): positive integer overrides the
  stream idle guard (default 280 s); blank, 0, negative, non-integer = default.
- `SAENGHARNESS_BOT_IDLE_RETRY` (`common::llm::GuardLimits::BOT_IDLE_RETRY_ENV`, 2026-11-17): the bot sets `1`
  on the run it retries once on the idle text (the first main run; not a ping, `.handoff` or
  `.retry`; `harness_turn.rs` `with_idle_retry_env`) -> `GuardLimits::idle_trip_warn`: the idle
  trip (`llm: guard tripped`) and the give-up line log WARN, so no webhook alert for a turn the
  bot recovers. The `agent` tool removes it from sub-agents (the bot never retries them). Other
  trips, and the `.retry` run's idle trip, stay ERROR.
- `SAENGHARNESS_MAX_OUTPUT_TOKENS` (`MAX_OUTPUT_TOKENS_ENV`, 2026-10-26; bot sends
  `[profile_<name>] max_output_tokens`): positive u32 sets `guards.max_tokens` +
  `nonstream_max_tokens` = the request `max_tokens`; unset/blank/0/junk = `GuardLimits` default
  131072. No clamp to the context window: an overflow error already compacts. cc-api clamps
  to Claude's 128000 itself ([cc-api](cc-api.md#enable)); the agy-api's own 16384 clamp left with
  the Gemini retirement (2026-12-02, [agy-api](agy-api.md)).
- Agents (`agent.rs`): only `base3` (default model `deepseek-flash`); any other `--agent` =
  usage error. The endpoint comes from the profile env, never from the agent.
- Trigger `evaluate_trigger`: `context_limit` when tokens > max; `cache_expiry` when the gap
  > 30 min and tokens >= `cache_expiry_floor(max)` (35%: 140000 at 400000, 90000 at 256000); both = `context_limit_and_cache_expiry`. Gap = now -
  previous `RunState.ended_at` (unix ms, set on every save/snapshot), only when the old history
  holds an assistant message; weighed before step 1 only (`cache_gap_ms.take()`): step 1 re-warms
  the cache, so a later step that crosses the floor never compacts on that old gap.
- `compact_messages`: output = `<conversation_summary>` user message + verbatim tail + live
  prompt (index tracked; dropped mid-turn -> `CONTINUATION_TEXT`). Summary entries: user text,
  assistant text, tool summaries (read/glob/search/edit/command/todos); previous summary entries
  are re-parsed.
- Budgets (owner 2026-11-03, `Budgets::for_context(max)`): every one is a share of the window,
  `round_k` = nearest whole thousand, floor 1000; shares = the TS fixed values over 400000, so
  400000 keeps them exactly. The TS 25% summary ceiling is gone (every share is under it).
  | budget | share | 100k | 256k | 400k |
  |---|---|---|---|---|
  | assistant+tool entries `ASSISTANT_TOOL_SHARE` | 5% | 5k | 13k | 20k |
  | user entries `USER_SHARE` | 12.5% | 13k | 32k | 50k |
  | verbatim tail `VERBATIM_TAIL_SHARE` | 16% | 16k | 41k | 64k |
  | one user message `USER_MESSAGE_SHARE` | 3.25% | 3k | 8k | 13k |
  | one assistant note `ASSISTANT_MESSAGE_SHARE` | 0.325% | 1k | 1k | 1k |
  | one tool-result entry `TOOL_ENTRY_SHARE` | 1.25% | 1k | 3k | 5k |
  | cold-cache floor `cache_expiry_floor` | 35% | 35k | 90k | 140k |
  `model_budget` and `Request::new` take these; tests `compact_history::budgets_are_shares_of_the_window_rounded_to_whole_thousands`,
  `maybe_compact_spends_the_window_shares`.
- Overflow: provider error matching `is_context_overflow` (lowercase substrings, recurses into
  `Retry.errors`, checks Api `message` + `response_body`) is never a stream recovery; if the step
  produced no tool calls, compact with `overflow: true` and retry the step once (step refunded).
  Second overflow = normal error output.
- Unsupported optional field (M10.6, `run.rs` fatal branch, after overflow): HTTP 400, no tool
  calls, request carried optional fields (`optional_features`: `extra_body` keys via
  `LlmClient::extra_keys`, plus `image input` when any `Message::Image`): one `Error{source:
  "unsupported"}` event per field, text `unsupported_warning` = `⚠️ <provider>: <feature> not
  supported (HTTP 400)` (provider = env `SAENGHARNESS_LLM_PROVIDER` / `PROVIDER_ENV`, blank =
  `provider`); then the step retries once with all fields stripped (`without_extra_body`, images
  dropped for the rest of the run; step refunded). Second 400 = normal error output. Bot
  `harness::parse_result` puts these warnings above the reply (`

`), never as the error.
- Log: info `Context compaction completed {axiomEvent, trigger_reason, context_overflow?,
  context_token_count, max_context_length, cache_*?, message_count, stats...}`; the bot parses it
  (`bot::harness::compact_notice`).
- Gaps vs TS: lengths in chars (not UTF-16), no image/INSTRUCTIONS/STEP tags, spawn_agents
  skipped.

### Manual compaction (`!compact`)
Owner 2026-11-23: the owner compacts a thread's stored session between turns; the bot side is [dispatch](dispatch.md#commands-dispatchcommandsrs) `!compact`.
- `saengharness harness compact --session-id <id> [--session-dir <dir>]` (`cli::run_compact`, dispatched from `cli::main` on the first arg `compact`): load the session (none = `status: no_session`, exit 0; corrupt = ERROR `compact: session unreadable`, exit 3; bad id / flags = exit 2), `compact::compact_session(state, max_context)` (window = env `SAENGHARNESS_CONTEXT_TOKENS`, `model_budget`), save only when smaller (save error = ERROR `compact: session not saved`, exit 4, old file kept), INFO `Context compaction completed` (`trigger_reason: manual`), stdout one line `{type: compact_result, sessionId, sessionFile, max_context, status: compacted|unchanged|empty|no_session, tokens_before, tokens_after, messages_before, messages_after, event}`.
- `compact_session`: `maybe_compact` with `Request.force` (-> `Trigger::Manual`, `"manual"`; fires whatever `evaluate_trigger` says), no live prompt; verbatim tail = min(window share, 1/4 of the history tokens), assistant+tool budget = min(share, 1/8), user budget = its share (a 1/4 user budget dropped the oldest owner message: smoke S11.222's first run answered `UNKNOWN`); a trailing `CONTINUATION_TEXT` is dropped (the next owner prompt follows). `system`, `output`, `ended_at` kept. Token counts = `count_message_tokens` (history only, no system/tools). No model call.
- Tests `compact_history::a_forced_request_compacts_below_the_threshold`, `compact_history::compact_session_shrinks_a_stored_history_and_keeps_its_state`, `headless::compact_rewrites_the_session_and_reports_the_counts`; smoke S11.222.

### Compaction explained
Owner Q&A 2026-11-03 (job fd8180e6); answer from here when asked again.
- `[profile_<name>] context_tokens` = the compaction threshold per model call, not the
  model's window and not a per-turn cap. Checked before EVERY step (`run.rs` `maybe_compact`),
  so mid-turn too: no call ever sends more than ~threshold; nothing waits for the turn to end.
- Turn length is capped by steps (`MAX_AGENT_STEPS` 2000), not tokens. A task that would need
  1M+ context runs as several threshold-sized stretches with a compaction between each
  (256000: compacts to ~41k tail + summary (13k + 32k budgets) + system/tools, refills, compacts
  again; ~6-8 times for 1M of work).
- Compaction is deterministic Rust (`compact.rs`), no LLM call, ms, no token cost. It edits the
  conversation history only, never repo files. Kept: user messages (12.5% budget: 32k at 256000), assistant text,
  one-line tool summaries (`summarize_tool_call`: `inspected files: a.rs`, `edited file: b.rs`,
  `ran command: <50 chars>` (`ran command (E7): ...` when the result JSON has `evidenceId`; `compact::append_evidence_block` adds `Evidence ids issued so far (cite exactly these):` rows `E<n> exit <c> `cmd` — last line`, last 40, `(<n> earlier ids omitted)`, only with an `evidence.jsonl`; `run.rs push_digest` calls it after every compaction, the block sits outside `<conversation_summary>` so a later compaction rebuilds it, never duplicates it), todos) + failures (`summarize_tool_result`: tool error clipped to 100
  chars, `Command failed with exit code: N`, user answers), the verbatim tail (16%:
  41k at 256000; every budget = a share, table in [Context compaction](#context-compaction)), then `CONTINUATION_TEXT` ("do not restart completed work") when mid-turn.
  Lost: file contents read earlier, full command/test logs, old reasoning.
- Cost of forgetting: the harness never re-reads files by itself; the model calls `read_files`
  again only when it needs content it lost (the hidden cost of a low threshold).
- Usage numbers: `type=usage` `input` is run-cumulative and includes `cacheHit` (resend of the
  whole context each call). fd8180e6 retry: input 19.80M, cacheHit 19.30M, uncached ~0.50M over
  101 calls at ~250k context each, no compaction under a 1000000 threshold; not a loop.
- Trade-off (GLM-5.3-Flash list price $0.15 in / $0.03 cache / $0.50 out per 1M): a lower
  threshold caps the cache-read cost per call (300-call run: ~$3.0 at 1M, ~$2.2 at 400k, ~$1.4
  at 200k, estimate) but compacts more often (~every 80 calls at 200k). Owner set 256000 for
  hosted profiles, 100000 for llamacpp (2026-11-03, [config](config.md)); llama-server
  `--ctx-size` 131072, so llamacpp `max_output_tokens` 31000 (100000 + 31000 fits).
- Rollover vs compaction: rollover (bot, `[anvil] rollover_tokens`, between turns) starts a
  new session from an LLM handoff summary when the last call's input reached the threshold;
  `0` (default since 2026-11-03) = 80% of the profile's `context_tokens` (205000 at 256000),
  so it fires before compaction would cut detail ([runner](runner.md)). Since 2026-12-10 an
  owner-typed turn skips it unless `[anvil] auto_rollover = true` (default `false`): the owner runs
  `!compact` (this deterministic compaction) or arms the turn-end `🗜️ Compact` button; unattended
  turns and a size >= 2 x the threshold still roll over.
- Between turns: no compaction at turn end; the next turn's first step checks the threshold,
  plus `cache_expiry` (gap > 30 min and >= the 35% floor: 90000 at 256000).

## Profiles
`crates/bot/src/profiles.rs` (M10.4a): which `[profile_<name>]` a harness thread runs
([config](config.md#providers-and-profiles-profilesrs) has the sections).
- `resolve(catalog, pinned, default)`: live thread pin, then `[anvil] default_profile`
  (`ANVIL_DEFAULT_PROFILE`, `""` = none), then the first profile in file order; a gone pin or
  default falls through (WARN `profiles: pin fell back`). `Source` = `Pinned | Default | First`.
  No profile: `❌ ยังไม่มี profile ใน \`config.toml\` — เพิ่ม \`[provider_<name>]\` (base_url, api_key) และ \`[profile_<name>]\` (provider, model)`.
- `profile_for(config_file, session_dir, default)`: reads the catalog and
  `<session_dir>/profile.txt` (`PROFILE_FILE`, trimmed) on every call; the one resolver every
  renderer reads. M10.4b: the bot harness turn reads it every turn
  ([runner](runner.md) Harness turn).
- Thread pin on first run (owner bug 2026-10-27, thread `TH02`: started on
  `deepseek`, the dashboard default then moved to `cc`, the next turn ran `cc`): a non-ping turn on
  bare `harness` with no `profile.txt` writes the profile it resolved (`Default`/`First`) there
  (INFO `harness: profile pinned to the thread`), so a default change reaches new threads only.
  A gone pin (fallback) is not rewritten. Test `backends::a_thread_keeps_the_profile_its_first_turn_ran_after_the_default_changes`, smoke S10.18.
- Thread effort pin (owner bug 2026-11-04, thread `TH04`: ran `cc` at medium, the
  dashboard ⚡ then wrote `[profile_cc] effort = "max"`, the next turn ran max):
  `<session_dir>/harness_effort.txt` (`EFFORT_FILE`; pin name `EFFORT_PIN`) = `<profile>:<level>`,
  `<profile>:` = the profile sends no effort. `pinned_effort(r, pin)` accepts it only for the
  resolved profile and a level on the provider's `efforts` (`EFFORTS` when empty);
  `apply_effort_pin` puts it in `r.profile.effort`. Applied by `profile_for` (turn, only with no
  explicit `anvil:<name>`) and `Models::harness_profile` (`backend_profile` of bare `anvil`
  delegates to it): turn env `SAENGHARNESS_LLM_EFFORT`, job badge, usage-ledger row and dashboard
  views of a thread read the same value. A non-ping bare-`anvil` turn with no usable pin (none,
  another profile's after `!model <p>`, a level off the ladder) writes `effort_pin_value(r)` = what
  it runs (INFO `harness: effort pinned to the thread` with `effort`, `replaced`, `saved`); a valid
  pin is never rewritten, so a dashboard ⚡ pick reaches new threads only, and a profile switch runs
  the new profile's effort and repins it. `anvil:<name>` keys and pings neither read nor write
  it. `harness: turn start` logs `effort`. No command changes an existing thread's effort.
  Tests `profiles::an_effort_pin_applies_only_to_its_own_profile_and_a_level_on_the_ladder`,
  `profiles::profile_for_applies_the_effort_pin_unless_a_profile_is_named`,
  `backends::a_harness_thread_keeps_the_effort_its_first_turn_ran_after_a_dashboard_effort_pick`
  (renderers agree: env, badge, ledger row; red without the pin: `left: Some("max") right:
  Some("high")`), `backends::a_profile_switch_runs_the_new_profiles_effort_and_repins_it`,
  `backends::a_ping_or_a_named_profile_turn_neither_writes_nor_reads_the_effort_pin`,
  `model_resolve::harness_renderers_read_the_threads_effort_pin`; smoke S11.128.
- Renderers (M10.4c): `Profiles::new(config_file, fallback)` (boot: `wiring.rs`,
  `fallback` = boot `ANVIL_DEFAULT_PROFILE`), held as `Models::profiles` (`None` = not wired,
  key-based paths apply). `for_thread(pin)` rereads the file; default = file
  `[anvil] default_profile` (`common::config::profiles` `ANVIL_SECTION` / `DEFAULT_PROFILE`,
  `Catalog::default_profile`) else `fallback`; a stale file default falls to the first profile,
  not to `fallback`. `set_default(Some|None)` writes it (`""` = first), unknown name refused by
  `known` (`❌ ไม่มี profile \`x\` ใน \`config.toml\` — มี: a, b`); a named pick also writes
  `[provider_<p>] last_profile` in the same `write::apply` (2026-10-26).
  `set_provider(p)` (dashboard 🏢 provider select): `set_default` of `p`'s `last_profile` while
  it still names one of `p`'s profiles, else `p`'s first profile; returns the name; refused before
  any write: `❌ ไม่มี provider \`x\` ใน \`config.toml\` — มี: a, b`, `❌ provider \`x\` ยังไม่มี profile`.
  `set_effort(name, level)`: allowed = the provider's `efforts`, `cc_api::request::EFFORTS` when
  empty; else `❌ effort \`x\` ไม่รู้จัก — ใช้ได้: low, max`. Tests
  `profiles::a_provider_pick_restores_its_last_profile_else_its_first`.
  `Models::harness_profile(cid)`
  (pin = `ThreadStore::read_pin(cid, PROFILE_PIN)`) and `Models::set_thread_profile(cid, name)`
  (`ThreadStore::set_pin`). `label(r)` = `backend_taxonomy::resolved_label(provider, profile)` = `Claude · Opus 5.5`
  (`LABEL_SEP` = ` · `; step 3, owner 2026-11-05; was `{name} · {model}`):
  dashboard embed + select ([dashboard](dashboard.md)), `!model` ([dispatch](dispatch.md)), job
  badge + thread name ([jobs](jobs.md)) all read it.
- Backend key **`anvil`**, label **Anvil** (Anvil rename, owner 2026-11-05; was `harness` /
  `Harness`; the crate and the `saengharness harness run` subcommand keep their names; the
  config table `[harness]` is `[anvil]`, old name still read, [config](config.md#old-names-legacyrs)). Old key read, never written: `harness::OLD_KEY`;
  `backend_profile` reads `harness` / `harness:<p>` as `anvil` / `anvil:<p>`,
  `harness::canonical_key` rewrites one, `thread_naming::ALIASES` maps an old `[Harness]` name /
  `backend.txt` / transcript label, `label("harness")` = `Anvil`, `dispatch::match_shorthand` maps
  `!harness` (and typos) to `anvil`, `!backend harness` switches to `anvil`, `Backends::run`
  canonicalizes before dispatch. Backfill: the last `bot::MIGRATIONS` step (`lib.rs`
  `ANVIL_BACKFILL`) rewrites `transcript`, `pending_jobs`, `turn_usage`, `kanban_boards`,
  `kanban_cards`, `lead` (3 slots; table now inert), `eval_state` JSON and merges `feature_usage`
  `backend:harness` into `backend:anvil`, once; INFO `store: migrated` carries `rows`. Not
  rewritten (read through the aliases): `backend.txt`, `harness_session_id.txt`, Discord thread
  names (the next sync relabels them), memory `experience` / `continuity` history. Tests
  `bot/anvil_rename`; smokes S11.130 (backfill on a snapshot of the installed db), S11.131 (a real
  thread renamed `[Anvil]`).
- Profile backend keys (M10.4d): internal stores (eval target/judge, `[azdo] backend`,
  kanban board/card) hold `anvil` (default profile) or `anvil:<profile>`
  (`harness::PROFILE_KEY_PREFIX`, `backend_profile`, `profile_backend`); `dispatch::BACKENDS` =
  agy, claude, anvil. `prompt_eval::canonical_backend` normalizes input (case-insensitive).
  The two pre-profile variant keys were removed from source (2026-10-25); their one-time
  migrations (lib.rs steps M10.4b / M10.4d) stay as empty steps so the schema version holds.
  `SessionStore::set_backend("anvil:<p>")` stores `anvil` + `profile.txt` = p.
  Local = `profiles::is_local` (loopback / localhost / private host in the profile `base_url`):
  `Models::local_url(backend, cid)` (bare `anvil` + cid = the thread pin, else default);
  `Models::profile_backends()` = one `anvil:<name>` per profile (eval/kanban selects).
  Bot migration step rewrites old keys in `lead` (primary/fallback/fallback2; table now inert), `kanban_boards`,
  `kanban_cards`, `eval_state` body JSON. M10.4e: `harness::VARIANTS` / `variant` /
  `display_name`, `wiring::harness_backends` and the `harness_models` store are gone (migration
  `DROP TABLE IF EXISTS harness_models`); every harness key resolves its model through
  `Models::backend_profile` (badge, `!model`, peak gate, `new_thread_model`), never `model.txt`.
- Default pairs (2026-10-25; z.ai 2026-10-26): `deepseek`, `llamacpp`, `zai` + `glm53*`, `cc` live in `config.example.toml`
  (keyless); startup repair re-adds a missing one every boot ([config](config.md#providers-and-profiles-profilesrs)).
  No hardcoded profile constant left in `profiles.rs` (only names `DEEPSEEK`, `LLAMACPP`, `ZAI`, `GLM53FLASH`).
  `fill(catalog, defaults, provider, profile, [url, key, model])` writes a missing provider/profile from
  `profiles::defaults()` then overlays the given values; no default =
  `config.example.toml has no default pair `<provider>` / `<profile>``.
- z.ai (owner, 2026-10-26): one profile = one model, so each model the picker offers is its own
  profile: `[provider_zai]` + `[profile_glm53]` (`GLM-5.3`), `[profile_glm53flash]`
  (`GLM-5.3-Flash`), `[profile_glm53flashx]` (`GLM-5.3-FlashX`); another model = add a
  `[profile_<name>]` with `provider = "zai"`. Replaced the `openai` pair.
- `seed(config_file, settings)`: runs once in `src/main.rs` after `boot()` (repair already ran),
  before the token check. Retired top-level `DEEPSEEK_API_KEY` line in the file (owner, 2026-10-26):
  non-blank = always overwrite provider `deepseek`'s `api_key` (+ `[anvil] model` as profile
  model when set; only together with the key), then delete the line; blank = only delete it.
  `LLAMACPP_BASE_URL` (else old `LLAMACPP_URL`) set, not the default url, provider `llamacpp`
  absent or still at the default url = fill url (an owner-edited url is never overwritten).
  Missing `config.toml` = `Err` (from `profiles::read`); temp-dir rigs write `""` first. One
  `config::write::apply`. Log INFO `profiles: seeded from old harness keys` (names only) /
  `profiles: nothing to seed` (reason `no old harness key to fill`); failure = WARN
  `boot: profile seed failed`, boot goes on.
- `migrate_flat(config_file)` (2026-10-25): runs after `seed`. Reads the retired `[anvil]` z.ai keys (old
  `[harness]` spelling too; `legacy::RETIRED`: `openai_base_url`, `openai_api_key`, `openai_model`) from the file; all
  three non-empty and provider `zai` absent or keyless = `fill` provider `zai` + profile
  `glm53flash` (url, key, model); then every retired key present is removed. One `write::apply`; none present = no write. Log
  INFO `profiles: retired harness keys migrated` (`removed` names, `moved`; never values);
  failure = WARN `boot: retired key migration failed`. Incomplete keys are dropped, not moved.
  `profiles::add(file, name, url, key, model, context)` writes one provider + profile (smokes).
- `seed_peak(config_file)` (M10.7): runs after `migrate_flat`; DeepSeek-URL providers without a peak key get
  weekday hours ([peak gate](dispatch.md#peak-gate)).

## Key entry
`crates/bot/src/key_entry.rs` (M10.5): `!key <provider>` sets `[provider_<name>] api_key` without
the key ever touching chat. Wiring: `lifecycle.rs` builds one `KeyEntry` (config file, owner,
bind `0.0.0.0:<[anvil] key_link_port>`, default 8767) for `Dispatcher` + `Router`
(`with_key_entry`); `KIND` = `key`.
- `command`: owner only (else `⛔ \`!key\` ใช้ได้เฉพาะเจ้าของบอท (\`DISCORD_OWNER_ID\`)`); unknown
  provider = `❌` + provider names. Card (`DeleteButton::Never`): `🔑 provider \`<p>\` (<base_url>)`,
  `key: ยังไม่ตั้ง | ตั้งแล้ว ✅` (never the value), buttons `saengharness:key:modal:<p>` 📝 and
  `saengharness:key:link:<p>` 🔗.
- 📝 opens a modal `saengharness:key:submit:<p>` with one `key` field; submit defers, then `apply`.
- 🔗 `post_link`: `Links::mint` = 32 random bytes hex (getrandom), single use (`take`), `TTL`
  600 s; starts the axum listener if down (bind error = `❌ เปิดพอร์ต … ไม่ได้`). URL host = LAN IP
  (`lan_ip`, UDP-connect trick) when bound unspecified. `GET /key/{token}` = HTML form (404 when
  used/expired), `POST` = `apply`, result posted to the channel + returned as page. Listener
  closes when no live token is left (after a POST or the TTL timer, `close_if_idle`).
- `apply`: trimmed, blank = `❌ <p>: key ว่าง`; `probe` `GET {base_url}/models` Bearer, 10 s
  (`PROBE_TIMEOUT`); non-2xx/transport = `❌ <p>: key ใช้ไม่ได้ (HTTP 401)`, nothing written. 2xx:
  `redact::global().add_value(key)` (logs + Discord scrub it from now on), then
  `config::write::set` (backup, other lines kept), `✅ บันทึก key ของ <p> แล้ว (models: N)`.
  Logs carry provider + outcome only, never the key.
- Tests `crates/bot/tests/key_entry.rs`; smoke S10.10 `tests/smoke_key_entry.rs` (real Discord
  test channel, real port 8767 over the LAN IP, real llama.cpp probe). Unverified: a real client
  click and a real Discord modal.

## Profile panel
`crates/bot/src/profile_panel.rs` (M10.8): the dashboard ⚙️ `Harness Profiles` button
(`saengharness:main_dashboard:pp:open`, shown whenever `Models::profiles` is wired, any backend)
posts a card (`DeleteButton::Always`) to the dashboard channel. Pure module; the IO is
`Dashboard::profile_click` (`pp:<action>`, owner check = router).
- Card: `⚙️ **Profiles**` lines `⭐|• \`name\` · provider · \`model\`[ · effort][ · ctx N]`
  (⭐ = `Profiles::for_thread(None)`, the 🧮 select's resolver; empty catalog = no ⭐), then
  `🔌 **Providers**` `• \`name\` · base_url · key ✅|—[ · peak <text>]` (never the key).
  A retired provider is hidden here too — `profile_panel::provider_shown(name)` is the one rule
  `dashboard::provider_options` also calls, so an older `config.toml` holding `[provider_agy]`
  and `[profile_agy*]` (Gemini, retired 2026-12-02) shows in neither renderer.
  Controls: select `pp:edit` and `pp:remove` (values `profile:<n>` / `provider:<n>`,
  `Target::parse`, first 25 of the shown entries), buttons `pp:add_profile` (disabled with no
  shown provider), `pp:add_provider`, `pp:refresh`.
- Modals (`out::Modal` multi-input, values `f0..`; router `modal_text` keeps every value in
  order): profile `[name], provider, model, effort, context_tokens`; provider `[name], base_url,
  peak`; edit = prefilled, no name, id `pp:save:<profile|provider>:<n>`; add id
  `pp:save:<profile|provider>`.
- Submit: ack, `save_profile` / `save_provider` (one `config::write::apply`, one backup, result
  must pass `profiles::parse`); refusal = `reply_error` (`❌ ... มีอยู่แล้ว`, `ชื่อ ... a-z 0-9 _ -`,
  `ไม่มี provider \`x\`: มี ...`, `ต้องใส่ model`, `context_tokens ต้องเป็นจำนวนเต็มบวก`,
  `ต้องใส่ base_url`, `peak: <parse error>`, `ไม่มี ... แล้ว`), file untouched. Ok = card
  repainted in place (`queue_edit`), `update()`; a new provider also gets `key_entry::card`
  (keys only through [key entry](#key-entry)). Blank effort / ctx unsets the key.
- Peak text (`parse_peak` / `format_week`): `mon-fri 08:00-11:00,13:00-17:00; sun 10:00-12:00`;
  a group without days = every day; blank = no window. Write: every `peak_<day>` unset, all days
  equal = `peak = "<windows>"`, else `peak = ""` + each non-empty day key.
- Remove: `pp:remove` repaints with `🗑️ ลบ <kind> \`n\`?` + `pp:confirm:<kind>:<n>` ✅ /
  `pp:cancel`. Provider still named by a profile refused (`ยังใช้อยู่ใน profile: a, b`); removed
  default profile sets `[anvil] default_profile = ""` (first profile runs).
- Tests `crates/bot/tests/profile_panel.rs`, `dashboard.rs` `profile_panel_*`; smoke S10.12
  `tests/smoke_profile_panel.rs`. Unverified: a real client click, real modal typing.

## Session file
- `<session-dir>/<id>.json` (default `~/.saengharness/sessions`; the bot always passes
  `--session-dir`). `session::RunState { messages: Vec<common::llm::Message>, output, system, ended_at }` (`system`
  omitted when empty, see System prompt; `ended_at` unix ms, see Context compaction),
  `Output = {"type":"text","text"} | {"type":"error","message"}`. Messages serialize as
  `{"role":"user|system|assistant|tool","content":...}`. Own format: no TS file compatibility.
- `session::save`: write `<file>.tmp-<pid>-<n>`, rename over the file, temp removed on failure.
- Read-allow list given to the runner: session dir first, then `--read-allow` dirs, deduped.

## Events
`harness::events::Event`, serde `type` snake_case, fields camelCase: `start{agentId,
messageHistoryLength}`, `text{text}`, `error{message,source?}`, `tool_call{toolCallId,toolName,
input}`, `tool_result{toolCallId,toolName,output}`, `finish{agentId,totalCost}`,
`ask_user{id,questions[{question,options?}]}`, `reasoning_chunk{agentId,chunk}`,
`policy_violation{role,tool,paths,classes,layer,strike,restored,quarantined,soft,fingerprint,repeat}` (2026-11-25, a role's refused
write; `soft` = the turn went on, `fingerprint`/`repeat` = the refused target and its count this turn (P1), [guard engine](orchestrator.md#guard-engine); human mode `[policy] <role>: <tool> on
<paths> refused`; approval lines are a separate `ApprovalEvent`, [tool approval](#tool-approval)),
`usage{agentId,input,output,cacheHit,cacheWrite?,tokPerS?}` (2026-10-27: run-cumulative token
snapshot after every finished call and at most every 5 s mid-stream; `input` includes `cacheHit`
and `cacheWrite` (omitted at 0; the cc endpoint's `cache_creation_tokens`, 2026-10-30; a hosted
provider never sends one, and the card then says `⬆️💾 —`); the
progress card prices it live; the per-call `SAENGHARNESS_USAGE` lines stay on stderr).
- `--json`: one JSON object per stdout line, then `run_result`.
- Human: `text` on stdout; stderr `error: <msg>`, `[tool] <name>`, `[ask] <question>`,
  `[thinking] <all reasoning so far, whitespace folded>` (one line per delta); a delta ending in
  whitespace keeps one trailing space so the next delta does not glue to its last word.

## Tests and smoke
- `cargo test -p harness` — `crates/harness/tests/headless.rs` (fake `Runner`; the
  CLI headless cases).
- `cargo test --test all smoke_harness:: -- --ignored --nocapture` — real binary: bare 2, help 0, no
  prompt 2, corrupt 3 (file kept), then a real DeepSeek `--force-new --json` turn with a root
  `AGENTS.md` holding a code word: exit 0, `start` first, `run_result` text has PINEAPPLE (prompt
  reached the model), a `SAENGHARNESS_USAGE` line, saved `system` keeps the date placeholder and the
  AGENTS.md block. Needs env `DEEPSEEK_API_KEY`.
- `crates/harness/tests/system_prompt.rs` — knowledge precedence + home file, no-file prompt
  shape, date fills first placeholder only, git truncation + commit order (real git), skills
  precedence / invalid / XML.
- `cargo test --test all smoke_tools:: -- --ignored --nocapture` — ignore chain vs real `git
  check-ignore` on nested rules, negation, anchored and dir patterns.
- Unit: `tools/mod.rs` (coerce, invalid text), `tools/paths.rs`, `tools/ignore.rs` (env template
  policy, default dirs beat root negation, nested rules, env aliases).
- `crates/harness/tests/agent_loop.rs` — loop vs an axum mock (text, tool, unknown tool, bad
  args / invalid / crash, think tags, recovery, give-up after 3, 401, step budget, first
  snapshot, prompt built once then frozen with a fresh date, overflow compacts + retries once,
  second overflow ends the run).
- `crates/harness/tests/tools_web.rs` (20) — `read_url` vs an axum proxy; smoke S5.20
  `cargo test --test all smoke_read_url:: -- --ignored --nocapture` ([read_url](#read_url)).
- `crates/harness/tests/tools_image.rs` (15) — images in `read_files`; smoke S5.21
  `cargo test --test all smoke_view_image:: -- --ignored --nocapture` ([images](#images)).
- `crates/harness/tests/providers.rs` (9) — context window env, retired envs ignored, base URL
  required, effort env, blank key, bundled agent default, idle timeout, output cap env.
- `crates/bot/tests/profiles.rs` (9) — resolver order, no-profile error, `profile_for` re-reads,
  repair adds the default pairs + seed fills only keyless defaults + a removed pair comes back, seed skips unset backends, migrate fills the keyless default `zai` provider + `glm53flash` profile, `seed_peak` fills DeepSeek weekdays once (keeps `peak = ""`, skips other URLs). Smoke S10.6
  `cargo test --test all smoke_profiles:: -- --ignored --nocapture` (bare boot: 3 default pairs, 2 seeded + openai migrated).
- `cargo test --test all smoke_harness_providers:: -- --ignored --nocapture` — S5.4 llama, S5.5 z.ai,
  dashboard model line (needs `[llamacpp] base_url`, `[anvil] openai_*` in `.dev/config.toml`).
- `crates/harness/tests/compact_history.rs` — 35 `compact-history` cases (summary,
  budgets, tail, triggers, overflow wordings, token estimate) + 2 image cases.
- `cargo test --test all smoke_harness_compact:: -- --ignored --nocapture` — two real DeepSeek turns;
  the second with `SAENGHARNESS_CONTEXT_TOKENS=2000` logs `context_limit` compaction,
  `compact_notice` parses it, the answer keeps the first turn's code word. Unit: `run.rs` (drop unanswered, usage line), `log.rs` (levels).
- DeepSeek smokes that spawn the harness directly send the bot's built-in profile env
  (`bot::harness::profile_env(DEEPSEEK_BASE_URL, DEEPSEEK_API_KEY, None)`); `DEEPSEEK_API_KEY`
  from the process env as before.

## Logs
- Missing-task stop (`run::MISSING_TASK_STOP` 3): more than 3 consecutive `agent`/`send_message` calls with no `prompt`/`message`/`brief`/flat brief key (`tools::agents::missing_task`; a bare `send_message` without `to` is a list request and does not count) end the run before the 4th is dispatched: ERROR `op=agent.missing_task_stop {tool,streak,received_keys,next}`, `Output::Error` `Agent run error: stopped after <n> `<tool>` calls in a row without a task ...`. Any other call, or one carrying a task, resets the streak. Tests `agent_loop::missing_task_*`.
- Tool format errors (JSON parse failure, not-an-object, `ToolError::Invalid` incl. unrecognized keys) end with `Example of a valid call: <json>` (`tools::example_hint`: `Tool::example()` else `example_from_schema` of the required keys; 600 chars max, an over-long hand-written example falls back to the schema form). Not added for an unknown/not-offered tool, a cut-off call at the output cap, or a `Refused` call. `agent`/`send_message` carry hand-written examples (brief form for the orchestrator `OrchestratorAgentTool`/`send_message_example(true)`, prompt/message form otherwise). Tests `tools::tests::example_*`, `agent_loop::example_*`, `tools_agents::example_*`.
- No log file: everything is stderr of the `saengharness harness` process.
- `log.rs` `Logger`: `[<ISO ms Z>] [harness:<lvl>] <msg>[ <fields JSON>]`; env `HARNESS_LOG_LEVEL`
  `debug|info|warn|error|silent` (default silent; warn and error always print). Lines: info `Agent
  run start {agent,model,history}`, debug `Start agent <id> step <n>`, warn `Stream recovery:
  continuing the step {source,streak}`, info `Stream-interruption retry succeeded; ...`,
  `run::give_up_log` -> error `Giving up after <n> stream recoveries` (retryable source, streak
  used up) or `Giving up: a <source> recovery is never retried in-process` (guard trip only; an
  output-limit give-up reads `Giving up after 1 stream recoveries`; `{source,streak,next}`), warn instead for `timeout` under `SAENGHARNESS_BOT_IDLE_RETRY`
  (2026-11-17: was always error "repeated stream recoveries", even at `streak: 0`), error
  `Agent execution failed {error}`, error
  `Tool <n> crashed`, warn `Detected too many consecutive assistant messages ...`, warn `Invalid
  stream chunk`, debug `Invalid tool call`, info `Images trimmed {removed,kept,bytes_before,
  bytes_after}` ([images](#images)).
- `common::llm` `tracing` lines (`llm: retrying` ...) are not shown: the harness installs no
  tracing subscriber.
