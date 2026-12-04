# Token efficiency P1.1: command filters (+ JSON-wrapped result fix)

Status: approved 2026-11-29, built (merge 2a18899; see As built). Parent: [token-efficiency](token-efficiency.md) §5 P1.1 (approved
2026-11-29). Feature doc: [efficiency](../efficiency.md).

## Goals
- G1: the P0 pipeline reaches real `run_terminal_command` / `task_output` / `code_search` output
  (today it does not, see Finding).
- G2: per-command filters for git status/diff/log, cargo build/check/clippy/test, pytest,
  npm/pnpm install, docker build, keyed on the call's `command`; every failure block kept whole;
  VCS-owner rule.
- G3: per-fixture floor of ≥20% tokens saved against the normalized input (git_diff ≥10%:
  lossless only); fixtures captured on this machine where the tool runs.

## Non-Goals
- JSON compaction (P1.2), the `glob` `files` array, Web/Mcp result unwrap, `cargo xtask
  efficiency` benchmark, auto-tuning (P2.8), `git show`, rewriting the command the model runs
  (rejected in the parent: a silent format change).

## Finding: P0 compaction never touches real exec/search results (confirmed)
- `run_terminal_command`, `task_output` and `code_search` return a JSON object such as
  `{"command":..,"stdout":"<text>","exitCode":N}` (`tools/terminal.rs` `obj` and the result at
  `run` end; `tools/background.rs:151`; `tools/search.rs:683`). The text is a JSON string:
  newline = `\n` escape, ESC = `\u001b`, CR = `\r` escape.
- `harness::efficiency::process` passes the whole string to `compact` (`efficiency.rs:211`).
  Normalize looks for byte 0x1b and real CR/LF; collapse and elide split on a real `\n`
  (`elide.rs:89`), so the text is one line, `lines.len() <= head + tail`, and every stage is a
  no-op. A stash would be a one-line JSON file `read_files offset/limit` cannot page.
- Live: every `SAENGHARNESS_EFFICIENCY` line under `<data>/sessions/**` since the P0 build: 45
  `run_terminal_command` + 12 `code_search` results, `stages: []` on all 57.
- P0 tests passed because `crates/harness/tests/efficiency.rs` `Canned` tools return plain text,
  not the real JSON shape.

## Design
### D1 Unwrap (harness; fixes G1)
- `process`: class Exec or Search and the output parses as a JSON object holding a string
  `stdout` → run `compact` on `stdout`, and separately on a string `stderr`, with the call's
  `command`; put each result back under its key; serialize with `serde_json::to_string`
  (workspace `preserve_order`: key order and the `obj()` byte form are kept). No stage kept on
  either field → return the original string (byte-identical; prefix stability C1).
- Stash = the raw field text (real lines), `hash12` of that text; the marker inside the JSON
  string names it. `raw` / `sent` stay token counts of the whole result string.
- Any other output (plain text, a JSON array, an `errorMessage` object without `stdout`) keeps
  today's whole-text path.
- Evidence ids unaffected: `with_evidence` reads stdout inside the tool, before `process`.

### D2 Command parse (`common::efficiency::filters`)
- Split on top-level `&&`, `||`, `;`; drop leading `cd` / `pushd` segments and leading
  `NAME=value` words. More than one segment left, or a `|` in it → no filter (the model already
  shaped the output). `2>&1` and other fd redirects are ignored.
- Program = basename of the first word, quotes stripped, lowercase, `.exe` / `.cmd` dropped
  (`"$USERPROFILE/.cargo/bin/cargo.exe" test` = `cargo test`); `python|python3|py -m pytest` =
  `pytest`. A program that is still a `$VAR` → no filter.
- Subcommand = first non-flag word after the program (git: skip `-C <dir>`, `-c <k=v>`,
  `--no-pager`; cargo: skip `+<toolchain>`).

### D3 VCS-owner rule (idea: lean-ctx `has_vcs_owner`)
- Program `git`, `gh`, `glab`, `hg`, `jj`: only its own VCS filter runs, never a build/test filter.
- Elide on such output runs in prefix mode (Search-style contiguous prefix plus count line), with
  no needle rescue, no `K more error lines` count, and no `needles_survive` check: a subject like
  `fix: error in parser` is not an error line.

### D4 Filters (Stage `Filter`, after Normalize, before Collapse; Exec only)
| filter | matches | keeps | drops | lossy |
|---|---|---|---|---|
| git_status | `git status` without `-s` / `--short` / `--porcelain` | every branch and file line | `(use "git ...")` and `(create/copy files ...)` hint lines, blank lines | no |
| git_diff | `git diff` patch (not `--stat` / `--name-only` / `--name-status` / `--numstat`) | `diff --git` lines, every hunk header and body line, `new file` / `deleted file` / `rename` / `similarity` / `mode` lines, `/dev/null` sides | `index <a>..<b>` lines; `--- a/<p>` and `+++ b/<p>` when `<p>` equals the `diff --git` path | no |
| git_log | `git log` in the default format (no `--oneline` / `--format` / `--pretty` / `-p` / `--stat` / `--graph`) | one line per commit `<hash12> <YYYY-MM-DD> <author name>: <subject>`, body lines indented, `Merge:` parents | author email, date time and zone, hash tail, blank lines, `Signed-off-by` / `Co-authored-by` trailers | yes |
| cargo_build | `cargo build|b|check|c|clippy` | every `warning` / `error` block whole (header line through the blank line that ends it), `Finished`, `error: could not compile`, `generated N warnings` | `Compiling`, `Checking`, `Downloaded`, `Downloading`, `Updating`, `Locking`, `Adding`, `Blocking waiting` lines | yes |
| cargo_test | `cargo test|t` | `Running <path>` and `Doc-tests` lines, every `test` line not ending `... ok`, the `failures:` sections whole, every `---- <name> stdout ----` block whole, `test result:` lines, compile `warning` / `error` blocks whole | the cargo_build progress lines, `running N tests`, `test <name> ... ok` | yes |
| pytest | `pytest` | `collected` line, FAILURES / ERRORS sections whole, `short test summary info` section, the final `=== ... ===` result line, progress lines holding `F` or `E` | header lines (`platform`, `rootdir`, `plugins`, `cachedir`, `configfile`), `PASSED` lines (`-v`), all-pass progress lines | yes |
| npm_install | `npm install|i|ci|add`, `pnpm install|i|add` | `npm ERR!` / `ERR_PNPM` blocks whole, `added / removed / changed N packages`, `Packages: +N`, `Done in`, audit summary, `npm WARN` lines other than deprecated | `npm notice`, funding lines, pnpm `Progress:` lines but the last, `+` / `-` bars, `npm WARN deprecated` lines (count kept in the marker) | yes |
| docker_build | `docker build`, `docker buildx build` | step header lines `#N [i/n] ...`, `#N CACHED`, `#N DONE`, every line of a step with `#N ERROR`, the `ERROR: failed to solve` block and its `------` excerpt box | output lines of steps that ended `DONE`, `[internal] load ...` and `transferring` lines, `sha256:` progress | yes |

- A lossy filter makes `compact` store the raw text in the stash (same `hash12` as Elide: one
  file per raw text) and append `[filter <name>: N lines not shown; full output:
  <stash>/<hash12>.log]`. A lossless filter writes no stash and no marker.
- Guard per filter: never_worse && pays; non-VCS filters also needles_survive (every needle line
  of the filter input is in its output). A filter that fails its guard or does not recognise the
  shape (a `cargo test` that died before `running`) leaves the text unchanged; Collapse and Elide
  still run.
- Stage label in `StageReport` and in `SAENGHARNESS_EFFICIENCY.stages`: `filter:<name>`.
- Elide after a filter: a filter marker is not an elide marker, so Elide may still cut a long
  filtered text; its marker names the same stash file.
- Deterministic and idempotent: the filter of a filter output is a no-op.

### D5 Config
- `[efficiency] command_filters = true` (`keys::EFFICIENCY_COMMAND_FILTERS`), env
  `SAENGHARNESS_EFFICIENCY_COMMAND_FILTERS` (`bot::harness::efficiency_env`,
  `harness::efficiency::COMMAND_FILTERS_ENV`), `common::efficiency::Config.filters`.

### Licenses
- Ideas only, no code copied: rtk CLI filter shapes (Apache-2.0, `src/cmds/{git,rust,python,js}`)
  and lean-ctx `has_vcs_owner` (Apache-2.0), listed in `docs/third-party-notices.md` "Token-efficiency
  pipeline ideas (no code copied)". Never the rtk engine/proxy (BUSL-1.1).

## Implementation plan (one coder, one branch, in order)
1. Unwrap (D1): `crates/harness/src/efficiency.rs`. Tests in `crates/harness/tests/efficiency.rs`:
   a real-shape `{"command","stdout","exitCode"}` result above `elide_tokens` is elided inside
   `stdout`, the stash file holds the raw lines, other keys and their order unchanged; `\u001b`
   ANSI stripped; nothing to do = byte-identical; `code_search` real shape gets the prefix cut;
   `stderr` compacted on its own; plain-text output keeps today's path.
2. Parse + VCS rule (D2, D3): `crates/common/src/efficiency/filters/mod.rs`, `elide.rs` (prefix
   mode), `mod.rs` (`Stage::Filter`, `Config.filters`, stage order). Tests in
   `crates/common/tests/efficiency.rs`: parse table (cd chains, pipes, quoted cargo path,
   `python -m pytest`, `$C`), a `git log` with an `error:` subject elided prefix-only, no rescue.
3. Filters (D4): `crates/common/src/efficiency/filters/{git,cargo,pytest,npm,docker}.rs`; fixtures
   in `crates/common/tests/fixtures/efficiency/` captured on this machine where the tool runs (git,
   cargo, pytest, npm; docker if Rancher Desktop answers, else hand-written in BuildKit shape),
   redacted, one README row each. Tests: per fixture saved ≥20% (git_diff ≥10%), every failure
   block of the fixture present verbatim, lossy = stash + marker, lossless = no marker,
   idempotent, unrecognised shape unchanged.
4. Wiring (D5): `crates/harness/src/efficiency.rs` (env, stage label), `crates/bot/src/harness.rs`,
   `crates/common/src/config/keys.rs`, `config.example.toml`. Tests:
   `bot/backends::efficiency_settings_reach_the_harness_env`, harness config parse.
5. Docs: `docs/efficiency.md` (Filters section, unwrap under Wiring), `docs/config.md`,
   `docs/third-party-notices.md`, fixture README.

## As built (orchestrator, 2026-11-29)
- VCS flag for Elide reads the raw command whatever `command_filters` is (D3 holds with filters off).
- `python` / `npm` matched as phrases (`python -m pytest`, `npm install`) for `check-runtime`;
  `python3|py -m pytest`, `npm i|ci|add`, `pnpm install|i|add` still select their filter.
- Existing `npm_install.txt` saves 11% (floor 10%): its `npm http fetch` lines are not D4 noise.
  Existing `cargo_build_error.txt` stays whole (fails `pays`), pinned by a test.
- Loop guard reads `exitCode` from the raw result (`run.rs` before `process`).
- Fixtures: git_status, git_diff, git_log, cargo_test_pass, cargo_clippy_warn are real captures;
  cargo_build_deps_error, pytest_*, npm_install_*, pnpm_install, docker_build_error hand-written in
  the real shape (no install, no network). The fixture README line 1 names the real captures (fixed
  in the main catch-up merge, d4e3f02).
- Beyond D4 (narrow only): git_log keeps the ref decoration (`(HEAD -> main)`); docker also drops
  `resolve` / `extracting` lines; pytest also drops `testpaths:`; `parse` treats a newline as a
  separator and returns no filter for subshells, `&` and `$(..)`; `select` skips more git flags
  (`--shortstat`, `--summary`, `--check`, `--raw`, `--compact-summary`, log `--patch` / `--name-only`).
- Known risk: the VCS prefix elide also applies to a long `git commit` / `git push` hook failure
  (errors at the tail are cut; the stash keeps them).

## Verification
- `cargo test -p common --test all efficiency`
- `cargo test -p harness --test all efficiency`, `cargo test -p harness --test all agent_loop`
- `cargo test -p bot --test all backends`
- `cargo xtask check-config`, gate on commit.
- Live (manual, after the next build): `SAENGHARNESS_EFFICIENCY` lines of exec results show
  `normalize` / `filter:*` stages and `sent < raw`.
