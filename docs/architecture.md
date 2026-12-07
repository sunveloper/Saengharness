# Architecture
- Approved design: sections 1–6 + plan, each owner-gated. Later owner-approved text wins; unresolved conflicts: [Open](#open).
- Related: [spikes.md](spikes.md) (Phase 0 results, binding rules), [../AGENTS.md](../AGENTS.md) (agent rules), [dev-scripts.md](dev-scripts.md) (`cargo xtask`), tracker files: [Trackers](#trackers).

## Goals
- a1: one shipped file, `saengharness.exe`; `xtask` is dev-only, never shipped.
- a3: no Python, Node or Bun at runtime; the only agent CLIs are `claude` and `agy`; every child process goes through `common::process`.

## Gate answers (verbatim)
- sec1 A: "อนุมัติตามที่เสนอ: workspace (common/harness/memory/bot) + binary เดียว, ชื่อ harness/memory, SQLite ไฟล์เดียว — ไปส่วนที่ 2"
- sec2 A: "twilight 0.17, router custom_id เดียว + state ใน SQLite, ทางเดียวที่ข้อความออก Discord (`out`), console subsystem + ซ่อน console, ส่วนต่าง 10 ข้อตามรายการ, thread เก่า bind จากชื่อ + resume claude"
- sec3 B: "เหมือน A แต่ตัด REA ทิ้งทั้งหมด (ตรง a3 เป๊ะ ไม่มี Node เลย)"
  - Amended by owner gate C, 2026-10-24: REA restored opt-in (`[rea] command`, default off, Node only on the owner's machine via config); see [craft](craft.md) (owner 2026-11-03: renamed craft tools, Craft Anything default, REA the 🧰 alternative).
- sec4 A: "อนุมัติ — ตัด !research ทิ้ง ตอบข้อความ retired ชี้ไป !learn (skill draft ยังเกิดจาก !learn + auto learning)"
- sec5 B: "อนุมัติ แต่ทำ parallel ให้ใช้ได้จริง — strategy=parallel ให้ lead ส่ง dispatch ได้ ≤3 บรรทัด, แก้บั๊ก lane, ใช้ได้เฉพาะ sub ที่ไม่ใช่ local (โค้ด+เทสต์เพิ่ม ~500 บรรทัด)"
- sec6 A: "approve as proposed - same bot token + a second test channel, then plan"
- plan B: "like A but local git only - commits allowed, no GitHub, no push"

## Amendments after the gates
- E2E tests that use `env!("CARGO_BIN_EXE_saengharness")` live in root `tests/`; `crates/bot/tests/` cannot read that env.
- `common::process` adds `Program::GitBash` for the harness bash tool.
- Own channel (owner, 2026-10-21, gate B): the owner created a Discord channel for Saengharness; the repo-root `config.toml` and both `.dev\` files name it. It is sec6 A's test channel until the real bot runs there (M9 soak). `cargo xtask test-bot` refuses env `DISCORD_CHANNEL_ID` (the hosting bot's channel) instead of the root config's ([dev-scripts](dev-scripts.md#test-bot)).

## Names
- App `saengharness` / `saengharness.exe`; user-facing label "Saengharness".
- The `harness` crate (`crates/harness`), subcommand `saengharness harness run`, backend key `anvil` (`anvil:<profile>`; was `harness` until the Anvil rename, 2026-11-05); settings `HARNESS_*`; label "Anvil".
- Memory (`crates/memory`, observations + curated `USER.md`/`MEMORY.md` data): `!memory`; MCP tools `mem_search`/`outline`/`unfold`; settings `MEMORY_*`.
- Own prefix (markers, env, settings) is `SAENGHARNESS_*`; other prefixes: (`AZDO_`, `KANBAN_`, `TERMINAL_`, `STORAGE_`, …).
- Old backend keys and their replies: [Backend registry](#backend-registry).

## Workspace
- Root `Cargo.toml`: workspace + bin package `saengharness`; `src/main.rs` is clap and forwards subcommands to the crates.
- `crates/common`: config, log, paths, process (spawn), store (SQLite), llm, codegraph, harness JSON-lines types.
- `crates/harness` = the agent harness; `crates/memory` = memory + curated memory.
- `crates/bot`: Discord, dispatch, backend runner, cards, commands, workflows, scheduler, HTTP, tray.
- `xtask/` (dev tasks, `cargo xtask <task>`); `assets/` (`prompts/`, `skills/`, `web/kanban.html`, icon; embedded in the exe); `tests/` (bin e2e) + `tests/fixtures/` (recorded CLI output, redacted).
- Dependencies one way: harness and memory use common; bot uses memory + common and never links harness (runs it as a subprocess).
- Why a workspace: `cargo test -p harness` compiles only harness + common; Cargo blocks cross-layer imports. Rejected: one crate with modules (expected >100k lines, every test compiles the whole app).
- tokio runtime; `anyhow` in bin/bot, `thiserror` in libs; tray, OCR, Job Object, ConPTY and schtasks behind `cfg(windows)`, the rest portable.
- Toolchain: `rust-toolchain.toml` `channel = "1.100.0"`, `rust-version = "1.100"`, MSVC host; `[profile.dev] debug = "line-tables-only"` (`target/` expected 10–15 GB); cargo by full path `%USERPROFILE%\.cargo\bin\cargo.exe`.
- Fixed versions: twilight 0.17.1 (gateway, http, model); rusqlite 0.40.2 `bundled` = SQLite 3.53.2 with FTS5 (S3); portable-pty 0.9.0 + vt100 0.18.1 (S7).
- Chosen, version open: tokio, axum, tower, reqwest, tracing, clap, tree-sitter, ICU4X, grep-searcher + grep-regex + ignore, pdf-extract, calamine, zip + quick-xml, image, tray-icon + muda.

## Shared helpers
- Wall clock: `common::clock::{secs_i64, secs_f64, millis_i64}` (+ `since_epoch(SystemTime)`, the tested seam). A clock before 1970 reads 0, overflow saturates at `i64::MAX`. New code calls these; never a private `SystemTime::now().duration_since(UNIX_EPOCH)` copy. Not for: injectable clocks (trait `fn now(&self)`, `Peak.now`), monotonic `Instant`, local-time chrono reads (`report::now`), nanosecond temp names. Tests: `common::clock::*`; smoke S11.243.
- Store connection: `common::store::Db` (`Db::new(conn)`, `Db::open(path, &[Migrations])`, `conn()` = poison-tolerant `MutexGuard<Connection>`, held until dropped). Every store struct holds a `Db`, never its own `Mutex<Connection>` + private `conn()`. Not for: a store that must fail on a poisoned lock (`claude::account::Accounts` panics, `report::Daily` reads poison as "not used" / logs `state lock poisoned`). Tests: `store_migrations::db_*`; smoke S11.245. Detail: [store](store.md#shared-connection-db).
- Text clip: `common::text` (`crates/common/src/text.rs`), limits in chars, never splits one. `clip_chars(t, n)` first n (`&str`); `clip_tail(t, n)` last n (0 = empty); `clip_with(t, n, marker)` first n + marker only when cut (result can exceed n); `clip_fit(t, n)` <= n in all, first n-1 + `…`; `clip_utf16(t, units)` prefix within UTF-16 units (Discord counts). New code calls these; never a private `chars().take(n)` / `char_indices().nth(n)` copy. Not for: byte limits (`str::floor_char_boundary`), head+tail middle cuts, line-aware tails. Tests: `common/tests/text.rs`; smoke S11.244.
- Not on the shared helpers (2026-11-23 audit; why): text clip, 14 of 57 private clips: byte cuts terminal `cut`, mem_search `short_text`, craft/out/ctx (byte limit); head+tail middle cuts compact `truncate_long_text`, rollover sections, live_progress `truncate_line`, error_webhook `cut_head`, observer `truncate_field`; line-aware live_progress `tail_text`; rule_check `last_chars` (offset scan); mcp_memory (in-place `String::truncate`); inline `chars().take(n)` in expressions. Store: `claude::account::Accounts`, `report::Daily` (poison rules above). Components: `out.rs` test-only `row()` (the ✖ fixture). Not worth merging: timers (`scheduler.rs`, `lifecycle.rs`, `exit_trace.rs`; other `tick`s are pure state machines), owner-facing strings (few repeats).
- Discord components: `bot::components::{button, row, select, multi_select, option}` (`crates/bot/src/components.rs`). `button(custom_id, label, emoji: Option<&str>, style, disabled)`; `select` = text select, exactly one value, not wrapped in a row; `multi_select` = 0..=n values. Per-card `fn button`/`select` stay only as thin adapters over these where they add the card's `PREFIX{KIND}:` id or row wrap. Not for: link buttons (`url`), V2 `Container`/`Section`/`TextDisplay` (`cards::text_display`), selects with `default_values`. Guard: golden pins `crates/bot/tests/fixtures/components/*.json` (`components::pin_*`, `pin_the_*` in explorer/terminal/dashboard/prompt_eval_ui tests); a change to a card's wire shape fails them; rerecord on purpose with `COMPONENTS_BLESS=1`. Smoke S11.243 posts a card built from them and reads it back.

## Process model
- `saengharness` with no subcommand = the bot: Discord + scheduler + HTTP + memory + tray.
- `saengharness harness run --headless --session-id … --json`: the harness exe's flags and exit codes 0–4 ([Harness](#harness)).
- MCP servers `saengharness mcp memory|subagent`; hooks `saengharness hook ctx|rule|read-gate|compact`; ctx tool `saengharness ctx run|file|search`.
- Ops subcommands: `diag …` ([Dev scripts and diag](#dev-scripts-and-diag)), `claude-account prepare <dir>`, `config migrate`; hidden `__replay <fixture>` for tests.
- Harness as a subprocess: a harness panic or hang cannot take the bot down; `!kill` kills its tree via Job Object like claude/agy; one bot-side runner for all 3 families; runnable alone from a shell.
- Memory has no worker: the bot calls `crates/memory` directly; hooks, MCP and the harness use `/api/memory/*` with a bearer token new each launch; no supervise, restart or health check.
- One HTTP server (axum) on `0.0.0.0:<SAENGHARNESS_LOUNGE_PORT>` (LAN gate: [web-routes](web-routes.md#lan)): lounge API + `/api/kanban` + `/kanban` + memory API; port setting empty = OS-picked free port, a busy set port stops the boot (`BootError::Port`) ([memory-api](memory-api.md)).
- claude gets hooks and MCP per invocation (`--settings`, `--mcp-config` + `--strict-mcp-config`) ; global files change only through the gated sync (`SAENGHARNESS_GLOBAL_RULES_SYNC`).

## Config
- `config.toml`; sec1 says flat `KEY = "string"` (Open 9); precedence env > config > default; a missing key is logged once. M10.1 (owner, 2026-10-25): the `config.local.toml` layer is retired; a leftover one is ignored, never read, merged or deleted ([config](config.md#layers)).
- Legacy `HARNESS_*` / `[harness]` are read as `ANVIL_*` / `[anvil]` with a warning and renamed in the file on startup; `saengharness config migrate` renames them too. Any other old name is neither read nor migrated: rename it by hand.
- Repair: the build embeds the repaired `config.toml` with its secrets (owner decision 2026-10-06; `config.example.toml` when absent); at runtime it is copied out when missing. So the exe and `target/` hold secrets ([../AGENTS.md](../AGENTS.md)).
- New-setting rule: [../AGENTS.md](../AGENTS.md).

## Storage
- `<data>/saengharness.db` (SQLite, WAL): thread↔session, jobs, kanban, daily work, scheduler, goal/gate/preference, experience, memory (curated + observations + summaries), usage, harness sessions, cards, outbox, and every table named below.
- Connection and transaction rules: spikes.md S3 store rule (M1 `common::store`).
- `<data>/ctx.db` separate (written and pruned often, deletable whole); codegraph in `<repo>/.git/saengharness-codegraph.db`.
- Plain files: `logs/`, `traces/`, attachments, terminal spill, `sessions/<cid>/`.
- Migrations: SQL per crate, forward-only, recorded in `schema_version(crate, version)`, applied at start in one IMMEDIATE transaction per crate ([store.md](store.md)).
- The harness subprocess writes its own session rows (WAL, multi-process); state sync uses `VACUUM INTO`.
- Data dir `SAENGHARNESS_DATA_DIR`, default the folder holding `config.toml`; the test bot uses `.dev\`.
- An embedded asset (prompt, skill, web page) is overridden by a same-name file under `<data>/`.

## Logging, redaction, error webhook
- `tracing` to `<data>/logs/`, daily rotation, plus one log per job.
- Redaction in `out` covers content, embeds, V2 TextDisplay and attached text files; env vars whose names end in TOKEN/KEY/SECRET/PAT/PASSWORD/WEBHOOK with values ≥12 chars become `[redacted:env]`, then the pattern scrub runs.
- Error webhook: a tracing layer + reqwest posts ERROR records to `SAENGHARNESS_ERROR_WEBHOOK_URL`; started first at boot.
- Payload v4: title ≤256, description ≤4096, color 0xE74C3C (CRITICAL 0x8B0000 = a panic; layout per utility v4 with the 🕒 local-time line, 2026-11-17), footer `fp <fp> · error_webhook v4`, `allowed_mentions {parse: []}`, User-Agent `DiscordBot (error_webhook, 4)`, timeout 5 s; fp = sha1(`kind|path|func|line`)[:10].
- Dedupe 600 s, ≤10 per minute, queue 100; 401/403/404 disables the sink; 3 failures in a row pause it 60 s.

## Spawn and processes
- `common::process` is the only spawner; `Program` = Claude, Agy, Git, GitBash, SelfExe (ctx/hook/mcp/harness), RepoTestCommand, TerminalShell, WinBuiltin (schtasks, explorer); `cargo xtask check-runtime` enforces it.
- Kill and process listing use the Win32 Job Object + process snapshot (Open 3).
- Job Objects: the bot's own job (KILL_ON_JOB_CLOSE + BREAKAWAY_OK, bot inside) plus one nested job per backend job; `TerminateJobObject` is the primary kill.
- Console flags and hiding: [Lifecycle](#lifecycle), Open 23–24; per-backend use: [Process layer](#process-layer).

## Discord layer

### Library and gateway
- twilight 0.17.1 with the in-memory cache for channels + threads: the only released Rust library with Components V2; serenity 0.12.5 has no V2 (only its `next` branch); poise is tied to serenity 0.12.
- No command framework: no slash commands; `!` text commands + `/agy`.
- Intents GUILDS, GUILD_MESSAGES, MESSAGE_CONTENT, GUILD_MESSAGE_REACTIONS, DIRECT_MESSAGES, DIRECT_MESSAGE_REACTIONS; one shard.
- A 429 that escapes the twilight ratelimiter goes to the `out` retry; forwarded messages read via `Message.message_snapshots`.

### Message dispatch
- Order: 1) own messages ignored 2) channel filter 3) owner filter (silent) 4) dedupe by message id (set cleared at 2000) 5) swallow the peak-gate reply 6) terminal intercept 7) cancel the follow-up chain 8) rebind from the thread name 9) command table, first match: `!backend !model !account !learn !memory !research !progress !kill !skill(s) !terminal !ls !continue !clear !work !kanban !usagedash` + `/agy` 10) shorthand.
- Shorthand keys: help, usage, progress, balance, harnessnew, clear, ls, eval, evaluate, model + the backend keys; only `!`-prefixed messages without a space; exact match first, else max(SequenceMatcher.ratio, char overlap) ≥0.8.
- difflib SequenceMatcher is implemented line by line (the `similar` crate gives different ratios); table test against recorded reference values (fixture made once).
- A bare folder path in the main channel binds the thread to that repo and waits; a missing folder replies "ไม่มีโฟลเดอร์นี้อยู่จริง". Inside a thread the same text is an ordinary prompt, and a main-channel message with no folder path and no attachment is ignored (owner 2026-11-11).
- Each event runs in `tokio::spawn`; `wait_for` = waiter registry (oneshot per channel + predicate); a thread's parent comes from the cache (GUILD_CREATE + THREAD_* events), else HTTP GET.

### Jobs
- Job id uuid4 hex[:8]; status running/done/error; one `tokio::sync::Mutex` per thread (FIFO); ⏳ card first; concurrency cap min(32, cpu+4).
- The in-memory job map is pruned at job end; history lives in the DB.
- Crash recovery from a pending record (Open 2): wait until the pid dies or start + timeout + 30 s passes, checking every 5 s; then append the result silently, fix reactions, delete the card.

### Attachments
- Text inline ≤4000 chars per file and ≤12000 total, else the saved path; binary ≤25 MB; attachments of forwarded messages count.
- pdf-extract, calamine and zip + quick-xml convert pdf/xlsx/docx/pptx to Markdown; images ≥1 MB recompressed with `image`; no OCR here.
- Tests compare against MarkItDown output; Thai PDF text may differ from pdfminer.

### Interactions
- custom_id `saengharness:<kind>:<action>[:<id>]` ≤100 chars, tested at max key length; covers the 8 V2 cards, 25 Views and 33 Embed sites.
- Table `cards` (short id, kind, state JSON, expires_at); rows >14 days deleted except unanswered gate/goal cards.
- Check order: 1) ownership: own card in `cards` by message id, or main channel/its thread (`parent_id` from cache, else HTTP); else no response (fixes race 10062) 2) owner check on every kind; goal/gate/pref answer publicly "⛔ card นี้กดได้เฉพาะ owner", others get a silent ack 3) an id without the `saengharness:` prefix or an unknown kind: warn `click on an unknown component` + silent deferred ack 4) defer when the work may pass ~2 s (Discord allows 3 s) 5) never ephemeral; guard test.
- Persistent ids: `saengharness:repair:run:<packet>`, `saengharness:eval:<action>:<channel>`, `saengharness:work:{ok|replan|no}:<wi>`, `saengharness:skills:…`, `saengharness:term:{prev|next|last}:<session>`, `saengharness:fs:<action>:<card>` (path kept server-side), `saengharness:usage:refresh`, `saengharness:notice:<32hex>`, `saengharness:memory:{ok|no}:<id>`, `saengharness:goal|gate|pref:*`, `saengharness:delete`, `saengharness:main_dashboard:*`.
- CodeModal (claude login) texts "วางโค้ด login" / "โค้ดจากหน้าเว็บ" / "วางโค้ดทั้งหมดที่ได้"; input min 4, max 400; timeout 600 s.

### out
- `out` is the only Discord sender; a guard test bans twilight-http use elsewhere; every send and edit is redacted.
- ✖ button `saengharness:delete`: owner-only; added to the last row if it has <5 buttons, else a new row; never on the dashboard, kill card, explorer or preference card; on backend replies, ActionCard and GateView only with `SAENGHARNESS_REPLY_DELETE_BUTTON` on.
- Chunks of 1900 chars (`DISCORD_CHUNK_SIZE`) split by line, reopening ``` fences; text and V2 go in separate messages (combined gives 400).
- Job summary card before the answer, lone `<@owner>` ping last ([jobs](jobs.md#job-summary)); ⏳ card = activity + `⏳ Job` field ([progress](progress.md)); ⏳ card deleted in finally; a failed send goes to the outbox; the reply message id is stored.
- Archived or locked thread: drop the message, never unarchive.
- Thread presence (2026-12-07, [thread-settings](designs/thread-settings.md) P11): `bot::thread_presence` is the only caller of `Out::channel_state` and `Out::threads`. `presence(out, channel)` (INFO `op=thread_presence.state`), `presence_quiet` (DEBUG, for the outbox drain and narration posts), WARN on a failed lookup; `listed(out, parent)`; helpers `accepts_posts` (= `Open`), `ended` (= `Closed | Gone`), `deleted` (= `Gone`). Every site (jobs, `out.rs` `send_job_result`, outbox, live progress, kanban runner, scheduler, claude limit, lifecycle idle clean, `thread_settings::earlier`) goes through it. Guard test `bot/thread_presence::only_thread_presence_calls_out_presence` fails on `.channel_state(` / `.threads(` elsewhere in `crates/bot/src` (`out.rs` trait plumbing excepted).
- Edit queue: latest-wins with a lock per message; 1.0 s per message, 0.25 s global; stuck 30 s → requeue; backoff 1/2/5/10/30 s, max 25 tries; 429 waits retry_after, else 5 s; NotFound/Forbidden/50083 closes the entry; API queue_edit, flush_edit, respond_edit, drain, cancel_pending, close.
- Outbox in SQLite (was `sessions/_outbox/*.json`): prefix "⚠️ (ส่งช้า — ตอนแรก Discord/เน็ตขัดข้อง)"; backoff 5/15/30/60/120/300 s.
- held_notice: 📄 "ดู Prompt"/"ดูรายละเอียด" expands, 🔼 "ซ่อน" folds, in place; state in `cards` for 14 days; missing state replies "ไม่พบรายละเอียดแล้ว (เก็บไว้ 14 วัน)".
- Reactions ⏳ then ✅/❌; owner 👍/👎 raw reaction events feed `feedback`; allowed mentions default.

### Cards
- Dashboard: classic Embed + select (V2 rejected there), title "Saengharness Control Panel — {host}", color 0x5865F2, edited in place, message id in the DB.
- 8 V2 cards: builder → neutral model → V2 payload; on a 400, fall back to Embed + ActionRow; the 25 Views and 33 Embeds stay classic.
- Limits enforced in the builder: components ≤40, TextDisplay ≤4000, ≤5 per row, label ≤80, custom_id ≤100, select options ≤25.
- Thai texts verbatim except the ask header, now "Harness ถามกลับ"; one resolver per owner-visible fact ([../AGENTS.md](../AGENTS.md)).

### Threads
- Ping the backend first; failure → "❌ ไม่ได้สร้าง thread ใหม่ …"; public thread from the message, else run in main.
- Explorer, `WI-{id} {title}` and `KB-{id} {title}` threads are private + owner.
- Name `[title][Display][sessionId]` ≤100 chars (cut at 97); re-read on each message and wins over the DB; old formats parse; a label with an unknown backend name resolves to no backend, so the default binds.
- Idle delete after `THREAD_IDLE_DELETE_DAYS` 3 (1–365): at boot, every 24 h and on each new thread; archived private threads included.
- Start purge `CLEAR_MAIN_CHANNEL_ON_START` true unless the restart marker is ≤600 s old; <14 days bulk delete, older one by one; own channel only.
- No typing indicator, no pins.

### Old threads
- Bind from the thread name; unparseable → `DEFAULT_BACKEND`; `is_new_thread=False`; unknown repo → ask for the path; nothing imported.
- claude always `--resume` (skips the cold-cache path; works across cwd per S1); rejected → fresh session; agy and harness start fresh.

### Design notes (sec2)
1. Cards work after a restart; a dead resource gets an ack + the card disabled.
2. Ownership checked on every interaction.
3. Owner check on every kind, incl. Kill and ActionCard.
4. Redaction covers V2 TextDisplay + attached text files.
5. Idle cleanup includes archived private threads.
6. Embed fallback for every V2 card.
7. Job map pruned + history in the DB.
8. Outbox, pending jobs, held_notice and the dashboard id in SQLite.
9. Custom ids without the `saengharness:` prefix get a silent ack.
10. Console subsystem: a launching terminal waits for the exe.
- Risks: smaller ecosystem and young V2 support.

## Lifecycle
- Main thread runs the tray + the Win32 message loop (built: raw `windows-sys` `Shell_NotifyIconW`, not tray-icon + muda, [tray](tray.md)); everything else runs on the tokio multi-thread runtime. Menu "Saengharness (Running)" (disabled) / "Restart" / "Exit"; icon `Lara2.ico` embedded; manifest requireAdministrator in release builds only.
- Start order: 1) error webhook 2) schtask "Saengharness" (onlogon, highest) only when `SAENGHARNESS_AUTOSTART` is on (default on since 2026-10-26) 3) lock `<data>/saengharness.lock` (`pid\nimage\n`, written atomically); held → MessageBoxW Yes/No 4) Discord token check 5) hide console + bot Job Object 6) lounge (axum), loops, gateway.
- Console subsystem because PowerShell neither waits for nor reads a GUI exe. Bot mode: SW_HIDE its own console, keep it for every descendant to inherit, spawn children without CREATE_NO_WINDOW. Launched from a terminal (console shared with the shell), it moves to a new console before hiding, so the owner's terminal is never hidden. `SHOW_TOOL_CONSOLES` keeps the console shown and starts no watchdog. Open 23–24.
- Restart: marker in the DB; spawn `current_exe` with CREATE_NO_WINDOW + CREATE_NEW_PROCESS_GROUP + CREATE_BREAKAWAY_FROM_JOB; never DETACHED_PROCESS (it voids CREATE_NO_WINDOW and flashes a console); the new instance waits for the old pid to exit; the old one is killed without blocking.
- Console watchdog every 0.15 s hides stray cc1/python/conhost/cygwin consoles; cloaks "Cua.AgentCursorOverlay".
- Health checks at boot + every 6 h, posting changes only; state saved after the send.

## Backends

### Backend registry
- 3 keys: `agy`, `claude`, `anvil` (`agy` was `gemini` and `anvil` was `harness` until
  2026-11-05; old keys read as aliases, [agy](agy.md#backend-key-agy), [harness](harness.md));
  default `claude`. Internal stores may hold `anvil:<profile>`; the
  pre-profile harness keys are retired (M10.4d).
- `!backend <key>` exact match; its usage text lists the 3; `!<key>` shorthand; the `/agy` trigger stays.
- Retired keys and their texts live in `crates/bot/src/retired.rs`.
- copilot, codex, cursor, grok, opencode, openai reply ``❌ `!{x}` — backend `{x}` ถูกถอดออกจาก Saengharness แล้ว — เหลือ gemini / claude / harness; พิมพ์ `!backend <ชื่อ>` เลือกใหม่``.
- Old harness-family keys (renamed and removed ones) get no reply: they fall through like any unknown text.
- `!research` replies ``❌ `!research` ถูกถอดออกจาก Saengharness แล้ว — ใช้ `!learn <topic>` แทน``. Reason: it needed unpinned `dspy-ai` (`ModuleNotFoundError: No module named 'dspy'`), DeepSeek, had no tests, breaks a3. Skill drafts still come from `!learn` + auto learning.
- `!harnessnew` arms `--force-new` for the next harness turn; auto-arm kept.

### Process layer
- cwd `<data>\sessions\<cid>` with a `.gitignore`; `.job_<id>.stdin|stdout|stderr` deleted in finally; the harness keeps `logs\job_<id>.*` (20 files).
- Env: `std::env` minus the Discord token and PAT, proxy vars restored, plus `HARNESS_*`/`MEMORY_*`/`SAENGHARNESS_*`, ctx env and per-backend extras (Open 28); PATH prepends Git `usr\bin` and the PowerShell dir.
- Hidden console + per-job Job Object; the job kill is primary, taskkill a fallback (Open 3); a pending record per job (Open 2).
- Progress watchdog (owner, 2026-10-21): no backend run has a fixed deadline. It replaced the 3610 s claude/agy wait (`AGY_TIMEOUT_MS/1000+10`, "⏱️ {Name} ตอบช้าเกินไป (timeout)"), harness `CLI_IDLE_KILL_S` and the 60 s repetition kill. One 2 s poll loop per run (claude, agy, harness) reads only new stdout bytes. Progress (resets the clock): thinking, answer text (whitespace not), a tool call, a tool result; stdout only; `init` and other events not.
- Watchdog conditions, in order (`[saengharness]` keys, env `SAENGHARNESS_WATCH_*`): `watch_max_hours` 24 total (0 = no cap; `watch_long_max_hours` 336 for `!browser` / goal-loop turns, [watch](watch.md)); `watch_repeat_answer_min` 5 while an answer/tool loop holds; `watch_repeat_think_min` 10 while a thinking loop holds; `watch_tool_min` 120 with a tool call pending (agy: per `step_index`); `watch_silent_min` 60 otherwise (sub-agent events growth counts as progress). Minutes floor 1, hours floor 0, bad value = default; `SAENGHARNESS_STALL_DETECT=off` drops both loop conditions. A loop clock starts when the finding first shows or changes kind/sample and trips only if that stream grew since; a tool call resets both text streams.
- Watchdog trip: WARNING log, tree kill, the streamed partial becomes the reply (claude: main-agent text, `parent_tool_use_id` lines skipped; agy: the joined `text_delta`s), session kept; then a normal message ``⏹️ หยุด {Name}: ไม่มี progress มา 30m (เกณฑ์ 30m) — ส่งผลลัพธ์เท่าที่ได้แล้ว · session เดิมยังอยู่ พิมพ์ต่อได้`` (tool ``รอ tool `X` มา …``, loops `คำตอบ/tool วนซ้ำ «…» ×N นาน …` / `ความคิดวนซ้ำ …`, cap `รันครบเพดาน 12h`) and the self-repair card (silent/tool P1, loops P11, cap none).
- Watchdog clock on the progress card (the kill's clock): ``🟠 … Silent 10m0s (waiting on tool `Bash` · stops at 60m)`` or `(no progress · stops at 30m)` after 120 s, else `🟢 … In progress 10s` / `🟡 … No output yet`; loop warning `⚠️ คำตอบ/tool วนซ้ำ: «…» ×N — หยุดใน 4m10s ถ้ายังวน`. Restart recovery rebuilds the watch from `started_at` (file mtime = progress, poll 5 s, kill with no notice or card). Left in place: agy stall watch, llama degenerate-output sentinel, the harness's own guards ([llm](llm.md)), agy `--print-timeout`. Known gaps: the same polling tool call ≥6 times (e.g. `BashOutput`) trips after 5 min; stderr-only progress looks silent.
- Error replies ❌/⚠️/⏱️; an auth failure (regex) gets a hint once, no retry; spawn error texts unchanged.
- Progress tick 1 s; offer card at 300 s; auto-off after 300 s; `!progress on|off`.

### claude
- claude 2.1.302 at `%USERPROFILE%\.local\bin\claude.exe`, OAuth login.
- argv `-p --output-format stream-json --verbose --model --effort --autocompact --mcp-config --allowedTools --strict-mcp-config --add-dir --settings [--resume]` ; prompt from a stdin file; cwd = the session dir (Open 26).
- Env removes DISCORD_BOT_TOKEN, AZDO_PAT, CLAUDECODE, CLAUDE_PID, CLAUDE_CODE_*; sets SHOW_TOOL_CONSOLES=0.
- `--settings` hooks run `"<exe>" hook ctx|rule|read-gate|compact` and write a settings file holding `hooks` only, no `enabledPlugins` guard yet (`hooks.rs` `claude_settings_args`; planned, see [ctx](ctx.md) Not supported; never `disableAllHooks`); `--mcp-config` runs `"<exe>" mcp memory|subagent`; exe paths quoted.
- Finished-turn rules: finish event + no exit in 60 s = tree kill, answer kept; `!kill` after a finish event posts the answer under a ⚠️ header.
- Stream parsing per fixture `tests/fixtures/claude/stream_tool_use.jsonl`: `init` is not always line 1; the last session_id wins; `result` gives is_error/result/usage; an auth failure exits success with is_error true; cost = delta of the cumulative `total_cost_usd`; badges, header, compact boundary and push detection unchanged.
- `-p` does not expand `@AGENTS.md`, so the repo rules are re-read into a prefix (budget 6000 chars); projects-dir slug: every char outside `[A-Za-z0-9]` becomes `-`.
- Rollover: `claude_session_id.txt`; `should_rollover(...,100,150000,...,120000)`; handoff via `--resume --max-turns 1` + `handoff_prompt(16000)`; seed cut by `fit_seed` 32000 (`[claude]` keys); rejected resume → fresh; inject_hash.
- Models fable/opus/sonnet/haiku; effort low..max (max on every model); default sonnet/medium.
- Accounts: `CLAUDE_CONFIG_DIR` + junctions; main-guard weekly <90% and 5h < `main_session_max_pct` ; pre-open ping on the new thread's account, ping never resumes; oauth URL + CodeModal login.
- Session-limit picker; usage dashboard (`oauth/usage`, cache 60 s, 429 back-off); warmup Mon–Fri 06:00–18:00 (example; blank keys 18:30) every 5 min.
- `backend_rules.md` injected in every thread (an Anvil sub-agent gets `sub_agent_rules.md` instead, [session](session.md#rules)); global `settings.json` merge + `CLAUDE.md` payload only with `SAENGHARNESS_GLOBAL_RULES_SYNC`.

### agy
- agy 1.3.5 at `%LOCALAPPDATA%\agy\bin\agy.exe`; lookup order `AGY_COMMAND`, next to the exe, `~\AppData\Local\agy\bin\agy.exe`, `~\.local\bin`, PATH.
- argv `--input-format stream-json --output-format stream-json --print-timeout <min(AGY_TIMEOUT_MS,600000)/1000>s --dangerously-skip-permissions --model <m> [--effort <e>] [--conversation <id>]`; stdin `{"event":"user",...}`; `--effort` only for models with an effort ladder; never `--continue`.
- No fixed wait (progress watchdog, Process layer); abort polled every 2 s; no stdout heartbeat (S2: healthy turns silent 235 s), so a `watch_silent_min` under 4 can cut a healthy turn.
- `agy_conversation_id.txt`; read `transcript_full.jsonl` (`transcript.jsonl` truncates entries >~4 KiB); skip torn lines; write agy config without BOM.
- Usage = sum of DONE `step_update.usage`; Open 27.
- Lounge block (10 entries) via `SAENGHARNESS_LOUNGE_URL`; `GEMINI.md` only through the gated sync.
- Models gemini-3.8-flash / Gemini 4 Argon; stall watch 15/90/3.
- Fixtures `tests/fixtures/agy/stream_turn1.txt`, `tests/fixtures/agy/transcript.jsonl`.

### Turn pipeline
- Ping in a temp session (plan M3; a ping in the real session would dirty the parent session); llama via `GET /health`.
- Prompt order a–m: priming, carryover, repo map 2000, turn_memory, goal-gates-prefs, feedback, review nudge, tree-watch, language, rule ctx (Open 35).
- AUTO_FOLLOWUP 120/240/480 s, max 3; `!continue [n]` 1..20, default 5.
- `!clear` (owner 2026-11-18) talks to no backend: it removes the thread's session dir and deletes the thread.
- `SAENGHARNESS_THREAD_TOKEN_CAP` 0 = off; a refusal carries a `SAENGHARNESS_GATE` of kind budget.
- Harness extras: priming with the rules payload, idle retry ×1, ask-back (repo-bound → durable gate, else ActionCard), rollover tokens-only at 100000, peak gate (DeepSeek, ICT Mon–Fri 08–11/13–17, confirm with `!ok` within 120 s).

### Design notes (sec3)
1. memory + subagent MCP always present, even when repo-bound.
2. No repo `.agents/mcp.json` (its trust gate is not used).
3. Code search via the grep crates.
4. WinRT OCR for images.
5. Harness hooks run in-process.
6. Real `!clear`.
7. Handoff and rejected-resume tokens are billed; `!account` inside a thread does not re-resume.
8. Per-job Job Object.
9. Not provided: the hosted provider, OpenRouter and Ollama providers; tools gravity_index, render_ui, read_docs.
- REA (`npx rea-agents@6.4.0 mcp`) dropped by gate sec3 B; restored opt-in by gate C 2026-10-24 ([craft](craft.md): gateway `saengharness mcp craft` + harness `craft__*` tools, Craft Anything default since 2026-11-03). Size estimate: harness ~22k lines, claude ~6k, agy ~2k, shared ~3k.

## Harness
- CLI `saengharness harness run --headless --session-id --session-dir --agent --model --cwd --json [--force-new]`, prompt on stdin; exit codes OK 0, INTERNAL 1, USAGE 2, SESSION_CORRUPT 3, RUN_FAILED 4.
- JSON-lines events: start, error, tool_call, tool_result, text, finish, subagent_*, reasoning_delta, ask_user, reasoning_chunk, usage, run_result; stderr lines `[ISO] [harness:<level>]`; `SAENGHARNESS_USAGE{…}` and `SAENGHARNESS_USAGE_LIVE{…}` every 5 s.
- Variants (M10.3): all run agent `base3`; each sends a built-in profile env (`SAENGHARNESS_LLM_BASE_URL`, `SAENGHARNESS_LLM_API_KEY`, `SAENGHARNESS_CONTEXT_TOKENS`): `harness` = DeepSeek (`DEEPSEEK_API_KEY`); llama.cpp at `[llamacpp] base_url`, no key, context 120k vs 160k (Open 32); z.ai glm (since M10.4d: profiles `llamacpp` / `openai`, [harness](harness.md#profiles)); extra env for memory, log, rg ([runner](runner.md#backends)).
- Shared `common::llm` client (DeepSeek, z.ai, llama.cpp), also used by the memory observer; wire rules: reasoning_content, `<think>` routing (`ThinkTagStream`, applied by the caller; [llm.md](llm.md)), merged assistant messages, cache-hit tokens; OpenRouter, Ollama and the hosted harness provider dropped.
- Guards: LLM_MAX_TOKENS 131072, request 172800 s, idle 280 s, reasoning 262144, repeat 50, non-stream 131072; a guard trip is non-retryable; SDK retry ×2 (`maxRetries` default; the agent step passes 3); stream recovery ≤3 (loop lands with the harness step; `common::llm` has only the classifiers); 408/429/5xx delay min(10000, retryAfter ?? …).
- Agent base3: 2000 steps + STEP_WARNING; auto-resume ≤50; token estimate o200k ×1.35, image 1600, +8 per message.
- Compaction: CHARS_PER_TOKEN 3, budgets 20k/50k, tail 0.16, summary 0.25; triggers over max, or after a gap >30 min at ≥140k.
- System prompt: CURRENT_DATE, KNOWLEDGE_FILES (AGENTS.md before CLAUDE.md), MEMORY; skills from `.agents/skills` + `.claude/skills`.
- Tools: localOnly set of 12; full adds web_search, read_url, suggest_followups, skill; 3 dropped (gravity_index, render_ui, read_docs).
- Limits: read_files 2000 lines / 20k tokens; run_terminal_command 50k + spill, via Git Bash (`Program::GitBash`, a system dependency); code_search via the grep crates; glob 10k; tree depth 3; memory 2200/1375; view_image via WinRT OCR.
- Rule hook + read gate in-process, fail-open (Open 12); memory + subagent native, tool names `mcp__memory__*`.
- Memory over HTTP (`/api/memory/*` + bearer); stops after >3 failures per turn.

## Memory
- In-process: no Bun/Node, port, health check, watchdog, restart or spool; the bot calls the crate; hooks, MCP and the harness use `/api/memory/*` + bearer.
- MCP server `memory`: mem_search, outline, unfold; protocol 2024-11-05; timeout 20 s.
- Feed: after record_experience, for every backend, the last 40 tool calls from `traces/job_<id>.jsonl`; init → observations → summarize; session end at rollover and thread close.
- Memory session id `saengharness-{channel}-{sha1(normcase(project).lower())[:12]}`; project `git:<host>/<owner>/<repo>`, else `path:<normcase>`; caps: field 8000, prompt 4000, message 12000.
- Privacy: private tags + `memory-context` stripped; redaction and the bearer always on; `MEMORY_SKIP_TOOLS`.
- Observer chain: claude haiku locked down (S5.1 argv; no `--bare`), then DeepSeek `deepseek-flash`, then z.ai `glm-5.3-flash`; a failing link pauses 5 min (15 min on auth errors).
- Observer prompts `code.json` + `prompts.ts` verbatim; XML observation/summary/skip_summary; malformed output → ask once, then drop; retry 2, concurrency 2, queue in SQLite.
- Schema: sessions, observations, summaries, user_prompts, tool_uses, obs_files.
- Search: FTS5 unicode61 + trigram + word shadow, ICU4X dictionary segmentation for Thai at index and query time, RRF k=60, <3 chars via LIKE, no Chroma (spikes.md S3, S4).
- Inject block `# [project] recent context, …` + `Format: ID TIME TYPE TITLE`, ≤10000 chars / 20 observations; welcome hint + work state on; last summary/message off.
- Recall: `RECALL_HINT_RE` on `prompt[:200]`, 5 hits, header `## Related past work (memory search)`, phase text `Preparing prompt: memory`.
- mem_search 3-step flow; HMAC token `ms_` + 24 chars, TTL 15 min, cap 64 KB; texts verbatim.
- Read gate: same deny rules and texts, fail-open; claude via `"<exe>" hook read-gate`, harness in-process; `obs_files` paths normalized.

### Curated memory
- Tables `user_memory`, manual observation rows for repo memory (type `discovery`, subtitle `Manual memory`), `memory_pending` (Open 14).
- Render verbatim: header, `═`×46, `[pct% — cur/limit chars]`, entries joined by `\n§\n`, GUIDANCE/MARKER_FORMAT.
- Limits 2200/1375 (`SAENGHARNESS_MEMORY_CHAR_LIMIT`/`SAENGHARNESS_MEMORY_USER_CHAR_LIMIT`, clamp 200..100000), counted in chars.
- `SAENGHARNESS_MEMORY` marker: batch all-or-nothing; replace/remove by `old_text`; 35 patterns over the first 65,536 chars; DB transactions; the "worker down" path and spool are gone.
- `SAENGHARNESS_MEMORY_WRITE_APPROVAL` default false; replace/remove are staged; the pending card shows 12; buttons `saengharness:memory:{ok|no}:{id}`.
- Nudge every 10 turns (non-harness backends), counter in RAM.

### Experience and learning
- Table `experience`; same confidence rules; >50 MB → keep the latest 20000 rows.
- `traces/` kept 14 days (`STORAGE_TRACES_KEEP_DAYS`), never synced.
- Session registry + carry-over brief ≤4000 chars.
- Consolidate every 21600 s: same formula, prune <0.05, skip rows <7 days old, archive first, one transaction; `quoted_count` dropped.
- Preferences block ≤1200 chars; owner 👍/👎 sets verified (reply id → job).
- Learning: `!learn`, failure/success clusters, drafts named `-v{n+1}`, judge `VERDICT:` line, `!skill approve`, rate limit; drafts at `<data>/skills/<name>/SKILL.md`; judge = harness; fix: `!learn` always used the failure prompt.

### Owner flow
- Tables goal, goal_items, goal_history, gates (latest 20 closed kept), preferences; same grammar, templates, cards and texts.
- Emit and accept `SAENGHARNESS_GOAL`/`GATE`/`PREFERENCE`/`MEMORY` only; `json_object_after` verbatim; strip from the reply, pipeline order, skip on error.
- The 3 contracts verbatim; inject_hash + stub.
- Gates: no-burn, budget; harness ask_user → durable gate; reminder `SAENGHARNESS_GATE_REMIND_HOURS` 24, checked every 1800 s; ids `saengharness:goal|gate|pref|notice:*`.
- turn_memory ≤16000 chars (`SAENGHARNESS_INJECT_MAX_CHARS`) via `fit_blocks`; sentinel `<!-- saengharness: fresh-session memory injected -->` (an old-spelling sentinel is still detected).
- tree_watch: 20 paths per turn, snapshot in SQLite.

### Verify gate
- Command order pytest → package.json → cargo → go; `SAENGHARNESS_VERIFY_COMMAND` (runs via `cmd /C`); off by default (owner, 2026-10-20), `SAENGHARNESS_VERIFY=on` enables; off still runs the sloppy guard, records `verified: null`.
- Same skip rule; timeout 600 s; concurrency 2 total / 1 per repo; result discarded when the tree changed; output cap 1000; ⚠️/⏸️/⚪; runs in a Job Object; not an a3 breach (`Program::RepoTestCommand`).
- Sloppy guard, caller findings and held_notice unchanged; state in `cards` for 14 days.

### Codegraph and repo map
- `<repo>/.git/saengharness-codegraph.db` + schema_version; tables files, symbols, calls, imports; code in `crates/common`.
- tree-sitter for every language, Python included (S6 PASS, [spikes.md](spikes.md) S6); full parse py/ts/tsx/js/rs; outline only go/java/c/cpp/cs/rb.
- `SAENGHARNESS_CODEGRAPH_TIMEOUT_S` 20, `SAENGHARNESS_CODEGRAPH_MAX_FILES` 3000; hitting the cap marks the graph incomplete, no prune.
- Repo map for new threads: 2000 chars, `SAENGHARNESS_NGRAM_N` 3, test files weighted ×0.5.

### Context sandbox
- `saengharness ctx run|file|search`: same args and output, exit 124, same bash lookup.
- `ctx.db` with a session column (from env); chunking unchanged; throttle 8 per 60 s; retention 14 days.
- Hook: same regex; `git log` check by hand (Rust regex has no lookaround); head/tail/wc/less/more pipes exempt; rewrites to `"<exe>" ctx run --timeout N --b64 …`; fail-open; claude only.
- `SAENGHARNESS_CTX_EXE` is the ctx exe setting; rule text `"$SAENGHARNESS_CTX_EXE" ctx run …`.

### Design notes (sec4)
1. Worker-down paths gone.
2. Observer queue survives a crash.
3. New schema, no Chroma.
4. ICU4X instead of Intl.Segmenter.
5. `obs_files` table.
6. json/jsonl/md state moves to SQLite.
7. Markers emitted and accepted as `SAENGHARNESS_*` only.
8. tree-sitter for Python + the cap fix.
9. `!learn` fix; judge = harness.
10. One ctx DB + `SAENGHARNESS_CTX_EXE`.
- Risks: exe +10–20 MB; a Haiku call per turn on the shared quota; ~22k lines (core ~8k + ~14k), ~340 tests + `memory-vectors.json`.

## Background

### Principles
- Backend roles: `anvil` (default profile) = eval target and `AZDO_BACKEND`; `agy` = eval judge, model opus, effort medium.
- Tables: repair_packets, eval_state, eval_runs, azdo_work_items, branch_seq, kanban_boards, kanban_cards, kanban_events, scheduled_tasks, lounge_entries, loop_runs, feature_usage, report_state, usage_dashboard, health_state, repos, sessions, turns, reply_messages, active_skills, learned_clusters; explorer/terminal state in `cards`. No JSON state files. The tables `lead`, `lead_model`, `leases` are inert since `!lead` was deleted (2026-12-04): created by `MIGRATIONS`, never read or written.
- Retention: repair packets 14 days; closed scheduled tasks deleted; eval_runs rows of pruned run dirs deleted.
- Every topic gets its own `docs/` page.

- Self-repair P1/P11/P2; `repair_packets` table; SKILL.md embedded; persistent card; P2 reads `stats.artifact_count`.

### Prompt eval
- Same commands, flow and texts; `SAENGHARNESS_EVAL_*`; suite + `eval_rules.md` embedded; runs in `<data>/eval-runs`; promote writes `<data>/prompt-eval-suite/`; `eval_runs` table; calibration kept.
- Fixes: stop checked in prime/task/judge; multi-arm: the KeyError that swallowed self-repair, arm tag written after result.json, wrong backend on the card, Start re-enabled; EvalError no longer freezes the card; owner check; "ผล" field ≤1024; select-all "ทั้งหมด", >25 options paged; `arm <name> del` replies; `model=` validated; files with bookkeeping names no longer hidden from the judge.

### Skills
- 19 skills embedded (multi-file ones zipped by `build.rs`, extracted to `<data>/skills-embedded/<name>/` on hash change); `<data>/skills/` searched first; embedded skills never shadowed.
- Fixes: skill on applies after priming; off reports a failed cancel; atomic approve; case-insensitive status; judge sees drafts only, runs on harness in a separate session; rate limit replies once; BOM front matter parsed; doc includes grafted.

### !work
- Same flow; Azure DevOps via reqwest, read-only, Basic auth + PAT, same retry; no commit, push or PR.
- Buttons `saengharness:work:{ok|replan|no}:<wi>`; on/off persisted in the DB.
- Fixes: re-fetch by id after approve; timeout cancels; boot recovery: planning → replan, implementing → failed + notify; `!work now` replies at once and polls in the background; status guard; replan stays in the same thread; empty thread_id rejected; branch re-checked; untracked files diffed via a temp `GIT_INDEX_FILE` (no `--intent-to-add`); work hours across midnight; migration.

### Kanban
- Same REST, enums, loop and `KANBAN_*`; `kanban.html` embedded (Itim font); templates embedded, overrides in `<data>/prompts/kanban/`, PUT `/prompts` writes there; `!kanban web` posts the bare URL, no secret; on/off persisted in the DB.
- Fixes: placeholders rendered before the status change (failure → Blocked); POST `/cards` rejects bot-owned fields and validates numbers; timeout/delete kills the job; start_at cleared; a repeated Done is not re-sent; correct commit_status; a bad depends_on notices once; migration.

### Lounge and scheduler
- Same routes; `lounge_entries` keeps 50; agy and the MCP child get the URL; `/api/codegraph` dropped.
- Scheduler: no drift; tasks of vanished threads closed; a busy thread queues FIFO; a non-object body gets 400.
- A port bind failure stops the app with a notice.

### Ops loops
- `loop_runs` due times: consolidate 6 h, sync 30 min, health 6 h, gate remind 30 min.
- Idle restart: after 30 min idle / +600 MB warning, measured from the last activity (DB), once per idle period; busy includes sync, consolidate, codegraph, warmup and the edit queue; marker in the DB; other thresholds: [idle-restart](idle-restart.md).
- Daily report: queries limited to the window; config timezone; always answers.
- Usage dashboard and warmup unchanged (back-off in the DB); storage cleanup includes archived private threads; console watchdog unchanged.

### State sync
- `SAENGHARNESS_SYNC_*`, default off. `VACUUM INTO`, then JSONL per table ordered by PK, scrubbed (a binary DB pushed every 30 min grows the repo to GBs). Read-only toward the remote: diverged → notify once, never force-push.

### Rule check
- R1–R8/P6/P7: claude via `hook rule`, harness built in, agy none; fail-open.
- Fixes: negation is not permission; R5 ignores grep patterns; the solo check runs on the right repo; R8 counts untracked .md files; the R3 trailer comes from config (default: the owner's).

### Conventions, session store, repo identity
- Priming, language and repo-wait texts verbatim; session store collections become tables.
- Repo ids `git:<host/path>` or `path:<normcase>`; Azure remotes normalize to `dev.azure.com/org/project/repo`.

### Terminal and explorer
- portable-pty + vt100 + Thai width handling, same behavior; rules in [spikes.md](spikes.md) S7.
- Persistent pager with an owner check; ✖ closes the session; no idle auto-kill (doc fixed).
- Explorer via `!ls` + `!explorer`; state in the DB; owner check.

### HTTP security
- Binds `0.0.0.0`; `lan::layer` gates by TCP peer: loopback untouched; LAN peer 403 on `/v1` + `/api/memory`, HTTP Basic `SAENGHARNESS_LAN_PASSWORD` when set ([web-routes](web-routes.md#lan)).
- Host must be `127.0.0.1:<port>` or `localhost:<port>` (a LAN peer also an IP literal on the port, never a DNS name); Origin must match; writes need `application/json` (CSRF, DNS rebinding).
- Child routes use the per-launch bearer, compared in constant time.
- `SAENGHARNESS_API_SECRET` optional, default off; when set it guards every route except `/kanban`.

## Testing
- Placement: unit `#[cfg(test)]`, crate integration `crates/<crate>/tests/*.rs`, bin e2e in root `tests/`.
- `DiscordApi` trait (send, edit, delete, create_thread, interaction response) + `FakeDiscord`; renderers are pure functions.
- Time via `tokio::time::pause()`/`advance()`; HTTP via axum `Router` + `tower::ServiceExt::oneshot`, 1 reject + 1 pass per rule; SQLite in a tempdir with migrations applied; S3/S4 fixtures.
- Recorded fixtures + a hidden `__replay` subcommand act as fake claude/agy via a test path override.
- Harness mock servers (OpenAI-compatible, llama, Anthropic SSE): tool call, 429/500, toolCallId mint, cold-start prefix.
- Long texts copied once into assets and loaded with `include_str!`; short texts pinned in tests.
- Guard tests: ephemeral scan; `saengharness:<kind>` owner + channel guard; renderers agree when stored ≠ resolved; no twilight-http use outside `out`.
- `cfg(windows)` tests for Job Object, ConPTY, schtasks, tray; `cargo xtask test` runs changed test files; `--all` once per milestone end (AGENTS.md; sec6.1 said ask first).

## Dev scripts and diag
- `cargo xtask <task>` = dev tasks; `saengharness diag <task>` = ops tasks.
- Static checks: `xtask check-runtime` ([dev-scripts.md](dev-scripts.md)).

## Goal checks
- a1 (one exe): clean release build at M9.
- a3 (no Python/Node/Bun): `xtask check-runtime` fails on `Command::new` outside `common::process` or on a python/node/bun/npx/uv literal; top-level test modules skipped, allowlist = console minimizer `"python.exe"` ([dev-scripts.md](dev-scripts.md)); L9.1 runs the release exe with PATH stripped.

## Coexistence
- Gate sec6 A: same bot token + a second test channel; the owner fills `config.toml`, the agent wrote `config.local.toml` (retired M10.1: ignored). Gate B (2026-10-21): that channel is the bot's own ([Amendments](#amendments-after-the-gates)).
- A test bot and the real bot are separate in channel, data dir, port and lock; they share the token, DISCORD_OWNER_ID, claude/agy quota (on purpose) and the Discord rate limit per token. Repo locks are invisible to each other: use a test repo.
- The test bot answers only the test channel and its threads; start purge, cleanup and dashboard act on the own channel only.
- Coexistence overrides (sec6.4; since M10.1 they live in `.dev\config.toml`):
```toml
DISCORD_CHANNEL_ID = "<ช่องทดสอบ>"

[azdo]
autostart = "false"

[claude]
auto_warmup = "false"

[saengharness]
global_rules_sync = "true"
lounge_port = "8766"
sync_repo = ""
usage_dashboard_channel_id = ""
```
- Why, per key in order: both bots would pick the same work card; double warmup pings; the test bot must not rewrite the global CLAUDE.md/settings.json/GEMINI.md; same host; one snapshot would overwrite the other; the real bot already posts the usage dashboard.
- Temporary overrides for M8 live checks: usage dashboard to the test channel; sync to a scratch repo; warmup for one round; global rules sync only on the real bot.
- Memory isolation: per-invocation `--settings` (spikes.md S5.2); the feed smoke S4.4 uses a temp data dir, never the real bot's.

## Spikes
- Results and binding rules: [spikes.md](spikes.md). S1, S2, S3, S4, S5.1, S5.2, S6, S7 PASS.
- Binding per milestone: S3 store (M1), S4 Thai search (M4), S5.1 observer (M4), S6 tree-sitter-python codegraph (M4), S7 ConPTY (M8).
- `spikes/` is throwaway and never committed; fixtures taken from it are redacted into `tests/fixtures/`.

## Trackers
- [smoke-checks.md](smoke-checks.md): agent-run live smokes per milestone (`cargo xtask smoke`); M2/M3 owner live checks kept as history (owner, 2026-10-22).

## Plan
- Machine: admin session (no UAC prompt); C: 35.4 GB free; BuildTools 2019/2026 lacked the VC tools.
- P0.1 (phase ~1.5 days; this step ~25 min, ~7 GB): `setup.exe modify --quiet` adds `Microsoft.VisualStudio.Workload.VCTools` + a Windows SDK to BuildTools 2026; rustup; verify rusqlite `bundled` builds; fallback BuildTools 2019.
- P0.2: `git init -b main`; `.gitignore` first (target/, dist/, .dev/, spikes/, config.toml, config.local.toml, `*.db*`); workspace, rust-toolchain, xtask alias; README index, AGENTS.md, CLAUDE.md = `@AGENTS.md`; docs + TODO.md; the empty workspace builds.
- P0.3 spike criteria: S1 resume from temp dir A in temp dir B, else copy the .jsonl; S2 2 turns + transcript path/fields + `agy --version`; S5.1 10 haiku calls with cost + median latency; S5.2 the existing memory DB count unchanged while plugins + CLAUDE.md load, else stop and ask; S3 FTS5 ≥3-char Thai/English + LIKE + 2 writers without SQLITE_BUSY; S4 20 sentences / 20 queries, top-3 ≥19/20 + exe growth; S6 89 files, `codegraph_parse` (`python -B`) vs tree-sitter-python ≥99% on name+kind+line; S7 `ping -t` stops on Ctrl+C ≤1 s + Thai exact. ≤3 junk observations; temp project slugs deleted; all pass → M1 without asking.
- Each milestone: ~3k lines/day; TODO.md tasks first; work loop per AGENTS.md; ends with one `--all` run; checks in [smoke-checks.md](smoke-checks.md).
- M1 common + xtask (~6k lines, ~2 days, no live check): config precedence + embed; aliases + config migrate; tracing/redact/error_webhook v4; SQLite + schema_version; spawn + `Program`; lock, Job Object, Win32 tree kill; `common::llm`; xtask test/changes/check-runtime.
- M2 Discord core (~10k, ~4 days, test channel): twilight; `out` (redact, chunk 1900, no ephemeral); router + cards + guard; dispatch + shorthand + fuzzy + retired.rs; `!help`, dashboard, thread naming, attachments, edit queue, outbox, delete button, ActionCard; hidden console, lock, breakaway restart; start purge; idle delete >3 days; own-channel test before the first live run; requireAdministrator in release only; data dir `.dev\`; diag log/job.
- M3 claude + agy (~12k, ~4 days): session dirs; S1/S2 parsing; progress watchdog + per-job Job Object; `!kill`, `!progress`, `!model`, `!account`, `!usage`, `!clear`, `!clear carryover`; hooks via `--settings`; ctx + ctx.db; `--mcp-config` (subagent in M3, memory in M4); payload in every thread; old threads + `--resume`; ping in a temp session.
- M4 memory (~22k, ~7 days): FTS5 + ICU4X + RRF 60; observer chain; SQLite queue; `/api/memory` + bearer; `mcp memory`; curated memory + 35 patterns; `!memory` + `saengharness:memory:{ok|no}:<id>`; codegraph; inject ≤16000; consolidate every 6 h.
- M5 harness (~22k, ~7 days): `harness run` exits 0–4; DeepSeek/llama.cpp/z.ai; tools except REA; grep crates; WinRT OCR; memory + subagent built in; rollover/handoff; `!harnessnew` + auto-arm; `!balance`; USAGE/_LIVE every 5 s; idle 280 s; 2000 steps; token/PAT stripped; no `.agents/mcp.json`; mock tests; measure 120k vs 160k context.
- M6 owner flow (~6k, ~2 days): markers (`SAENGHARNESS_*` only); gate remind every 30 min; held notice; verify gate + repair card.
- M7 (~7k, ~3 days): `!eval`/arm; `!skills`/`!skill`/judge (harness); `!learn` + auto learning.
- M8 (~10k, ~4 days): `!work`; kanban on 8766; lounge + scheduler; sync to a scratch repo; usage dashboard in the test channel; idle restart; storage cleanup; `!terminal`; `!explorer`; tray + startup; global rules sync coded, enabled on the real bot.
- M9 (~2k, ~1 day + 3-day soak): diag handoff-usage/tokens/smoke/procs + `claude-account prepare`; all checks exit 0; clean release; PATH-stripped live run; changed live checks re-run; soak.
- Totals: ~100k lines, ~850 tests, ~36 days + soak.
- Owner: before M2 create the test channel and send its id (the agent writes `config.local.toml`) and copy `config.toml` to `C:\1\_Rust\Saengharness\config.toml`; ran live checks M2–M3 (M4+ are agent-run smokes); deploy and startup install are owner-only.

## Open
1. `mcp subagent` vs sec1's `gemini-subagent` + `ollama-subagent`: which backends it covers is unknown (Ollama dropped).
2. Pending jobs: `pending_jobs` table (sec2.2 + deviation 8) vs `sessions\_pending\<job_id>.json` (sec3.2). Gate A (2026-10-22): the table; the thread transcript is a `transcript` table too (no `chat_archive/` files).
3. taskkill fallback (sec3.2) vs Win32-only kill (sec6.3, plan M1); taskkill is not a `Program`.
9. Config format: flat `KEY = "string"` (sec1) vs the sectioned sample (sec6.4); settings_file flattens `[section] key` → `SECTION_KEY`; non-string values unknown; settings_file is in no milestone.
10. Resolved (M8.7): `[saengharness] autostart` in the sample, default off; default on since 2026-10-26 (owner). Was: `SAENGHARNESS_AUTOSTART` is missing from the sample; `[azdo] autostart` = `AZDO_AUTOSTART`, so a bare `autostart = "true"` is ambiguous.
11. Setting prefix: `MEMORY_*` vs `SAENGHARNESS_MEMORY_*`.
12. Harness hooks: JSON argv → exe (sec3.5.2) vs in-process (sec3.5.7); the crate hosting the shared hook/read-gate/ctx logic is unstated.
14. Plan M4 says "USER.md/MEMORY.md" vs SQLite tables (sec4.2).
15. `!usage` (retired 2026-10-26, now a notice to `!tokens`, [token-usage](token-usage.md#report--botusage_report)); `!balance` = DeepSeek balance report.
19. Resolved: the retired-backend text joins with " / " and adds "; พิมพ์ `!backend <ชื่อ>` เลือกใหม่".
20. sec6.2 claims live coverage of modals, link flows, schtasks, sync and warmup; the plan has no such checks; 49 live checks vs ~35–40 planned.
21. `!clear carryover` lands in M3, continuity in M4.
22. Resolved 2026-10-22: L4.4 dropped; smoke S4.4 uses a temp data dir.
23. Spawn flags differ from design sec6.3: agent runs (claude, agy, harness subprocess, repo tests, bash) use creation flags 0 and inherit the bot's one hidden console; helpers (git, schtasks, explorer, short claude calls) use CREATE_NO_WINDOW, which covers only the direct child. Conflicts with sec1 "spawn without a console window".
24. Windows Terminal is the default terminal on the owner's machine (`HKCU\Console\%%Startup`), so a console-subsystem launch opens a WT tab that SW_HIDE cannot hide; the M9 deploy must start the bot hidden (`conhost.exe --headless` or a CREATE_NO_WINDOW relaunch; unverified). Touches Lifecycle start/restart and the startup task. Resolved 2026-10-31 (owner gate C): the bot relaunches itself `CREATE_NO_WINDOW` when it starts in a visible console of its own; no conhost, no `xtask deploy` ([lifecycle](lifecycle.md#hidden-start-relaunch_hidden_if_shown-needs_hidden_relaunch-hidden_relaunch_args)).
26. claude argv: sec3.3 omits `--dangerously-skip-permissions` and `--autocompact 160000` (used in S1); S1 ran without `--effort --mcp-config --add-dir --settings`.
27. agy: `transcript.jsonl` (sec3.4) vs `transcript_full.jsonl` (S2); "no usage source" vs `step_update.usage`; `AGY_MODEL` default `Gemini 3.7 Flash (High)` vs gemini-3.8-flash / Gemini 4 Argon; `--print-timeout` expiry behavior unknown.
28. Env strip list (sec3.2) vs the S2 allowlist and the S1 strip list.
30. Resolved: S6 PASS, so tree-sitter-python parses Python ([spikes.md](spikes.md) S6).
32. llama.cpp profile context 120k vs 160k: not measured (M5.9, 2026-10-23: no llama.cpp server reachable). Shipped default 160000 (`[anvil] local_max_context_tokens`; thread `local_ctx` profile overrides). Measure with S5.4 once a server is up.
35. Prompt order "a–m" (13 letters) names only 12 steps.
37. Test bot env: the hosting bot exports `DISCORD_CHANNEL_ID`, `DISCORD_OWNER_ID`, API keys and its own prefixed vars into every child, and env beats both config files, so the test bot must start from a scrubbed env (allowlist); the start task lands in M2.
38. `saengharness config migrate` must report obsolete keys (retired settings with no new name) instead of dropping them; the list grows with the settings.
