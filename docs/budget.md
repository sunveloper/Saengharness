# Token budget + limit-reply parsing (M7.2)

Per-thread token cap that parks a thread at its cap (never kills it) behind a `kind: "budget"`
owner gate, plus limit-reply reset-time parsing.

## Where
- `crates/bot/src/budget.rs`: `Budget` (`new`, `from_settings`, `cap`, `cap_for`, `used`,
  `account`, `check`, `on_gate_answer`, `attach`), `SCHEMA` (table `budget`: `thread_key` PK,
  `used`, `raises`, `stopped`; in `crate::MIGRATIONS` after `loop_runs`), `CAP_KEY`, `KIND`,
  `REFUSAL_TAG`=`🪙 token cap`, `RAISE_OPTION`, `STOP_OPTION`, `SUB_CHANNEL_BASE` (`claude/account.rs` reads it), free fns
  `thread_key`, `is_budget_refusal`, `billed_tokens`, `harness_billed`,
  `cap_setting`.
- `crates/bot/src/quota.rs`: `parse_reset_time(text, now)` (epoch s, local clock; `None` = no time named).
- Wiring: `lifecycle/wiring.rs` builds `Budget::from_settings` on bot.db, `budget.attach(&gates)`,
  `Backends::with_budget`. `gate.rs` `GateStore::set_answer_hook` (a hook list since ROADMAP2 M3;
  the orchestrator design gate shares it, each hook filters its `kind`).
- Tests: `crates/bot/tests/budget.rs`, `crates/bot/tests/quota.rs`,
  `crates/bot/tests/backends.rs` (`budget_*`). Smoke: S7.6 `tests/smoke_budget.rs`.

## Setting
- `SAENGHARNESS_THREAD_TOKEN_CAP` (`[saengharness] thread_token_cap`): billed tokens per thread, default
  0 = off, negative floored to 0. Read once at boot.

## Flow
- Unit = billed tokens: input + output + cache writes (`cache_creation_input_tokens`, camelCase
  variants too); cache reads free. claude: `result.usage` (`billed_tokens`); harness: peak
  single-call input + total output (`harness_billed`, `harness::Usage.peak_input`); agy: nothing.
- `Backends::run_on`: `budget.check(channel)` before dispatch; `Some(refusal)` = returned as the
  result, no spawn, no phase. After the call: billed tokens of that job (`stash_billed`, keyed by
  job id; empty job id = not accounted) go to `budget.account`.
- Cap per thread = base x (1 + raises). `used >= cap` refuses.
- Refusal text: `⚠️ 🪙 token cap: thread นี้ใช้ไป <used> / <cap> billed tokens ...` + a
  `SAENGHARNESS_GATE` line, kind `budget`, options [`RAISE_OPTION`, `STOP_OPTION`]. The jobs consumer
  applies gate markers to error results too, so the gate opens and its card posts.
- Answer (button text or typed letter `a`/`b`) via the gate answer hook:
  raise = `raises + 1` (one more base cap), clears stopped; stop = the next `check` refuses once
  without a new gate, then the following one asks again.
- `thread_key` = 12-digit suffix of the channel id. ponytail: two threads sharing the
  last 12 snowflake digits share a tally.
- DB fault: WARN, reads as an empty tally (the turn runs).

## Gaps
- Thread with no bound repo: `apply_markers` ignores the marker (`GateError::NoRepo`), no gate
  opens, the thread stays refused until the owner raises `SAENGHARNESS_THREAD_TOKEN_CAP`.

## Logs (grep `budget:`)
- INFO `budget: ready` (cap), `budget: accounted` (channel, thread, billed, used),
  `budget: run refused` (spent, cap, outcome `gate`|`stopped`), `budget: cap raised` (gate, cap),
  `budget: thread stopped`, `backend: run refused` (reason `thread at its token cap`).
- WARN `budget: answer not an option`, `budget: read failed`, `budget: tally not saved`,
  `gate: kind answer skipped` (kind set, no hook at all).
- Owner says a thread will not run: grep `budget: run refused` with its channel; `outcome=stopped`
  = owner chose stop; raise via the gate card or the setting.

## Notes
- Tally in bot.db (`budget` table), not a JSON file.
