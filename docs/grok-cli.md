# grok-cli backend

CLI self-update (`grok update`, only while idle): [cli-update](cli-update.md). Per-turn spawns still pass `--no-auto-update` (unchanged).

Backend key `grok` (label `Grok`, emoji 🌌): the unmodified Grok Build CLI over ACP, one
`grok agent stdio` process per turn, driven by the shared client `crates/bot/src/agy/acp.rs` with
`Flavor::Grok`. Since 2026-12-05. Design [grok-cli-backend](designs/grok-cli-backend.md). Not the
Anvil provider `grok` ([grok](grok.md), `crates/bot/src/grok_api/`): that one is untouched.

## Files
- `crates/bot/src/grok.rs`: `KEY`, `DISPLAY_NAME`, `NO_AUTO_UPDATE`, `GrokSettings::from_settings`,
  `turn_args(deny)`, `feature_env()`, `install_hint()`.
- `crates/bot/src/grok/features.rs`: `grok_feature_env(env, home)`, `grok_home(env)` (GK1).
- `crates/bot/src/grok/profile.rs`: `MODELS`, `EFFORTS`, `SCHEMA` (`grok_profile`), `DbStore`.
- `crates/bot/src/grok/login.rs`: `!grok login` / `!grok logout` (`Login`, `scrape`, texts).
- `crates/bot/src/backends/grok_turn.rs`: `Backends::run_grok_turn`.
- `crates/common/src/process/program.rs`: `Program::Grok` (`ProgramInputs.grok_command`, else
  `grok` on PATH).
- Tests: `crates/bot/tests/backends.rs` `grok_*`, `grok_login.rs`, `grok_profile.rs`,
  `grok_acp.rs` (recordings inline). Run: `cargo test -p bot --test all grok_`.

## Turn (`backends/grok_turn.rs`)
- Routing: `Backends::run` sends backend `grok` (`model_resolve::GROK`) to `run_grok_turn`
  before the agy fall-through.
- argv: `grok --no-auto-update --permission-mode default [--deny <tool>]... agent stdio`
  (`grok::turn_args`; one `--deny` per `GROK_DENY_TOOLS` entry, blanks dropped).
- Spawn: `Backends.grok_spawn` (production `agy::acp::spawn_program(Program::Grok)`, tests
  `Backends::with_grok_spawn`). cwd = the thread's session dir; a ping uses a throwaway dir,
  removed after, no session read/saved.
- Child env: `runner::cli_env` + `agy::extra_env` (lounge URL) + `grok::feature_env()`
  (`grok_feature_env` over `GROK_HOME` / `~/.grok`; none + WARN `grok: features env skipped`
  without a home). Switches set to `0` unless the env var is set or a config layer holds the key
  (6): `GROK_FEEDBACK_ENABLED` (`features.feedback`), `GROK_WORKFLOWS` (`workflows.enabled`),
  `GROK_TURN_SUMMARY` (`features.turn_summary`), `GROK_CLAUDE_SKILLS_ENABLED`
  (`compat.claude.skills`), `GROK_IMAGE_GEN` (`features.image_gen`), `GROK_VIDEO_GEN`
  (`features.video_gen`). The last two drop `image_gen`, `image_edit`, `image_to_video`,
  `reference_to_video` schemas (`tool_definitions_tokens` 9661 to 7630, grok 1.0.97).
- ACP: `initialize`, `authenticate` with `cached_token` when advertised (`grok_auth_method`),
  `session/load` of the saved id else `session/new` (no `_meta`), model/effort pick through
  config options, `session/prompt` with `GROK_TIMEOUT_MS`; past it `session/cancel`, then tree kill.
  Handshake limit `HANDSHAKE_LIMIT` 120 s.
- Session id: `<session dir>/grok_acp_session.txt` (`acp::GROK_SESSION_FILE`, separate from agy's).
- Usage: `_meta.usage` of the prompt answer onto the ledger row (backend `grok`; input minus
  cached read, like agy).

## Flavor differences vs agy
- `authenticate` step (agy has none); `authRequired` reply = `grok::login::sign_in_text()`
  (`!grok login` hint, never `!agy`).
- `empty response from model` = `Failure::EmptyAnswer` = `⚠️ Grok ไม่ตอบอะไรกลับมา ลองส่งใหม่`
  (error result).
- No `_meta.antigravity`; tool trimming is `--deny` on argv instead.
- No session box in the thread name (`thread_naming::NO_SESSION` = agy, grok).

## Models (`grok/profile.rs` `DbStore`)
- Fallback `MODELS`: `grok-4.7`, `grok-4.7-build-fast`, `grok-4.6`, `grok-4.5`; efforts
  `low|medium|high|xhigh`. The CLI's offered list (`DbStore::discovered`) replaces the table in CLI
  order; an empty offer keeps the cache. Stored in `saengharness.db` `grok_profile` id 1.
- One resolver: `Models::new_thread_pick("grok")` / `resolve` (store > `GROK_MODEL` env default;
  effort: store > `GROK_EFFORT`, else none). Dashboard select and job badge
  (`jobs::model_label("grok", ..)` = `profile::model_label`) agree (test
  `grok_profile_discovered_models_feed_the_select_and_the_badge_alike`).

## Sign-in (`grok/login.rs`)
- `!grok login`: spawns `grok --no-auto-update login --device-auth` (cwd = home, no job id) on its
  own thread; `scrape` finds the first `https://` URL and a code (`code: XXXX-XXXX`, `code is ...`,
  or `user_code=`/`code=` in the URL; ANSI stripped). Posts URL + code (`prompt_text`), then the
  verdict on a spawned task once the CLI exits: exit 0 = signed in; non-zero = `exit <n>` + output
  tail (links stripped); no exit within `GROK_LOGIN_TIMEOUT_S` = kill + timeout reply. A second
  `!grok login` while one runs = busy reply. After an exit, `drain_reader` waits up to 500 ms for the
  `grok-login-out` reader thread before the tail is read (INFO `op=login.reader_drain ms finished`;
  without it a fast error exit lost its last output). Real output wording unverified (scraper designed on a
  made-up sample; never ran a real login on the dev machine).
- `!grok logout`: `grok --no-auto-update logout`, reply done / `exit <n>` + tail.
- Parsed ahead of the shorthand (`dispatch::COMMANDS`); bare `!grok` stays the backend switch.

## Config keys
- `GROK_COMMAND` `""`: exe path; blank = `grok` on PATH.
- `GROK_TIMEOUT_MS` 3600000 (floor 1000): one `session/prompt`.
- `GROK_MODEL` `""`: env default model; blank = CLI default.
- `GROK_EFFORT` `""`: default effort; blank = CLI default.
- `GROK_DENY_TOOLS` `["send_feedback", "scheduler_create", "scheduler_delete", "scheduler_list",
  "workflow", "image_gen", "image_edit", "image_to_video", "reference_to_video"]`: `--deny` per tool.
  Permission rule only: does not shrink the tool schema on 1.0.97
  ([cli-tool-trimming](designs/cli-tool-trimming.md) round 2).
- `GROK_LOGIN_TIMEOUT_S` 600 (10..86400): wait for the device sign-in.

## Log lines
`grok: turn start|turn done|turn failed|turn needs sign-in`, `grok: acp spawned|acp spawn failed|acp
session saved|acp session save failed|acp pick failed|acp process done`, `grok: models discovered`,
`grok: features env built|features env skipped|features config unreadable`, `grok: login
started|login done|login failed (op=spawn|prompt|exit)|login refused|logout done|logout failed`,
`grok: profile set|profile set rejected|profile read failed|profile write failed`. Never logged:
prompt text, device code (only `has_code`, URL host).

## Live status (2026-12-05)
- No Discord smoke yet: `.dev/config.toml` absent in the main checkout and every worktree, so
  `cargo xtask test-bot` cannot start. Unblock: the owner copies `config.toml` to `.dev/` with the
  test channel set, then one `!grok` turn + `!grok login` on a signed-out machine.
- Recordings: `tests/fixtures/grok_acp/*.jsonl` (moved out of `tests/grok_acp.rs` 2026-12-05).
- Tool trimming: `--tools` / `--disallowed-tools` do not shrink the tool schema on `agent stdio`
  (1.0.97); only `--disable-web-search` does. Tool names and the `GROK_DENY_TOOLS` default:
  [cli-tool-trimming](designs/cli-tool-trimming.md) round 2.

## Runtime boundaries
The CLI runs as itself (own login `~/.grok/auth.json`, own updater off via `--no-auto-update`);
the bot never reads `auth.json` and only spawns the CLI. `send_feedback` denied by default (note:
the repo's terms rule in `AGENTS.md` applies to Gemini/Antigravity only since 2026-12-09).
