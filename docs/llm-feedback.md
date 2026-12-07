# llm-feedback

Owner decision 2026-11-21: the bot asks the model how the work itself could be faster — but only
when the owner says so. **No automatic model call, no per-day cap, no config key.** After a turn
that did real work the bot posts one small card with one button in that thread; pressing it (or
typing `!feedback req`) asks the model, in that conversation, what problems it hit and what would make
its work faster.

- Where: `crates/bot/src/llm_feedback.rs` (prompt, parser, store, card, confirmation, predicate).
  Seams: `post_turn.rs` (posts the card), `router.rs` (answers its button), `jobs.rs` (a feedback
  turn's answer becomes the confirmation line, `JobControl::feedback_list`),
  `dispatch/commands.rs` (`!feedback`, `!feedback list`), `dispatch.rs` (the command word),
  `lib.rs` (`MIGRATIONS` step).

## Real work (`llm_feedback::qualifies`)
The card is offered when the verify gate settled `Some(true)`, **or** the repo's working tree
changed since the turn's baseline (`sloppy_guard::repo_changed_since`, same pass as the sloppy
scan). A red verdict (`Some(false)`) or an unverified turn (`None`) with an untouched tree is not
work worth reviewing, so it gets no card. Verify off (the default) still gets the card when the
tree moved. A goal loop turn (`jobs::is_loop_turn`) gets no card even with real work
(`post_turn::Turn.offer_feedback = false`, INFO `post-turn: feedback card skipped`
`reason=goal loop turn`; ROADMAP §4 P3, 2026-11-23: one card per unattended loop turn was spam),
test `jobs::a_goal_loop_turn_offers_no_feedback_card`.

## The card (`llm_feedback::card`)
One content line (`t!`, both languages: `📝 **Review this turn?** …`) and exactly one
`ActionRow` with one `Secondary` button, custom id `saengharness:feedback:ask`
(`llm_feedback::CUSTOM_ID`), label `📝 Get feedback` / `📝 ขอ feedback`. Posted by
`post_turn::check` after the verify notice, `DeleteButton::Reply`; a failed send is WARN
`post-turn: feedback card not sent`. The card is not in the `cards` table: a click carries its own
components, so the router disables the button itself (only the pressed one).
A turn that changed the repo gets `llm_feedback::card_with_sync_docs()` instead: the same row
plus the sync-docs button `saengharness:syncdocs:run` ([sync-docs](sync-docs.md)).

## The prompt (`llm_feedback::ASK_PROMPT`, English only)
```text
Review your execution from the start of this task until now. Report ONLY genuine blockers or high-cost friction you directly experienced with your harness, tools, or system rules:
- `tool`: A tool failed, behaved unexpectedly, had misleading documentation/schema, or a critical capability was missing (forcing a painful workaround).
- `rule`: A system instruction or guardrail blocked valid progress, contradicted another rule, or misled you into wasted steps.
- `friction`: Harness/environment behavior that demonstrably wasted significant time, retries, or tokens.

Strict Filtering Criteria:
- Real & Experienced Only: Report ONLY issues that actually occurred during this run. Do NOT report hypothetical edge cases, minor nitpicks, or generic wishlists.
- Concrete Impact: Every item must state what happened and how it slowed down or blocked your work.
- Harness Only (Zero Codebase Leakage): Critique ONLY the agent harness, tools, and instructions. Never mention files, business logic, bugs, or test failures belonging to the target project/repository.
- Empty by Default: Smooth runs require zero feedback. Returning an empty list is preferred over weak or speculative items.

Output ONLY a single XML block containing valid single-line JSON, with no text before or after it (max 5 items; omit `proposed_fix` if no clear fix exists):
<llm_feedback>{"items":[{"kind":"tool|rule|friction","problem":"<1-3 concise sentences: exact tool/rule, what failed, and cost incurred (max 700 chars)>","proposed_fix":"<optional 1-2 concise sentences: concrete change to tool/rule/harness (max 450 chars)>"}]}</llm_feedback>

If you hit no genuine harness problems, output exactly:
<llm_feedback>{"items":[]}</llm_feedback>
```

Owner 2026-12-03: the prompt above (design `docs/designs/feedback-problem-fix.md`) replaces the
2026-11-27 one; the item is `{kind, problem, proposed_fix}` (`proposed_fix` optional). History:
the 2026-11-21..26 prompt asked for "problems and advice" and models padded it. The "Harness
Only" rule is the owner's 2026-11-22 rule: a feedback item names the tool, the rule or the
friction — never a file, symbol, feature or bug of the codebase the turn worked in (that belongs
to the turn, not to the harness review).

`llm_feedback::repair_prompt(reason)` is the ask, then `Your previous answer's feedback block did
not read (<reason>). Answer again with one block and nothing else: <llm_feedback>…` with `SHAPE`
quoted verbatim. The seam parses its answer with `record` directly. Test
`jobs::the_feedback_repair_turn_quotes_no_stored_item`.

A prompt to a backend is never `t!` ([i18n](i18n.md#prompts-to-backends)); the texts the bot posts
(button label, card line, confirmation, list) follow the UI language.

### No quoting of stored rows (owner 2026-11-27)
The ask and the repair ask carry no stored row. Until 2026-11-26 `llm_feedback::earlier_section`
appended the repo's newest 10 rows ("do not repeat any of it"); it, `QUOTED` and `EARLIER_HEADER`
are gone and `Jobs::prompt` sends the plain ask. Why: the quoted rows primed the model to
paraphrase them and to pad instead of answering "no problem". A repeat is still dropped on insert
(per repo and role, see [Store](#store)), so a repeated ask adds `0 new`. Tests
`jobs::a_feedback_turn_sends_the_plain_ask`,
`llm_feedback::the_prompt_asks_for_real_problems_only_and_allows_an_empty_block`, smoke S11.210 and
S11.242.

## Clicks and commands
- Button (`saengharness:feedback:ask`): `Router::click` (`KIND` = `feedback`) -> `Router::feedback`:
  the prompt goes out as a normal card turn (`Turn { channel, text: ASK_PROMPT, kind: FeedbackAsk }`)
  — the same enqueue a follow-up chip click makes, so no owner typing is needed — and only once
  `turns.send` took it is the button marked pressed (every button disabled,
  `EditQueue::respond_edit`, no chat text, never ephemeral). A second click does nothing (the
  button is disabled); a foreign `saengharness:feedback:*` id or a click with no channel is acked and
  logged; a dropped dispatcher is acked, ERROR `router: feedback turn dropped`, and the button
  stays pressable (ROADMAP §4 P3, 2026-11-23: it was disabled first and left disabled), test
  `router::a_foreign_feedback_id_or_a_lost_dispatcher_starts_nothing`.
- `!feedback req` / `request` / `ask` (any case; owner 2026-11-29, was bare `!feedback`):
  `dispatch/commands.rs` `Dispatcher::feedback` — an idle-independent `Job` on that
  thread with `ASK_PROMPT`, `message: None` (no ⏳ on a message), like `!continue`'s nudge.
  Log `outcome = "ask"`.
- `!feedback list`: the repo's newest 10 rows (`LAST_N`) plus the total, chunked like any command
  reply (`llm_feedback::list_text` -> `render_list`). No repo bound = the empty repo key, named
  `no repo` / `ไม่ผูก repo` in the list (ROADMAP §4 P3: it printed empty backticks);
  an unreadable table = `llm_feedback::unreadable_list()` (WARN).
- `!feedback clear` (`clean` / `remove` / `rm`, any case; owner 2026-11-24): wipes this
  machine's **whole** `llm_feedback` table — every repo key and the no-repo pool, the reset of a
  freshly installed bot — through `JobControl::feedback_clear` → `llm_feedback::clear_text` →
  `clear(conn)` (`DELETE FROM llm_feedback`), and posts `cleared(n)` (`🧹 \`!feedback\` — cleared
  this machine's feedback: n row(s), every repo`). No backend job, no card, no confirm step. A
  failed delete or no bot db posts `clear_failed()` (`⚠️ Could not clear … nothing was removed`,
  WARN). Per repo there is no clear: the store is per machine (`bot.db`), so is the reset.
- `!feedback export` / `!feedback export all` (any case; owner 2026-11-27): posts the rows as a
  Markdown file attachment (`Message.files`, never ephemeral), oldest first, via
  `JobControl::feedback_export` → `llm_feedback::export_files`. `export` = the thread's repo key
  (`repo_key` of the pending repo; no repo = the `""` pool, like `list`); `export all` = every
  repo key of this machine. Layout = `scripts/feedback_dump.py` `render_md`: `## #<id> <date>
  [<kind>] <repo short> · <backend>/<model> <role> <version>` then the text, then (when the row
  has a fix) a line `Fix: <fix>`, a footer
  `-- <n> row(s)`. Name `feedback-<repo short or all>-<YYYYMMDD-HHMM>.md` (unsafe chars `_`; the
  pool is `no_repo`). Size: a file over `EXPORT_PART_MAX` (8 MB, under Discord's 10 MB default
  cap) splits at a row boundary into `…-part<i>of<n>.md`, one message each, each with its own
  footer. No rows = `export_empty` text line (no file); unreadable table / no bot db =
  `export_failed()` line + WARN. Pure builders: `render_export`, `short_repo`.
- Bare `!feedback` (owner 2026-11-29, was the `help` subcommand, which is gone; log
  `outcome = "help"`, no job): `llm_feedback::help_text()`, one line per entry of `COMMANDS`
  (`!feedback`, `list`, `export`, `export all`, `clear`, `req|request|ask`), `t!` th/en.
  `COMMANDS` is the one source: any other argument (`help` included) gets `usage_line()` (every
  command word + `details: type bare \`!feedback\``).

## Parser (`llm_feedback::parse_reply` / `parts`, llm_feedback.rs)
The follow-up chips' tolerance (`claude::stream::strip_and_extract_followups`) on one shared
scanner, `crates/bot/src/tag_block.rs` (ROADMAP §5.4, 2026-11-23): `tag(word)` (the tag rule),
`extract` (outermost blocks + strays + unclosed), `Masked` (code spans), `cut`, `json_to_end`.
Own rules kept (pinned, `llm_feedback::the_feedback_scanner_keeps_strays_and_unclosed_tags_as_text`):
a stray close tag and an unclosed open tag stay text (the chips cut both); a fenced bare tail
is cut from its `{`, so the opening fence stays visible. It answers one of three outcomes (`llm_feedback::Parsed`, owner 2026-11-21):
- `Items(vec)` — 1..=5 usable items: store them, show the confirmation.
- `Empty` — a well-formed block without items (`<llm_feedback>{"items":[]}</llm_feedback>`,
  `<llm_feedback></llm_feedback>`), or a reply that never wrote a block (the model says there is
  nothing to report). Store nothing, show `📝 feedback: ไม่มี feedback` (`llm_feedback::empty_line`),
  never a warning: feedback is not mandatory.
- `Malformed(reason)` — a feedback tag is present but unreadable: the body is not JSON, the JSON is
  the wrong shape (`{"items": "tool"}`), items carry no usable `text`, or every item is blank.
  Store nothing, WARN `feedback: malformed block` with the `reason` field, and the turn is asked
  **once** more in the same thread with `llm_feedback::repair_prompt(reason)` (owner 2026-11-22:
  one, never a loop). Readable the second time: stored, the confirmation is the visible line. Still
  unreadable (or the repair turn errored): post ONE message in the thread
  (`llm_feedback::malformed_note`) naming the reason and the exact shape, and ask no more:
  ``⚠️ The feedback block did not read (<reason>) — answer with one block:
  `<llm_feedback>{"items":[{"kind":"tool|rule|friction","problem":"...","proposed_fix":"..."}]}</llm_feedback>`
  (1..=5 items)``. The note follows the UI language (`t!`), like every text the bot posts.
- A bare trailing `{"items": …}` object or `[…]` array (no tag, a closing fence may follow) is
  read as the block; a bare block that does not read stays visible text (`Empty`, never
  `Malformed`: the tag is what makes a block the model's own marker).

Shapes inside a tag:
- Any tag whose name holds `feedback` (`<llm_feedback>`, `<feedback>`, `<llm_feedback_v2>`,
  `<my_feedback_notes>`), any case; open and close names may differ (any close closes the
  innermost open tag). Every closed block is stripped from the visible reply.
- Body shapes: a `{"items": […]}` object, a bare `[…]` array of items, or one item object per
  line (a nested tag counts as a line break).
- A tag or a JSON block inside a code span (`` `<llm_feedback>` ``) is text, never a block. A
  fenced block holding `"items"` is parsed (the bare form may come fenced).
- Items: `{"kind", "problem", "proposed_fix"}`; `problem` (old shape key `text` still read)
  trimmed and cut to 700 chars (`MAX_ITEM_CHARS`), empty dropped, at most 5 (`MAX_ITEMS`);
  `proposed_fix` (old key `fix`) optional, trimmed, cut to 450 (`MAX_FIX_CHARS`), `""` when absent
  or not a string; `kind` lower-cased and kept when it is `tool` / `rule` / `friction`, else
  `friction` (an old `suggestion` included). `Item { kind, text, fix }`: `text` = the problem.
  `!feedback list` shows a non-empty fix as an indented `Fix: <fix>` line under the bullet.
- An error turn keeps its error text (no confirmation) and stores nothing.

## Store
`llm_feedback` in `bot::MIGRATIONS` (`llm_feedback::SCHEMA`, lib.rs:287), bot.db:
`id INTEGER PRIMARY KEY, ts INTEGER, job_id TEXT, channel_id INTEGER, repo TEXT, backend TEXT,
model TEXT, kind TEXT, text TEXT`, index on `repo`; three append-only steps at the end of
`bot::MIGRATIONS` (owner 2026-11-27; the shipped `SCHEMA` is untouched) add
`version TEXT NOT NULL DEFAULT ''` (`llm_feedback::VERSION_SCHEMA`, = `crate::VERSION` of the exe
that stored the row) and `role TEXT NOT NULL DEFAULT ''` (`ROLE_SCHEMA`, = `Meta.role`). Owner
2026-12-03 adds `fix TEXT NOT NULL DEFAULT ''` (`llm_feedback::FIX_SCHEMA`, last in
`bot::MIGRATIONS`, = the item's `proposed_fix`). Old rows keep `''` in all three (no backfill; old
rows keep kind `suggestion`). Dedupe stays on the problem text (`text`).
- `role` = the agent id that answered (`llm_feedback::role_of(backend, mode)`): `orchestrator`
  for an orchestrator turn, `base3` for a direct Anvil turn, the child's `agent.json` `agent`
  (`scout` / `coder` / `reviewer` / `writer` / `browser`) for a
  [sub-agent ask](#sub-agents-orchestrator-mode), `''` for Claude / agy (no agent id).
- `repo` = `llm_feedback::repo_key(path)` = `memory_ui::project_of` (`git:<remote>` in a git repo,
  the path key outside; the key goals and preferences use), since 2026-11-23 (ROADMAP §4; was the
  raw folder path). Worktrees of one repo share one list. Rows stored before keep
  their path key (no migration). No repo bound = `""`.
- `insert(conn, meta, items) -> usize`: one row per item, **deduped per repo and role** on the text's normal
  form (`preference::norm`: lower case, whitespace runs folded; the preference store's `rule_norm`
  rule) against the repo's stored rows of the same role and the earlier items of the same call (ROADMAP §4 P3,
  2026-11-23; was the exact trimmed text), so a repeated feedback turn inserts nothing and still
  reports the total. Returns how many rows were new. No `text_norm` column: the repo's texts are
  read and normalized per insert (`ponytail:` note in the code). Test
  `llm_feedback::the_store_dedupes_on_the_normal_form_of_the_text`. The same text from two roles
  stores twice (an orchestrator item no longer hides the coder's), test
  `llm_feedback::a_row_carries_the_version_and_role_and_dedupes_per_role`.
- `count(conn, repo) -> i64`, `last(conn, repo, n) -> Vec<Entry>` (newest first; `Entry` has `role`, `!feedback list` prints
  `• `kind` `role` text`, the role omitted when blank),
  `clear(conn) -> usize` (every row of every repo; `!feedback clear`, owner 2026-11-24).
- Errors are WARN lines, never panics: `llm-feedback: not stored`, `llm-feedback: count failed`,
  `llm-feedback: list failed`, `llm-feedback: clear failed`; the visible line still renders (`0 ใหม่
  · ทั้งหมด 0`, `clear_failed()`).

### Reading the stored rows
In Discord: `!feedback list` (newest 10 of the bound repo only); `!feedback export` / `export all`
(whole repo / whole machine as a file). Everything, every repo, without
the bot: `scripts/feedback_dump.py` (Python 3, stdlib only, Windows/Linux/macOS; read-only
`mode=ro`, safe while the bot runs; stdout forced to UTF-8).

```
python scripts/feedback_dump.py                  # every row, markdown, oldest first
python scripts/feedback_dump.py --stats          # counts per repo / kind / model / role / version
python scripts/feedback_dump.py --since 2026-11-24 --kind tool --repo cpp
python scripts/feedback_dump.py --role coder     # one agent's rows (orchestrator | coder | base3 | ...)
python scripts/feedback_dump.py --json           # one object per line (id ts repo backend model kind text version role)
python scripts/feedback_dump.py --db <path>      # another machine's saengharness.db
```

- DB lookup: `--db` > `$SAENGHARNESS_DATA_DIR/saengharness.db` > dir of `$SAENGHARNESS_CONFIG` >
  `%LOCALAPPDATA%\Saengharness` (Windows) / `~/.local/share/saengharness` > `<repo>/.dev` (the test
  bot). The markdown ends with `<!-- N rows from <db> -->` so the reader knows which file it read.
- Markdown row: `## #<id> <date> [<kind>] <repo short name> · <backend>/<model> [<role>] [<version>]`
  then the text, then `Fix: <fix>` when non-empty (`fix` column, 2026-12-03; an older db dumps a
  blank fix; JSON gains a `fix` key). A `PRAGMA table_info` guard lets a db from before 2026-11-27 (no `version` /
  `role` column) dump with both blank; `--role` on it exits 1 (`--role: this db has no role column`).
  `--kind`: `tool | rule | friction | suggestion`; `--repo`: substring of the key (`cpp`,
  `saengharness`); `--since`: ISO date.
- Exit 0 = printed (0 rows is still 0); 1 = no db found (stderr lists the paths tried), no
  `llm_feedback` table, or a bad `--since`/`--kind`.
- Test: `python -m unittest scripts.test_feedback_dump` (temp db: filters, renderers, lookup order).
- The same repo appears under two keys (its path key for rows before 2026-11-23, `git:<remote>`
  after): `--repo` by the folder/remote name catches both. Triage of the rows (themes, value ÷
  cost, split by verdict): [llm-feedback-triage](llm-feedback-triage.md) (was the root
  `FEEDBACK.md` until 2026-11-24); run `--since <its date>` before editing it.
- The table is per data dir, so per machine: ids restart at 1 in every db and nothing syncs rows
  between machines (no code deletes `llm_feedback` rows; `forget::wipe_db` skips the table).
  Checked 2026-11-24: the triage's first 39 rows (`#n`, snapshot A) (claude/glm models, this repo + `cpp`) are not
  in Sun-PC's `%LOCALAPPDATA%\Saengharness\saengharness.db`, whose 48 rows are 3 game repos, DeepSeek
  V4.1 Flash only, and its log has only those 6 `llm-feedback: turn ... outcome=stored` lines.
  Before a re-triage, note the host and the db path from the markdown footer, and compare
  snapshots by `(ts, text)`, never by id. The store dedupes per repo key, so dedupe across a
  repo's two keys on normalized text yourself.

### Why a repeat ask adds nothing
The count is **per repo**: `total` is `count(conn, repo)`. The ask limits the model to 5 items, so
each turn returns up to 5; a second ask in the same thread usually repeats texts the table already
holds, and `insert` skips every text it already has for that repo and role: `0 new · total
unchanged` in the log (`new=0`) and on the line. Three asks in three threads = three repos x 8 rows
(checked 2026-11-22: 24 rows, three job ids, all `items=8 new=8 total=8`). Asking in a fresh repo
starts its own total at 0.

## Flow (a feedback turn)
1. The card's button or `!feedback req|request|ask` starts a normal job in the thread with `ASK_PROMPT`; the ask
   the backend receives is that plain prompt (no stored row quoted).
2. The backend answers in the same conversation (its own history: it sees the work it did).
3. `Jobs::run_job`, before delivery: `llm_feedback::turn(&cards, &meta, job.kind, &result, error)`
   — only for a `TurnKind::FeedbackAsk` job and only a good turn. **The job's kind, never the
   composed prompt** (`memory_suffix`, the goal/preference blocks and their contracts, the multi-item
   block, the tree-watch note, the new-thread rules + language anchor all ride the same prompt):
   `is_ask` on the composed text never matched, so the raw `<llm_feedback>` block was delivered as
   chat text (job f2081df6, fixed 2026-11-22). `meta` = job id, channel, `repo_key` of the thread's
   pending repo (empty when none), backend, the job's model, `role` (`role_of`). A `FeedbackAsk` turn skips the memory
   feed (no experience row, no observer, no learning: `TurnKind::is_meta`), and its line always
   posts, even when `STREAM_NARRATION` already streamed the raw answer (`jobs::narration_shows_it`).
   With `STREAM_NARRATION` the narrator never posts the block itself: `jobs` marks the job
   (`LiveProgress::hide_feedback`), each flush goes through `llm_feedback::narration_split`
   (whole blocks cut like `parts`; an open tag outside code holds the tail until the next flush
   closes it; one still open at job end is dropped, INFO `progress: narration dropped`
   reason=`unclosed feedback block at job end`).
4. `record` parses the block (`llm_feedback::Parsed`), stores the items of an `Items` outcome,
   reads the repo's total, and returns one line.
5. `Malformed` only: one repair turn in the same thread — `llm_feedback::repair_prompt(reason)`
   through the same backend (`runner.run`, `jobs.rs`), its answer parsed with `record` (never
   `turn`: the repair prompt is not the ask). A readable second block stores and shows the
   confirmation; a second failure, or an error result, keeps the note (`llm-feedback: repair` WARN).
   The repair exchange is not appended to the transcript (the backend session still holds it).
6. Orchestrator mode only: [sub-agent asks](#sub-agents-orchestrator-mode) run now and the line
   below becomes the combined one.
7. The thread shows that line instead of the model's prose: `📝 feedback: N ใหม่ · ทั้งหมด M`
   (`📝 feedback: N new · M total`), `llm_feedback::confirmation`; `Empty` shows
   `📝 feedback: ไม่มี feedback` and a second `Malformed` shows the shape note (see the parser). The
   stripped prose is not posted; its length is logged (`len`).

## Sub-agents (orchestrator mode)
Owner 2026-11-27. When `RunBackend::agent_mode` of the thread is `Orchestrator`, the bot asks every
sub-agent that worked since the thread's previous ask, after the orchestrator's own turn (and its
repair) is recorded; direct Anvil and Claude / agy turns ask no child.
- Chosen: the **bot resumes each child directly**. Rejected: relaying through the orchestrator
  (a role child refuses a free `send_message`, `crates/harness/src/tools/agents.rs` brief guard; the
  role label would be model-typed; the relay burns orchestrator tokens).
- Which: `llm_feedback::children_to_ask(session_dir, since)` — folders
  `<session dir>/agents/<name>/` with a readable `agent.json` (`description, profile, model, agent,
  cwd, read_only, parent_tree`) and a `main.json` session file newer than `since`
  (`last_ask_mark`: the unix second in `<session dir>/feedback_ask.ts`, written by
  `write_ask_mark` once the previous ask finished its child asks, so the asked children's own
  session writes are not newer than it; absent = 0 = every child). Not the newest stored row (the
  first version): an ask whose answers stored nothing never moved it, so the same children were
  asked again and again (token cost). Newest first, at most `MAX_CHILD_ASKS` = 8 (the rest: WARN
  `llm-feedback: children over the cap skipped`). A bad `agent.json` or a folder without a session:
  WARN `llm-feedback: agent.json unreadable`, skipped.
- How: `RunBackend::ask_child` -> `Backends::ask_child` (`backends/harness_turn.rs`, a thin wrapper: the
  profile via `harness::resolve_child_profile`, argv + env + cwd via the side-effect-free
  `harness::child_ask_plan` -> `ChildAsk {args, env, cwd, model}`; model = `agent.json` model, else the
  profile's) runs
  `harness::argv(child dir, role, model, cwd, false)` + `--read-only`, i.e. `harness run --headless
  --session-id main --session-dir <child dir> --agent <role> --json --read-allow-all --model <m>
  [--cwd <dir>] --read-only`, `ASK_PROMPT` on stdin, env as the `agent` tool spawns a child
  (`SAENGHARNESS_AGENT_DEPTH=1`, `SAENGHARNESS_AGENT_PARENT_TREE` from `agent.json`, the child's profile
  env via `sub_agent_profile` at the `agent.json` `effort` when present (`harness::resolve_child_profile`), or the thread profile when `profile` is blank, skill / roles dirs,
  `SAENGHARNESS_BACKEND_RULES_FILE`). `--read-only` always: feedback needs no edit and a merged
  child's worktree may be gone. `--cwd` = `Meta.cwd` if it still is a directory, else the thread's
  repo, else none. Run under `spawn_watched` (log tag `.feedback-child`).
- Sequential. Each reply is parsed with `record_new` and stored with `role` = `agent.json` `agent`;
  a `Malformed` child answer gets no repair turn (the WARN `feedback: malformed block` stands).
- Line: one combined confirmation `llm_feedback::combined_confirmation(per_role, total)`, e.g.
  `📝 feedback: 5 new · 23 total (orchestrator 2, coder 2, reviewer 1)` (Thai: `5 ใหม่ · ทั้งหมด 23`);
  zero-count roles are omitted. When no child qualified, the orchestrator's own line stands. When
  the orchestrator's own block is still unreadable after the repair turn, its `malformed_note` stays
  on its own line above the combined line (test
  `jobs::a_malformed_orchestrator_note_stays_visible_next_to_the_child_counts`).
- Failures: spawn error, non-zero exit, empty or error reply: WARN `llm-feedback: child ask failed`
  (op, job, channel, child, role, error, `next=skip`); the next child still runs.
- Tests: `harness_child_ask::` (`crates/bot/tests/harness_child_ask.rs`: `--read-only` last, session dir / id / agent, model fallback, depth 1, parent tree and rules-file env only when present, cwd fallback to the pending repo, blank profile = thread default, unknown profile = `Err`),
  `llm_feedback::children_to_ask_filters_by_mtime_caps_and_skips_bad_folders`,
  `llm_feedback::the_combined_confirmation_sums_the_agents`,
  `jobs::an_orchestrator_feedback_turn_also_asks_its_children` (fake runner: 3 children asked with
  their roles, one fails, the others store, combined line), `jobs::a_direct_feedback_turn_asks_no_child`
  (row role `base3`); smoke S11.284
  (`smoke_llm_feedback::an_orchestrator_feedback_turn_stores_the_childs_role_and_the_version`).
  Unverified: a real orchestrator and children on a live model (the smoke uses a scripted provider).

## Log lines (target `bot::llm_feedback`, prefix `llm-feedback`)
- INFO `llm-feedback: turn` — job, channel, backend, `items` (parsed), `new`, `total`, `len` (the
  stripped prose), `outcome` (`stored` | `count failed` | `not stored` | `empty`). Every feedback
  turn; `empty` = nothing to report (no rows, no warning).
- WARN `feedback: malformed block` — job, channel, backend, `reason` (`the block is not JSON` |
  `the block is not an items array` | `no item carries a usable text`), `len`. The owner's wording
  (2026-11-21); it shares the `feedback:` prefix with the 👍/👎 feature ([feedback](feedback.md)),
  so `diag feature feedback` shows both.
- INFO `llm-feedback: repair turn` (job, channel, `reason`, `len`) — the repair ask really ran, or
  WARN `llm-feedback: repair` (`reason`, `outcome` `repair turn failed; the note stands`) when it
  errored; WARN `llm-feedback: repair task failed` (job, error) when the blocking task died.
- Sub-agent asks: INFO `llm-feedback: asking sub-agents` (op=child_asks, job, channel, since,
  count), INFO `harness: child feedback ask` (op=child_ask, child, role, model, cwd), INFO
  `llm-feedback: child answered` (child, role, new), WARN `llm-feedback: child ask failed`, WARN
  `llm-feedback: ask mark unreadable` (then every child is asked), WARN
  `llm-feedback: ask mark not written` (the children are asked again next time), WARN
  `llm-feedback: agents dir unreadable`, WARN `llm-feedback: child block malformed` (op=child_ask,
  job, channel, child, role, reason, `next=skip`; no repair turn for a child, its generic `feedback:
  malformed block` WARN also fires).
- WARN `llm-feedback: not stored` (job, path, error), `llm-feedback: count failed`,
  `llm-feedback: list failed` (path, error).
- `post-turn: feedback card not sent` (job, channel, error) — `post_turn.rs`.
- `router: feedback click` (channel), `router: feedback click skipped` (custom_id, reason
  `no channel`), `router: feedback click acked only` (reason `unknown action`), `router: feedback
  turn dropped` (channel, reason `no dispatcher`).
- `cmd: feedback` (channel, arg), `cmd: feedback result` (channel, outcome `ask` | `usage`),
  `cmd: feedback list` (channel, path, len), `cmd: feedback list` (channel, reason `no repo
  bound`), `cmd: feedback list not read` (channel, reason `no bot db`); `cmd: feedback clear`
  (channel, arg, len), WARN `cmd: feedback clear not run` (channel, reason `no bot db`); INFO
  `llm-feedback: cleared` (`gone`), WARN `llm-feedback: clear failed` (error, `next = the rows stay`).
- `cmd: feedback export` INFO (channel, scope = repo key or `all`, rows = 0 for the empty line;
  per posted file: file, bytes), WARN `cmd: feedback export not read` (channel, op, scope, reason
  `no bot db or unreadable`, next `nothing posted`), WARN `llm-feedback: export failed` (op,
  scope, error, next); `cmd: feedback result` outcome `help`; a failed upload = existing WARN
  `dispatch: reply not sent`.

## Tests
- `llm_feedback::the_narration_split_cuts_whole_blocks_and_holds_an_open_one`,
  `live_progress_stream::a_feedback_job_narration_hides_the_raw_block` (a block split by a tool
  call posts `Notes.` then `Bye`; an unmarked job narrates as before); smoke S11.221.
- `crates/bot/tests/tag_block.rs` (5) and `prompt_notes.rs` (1): the shared scanner and renderer.
  Live smoke S11.234 (`smoke_feedback_stores`): one real DeepSeek reply with both blocks read by
  both parsers, stored, listed, posted to the test channel.
- `crates/bot/tests/llm_feedback.rs` (23): every parser shape, a tag inside backticks, caps and
  kind normalizing, insert/dedupe/count/last N, the WARN path on a db that never migrated, the
  list, the card's one button, the qualifying table, the turn seam and the language arms, plus the
  three outcomes (`a_reply_with_nothing_to_report_is_empty_and_stores_nothing`,
  `a_malformed_block_tells_the_model_the_shape_and_stores_nothing`,
  `the_three_outcomes_stay_distinct_and_the_note_follows_the_language`), and the 2026-11-27 pins
  (`the_prompt_asks_for_real_problems_only_and_allows_an_empty_block`,
  `a_row_carries_the_version_and_role_and_dedupes_per_role`, the child-list and combined-line tests
  of [Sub-agents](#sub-agents-orchestrator-mode)).
- `jobs::a_feedback_turn_with_injected_blocks_still_stores_its_block` — the same turn with a
  preference block on the prompt (the composed-prompt regression, job f2081df6): the confirmation
  line, the stored row, never the raw block.
- `jobs::a_malformed_feedback_block_gets_one_repair_turn` — two backend turns, the second holding
  the reason and the shape; the repaired block stores and shows the confirmation.
  `jobs::a_second_malformed_block_posts_the_note_and_asks_no_more` — never a third ask, the note
  as the visible line, nothing stored.
- `llm_feedback::the_prompt_forbids_repo_specifics_and_the_repair_names_the_reason` — the owner's
  2026-11-22 sentence is in `ASK_PROMPT`; the repair prompt is the ask + reason + shape and is not
  a plain ask.
- `router::a_feedback_click_starts_the_feedback_turn_and_marks_the_button`,
  `router::a_foreign_feedback_id_or_a_lost_dispatcher_starts_nothing`.
- `commands::feedback_command_asks_now_or_lists_this_repos_rows`.
- `jobs::a_changed_tree_offers_the_one_button_feedback_card`,
  `jobs::a_feedback_turn_stores_its_block_and_shows_one_confirmation_line`,
  `jobs::a_feedback_turn_sends_the_plain_ask` (the backend prompt holds no stored row, the reply's
  new item joins it, the block never hits the chat).
- Live smoke `smoke_llm_feedback::the_ask_quotes_no_stored_item_and_the_model_adds_new_ones`
  (S11.210): a real `saengharness harness run` against a scripted provider — the captured body holds
  the problems-only sentences and no stored item, the answer's three items store next to the old
  row (`3 new · 4 total`), and an identical second ask stores nothing (`0 new · 4 total`).
- Live smoke `smoke_llm_feedback` S11.204 (`tests/smoke_llm_feedback.rs`): a real
  `saengharness harness run` turn against a scripted local OpenAI-compatible provider answers with an
  `<llm_feedback>` block; the bot's own `harness::parse_result` + `llm_feedback::turn` store three
  rows in a real bot.db, the count and the list read back, the confirmation renders, and a second
  identical turn reports `0 new`. S11.207 (same file, `a_composed_prompt_turn_still_stores_its_block_on_the_seam`):
  the real turn's prompt is `ASK_PROMPT` plus a preference block and the language anchor; the smoke
  feeds the seam `TurnKind::FeedbackAsk` (the composed text is never read) and it still stores the
  3 rows and shows one line. S11.208 (same file,
  `a_malformed_answer_gets_one_repair_turn_and_then_stores`): two real turns — the first provider
  answer is not JSON inside the tag (the ask body carries the no-codebase rule), `record` gives the
  note and stores nothing; the second turn sends `repair_prompt` (the reason is in the body) and
  its block stores 3 rows, the confirmation renders. No Discord: the card and the click are
  unit-tested (a real client click is unverified).

- `!feedback export` / bare `!feedback` (2026-11-27; `help` until 2026-11-29):
  `llm_feedback::the_export_filters_the_scope_orders_oldest_first_and_counts_rows` (scope filter,
  oldest first, role + version in the header, footer count, numbered parts, empty = no file, dead
  table = `None`), `llm_feedback::help_lists_every_subcommand_and_the_usage_line_points_at_it`,
  `commands::feedback_export_posts_a_file_and_help_lists_every_command` (words any case, scopes
  asked, no rows text, no db failure line, help, usage line); smoke S11.285
  `smoke_llm_feedback::export_posts_this_repos_rows_as_a_file_and_export_all_every_repos` (real
  thread, attachments downloaded back).
- `!feedback clear` (2026-11-24): `llm_feedback::the_store_clears_every_repo_and_reports_the_count`
  (three keys + the pool → `clear` = 4 then 0; `clear_text` = `cleared(n)`; a dropped table =
  `clear_failed()`), `commands::feedback_clear_wipes_the_machines_table_and_posts_the_count` (the
  four words any case through the fake, no bot db = the failure line, no job queued, the usage
  line names `clear`); smoke S11.254
  `smoke_llm_feedback::the_clear_command_wipes_every_repos_rows_on_this_machine` (real dispatcher
  in a real test-channel thread, 4 seeded rows of 3 keys in the real bot.db → 0, both lines read
  back, no job).

## Not here
- No config key, no scheduler, no cap: nothing runs unless the owner presses the button or types
  the command.
- No per-repo clear and no undo: `!feedback clear` is the whole machine (`bot.db`), by owner order
  2026-11-24; dump first with `scripts/feedback_dump.py --json` when the rows matter.
- Readers of the rows: `!feedback list` and `scripts/feedback_dump.py` (the ask no longer quotes
  them). No `!learn`/prompt-eval pass reads them yet; they are stored per repo so a later pass can
  turn them into rule or tool changes.
- Teacher tag (ROADMAP §4 P3, traced 2026-11-23, not changed): learning runs on
  `learning::LEARNING_CHANNEL` = `999`, `memory::experience::TEACHER_CHANNEL_ID` = `-999` tags a row
  `teacher_run`. The mismatch is harmless today: teacher/judge runs go through `RunBackend::run`
  directly, never `Jobs::run_job`, so they never reach `memory_feed` and no experience row is
  written for them under either id. Aligning the ids only matters once a teacher run is fed; the
  v2 auto-improve (`active_skills: None` in `jobs.rs`) is a separate learning feature, not a
  feedback bug.
