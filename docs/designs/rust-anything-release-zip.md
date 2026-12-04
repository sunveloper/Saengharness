# rust-anything: pinned release zip instead of vendored source

Owner 2026-12-04: stop building `vendors/rust-anything` locally; fetch the upstream binary at build
time like the other vendored tools and delete the `vendors/rust-anything` tree.

## Goals
- `vendors/rust-anything/` (1350 tracked files, 14 MB) gone; root `Cargo.toml` `exclude` entry gone.
- Build time: `build.rs` / `vendored_build` downloads the pinned upstream Windows x64 release zip
  (`rust-anything-v5.1.1-x86_64-pc-windows-msvc.zip`, sha256
  `cc363391d5f7bc785cc06431e7f2dfa38e08fa8c63a25be960963d62ccf65ee9`, 8.9 MB) exactly as
  `PINNED_CUA` does: sha256 checked, cached in the vendored cache, zipped as bundle kind
  `rust-anything`. Version 5.1.0 -> 5.1.1 (upstream tag `v5.1.1`, 2026-12-02).
- Runtime unchanged: `vendored::install` extracts `rust-anything.exe` to
  `<data>\vendor\rust-anything\`, `[rust_anything] command = '<exe>' mcp`, the `rust__*` gateway
  three, `heal`, config key, tests in `crates/bot/tests/rust_anything.rs`.
- `cargo xtask rust-anything-build` removed (task list, `craft_build::RUST_ANYTHING`, its test,
  `install.rs` step, docs).

## Non-Goals
- No npm path (`npm i -g rust-anything` ships 210 MB with all 5 platform binaries; the release zip is
  the same exe at 8.9 MB and needs no node at build time). REA keeps its npm flow.
- No latest mode: always the pin, like cua. A bump = edit the pin tuple + the docs.
- No change to the craft build, cua, rea, or the Linux install (rust-anything was Windows-only here).

## Design
- `crates/bot/src/vendored_build.rs`: `PINNED_RUST_ANYTHING: (&str, &str, &str)` =
  (`"5.1.1"`, release URL, sha256). `build()` calls `fetch_zip("rust-anything", ...)` in place of
  `built_cli(.., "rust-anything", RUST_ANYTHING_BUILT_DIR, RUST_ANYTHING_EXE)`; delete
  `RUST_ANYTHING_BUILT_DIR`; `built_cli` loses its `kind` match (craft only). Warning text on a miss:
  `cargo:warning=vendored: rust-anything: <reason>`.
- `crates/bot/src/vendored.rs::extract`: the release zip wraps the exe in a version folder
  (`rust-anything-v5.1.1-x86_64-pc-windows-msvc/rust-anything.exe` + CHANGELOG/LICENSE/README): land
  only the file named `RUST_ANYTHING_EXE` as `rust-anything.exe`, same rule as craft's.
- `xtask`: drop `rust-anything-build` from `TASKS` and the dispatch, `craft_build::RUST_ANYTHING`,
  `run_rust_anything`, the bare-package version reader if craft no longer needs it, the
  `rust_anything_builds_its_package_into_its_own_cache_dir` test; `install.rs` loses the
  `rust-anything-build` step and its `--dry-run` line.
- Root `Cargo.toml`: remove `exclude = ["vendors/rust-anything"]` and its comment.
- Delete `vendors/rust-anything/` (git rm -r).
- Docs: `docs/rust-anything.md` (header version/commit, § Vendoring rewritten: pin, URL, sha,
  bump procedure), `docs/dev-scripts.md` (remove the `rust-anything-build` bullets, install step
  text), `docs/third-party-notices.md` (source = release `v5.1.1`, used as the downloaded binary;
  licence texts stay in `docs/licenses/`), `docs/smoke-checks.md` S10.35 wording if it names the
  rust-anything build, `config.example.toml` `[rust_anything]` comment ("built from
  vendors/rust-anything" -> "pinned upstream release"),
  `docs/designs/rust-anything-5.1.0.md` left as history.

## Implementation plan
1. `vendored_build.rs`: pin tuple + `fetch_zip`; tests: adapt
   `rust_anything_zips_its_built_cli_and_names_its_xtask_when_absent` into
   `rust_anything_pin_lands_sha_checked` (fake fetch returning a zip with the versioned folder; a
   wrong sha is refused), keep `build_keeps_the_tools_that_landed_and_warns_on_the_rest` passing.
2. `vendored.rs`: extract rule for the versioned folder; test
   `rust_anything_extracts_and_its_command_runs_its_mcp_server` feeds a zip with the folder.
3. xtask + `Cargo.toml` + `install.rs`; `git rm -r vendors/rust-anything`.
4. Docs + `config.example.toml` comment.

## Verification
- `cargo test -p bot vendored` (both modules' unit tests), `cargo test -p xtask craft_build`,
  `cargo test -p bot --test all rust_anything`.
- `cargo xtask check-config`.
- `cargo build -p bot` once (owner allowed builds this turn): the build script fetches the zip and
  prints no `cargo:warning=vendored: rust-anything` line.
