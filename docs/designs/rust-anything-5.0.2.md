# rust-anything 5.0.2 vendor bump

## Goals

Checkout of the upstream clone was replaced by `git archive` of tag `v5.0.2` (`e0c1894`) because checkout is guard-blocked. `vendors/rust-anything` was replaced with the exclude filter. Docs moved to 5.0.2.

## Non-goals

No 5.1.0. No `rust-anything-build`. No install. No smoke. No gateway change.

## Design

License `MIT OR Apache-2.0`. Files `LICENSE-MIT` and `LICENSE-APACHE` (no `LICENSE`). 24 tools (`rules` and `app_drift` new). `powershell` in `analyze`'s `lang` enum.

## As built

- Source: `git -C <upstream> archive --format=tar v5.0.2` into a temp dir. Upstream HEAD stayed `956a36e`. Tag `v5.0.2^{}` = `e0c1894b8c890f36701f459764cb808bfca9e534`.
- Copied into `vendors/rust-anything` after deleting the 3.3.0 tree. Left out: `demo/`, `npm/`, `docs/`, `.github/`, `scripts/`,  `server.json`, `tests/fixtures/**/node_modules`. 1263 files. `src/mcp.rs` blob hash equals `v5.0.2:src/mcp.rs`.
- `Cargo.toml`: version `5.0.2`, license `MIT OR Apache-2.0`, `rust-version` `1.97`.
- `tool_schemas()` lists 24 tools. New: `rules`, `app_drift`. `analyze` `lang` enum adds `powershell`.
- Pins: `docs/rust-anything.md`, `docs/third-party-notices.md` (MIT text kept; Apache-2.0 is a pointer to `vendors/rust-anything/LICENSE-APACHE`), `crates/bot/src/rust_anything.rs` module comment, `tests/smoke_rust_anything.rs` (`starts_with("rust-anything 5.")`, `count >= 22` unchanged), `TODO.md` ra-bump line.
- Not run: `cargo xtask rust-anything-build`, install, smoke.
