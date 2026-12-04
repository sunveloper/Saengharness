# Health checks + daily report

`bot::capabilities` (capability registry + health checks) and `bot::report` (daily report).
Wired in `crates/bot/src/lifecycle.rs` (`Bot::wire_health_report` at boot,
`Bot::start_health_report` on the first READY). Both need `DISCORD_CHANNEL_ID`; without it neither
runs.

## Capability registry
- `capabilities::CAPABILITIES`: id, `shipped`/`experimental`, module path, doc path (both
  repo-relative; `tests/capabilities.rs::registry_is_well_formed` asserts the files exist).
- A new feature adds its row in the same change. M6.13 added
  gate, preference, self_repair (experimental), verify_gate, sloppy_guard. `goal` added
  at the M6.4 merge; held_notice, tree_watch, rule_check were added later.

## Health checks
- `CHECK_IDS` = `token`, `owner` (Warn severity), `writable` (data dir + sessions dir: create,
  write a probe file, delete it), `disk` (`common::paths::free_bytes`, `GetDiskFreeSpaceExW`;
  fails under `MIN_FREE_BYTES` = 1 GiB, detail `"{mb} MB free (need ≥ 1024 MB)"`),
  `default_backend` (claude/gemini CLI found via `backends::program_inputs`; harness backends
  always pass).
- No `bundled_binaries` check (exe ships its own tools). `check_skills`
  exists but is not in `CHECK_IDS` until skills land (M7).
- `run_checks`: a check returning `Err` or panicking becomes a failed result
  (`check raised: …` / `check panicked: …`); the list never aborts.
- `health_loop` (spawned on first READY): boot run posts `🩺 health check ตอนเปิดบอท — มีปัญหา:`
  only when something fails; then every `HEALTH_INTERVAL` (6 h) posts
  `🩺 health check — สถานะเปลี่ยน:` only for ids whose ok-state flipped (`✅ … กลับมาปกติ` on
  heal). State lives in memory: a restart re-reports boot failures.
- Messages are normal channel messages, split by `out::chunk_text`, never ephemeral.

## Daily report
- Dashboard 📋 `รายงานประจำวัน` button (custom id `daily_report`, last row), shown only when the
  report is wired, disabled once used today. Click: `Daily::press`.
- `press`: `Used` while another press runs or once posted since the last 06:00 local
  (`RESET_HOUR`); else `run_once`: window = last report (SQLite `report_state.last_report_at`)
  else the last 24 h; `collect` reads `registry_turns` (memory crate) grouped by repo, plus
  goal acceptance (M6.3 wires), open gates (M6.1 wires), failed health checks.
- Outcomes: `Posted` (sent + remembered, dashboard re-rendered), `Empty` (no turns, nothing sent,
  press stays free), `Failed` (build or send error; notice `⚠️ สร้าง report ประจำวันไม่สำเร็จ: …`;
  press stays free). Reply to the clicker in the channel (✖ delete button).
- Report body ≤ `MESSAGE_MAX_CHARS` 1900: sections shrink (progress cap 8 → 1, kept prompts 4 → 2)
  before repos are dropped; at most `REPOS_MAX` 5 repos.
- `report::reset_loop`: sleeps to the next 06:00 local, re-renders the dashboard (button back).
- Timezone = `chrono::Local`.

## Logs (`saengharness diag log`, target `bot::capabilities` / `bot::report`)
- `health: run` (INFO, phase=boot|interval, failed ids) — every run.
- `health: report sent` (WARN) — a failure/change message went out; `health: no change` (INFO).
- `health: run crashed` (ERROR) — check thread panicked; a refused post logs WARN `lifecycle: main message not sent` (what `health`).
- `report: wired` (INFO) at boot; `report: store unreadable, button off` (ERROR) — no button.
- `dashboard: report press` (INFO, outcome) per click; `report: press refused` (INFO, reason).
- `report: posted` / `report: empty window` (INFO, since/until); `report: build failed`,
  `report: send failed`, `report: posted but not remembered` (ERROR).
- `report: reset, dashboard refresh` (INFO) at 06:00.

## Tests + smoke
- `cargo test -p bot --test all -- capabilities:: report:: dashboard::`.
- Smoke S6.8: `cargo test --test all smoke_health_report:: -- --ignored --nocapture`
  (`real_health_checks_run_on_this_machine` needs no Discord;
  `daily_report_posts_once_to_the_test_channel` needs `.dev/config.toml`).
