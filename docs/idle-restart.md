# Idle restart
- Where: `crates/bot/src/idle_restart.rs` (`Settings`, `IdleMonitor::tick`, `Ledger`, `busy_reasons`, `CpuSampler`, `ram_warn_text`); loop `Bot::start_idle_restart` / `idle_loop` in `crates/bot/src/lifecycle.rs` (spawned on the first READY); `common::busy` (`hold(name)` guard, `active()`); `common::process::rss_mb` + CPU time in `crates/common/src/process/metrics.rs`.
- Settings: [config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings) (`SAENGHARNESS_IDLE_RESTART_MIN` 30, `RAM_ALERT_MB` 600, `RAM_ALERT_ACTION` warn, `RAM_RESTART_IDLE_MIN` 10). `IDLE_RESTART_MIN` and `RAM_ALERT_MB` both 0 = loop off.

## Tick (every `TICK_S` 60 s)
- Busy = any of: running jobs, a job started since last tick, live child pids (`procs.children`), bg verify checks, outbox pending, edit queue not idle, `common::busy` holds (`codegraph` in `codegraph::index_repo`, `consolidate` in `memory_feed`, `warmup` in `claude::usage::run_warmup_loop`, `sync` in `state_sync::StateSync::sync_once`, `work-sync` in `work::board_sync::BoardSync::run`). Busy tick = `Ledger::activity(now)`, idle clock reset.
- Idle >= `idle_restart_min` and no restart since the last activity (`period_open`) = `RestartIdle`: `Ledger::restarted(now)`, then `restart_now(true, dashboard message, "idle N min")` (restart marker in DB, [lifecycle](lifecycle.md)).
- Once per idle period: the successor reads `loop_runs` rows `idle:activity` / `idle:restart`; no second restart until new activity.
- RAM: baseline = rss `BASELINE_DELAY_S` 120 s after boot. Idle and rss >= baseline + `ram_alert_mb`: log every `RAM_LOG_INTERVAL_S` 900 s; `warn` = one main-channel message per run (`ram_warn_text`); `restart` = restart once idle >= `ram_restart_idle_min`; `log` = log only.
- Idle and CPU >= `CPU_HOT_PCT` 50 %: log every 600 s.
- Dashboard: field `🔁 Idle restart ล่าสุด` shows `Ledger::last_restart` (`idle:restart`) plus note line `*ทำ 1 ครั้งต่อช่วง idle; ครั้งต่อไปต้องมีงานใหม่ก่อน` / en `*Once per idle period; the next one needs new work first` (`dashboard::idle_restart_value`, [i18n](i18n.md)), wired only when `idle_restart_min > 0` ([dashboard](dashboard.md)). Both idle and RAM (`ram_alert_action=restart`) self-restarts mark it (`ledger.restarted(now)` in `idle_loop`, after the reason is picked).

- Staged update ([update](update.md)): any `restart_now` swaps a staged `saengharness.exe.new` in first, so an idle restart boots the new build too. No skip while draining: this loop restarts only when idle, which is when the update swaps anyway.

## Tests
- `crates/bot/tests/idle_restart.rs` (20); smoke S8.8 `tests/smoke_idle_restart.rs`.

## Log lines
- INFO `idle_restart: on` (idle_restart_min, ram_alert_mb, ram_action, ram_restart_idle_min) / `idle_restart: off` (reason).
- WARN `idle_restart: self-restart` (reason `idle N min` | `ram ...`, rss_mb, cpu_pct); `idle_restart: idle RAM over baseline` (rss_mb, baseline_mb, over_mb); `idle_restart: idle but CPU hot` (cpu_pct, rss_mb); `idle_restart: unknown ram_alert_action; warn` (value); `lifecycle: main message skipped` / `lifecycle: main message not sent` (what `idle_restart`).
- ERROR `idle_restart: not started` (ledger DB open failed); `idle_restart: restart failed` (loop keeps ticking).
- DEBUG `idle_restart: busy` (reasons).
