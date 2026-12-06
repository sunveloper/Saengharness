# dashboard

- Where: `crates/bot/src/dashboard.rs` (main-channel control panel), `crates/bot/src/thread_naming.rs` (thread names), `crates/bot/src/attachments.rs` + `crates/bot/src/attachments/markdown.rs` (uploads into the prompt); integration tests `crates/bot/tests/{dashboard,thread_naming,attachments}.rs` + `edit_queue_ordering.rs` :132, over the fake Discord `crates/bot/tests/fake/mod.rs` ([out](out.md#tests)). Covers the dashboard (embed, 📖/🔄/🔁 buttons, restart confirm view; selects, kanban, agy and usage rows come with their features), thread naming (format, parse, backend key from label, session sync; `owns_interaction` / `OwnedView` are the [router](router.md)'s), attachments, and forwards / title fallback / prompt order; in-process converters replace `markitdown`.
- Callers: the [router](router.md) `main_dashboard` arm (`Router::with_dashboard`); [lifecycle](lifecycle.md) boot (`Dashboard::new` + `Router::with_dashboard` in `Bot::assemble` with `DISCORD_CHANNEL_ID`; `update()` at the first READY right after the start purge, which deletes the old dashboard too, so it posts anew; `backend_from_label` for `SAENGHARNESS_BACKEND`, `format_thread_name` as the dispatch namer, `forwarded` + `title_fallback` in `Bot::on_message`); to come: M3 (`parse_thread_name` on each message; `combined` / `forwarded_text` / `read_attachments` / `prompt` with `Http` in the `Job` consumer; `sync_thread_name` after each turn).
- Rule: the dashboard has no ✖ (`DeleteButton::Never`); its popups are normal channel messages with ✖, never ephemeral; `thread_naming::label` is the one backend-label resolver (thread names, dashboard embed); every upload yields one prompt block, nothing dropped silently.
- Design: [Cards](architecture.md#cards), [Interactions](architecture.md#interactions), [Threads](architecture.md#threads), [Old threads](architecture.md#old-threads), [Attachments](architecture.md#attachments), [sec2](architecture.md#design-notes-sec2) 8, [Coexistence](architecture.md#coexistence), [Plan](architecture.md#plan) M2.

## Dashboard (`dashboard.rs`)
- `Panel{host, help, backend, set_backend, restart, models}`: `models: Option<Arc<Models>>` = the resolver behind the model line and the model/effort selects (`None` = neither shown; boot passes `Commands.models`); `host` = machine name in the title; `help` = the `!help` usage text; `backend: Box<dyn Fn() -> String + Send + Sync>` = the backend a new main-channel thread gets (the one resolver the owner sees); `set_backend: Box<dyn Fn(&str) -> bool + Send + Sync>` = the 🤖 select's write (boot: `SessionStore::set_backend(main channel, key)`, the main channel's `!<backend>`); `restart: Box<dyn Fn() + Send + Sync>` runs after the confirm click is answered.
- `Dashboard::new(EditQueue, Connection, channel, Panel)` (the bot DB opened with `bot::MIGRATIONS`); `message()` = this channel's stored dashboard id (lookup error: error log, `None`); `update().await`; `click(Click).await`; `KIND = "main_dashboard"`.
- Two messages (owner 2026-10-26): message 1 = the control panel (embed + buttons, incl. 👤 / ⚙️
  since 2026-10-27), message 2 = the backend message (status, model line, 📧 field, selects only).
  `Dashboard::message()` / `backend_message()` read the stored ids. The 🧩 sub-agent screen (message 3,
  2026-10-27) is retired (owner 2026-11-28): the orchestrator picks per-role models through the owner's
  models card ([designs/sub-agent-model-selection](designs/sub-agent-model-selection.md), `bot::models_card`).
- Table `dashboard` (`bot::MIGRATIONS` step 4): `channel_id INTEGER PRIMARY KEY`, `message_id INTEGER NOT NULL`; `backend_message_id INTEGER` (2026-10-26); `sub_agent_message_id INTEGER` (2026-10-27, kept: the migration stays; only the retire step reads it). `store()` upserts the panel id and resets `backend_message_id` to NULL; `store_backend()` sets it. Each write in one `common::store::write` once a post lands ([store](store.md)).
- `update()` under the post lock: first `drop_retired_sub_agent` — a stored `sub_agent_message_id` (the retired screen) is deleted on Discord and the column set NULL, once (INFO `dashboard: retired sub agent screen removed` `op=dashboard.retire_sub_agent outcome=deleted`; a failed non-404 delete WARN `dashboard: retired sub agent screen not deleted` keeps it for the next update; a failed clear ERROR `dashboard: sub agent id not cleared`). Then panel live (not `is_dead`) = edit both in place (backend message dead alone = repost only it). Panel dead = delete the stored backend message (`drop_stored`; dead ignored, other error WARN `dashboard: old {what} message not deleted`; INFO `dashboard: old {what} message dropped`), post the panel, then the backend message; a failed panel post skips the rest. Tests `a_gone_panel_reposts_both_in_order_a_gone_backend_message_only_itself`, `the_retired_sub_agent_screen_is_deleted_once_and_never_posted`.
- Select / 🌐 answers (owner 2026-11-01, gate C) call private `repaint()` instead of `update()`: same paint, no `channel_message` lookups (stored ids trusted; a message deleted meanwhile closes in the edit queue, the next `update()` from 🔄 / boot / account change reposts). Every repaint goes through `EditQueue::queue_edit_urgent`, ahead of progress ticks. Test `dashboard::select_repaints_without_lookups_ahead_of_progress_ticks`; smoke S9.47. Wherever the handler lines below say "then `update()`" for a select or 🌐, read `repaint()`.
- `update()` holds the `post` lock (tokio `Mutex`) across lookup and post: concurrent first updates post one dashboard. Stored id: `Out::channel_message`; `is_dead` (403/404/50083) = post anew; `Ok` or any other error (warn) = `EditQueue::queue_edit` (latest wins) of embed + components, `DeleteButton::Never`, never a resend. No id: `Out::send` (embed + components, `Never`); landed = id stored; failed = warn, nothing stored, the next update posts again.
- Language (2026-10-26): every embed, field, select, placeholder, button and reply text is `t!(th:, en:)`; the Thai text is quoted below, the English arm sits beside it in `dashboard.rs` ([i18n](i18n.md)).
- Backend embed (message 2): kind `rich`, color `0x5865F2`, title `🤖 Backend`, description ``### {emoji} สถานะปัจจุบัน: `{display}`\nเธรดใหม่ที่เปิดในช่องนี้จะใช้ **{display}** อัตโนมัติ`` + the model line (below) (`display` = `thread_naming::label(backend)`). Test `the_backend_parts_post_as_a_second_message`.
- Panel embed (message 1): kind `rich`, color `0x5865F2`, title `🎮 Saengharness Control Panel — {host}`, description ``💬 **เริ่มต้นใช้งาน:** พิมพ์ข้อความหรือ path โฟลเดอร์ในช่องนี้เพื่อเปิดเธรดใหม่``, field `⚡ เมนูลัด` (not inline) `• **📖 วิธีใช้:** ดูคำสั่งและคู่มือ\n• **🔄 รีเฟรช:** ล้างข้อความในช่องนี้แล้ววาด dashboard ใหม่\n• **🌐 English:** สลับภาษาข้อความของบอท`, footer `Saengharness • คำสั่งแบบพิมพ์ยังคงใช้งานได้ตามปกติ (เช่น !claude, !ls, !help, !skill)`. When `set_craft` is wired: field `🧰 เครื่องมือ craft` / `🧰 Craft tools` (not inline) = `dashboard::craft_parts(craft::resolve(..)).1` (`Craft Anything`, `REA`, `ปิด (ไม่มี command)` / `off (no command)`), before the idle-restart field.
- `🔁 Idle restart ล่าสุด` field (owner 2026-10-24) after the `⚡ เมนูลัด` field, only when `Dashboard::set_last_restart(LastRestart)` wired: `idle_restart_value(last)` = `<t:{at}:f> (<t:{at}:R>)`, `-` before the first idle restart. Second line always: `*ทำ 1 ครั้งต่อช่วง idle; ครั้งต่อไปต้องมีงานใหม่ก่อน` (once per idle period). Boot wires it only when `idle_restart_min > 0`: reads `idle_restart::Ledger::last_restart` (row `idle:restart`, [idle-restart](idle-restart.md)) per paint; a second wire WARNs `dashboard: last restart already wired; ignored`; db unreadable WARNs `dashboard: idle restart field off`. Test `dashboard::idle_restart_field_shows_the_ledger_time_only_when_wired`; smoke S9.18.
- `📧 Claude Account ({n})` field (owner 2026-10-24, P4; n = `account_dirs().len()`, `account_ui::dashboard_title`) on the backend embed (message 2, owner 2026-10-26; was message 1 after `⚡ เมนูลัด`), only when `Dashboard::set_accounts(Arc<Accounts>, cached: PayloadHook)` wired: `account_ui::dashboard_line` ([claude-accounts](claude-accounts.md#dashboard-account-field-and-panel)); since 2026-11-16 one extra line per account at its real cap with the window and the reset's clock + date (`⛔ ติด cap 7 วัน · resets 02:59 (2026-11-22)`), the same note the 👤 panel row and the thread refusal use. 👤 click: ack, post `account_ui::panel_embed` + `panel_components` (`Always` ✖) to this channel; its clicks go to `router/clicks.rs` `account`, which repaints the dashboard after a change. Boot (`lifecycle.rs`, dashboard wiring): only when `Commands.usage` is set; `cached` = `oauth_token(dir)` then `UsageFetcher::last_known` (cache only). Corrected 2026-10-26: `dashboard_line` itself can fetch (`effective_dir` -> `choose_default` -> `main_is_fine` -> `windows` -> `fetch_opt`, TTL-cached); see the [hang incident](claude-accounts.md#incident-2026-10-26-whole-bot-hang-usage-lock-vs-tokio-driver).
  - Redraw on change (owner 2026-10-26): `embed()` keeps the drawn line (`accounts_shown`); `Dashboard::update_if_accounts_changed()` recomputes it and calls `update()` only when it differs (INFO `dashboard: account usage changed`). Boot spawns a 60 s loop of it next to `report::reset_loop` (`lifecycle.rs`; ponytail: poll, push from `record_turn` if it must be instant). Feeds: claude turns (`UsageFetcher::record_turn`, [claude-accounts](claude-accounts.md#usage-usagers)) and fetches. Test `dashboard::account_usage_change_redraws_only_when_the_line_changes`; smoke S9.34.
- Emoji per backend key: agy ✨, grok 🌌 (U+1F167 was rejected by Discord, 50035, on select options), codex 🌀, claude 🧠, anvil ⚒️ (was 🦬; owner 2026-11-06), any other 🤖.
- Rows (owner 2026-10-24, gate B; split 2026-10-26; 🧩 off message 2 2026-10-27), custom id `saengharness:main_dashboard:<action>`. Message 2 (`backend_components()`), top to bottom: `backend` select (`thread_naming::BACKENDS`, plain keys, emoji per key, `default` = `Panel::backend`, placeholder `🤖 Backend เธรดใหม่ (ปัจจุบัน: {display})`); claude / agy only: `model` select (`model_pick::model_options`; agy leads with `__default__` "ค่า default (config)", claude has none) and `effort` select when the model has a ladder (`model_pick::effort_options`, placeholder `⚡ Effort (ปัจจุบัน: {effort})`); harness only: the `provider` select, the harness `model` select and the harness `effort` select; selects only, ≤ 5 rows (harness with `efforts` = 4). Message 1 (`components()`): buttons only [`help` 📖, `refresh` 🔄, `restart` 🔁 Danger, `lang` 🌐 Secondary (label `dashboard::lang_label()`: `English` while th, `ภาษาไทย` while en; click = ack, `i18n::toggle`, `update()`, [i18n](i18n.md)), `craft` 🧰 Secondary when `Dashboard::set_craft` wired (boot: `[craft]` or `[rea] command` set; label `dashboard::craft_parts(resolved).0` = the provider a click switches to, `REA` / `Craft Anything`; click = ack, `craft::toggle`, `repaint()`, [craft](craft.md#dashboard-)), `daily_report` "รายงานประจำวัน" 📋 when `Dashboard::set_report` wired, disabled once used today ([health-report](health-report.md)), `my_computer` "My Computer" 🖥️ when `Dashboard::set_explorer(Arc<Explorer>)` wired (boot always wires it), `account` "Claude Accounts" 👤 when `Dashboard::set_accounts` wired, `pp:open` "Harness Profiles" ⚙️ when `Models::profiles` is wired, any backend ([profile panel](harness.md#profile-panel))], split into rows of 5 (Discord cap per row).
- Discord caps a message at 5 action rows. Incident 2026-10-27 (since `fac122a`): symptom = harness picked on the dashboard, no provider / model / effort selects; log `dashboard ... Error code 50035: Invalid Form Body` on each edit, message 2 stale. Root cause (confirmed, code + `%LOCALAPPDATA%/Saengharness/logs/saengharness.log`): harness + a provider with `efforts` = 5 selects (backend, provider, model, effort, 🧩) + the 👤/⚙️ button row = 6 rows; the edit queue drops the rejected payload. Fix (owner gate A): 👤 / ⚙️ moved to message 1 (`components()`); `backend_components()` = selects only. Lesson: the fake Discord does not enforce the row cap, most fixtures had no `efforts`; `harness_effort_pick_writes_the_profile_key_and_the_default_removes_it` now asserts ≤ 5 rows, live S9.17 posts the 5-select case. 🖥️ click: ack, `Explorer::open_card(dashboard channel, &Explorer::resume_path())`: one folder above the last browsed, `""` = drive list ([terminal](terminal.md#explorer)). Placeholders capped at 150 chars; an empty choice emoji goes out as none.
- claude / agy model line + selects: one resolver `Models::new_thread_pick(backend) -> (model, effort)` (claude: `get_claude_model(None)` = the effective account, plan-filtered, not the stored value; agy: store > env default, effort only on a ladder); embed `🧮 Model: **{model_pick::choice_label}**` (e.g. `Opus 5.5 · medium`), no model = `default ของ CLI (ไม่ส่ง --model)`. Shown only when `model_pick::has_model_choices`. Picks apply to new threads; pinned threads keep theirs ([claude](claude.md)). Defaults claude / opus / medium ([config](config.md)).
- Mode line (O.M7b): backend `anvil` (any profile) adds `🎼 New thread mode: **Orchestrator|Direct**`
  (th `🎼 โหมด thread ใหม่:`, label since 2026-12-07) after the model line, from
  `orchestrator::dashboard_line`: the default a NEW thread gets; a thread's own settings card pick
  ([thread-settings](designs/thread-settings.md)) is not shown here; wired by `Dashboard::set_orchestrator` at boot, unset = none
  ([orchestrator mode](orchestrator.md#mode)). claude / agy: no line.
- Anvil profile (M10.4c, backend `anvil` with `Models::profiles` wired; replaces the harness
  model line + select below): both renderers read `Models::harness_profile(None)`
  ([harness](harness.md#profiles)): embed `🧮 Model: **{Provider} · {Model}**` (`profiles::label`,
  display names from [Backend taxonomy](#backend-taxonomy)),
  error = `NO_MODEL` text.
- Harness 🏢 provider select (owner 2026-10-26: backend, then provider, then model, then
  effort) `saengharness:main_dashboard:provider` (`PROVIDER`), backend `anvil` with a readable
  profile file only, row after 🤖: one option per provider with ≥ 1 profile (taxonomy order,
  unknown providers after in file order, ≤ 25; `dashboard::provider_options`, which skips a
  provider named `agy` so an older `config.toml` still holding `[provider_agy]` cannot bring
  Gemini back — 2026-12-02), label = display
  name, value = provider name, `default` = resolved provider, placeholder
  `🏢 Provider (ปัจจุบัน: {Display})`. Pick (`pick_provider`) = `Profiles::set_provider(name)`
  (restores that provider's `last_profile`, [harness](harness.md#profiles)); INFO
  `dashboard: provider picked`; refusal WARN `dashboard: provider pick rejected` + reply = the
  error, no state change; then `update()`.
- Harness 🧮 model select `saengharness:main_dashboard:model`, placeholder
  `🧮 Model (ปัจจุบัน: {label})`: only the resolved provider's profiles (≤ 25, taxonomy model order — `opencode_go`: dearest price first, [opencode-go](opencode-go.md);
  `dashboard::profile_options`; label = model display name, description = profile name, value = name, `default` = resolved name); no `__default__` entry.
  Pick = `Profiles::set_default(name)` (writes `[anvil] default_profile` + `[provider_<p>]
  last_profile`), INFO `dashboard: default profile picked`, refusal
  `❌ เปลี่ยน model ไม่สำเร็จ: {error}`, then `update()`. Memory: backend = the backend store;
  model per provider = `last_profile`; effort per model = `[profile_<name>] effort` (new threads;
  a thread keeps its pinned effort, [harness](harness.md#profiles) Thread effort pin).
  Tests `harness_profile_embed_and_select_agree_and_the_pick_writes_the_file`,
  `each_provider_lists_its_own_models_and_efforts`,
  `a_provider_switch_restores_its_last_model_and_that_models_effort`; live S10.8. Unverified: a
  real client click.
- Harness ⚡ effort (2026-10-26, row after the 🧮 select, only when the resolved provider has
  `efforts`; deepseek / llamacpp / zai have none): select
  `saengharness:main_dashboard:effort`, placeholder `⚡ Effort (ปัจจุบัน: {Effort | -})` (display name), first option
  `__default__` "ค่า default (provider)" (`default` when the resolved profile has no `effort`), then
  the provider's `efforts` via `model_pick::ladder_options` (EFFORT_LABELS emoji/text, `default`
  = the profile's `effort`). Pick (`pick_effort` harness branch, before the claude/agy path) =
  `Profiles::set_effort(resolved name, level | None)`: `Set`/`Unset` of `[profile_<name>] effort`
  in one `write::apply`; an unknown level or profile is refused before any write. Reaches new
  threads only: an existing thread runs its `harness_effort.txt` pin (owner bug 2026-11-04). INFO
  `dashboard: profile effort picked`, refusal WARN `dashboard: profile effort rejected` + reply
  `❌ เปลี่ยน effort ไม่สำเร็จ: {error}`, then `update()`. Test
  `harness_effort_pick_writes_the_profile_key_and_the_default_removes_it` (red on the old
  dashboard: `left: None right: Some("xhigh")`); `profiles::set_effort_writes_and_unsets_the_profile_key_and_refuses_unknowns`;
  live S10.8. Unverified: a real client click.
- 🧩 Sub-agent screen: retired (owner 2026-11-28). Its ids `sub_provider` / `sub_model` / `sub_effort`, handlers, `Profiles::set_sub_agent*` / `sub_agent_resolved` / `snapshot_sub_agent` and the `[anvil] sub_agent_profile` / `sub_agent_effort` keys are gone ([config](config.md)); a backend 🧮 / 🏢 pick no longer writes a sub-agent key. A child with no `profile` runs the thread's profile (`SAENGHARNESS_AGENT_PARENT_PROFILE`).
- Harness without a profile file (`Models::profiles` `None`): only the backend select, no 🧮 line (M10.4e dropped the `harness_models` store; table dropped by a bot migration). Test `harness_without_a_profile_file_shows_only_the_backend_select`.
- `click`, action = the custom id after `saengharness:main_dashboard:`; ack = `Out::defer_update` (failure: debug):
  - `help`: ack, then the whole `help` as channel messages, in order, one per `out::embed_parts(HELP_TITLE, help)` part ([out](out.md#out-outrs)): embed `📖 วิธีใช้งาน Saengharness` + the part, `DeleteButton::Always`; a failed send stops the rest (warn `dashboard: help popup failed; rest skipped`). The Thai help (`assets/help.md`, 12417 bytes) = 3 popups.
  - `refresh` (owner 2026-11-20: `ล้างข้อมูลใน main channel แล้วส่ง dashboard ใหม่เหมือนตอน restart`, only the process keeps running): ack, `Dashboard::refresh` — `lifecycle::purge_channel` on this channel (the same `plan_purge` paging as the boot purge), then `Dashboard::forget_ids` (`DELETE FROM dashboard WHERE channel_id = ?`, `message_id` is `NOT NULL` so it cannot be blanked), then `update()`, which posts the panel and the backend message anew; INFO `dashboard: refresh purge` (`count` deleted). A failed delete stops the purge (WARN `purge: failed`) and the paint still runs; a failed id delete = ERROR `dashboard: ids not forgotten; the next update edits deleted messages` (the paint then finds the gone ids and reposts anyway). Public `refresh` is what live S11.199 drives (a smoke cannot click a button).
  - `backend`: ack; a key outside `dispatch::BACKENDS` = WARN `dashboard: backend pick rejected`; else `Panel::set_backend`: true = INFO `dashboard: backend picked` (`resolved` from `Panel::backend` after the write), false = WARN `dashboard: backend not stored` + `❌ เปลี่ยน backend ไม่สำเร็จ: `{key}`` (`Always`); then `update()`.
  - `effort`: ack, `Models::profile_set(backend, current model, Some(value), None)`, INFO `dashboard: effort picked` (model, effort from `new_thread_pick` after the write), rejected = WARN `dashboard: effort pick rejected` + `❌ เปลี่ยน effort ไม่สำเร็จ: {error}`; no claude/agy pick = WARN `dashboard: effort pick skipped`; then `update()`.
  - `model`: ack, `Models::profile_set(backend, value | None for __default__)`, INFO `dashboard: model picked` (picked, resolved, effort from the resolver after the write), then `update()`; rejected = WARN `dashboard: model pick rejected` + channel message `❌ เปลี่ยน model ไม่สำเร็จ: {error}` (`Always`).
  - `restart`: ack, then a channel message `🔁 **Restart บอท?** งาน backend ที่กำลังรันอยู่ทุกตัวจะถูก kill ทันที` + one Danger button "ยืนยัน Restart" 🔁 `saengharness:main_dashboard:restart_confirm:<unix s>`, `Always`.
  - `restart_confirm:<s>`: fresh (`now − s ≤ 60`, `CONFIRM_SECS`) = `EditQueue::respond_edit` to `🔁 กำลัง restart บอท…`, components removed, then `Panel::restart` (answer first: the restart kills this process); stale or unparsable = `respond_edit` with the clicked buttons disabled (`cards::disable_buttons`), no restart.
  - anything else: warn + ack.
- Router side: `Router::with_dashboard(Arc<Dashboard>)`; kind `main_dashboard` with none set = warn + silent ack. Ownership and owner checks run first ([router](router.md)): a stranger's click gets the silent ack.
- Logs: [Log lines](#log-lines).

## Backend taxonomy
- `crates/bot/src/backend_taxonomy.rs` (Anvil spec step 3, owner 2026-11-05; [spec §1](done-log-2026-11.md#spec--anvil-backend-one-taxonomy-one-set-of-display-names)): the one
  table of names and order. Array order = display order, no `sort()` by name anywhere.
  - `BACKENDS`: anvil `Anvil`, claude `Claude`, agy `Gemini`, grok `Grok`, codex `ChatGPT` (`dispatch::BACKENDS` = its keys; [grok-cli](grok-cli.md), [codex-cli](codex-cli.md)). The Anvil providers `grok` / `chatgpt` keep their labels `Grok (Subscription)` / `ChatGPT (Subscription)`. Backend `codex` draws 5h / 7d bars from the CLI's `account/rateLimits/read` after each turn (`Backends::codex_limits`).
    Gemini was retired 2026-12-02 and is back since 2026-12-05 over ACP; its model select lists
    the CLI's discovered models (else `agy::profile::MODELS`, [agy](agy.md#models-agyprofilers-dbstore)).
  - `ANVIL_PROVIDERS`: cc `Claude (Subscription)`, claude_api `Claude (API Key)`, deepseek
    `DeepSeek`, zai `Z.ai`, opencode_go `OpenCode Go (Subscription)`, grok `Grok (Subscription)`, chatgpt `ChatGPT (Subscription)`, llamacpp
    `llama.cpp`; each with its models (wire id -> display): cc and claude_api Fable 5.2, Opus 5.5,
    Sonnet 5.5, Haiku 5.5; deepseek `deepseek-v4-pro` DeepSeek-V4-Pro-0813, `deepseek-flash` /
    `deepseek-v4-flash` (legacy id, boot migrates it: [config](config.md#deepseek-flash-id))
    DeepSeek-V4.1-Flash-1017; zai GLM-5.3, GLM-5.3-FlashX, GLM-5.3-Flash; opencode_go
    `deepseek-v4.1-flash` DeepSeek V4.1 Flash ([opencode-go](opencode-go.md)); grok
    `grok-4.7-build-fast` Grok 4.7 Fast, `grok-4.7` Grok 4.7, `grok-4.6` Grok 4.6, `grok-4.5` Grok
    4.5 ([grok](grok.md)); chatgpt the 10 GPT models `gpt-6.2-sol` GPT-6.2-Sol .. `gpt-5.6-luna`
    GPT-5.6-Luna ([chatgpt](chatgpt.md#models-and-efforts)); llamacpp none (its `model` shows verbatim).
    The `agy` (`Gemini`) provider and its four models left the table with the retirement
    (2026-12-02, [agy-api](agy-api.md)).
  - `EFFORTS`: low Low, medium Medium, high High, xhigh **Extra**, max Max, ultra Ultra (ChatGPT only) (display only; one
    label for every provider, Grok's "Extra High" included: [grok](grok.md#models-and-efforts)).
  - Fns: `backend_label`, `provider_label`, `model_label` (case-insensitive id; unknown = itself),
    `effort_label` (unknown = capitalized),
    `provider_name(&Provider)` / `model_name(&Provider, &Profile)` / `resolved_label(...)` (owner
    2026-11-11: the same two names with the section's own `name` key first, then this table, then
    the key / wire id — every renderer reads these, so a `[provider_*]`/`[profile_*]` added to
    `config.toml` shows its own name after a restart with no code change),
    `provider_rank` / `model_rank` (unknown after every known one).
  - `option_label(key)` (owner 2026-11-06): the label of a backend **select** option =
    `backend_label` + ` (Recommend)` for anvil. Read by the dashboard 🤖 select, the limit card
    (`claude/limit_live.rs`) and prompt-eval (`prompt_eval_ui.rs`).
    Thread names, status lines and job cards keep the bare `Anvil`.
  - `recommend(key)` = ` (Recommend)` for anvil else empty; `keys_line()` =
    `anvil (Recommend) / claude` (retired-backend notes: `retired::left`, the
    `Backends::run` refusal); `!backend` usage appends it after `` `!backend anvil` `` (owner 2026-11-06).
- Readers: `thread_naming::BACKENDS` (re-export), `profiles::label` (badge, embed, `!model`,
  thread-name model box), `jobs::summary` model line (`🤖 Anvil ▸ Claude ▸ Opus 5.5 ▸ 🎚️ Extra`),
  `model_pick::ladder_options` (⚡ option label, every backend), the dashboard 🏢 / 🧮 / ⚡ selects,
  the owner's models card (`models_card`).
  Config stays the source of ids; stored values (`anvil:<profile>`, efforts)
  are unchanged.
- Tests: `backend_taxonomy::*`;
  `dashboard::selects_embed_and_summary_render_the_taxonomy_names_in_its_order` (stored
  `cc_fable` + `xhigh`: select labels/defaults, embed and summary agree). Live S11.136
  (`smoke_backend_taxonomy`, Discord half passed 2026-11-06).

## Thread naming (`thread_naming.rs`)
- `BACKENDS` (key, label; re-export of [Backend taxonomy](#backend-taxonomy)): anvil `Anvil`, claude `Claude`; `ALIASES` read the old keys `harness` / `gemini` (never written) and `RETIRED_KEYS` keeps a stored `agy` resolving with its `Gemini` label (2026-12-02). `label(key)`: an unknown key shows as itself. `backend_from_label(text)`: trimmed, lowercased, cut at ` (` (context suffix like ` (80K)`), a key or a label, else `None`.
- `format_thread_name(backend, title, session: Option<&str>, model: Option<&str>)` = `[{title}][{Label}]` + at most one third box: `[model]` (brackets swapped) for `MODEL_BOX` (harness) when the model is non-empty, else `[session]` (trimmed, non-empty, not `-`) for every backend but gemini (`NO_SESSION`). Title: whitespace collapsed, empty = `session`, `[` `]` swapped for `(` `)`. Cap `MAX_LEN` 100 UTF-16 units: room = 100 − suffix − 2, min 1; a longer title = its first room − 1 units + `…`; the boxes after it are never cut.
- `parse_thread_name(name) -> Parsed{backend, session, title}` over the leading `[..]` boxes: a label in box 2 = new shape (title box 1, session box 3); else a label in box 1 = legacy `[Backend][sid] title` (session box 2, title = text after the boxes); else `backend: None` (the caller binds `DEFAULT_BACKEND`), title = the trimmed name. Session trimmed; `None` when empty, `-`, or for a MODEL_BOX backend (that box is the model).
- `repo_leaf(repo)` = the folder name of a repo path, `None` when it has none.
- `sync(name, &After{backend, model, stored_session, invalidated, repo}) -> Synced{rename, pin}`: title = `repo_leaf(after.repo)` when a repo is pending, else the parsed title (empty = `session`). The name's id wins when the name's backend is `after.backend` and the channel is not `invalidated` (the caller takes that mark, one-shot): `pin` = that id when `stored_session` is non-empty and differs (store it over the reported one: fork or post-compaction session). Otherwise `stored_session` goes in the name. The label follows the binding even without an id. `rename` = the new name when it differs.
- `sync_thread_name(&Out, thread, name, &After) -> Option<String>` (the pin): threads only, never the main channel; rename via `Out::update_channel_name` (redacted); a failed rename = debug, swallowed.
- Logs: see `## Log lines`.

## Attachments (`attachments.rs` + `attachments/markdown.rs`)
- Types: `Attachment{filename, size, content_type, url}` (`From<&twilight_model::channel::Attachment>`); `Forwarded{content, attachments}` (`From<&MessageSnapshot>`); `Download::fetch(&Attachment) -> Fetch` (`Result<Vec<u8>, String>`); `Http(reqwest::Client)`: GET + `error_for_status`, no timeout of its own. Constants: `BINARY_MAX` 25_000_000 bytes, `INLINE_MAX` 4000 chars, `INLINE_TOTAL` 12_000 chars, `SUBDIR` `_attachments`, `STALE` 7 days.
- Message side: `forwarded(&Message)` = its `message_snapshots`; `combined(own, forwarded)` = own uploads, then each forward's; `forwarded_text` = `## Forwarded message\n{content}` per forward with text, joined by a blank line; `title_fallback(caption, own, forwarded)` = caption, else `own[0]` filename, else per forward its trimmed text or first filename, else `agy session`; `prompt(caption, forwarded_text, attachment_text)` = the non-empty parts joined by a blank line, trimmed.
- `read_instruction(path)` = ``Read that entire file at the absolute path `{path}` with your file-reading tool to process the request. It is an uploaded attachment, not source code - do not edit or commit it.`` (names no tool).
- `read_attachments(&[Attachment], session: Option<&Path>, &dyn Download)`: on a blocking thread `<session>/_attachments` is created and swept (files modified over 7 days ago deleted), also with zero uploads; no session or a failed create = no dir. Budget 12_000 chars; one block per upload, joined by a blank line:
  - size > 25_000_000 (checked before downloading): `## Attachment: {name}\n(skipped — {size} bytes exceeds the 25000000-byte ceiling)`.
  - download error: `## Attachment: {name}\n(failed to read file: {error})`.
  - binary (`BINARY_EXTS` or `image/*`), or not text-typed (`TEXT_EXTS` or `text/*`) and not valid UTF-8: `save_binary`.
  - else text (lossy decode), saved as UTF-8 bytes through `write_unique`, chars counted: no saved path = the first 4000 + `\n[truncated: {n} more characters could not be saved to disk]` when cut, budget − shown; ≤ 4000 and ≤ budget = ``## Attachment: {name} (saved to `{path}`)\n{text}``, budget − size; else ``## Attachment: {name} (saved the full {size}-character text to `{path}`)\nThis attachment's text {reason} and has been saved to file `{path}`. {read_instruction}``, reason `is large ({size} characters)` (over 4000) or `would exceed this message's 12000-character inline budget`.
- `save_binary`: `compress`, `write_unique` (failure = `## Attachment: {name}\n(failed to save file — could not pass it to the model)`), then for `CONVERTIBLE_EXTS` a converted copy at `{path}.md`: ``## Attachment: {name}\nConverted to markdown and saved to `{md}` (absolute path). {read_instruction(md)} (cheaper in tokens than the original file; the original is kept at `{path}` in case the markdown conversion dropped some images/tables)``; no conversion or a failed `.md` write = ``## Attachment: {name}\nSaved to `{path}` (absolute path). {read_instruction(path)} (supports images/PDF/Excel/Word etc.)`` + `\n({note})` when shrunk.
- Extensions: `TEXT_EXTS` .txt .md .log .csv .json .yaml .yml .py .js .ts; `BINARY_EXTS` .pdf .xls .xlsx .xlsm .doc .docx .ppt .pptx .png .jpg .jpeg .gif .webp .bmp .tiff .svg .zip; `CONVERTIBLE_EXTS` .pdf .xls .xlsx .xlsm .doc .docx .ppt .pptx; `IMAGE_EXTS` .png .jpg .jpeg .webp .bmp .tiff.
- `compress`: `IMAGE_EXTS` of ≥ 1_000_000 bytes only; format from content; over 1920x1080 resized (Lanczos3, aspect kept); JPEG quality 80, PNG `CompressionType::Best` + adaptive filter, WebP lossless, other formats rewritten as they are; kept only when strictly smaller; note `Reduced image from {a} to {b} bytes (quality 80, resized to max 1920x1080)` (`1,234,567` style).
- `write_unique`: `safe_name`, then `create_new` on `{name}`, `{stem}-2{ext}`, `{stem}-3{ext}`, … (`splitext` style: `a.tar.gz` gives `a.tar-2.gz`, `.env` gives `.env-2`) up to `COLLISIONS_MAX` 10_000; a failed write removes the partial file; returns the absolute path.
- `safe_name`: last segment after `\` or `/`; a drive prefix `X:` dropped; trimmed; trailing dots and spaces dropped; control chars and `<>:"|?*` become `_`; empty = `attachment.bin`; a leading dot stays.
- `markdown::convert(data, filename)`, by extension, result trimmed; `None` = saved raw; panics caught in `attachments.rs`:
  - .pdf: `pdf_extract::extract_text_from_mem`.
  - .xls .xlsx .xlsm: calamine; per sheet `## {sheet}` + table, first row the header; cells: empty `""`, bool `True`/`False`, dates `YYYY-MM-DD HH:MM:SS`.
  - .docx: `word/document.xml` body: paragraphs (style `Heading1`..`Heading6` = `#`..`######`; `w:tab` tab; `w:br` / `w:cr` newline; empty skipped) and tables (cell paragraphs joined by a space), blank-line separated.
  - .pptx: slides in `sldIdLst` order, each `<!-- Slide number: N -->`; shapes by (top, left), stable, missing offset first; the title placeholder (`ph` without `idx` or `idx="0"`) as `# `; tables; groups recursed; notes slide = `### Notes:` + its first body placeholder; `a:br` newline.
  - .doc .ppt: no converter.
  - Table: `| a | b |`, separator `| --- | --- |`, `|` escaped, line breaks flattened, width = longest row.
  - Hostile files: a zip part capped at 50 MB (`PART_MAX`), XML nesting at 256 (`DEPTH_MAX`).
- Logs: [Log lines](#log-lines).

## Tests
- Run: `cargo test -p bot --no-fail-fast --test all -- thread_naming:: dashboard:: attachments:: edit_queue_ordering::` (83), or all with `cargo xtask test` ([test](dev-scripts.md#test)). All pass; clippy `-D warnings` and `fmt --check` clean.
- Fake additions (`tests/fake/mod.rs`, shared with [out](out.md#tests)): `renames` records landed renames; `rename_fail = Some(error)` fails every rename; `missing` = message ids `channel_message` answers 404 for; `lookups` counts `channel_message` calls. Attachment tests use a canned `Download` and temp dirs; twilight structs come from JSON.
- `thread_naming.rs` (22): `ordinary_turn_pins_back_to_name_id`, `invalidated_channel_renames_to_new_id`, `switch_to_backend_without_session_id_renames_label`, `switch_to_harness_variant_renames_label`, `switch_to_backend_with_session_id_keeps_box`, `same_backend_without_session_id_never_edits`, `format_puts_repo_first_without_spaces`, `long_repo_is_shortened_session_id_kept`, `brackets_in_repo_cannot_break_the_parse`, `parse_new_and_legacy_names`, `sync_swaps_prompt_title_for_repo_folder`, `harness_model_box_follows_the_job_model`, `model_box_is_not_a_session_id`, `model_box_only_for_harness_variants`, `sync_migrates_legacy_name`; also `llama_context_suffix_still_parses`, `unknown_label_keeps_the_raw_name`, `cap_counts_utf16_units`, `sync_renames_through_out`, `pin_back_needs_no_rename`, `failed_rename_is_swallowed`, `rename_is_redacted`.
- `dashboard.rs` (17): `refresh_collapses_into_one_latest_edit`, `concurrent_first_posts_send_one_dashboard`, `rows_hold_at_most_five_components`; `restart_asks_then_confirm_restarts`, `non_owner_dashboard_click_is_only_acked`; `first_update_posts_then_edits_in_place`; also `deleted_dashboard_is_posted_again`, `transient_lookup_error_edits_without_resend`, `restart_reuses_stored_dashboard`, `failed_post_stores_nothing`, `embed_names_host_and_backend`, `unknown_backend_shows_its_key`, `help_click_posts_the_whole_usage_split_into_closable_popups`, `refresh_click_clears_the_channel_and_posts_the_dashboard_again` (2026-11-20; live S11.199 `tests/smoke_dashboard_picks.rs`), `expired_confirm_disables_without_restart`, `unknown_dashboard_action_is_acked`, `router_without_dashboard_acks_dashboard_clicks`. Language: `lang_click_switches_later_renders_and_persists` (2026-10-26; live S9.35 `tests/smoke_ui_lang.rs`). Craft provider: `craft_click_flips_the_provider_and_both_renderers_agree`, `the_dashboard_has_no_craft_button_when_neither_command_is_set` (2026-11-03; live S11.117 `tests/smoke_craft.rs`).
- Harness: `harness_without_a_profile_file_shows_only_the_backend_select` (M10.4e; the profile branch: S10.8); `backends_without_model_choices_show_only_the_backend_select`. Claude / agy (3, 2026-10-24; red by mutation: claude via `stored_model` showed `🧮 Model: **fable · medium**`, agy without the env fallback lost its line): `claude_embed_and_selects_agree_on_the_plan_resolved_model` (stored fable, plan pro: embed `Opus 5.5 · medium`, defaults `[claude, opus, medium]`), `agy_embed_and_selects_agree_on_the_env_default` (nothing stored), `backend_and_effort_selects_write_their_stores_and_repaint`. Account (2, 2026-10-24; red by mutation: field `a@x@y.com`, 👤 arm removed = no ✅ panel): `account_field_and_panel_agree_on_the_guard_resolved_account` (stored main, resolved spare: field `` `sun...per@y.com - c2` · 5h ?% · weekly 20% · 2 profiles``, panel ✅ `2. sunveloper@y.com - c2`), `no_accounts_wired_no_field_no_button`; live S9.18 `tests/smoke_dashboard_account.rs`. My Computer (1, 2026-10-24): `my_computer_button_posts_the_ls_card` (button only when wired, rows ≤ 5, click posts the V2 explorer card in the dashboard channel); live S9.23 `tests/smoke_thread_owner.rs` (🖥️ read back, `open_card` card read back; unverified: a real client click). Live S9.17 `tests/smoke_dashboard_picks.rs` `the_dashboard_shows_and_follows_the_claude_and_agy_picks`. Unverified: a real client click on the select.
- Boot wiring, in [lifecycle](lifecycle.md#tests) (3): `ready_posts_the_dashboard_after_the_start_purge`, `the_dashboard_restart_hands_over_without_a_marker`, `the_dashboard_and_a_new_thread_show_the_resolved_backend` (the embed and a new thread's name agree on `BootSettings::backend`).
- `attachments.rs` (36): `unknown_extension_is_kept_not_dropped`, `common_source_extensions_outside_the_list_still_arrive`, `unknown_extension_that_is_not_utf8_is_saved_as_binary`, `a_large_text_file_is_saved_and_referenced_not_skipped`, `beyond_the_hard_ceiling_says_so_explicitly`, `a_failed_download_is_reported_per_file`, `two_uploads_with_the_same_name_do_not_overwrite`, `collisions_across_two_messages_also_get_distinct_files`, `unique_path_keeps_the_extension_on_the_end`, `a_small_file_is_inlined_whole`, `a_file_over_the_per_file_ceiling_is_referenced_by_path`, `the_message_wide_budget_stops_runaway_inlining`, `a_budget_rejected_file_is_still_reachable_on_disk`, `an_unsaveable_file_is_inlined_and_the_loss_is_stated`, `stale_uploads_are_swept`, `uploads_land_in_their_own_subfolder_not_the_session_root`, `no_session_dir_still_delivers_the_text`, `the_read_instruction_names_no_specific_tool`, `the_caption_leads_and_file_content_follows`; also `a_file_that_exactly_fills_the_budget_is_inlined`, `a_ceiling_sized_file_past_the_budget_names_the_budget`, `an_unsaveable_binary_says_it_was_not_passed_on`, `hostile_names_stay_inside_the_upload_folder`, `characters_windows_cannot_store_are_replaced`, `a_dotfile_collision_numbers_the_whole_name`, `content_type_decides_when_the_extension_does_not`, `a_docx_is_converted_to_markdown_beside_the_original`, `a_pptx_is_converted_slide_by_slide_in_reading_order`, `an_xlsx_is_converted_sheet_by_sheet`, `a_pdf_is_converted_to_its_text`, `office_files_that_cannot_convert_are_saved_raw`, `a_big_image_is_shrunk_to_the_size_cap`, `images_that_cannot_shrink_are_saved_untouched`, `forwarded_messages_add_their_text_and_files`, `the_thread_title_falls_back_through_caption_files_and_forwards`, `discord_attachments_and_forwards_convert`.
- `edit_queue_ordering.rs`: `closable_close_drops_pending_edit` (5 are [out](out.md#tests)'s, one is the [router](router.md#tests)'s).
- Later: selects, backend switch and kanban link (M3), tray icon (M8 tray), respawn before the tray stop ([lifecycle](lifecycle.md#tests) `a_restart_spawns_the_successor_before_releasing_the_lock`), agy dropdowns (M3), usage dashboard (M8).
- Red first: the thread_naming and attachments tests came before their modules (unresolved imports E0432/E0425); the dashboard tests before `dashboard.rs` (E0432 `bot::dashboard::{Dashboard, KIND, Panel}`, E0599 no `with_dashboard`). Seen red by mutation, then restored (catching tests named where recorded): thread naming 10/10 — `invalidated` ignored, no pin-back, title cut one unit too long, chars instead of UTF-16 units, session box untrimmed, no bracket swap, model box parsed as a session id, legacy shape dropped, repo leaf ignored, rename unredacted (`rename_is_redacted`); dashboard 15/15 — no post lock, resend on a transient error instead of a dead one, id not stored, `Always` instead of `Never` (`rows_hold_at_most_five_components`, `first_update_posts_then_edits_in_place`), `flush_edit` instead of `queue_edit`, confirm never expires, restart hook never called, restart without asking, `HELP_MAX` 4096, backend resolver ignored, host dropped from the title, router arm renamed, wrong harness emoji, restart before the answer (`restart_asks_then_confirm_restarts`), ✖ delete without `cancel_pending` (`closable_close_drops_pending_edit`); attachments 46/46 — budget not charged, `<` for `≤` at the budget and the per-file cap, `≥` for `>` at the large reason and the 25 MB ceiling, UTF-8 sniff off, collision suffix off by one, sweep cutoff flipped, download before the size check, truncation note always, no 1 MB floor, equal-size image kept as shrunk, non-convertible types converted, `.markdown` suffix, empty forwards kept, own upload before the caption in the title, forward text untrimmed, prompt order reversed, digit drive prefix, `text/` and `image/` checks broken, trailing dots kept, reserved chars kept, dotfile split at its leading dot, thousands separator every 4 digits (twice: `%` and `.is_multiple_of`), resize only when both sides exceed, forwarded uploads dropped from `combined`; markdown: heading style, pipe escape, shapes reversed and unsorted, `# ` on the wrong shape, title placeholder `idx="1"`, any placeholder as title, notes relationship kind, notes placeholder type, bool text, docx tab, docx br, pptx br, entity resolution, `..` in relationship targets, slide notes lookup, table separator, sheet heading, `.pdf` extension. 📖 split (2026-10-21): `help_click_posts_the_whole_usage_split_into_closable_popups` red first (`left: 4000, right: 9999`: the help cut at `HELP_MAX`); first popup only seen red.
- Untested: `Http` (no network in tests); the `spawn_blocking` failure path; partial-write cleanup; `PART_MAX` / `DEPTH_MAX`; the `candidate.is_dir()` skip; `COLLISIONS_MAX`; caught converter/decoder panics; sweep errors; log lines (no log capture); Twilight `update_channel` / `message` against real Discord; the rendered embed, popups, restart prompt and renames (live L2.1, L2.7).

## Notes
- Dashboard id in SQLite (sec2 8), plus the idle-restart marker.
- A stored dashboard is posted again only when Discord says it is gone (`is_dead`: 403/404/50083); any other lookup error edits it.
- 📖 and 🔁 answer with channel messages carrying ✖.
- 📖 sends the whole help in as many popups as twilight-validate needs (Thai help: 3; [out](out.md#known-failures)).
- The 60 s confirm window is the unix second in the custom id (survives a restart); a late click disables the buttons. Answer-then-restart.
- A stranger gets the router's silent ack, no ⛔ reply.
- "Saengharness" in the help title and footer.
- Selects backend / model / effort (claude, agy, harness) then one button row; the 🔘 line and kanban link not implemented. One model/effort select pair for the current backend.
- `Panel` injects host, help, backend and restart; boot's host = `common::error_webhook::host_name()` (env `COMPUTERNAME`, else `HOSTNAME`, else `?`).
- With `CLEAR_MAIN_CHANNEL_ON_START` off, a start without the restart marker edits the stored dashboard in place.
- Thread name cap in UTF-16 units (Discord).
- Old harness labels do not parse: such a thread reads `backend: None`, so the caller binds `DEFAULT_BACKEND`.
- Text uploads saved byte-exact UTF-8; `create_new` per candidate; control chars and `<>:"|?*` become `_`.
- In-process converters replace `markitdown`; WebP shrunk lossless, PNG `Best` + adaptive filter.
- Converter and image-decoder panics caught: the file goes on raw / unshrunk.
- Upload dir created and swept even for a message without uploads.
- Not supported: env overrides for attachment binary max bytes, image compress min bytes / quality / max width / max height; the dead `ATTACHMENT_MAX_BYTES`.

## Deviations from the design (unresolved)
- Title `🎮 Saengharness Control Panel — {host}`: the design writes it without 🎮.
- No select yet: the design's "classic Embed + select" waits for the M3 default-backend resolver (`Panel::backend`).
- `format_thread_name` shortens the title box so the whole name fits 100 (`thread_naming.rs`); [Threads](architecture.md#threads) says "cut at 97".
- Upload dir `<session>/_attachments`; `Paths.attachments_dir` (`crates/common/src/paths.rs:57`, [config](config.md)) stays unused.
- Fallback thread title `agy session`.
- xls/xlsm converted too (design: pdf/xlsx/docx/pptx); doc/ppt saved raw.
- Tests use hand-built expectations, not MarkItDown output.
- Converter fidelity vs MarkItDown: empty cells `""` (pandas NaN), no docx bold/italic/lists, `a:br` newline (python-pptx `\v`), pictures and charts skipped, placeholder positions not inherited from the layout, an empty conversion still counts as converted.
- A caught converter panic still logs ERROR `Unhandled exception in thread {thread}` through the panic hook ([logging](logging.md)), so it reaches the error webhook (inferred).
- `Http` has no timeout; the dispatch wiring must build its `reqwest::Client` with one.

## Open
- Wiring left (M3): `update()` after every change the embed shows (backend switch, selects); the start purge keeps deleting the stored dashboard (see Callers); the `Job` consumer calls `combined` / `forwarded_text` / `read_attachments` / `prompt` with `Http` (client with a timeout), `parse_thread_name` on each message, `sync_thread_name` after each turn, threads only.
- `{path}.md` is written with `fs::write`, not `write_unique`: an earlier upload literally named `<file>.md` in the same folder is overwritten.
- M2.7: live L2.1 (embed, 📖, 🔄; first run 📖 failed, now 3 popups: [out](out.md#known-failures)) and L2.7 (🔁 then confirm; first run opened a Windows Terminal window, fixed in [lifecycle](lifecycle.md#known-failures)): re-run both.
- M3: the default-backend select + the AGENTS.md "two renderers agree" test (select `default=` vs embed text when stored ≠ resolved).

## Known failures
None yet.

## Gotchas
- twilight's `Attachment` has a bool field named after the banned ephemeral flag: never write the word in `src/`; tests build twilight structs from JSON, never as struct literals.
- The panic hook logs ERROR `Unhandled exception in thread {thread}` even for panics `catch_unwind` catches.
- quick-xml 0.42: `Attribute::normalized_value(XmlVersion::Implicit1_0)` (`unescape_value` deprecated), `BytesRef::resolve_char_ref`, `quick_xml::escape::resolve_predefined_entity`. calamine 0.37: `open_workbook_auto_from_rs(Cursor)`, call `calamine::Reader` by full path; an xlsx fixture needs `_rels/.rels` + `xl/_rels/workbook.xml.rels`. pdf-extract 0.12 may panic.
- image 0.25 `resize` keeps the aspect ratio (1921x200 gives 1920x200); `JpegEncoder` takes L8/Rgb8 only.
- A fixture in exact reverse order lets `reverse()` pass for a sort: keep inputs neither sorted nor reversed (pptx `SLIDE2_XML`).
- The dashboard post lock spans lookup and post; without it concurrent first updates double-post.
- Restart runs after `respond_edit` returns: the answer must land before the process dies.
- MODEL_BOX names (`[title][Anvil][model]`; an old `[Harness]` name parses as `anvil`) hold the model, never a session id; parsing them yields no session.
- Ceilings (`ponytail:`): dashboard SQLite on the async thread (one row per refresh; `spawn_blocking` if busy); `write_unique` probes one name per open, O(collisions); zip parts capped at 50 MB (`markdown.rs:13`).
- Run with `--no-fail-fast`: without it cargo stops at the first failing test target.
- Maintenance: change `crates/bot/src/{dashboard,thread_naming,attachments}.rs`, `crates/bot/src/attachments/markdown.rs`, `crates/bot/tests/{dashboard,thread_naming,attachments}.rs`, `edit_queue_ordering.rs` :132, `crates/bot/tests/fake/mod.rs`, the lifecycle dashboard tests and this page in the same commit (symbols, texts, constants, log strings, test names and counts); recheck both Deviations lists when M3 wires these; every fixed failure gets a Known failures entry.

## Log lines
`sync_thread_name` (`crates/bot/src/thread_naming.rs`); fields `channel` (thread id), `backend`, `reason`.
- INFO `thread-name: pin back`: backend reported another session; `reported`, `session` = id kept from the name.
- INFO `thread-name: unchanged`: name already matches.
- INFO `thread-name: renamed`: `name`, `reason` = invalidated / repo leaf / binding follow.
- WARN `thread-name: rename failed`: `error`, `reason`.

`crates/bot/src/dashboard.rs`; fields `channel`, `message_id`, `status`, `error`.
- INFO `dashboard: update` (`channel`); INFO `dashboard: repaint queued` (`message_id`); INFO `dashboard: message gone; reposting`; INFO `dashboard: posted`; WARN `dashboard: post failed`; WARN `dashboard: lookup failed; editing anyway`.
- ERROR `dashboard: id lookup failed; posting a new one`, `dashboard: id not stored; the next update posts again`.
- INFO `dashboard: click` (`custom_id`, `action`); WARN `dashboard: click acked only` (unknown action); WARN `dashboard: click ack failed`.
- INFO `dashboard: help popup` (`count` parts); WARN `dashboard: help popup failed; rest skipped`; WARN `dashboard: restart prompt failed`.
- INFO `dashboard: restart click`: `outcome` = confirmed | expired (`reason` = older than 60s).
- INFO `dashboard: backend picked` (`picked`, `resolved`); WARN `dashboard: backend pick rejected` / `dashboard: backend not stored`; INFO `dashboard: effort picked` (`backend`, `picked`, `model`, `effort`); WARN `dashboard: effort pick rejected` / `dashboard: effort pick skipped`; WARN `dashboard: error reply failed`.
- INFO `dashboard: model picked` (`backend`, `picked`, `resolved`, `effort`); INFO `dashboard: account panel posted` (`account`); WARN `dashboard: account panel failed` (`error`, `status`) / `dashboard: account panel skipped` (reason `accounts not wired`) / `dashboard: accounts already wired; ignored`; WARN `dashboard: model pick rejected` (`error`); WARN `dashboard: model pick skipped` (no resolver); WARN `dashboard: model error reply failed`.

`crates/bot/src/attachments.rs` + `attachments/markdown.rs`; fields `name` (upload filename), `path`, `len`, `error`.
- INFO `attachments: read` (`count`, `saved` = upload dir ready).
- WARN `attachments: skipped` (over size ceiling, `len`); WARN `attachments: download failed`; WARN `attachments: binary not saved` (`reason` = write failed | no session dir).
- WARN `attachments: dir not created; inlining`; WARN `attachments: sweep skipped`; DEBUG `attachments: stale file not swept`.
- WARN `attachments: save failed` (`reason` = no free name, or `error`); WARN `attachments: partial file left`.
- WARN `attachments: markdown skipped` (converter panicked); WARN `attachments: markdown not saved; passing original`; WARN `attachments: pdf conversion failed` / `spreadsheet conversion failed` / `sheet skipped` (`sheet`) / `office file not a zip`.
- WARN `attachments: image compression skipped` (`error` or `reason` = decoder panicked).
- ERROR `attachments: file work failed` (blocking task died).
