# Design: send files to Discord from every backend

Owner request 2026-12-06 (thread TH.. agy, Gemini): the agy answer named `app-release.apk` and
`mumu-release.png`, but neither reached Discord.

## Findings (code read 2026-12-06)
- Only the harness backend sends files. `harness::send_file` (`crates/harness/src/send_file.rs`)
  parses `<send_file>{"path","caption"}</send_file>`, checks each file, and emits `send_file`
  events. `bot::harness::sent_files` stashes them, and `Jobs::post_sent_files`
  (`crates/bot/src/jobs.rs` ~1139) uploads one message per file after the answer.
- agy, Claude CLI, codex and grok answers go through `Backends::strip_followups`
  (`backends.rs` ~1731) only. No marker is parsed and `sent_files` stays empty. Those backends'
  prompts never mention the marker either (`prompt.rs` `SEND_FILE` is harness-only).
- The agy answer linked the files as markdown: `[app-release.apk](file:///F:/.../app-release.apk)`
  and `[mumu-release.png](file:///C:/Users/<me>/.gemini/antigravity-cli/brain/<id>/scratch/mumu-release.png)`.
  Discord shows a `file:///` link as dead text.
- Size: `app-release.apk` = 43,012,536 bytes. The cap is `MAX_FILE_BYTES` = 8 MB. Discord's
  per-file upload cap depends on the server's boost tier: 10 MB with no boost, 50 MB at tier 2,
  100 MB at tier 3 (re-check this in spike S1). So the APK cannot be uploaded to an unboosted
  server whatever the bot does.

## Goals
- G1: every backend (agy, Claude CLI, codex, grok, harness) can send files with the same marker.
- G2: the cap follows the real limit of the server, not a fixed 8 MB.
- G3: a file over the cap still reaches the owner by another route, or fails with a clear line
  that says why and where the file is.
- G4: no secret leaks (`.env`, `config.toml`, keys, DBs, the bot's data dir).

## Non-goals
- External file hosts (Drive, S3, transfer sites). They need accounts and upload user files to a
  third party.
- Splitting an archive into parts. A split APK cannot be installed without re-joining it.

## Design
### F1: one parser in `common`
- Move the pure parts of `harness::send_file` (`BLOCK`, `ATTR_BLOCK`, `ATTR`, `specs`, the
  strip) to `common::send_file`. The harness keeps `check`/`deliver` (they need `ToolCtx`) and
  calls the common parser. The bot does not depend on `harness`.
- `Backends::strip_followups` (shared by agy, codex, grok, harness; the Claude path is checked
  too) also runs `common::send_file::extract(text) -> (stripped, Vec<Spec>)`. Each spec is
  checked by F3 and stashed in `self.sent_files` like the harness events. The existing
  `post_sent_files` uploads them. One stash, one uploader.
- Harness turns keep their event path. The text parse skips a channel whose stash the harness
  already filled, so nothing is uploaded twice.

### F2: tell every backend
- One English prompt line, appended where `owner_emails::prompt_line` and
  `keeper::api::prompt_line` are added (`jobs.rs` ~1837-1850), for non-harness backends only
  (the harness already has `SEND_FILE`):
  `[To give the owner a file, put <send_file>{"path":"<absolute path>","caption":"..."}</send_file> in your final answer, one block per file. Up to 10 files; a file:/// link does not reach the owner.]`
- Text in one const, `common::send_file::PROMPT_LINE`.

### F3: check (bot side)
- Path: absolute, or relative (tried against the thread repo first, then the session dir). Must be a regular file.
- Allowed roots: the thread's repo, its `<repo>-wt` worktrees, the session dir, and the
  backend's own scratch dir (agy `~/.gemini/antigravity-cli/brain/<conversation>/`, the
  `default_brain_dir` helper). Anything else is refused with `outside the thread's folders`.
- Always refused: `ignore::is_sensitive_env` names (`.env*`), `config.toml`,
  `config.local.toml`, `*.db*` (incl. `*.db3`), `*.sqlite`, `*.sqlite3`, `*.pem`, `*.key`, `id_rsa*`, and anything under the bot's data
  dir except the session dir.
- A refused or missing file posts one line in the thread: `<name>: not sent (<reason>)`. This is
  `sent_file_failed`, already in `jobs.rs`.

### F4: cap from the server
- At upload, read the guild's `premium_tier` (cached per guild, 1 h) and use
  `{0|1: 10 MB, 2: 50 MB, 3: 100 MB}`. A DM or an unknown tier uses 10 MB.
- Config `SEND_FILE_MAX_MB` (default 0 = use the tier) lets the owner pin a lower value.
- A 413 / 40005 from Discord counts as over the cap and goes to F5.
- The harness `MAX_FILE_BYTES` (8 MB) stops refusing big files at marker time. It still caps
  at 100 MB, and the bot decides at upload.

### F5: over the cap: LAN download link (option B of the gate)
- The bot already serves `0.0.0.0:<port>` (`memory_api`, `lan.rs`, LAN password/secret).
- Add `GET /files/<token>`: a 128-bit random token maps to one checked path. It expires after
  `SEND_FILE_LINK_TTL_MIN` (default 1440) and is held in memory only, so a bot restart drops
  it. It goes through the same `lan::layer`, so a LAN peer needs the LAN password.
- The thread gets `<name> (<size> MB) is over Discord's <cap> MB limit: http://<lan-ip>:<port>/files/<token> (LAN only, expires in 24 h)`.
- When LAN is off (no LAN IP or no password configured), F5 falls back to the F3 refusal line
  with the full local path.

### F6: markdown `file:///` links (option C of the gate)
- Off by default. Config `SEND_FILE_FROM_LINKS` (false): when on, `[x](file:///<path>)` links in
  the answer are treated as markers (same checks, F3).
- Risk: a model links files it never meant to send, such as a 43 MB build or a log with tokens.
  The explicit marker is the safe default.
- Owner 2026-12-06: keep it off. Turning it on, or adding a per-extension link list, was declined.
  The trigger was an agy answer that linked 5 source files it planned to edit and sent nothing.
  Links to source files are references, not files to send. A file the owner wants needs `<send_file>`.

### F7: logging
- INFO `op=send_file.parse backend=<b> count=<n>`, `op=send_file.upload name size cap outcome`.
- WARN `op=send_file.refused channel name path reason`, `op=send_file.link token_id(hash) expires`.
- Never log file contents or the full token.

## Implementation plan
1. (Open as of 2026-12-06, built without it: tier map and 413 handling untested live.) Spike S1 (orchestrator, read-only): read the test guild's `premium_tier` and confirm a 10 MB
   upload is accepted and an 11 MB one gives 413/40005. Record the result in `docs/spikes.md`.
2. W1 coder: `common::send_file` (parser, `PROMPT_LINE`, the F3 path check as a pure function
   with roots passed in) and tests in `crates/common/tests/send_file.rs`. The harness switches
   to it; its tests `tools_files::send_file_marker::*` and `system_prompt` stay green.
3. W2 coder: bot wiring. `strip_followups` extract and stash, the prompt line in `jobs.rs`, the
   F4 tier cap with `SEND_FILE_MAX_MB`, and the 413 mapping in `post_sent_files`. Tests in
   `crates/bot/tests/send_file.rs`. Config key in `config.example.toml` and `docs/config.md`.
4. W3 coder (only with option B): the F5 `/files/<token>` route, its TTL key and tests (a token
   maps to one file, it expires, and a LAN peer without the password gets 401).
5. Docs: `docs/harness.md#send-file-marker` (now shared), `docs/agy.md` one line, and a
   `docs/out.md` upload section.

## Verification
- `cargo test -p common --test all send_file`
- `cargo test -p harness --test all send_file`
- `cargo test -p bot --test all send_file`
- Manual (owner): in an agy thread, ask for a screenshot to be sent. The PNG is posted under the
  answer. Then ask for the APK: the thread shows the over-cap line (and the LAN link with B).

## As built: follow-up (2026-12-06)
- The prompt line (`common::send_file::PROMPT_LINE`, `\n\n` + line) is appended to every turn
  prompt. 29 `jobs::` tests still asserted the bare prompt; they now build the expected value with
  a helper from `PROMPT_LINE`. Lesson: grep `crates/bot/tests/jobs.rs` when changing what
  `jobs.rs` appends to a prompt.
- The line leaked into the stored transcript. `jobs.rs` `without_file_line` strips it before
  `append_transcript`, on both the live path and the pending-marker recovery path.
