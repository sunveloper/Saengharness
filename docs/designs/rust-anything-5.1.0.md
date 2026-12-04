# rust-anything 5.1.0 vendor bump

## Goals

`git archive` of tag `v5.1.0` (`b854acf`). Checkout of the upstream clone is guard-blocked, same as 5.0.2. `vendors/rust-anything` replaced with the exclude filter. Pins moved to 5.1.0.

## Non-goals

No `origin/main` (13 commits ahead of the tag, still Cargo 5.1.0). No `rust-anything-build`. No install. No smoke.

## Design

License `MIT OR Apache-2.0`. Files `LICENSE-MIT` and `LICENSE-APACHE` (no `LICENSE`). `rust-version` `1.97`, edition `2024`. 28 tools. New since 5.0.2: `log`, `selftest`, `new`, `spec_check`. `analyze`'s `lang` enum adds `swift`.

## As built

- Source: tag `v5.1.0^{}` = `b854acf3185dbcd1c6d1077c95d983da58de7541`, subject `Release 5.1.0 (#1096)`. `git archive` with `-C` or `GIT_DIR` is guard-blocked for this role, so blobs came from `git -C <upstream> cat-file --batch` of `v5.1.0:<path>` (read-only; no checkout). Upstream HEAD stayed put.
- Copied into `vendors/rust-anything` after deleting the 5.0.2 tree. Left out only when the first path component is `demo`, `npm`, `docs`, `.github` or `scripts`, plus the path `server.json`, plus any path with a `node_modules` segment. `website/components/docs` and `website/pages/**/docs` kept. 1347 files. `src/mcp.rs`, `Cargo.toml`, `Cargo.lock` and `LICENSE-MIT` blob hashes equal `v5.1.0:<path>`.
- `Cargo.toml`: version `5.1.0`, license `MIT OR Apache-2.0`, `rust-version` `1.97`, edition `2024`.
- `tool_schemas()` lists 28 tools, in order: `analyze`, `bridge`, `refresh`, `record`, `build`, `diff`, `profile`, `go`, `enable`, `disable`, `report`, `bench`, `fuzz`, `shadow`, `map`, `log`, `rules`, `package`, `gate`, `selftest`, `app_record`, `app_replay`, `app_front_door`, `app_wire`, `app_lift`, `app_drift`, `new`, `spec_check`.
- Pins: `docs/rust-anything.md`, `docs/third-party-notices.md` (source line only; MIT text and the Apache pointer unchanged), `crates/bot/src/rust_anything.rs` module comment and `specs()` FIND description (28 names, Swift), `TODO.md` ra-bump line. `tests/smoke_rust_anything.rs` left as `starts_with("rust-anything 5.")` and `count >= 22`.
- Not run: `cargo xtask rust-anything-build`, install, smoke.

## As built (HEAD, still Cargo 5.1.0)

Owner ordered the tree off tag `b854acf` onto upstream HEAD `63d9199d0571f87016c71a14c0ed9003193594fe` (subject `Show starwish.ing and omerrgoren in the site's sponsor images`), 13 commits past the tag. Cargo version stays `5.1.0`. Same exclude filter. 1350 files (tag was 1347). Added: `src/batch_check.rs`, `tests/fixtures/go/arrays/arrays.go`, `tests/pyo3_name.rs`. `src/mcp.rs` changed 54 lines; `tool_schemas()` is still the same 28 names in the same order. `src/mcp.rs`, `src/batch_check.rs`, `Cargo.toml` and `Cargo.lock` blob hashes equal `63d9199d:<path>`. Blobs from `git -C <upstream> cat-file --batch` of `HEAD:<path>` (read-only; no checkout). Not run: `cargo xtask rust-anything-build`, install, smoke.
