# Design: agy-fast with the agy (Gemini) backend

Owner decision 2026-12-06 (gate): option B with all 5 tools, `apply_edits` and `run_checks` included.

## Spike result (2026-12-06, agy CLI on this machine, agy-fast v0.3.4)
- `initialize` returns no `mcpCapabilities`. Even so, `session/new` with `mcpServers: [{name: "fast",
  command: <node>, args: ["<dir>/dist/mcp-server.mjs"], env: [{name, value}]}]` is accepted.
- In one `session/prompt` on `gemini-4-neon-low`, the model called `mcp_fast_batch_search` (title
  `Run mcp_fast_batch_search`, kind `other`). `session/request_permission` came first; the bot's
  `permission_answer` would answer it with `allow`. The tool completed, and the model listed all 5 tools.
  That turn used 19,382 input tokens, 14,461 of them cached.
- `_meta.antigravity.systemPrompt.append` is advertised. It was not tested; the rules go in the prompt
  instead (see B).

Source studied 2026-12-06: github.com/INK-Q/agy-fast v0.3.4 (MIT, Node >= 20, zero runtime deps),
local clone `F:/1/_TypeScript/agy-fast`.

## What agy-fast is
- An Antigravity plugin (`plugin.json`). Parts:
  - `dist/mcp-server.mjs`: stdio MCP server with 5 tools: `batch_search` (up to 20 text/regex/glob/git
    queries), `apply_edits` (up to 50 files of hunks + `verify` command), `quick_outline`, `read_slices`,
    `run_checks` (up to 12 shell commands in parallel). Output is capped at 8.8 KB; the overflow is saved
    under `~/.gemini/cache/agy-fast/spills/`. Same tools are available as a CLI: `--cli search|outline|slice|edit|check`.
  - `hooks.json` SessionStart: `dist/session-start.mjs` prints a snapshot of at most 1.5 KB (git state,
    2-level tree, scripts). It also spawns the detached updater every 4 h.
  - `rules/AGENTS.md` (~6.3 KB): tool-routing rules for the model.
  - `dist/benchmark.mjs`: offline analysis of `transcript.jsonl`, comparing before and after.
- Claim (theirs, not verified): 34% fewer LLM turns and 31% fewer quota tokens, from batching about
  4.9 ops per call. It also cuts Antigravity's per-call `sir_flash_lite` cloud review.
- Terms: it uses MCP, hooks and rules, which are the allowed interfaces
  ([agy-api](../agy-api.md#terms-compliant-path-study-of-nightly-labsopenbot-2026-12-04)). It does not
  patch the CLI and does not touch the token.

## How our agy backend runs today
- `agy acp` is started per turn (`agy/acp.rs`). `session/new` and `session/load` send `"mcpServers": []`
  (`acp.rs` ~1077, ~1092). The flag `--dangerously-skip-permissions` is passed (`agy.rs` ~126), and
  `session/request_permission` is answered automatically (`answer_agent`).
- `~/.gemini/config/mcp_config.json` is empty (0 bytes) and `~/.gemini/config/plugins/` does not exist,
  so no plugin is installed now.

## Options
- A: global plugin install (`node scripts/install.mjs install`). No bot code. It changes every agy run on
  the machine, including the owner's own CLI. It is unknown whether `agy acp` loads plugins and hooks
  (spike needed). The updater would run unattended.
- B (recommended): the bot passes agy-fast as an ACP `mcpServers` entry in `session/new` / `session/load`
  (`{name: "fast", command: "node", args: ["<dir>/dist/mcp-server.mjs", "--tools", <list>], env: [...]}`),
  plus `rules/AGENTS.md` added to the turn prompt.
  - Config: `AGY_FAST_DIR` (empty = off), `AGY_FAST_NODE` (`node`) and `AGY_FAST_TOOLS` (`[]` = all 5;
    the owner chose all 5).
  - Env: `AGY_FAST_AUTO_UPDATE=off`; `AGY_FAST_CACHE_DIR` in the session dir.
  - The plugin is opt-in, works per bot only, and needs no change to `~/.gemini`. The hook snapshot is
    skipped (the bot's own repo prompt covers it).
  - Prerequisite (resolved by the spike): agy advertises no `mcpCapabilities`, but it accepts stdio servers
    anyway, so the bot sends them without checking capabilities.
- C: use only `dist/benchmark.mjs analyze --local` to measure our agy threads. It is read only, needs no
  integration, and is useful as a baseline before B.

## Embedded copy (owner gate 2026-12-06, option A)
- Requirement: no agy-fast folder on the machine and no config needed to turn it on.
- `assets/agy-fast/`: the upstream v0.3.4 files (commit `55160df9fc9ca47030f38f67d9c948fd1480025d`), copied
  verbatim: `mcp-server.mjs` (from `dist/`; one file, no imports, 495 KB), `AGENTS.md` (from `rules/`),
  `LICENSE` (MIT). Also a `NOTICE` naming the source, tag, commit and sha256 of each file.
- `bot::agy::fast` embeds the files with `include_str!`. On the first agy turn it writes them to
  `<data>/agy-fast/<version>/dist/mcp-server.mjs` and `.../rules/AGENTS.md`; an unchanged file is not
  rewritten. That directory then feeds the existing `server()` and `rules()`.
- Resolution:
  - `AGY_FAST_ENABLED` (new, default `true`) set to false turns agy-fast off.
  - `AGY_FAST_DIR` non-empty: that checkout is used (override).
  - Otherwise the embedded copy is used.
  - `AGY_FAST_NODE` is not found on PATH: log INFO `op=agy_fast.skip reason=node_missing` once, and the
    turn runs without agy-fast.
- Upgrade: copy the new files, bump `NOTICE` and the version const in the same change.

## Auto-update (owner gate 2026-12-06, option A)
- Upstream fact (checked 2026-12-06): each GitHub release has a `SHA256SUMS.txt` asset (`# tag:` and
  `# commit:` header, then `<hex>  <path>` lines). The v0.3.4 entries match `assets/agy-fast/`. No
  release ships the dist files as assets; they live in the tagged tree.
- Owner accepts that new upstream code runs without review. The checksums prove the download is
  intact, but they cannot stop a malicious release.
- Loop in `lifecycle/wiring.rs`, next to the keeper sweep. First check 5 min after boot, then every
  `AGY_FAST_UPDATE_HOURS` (default 24; 0 = off). It runs only when `AGY_FAST_ENABLED` is on and
  `AGY_FAST_DIR` is empty.
- Check (`bot::agy::fast_update`, reqwest; repo constant `INK-Q/agy-fast`):
  1. `GET https://api.github.com/repos/INK-Q/agy-fast/releases/latest` -> `tag_name`, sent with a
     `User-Agent`. If the tag is not newer than the installed one (semver compare of `vX.Y.Z`), stop.
  2. Download `releases/download/<tag>/SHA256SUMS.txt`. A missing file means the release is refused
     (fail closed). Parse `<hex>  <path>` lines and require the `dist/mcp-server.mjs` and
     `rules/AGENTS.md` entries.
  3. Download both files from `https://raw.githubusercontent.com/INK-Q/agy-fast/<tag>/<path>` (5 MB cap
     each), check their sha256, and write them to `<data>/agy-fast/<ver>.staging/`.
  4. Smoke test: run `node <staging>/dist/mcp-server.mjs` with `AGY_FAST_AUTO_UPDATE=off`, send MCP
     `initialize` and then `tools/list`. The 5 tools must come back within 15 s; the process is killed
     after.
  5. Rename the staging dir to `<data>/agy-fast/<ver>/`, then write `<data>/agy-fast/current.json`
     (`{version, commit?, checked_at}`).
- Use (`fast::resolve`): if `current.json` names a dir whose two files exist, use it; else use the
  embedded copy (`materialize`). The pick is made per turn, so a new version applies from the next agy
  turn.
- Failure at any step: log ERROR `op=agy_fast.update step=<s> tag=<t> error=... next=keep <current>`,
  delete the staging dir, and keep the current dir. Success: INFO `op=agy_fast.update from to`. Old
  version dirs are deleted, keeping the new one, the previous installed one and the embedded one. A panicking check (`run_guarded`) is logged `step=panic` and the loop continues.
- Tests: an HTTP fake through an injectable base URL. Cases: not newer -> no download; checksum
  mismatch -> refused; missing `SHA256SUMS` -> refused; smoke failure -> refused; success -> rename and
  `current.json`; resolve picks `current.json`, else the embedded copy. Plus semver compare and
  SHA256SUMS parse.

## Risks
- `apply_edits` and `run_checks` write files and run shell commands inside the MCP process. The bot sees
  only an MCP tool call, not the command, so its guards cannot judge it. For that reason B starts with
  the read-only tools; the write tools are a separate owner gate. The owner accepted this on 2026-12-06
  and enabled all 5 tools (`AGY_FAST_TOOLS = []`).
- Prompt cost: about 3k tokens per turn (rules plus schemas). The read-only subset and a shorter rules
  text reduce it.
- agy-fast is a third-party repo. Pin a tag or commit; never auto-update.
- The per-turn `agy acp` restart re-spawns the MCP server each turn (Node start, ~100 ms).

## Implementation plan (B)
1. Spike: done (see above).
2. Coder: config keys, the `mcpServers` build in `agy/acp.rs`, the rules line in the prompt, and tests in
   `crates/bot/tests/agy_fast.rs` (as built; the ACP `mcpServers` test lives there too).
3. Docs: `docs/agy.md` section, `config.example.toml`, `docs/config.md`.

## Verification
- `cargo test -p bot --test all agy_acp`
- Manual: an agy thread that searches 3 patterns shows one `batch_search` tool on the card.
