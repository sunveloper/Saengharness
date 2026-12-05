# dispatch

- Where: `crates/bot/src/dispatch.rs` + `crates/bot/src/dispatch/difflib.rs`, `crates/bot/src/retired.rs`, `crates/bot/src/state.rs`, `assets/help.md`; integration tests `crates/bot/tests/{dispatch,dispatcher,retired,help,sequence_matcher,state}.rs`, `dispatcher.rs` over the fake Discord `crates/bot/tests/fake/mod.rs`. Covers the message handler, the command chain, the shorthand table, backend validation, the retired-backend note, bare-path and repo-prompt helpers, seen-message dedupe and the startup help text.
- Callers: [lifecycle](lifecycle.md) (`Bot::assemble` = `Dispatcher::new` from `DISCORD_CHANNEL_ID` + `DISCORD_OWNER_ID`; `Bot::on_message` per gateway `MessageCreate`; the turn pump = `Input::Turn`); to come: M3 job runner (the `Job` receiver, drained with a warn by boot today; `pending_repo_path`).
- Rule: every reply is a normal message in the message's own channel through `Out` (never ephemeral); retired keys are spelled only in `retired.rs` (`dispatch.rs` reads them from `retired::KEYS`).
- Design: [Message dispatch](architecture.md#message-dispatch), [Threads](architecture.md#threads), [sec2](architecture.md#design-notes-sec2), [Plan](architecture.md#plan) M2, [Open](architecture.md#open) 1 and 19.

## Dispatcher (`dispatch.rs`)
- Types: `Incoming{id, channel, parent: Option<channel>, author, own, content, material, title: Option<String>}`; the gateway fills `own` = the bot wrote it, `parent` = the thread's parent (`None` outside a thread), `material` = attachments or forwarded messages came with it, `title` = the title fallback past its caption step (the dispatcher tries the caption first; boot fills it, [lifecycle](lifecycle.md#bot-assemble-handle-on_ready)). `Input::{Message(Incoming), Turn(router::Turn)}`. `Job{channel, prompt, message: Option<MessageRef>, new_thread, repo: Option<PathBuf>}`. `Namer = Box<dyn Fn(u64, &str) -> String + Send + Sync>` (parent channel + thread title to name; boot passes `thread_naming::format_thread_name` with `SessionStore::get_backend(channel)`: the `!backend` choice, else `BootSettings::backend`).
- `Dispatcher::new(Out, main: Option<Id<ChannelMarker>>, owner: Option<Id<UserMarker>>, Namer, UnboundedSender<Job>)`; `handle(&self, Input).await`. `with_dashboard(Arc<Dashboard>)`: repainted after `!backend` switches the main channel.
- A message, in order:
  1. `own`: dropped.
  2. Heard: `main` unset, or `channel == main`, or `parent == main` (`_channel_matches`); `owner` unset or `author == owner`; else dropped silently.
  3. Dedupe: `Seen::first(id)`; a replayed id is dropped.
  4. `stripped = content.trim()`. `parse(stripped)`: `!research` gets `retired::RESEARCH`; with `with_commands` set the commands of the section below run (section below); every other chain command is consumed, info `command unsupported`.
  5. `shorthand(stripped)`: `help` sends `help_text(main.is_some())` cut by `chunk_text(_, DISCORD_CHUNK_SIZE)`, one message per chunk; a retired key gets `retired::reply(key)` (`_retired_backend_reply`); any other key is consumed, info `shorthand unsupported`.
  6. `trigger` = the raw `content.starts_with("/agy")` (`TRIGGER`). `main` unset, no trigger, no material: dropped.
  7. Caption: trigger = `content[4..].trim()`, else `stripped`.
  8. `bare_path(caption)`, **main channel only** (owner 2026-11-11): inside a thread the same text is an ordinary prompt. Not a folder (`is_dir` in `spawn_blocking`) sends ``❌ ไม่มีโฟลเดอร์นี้อยู่จริง: `{path}`\nส่ง path ใหม่มาบรรทัดเดียว หรือกด `💻 My Computer` บน dashboard เพื่อเลือกจากรายการ`` to the message's channel and stops, before any thread; a folder makes the prompt `repo_instruction_prompt(path)`, `Job.repo = path`, the title `leaf(path)`. Once the thread is open the message is deleted (owner 2026-11-20: `มันรก`, it cluttered the main channel): `Out::delete` right after `create_thread_from_message`, `old` = the message, info `dispatch: path message deleted` (`channel`, `thread`, `message_id`), a failed delete = WARN `dispatch: path message not deleted` (left in the channel, the job still runs). A message-started thread survives its own deletion (live spike 2026-11-20: starter 404, thread alive and not archived), so the thread keeps working. A dropped file's message is never deleted (its attachment is the content); the same text typed inside a thread is an ordinary prompt and stays.
  8b. Main channel with no folder path, no attachment and no `/agy` trigger: the message is ignored — no thread, no reply, no job (owner 2026-11-11). Commands and shorthands still run (they are handled before this point).
  9. Outside a thread (`parent` is `None`): a thread on the message named `namer(channel, title)`, title = the folder leaf, else the caption, else `Incoming.title`, else `agy session`; `Out::create_thread_from_message` redacts the name. An error: warn `thread not opened; the job stays in the channel`, the job runs in the message's channel (`except discord.DiscordException: pass`).
  10. Prompt empty and no material: a trigger gets ``พิมพ์ `/agy <ข้อความ>` เพื่อถาม Gemini ครับ`` in the message's channel, else nothing; the thread of step 9 is already open.
  10b. Thread message (`parent` set), after the peak gate: `Dispatcher::hold` ([held-message](held-message.md)). With `with_held(cards, jobs)` wired (boot: `BootSettings::hold_busy_messages`) and `jobs.running(channel)` non-empty: a held card (`held_message::message(.., View::TurnRunning)`, no ✖) is posted, stored with `turn_job` = the first running id, no job; return. Card send / store failure = ERROR `op=held_message` + `next="message sent as a normal turn"` (an orphan card is deleted), falls through. Then `typed_prompt(out, gate_replies, wakeups, channel, prompt)`: `gate_card::Replies::answer` then `wakeup::with_notes` (shared with the held card's `Send now`).
  11. `Job{channel: the new thread or the message's channel, prompt, message: Some(the message), new_thread, repo}` onto the queue (`_start_agy_job`).
- A card turn (`Input::Turn`): `Job::synthetic(turn.channel, turn.text, turn.kind)` (`router::Turn.kind`: `Owner` for a card that carries the owner's pick, `FeedbackAsk` for the feedback button); no filter, no parse, no dedupe.
- `Job::synthetic(channel, prompt, kind)` (ROADMAP §5.2, 2026-11-22/23): the one bot-typed turn constructor = `message: None, new_thread: false, repo: None, backend: None, kind`. Every bot-typed caller uses it (card turn, `!continue`, `!feedback req`, `!browser`, goal turns, `!auto`/goal-loop/continue/chain steps in `jobs.rs`, scheduler, `!work` host, kanban `Job{new_thread, ..synthetic}`, session-limit retry `Job{backend, ..synthetic}`). Not converted: owner-message jobs (`message: Some`), the explorer's new-thread `Job{repo: Some, new_thread: true}`, `update.rs`'s parked-job decode. - `Job.kind: dispatch::TurnKind` (2026-11-23) = `Owner` (owner message, default) | `Bot` (`!auto`, `!continue`, chain, scheduler, `!work`, kanban, session-limit retry, explorer, goal draft) | `GoalLoop` (`GOAL_START_PROMPT`/`GOAL_LOOP_PROMPT` turns) | `FeedbackAsk` (`!feedback req|request|ask`, card button) | `Browser` (`!browser`) | `PolicyResume` (the resume turn after an orchestrator policy violation below the strike limit; prompt = the English warning; keeps the strike count, [orchestrator](orchestrator.md#kill-switch)). Policy reads the kind, never the prompt text: `long()` = watchdog long cap (`Backends::spawn_watched` reads `Pending::kind(job_id)`, recovery reads `Marker.kind`), `allows_suite()` = R6 off (rule hook context + `rule_check::Turn.allow_suite`), `FeedbackAsk` = the feedback seam (`llm_feedback::turn(.., kind, ..)`, `Jobs::prompt` earlier-items section). Stored: `pending_jobs.kind` (`session::pending::KIND_SCHEMA`, old rows `owner`) and the parked update `Body.kind` (`serde(default)`). Removed: `goal::is_loop_turn`, `llm_feedback::is_ask`, `watch::long_turn`. One `dispatch::channel_id(i64)` replaces the copies in `scheduler.rs` / `kanban_runner.rs`. Not done: `start_logged` (each caller already logs its own `queued`/`dropped` line with its own fields; a shared wrapper would only rename them). Tests `jobs::the_suite_approval_follows_the_job_kind_not_the_prompt_text`, `session_pending::write_load_update_delete_roundtrip`, `watch::browser_and_goal_turns_get_the_long_total_cap`; smoke S6.24.
- Logs: warn `reply not sent` (`%error`), `thread not opened; the job stays in the channel` (`%error`), `job queue closed; the job is dropped`; info `command unsupported` (`command`), `shorthand unsupported` (`key`).

## Commands and shorthand (`dispatch.rs`, `dispatch/difflib.rs`)
- `parse(stripped) -> Option<&'static str>`: the first chain entry, on the lowercased text (`COMMANDS`, 43): Prefix (`starts_with`, so `!backendx` is `!backend`) `!backend !model !account !learn`; Word (first whitespace word) `!memory`; Prefix `!research !progress`; Word `!kill !skill !skills`; Prefix `!terminal`; Args (the whole text or the name and a space) `!ls !explorer`; Word `!continue !clear !compact !work !kanban !usagedash !eval !evaluate !goal !emails !kept !tool !feedback !auto`; Args `!tokens !token`; Word `!sync-docs !sync-doc !syncdocs !syncdoc` (last, owner 2026-12-03, [sync-docs](sync-docs.md): `mark_synced` then `Job::synthetic(.., sync_docs::PROMPT, TurnKind::Bot)`) (Saengharness only; `!worktree` handoff removed by the owner 2026-11-23). Before `parse`, `Terminal::handle` takes `!terminal ...` and any message in a live session thread ([terminal](terminal.md)); `!ls` / `!explorer` go to `Explorer::command`.
- `shorthand(stripped)`: `!` first and no ASCII space, then `match_shorthand` of the rest.
- `match_shorthand(candidate)` (`_match_shorthand_command_fuzzy`): trim + lowercase; empty = `None`; an exact key wins; else the best `max(difflib::ratio(candidate, key), char_overlap_ratio(candidate, key))`, strict `>` so the earlier key wins a tie, accepted at `>= 0.8` (`THRESHOLD`, `BACKEND_FUZZY_MATCH_THRESHOLD`). Table order: `SHORTHANDS` (10: `help usage progress balance harnessnew clear ls eval evaluate model`), `BACKENDS` (3: `gemini claude harness`), `retired::KEYS` (6).
- `difflib::ratio(a, b)`: CPython 3.12 `SequenceMatcher(None, a, b).ratio()` line by line, over chars: autojunk (b of 200+ chars drops elements seen more than `n / 100 + 1` times), the longest-match extension loops, `2 * matches / (len a + len b)`, 1.0 for two empty strings; argument order matters.
- `char_overlap_ratio(a, b)`: `2 * |shared chars, repeats counted| / (len a + len b)`, 0.0 when either is empty.
- `bare_path(caption)` (`_extract_bare_path`): trim, then trim `"`, `'`, backtick in that order; `None` with `\n` or `\r`; must start `X:\`, `X:/` (ASCII letter) or `\\`.
- `leaf(path)`: the last `/` or `\` part, trailing separators ignored; `path` itself when that is empty.
- `repo_instruction_prompt(path)` (follows the UI language, the one exception to [prompts to backends](i18n.md#prompts-to-backends)). `th` = the text `เข้าไปที่โฟลเดอร์ {path} แล้วรอคำสั่ง อ่านเฉพาะ README.md, AGENTS.md, CLAUDE.md ที่ root ของโฟลเดอร์ (ถ้ามี) และจำกฎของ repo ที่เขียนไว้ไว้ใช้ตลอด thread ห้ามอ่านไฟล์อื่น (รวมถึง docs/ และไฟล์ที่ README ลิงก์ไป) ห้ามแก้ไขหรือสร้างไฟล์ ห้ามรันคำสั่ง และห้ามเริ่มลงมือทำงานใด ๆ จนกว่าจะได้รับคำสั่งถัดไป เมื่อได้รับคำสั่งแล้วอ่านไฟล์ได้ตามปกติ`; `en`: `Go into repo {path} and wait for instructions. Read only README.md, AGENTS.md and CLAUDE.md at the folder root (when present) and keep the repo rules they state for the whole thread. Read no other file (not docs/, not the files README links to). Do not edit or create files, do not run commands, and do not start any work until the next instruction arrives. Once it arrives, read files as usual.`
- `pending_repo_path(prompt)` (`_extract_pending_repo_path`; regex `PENDING_REPO_INSTRUCTION_RE`): first line of the trimmed prompt; `Go into repo <p> and wait for instructions.` or the Thai `เข้าไปที่โฟลเดอร์ <p> แล้วรอคำสั่ง`; `<p>` at least one char up to the earliest suffix, trimmed; blank = `None`. No caller yet.

## Commands (`dispatch/commands.rs`)
- Deps: `Commands{jobs: Arc<dyn JobControl>, procs: Arc<JobProcs>, accounts: Arc<Accounts>, models: Arc<Models>, progress: Arc<LiveProgress>, limit: Option<Arc<SessionLimit>>, usage: Option<Arc<UsageBoard>>, memory: Option<Arc<MemoryUi>>, balance: Arc<Balance>}` (all pub; tests build it). `Dispatcher::with_commands(Arc<Commands>)`; unset = the `command unsupported` log. Lifecycle builds one `Arc<Commands>` and passes it to both `Dispatcher::with_commands` and `Router::with_commands` ([router](router.md)).
- `JobControl` (implemented by the job consumer, not by `jobs::RunBackend`): `running(cid)` / `cancel_pending(cid)` (job ids, labels), `owner_spoke(cid) -> bool` (stops the follow-up chain + `!continue`; returns whether continue was on), `continue_on(cid, rounds)`, `continue_take(cid)`, `backend(cid)`, `set_backend(cid, key) -> bool` (`SessionStore::set_backend`, writes `backend.txt`), `display_name(backend)`, `clear_reset(cid, backend, clear_job)` (returns fast), `repo(cid)`, `mute_carryover(repo) -> bool`, `feedback_list(repo) -> Option<String>` (`!feedback list`, `llm_feedback`; `None` = no bot db, [llm-feedback](llm-feedback.md)), `auto_chip_get(cid) -> Option<bool>` / `auto_chip_set(cid, on) -> bool` (`!auto`'s per-thread state, `auto_chip`; `None`/`false` = no bot db, [auto-chip](auto-chip.md)).
- Every owner message heard (after dedupe, before parse) calls `owner_spoke`; its value feeds `!continue off`.
- `!model [name|off]`: thread override via `Models`; replies `🧠 ...`; the select default reads the same resolver (`model_pick`).
  Harness thread with `Models::profiles` wired (M10.4c, `profile_command`): show / pin
  (`set_thread_profile`, `profile.txt`) / clear (`off|reset|default|-`) the thread's profile; reply
  reads the resolver after the write: `🧠 {head}เธรดนี้ใช้ **{name} · {model}** ({from}) — มี:
  \`a\`, \`b\` · เปลี่ยนด้วย \`!model <profile>\`, ล้างด้วย \`!model off\``; head `✅ ตั้ง profile
  แล้ว — ` / `✅ ล้าง profile ของเธรดแล้ว — `; from `ตั้งไว้ในเธรดนี้` / `default ของ dashboard` /
  `profile แรกใน config`. Unknown name = `known` refusal, pin untouched. INFO `cmd: model profile
  result`. Test `commands::model_command_in_a_harness_thread_shows_pins_and_clears_the_profile`.
- `!account`: no arg = list (✅ = `effective_dir`, the thread's pin line). In main (`parent` None): `<n|email>` = `account_ui::pick_default` (applied = `new_thread_account_text`; guard asks = text + `ConfirmView` buttons), `main <n|email>` = main, `add <dir>` (`~` expanded). In a thread: `<n|email>` = `set_thread_dir` (pin + `clear_session` hook).
- `!login [n|email|dir]` (owner 2026-11-15): no arg = the panel's relogin pick card, with an account = that account's card whose 🔑 starts the login. The click verbs (`relogin`, `check`) stay in `router/login.rs`, so the command owns no flow state ([claude-accounts](claude-accounts.md#login--setup)).
- `!backend <key>`: key lowercased, exact match on `BACKENDS`; else usage `ใช้: `!backend anvil` (Recommend), `!backend claude`, `!backend agy` (ตอนนี้ใช้ `{display}`)` (`(Recommend)` from `backend_taxonomy::recommend`, owner 2026-11-06). In a thread: `ℹ️ Thread นี้ผูกกับ `{display}` ไว้แล้ว …` (a thread keeps the backend its name binds). Same key: `ℹ️ ช่องนี้ใช้ `{display}` อยู่แล้ว`. Main channel: `set_backend` + dashboard repaint, no reply. Other channel (only when `main` unset): `✅ เปลี่ยน backend ของช่องนี้เป็น …`. The switch is one `SessionStore::set_backend` write and a job resolves its backend once at start (`jobs.rs` `job: backend resolved`), so nothing to serialize.
- `!<key>` backend shorthand (M5): a `BACKENDS` key from `match_shorthand` (exact or fuzzy >= 0.8, e.g. `!gmeini` -> agy; the old keys `!harness` / `!gemini` stay in the table and map to `anvil` / `agy`) runs the `!backend <key>` path above (`run_shorthand`, same replies). Log INFO `cmd: backend shorthand` key, then `cmd: backend result`.
- `!progress` / shorthand `progress`: `LiveProgress::progress_command`.
- Shorthand `harnessnew` (`commands.rs::harnessnew`): channel backend not `anvil` -> `ℹ️ `!harnessnew` ใช้ได้เฉพาะตอนใช้ `{Anvil}` (ตอนนี้ใช้ `{display}`)`; else `JobControl::arm_force_new` -> `🔄 ข้อความถัดไปจะเริ่ม session ใหม่ของ …`, write failed -> `❌ ตั้งค่า reset ไม่สำเร็จ …`. Next harness turn runs `--force-new` (docs/runner.md Harness turn).
- `!compact` (owner 2026-11-23, Saengharness-only, Word rule; `commands.rs::compact`): channel backend not `anvil` -> `ℹ️ `!compact` ใช้ได้เฉพาะเธรดที่ใช้ `{Anvil}` (เธรดนี้ใช้ `{display}`)`; a running job (`JobControl::running`) -> `⏳ มี turn กำลังทำงาน ({labels}): รอให้จบก่อนค่อย `!compact``; else `JobControl::compact_session(cid)` (`Jobs`: takes the channel's turn lock, then `RunBackend::compact_session` = `Backends::compact_session` in `spawn_blocking`); `""` back = `❌ compact ไม่สำเร็จ — ไม่มีตัวรัน job`. `Backends::compact_session` (`backends/harness_turn.rs`): no `<session>/main.json` = `ℹ️ เธรดนี้ยังไม่มี session ของ Anvil ให้ compact` (nothing spawned); else spawns `saengharness harness compact --session-id main --session-dir <dir>` (`harness::compact_argv`; env = `cli_env` + `SAENGHARNESS_CONTEXT_TOKENS` from the thread profile / local ctx, `HARNESS_LOG_LEVEL=info`, `SAENGHARNESS_LLM_API_KEY` removed; no stdin, no job id, tag `.compact`), parses the `compact_result` line (`harness::compact_result`) into `harness::compact_reply`: `🗜️ compact แล้ว: ~{before} → ~{after} tokens ({n} → {m} messages) …` / `unchanged` = `ℹ️ ประวัติเล็กอยู่แล้ว …`; status `compacted` clears `harness_rollover.json` `prefix_tokens` (it measured the old history). Non-zero exit / no result line / spawn error = `❌ compact ไม่สำเร็จ (exit N): <last stderr error: line>`, session untouched. Logs (all `op=compact`): INFO `cmd: compact`, `cmd: compact result` (outcome, reason), `harness: compact` (status, tokens_before/after, messages_before/after, window, size_cleared, ms); ERROR `harness: compact spawn failed` / `harness: compact failed` (path, code, detail, stderr, next) / `cmd: compact task failed`. Compaction itself: [harness](harness.md#manual-compaction-compact). Tests `commands::compact_runs_only_on_an_idle_anvil_thread`, `commands::compact_refusals_are_thai_by_default`, `harness_rollover::compact_session_spawns_harness_compact_and_reports_the_counts`; smoke S11.222.
- `!kill`: `Commands::kill(cid)` = `kill_jobs_async(running, cancel_pending)` then `kill_reply_text` ([runner](runner.md#kill)).
- `!continue [n|off]`: no n = `CONTINUE_DEFAULT_N` 5, clamp 1..=`CONTINUE_MAX_N` 20, non-digit = usage text; on: `continue_on`, then when no job runs and `continue_take`: `Job{prompt: CONTINUE_NUDGE_PROMPT}`.
- `!clear` (threads only; main = no reply; owner 2026-11-18): placeholder `clear::working_text`; in a thread bound to a repo, first forgets the repo ([forget](progress.md#forget-the-repo-cratesbotsrcforgetrs-owner-2026-10-29)); an unbound thread with a running job = `clear::busy_text` (a bound one is refused by the forget); then `clear_reset` (memory session end only), `clear::remove_session_dir(SessionStore::dir(cid))` (the whole `<sessions>/<cid>`), `Out::delete_channel(thread)`. Nothing goes to the backend: no `/clear` job, no rules re-prime. Thread not deleted = WARN `clear: thread not deleted`, then `purge_messages_before` and the placeholder edited to `confirmation_text(display_name, deleted)` (+ `forget::report_text`). `!clear carryover` (`clear::is_carryover` takes the whole content) = `clear::carryover_text(repo, mute_carryover)` (per-repo row in `carryover_mute`, `clear::CARRYOVER_SCHEMA`, a MIGRATIONS step).
- `!usagedash`: `usage::dashboard::parse_command`; `Reply` sent, `Post` logged only (M8). Shorthand `usage` (retired, owner 2026-10-26): every backend gets `retired::USAGE` (points to `!tokens`, `!balance`, the dashboard usage button). `!tokens [flags]` / `!token`: `Commands.ledger` rows through `usage_report::{parse, report, render}` (`here` = the calling channel), off the async threads, sent as code blocks of `chunk_text(_, DISCORD_CHUNK_SIZE - 8)`; parse error = `❌ <error>`; no ledger = `ℹ️ token ledger ไม่ได้เปิดใช้` ([token-usage](token-usage.md#report--botusage_report)).
- `!balance` (shorthand, any backend, any channel): `Balance::report` in `spawn_blocking`, reply as is ([Balance](#balance)).
- `!kept`: `keeper::ui::list_card` lists the thread's kept processes with a stop button per running one; click `saengharness:kept:stop:<name>` ([keeper](keeper.md)); keeper off replies so.
- `!emails` (a thread bound to a repo): `owner_emails::ask(.., force = true)` posts the owner-emails card again (picks the repo's git-log authors that are the owner's; [rule-check](rule-check.md)); more than 25 authors replies that the repo stays not solo; no repo refuses.
- `!goal [set <objective>|clear]` (a thread bound to a repo): the repo goal through `Goals` — show = `goal_ui::reply_text`, set = `propose` + `goal_ui::post_card` + a resolver reply, clear = `clear(key, "cleared by !goal")`; reply and card read one resolver ([goal](goal.md)).
- `!tool on|off` (owner 2026-11-06, Anvil only; [tool](#tool)).
- Deviations: `!clear` skips ChangeRepo, the status reaction and the peak gate; `!continue off` uses the `owner_spoke` return because the owner message had already cleared the flag.

## tool
`!tool on` / `!tool off`: unlock tool bundles for the main agent of an Anvil thread (owner
2026-11-06, gate: one option per bundle, the bundle holds every tool and action behind it).
- Bundles: `session::UNLOCKABLE_TOOLS` (bot) = `harness::tools::UNLOCKABLE` (harness), pinned equal
  by `src/harness_builtins.rs` `the_bot_and_the_harness_agree_on_the_unlockable_tools`. Two:
  `browser` = 🧭 Browser Tool = tool `browser` with every action (`browser::actions()`) +
  `browser_setup` ([browser](browser.md#design-owner-gate-a-2026-10-27)); `roblox` = 🎮 Roblox
  Studio = the Roblox Studio MCP server's tools (host tools, [roblox](roblox.md), owner 2026-11-07).
  `schedule_wakeup` left the bundles on 2026-11-09 (base tool, owner confirm card, `!wakeup`;
  [harness](harness.md#schedule_wakeup)). 🖥️ Computer Use (`computer_use`, owner 2026-11-10) is a
  base tool too, never a bundle: its env rides every Anvil turn ([computer](computer.md)). Add a bundle: one key in
  both tables, its tools in `tools::all_with`, a label + description in `tool_ui`.
- Resolver: `SessionStore::get_tools(cid)` (`<sessions>/<cid>/tools.txt`, csv; unknown keys dropped
  on read and write). `set_tools(cid, &[])` deletes the file. Every renderer reads it: the card's
  select `default=` and status line (`tool_ui::card`, `status_line`), the `!tool off` reply, and
  the turn env. (The t3-2 ⚠️ bundle badge was removed by the owner 2026-11-23.)
- `!tool` (`commands.rs` `Dispatcher::tool`): channel backend != `anvil` = `❌ `!tool` ใช้ได้กับ
  backend Anvil เท่านั้น (เธรดนี้ใช้ {name})`; `on` = post `tool_ui::card` (v2, never ephemeral);
  `off` = `set_tools(&[])` + `🧰 ยังไม่ได้เปิด tool เสริม — มีผลตั้งแต่ turn ถัดไป`; else usage.
- Card: one multi-select, custom id `saengharness:tool:pick:<cid>` (`tool_ui::KIND` = `tool`,
  `min_values` 0, so clearing every pick = off). Click (`router/clicks.rs` `tool`): `set_tools(values)`
  then repaint from `get_tools` (`respond_edit`).
- Turn: `harness_turn.rs` sets `SAENGHARNESS_UNLOCKED_TOOLS=<csv>` when non-empty (INFO `tool:
  unlocked for turn`); with `roblox` also the server env (`roblox::turn_env`). Harness `tools::all_for` reads it for the main agent only (a sub-agent,
  `agents::nested()`, never); `browser::actions()` gives every action when `browser` is unlocked.
  Applies from the next turn (env is per spawn).
- Log: `cmd: tool`, `cmd: tool result outcome=refused|card|off|usage`, `tool: picks set`,
  `router: tool picks`, ERROR `router: tool picks not saved`; harness INFO `tools: unlocked bundles`.
- Tests: `commands::tool_refuses_off_anvil_and_posts_the_card_on_it`,
  `commands::tool_click_and_off_read_the_same_resolver` (renderer agreement),
  `session::unlocked_tools_keep_known_bundles_and_clear_on_off`,
  `backends::harness_turn_carries_the_threads_unlocked_tools`,
  `tools_agents::an_unlocked_browser_bundle_gives_the_main_agent_the_browser_tools`,
  `tools_browser::an_unlocked_browser_bundle_gets_every_action`; smoke S11.144, S11.145 (roblox). Unverified: a real
  client click on the select.

## Retired (`retired.rs`)
- `KEYS` (6): `copilot codex cursor grok opencode openai` (`RETIRED_BACKENDS`; the old harness-family keys and the new-session command get no retired reply).
- `reply(key) -> Option<String>`; `None` for a live or unknown key. `{left}` = `เหลือ anvil (Recommend) / claude / agy; พิมพ์ `!backend <ชื่อ>` เลือกใหม่` (`RETIRED_BACKEND_NOTE` tail):
  - every key: ``❌ `!{key}` — backend `{key}` ถูกถอดออกจาก Saengharness แล้ว — {left}``.
- `RESEARCH`: ``❌ `!research` ถูกถอดออกจาก Saengharness แล้ว — ใช้ `!learn <topic>` แทน`` (gate sec4 A).

## Help (`assets/help.md`, `assets/help.en.md`)
- Two assets (2026-10-31, i18n batch 6): `help_text` picks `help.en.md` when the 🌐 pick is En. Keep them in step: a line added to one goes into the other in the same change (same lines, same `{trigger_line}` placeholder).
- `help_text(main)`: the asset with CRLF made LF, `{trigger_line}` (its only placeholder) = `พิมพ์ข้อความในช่องนี้ได้เลย (ไม่ต้องมี prefix)` with a main channel, else ``พิมพ์ `/agy <ข้อความ>` ``. 30 lines (the account bullet lost its line break in an earlier edit and got it back 2026-11-15); `C:\{ANY_PATH}\{{YOUR_PROJECT}}` is literal. Line 4 marks `` `!anvil` (Recommend) `` in both assets (owner 2026-11-06, `help_recommends_anvil_in_both_languages`).

## State (`state.rs`)
- `Seen::first(id) -> bool`: true the first time; past 2000 ids (`> SEEN_CAP`) the set is cleared and the newest id kept (`_processed_message_ids`).
- Rest of `state.rs` not here: channel locks; the other globals go with their features (milestone inferred from the names: thread backend, peak confirmations, continue mode, pids, live progress, streaming, usage, difficulty, asks, follow-ups, jobs M3/M5; active skill M7; explorer and terminal M8).

## Balance
- `crates/bot/src/balance.rs` (DeepSeek balance). `Balance::from_config(http, config_file, clock)`: lifecycle `wiring.rs` passes the shared `ReqwestUsageHttp`, `settings.config_file()` and `UsageFetcher::monotonic()`; the key is `bot::profiles::deepseek_key` reread per report (a `!key` save applies without restart). `Balance::new(http, key, clock)` = fixed key (tests).
- `report()` (blocking): cache hit (< `CACHE_TTL_S` 60 s) = last good report; key blank = `NO_KEY_TEXT`, no call; GET `URL` with `Authorization: Bearer <key>`; not 200 or no object at `balance_infos[0]` = `FAILED_TEXT`, not cached.
- `format_report`: lines topped-up / total / granted, each only when it parses (number or numeric string), `{:.2} {currency}`; none = `EMPTY_TEXT`.

## Peak gate
- `crates/bot/src/peak.rs` (peak gate). `PeakGate::new(enabled, now, timeout)`; lifecycle: `ANVIL_PEAK_CONFIRM` (default on, [config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings)), `chrono::Utc::now`, `TIMEOUT` 120 s; `Dispatcher::with_peak`.
- Required (`confirm_required(enabled, Option<&Provider>, now)`, M10.7): on, and `in_peak(provider, now)`: the provider's `peak` / `peak_<day>` windows ([config](config.md#providers-and-profiles-profilesrs)) for the ICT (UTC+7) weekday (`windows_today`), start inclusive, end exclusive. No peak key = never asks; `peak = ""` / `peak_<day> = ""` = no window.
- Provider = `Models::backend_profile(backend, None)` for a new thread off the channel, `Some(thread)` for a thread (the resolver the badge and `!model` read) `.provider`; backend = `JobControl::backend(channel)`. Not a harness backend = `None` = no ask; resolve `Err` = WARN `peak: no profile, not asked`, no ask (the turn then says the profile error).
- Boot fill (`profiles::seed_peak`, `src/main.rs` after `seed`): every provider whose `base_url` (trailing `/` trimmed) = `DEEPSEEK_BASE_URL` and that has no peak key at all gets `peak_mon`..`peak_fri` = `DEEPSEEK_PEAK` (`08:00-11:00,13:00-17:00`, the old DeepSeek-only hours), one `set_all`; INFO `profiles: deepseek peak hours filled`; failure = WARN `boot: peak seed failed`. An explicit `peak = ""` opts out for good.
- Where: main channel before the pre-open ping (nothing opened yet); thread message before the job is queued. Commands, folder binds and card turns are never gated.
- Flow (`Dispatcher::peak_allows`): `arm(channel, author)` then send `ask_text(provider, now, timeout)` (names `` `<provider>` `` and today's windows `08:00–11:00 / 13:00–17:00`), await `answer`. While a question is open, every message in that channel goes to `consume` right after dedupe: the asker's = the answer (consumed), anyone else's = swallowed. Answer trimmed, lowercased, in `CONFIRM_WORDS` (`!ok`) = go on; other text or timeout = send `cancel_text(provider, now)`, nothing reaches the backend.

## Log lines
Convention: [logging](logging.md#agent-log-convention-owner-2026-10-22). `dispatch.rs` unless noted.
- DEBUG `dispatch: message ignored` reason `own` / not the main channel or not the owner (never in
  the file: file level is INFO).
- INFO `dispatch: message ignored` channel, reason (`duplicate`; no trigger and no material
  without a main channel; `empty prompt` + trigger).
- INFO `dispatch: seen ids reset` count, reason cap reached (`state.rs`).
- INFO `dispatch: message accepted` channel, message, thread, material, len, preview.
- INFO `dispatch: card turn` channel, len, preview: card button turn queued.
- INFO `dispatch: continue mode stopped` channel, reason owner spoke.
- INFO `dispatch: command unsupported` channel, command: `!` word with no Rust arm (consumed).
- INFO `dispatch: shorthand` key / `dispatch: shorthand unsupported` key /
  `dispatch: retired backend key` key, outcome retired.
- INFO `dispatch: folder bind` channel, path, outcome (`ok` | `refused`), reason; INFO `dispatch: path message deleted` (`channel`, `thread`, `message_id`); WARN `dispatch: path message not deleted` (`channel`, `message_id`, `error`, `next`).
- INFO `dispatch: thread opened` channel, thread, name / WARN `dispatch: thread not opened` error:
  job stays in the channel.
- INFO/WARN `dispatch: pre-open ping` channel, backend, ms, outcome (`skipped` | `ok` | `error`),
  len, preview, reason; WARN `dispatch: pre-open ping task failed` error.
- WARN `dispatch: reaction not set` channel, emoji, on, error.
- WARN `dispatch: reply not sent` channel, error (also `commands.rs`).
- INFO `dispatch: job queued` channel, new_thread, len, repo / WARN `dispatch: job not queued`
  reason job queue closed, outcome dropped.
- WARN `dispatch: folder check task failed` error.
- `commands.rs`, one INFO per arm: `cmd: research` (retired), `cmd: help`, `cmd: model`,
  `cmd: account`, `cmd: backend`, `cmd: progress` (arg), `cmd: progress status`, `cmd: continue`
  (arg, continue_was_on), `cmd: clear` (thread), `cmd: usagedash` (started), `cmd: usage`, `cmd: goal`, `cmd: kill` (count, cancelled), `cmd: harnessnew` (outcome `skipped` | `armed`; WARN `error`).
- INFO `cmd: model result` outcome (`show` | `cleared` | `set`), model.
- INFO `cmd: account result` action (list, main, add, pick, thread_pin), outcome.
- INFO `cmd: backend result` current, requested, outcome (`usage` | `thread_bound` | `unchanged` |
  `switched`), after INFO `cmd: backend shorthand` key for a `!<key>` message; WARN `cmd: backend not stored`; INFO `cmd: backend dashboard repaint`.
- INFO `cmd: continue result` outcome (`off` | `was_off` | `usage` | `on`), count;
  `cmd: continue first nudge` / `cmd: continue first nudge skipped` idle, reason.
- INFO `cmd: balance` channel; ERROR `cmd: balance failed` error (the blocking task panicked).
- `balance.rs`: INFO `balance: report` outcome (`cached` | `fetched`, status); WARN `balance: report` outcome `no key` reason / outcome `failed` status.
- `peak.rs` / `dispatch.rs`: INFO `peak: asked` channel, backend, provider, model; WARN `peak: no profile, not asked` channel, backend, error; `peak: reply consumed` channel; `peak: reply swallowed` channel, author; `peak: answer` channel, outcome (`confirmed` | `declined` | `timeout`).
- Read: `saengharness diag feature peak` / `saengharness diag feature balance` (`--level warning` for the fallbacks), or `saengharness diag thread <channel>` ([logging](logging.md#debug-recipe-agents)).
- INFO `cmd: usage reply` outcome (`embed` | `report` | `none`); ERROR `cmd: usage task failed`.
- Clear flow: INFO `clear: refused` reason not a thread; `clear: carryover mute` path, outcome
  (`no_repo` | `ok`; WARN `error`); WARN `clear: refused` jobs, reason job running; `clear: start` backend, session_dir_removed;
  `clear: done` outcome `thread deleted`, or WARN `clear: thread not deleted` error then `clear: done` count
  (= messages deleted), outcome `thread kept`. `clear.rs`: INFO `clear: session dir removed` path; WARN
  `clear: session dir not removed` path, error.

## Tests
- Run: `cargo test -p bot --no-fail-fast --test all -- dispatch:: dispatcher:: retired:: help:: sequence_matcher:: state::` (73), or all with `cargo xtask test` ([test](dev-scripts.md#test)). All pass; clippy `-D warnings` and `fmt --check` clean.
- Fake (`tests/fake/mod.rs`) additions: `threads` = (source message, name) per thread opened; `thread_fail = Some(error)` fails every open; thread ids `5000 + n`; call order `thread` ([out](out.md#tests)).
- `retired.rs` (5): `only_the_five_live_backends_remain`, `generic_retired_backends_name_themselves_and_what_is_left`, `every_live_backend_is_in_the_retired_note`, `research_points_at_learn`, `live_or_unknown_keys_have_no_reply`.
- `help.rs` (6): `every_live_backend_has_its_shorthand_in_help`, `help_advertises_no_retired_command`, `help_names_no_old_product_name`, `the_trigger_line_follows_the_main_channel`, `help_has_no_carriage_return`, `the_path_example_keeps_its_braces`.
- `dispatch.rs` (26): `every_key_matches_itself` (the whole table), `eval_and_its_alias_match`, `a_retired_backend_matches_itself_not_a_live_one`, `the_repo_prompt_still_forbids_acting`, `the_repo_prompt_reads_only_the_rule_files_until_the_next_command`, `the_repo_prompt_names_its_folder_on_the_way_back_in`, `the_legacy_english_wording_is_still_accepted`, `typos_of_a_backend_match_it`, `case_and_surrounding_whitespace_are_ignored`, `empty_or_far_off_matches_nothing`, `a_score_of_exactly_the_threshold_matches`, `a_tie_goes_to_the_earlier_key`, `shorthand_needs_a_bang_and_no_space`, `prefix_commands_match_any_continuation`, `word_commands_need_the_whole_first_word`, `ls_takes_a_space_or_nothing`, `plain_text_and_shorthands_are_not_chain_commands`, `a_drive_or_unc_path_is_a_bare_path`, `a_bare_path_may_be_trimmed_and_quoted`, `quotes_come_off_in_a_fixed_order`, `anything_else_is_not_a_bare_path`, `a_folder_names_its_thread_by_its_last_part`, `a_pending_folder_is_read_from_the_first_line_of_the_trimmed_prompt`, `a_pending_folder_runs_to_the_earliest_suffix`, `a_blank_or_unfinished_pending_folder_is_none`.
- `sequence_matcher.rs` (9): every expected value printed by CPython 3.12.10 `difflib.SequenceMatcher(None, a, b).ratio()` (the table the design asks for, inline instead of a fixture file): `ratios_equal_cpython`, `the_order_of_a_and_b_matters`, `empty_sequences`, `chars_not_bytes`, `autojunk_ignores_popular_chars_of_a_long_b`, `a_match_grows_forward_over_popular_chars`, `a_match_grows_back_over_popular_chars`, `char_overlap_counts_shared_chars_with_repeats`, `char_overlap_of_an_empty_string_is_zero`.
- `state.rs` (2): `a_message_is_dispatched_once`, `past_2000_ids_the_set_starts_over`.
- `dispatcher.rs` (22): `a_retired_shorthand_replies_in_its_channel` (end to end) and the message flow: `plain_text_in_the_main_channel_is_ignored`, `a_message_in_a_thread_runs_there`, `only_the_main_channel_and_its_threads_are_heard`, `only_the_owner_is_heard`, `the_bot_ignores_its_own_messages`, `a_replayed_message_is_handled_once`, `without_a_main_channel_the_trigger_or_material_starts_a_job`, `the_trigger_is_cut_from_the_raw_text`, `an_empty_trigger_opens_its_thread_then_asks_for_text`, `an_empty_message_without_the_trigger_starts_nothing`, `a_thread_is_named_after_the_caption_else_the_material`, `a_bare_folder_path_binds_the_folder_in_the_main_channel_only` (Windows only), `a_missing_folder_is_refused_before_any_thread`, `a_failed_thread_open_keeps_the_job_in_the_channel`, `a_secret_never_reaches_a_thread_name`, `research_is_answered_as_retired`, `help_is_sent_in_chunks`, `an_unsupported_command_starts_nothing`, `a_bang_word_that_matches_nothing_is_a_prompt`, `a_card_turn_starts_its_job_unparsed`.
- `balance.rs` (5): `format_report_has_three_lines_in_order`, `format_report_skips_bad_numbers_and_blank_currency`, `report_fetches_with_the_bearer_key_and_caches_60s`, `a_missing_key_never_calls_the_api`, `a_failed_fetch_is_reported_and_not_cached`. Red first: E0432 `bot::balance`.
- `peak_gate.rs` (9): `peak_windows_are_the_providers_own_in_ict`, `the_weekday_is_the_thai_one`, `peak_is_every_day_and_a_day_key_overrides_it`, `only_a_provider_with_a_window_now_needs_a_confirm`, `ask_and_cancel_texts_name_the_provider_todays_windows_and_the_timeout`, `ok_from_the_asker_confirms_and_is_consumed`, `any_other_reply_declines`, `silence_declines_after_the_timeout`, `the_gate_reads_its_clock_and_switch`. Red first: E0432 `bot::peak`.
- `commands.rs` peak + balance (M5.10): `balance_shorthand_reports_deepseek_on_any_backend`, `peak_ok_lets_a_harness_message_open_its_thread`, `peak_other_reply_cancels_before_anything_reaches_the_backend`, `peak_silence_cancels_a_thread_message`, `peak_ok_in_a_thread_queues_the_job_there`, `peak_never_asks_for_a_provider_without_peak_hours` (M10.7: no key, window not now, Monday `""`), `peak_never_asks_a_claude_thread` (rig: `peak_rig` writes `[provider_p]` + peak lines + `[profile_a]`, clock Monday 09:00 ICT); `usage_shorthand_points_to_tokens` (replaced `usage_shorthand_reports_non_claude_backends` when `!usage` retired) and `tokens_reports_the_ledger_with_here_and_flags` (red: E0425 `retired::USAGE`, E0560 `Commands.ledger`). Live: smoke S5.6 ([smoke-checks](smoke-checks.md)).
- `commands.rs` `!<key>` shorthand (M5): `backend_shorthand_switches_the_main_channel_without_a_reply`, `backend_shorthand_typo_fuzzy_matches_the_backend`, `backend_shorthand_in_a_thread_keeps_the_thread_backend`. Red first: store stayed `claude` (`left: "claude" right: "gemini"`), thread reply `left: []`. File total 37. Live: smoke S5.22.
- `commands.rs` (21 at M3): `progress_command_and_shorthand_answer_from_the_preference`, `kill_reports_no_job_then_the_instant_cancels`, `kill_button_is_a_danger_skull`, `account_list_and_switch_select_agree_when_stored_differs_from_resolved` (guard 90, override account 2), `account_in_a_thread_pins_that_thread`, `account_in_main_switches_new_threads_and_main_sets_main`, `accounts_is_the_profile_account_source`, `model_reply_and_select_agree_when_store_differs_from_thread`, `continue_clamps_starts_a_nudge_and_turns_off`, `continue_waits_for_a_running_job`, `clear_resets_the_backend_in_threads_only`, `clear_on_agy_starts_no_clear_job_and_carryover_mutes_the_repo`, `usage_shorthand_reports_non_claude_backends`, `usagedash_answers_its_usage_line`; router arms in [router](router.md#tests). Red first: E0432 `bot::dispatch::commands`.
- `commands.rs` `!goal` (2026-10-27): `goal_set_shows_the_proposal_posts_the_card_and_clear_archives`, `goal_reply_and_card_agree_when_stored_and_resolved_status_differ` (reply + card one resolver), `goal_without_a_repo_refuses_and_bad_verbs_get_the_usage`. Red first: E0060 `Commands.goals` (the new field).
- Not here: forwarded + attachment text joined into the prompt (the M3 `Job` consumer).
- Red first: each new file failed to build first (E0432, the code did not exist yet). Mutations seen red (59): retired/help 5 (placeholder key, an old-name line in the asset, no CRLF strip on a CRLF asset, `, ` join, `KEYS.contains` guard dropped); fuzzy/parse 9 (threshold `>`, tie `>=`, autojunk off, forward extension off, back extension off, `!backend` as Word, `!ls` as Prefix, char overlap 0, space rule off); bare path/prompt 14 (quote order, `\r` allowed, UNC off, any-char drive, leaf trim off, leaf fallback off, last suffix, empty folder, all lines, untrimmed prompt, untrimmed folder, legacy English off, legacy period off, prompt text changed); `Seen` 4 (clear off, `>=` cap, newest not kept, dedupe off); `Dispatcher` 27 (own, channel filter, thread parent, owner, dedupe, trigger on trimmed text, untrimmed caption, material gate, missing folder goes on, `is_dir` inverted, repo dropped, leaf title dropped, thread for thread messages, thread id ignored, thread error drops the job, material title before caption, empty gate off, material bypass off, hint off, hint in the new thread, help main flag fixed, research reply off, retired reply off, turn prompt lost, `new_thread` lost, namer skipped, job message lost).
- Untested: the `(candidate, key)` argument order inside `match_shorthand` (no table key tells the orders apart); the exact-key shortcut (no anagram keys in the table); log lines; a closed `Job` queue; real gateway payloads and the Twilight `create_thread_from_message` (M2.7 live run).

## Notes
- Names: Saengharness in every reply; `anvil` (shorthand `!anvil`; the old `!harness` / `!backend harness` still switch to it, `match_shorthand`), `!harnessnew` for the old harness keys; help names `SAENGHARNESS_BACKEND`.
- No reply for the old harness-family keys (renamed and removed ones): they fall through like any unknown text.
- Help: dropped the opencode lines, the sub-agent lines (Open 1), the `!research` lines, the README Multi-backend pointer, the terminal ads clause, the balance line's 8-space indent; setting values are shown as their key names (`THREAD_IDLE_DELETE_DAYS`, `LIVE_PROGRESS_OFFER_AFTER_S` and `LIVE_PROGRESS_AUTO_OFF_AFTER_S` in seconds, `TERMINAL_UPDATE_INTERVAL_S`, the default backend, `LIVE_CLI_PROGRESS`); the `!model` list is claude / harness / gemini.
- Fuzzy ties: fixed table order.
- `is_dir` runs in `spawn_blocking`.
- `str::trim` strips Unicode White_Space.
- `Job.prompt` is the caption or the repo prompt only; material always gives a `Job`; the consumer joins and owns the empty case (no trigger hint when the material gives no text).
- A failed thread open logs a warn.
- Pre-open ping, only with `with_commands`: ⏳ on the message, `JobControl::ping_new_thread(backend(main), main)` in `spawn_blocking`; `is_error_result` = no thread, no job, reply ``❌ ไม่ได้สร้าง thread ใหม่ เพราะเชื่อมต่อ `{display_name}` ไม่สำเร็จ:
{result}``, ⏳ off, ❌ on. claude pings `effective_dir()` ([claude](claude.md)). Automatic, no setting. A backend without a runner (harness) answers `⚠️ … unsupported`, an error result: no thread opens on it. Tests: `commands.rs` `a_failed_pre_open_ping_opens_no_thread_and_says_why` (red: `left: [] right: [("claude", 7)]`), `a_good_pre_open_ping_opens_the_thread` (red: `left: 0 right: 1`), `a_message_in_a_thread_is_not_pinged`.
- Balance: key only from the DeepSeek `[provider_*]` (top-level `DEEPSEEK_API_KEY` retired 2026-10-26); a blank currency leaves no trailing space inside the backticks.
- Peak gate: per provider windows (M10.7); the texts name the provider and today's windows; the provider is the per-thread resolved one; no reaction to clear on cancel (nothing is set before the gate).
- No `_set_thread_backend`, no `_cleanup_old_threads`: see Open.
- `Namer` = `_format_thread_name(_get_backend(channel), src)`: the parent channel's stored backend, else `SAENGHARNESS_BACKEND` ([config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings)).
- Lesson (L3.1/L3.2, 2026-10-22, confirmed): the namer and the dashboard panel read the boot constant, and a thread binds its backend from its name (`bind_from_thread_name`), so a `!backend` switch could never reach a new thread. Both now read `SessionStore::get_backend`; guard `lifecycle::a_switched_backend_shows_on_the_dashboard_and_the_next_thread` (stored `claude` vs boot `HARNESS-LLAMA`).

## Deviations from the design (unresolved)
- Open 19: the ` / ` join and the `; พิมพ์ `!backend <ชื่อ>` เลือกใหม่` hint).
- Help shows setting key names, not the running values; the dropped help lines; owner to confirm.
- Chain commands and live shorthands without a port yet are consumed with an info log (no reply) until their milestone.
- `owner` unset hears everyone and `main` unset hears every channel; boot starts without them too; owner to confirm at the M2 gate.

## Open
- ⏳ reaction on a job message and ❌ on a missing folder (`:718-719`): needs an `Out` reaction call.
- Before the chain: terminal intercept (M8), follow-up chain and continue-mode cancel (M3), rebind from the thread name (`thread_naming::parse_thread_name`, M3 with the per-channel backend).
- Before a new thread: `_set_thread_backend` (`:760-762`), `_cleanup_old_threads` (`:764`, M2.6).
- The `Job` consumer (M3): pending repo save from `Job.repo` (`_save_pending_repo_instruction`), forwarded + attachment text joined into the prompt, the owner-gate resume (`resume_prompt_for_reply`), per-channel locks.
- The chain handlers and live shorthands: per their milestones.
- `💻 My Computer` explorer (M8; `repo_instruction_prompt` caller).

## Known failures
None yet.

## Gotchas
- An empty `/agy`, or an empty message in the main channel, opens its thread before the empty check; the hint goes to the original channel.
- The bind test is `#[cfg(windows)]` (`X:\` paths are Windows folders).
- Retired keys live in `retired::KEYS` only.
- `core.autocrlf=true` checks `assets/help.md` out with CRLF; `help_text` makes it LF (`help_has_no_carriage_return`).
- `Seen` ceiling (`ponytail:` comment): past the cap every id is forgotten, so an old replay passes again.
- Run with `--no-fail-fast`: without it cargo stops at the first failing test target.
- Maintenance: change `crates/bot/src/{dispatch,retired,state,balance,peak}.rs`, `crates/bot/src/dispatch/difflib.rs`, `assets/help.md`, `crates/bot/tests/{dispatch,dispatcher,retired,help,sequence_matcher,state}.rs` and this page in the same commit (symbols, texts, table order, log strings, test names and counts); the fake is shared with [out](out.md) and [router](router.md).
