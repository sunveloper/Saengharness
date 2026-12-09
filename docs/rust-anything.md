# rust-anything (🦀 `rust__*`, base tool of every Anvil thread)

Owner 2026-11-18 (gate A: craft-style gateway, Anvil only); release `v5.1.1` binary since
2026-12-04 (was vendored source 5.1.0 built locally). Port code to Rust and prove the port
behaves like the original (Node/TS, Python, C, Go, Ruby, Java, Kotlin, PHP, C#, PowerShell, Swift).
Upstream `https://github.com/erkamyaman/rust-anything` 5.1.1 (MIT OR Apache-2.0), the downloaded
release exe (no vendored source; see Vendoring). It does not translate code: it records
the original, scaffolds bridges, and checks the Rust the model writes (`gate` = done).

## Where
- `crates/bot/src/rust_anything.rs`: `argv` (config + `vendored::heal`), `turn_env`, `child_env`,
  `from_env`, `spawning`, `specs` (the gateway three), `run`.
- Adapter: `rust_anything_tools` in `src/harness_builtins.rs` (one `craft::Gateway` behind a mutex,
  `McpHostTool`, label `rust`); main agent only (`agents::nested()` = none).
- Turn env: `harness_turn` adds `turn_env` to every Anvil turn (no `!tool on`, no consent card),
  like [computer](computer.md). Blank command = INFO `rust-anything: no command; no tool this turn`.
- Gateway: `craft::Gateway` with `.with_label("rust", "rust__find")`
  ([craft § gateway](craft.md#gateway-craftgateway)): find rank, schema, unknown-name hint,
  lazy start, restart after a failed request, `TIMEOUT` 600 s per request, output cap. No hidden
  tools.
- Claude backend: not wired (owner gate A: Anvil only). No rules line: the payload reaches claude
  turns too; the workflow sits in `rust__find`'s description.

## Tools the model sees
- `rust__find {query, limit=10}`, `rust__schema {name}`, `rust__call {name, args}`.
- Server tools (28 tools, the exe's `tools/list`; the 5.0.2 exe's was 24):
  `analyze`, `bridge`, `refresh`, `record`, `build`, `diff`, `profile`, `go`, `enable`, `disable`,
  `report`, `bench`, `fuzz`, `shadow`, `map`, `log`, `rules`, `package`, `gate`, `selftest`,
  `app_record`, `app_replay`, `app_front_door`, `app_wire`, `app_lift`, `app_drift`, `new`,
  `spec_check`. New since 5.0.2: `log`, `selftest`, `new`, `spec_check`. `analyze`'s `lang` enum
  adds `swift`. Paths in `args` must be absolute (the server's cwd is the bot's, not the thread's).
- `build` / `bench` / `gate` run `cargo` and may take minutes; a request over 600 s drops the
  server (next call restarts it).

## Config
- `[rust_anything] command` (`keys::RUST_ANYTHING_COMMAND`), default `rust-anything mcp`; `""` =
  no tool. A runtime pick (`picks::RUNTIME_PICKS`): the first boot rewrites it to the extracted
  copy and a reinstall keeps it. A PATH form that resolves nowhere heals to the extracted copy
  (INFO `rust-anything: vendored copy used`).
- Child env (`child_env`): `craft::ENV_ALLOW` + `CARGO_HOME`, `RUSTUP_HOME`, `JAVA_HOME`,
  `GOPATH`, `GOROOT`, `GOCACHE`, `GOMODCACHE` + `RUST_ANYTHING_*` (not the command key). No bot
  tokens or API keys.

## Vendoring
- No vendored source (owner 2026-12-04, [design](designs/rust-anything-release-zip.md); the source tree and its
  build task were removed). `crates/bot/build.rs` downloads the upstream Windows x64
  release zip of `releases/latest` (owner 2026-12-09; 5.2.0 on that day), sha256 = the asset's
  `digest`; fallback newest cached zip, else the pin; `SAENGHARNESS_VENDOR_CHANNEL=pinned` forces the
  pin ([craft](craft.md#vendored-tools)).
- Pin (fallback): `vendored_build::PINNED_RUST_ANYTHING` = (`5.1.1`,
  `https://github.com/erkamyaman/rust-anything/releases/download/v5.1.1/rust-anything-v5.1.1-x86_64-pc-windows-msvc.zip`,
  sha256 `cc363391d5f7bc785cc06431e7f2dfa38e08fa8c63a25be960963d62ccf65ee9`, 8.9 MB). A wrong sha =
  `cargo:warning=vendored: rust-anything: <url>: sha256 <got>, release says <sha>` and the exe ships without it.
- Cache: `<LOCALAPPDATA>\Saengharnessendored-cacheust-anything-5.1.1-<sha>.zip` (sha re-checked on
  each use), zipped into the exe as bundle kind `rust-anything` (`vendored_build::fetch_zip`).
- Bump: edit `PINNED_RUST_ANYTHING` (version, URL, sha256 from the release's checksums), the version in
  this page's header and `third-party-notices.md` (§ rust-anything), then `cargo test -p bot --lib vendored`.
- Extraction: the zip wraps files in `rust-anything-v<ver>-x86_64-pc-windows-msvc/` (CHANGELOG.md,
  LICENSE-*, README.md, rust-anything.exe). `vendored::extract` lands only the entry named
  `rust-anything.exe`, at the extraction root (same rule as craft's exe).
- Boot: `vendored::install` extracts to `<data>endorust-anythingust-anything.exe` and writes
  `[rust_anything] command = '<exe>' mcp`. By hand: `saengharness vendor extract`.
- Earlier: 1.4.0 .. 5.1.0 were vendored source built by the xtask (history: `designs/rust-anything-5.1.0.md`).

## Logs
- INFO `mcp gateway: server started` gateway=rust, program; ERROR `mcp gateway: server failed`.
- INFO `mcp gateway: catalog loaded` gateway=rust, source=cache|server, count.
- ERROR `rust-anything: call failed` target, error, next; `rust-anything: command not parsed`;
  `rust-anything: argv env unparsable`.
- Harness stderr: INFO `rust tools: offered` tools; INFO `rust tools: called` tool, error.

## Tests
- `crates/bot/tests/rust_anything.rs`: config split, turn env round trip, child env allowlist,
  specs, find/schema/call against a stub, unknown name, dead server.
- `crates/bot/tests/backends.rs::harness_turn_carries_rust_anything_without_any_unlock`.
- `src/harness_builtins.rs::rust_anything_tools_offer_the_gateway_three_and_skip_sub_agents`.
- `bot` lib `vendored::rust_anything_extracts_and_its_command_runs_its_mcp_server`,
  `vendored_build::rust_anything_pin_lands_sha_checked`.
- Live S11.190 `tests/smoke_rust_anything.rs`
  (`cargo test --test all smoke_rust_anything:: -- --ignored --nocapture`, `.cargo\bin` off PATH).
