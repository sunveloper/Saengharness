# self-repair

`bot::self_repair` (`crates/bot/src/self_repair.rs`): a watchdog trip becomes an evidence packet
(built by the bot, no model) plus a 🛠 card; the button starts a turn running the self-repair
skill on that packet.

## Flow
- Trip: `Backends::spawn_watched` stashes `Tripped{backend, trip, stdout_tail, stderr_tail}`
  (tails through `clean`) in `self_repair::Trips` keyed by job id; `take_trip` pops it once.
- Delivery (`jobs.rs`, after the reply): post `watch::trip_notice`, then `repair_card`:
  `git status --short` of the channel's pending repo (`spawn_blocking`, empty when none),
  `trip_packet`, `save` to SQLite, send `repair_message` (embed + 🛠 "รัน self-repair" button,
  normal message with ✖). Closed thread: trip popped, no card.
- Click (`router/clicks.rs::repair`, owner only; strangers get a silent ack): `packet_id` +
  `load`; gone or no channel: ack + `GONE` text in the click's channel. Else the card is edited
  with the 🛠 button disabled and `Turn{channel: packet channel, text: repair_prompt}` is queued.
- `repair_prompt` = `SKILL.md` body (frontmatter stripped) with `$ARGS` replaced by
  `packet_markdown`, else appended. English.

## Triggers
| Trip | kind | pattern |
|---|---|---|
| `Condition::Silent` / `Tool` | `idle_kill` | P1 |
| loop with a `Finding` (`RepeatAnswer` / `RepeatThink`) | `repetition` (`extra` = loop, count, sample) | P11 |
| `MaxTotal` / no finding | none (no card) | - |
| eval scored 0 (`eval_zero_packet`) | `eval_zero` | P2 — not wired; M7 `!eval` calls it |

- `classify(packet)` = `(pattern, layer)`: `idle_kill` P1 harness, `repetition` P11 behavior,
  `eval_zero` P2 (harness when `extra.artifacts_missing`, else behavior), else `new` / `?`.

## State
- SQLite `repair_packets(id TEXT PK, body JSON, created_at)` (`SCHEMA`, last migration step).
  `save` = INSERT OR REPLACE then prune rows older than 14 days (`RETENTION_S`).
- `load` rejects ids not 12 lowercase hex (WARN `self_repair: packet not loaded`).
- Tails: newest 1500 chars (`TAIL_MAX_CHARS`, "…" prefix when cut) then `common::redact::scrub`;
  error line ≤300, git status ≤800.
- Custom id `saengharness:repair:run:<packet id>`; persistent, no view registry at boot.

## Skill
- `assets/skills/self-repair/SKILL.md`, embedded (`include_str!`). Catalog headings P1..P11 +
  layers `behavior|state|docs|harness|build`. Tests check every `AUTO_PATTERNS` entry is a
  catalog heading and every pattern names a valid layer.

## Logs
- INFO `job: self-repair card posted` (job, packet, kind); `job: self-repair card skipped`
  (reason `no card for this trip`); `router: repair turn`.
- WARN `job: self-repair card skipped` (save error); `job: self-repair card not sent`;
  `router: repair click` (packet gone); `router: repair turn dropped` (no dispatcher);
  `self_repair: packet not loaded`.

## Notes
- Packets in SQLite (14 days).
- `extra` serialized compact (serde), not `", "` separators.
- Non-owner click: silent ack, no ⛔ reply. Gone packet: ack + channel message.
- SKILL.md names and paths rewritten for this repo.

## Tests
- `crates/bot/tests/self_repair.rs` (13): trip stash, trip-to-card,
  router click (owner only, gone packet).
- `crates/bot/tests/jobs.rs`: `a_watchdog_trip_posts_the_notice_then_the_self_repair_card`.
- Smoke `tests/smoke_self_repair.rs` (S6.4b): real looping child killed by `WatchHooks`, packet
  saved/reloaded from a real store with the real `git status`; Discord test posts the 🛠 card to
  the test channel and reads it back. Unverified: a real client click.
  `cargo test --test all smoke_self_repair:: -- --ignored --nocapture`.
