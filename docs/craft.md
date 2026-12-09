# Craft tools (Craft Anything / REA behind one MCP gateway)

Claude and harness turns get 3 facade tools `craft_find` / `craft_schema` / `craft_call` over one
third-party stdio MCP server. Provider `craft` = Craft Anything (default), `rea` = REA. Source:
`crates/bot/src/craft.rs` (settings, resolver, gateway, MCP server), `crates/bot/src/mcp_client.rs`
(stdio JSON-RPC client). Upstreams: `https://github.com/storytold/craft-anything` (Rust,
`craft-anything-cli`), `https://github.com/morluto/rea` (npm `rea-agents`). Owner 2026-11-03
(gate A + "name it craft"): craft-anything default, dashboard 🧰 toggle; was `bot::rea` / `[rea]`
only (owner gate C, 2026-10-24).

## Vendored tools
- Owner 2026-11-03. Both tools (and, since 2026-11-10, cua-driver for [computer use](computer.md):
  `PINNED_CUA` 0.21.0 + sha256, zip ~66 MB, extracted whole to `<data>endor\cua-driver\`,
  `[computer] command` = `<exe> mcp`; since 2026-11-18 rust-anything, the upstream release zip
  since 2026-12-04, [rust-anything](rust-anything.md)) ride inside the exe: `crates/bot/build.rs` ->
  `src/vendored_build.rs` gathers them at build time into `OUT_DIR`, and `src/vendored.rs`
  includes the zips with `include_bytes!`. The exe grows ~55 MB (craft CLI ~40 MB zipped).
  - Latest by default (owner 2026-12-09, AGENTS.md Boundaries): rea-agents = npm registry
    `latest` (`NPM_API`); cua-driver = newest `trycua/cua` release tagged `cua-driver-rs-v*`
    (`releases?per_page=100`, the repo ships several products); rust-anything =
    `erkamyaman/rust-anything/releases/latest`. `vendored_build::github_pick` takes the first
    non-draft release with the tag prefix, the asset named like the pin's file with the version
    swapped (`cua-driver-rs-<ver>-windows-x86_64-binary.zip`,
    `rust-anything-v<ver>-x86_64-pc-windows-msvc.zip`) and its `digest` (`sha256:<hex>`); the
    download must match it. Build-time env `SAENGHARNESS_VENDOR_CHANNEL` (`CHANNEL_VAR`):
    unset/`latest` = latest, `pinned` = the pins only, no API call. Not a config key.
  - Fallback order per tool (cua, rust-anything): latest (API error, no matching asset, no
    digest, sha mismatch fails it) -> newest cached `<kind>-<ver>-<sha>.zip` in the cache not older
    than the pin -> pin (`PINNED_CUA` 0.21.0, `PINNED_RUST_ANYTHING` 5.1.1). REA falls back to
    `PINNED_REA` 6.8.0 when registry lookup fails, not when installing the selected version fails.
    Each fallback prints `cargo:warning=vendored: <tool> latest unavailable
    (<reason>), using <cache|pin> <ver>`; every landed tool prints `cargo:warning=vendored: <tool>
    <ver> source=latest|cache|pin`.
  - Freshness: build.rs reruns on `SAENGHARNESS_VENDOR_CHANNEL` and `SAENGHARNESS_VENDOR_STAMP`;
    `cargo xtask install` sets the stamp to the unix seconds of each run
    ([install](dev-scripts.md#install)). A plain `cargo build` does not set a new stamp; unsetting
    a previous stamp also invalidates Cargo's fingerprint. Downloads use cache keys
    `<kind>-<ver>-<sha>`; REA still runs one registry GET per latest-mode rerun.
  - Exception: craft-anything never follows upstream; it stays our patched fork (below), built by
    `cargo xtask craft-build`, untouched by the channel.
  - craft-anything = built from source in this repo (owner 2026-11-17; was the pinned upstream
    release zip 0.6.1, owner 2026-11-16): `vendors/craft-anything-patched/` (upstream 0.6.1 +
    our patches, its own cargo workspace, outside this workspace's `members`). Licence: upstream
    0.6.1 is MIT OR Apache-2.0 (`LICENSE-MIT` + `LICENSE-APACHE`); texts in
    `docs/licenses/craft-anything-{MIT,APACHE}.txt` ([notices](third-party-notices.md)).
    `cargo xtask craft-build` ([dev-scripts](dev-scripts.md#craft-build); `cargo xtask install`
    runs it before the bot build) builds only `craft-anything-cli` and leaves
    `<cache>\craft-patched\craft-anything-cli.exe` + `VERSION` (`<crate ver>+<sha8 of exe>`) +
    `SOURCE` (sha256 of the vendor files git sees: `git ls-files -co --exclude-standard`, so
    gitignored files such as a worktree's `.cargo\config.toml` or `target\` never count). Source hash unchanged and exe cached =
    no cargo run (~1 s). `vendored_build::craft` zips that exe (`rerun-if-changed` on `VERSION`);
    nothing built = exe without craft + `cargo:warning=... run cargo xtask craft-build`. A new
    exe = new `VERSION` = the bot re-extracts it on the next boot (replaces `<data>\vendor\craft-anything\`).
    Only the CLI is used (`mcp` subcommand); `apps/craft-anything` (egui GUI),
    `apps/craft-anything-web`, `crates/ui-egui`, `crates/testkit` (dev-dep only) are not built.
    After a patch: run smoke S11.118 + S11.119, note the tool count.
  - Patch 2026-11-17 (owner gate B, thread TH15): `game_pak_list`,
    `game_iostore_list` and `game_pak_extract` take `aes_key` (64 hex digits, a `0x` prefix is
    fine) and decrypt the game's own AES-256-ECB index, directory index and file data with it
    (`crates/formats/src/ue_aes.rs`; `unreal_pak::index` / `directory` and
    `unreal_iostore::files` take the key). The key is never recorded (evidence `params` shows
    `<redacted>`), a key that doesn't fit is named as the reason, and without one the answer says
    where a game keeps the key (`Crypto.json` beside the game, `DefaultEngine.ini`
    `[/Script/CryptoKeys.CryptoKeysSettings]`, or inside the game's exe); nothing is searched for
    or guessed. Test fixtures: `testkit::games::unreal_pak_keyed` / `unreal_utoc_keyed`. Live
    check: smoke S11.187, fixture `tests/fixtures/craft_encrypted_pak.pak` (fake key `42` x 32).
  - Patch 2026-11-17, part 2 (owner, same thread): decryption is a switch, off by default.
    `[craft] decrypt = false` (the shipped default) adds nothing to the command, so an `aes_key` a
    tool is given is **not** used: the answer carries the `decryption_disabled` limitation (why,
    plus where the game keeps the key). `true` appends `--decrypt` to the command
    (`bot::craft::DECRYPT_KEY`, `crates/bot/src/craft.rs`) and the server says so at startup; the
    server's own knobs are `--decrypt` and `CRAFT_ANYTHING_MCP_DECRYPT=1`, read into
    `ServerOptions.decrypt` → `CallOptions::with_decrypt` → `Ctx.decrypt`. The other three formats
    take no key and now say why: Godot (AES-256-CFB in its own GDEC container; the key is the
    project's `script_encryption_key` in `export_presets.cfg`), PyInstaller (`--key`, which
    decrypts with the key baked into `pyimod00_crypto_key` and was dropped in 6.x), il2cpp (no
    standard scheme: each game obfuscates its metadata its own way). Smoke S11.187 runs both
    switch states.
  - Cache: `%LOCALAPPDATA%\Saengharness\vendored-cache\` (`craft-patched\`, `cua-<ver>-<sha>.zip`,
    `rea-<ver>.zip`; `vendored_build::cache_dir`), outside `target\`, so the
    `saengharness-clean.cmd` keeps it and a reinstall downloads nothing (owner
    2026-11-03; was `<target dir>\vendored-cache\`). No `LOCALAPPDATA` at build time: topmost
    OUT_DIR ancestor with cargo's `CACHEDIR.TAG` + `\vendored-cache\`. A UAC-elevated install
    under another admin account uses that account's `%LOCALAPPDATA%`. A fresh OUT_DIR copies from
  it, no download or `npm install`; the cua copy is sha-checked on
  every hit (mismatch = download again). Offline with a warm cache = full exe; offline with a
    cold cache = exe without the tools + `cargo:warning`. Delete the dir to force a download.
  - rea-agents: `npm install --prefix ... --ignore-scripts --no-audit --no-fund
    rea-agents@<ver>` (deps included), then zipped with `skill_pack::zip_files`. The build needs
    `node`/`npm` on PATH once per version bump; nothing is fetched at install time.
- First boot: `vendored::install` extracts every bundle whose `VERSION` marker is stale to
  `<data_dir>\vendor\` (`craft-anything\craft-anything-cli.exe`, `rea\node_modules\...`) and
  points `[craft]` / `[rea] command` at the copies with `common::config::write` (absolute,
  shlex-quoted; one backup). Only a version change writes: a command the owner blanked stays off
  until then. A failure is a WARN — the craft tools stay off, the boot goes on. The same thing by
  hand: `saengharness vendor extract [--data-dir <dir>] [--force]`.
- Kept across reinstall (2026-11-04): `[craft]` / `[rea] command` are
  [runtime picks](config.md#runtime-picks-picksrs), so `install --replace-config` carries the
  extracted paths into the seed (`install: kept pick [craft] command`). Before, every reinstall
  seeded the repo's PATH form back, the current `VERSION` marker never rewrote it, and every turn
  logged `craft: server failed error=program not found on PATH: craft-anything-cli`.
- Self-heal (`vendored::heal`, called by `Craft::command`): a command word naming the vendored
  program (`craft-anything-cli` / `craft-anything-cli.exe`, `rea.mjs`) that neither exists as a
  path nor resolves on PATH becomes `vendored::installed_program(<data_dir>, kind)` when that copy
  exists; the other words stay. INFO `craft: vendored copy used` key, missing, program. A CLI the
  owner put on PATH wins; no copy (or another program) = the command as written, so the error
  still names it. `<data_dir>` = `Paths::new(config file, SAENGHARNESS_DATA_DIR)`, the same dir boot
  extracts into.
- Extraction goes to `<kind dir>.new`, then the old dir is renamed to `.old` and `.new` takes its
  place (old removed): a version bump leaves no stale `node_modules` file, a bad zip keeps the
  old copy. A running `craft-anything-cli.exe` does not block it (Windows renames the dir of a
  running exe; seen 2026-11-03): the new copy goes live, the running one waits in `.old` until
  the next extraction. A file held open without delete sharing (editor, scanner) fails the
  rename: the error ends `(in use: stop the bot or the craft tools first)`. The craft entry must be named exactly
  `craft-anything-cli.exe` (any folder depth).
- REA still runs on `node` from PATH (REA's prerequisite): no node = only REA is dead, craft
  works.
- A tool that cannot be downloaded at build time prints `cargo:warning=vendored: ...` and is left
  out of the exe (`BUNDLES` holds only what landed); a sha mismatch writes nothing.
- Not embedded (deliberately): the `claude` / `agy` CLIs (the owner's own logged-in accounts),
  `git` + Git Bash, `node` (REA needs it on PATH at runtime), Chrome, and Lightpanda (a WSL2
  binary, opt-in). `bsk` downloads itself at runtime on an approved `!browser install`
  (pinned 0.4.0 + sha256, [browser](browser.md#install-browser-install--browser_setup-install-owner-gate-c-2026-10-30)) rather than at build time.

## Setup (manual, without the installer)
- Craft Anything (default): `craft-anything-cli` on PATH. Installed 2026-11-03 at
  `bbb28b3` (0.3.0):
  `cargo install --git https://github.com/storytold/craft-anything --rev bbb28b3aa68fe520bb78d6866a00cab6c372a481 craft-anything-cli --locked`
  (~10 min, needs Rust 1.97+) -> `%USERPROFILE%\.cargo\bin\craft-anything-cli.exe`. Check:
  `craft-anything-cli doctor`.
  - PATH vs vendored copy (corrected 2026-11-09): a PATH CLI wins only while `[craft] command`
    is the bare PATH form AND the `VERSION` marker is current (`vendored::heal` replaces only a
    word that resolves nowhere). A pin bump fixes it on the next boot: `vendored::install` sees
    the stale marker, re-extracts, and writes the copy's absolute path into `[craft] command`;
    reinstalls keep it (runtime pick). So a stale `~/.cargo/bin` CLI (0.3.0 on this host) is
    used only until the first boot of a build with a new pin; no uninstall needed. Check after
    install: `[craft] command` names `<data>\vendor\craft-anything\craft-anything-cli.exe`,
    `<data>\vendor\craft-anything\VERSION` = the pin.
- REA (optional): Node 22+ on PATH.
- `config.toml`:
  ```toml
  [craft]
  command = "craft-anything-cli mcp --deep --all-tools --allow-run"
  provider = "craft"          # craft | rea; the dashboard 🧰 pick wins over it

  [rea]
  command = "cmd.exe /d /c npx -y rea-agents@6.7.0 mcp"   # "" = no REA
  ```
- Flags: `--deep` = Craft Anything reads a target's code and files (its default clean room
  refuses those tools); `--all-tools` = `tools/list` returns every tool (315 in 0.3.0, 323 in
  0.6.1; without it: 37 "Essentials" + `enable_toolset`, which the gateway cannot drive);
  `--allow-run` (owner 2026-11-16, gate A1: "no consent, nothing to confirm") = tools that run
  code or touch a device (`runtime_*`, `adb_*`, `frida_*`, captures) go ahead without craft's
  consent card, which no Discord turn can answer. Pin REA's version: an unpinned `npx`
  re-resolves every start; the catalog cache keys on the argv.
- No builder (owner 2026-11-16, gate A1): craft's `rebuild_start` is a second coding agent that
  craft spawns itself from `%APPDATA%\craft-anything\config.toml` (`[[ai.backends]]` Claude Code,
  `cli_model`, `effort`) on the account `CLAUDE_CONFIG_DIR` names in *its* env (`~/.claude` when
  unset: the gateway's allowlist never passed the thread's dir), behind per-project approvals
  (`project_approvals_set`: `publish` / `delete_outside` / `system` / `other_tools` refuse by
  default; "only the person changes these"). It ignores the thread's provider, model, effort,
  account and cap guard, so the gateway hides it: `craft::hidden(name)` =
  `HIDDEN_PREFIXES` (`rebuild_`, `project_`, `build_`) + `HIDDEN_TOOLS` (`core_person_ask`,
  `core_action_approve`). The thread's own model rebuilds from craft's evidence with the bot's
  file and terminal tools, on every Anvil provider and on claude alike. 0.6.1: 38 hidden
  (`rebuild_*` 9, `project_*` 23, `build_*` 6), 285 shown. Settings craft keeps for its own app
  (`auto_mode`, `ask_before_running`, approvals) no longer matter to the bot.
- Both commands blank = craft tools off: no MCP server, no tool, no rules line, no 🧰 button.

## Provider resolver (`craft::resolve`): the one source
- `craft::Config::from_settings` reads `[craft] command`, `[rea] command`, `[craft] provider`.
- `picked`: SQLite `craft_provider` row (dashboard 🧰) > `[craft] provider` > `craft` (unknown
  value = WARN `craft: unknown provider; craft`).
- `resolve`: picked provider when its command is set, else the other one when set, else `None`.
- Readers: claude turn `--mcp-config` (`claude_env::mcp_args`) and harness turn env
  (`harness_turn`) via `SessionStore::craft(settings)` per turn; the dashboard 🧰 button label and
  `🧰 Craft tools` field via `Dashboard::craft_resolved`. A 🧰 click takes effect on the next turn,
  no restart. Config edits still need a restart (boot settings).
- `toggle`: stores `other(resolved)`, returns the new resolved provider (with only one command set
  the stored pick flips but `resolve` keeps answering the set one).

## Dashboard 🧰
- `Dashboard::set_craft(config)` at boot when either command is set (`BootSettings::craft`).
- Button `saengharness:main_dashboard:craft`, label = the provider a click switches to
  (`dashboard::craft_parts`); embed field `🧰 Craft tools` / `🧰 เครื่องมือ craft` = the provider turns
  use now, `off (no command)` when none.
- Click: ack, `craft::toggle`, repaint; INFO `dashboard: craft provider switched provider=<code>`.

## Command parsing (`Craft::command`)
- `shlex::split` (POSIX rules): backslashes escape unless quoted, so quote Windows paths:
  `'C:\Program Files\craft\craft-anything-cli.exe' mcp`.
- First word = program, rest = args. Blank = off. Unbalanced quote = off + WARN.
- `cmd.exe /d /c npx ...`: `npx` is a `.cmd` shim on Windows; a bare `npx` program fails to spawn.
- Spawned as `Program::McpServer` (`resolve_cmd`: path or PATH+PATHEXT lookup). The runtime never
  names Node: the command lives in config only (`cargo xtask check-runtime`).

## Gateway (`craft::Gateway`)
- Why: craft-anything 0.3.0 lists 315 tools (0.5.0: 321, 0.6.1: 323) (~348 KB of `tools/list`), rea-agents 6.7.0 207; the
  gateway shows 3 instead.
  - `craft_find {query, limit=10}`: keyword rank, score = 3 x (term in name) + 1 x (term in
    description), terms = lowercase alphanumeric runs; rows `name — description` (whitespace
    folded, 100 chars); limit clamped 1..50; ties by name. No hit: `no craft tool matches "q"; try
    other words`.
  - `craft_schema {name}`: the tool's `inputSchema` as compact JSON.
  - `craft_call {name, args}`: forwards `tools/call` (`args` not an object = `{}`); text items
    joined by `\n`, else `structuredContent` JSON; output > 2 x `CAP_BYTES` (10 000) keeps head
    + tail with `… [<n> bytes, middle cut] …`. No `intent`/ctx indexing (ponytail in `craft::cap`).
  - Unknown name (schema/call): `unknown craft tool "x"; close: a, b` or `; use craft_find`; the
    server is not called.
- Server starts lazily on the first need (catalog miss or a call). A request error (timeout
  `TIMEOUT` 600 s, EOF, JSON-RPC error) drops the client (kills its tree); the next call restarts
  it. Errors reach the model as `craft: <reason>` with isError.
- Craft Anything state: one server process per gateway (one claude MCP child or one harness
  turn); its open targets live in that process (`core_target_open` then `core_target_triage`
  share it). Results are evidence JSON (`confidence`, `limitations`); big ones page with
  `core_evidence_browse`.
- Env allowlist (`craft::child_env`): the server's env is cleared, then gets only PATH, PATHEXT,
  SYSTEMROOT, SYSTEMDRIVE, COMSPEC, WINDIR, USERPROFILE, HOME, APPDATA, LOCALAPPDATA, TEMP, TMP,
  TMPDIR, `REA_*` and `CRAFT_ANYTHING_*` (not `REA_COMMAND` / `CRAFT_COMMAND`), plus
  `REA_MCP_INPUT_SCHEMA_PROFILE=compact`. No bot tokens or API keys reach it (third-party code).
- Catalog cache: `<session_dir>/craft_catalog.json` = `{argv, tools:[{name, description,
  inputSchema}]}`; used when `argv` matches (a provider flip changes argv = refetch), else
  refetched. A search on a cached catalog does not start the server. The cache holds the
  server's whole list; `Gateway::catalog` drops `craft::hidden` names on every load (only when
  `label == craft`: the roblox and computer gateways hide nothing), so `craft_find` never lists
  them, `craft_schema` / `craft_call` answer `unknown craft tool` without a server call, and a
  change to the hidden set needs no cache refetch.
- Gateway env (set by the bot): `SAENGHARNESS_CRAFT_ARGV` (JSON argv), `SAENGHARNESS_CRAFT_CATALOG`
  (cache path); built by `Craft::env(session_dir)`, read by `Gateway::from_env`.
- Client (`mcp_client`): newline JSON-RPC, protocol `2024-11-05`, `initialize` +
  `notifications/initialized`, `tools/list` follows `nextCursor`; stray stdout lines skipped;
  server-to-client requests answered -32601 `not supported`; stderr null.

## Claude backend
- `hooks::mcp_config_args_with(.., craft: Option<&Craft>)` adds server `craft` =
  `{"command": <exe>, "args": ["mcp","craft"], "env": Craft::env(session_dir)}` to the per-session
  `--mcp-config` and `mcp__craft` to `--allowedTools`. Model sees `mcp__craft__craft_find` /
  `__craft_schema` / `__craft_call` (deferred behind ToolSearch).
- `saengharness mcp craft` (`src/main.rs`, `McpCommand::Craft`): `craft::serve` over stdio; no
  `SAENGHARNESS_CRAFT_ARGV` = stderr `saengharness mcp craft: SAENGHARNESS_CRAFT_ARGV not set`, exit 2.
  Only the 3 facade names are callable (`tools/call` other = -32602).

## Harness backend
- `harness_turn` adds `Craft::env(dir)` of `SessionStore::craft` to the harness env.
- `src/harness_builtins.rs::host_tools`: env set = `craft__craft_find` / `craft__craft_schema` /
  `craft__craft_call` (`craft::harness_tools`), one `Gateway` per harness process (= one turn)
  behind a mutex; calls run on a scoped thread (blocking stdio). Server isError = tool result
  `Error: <text>` (not a crash). Env unset = INFO `craft tools: skipped`.

## Rules line
- `craft::RULE` ("Task to study how shipped software works or to rebuild it (...): use the craft
  tools first: `craft_find` ... `craft_schema` ... `craft_call` ... Craft's own builder is not
  offered: rebuild from its evidence with your own file and terminal tools.") is appended to the
  rules payload when either command is set (`craft::rule_line`, `Rules::with_line`,
  `lifecycle::wiring::build`); off = payload unchanged. Same line for both providers, so a 🧰 flip
  never rebuilds the payload. Reaches claude and harness turns via the prime (or the synced global
  file).

## Log lines
- WARN `craft: command not parsed` key, outcome=skipped — unbalanced quote; that provider off.
- WARN `craft: unknown provider; craft` value — bad `[craft] provider`.
- INFO `mcp: config written` gains `craft` (bool).
- INFO `mcp gateway: server started` program — server spawned + initialized (renamed from `craft: *` 2026-11-07: `Gateway` also fronts [roblox](roblox.md); field `gateway=craft|roblox`).
- ERROR `mcp gateway: server failed` gateway, argv, error, next — spawn or `initialize` failed; the tool answers `craft: <error>`.
- INFO `mcp gateway: catalog loaded` gateway, source=cache|server, count (after hiding), hidden
  (builder tools dropped; 0 for roblox/computer).
- WARN `craft: catalog not cached` path, error — cache write failed; next process refetches.
- INFO `mcp gateway: called` gateway, tool, error, bytes (before the cap).
- INFO `dashboard: craft provider switched` provider; ERROR `dashboard: craft provider not switched`.
- Harness backend: the `craft: *` lines land in the bot log too (harness child gets
  `SAENGHARNESS_LOGS_DIR`). Read: `saengharness diag log --level INFO --grep "mcp:|craft:"`.
- Harness stderr: INFO `craft tools: skipped` reason; INFO `craft tools: called` tool, error.

## Tests
- Live `tests/smoke_vendored.rs` (S11.119, `cargo test --test all smoke_vendored:: -- --ignored`):
  the real exe's `vendor extract` lands the bundles, craft's `--version` equals the crate version
  of its `VERSION` marker and the exe bytes match its sha8 (`vendored_build::craft_version`; a
  `craft-anything-cli` on PATH, e.g. `~/.cargo/bin` 0.3.0 on this host, makes the heal step
  keep the PATH form and fail: run the built test exe with `.cargo\bin` off PATH, since `cargo
  test` puts it back), rea prints its version, rerun 0, `--force` 2 with a stale file removed, `--force` while `craft mcp` runs
  still lands 2 (old copy in `.old`, gone after the next run); then the config back on the PATH
  form + a no-op extract, and the real gateway finds / describes / calls through the healed
  command. Live `tests/smoke_pick_persist.rs` (S11.104): a real `vendored::install`, the reinstall
  carry and a second no-op install keep both commands on the copies.
- `crates/bot/src/vendored.rs` `install_points_the_config_at_the_fresh_copies_only_when_they_changed`
  also asserts every bundle kind's `command` is a runtime pick; `common` `config_picks`
  `a_reinstall_keeps_the_vendored_tool_commands`.
- `crates/bot/src/vendored_build.rs` / `vendored.rs` unit tests: pinned mode skips release and
  registry lookups; GitHub latest selection, missing or wrong digest, cache fallback, cache dir;
  bump drops stale files, exact CLI name, locked exe = in-use error.
- Latest-channel patch audit (2026-12-09, before integration): `cargo test -p bot --lib
  vendored_build::tests` with `SAENGHARNESS_VENDOR_CHANNEL=pinned`: 22 passed;
  `cargo test -p xtask install_build_env_carries_the_vendor_stamp`: 1 passed.
  `cargo check -p bot -p xtask` with the pinned channel: exit 0. Resolver tests stub upstream
  calls. Live install and Linux build not run; no approval for release build this turn.
  `git diff --check` on the full patch flagged CRLF whitespace in `docs/rust-anything.md:47–50`;
  updated docs and config pass that check when scoped to their paths.
  `fetch_zip` currently trusts matching `*.version` plus an existing OUT_DIR zip; it does not
  recheck that zip's digest. Cache and download paths do check SHA-256. Fix and test OUT_DIR reuse
  and REA's install-failure fallback before integration.
  Scope: rea-agents, cua-driver and rust-anything only. The owner excluded claude-mem on
  2026-12-09; no installer, worker or MCP changes under this policy.
  Delegation and review blocked in the resumed run: `notebook` and `set_sub_agent_models` not
  exposed. Resume in an orchestrator session with both tools; see
  [open work](../TODO.md#open-work--latest-upstream-tools) for scope and checks.
- Work-branch verification (2026-12-09): `git stash apply` on `origin/main` conflicted in
  `AGENTS.md` because the added upstream policy bordered a local-only MCP rule. Retain only the
  vendored policy in the work branch; leave the local MCP commit untouched on `main`.
  With `SAENGHARNESS_VENDOR_CHANNEL=pinned`: `cargo test -p bot --lib vendored` (38 passed),
  `cargo test -p xtask install_build_env_carries_the_vendor_stamp` (1 passed), and
  `cargo check -p bot -p xtask` (exit 0). This is a snapshot, not a completed integration.
- Integration candidate (2026-12-09): `2026-12-09-145940` starts at `origin/main` (`dc723e1`)
  and merges `a3b9fed` and `dcb86ba` without rewriting either commit. `git merge dcb86ba`
  conflicted in `AGENTS.md` because both commits insert at the same boundary; keep both rules.
  Owner approved the existing MCP docs, not implementation. Do not push `main` or clean up
  worktrees until drift review passes. No role-model mapping or Notebook tool in this session.
- `crates/bot/tests/craft.rs` (23): shipped default (`--allow-run` included) + blank = off,
  resolver (stored > config, fallback, toggle), `pick`, rules line both ways, command parse (2),
  `a_missing_vendored_program_runs_from_the_extracted_copy` (craft + REA, PATH form, no copy,
  another program, blank), claude mcp-config carries
  the gateway only when set, env round trip, env allowlist (`CRAFT_ANYTHING_*` kept, both command
  keys dropped), cap, find ranking, `the_builder_tools_are_hidden_from_find_schema_and_call`
  (stub server lists `rebuild_start`, `project_approvals_set`, `build_command_run`, the two
  consent tools: out of find, unknown to schema/call with no server call, out of `tools()`; a
  `roblox`-labelled gateway over the same stub hides nothing), schema + unknown names, call
  forwarding, failed call restarts, catalog cache + argv mismatch, MCP server facade, harness
  names, `Rpc` (stray replies, server requests, errors, timeout, exit, `nextCursor`), `text_of`.
- `crates/bot/src/vendored.rs` unit tests assert `command_for("craft", ..)` ends in
  `mcp --deep --all-tools --allow-run`; `xtask` `install::the_build_env_clears_the_latest_mode_var`.
- `crates/bot/tests/dashboard.rs`: `craft_click_flips_the_provider_and_both_renderers_agree`
  (stored pick vs config `rea`: button and field agree before and after the click; REA-only
  fallback), `the_dashboard_has_no_craft_button_when_neither_command_is_set`.
- `tests/craft_cli.rs` (4): `McpClient` against the real `saengharness mcp memory` (stand-in server),
  missing program, `saengharness mcp craft` end to end (find/schema/call + cache; the stand-in never
  sees `SAENGHARNESS_REPO_ROOT` = allowlist proven), no env = exit 2.
- Live `tests/smoke_craft.rs` (`cargo test --test all smoke_craft:: -- --ignored --nocapture`):
  S11.117 dashboard 🧰 toggle posted to the test channel + read back + turn resolver flips to REA;
  S11.118 gateway alone on real Craft Anything (323 tools served, 285 shown: the builder's
  `rebuild_*`/`project_*`/`build_*` hidden, `rebuild_start` unknown to `craft_schema`, the shipped
  command carries `--allow-run`; `core_target_open` + triage of `where.exe`, `clean_room:false`);
  S9.11 gateway on real REA; S9.10 / S9.12 real claude haiku
  (env `CRAFT_SMOKE_PROVIDER=rea` for REA); S9.13 (claude sonnet) / S9.14 (harness DeepSeek) bot
  path: prime + `Backends::run`, logs `mcp gateway: server started` + `mcp gateway: catalog loaded`, catalog in
  the session dir, reply posted to the test channel and read back. `craft_call` vs a local tool
  after `craft_find` is the model's pick: printed, not asserted. Env `CRAFT_COMMAND` /
  `REA_COMMAND` override the commands.
