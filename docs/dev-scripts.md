# Dev scripts — `cargo xtask <task>`, `saengharness diag <task>`

- Tasks: `test`, `test-bot`, `changes`, `check-runtime`,
  `check-smoke`, `check-tests`, `check-branch`, `check-push`, `merge`, [`worktree`](#worktree), `config-set`, `craft-build`, `disk`, `smoke`, `soak`, `install` (`xtask/src/<task>.rs`). Any other name exits 2 with
  `xtask: unknown task "<task>"; tasks: <list>`. `deploy` does not exist yet.
- Run from the repo root: `cargo xtask <task> [options]` (alias in `.cargo/config.toml`:
  `run --quiet --package xtask --`). cargo by full path `%USERPROFILE%\.cargo\bin\cargo.exe` until
  the hosting bot restarts with the new PATH (AGENTS.md).
- The checked repo is the checkout whose `xtask/` was built (parent of `CARGO_MANIFEST_DIR`), not
  the cwd: a worktree checks itself. Exception: `check-smoke`, `check-branch`, `check-push` check the cwd's git repo. Nested cargo runs (`test`)
  use env `CARGO` (set by `cargo run`), else `cargo` from PATH.
- Every task prints only decisive lines. Exit 0 pass; 1 rule failure, one stdout line per
  failure; 2 usage or setup error, one stderr line `xtask <task>: <reason>`. Exception: `changes`
  exits 0 even when it warns; `test-bot` exits with the bot's code.
- No `--help` anywhere: `xtask test: unknown option "--help"`, exit 2; usage is this page. No
  task: `xtask: unknown task ""; tasks: test, test-bot, changes, clippy-new, gate, check-runtime, check-smoke, check-branch, check-push, merge, smoke, …`,
  exit 2. Option values: `xtask smoke: --through needs a value`,
  `xtask smoke: --through needs M<n>, got "3"`.
- Failure line = `<file>:<line>: <reason>`; `<file>` is repo-relative with `/`
  (`docs/smoke-checks.md`), or the full path for a file outside the repo.
- Examples marked (real): actual run output, 2026-10-20.
- Each task gets a usage/options/output/exit-code section here in the commit that implements it.
- Ops tasks on the built bot: `saengharness diag <task>` ([diag log](#saengharness-diag-log),
  [diag job](#saengharness-diag-job), [diag thread](#saengharness-diag-thread),
  [diag feature](#saengharness-diag-feature), [diag usage](feature-usage.md#report),
  [diag tokens](token-usage.md#report--botusage_report), [diag handoff-usage](claude.md#handoff-usage)); the rules
  above are xtask's (diag has clap `--help`, errors `error: <reason>`, exit 1).
- Live smoke tests (real CLI, real account, `#[ignore]`, never in `test --all`; run together by
  [smoke](#smoke)): [smoke-memory](#smoke-memory), [smoke-memory-ui](#smoke-memory-ui),
  [smoke-memory-feed](#smoke-memory-feed), [smoke-git-hooks](#smoke-git-hooks),
  [smoke-gate-timing](#smoke-gate-timing), [smoke-install](#smoke-install).
- Agent shell trap: [Gotchas](#gotchas) (run a script by absolute path, never bare `name.cmd`).

## Checkbox rows (smoke-checks)
- Row = line starting at column 0 with `- [ ] ` (unticked) or `- [x] ` / `- [X] ` (ticked). Not
  rows: indented boxes, `- [link](url)`, prose, lines inside ``` fences.
- Malformed rows fail: `- []` (``empty checkbox `[]`, use `[ ]` or `[x]` ``), `- [-]`
  (`checkbox mark '-' is not ' ' or 'x'`), `- [x]a` (``checkbox needs a space after `]` ``).
- Section = title of the last `## ` heading, matched exactly (`## Open`, not `## Open items`);
  `###` and deeper keep it, `# ` clears it. Fields are trimmed; CRLF is fine.

## test
```
cargo xtask test                        # packages the uncommitted changes touch
cargo xtask test -- <cargo test args>   # e.g. -- <name filter>, -- --nocapture
cargo xtask test --all                  # whole workspace
```
- `--all` = full workspace suite: only once at the end of each milestone, foreground.
- Runs the [disk](#disk) guard before cargo (exit 2 with its reason when the drive stays under
  the floor).
- Paths: `git status --porcelain=v1 -z --untracked-files=all` (staged, unstaged, untracked,
  deleted; renames give both sides). Selection, one `cargo test` run:
  - root `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` or `.cargo/**`: `--workspace`
  - `crates/<n>/<path>`: `-p <n>`, only while `crates/<n>/Cargo.toml` exists (a deleted crate is
    skipped; `crates/README.md` is ignored)
  - `src/**`, `tests/**`: `-p saengharness`; `xtask/**`: `-p xtask`
  - anything else (`docs/`, `README.md`, `TODO.md`) is ignored; nothing selected prints
    `no changed Rust paths`, exit 0
- Runs `cargo test <selection> --no-fail-fast <args after -->`, color off, stdout and stderr
  merged.
- Output, in order:
  - `running: cargo test -p common -p xtask --no-fail-fast`
  - per failing test, in run order: `FAILED <name>: <panic message> (<file:line:col>)`; no panic
    line: `FAILED <name>: <first line of its stdout block>`; empty block: `FAILED <name>`
  - cargo failed with no `FAILED` line: `cargo failed: <first error>`
  - totals summed over every `test result:` line:
    `<p> passed, <f> failed, <i> ignored; tests <s.ss>s, wall <w.w>s`
  - no `test result:` line at all (build error): `no cargo test summary line — first error: <line>`
    and no totals
  - first error = first output line starting `error`, else the last non-empty line
- Examples (unit tests, `xtask/src/test_task.rs`):
  - ``FAILED tests::b: assertion `left == right` failed (crates/bot/src/lib.rs:10:9)``
  - `FAILED tests::d: note: test did not panic as expected`
  - `6 passed, 3 failed, 1 ignored; tests 0.12s, wall 1.5s`
  - ``no cargo test summary line — first error: error[E0425]: cannot find value `x` in this scope``
  - ``cargo failed: error: test failed, to rerun pass `-p bot --lib` ``
- Exit: 0 cargo passed or nothing selected; 1 cargo failed (a test or the build); 2
  `unknown option "<x>" (cargo args go after --)`, git failure, cargo not runnable.
- Gotcha: selection is per package, so one edited file reruns every test target of its crate;
  narrow with a name filter after `--`. A `Cargo.lock` change runs the whole workspace.
- Takes no file or node-id arguments.

## changes
```
cargo xtask changes
```
- Read-only. No options. Reads `git status --porcelain=v1 -z --untracked-files=all` (staged,
  unstaged, untracked, deleted, both sides of a rename), then the staged blob of each
  `config*.toml`.
- Output, in order:
  - nothing changed: `no uncommitted changes` (real)
  - one line per group, sorted: `<group> (<n>): <names>`; group = `crates/<name>`, else the top
    dir, else `(root)`; names relative to the group, sorted, the first 8 then `+<n> more`
    (unit tests): `(root) (1): README.md`, `crates/bot (2): Cargo.toml, src/a.rs`,
    `docs (1): config.md`, `tests (9): t1.rs, t2.rs, t3.rs, t4.rs, t5.rs, t6.rs, t7.rs, t8.rs, +1 more`
  - doc-rule warnings:
    - `⚠ code changed but no docs/ page or README.md touched — docs ship in the same change`
      (a path under `crates/`, `src/`, `xtask/` or `tests/`, none under `docs/`, no `README.md`)
    - `⚠ config.example.toml changed — update config.toml and .dev/config.toml too (gitignored, never staged)`
    - `⚠ xtask/ changed but docs/dev-scripts.md not touched — document usage, options, output and exit code`
  - per staged secret line:
    `⚠⚠ SECRET staged in <path>:<line>: <what> — unstage it, never commit a secret`;
    `<what>` = `key <section.key>` or `secret-shaped text outside a key`; never the value
- Secret scan: staged (`git diff --cached --diff-filter=ACMR`) files whose name starts `config`
  and ends `.toml`, any dir (`Cargo.toml` does not match). A line is a secret when:
  - its key's last segment, uppercased, contains `TOKEN`, `KEY`, `SECRET`, `PASSWORD` or
    `WEBHOOK`, and the value is a one-line quoted string that is not a placeholder; or
  - the line, comments included, holds a Discord webhook URL
    (`discord[app].com/api/[v<n>/]webhooks/<digits>/<token>`), a bot-token shape
    (`<23-28>.<6-7>.<27+>` chars) or `sk-` at a word start plus 20+ token chars
  - placeholder (case-insensitive): empty, one repeated char, holds both `<` and `>`, or holds
    `your`, `changeme`, `change-me`, `change_me`, `replace`, `example`, `placeholder`, `todo`,
    `...` or `xxx`
- Exit: 0 normally, warnings and SECRET lines included; 2 on an unknown option
  (`unknown option "<a>"`) or a git failure (`git <args> failed: <first stderr line>`). Look for
  `⚠⚠ SECRET` in the output; the exit code never shows it.
- Gotcha: the secret scan reads the index only; an unstaged secret shows as a path, unflagged.
- Names only: no line counts, untracked files not marked.

## clippy-new
```
cargo xtask clippy-new <pkg> [--base <ref>]
```
- Runs `cargo clippy -p <pkg> --all-targets --keep-going --message-format=short`, keeps the
  `path:line:col: warning|error: msg` lines on a line the diff against the base adds. "No new
  warnings" in one command, instead of `-D warnings` on the whole package.
- Base: `--base <ref>`, default `git merge-base HEAD origin/main`, else `main`. Added lines come
  from `git diff -U0 <base>` (committed, staged and unstaged) plus untracked files (all lines).
  Paths are normalized to repo-relative `/`; identical diagnostics from several targets count once.
- Output: each matching diagnostic line, then `clippy-new: <n> new of <total> diagnostics (base <sha>)`.
- Exit: 0 none new; 1 some new; 2 usage error, git failure, no merge-base, or clippy failed with
  no diagnostic parsed (its last 5 lines go to stderr, then `xtask clippy-new: cargo clippy failed ...`).

## smoke-checks.md rows
```
- [ ] S<m>.<k> | <pkg>/<smoke_target>::<test path> | <what it proves>
- [ ] S<m>.<k> | todo | <what it proves>
- [ ] S<m>.<k> | owner | <what the owner runs>
- [x] S<m>.<k> | <pkg>/<smoke_target>::<test path> | <what it proves> | YYYY-MM-DD
- [x] L<m>.<k> | <what the owner did> | <expected result> | YYYY-MM-DD   (M2/M3 history only)
```
- Parsed by [smoke](#smoke) (`xtask/src/checks_doc.rs`); no gate check reads the file.
- Every checkbox line in the file is a row, any section; split at every `|`.
- Id `L<digits>.<digits>` (milestone <= 3; M4+ fails `live id L4.1 retired: M4 on uses smoke
  rows S<m>.<k>`) or `S<digits>.<digits>`, unique; at least 3 fields.
  Ticked: at least 4 fields and the last is `YYYY-MM-DD` (month 01-12, day 01-31; no calendar
  check, `2026-02-30` passes).
- `S` field 2: `todo`, `owner` (run only by the owner; `smoke` lists it, never fails on it) or a
  test ref `<package>[/<target>]::<path>` whose target starts `smoke_`. Package and target
  `[A-Za-z0-9_-]+`; path = `::`-joined segments of letters, digits and `_`, as
  `cargo test -p <package> [--test <target>] -- --list` prints it before `: test`. A target
  bundled into `all` runs as `--test all` + `<target>::<path>` ([test-layout](#test-layout)).
  Invalid: `common`, `common::`, `::x`, `a/::x`, `a::b c`, `a::b::`, `bad pkg::x`
  (`test ref "<r>" is not <package>[/<target>]::<test path>`).
- Failure lines (exit 1 of `smoke`): `docs/smoke-checks.md:<n>: check id "L1" is not L<m>.<k> or S<m>.<k>`,
  `duplicate check id S4.1`, `S4.5 needs 3 fields: <id> | <action or smoke ref> | <expected result>`,
  `ticked S4.3 needs a 4th field YYYY-MM-DD`,
  `S4.1: saengharness/memory::x is not a tests/smoke_*.rs test`.
- Ticking: `cargo xtask smoke` ticks a row and appends the UTC date when its smoke passes
  ([smoke](#smoke)); never tick by hand. New ids take the next free number
  (`grep -o 'S11\.[0-9]*'`), not a guess; a row's 2nd field is one `<pkg>/<target>::<test>`,
  extra tests go in the 3rd field.

## gate
```
cargo xtask gate [--only <check>]
```
- The whole [git-hooks](#git-hooks) chain in one process, in hook order:
  check-runtime, check-branch, check-author, check-fmt, check-config, check-lang, check-silent,
  check-tests (`xtask/src/gate.rs`; a unit test pins the order). **check-smoke left
  the chain on owner order 2026-11-27** (smokes optional); it sits in `gate::MANUAL` next to
  check-tests-pass: `cargo xtask check-smoke` or `cargo xtask gate --only check-smoke`.
  The timing table below is the current 8-check chain (total = sum of its rows).
  Each check prints its own `ok` line exactly as it does when called by hand.
- **check-tests-pass left the chain on owner order 2026-11-21** (speed; it is still hand-run, see
  below). Measured with the gate's own `ms=` lines (`cargo xtask gate`, second run, warmed
  target dir) on branch `2026-11-27-210747`, 2026-11-27, nothing staged (check-fmt
  costs more with a staged `.rs`; 907 ms on 2026-11-21):

  | check | ms |
  |---|---|
  | check-runtime | 287 |
  | check-branch | 27 |
  | check-author | 25 |
  | check-fmt | 14 |
  | check-config | 265 |
  | check-lang | 108 |
  | check-silent | 122 |
  | check-tests | 9 |
  | `gate: total of the rows` | **857** |

  History: the 11-check chain of 2026-11-21 (with check-smoke, 339 ms) totalled 12,215 ms.
  `cargo xtask gate --only check-tests-pass` on branch `2026-11-21-144039` measured **333,090 ms
  (5 m 33 s)** and 332,350 ms on the run before it: an instrumented `cargo llvm-cov -p bot` build
  plus the whole `bot` suite. One check was 96.5% of a commit's cost (333,090 / (333,090 +
  12,215), 2026-11-21 chain), so it now runs by hand (`cargo xtask check-tests-pass`, and
  `cargo xtask gate --only check-tests-pass` still finds it through `gate::MANUAL`).
- Two lines per check: `gate: <check> start at=<ISO UTC>` before it runs, then
  `gate: <check> ok end=<ISO UTC> ms=<n>` (or `failed`) after it; the last line is
  `gate ok: <n> check(s) in <total> ms`. Timestamps are UTC (`Z`); the bot's own log is local time.
- `--only <check>` runs one check (troubleshooting, smoke), the hook chain or a manual-only check
  ([check-tests-pass](#check-tests-pass)): an unknown name is exit 2 and lists every check.
- Exit codes: 0 all pass; the failing check's own code after its `failed` line (1 = rule failure);
  2 usage, or a check that could not run (`xtask gate: <check>: <reason>`).
- Why one process: the hook used to pay eleven `cargo xtask` spawns and said nothing about where a
  commit's minutes went. `ms=` makes each check's cost measurable per commit instead of guessed.
- Live smoke: [smoke-gate-timing](#smoke-gate-timing).

Format (`--only check-runtime`):
```
gate: check-runtime start at=<ISO UTC>
check-runtime ok: <n> files
gate: check-runtime ok end=<ISO UTC> ms=<n>
gate ok: 1 check(s) in <n> ms
```

## check-runtime
```
cargo xtask check-runtime
```
- Goal [a3](architecture.md#goals): the runtime spawns only through the process module, names no
  Python/Node/Bun launcher, calls Discord's HTTP API only from `bot::out` and never sets the
  ephemeral message flag ([out](out.md)). Must exit 0. No options.
- Scans every `*.rs` under `src/` and `crates/*/src/`; not `xtask/`, `tests/`, `crates/*/tests/`,
  `build.rs`. Files must be UTF-8, else exit 2 `cannot read`.
- Skipped by every rule: a top-level test module, from a column-0 `#[cfg(test)]` or
  `#[cfg(all(test, …))]` (more column-0 attributes may follow) and a `mod … {` line through the
  first column-0 `}`. A nested test module or any other `#[cfg(test)]` item stays scanned.
- Violation 1: a line containing `Command::new(` whose trimmed start is not `//`, in any file but
  `crates/common/src/process.rs` and `crates/common/src/process/**`:
  `<path>:<line>: Command::new( outside crates/common/src/process`. Text match: a trailing
  comment, a `/* */` block or a string with `Command::new(` counts; an alias does not.
- Violation 2, every scanned file (process module included): a string literal whose whole
  content, case-insensitive, is `python`, `python3`, `py`, `node`, `npm`, `npx`, `bun`, `bunx`,
  `uv` or `uvx`, optionally plus `.exe` or `.cmd`:
  `<path>:<line>: forbidden runtime literal "<lit>"`.
  - Allowlist `ALLOWED` (`xtask/src/check_runtime.rs`), exact (file, literal) pairs that never
    spawn: `crates/common/src/process/console.rs` `"python.exe"` (console minimizer image and
    title match); since M9.10 (owner gate A, 2026-11-01) also `cc_api/identity.rs` `"node"`
    (SDK header value), `verify_gate.rs` `"python"`
    (text of a repo test command run through `RepoTestCommand`), `codegraph/folded.rs` +
    `codegraph/parse.rs` `"python"` (language names), `rule_hook.rs` `"npx"` (first word of a
    command it matches). A new pair needs a comment saying why it never spawns. Test
    `allowlisted_literal_passes_only_in_its_file` checks each pair passes only in its own file.
  - Known failure (2026-11-01, fixed M9.10): 18 hits on main, 11 `Command::new(` (git x5, bsk
    x3, Chrome launch, bsk daemon, `repo_identity`) moved onto `common::process::plain_command`
    / `std_command` with `Program::Git` / `Bsk(path)` / `Chrome(path)`, 7 data literals
    allowlisted. Lesson: check-runtime was not in the pre-commit hook, so hits piled up
    unnoticed; M9.10's release checklist is what caught them. Since 2026-11-01 the hook runs it
    second ([git-hooks](#git-hooks)). It scans the checkout xtask is built from
    (`util::repo_root`), not the hook's cwd.
  - Literals read: `"…"`, `b"…"`, `c"…"`, raw `r"…"` / `r#"…"#`, `br`, `cr`; escapes are not
    decoded. Skipped: `//` and nested `/* */` comments, char and byte literals, lifetimes.
  - Not violations: `"pyo3"`, `"python -m x"`, `"node_modules"`, `"bundle"`, `"uv.lock"`,
    `"py.exe.bak"`, `"claude"`, `"agy"`.
  - Gotcha: process names as data count too (kill or window-title lists, fixtures outside a
    top-level test module) unless allowlisted.
- Violation 3: a line containing `twilight_http` whose trimmed start is not `//`, in any file but
  `crates/bot/src/out.rs` and `crates/bot/src/out/**`:
  `<path>:<line>: twilight_http outside crates/bot/src/out`. Text match, as violation 1: `out` is
  the only Discord sender, so the only place that redacts every send.
- Violation 4, every scanned file (`out` included): a line containing `EPHEMERAL` (exact case)
  whose trimmed start is not `//`: `<path>:<line>: ephemeral message flag (banned)`. The owner cannot delete an "Only
  you can see this" reply. Lowercase `ephemeral` is not matched.
- Tests of violations 3 and 4: `scan_keeps_discord_http_in_out_and_bans_ephemeral`.
- Output: hits sorted by line within each file; pass `check-runtime ok: <n> files`. Real (M2.2):
  `check-runtime ok: 44 files`.
- Exit: 0 clean, 1 hits, 2 option given or unreadable file.
- Known failure (M1 union, fixed): 9 hits, e.g.
  `crates/common/src/process/console.rs:128: forbidden runtime literal "python.exe"`.
  - Root cause (confirmed): test modules were scanned (`llm/wire.rs` schema `"Node"`, `kill.rs`
    fixtures `"node.exe"`/`"python.exe"`) and the minimizer's image/title data matched.
  - Fix: test-module skip + `ALLOWED` in `xtask/src/check_runtime.rs`; tests
    `scan_skips_top_level_test_modules_only`, `allowlisted_literal_passes_only_in_its_file`.
  - Lesson: branch worktrees carry an `xtask` stub, so the guard first runs at merge; run all four
    guards on the merged tree before ticking a feature.

## check-config
```
cargo xtask check-config
```
- Guard for the config rule: every key read in shipped source is a `config.example.toml` entry
  (so repair adds it and the example shows its default) and is read as `keys::NAME`
  ([config keys](config.md#keys-configkeys)). Run by [git-hooks](#git-hooks) (after check-fmt).
- Key names: the example parsed with `toml` and flattened as `crates/common/build.rs` does
  (`KEY`, `SECTION_KEY`; `provider_*` / `profile_*` skipped). Prefixes: `SECTION_` of each section.
- Scans the check-silent file set (`check_silent::source_files`: `src/`, `xtask/src/`,
  `crates/*/src/`, minus `tests` dirs, `tests.rs`, text after `#[cfg(test)]`, `//` lines).
- Rules: `StrKey|BoolKey|IntKey|FloatKey|ListKey::new(` must take a string literal (may be on the
  next line) naming a `LEGACY` key (`LLAMACPP_URL`); a listed name fails with
  `use keys::NAME`, an unlisted one with `config key NAME is not in config.example.toml`.
  `env::var("NAME")` / `env::var_os("NAME")` with a section prefix fails unless NAME is listed or
  `// config-ok: <reason>` is on its line or the line above (child env, marker, not a setting).
  A comment above a multi-line call does not cover reads two or more lines down: put a trailing
  `// config-ok:` on each `env::var` line (hit 2026-12-10, `check_branch.rs::in_place`).
- Ceiling: text match only; `env::var(CONST)` and getters taking a non-`keys::` value are not seen.
- Output: fail, exit 1, one line per site: `<path>:<line>: <message> (docs/dev-scripts.md#check-config)`.
  Pass, exit 0: `check-config ok: <n> files, <m> keys` (2026-10-25: 254 files, 165 keys). Exit 2:
  unknown option, unreadable or unparsable example, unreadable file.
- Tests: `cargo test -p xtask check_config` (4 unit tests; prefix-filter mutation checked red);
  live: [smoke-git-hooks](#smoke-git-hooks).

## check-lang
```
cargo xtask check-lang [--write-baseline | --list <path-prefix>]
```
- Guard for [i18n](i18n.md): no new Thai Discord text outside `t!(th: .., en: ..)`. Run by
  [git-hooks](#git-hooks) (after check-config). Code: `xtask/src/check_lang.rs`.
- Scans `crates/bot/src/` `.rs` files of the check-silent file set (text before the first
  `#[cfg(test)]` line; working tree, not the index). Char scan: `//` and `/* */` comments, char
  literals and raw strings (`r#".."#`) handled; a string literal holding U+0E00..U+0E7F outside a
  `t!(..)` call is a site at its first line.
  A backslash-newline continuation inside a literal counts as a source line (2026-10-31: it did
  not, so a later `lang-ok` comment sat one line off).
- A site passes with `// lang-ok: <reason>` on its first line or the line above: prompts to a
  backend only, never Discord text.
- Baseline `xtask/lang-baseline.txt`: `count<TAB>path`, files not converted yet (2026-10-26
  phase 1: see the file). Fails when a path's count exceeds its row; counts only shrink;
  `--write-baseline` after converting a file, never to admit new sites.
- `--list crates/bot/src/jobs` prints `<path>:<line>` per site under the prefix (baseline
  ignored) plus `check-lang: <n> site(s) under <prefix>`; exit 0. Use it for the next phase.
- Output: fail, exit 1, one line per site of each over-count path:
  `<path>:<line>: Thai text outside t!(..) (<n> found, <m> baselined); use t!(th: .., en: ..) or `// lang-ok: <reason>` for a prompt (docs/i18n.md)`.
  Pass, exit 0: `check-lang ok: <n> baselined site(s) of <m> allowed`. Exit 2: unknown option,
  unreadable file or baseline.
- Tests: `cargo test -p xtask check_lang` (3 unit tests; `t!` exemption mutation checked red).

## check-silent
```
cargo xtask check-silent [--write-baseline | --list <path-prefix>]
```
- `--list crates/bot/src/jobs` prints every unlogged site under the prefix (`<path>:<line>: <kind>`,
  baseline ignored, sorted) plus `check-silent: <n> site(s) under <prefix>`; exit 0. Use it to
  work through a baselined area.
- Guard for the [agent log convention](logging.md#agent-log-convention-owner-2026-10-22): no new
  error dropped without a log line. Run by [git-hooks](#git-hooks) (after check-lang).
- Scans the cwd's `src/`, `xtask/src/`, `crates/*/src/` `.rs` files, text before the first
  `#[cfg(test)]` line; skips `tests` dirs, `tests.rs` files and `//` lines. Reads the working
  tree, not the index (unstaged edits count).
- Kinds (first match per line): `let-underscore` (`let _ = `), `filter-ok` (`Result::ok`, or
  `filter_map(` + `.ok()`), `ok-question` (`.ok()?`), `ok-semicolon` (`.ok();`), `err-wildcard`
  (`Err(_)`), `unwrap-or-default`, `if-let-ok` (`if let Ok(`). Text match, no types: an
  `Option` hit is a false positive; mark it.
- A hit passes when `warn!(` / `error!(` / `info!(` / `debug!(` / `trace!(` appears within 2 lines
  above or 4 below, or `// silent-ok: <reason>` is on its line or the line above. Use
  `silent-ok` only for a drop that loses nothing (best-effort tmp cleanup, `OnceLock::set`,
  `writeln!` into a `String`, an `Option` lookup); a real error gets
  `warn!("<feature>: <event>", error = %e, reason = "...")`.
- Gotcha (confirmed 2026-10-25, `lifecycle/wiring.rs` `session_id` hook): rustfmt wrapped a long
  `read_to_string(..)` so `.ok()?` landed 2 lines under the `silent-ok` comment; the hook
  rejected the commit. Fix: bind the path first so the call fits one line under the comment;
  rerun rustfmt before committing.
- Baseline `xtask/silent-baseline.txt`: `kind<TAB>count<TAB>path`, unlogged sites at adoption
  (2026-10-25: 548; 3 after the per-area sweep: `common/src/process/program.rs` x2 in
  `#[cfg(test)]` code, `xtask/src/check_smoke.rs:69` blocked by check-smoke's literal match). Fails when a (path, kind) count exceeds its row; counts only shrink.
  `--write-baseline` rewrites it from the tree; run it after removing sites, never to admit
  new ones.
- Output: fail, exit 1, one line per site of each over-count (path, kind):
  `<path>:<line>: <kind> drops an error without a log line (<n> found, <m> baselined); add warn!(...) or `// silent-ok: <reason>``.
  Pass, exit 0: `check-silent ok: <n> baselined site(s) of <m> allowed`. Exit 2: unknown
  option, unreadable file or baseline.
- Tests: `cargo test -p xtask check_silent` (3 unit tests; log-window mutation checked red);
  live: [smoke-git-hooks](#smoke-git-hooks).

## check-smoke
```
cargo xtask check-smoke
```
- Manual only since owner 2026-11-27 (the hook no longer runs it; no smoke required). Old rule (2026-10-22): a staged test change needs a staged
  `tests/smoke_*.rs` (root `tests/`, status A or M; deleting one does not count). Run by
  hand; no options.
- Repo: the cwd's git repo (`git -C .`), not the built checkout, so
  [smoke-git-hooks](#smoke-git-hooks) can run it on a temp repo.
- Test change, per path of `git diff --cached --name-status -z --no-renames`: any parent dir
  named `tests` (fixtures too); or a `.rs` file whose `git diff --cached --text -U0` hunk ends at or
  after the first `#[cfg(test)]` line of its side (staged `:path` for `+`, `HEAD:path` for `-`),
  or whose changed line holds `#[cfg(test)]`, `#[test]` or `#[tokio::test`. Gotcha: assumes the
  test module sits at the file end (repo convention); code below it counts as test.
- Binary-file trap (2026-10-22; confirmed): a raw NUL byte in a `.rs` file (here a Python edit
  writing `'\x00'` as a real NUL into `parse_status`) makes git print `Binary files ... differ`
  with no hunks, so the test went undetected (`aac9d05` reported 1 test path, not 2). Fix:
  `--text`, and the source now spells the escape `'\x00'`. Lesson: byte-edit scripts write escapes
  as escapes; check `git diff --cached --stat` for `Bin` on source files.
- Output: fail, exit 1, one line per test path:
  `<path>: test changed but no tests/smoke_*.rs staged; add or update a live #[ignore] smoke test (docs/dev-scripts.md#check-smoke)`.
  Pass, exit 0: `check-smoke ok: no test staged` or
  `check-smoke ok: <n> test path(s), smoke <paths>`. Exit 2: option given, git failure.

## soak
```
cargo xtask soak [--dir <logs dir>]
```
- Owner 2026-11-06: per-day soak counts for the TODO.md day log from the installed bot's logs.
  Default dir `%LOCALAPPDATA%\Saengharness\logs`; reads every `saengharness.log*` oldest first
  (`common::log::read::rotated`), lines deduplicated. Code: `xtask/src/soak.rs`.
- Counts per day: `errors` = `[ERROR]` heads; `panics` = `Unhandled exception in thread`
  (the panic hook's line) or `panicked at`; `restarts` = `boot: start wait_pid=` lines
  (`None` = `cold boot`: reinstall, manual start or host restart; `Some` = `hand-over: <reason>`
  from the last `lifecycle: restart reason=`). The oldest day is marked `(from HH:MM)` (3-day
  retention cuts it mid-day).
- Output: `soak: <dir> (<n> files, <first> .. <last>)`, then
  `- <date>[ (from HH:MM)]: errors N, panics N, restarts N (<HH:MM reason>, ...)` and
  `  <n>x <ERROR message>` (text before the first `key=` field); exit 0. No log file or
  `LOCALAPPDATA` unset: exit 2. A cold boot after a power loss needs the System event 6008
  check by hand (not read here).
- Tests: `cargo test -p xtask soak` (4); live: `tests/smoke_soak.rs` (S11.141).

## check-fmt
```
cargo xtask check-fmt
```
- Owner 2026-11-02 (unformatted test files reached main through four merges): every staged
  `.rs` file must be rustfmt-clean. Run by [git-hooks](#git-hooks) after check-author, before
  the slower checks, so a format miss fails in seconds. No options. Code: `xtask/src/check_fmt.rs`.
- How: `git diff --cached --name-only --diff-filter=ACMR`, each `.rs` blob (`git show :<path>`)
  piped into `rustfmt --edition 2024` (workspace edition) from the cwd (so the repo's
  `rustfmt.toml`, if any, applies), output compared with the input, CRLF ignored. Judges the
  staged blob, not the tree: fixed but not re-staged still fails. A parse error counts as not clean.
- Gotcha: not `rustfmt --check` on stdin: rustfmt 1.10 prints the diff but exits 0 there.
- Output: pass, exit 0, `check-fmt ok: <n> staged .rs file(s)`; fail, exit 1, one line per file
  `<path>: not rustfmt-clean; run `cargo fmt` and re-stage (docs/dev-scripts.md#check-fmt)`;
  git or rustfmt not runnable: exit 2. Fix: `cargo fmt` then `git add <path>`.
- Tests: `cargo test -p xtask check_fmt` (2 unit tests); live: [smoke-git-hooks](#smoke-git-hooks)
  `pre_commit_rejects_an_unformatted_rs_file` (S11.116).

## check-author
```
cargo xtask check-author
```
- Owner identity rule (2026-10-28): only the owner's address may commit, since 2026-12-04 the GitHub noreply one, so no
  real address reaches the public history. Once per clone: `git config user.email 50315313+sunveloper@users.noreply.github.com`
  (repo only; the global `user.email` stays as it is and is refused here). Run by
  [git-hooks](#git-hooks) third in pre-commit (after check-runtime, check-branch). The author
  and committer idents are resolved exactly as a commit resolves them (`git var
  `GIT_AUTHOR_IDENT` / `GIT_COMMITTER_IDENT`, config + env); the SHA-256 of both emails must
  equal `ALLOWED_SHA256` (the address itself stays out of the public source). Runs in the committing repo's cwd, so the hook smoke can run it on a temp
  repo. No options. Code: `xtask/src/check_author.rs`.
- Output: pass, exit 0, `check-author ok: <email>`; fail, exit 1,
  `check-author: committing as <author|committer> <email> is refused; this repo takes commits only from the owner's address (git config user.email)`.
  Git failure (no identity configured): exit 2.
- Change the allowed address: `printf %s <address> | sha256sum`, put the hash in `ALLOWED_SHA256`, then
  `git config user.email <address>`, both in one change: `main` refuses commits until the hash is merged. The hash hides
  an address in the source only, every commit shows it: take a noreply address (`gh api users/<user> --jq .id`, then
  `<id>+<user>@users.noreply.github.com`).
- Tests: `cargo test -p xtask check_author` (9 unit tests); live:
  [smoke-git-hooks](#smoke-git-hooks) `pre_commit_takes_only_the_owners_email`.

## check-branch
```
cargo xtask check-branch   # .githooks/pre-commit
cargo xtask check-push     # .githooks/pre-push, git's push lines on stdin
```
- Owner rule (2026-10-26): every code change on its own branch named `YYYY-MM-DD-HHMMSS`
  (month 1-12, day 1-31, hour <24, min/sec <60); `main` changes only by
  `git merge --no-ff <branch>`. Workflow: AGENTS.md "Git", [worktrees](worktrees.md). No options.
- Repo: the cwd's git repo, like [check-smoke](#check-smoke). Code: `xtask/src/check_branch.rs`.
- `check-branch`: HEAD branch (`git symbolic-ref --short -q HEAD`). `main` passes only while
  `MERGE_HEAD` exists (a merge in progress); detached HEAD fails.
  Fail lines: `check-branch: direct commit on main is not allowed; commit on a YYYY-MM-DD-HHMMSS branch, then merge it into main (docs/dev-scripts.md#check-branch)`,
  `check-branch: <name>: branch name must be YYYY-MM-DD-HHMMSS (e.g. 2026-10-26-105737) (...)`,
  `check-branch: detached HEAD; ...`. Pass: `check-branch ok: branch <name>` / `check-branch ok: merge commit on main`.
- In-place exception (owner 2026-12-07, [thread-settings](designs/thread-settings.md) P7 rev 5):
  env `SAENGHARNESS_WORKSPACE=in_place` (set by the bot on an in-place thread's harness turn) lets `check-branch` pass a direct commit on `main`
  (`check-branch ok: in-place commit on main`) and `check-push` pass direct commits on
  `refs/heads/main`. Deleting `main`, the name rule and the behind-`origin/main` check stay.
  Known limit: the env is a convention, not a secret; a shell that sets it by hand passes the
  hook. The harness push card (`shell:push_in_place`) is the hard gate.
  Fixed 2026-12-08 (gap observed 2026-12-07): the harness shell's `terminal::scrub_env` drops every
  `SAENGHARNESS_` var not in `KEPT_ENV_VARS`; `SAENGHARNESS_WORKSPACE` was added to that list (superseded 2026-12-10, below), so an agent's
  `git commit` hook sees the env (history: [lesson](agent-lessons.md#in-place-commit-on-main-refused-the-harness-shell-scrubs-saengharness_workspace-2026-12-07)).
  Changed 2026-12-10: `scrub_env` no longer keeps `SAENGHARNESS_WORKSPACE` (test binaries read it as in-place mode); when the parent is
  `in_place` it sets the hook-only `SAENGHARNESS_HOOK_IN_PLACE=1` (`terminal::HOOK_IN_PLACE_ENV`), and `check-branch`/`check-push` treat
  `SAENGHARNESS_WORKSPACE=in_place` (non-harness backends) OR `SAENGHARNESS_HOOK_IN_PLACE=1` as in-place.
- `check-push`, per stdin line `<local ref> <local oid> <remote ref> <remote oid>`:
  `refs/heads/main` — deletion rejected; every commit of
  `git rev-list --first-parent --parents <local> --not <remote oid>` (new remote main:
  `--not --remotes`) must have ≥2 parents, so a fast-forward of branch commits is rejected too.
  Other `refs/heads/<name>`: name must match (deleting a branch is allowed); then (owner gate C,
  2026-10-26) `git fetch -q origin main` and `git merge-base --is-ancestor origin/main <local oid>`
  must pass: a work branch behind main is rejected. Fetch failure (offline): prints
  `check-push: WARN <git error>; checking against the local origin/main`, checks the local copy;
  no `origin/main` at all: pass. Tags/other refs: pass.
  Fail, one line per ref: `check-push: <ref> rejected: <reason> (docs/dev-scripts.md#check-branch)`,
  reason `main takes only merge commits (git merge --no-ff <branch>); direct commit(s): <ids>`, the
  name rule, or `<name> is behind origin/main: git fetch origin && git rebase origin/main, then git push --force-with-lease`.
  Pass: `check-push ok`.
- Exit 0 pass, 1 rule failure, 2 option given / unparsable push line / git failure.
- Gotcha: the hooks run only where `core.hooksPath` = `.githooks` ([git-hooks](#git-hooks)).
- GitHub side (owner, 2026-12-04; the repo is public): two rulesets on the default branch, read with `gh api repos/sunveloper/Saengharness/rulesets`. They die with the repo: create them again after a recreate (done 2026-12-04 for the current one). A private repo needs a paid GitHub plan for them.
  - `main: no force push, no deletion`: no bypass, the owner included. A force push to `main` on the owner's order needs this ruleset disabled first and enabled again after.
  - `main: pull request with 1 approval (admin may push)`: a new push to the PR drops the approval. Repository admins bypass it, so `cargo xtask merge` still pushes `main` directly.
  - Create: save each object below to a file, `gh api -X POST repos/sunveloper/Saengharness/rulesets --input <file>`; check with `gh api repos/sunveloper/Saengharness/rules/branches/main --jq '.[].type'` (`deletion`, `non_fast_forward`, `pull_request`). `actor_id` 5 = the repository admin role.
    ```json
    {"name":"main: no force push, no deletion","target":"branch","enforcement":"active","bypass_actors":[],
     "conditions":{"ref_name":{"include":["~DEFAULT_BRANCH"],"exclude":[]}},
     "rules":[{"type":"deletion"},{"type":"non_fast_forward"}]}
    ```
    ```json
    {"name":"main: pull request with 1 approval (admin may push)","target":"branch","enforcement":"active",
     "bypass_actors":[{"actor_id":5,"actor_type":"RepositoryRole","bypass_mode":"always"}],
     "conditions":{"ref_name":{"include":["~DEFAULT_BRANCH"],"exclude":[]}},
     "rules":[{"type":"pull_request","parameters":{"required_approving_review_count":1,
      "dismiss_stale_reviews_on_push":true,"require_code_owner_review":false,
      "require_last_push_approval":false,"required_review_thread_resolution":false}}]}
    ```
  - The merge button on GitHub runs no hook and the repo has no GitHub Actions: nothing checks a PR. Read its diff before any build or test of it: `build.rs` and tests run its code beside the real `config.toml`.
- Tests: `cargo test -p xtask check_branch` (4 unit tests); live: [smoke-git-hooks](#smoke-git-hooks).

## merge
```
cargo xtask merge <branch>   # in the main checkout, on main; run on task completion
```
- Merges a `YYYY-MM-DD-HHMMSS` work branch into `main` and cleans up (owner, 2026-10-26; always run
  on completion so no branch or worktree other than `main` remains, owner 2026-12-09).
  Repo: the cwd's. Code: `xtask/src/merge.rs`. Rule: [check-branch](#check-branch).
- Stacked branches (owner 2026-11-12): a branch cut off another work branch carries the base's
  commits, so the merge cleans up the base too. Right after the fetch, before any rebase:
  `git for-each-ref --format=%(refname:short) --merged <branch> refs/heads/` minus the same
  list for `origin/main`, work names only (`stacked_bases`) = the bases; a branch just cut off
  main (tip = main's) or one merged earlier is in both lists and untouched. After the push each
  base gets the same remote/worktree/local cleanup, local delete with `-D` (after a rebase its
  commits sit on main as copies, `-d` would refuse). Cause: `2026-11-11-172338` stayed on
  origin, in `../saengharness-wt` and locally after its child `2026-11-11-191454` was merged.
- Steps, the first failure stops the run: `git fetch -q origin`; when
  `git merge-base --is-ancestor origin/main <branch>` fails (branch behind main, owner gate C
  2026-10-26): rebase in the branch's worktree, or a temp one
  (`%TEMP%\saengharness-merge-<branch>`, removed after) — refused while
  `git status --porcelain --untracked-files=no` is non-empty, `git rebase -q origin/main`, on
  failure `git rebase --abort`; the rebased branch is not pushed (deleted below anyway);
  `git pull -q --ff-only origin main`;
  `git merge -q --no-ff --no-edit <branch>` (failure: `git merge --abort`); `git push -q origin
  main` (pre-push `check-push` decides; failure leaves the merge commit unpushed on main; both
  pushes run with env `CARGO_TARGET_DIR=<target>/hook`, `<target>` = two dirs above the running
  `xtask.exe`, so the hook's `cargo xtask` builds its own exe). Then `check_main` (design
  [main-move-adoption D3](designs/main-move-adoption.md); cause: a running child's ref guard can
  set local `main` back during the push): `git rev-parse --verify -q refs/heads/main` equals the
  merge commit (`git rev-parse HEAD` taken right after the merge) = nothing to do; else, when
  the found sha passes `git merge-base --is-ancestor <found> <merged>` and
  `git diff-index --cached --quiet <merged>` (a ref-only revert leaves the index at the merged
  tree), `git update-ref refs/heads/main <merged> <found>` (CAS) and the same `git push -q
  origin main` again; anything else stops the run, cleanup not run, never forced. Only
  after that: `git push origin --delete <branch>` when `git ls-remote --heads` lists it;
  the branch's worktree (`git worktree list --porcelain`) removed by `git worktree remove`,
  refused while `<wt>/.dev` is a symlink/junction ([worktrees](worktrees.md)); a dirty worktree
  makes git refuse; `git branch -q -d <branch>`; the same three steps per stacked base
  (`git branch -q -D <base>`).
- Output: `merge: <branch> rebased onto origin/main` (only when it was behind), `merge: <branch> merged as <sha> and pushed`, `merge: origin/<branch> deleted`,
  `merge: worktree <path> removed` (both lines again per base), then `merge ok: <branch> merged into main (<sha>), pushed, branch deleted`
  + `; main put forward again after the push` (only after the line `merge: main moved back to <found> during the push; put forward to <sha> and pushed again`)
  + `; <base> merged too, deleted` per base, exit 0.
  Fail, exit 1: `merge: <reason> (docs/dev-scripts.md#merge)`, reasons
  `<name>: not a YYYY-MM-DD-HHMMSS work branch`, `run it in the main checkout on main`,
  `<branch>: uncommitted changes in <wt>; commit or stash them, rerun`,
  `git rebase -q origin/main failed: ...; <branch>: rebase onto origin/main failed, aborted: rebase it by hand, git push --force-with-lease, rerun`,
  `git <args> failed: <first stderr line>` (+ `; merge aborted: run git merge main on <branch>, push it, rerun`
  or `; merge commit <sha> stays unpushed on main`), `<wt>/.dev is a link (junction); ...`,
  `main moved to <found> after the push (expected <sha>): <why>; restore it by hand: git update-ref refs/heads/main <merged> <found>`
  (full shas in the command, short ones in the text; no command when `rev-parse` itself failed),
  `main moved back to <found> during the push and was put forward to <sha>, but <push error>; push main by hand (git push origin main), then rerun`.
  `git pull -q --ff-only origin main failed: fatal: Cannot fast-forward to multiple branches.`
  right after a rebase step: transient, rerun the same command
  ([agent-lessons](agent-lessons.md#cargo-xtask-merge-fails-cannot-fast-forward-to-multiple-branches-2026-11-24)).
  Exit 2: no branch, an option.
- Gotcha: git has no post-push hook, so cleanup lives here, not in `.githooks`.
- Gotcha (confirmed 2026-10-26): ``git push -q origin main failed: error: failed to remove file
  `...\target\debug\xtask.exe` `` when xtask sources changed since the last build: the pre-push
  `check-push` rebuilds the `xtask.exe` running the merge. The merge commit stays on main; run
  `git push origin main` by hand, then clean up by hand: `git push origin --delete <branch>`,
  `git worktree remove ../saengharness-wt/<branch>`, `git branch -d <branch>` (corrected 2026-10-26:
  rerunning the merge fails the same way, its push rebuilds xtask again).
  Fixed 2026-10-26 (owner gate A): pushes now use `CARGO_TARGET_DIR=<target>/hook`; the manual
  steps apply only to an xtask built before the fix. First merge after an xtask change pays one
  extra xtask build in `target/hook`.
- Tests: `cargo test -p xtask merge` (`worktree_of` parse, `stacked_bases` filter, temp-repo
  merges incl. `merge_of_a_stacked_branch_cleans_up_its_merged_base_too`,
  `merge_puts_a_main_moved_back_during_the_push_forward_again`,
  `merge_reports_a_main_moved_elsewhere_and_does_not_force_it`; the last two use a temp-repo
  `pre-push` hook that sets `refs/heads/main` once); live:
  [smoke-git-hooks](#smoke-git-hooks) (S8.20 merges a stacked branch whose base has no worktree).

## worktree
```
cargo xtask worktree [<branch>]   # in the main checkout; no name = local time YYYY-MM-DD-HHMMSS
```
- A task's branch in its own worktree, ready for smokes (feedback theme 11, 2026-11-25: every
  smoke in a fresh worktree failed `DISCORD_BOT_TOKEN missing` first). Code:
  `xtask/src/worktree.rs`. Layout and `.dev` rules: [worktrees](worktrees.md).
- Steps, the first failure stops: name checked (`check_branch::branch_ok`);
  `<toplevel>/../saengharness-wt/<branch>` must not exist; `git fetch -q origin`;
  `git worktree add -q <wt> -b <branch> origin/main`; copy each entry of the checkout's
  `.worktreeinclude` (`common::worktree_include::copy_includes`; this repo: `.dev/config.toml`,
  `.dev/config.local.toml`) that exists in the checkout (plain copy, real dir, never a link,
  never overwrite; `bot.db`, logs and the rest of `.dev` stay behind).
- Output: `worktree: <branch> added at <wt> from origin/main`, `worktree: copied <rel>` per file,
  `worktree ok: <branch>`, then `<wt>` alone on the last line; exit 0. Fail, exit 1:
  `worktree: <reason> (docs/dev-scripts.md#worktree)` (`not a YYYY-MM-DD-HHMMSS work branch`,
  `<wt> already exists`, `git <args> failed: ...`, `cannot copy ...`). Exit 2: an option or two
  names.
- Cleanup: `cargo xtask merge <branch>` removes it; the copied `.dev` is gitignored and does not
  block a plain `git worktree remove` (confirmed 2026-11-25: the merge of `2026-11-24-223347`
  removed a worktree holding `.dev/config.toml`).
- Tests: `cargo test -p xtask worktree` (4); live: [smoke-git-hooks](#smoke-git-hooks)
  `the_worktree_task_adds_the_branch_and_copies_the_dev_config` (S11.263).

## check-tests
```
cargo xtask check-tests
```
- Every `tests/<stem>.rs` / `tests/<dir>/mod.rs` of a bundled package (a `[[test]]` named `all`)
  must be a `mod <stem>;` line of its `tests/all.rs`; with `autotests = false` a left-out file
  never compiles, so its tests silently stop. Other `[[test]]` targets (`rule_hook`, `log_panic`,
  `error_webhook_panic`) are exempt. Run by [git-hooks](#git-hooks); no options.
- Packages: the cwd's `./Cargo.toml`, `./xtask`, `./crates/*` (cwd, like check-smoke, so
  [smoke-git-hooks](#smoke-git-hooks) runs it on a temp repo). Working tree, not the index.
- Output: fail, exit 1, one line per file:
  `` <path>: not a mod of <pkg>/tests/all.rs, so it never compiles; add `mod <stem>;` (docs/dev-scripts.md#check-tests) ``.
  Pass, exit 0: `check-tests ok: <n> packages, <n> modules` (2026-10-24: 5 packages, 250
  modules). Exit 2: option given, unreadable manifest/`all.rs`.

## check-tests-pass
```
cargo xtask check-tests-pass [--update-baseline] [--since <ref>]
```
- `--since <ref>` (feedback theme 10, 2026-11-25): judge a committed branch, not the index: the
  changes `git merge-base <ref> HEAD`..`HEAD` (`git diff <base> HEAD`, new side `HEAD:<path>`,
  old side and the ratchet's "existed before" test at `<base>`). Before a merge, in the branch's
  worktree: `cargo xtask check-tests-pass --since origin/main` (replaces the soft-reset trick).
  Prints `check-tests-pass: judging <base10>..HEAD (--since <ref>)` first; nothing changed:
  `check-tests-pass ok: no source changed since <ref>`. No merge base: exit 2
  `--since <ref>: no merge base with HEAD: ...`. The `MERGE_HEAD` skip does not apply.
  Unit test `since_judges_the_committed_branch_not_the_empty_index`; live S11.261
  (`tests_pass_gate_measures_pass_rate_and_coverage`, last block).
- Owner gate (2026-10-28, strict policy B; per-file coverage 2026-10-29): a commit staging
  source changes must pass the touched packages' tests (pass rate 100%) and keep every staged
  file's own coverage at or above the floor (`cargo llvm-cov`; the package average can hide one
  badly-covered file, so the file the commit touches clears the bar itself — Codecov-style
  patch coverage). **Left the pre-commit chain on owner order 2026-11-21** (`cargo xtask gate`,
  [gate](#gate): 328-333 s of a commit against 12 s for the other eleven checks); run it by hand before a merge, or
  `cargo xtask gate --only check-tests-pass`. Code: `xtask/src/check_tests_pass.rs`.
- **The 80% floor is a ratchet** (owner 2026-11-21) for files that were already below it:
  `xtask/coverage-baseline.json` maps a repo-relative path to its measured heads
  (`{"lines": <pct>, "regions": <pct>, "functions": <pct>}`, one decimal). Per staged file and
  per head: pass at `>= 80%`; else pass when an entry exists and `pct >= entry - 0.1` (a tenth of
  a point of slack for measurement drift; an entry above 80 is capped at 80, so a stale one never
  demands more than the floor); else fail, naming the current per cent and the baseline it must
  not drop under. A file with no entry keeps the plain 80% floor (new files cannot arrive
  below it). Entries exist only for files that were under the floor on some head when the file
  was written; paying the debt is a normal commit that raises the measured value. The measured
  counts are not perfectly stable between runs (2026-11-21: `jobs.rs` read 75.9% then 75.7% lines
  and 86.6% then 86.2% functions on the same tree), so the 0.1 is rounding slack, not jitter: when
  a head trips on drift, `--update-baseline` re-reads it from a real run.
- `--update-baseline`: one real `cargo llvm-cov` run per staged package, then
  `xtask/coverage-baseline.json` rewritten with every measured file that is under the floor on any
  head (the measured packages' entries are replaced as a set; other entries stay). Only a file
  that already existed at `HEAD` gets an entry (`git cat-file -e HEAD:<path>`): a module born in
  the commit must clear the plain 80% gate, so the JSON can never excuse a new file. A failing
  suite writes nothing (its coverage is not trustworthy) and exits 1. It prints
  `check-tests-pass: baseline updated: <n> file(s) under the 80% floor -> xtask/coverage-baseline.json`.
  The counts are the gate's own: `lines`/`functions` from the report's summary, `regions`
  recounted from the per-line segments with the macro/`const` exemption.
- Source paths: staged `A`/`M` `*.rs` outside any `tests/` dir and not `tests.rs`; a staged
  deletion (`D`) never counts (owner rule). A staged `.rs` whose every diff hunk lies inside
  the `#[cfg(test)]` region (`check_smoke::test_region_stats`) is a test-only change and
  skips the gate; a new file always counts, its tests must arrive in the same commit. Repo
  without a root `Cargo.toml`: pass without running cargo. Merge commit on main
  (`MERGE_HEAD`): pass.
- Package of a path: `crates/<name>/...` -> `<name>`, `xtask/...` -> `xtask`, else the root
  package (`Cargo.toml` `[package] name`).
- Per touched package: `cargo llvm-cov -p <pkg> --json --output-path <temp>` (no
  `--summary-only`: the gate reads the report's per-file records), the whole run capped at
  4 CPU cores and 6 GB RAM (`cov_limits`; 6 GB since 2026-10-28 - 1 GB
  crashed rustc on the instrumented `bot`, exit 0xc0000409, and 4 GB still failed two `rule_check`
  tests that spawn `git`); pass/fail summed over
  every `test result:` line (ok and FAILED runs; `#[ignore]` smokes never run, so they
  count in neither), line totals summed over the report's files under the package's own
  source dir (`xtask/src`, `crates/<pkg>/src`, else `src`): the report also carries every
  instrumented but untested dependency crate at 0%, which must not drown the package. The
  first build per package lands in `target/llvm-cov-target` (instrumented, cold), then
  incremental.
- Gate: pass rate 100% per touched package (zero tests ran -> pass rate 0%, blocked) and per
  staged file, three floor heads each >= 80% of the file's own counts (owner 2026-10-29,
  Codecov-style), or >= its [ratchet baseline](#check-tests-pass) for a file that was already
  below it: `lines`, `regions` (= statements), `functions`. `regions` is recounted from
  the report's per-line `segments`, leaving out every line inside a macro invocation
  (`tracing::info!`, `t!`, `json!`) or a `const`/`static` item (owner gate A, 2026-11-21):
  llvm-cov opens a region per expansion and reports it at 0 while the statement ran, so the raw
  head failed files no test could clear (`crates/bot/src/backends/harness_turn.rs` 77.3% raw
  regions vs 80.9% lines at `main` 2026-11-21, 54% of the misses on `tracing::` lines a
  log-capturing test proves run). Every other entry keeps its own count, so a dead statement
  on a live line still fails the file; a report without segments (or an unreadable source)
  falls back to its own region summary. Exemption is line-granular, so a second statement
  sharing a line with a macro is excused too (`region_pair`, `exempt_lines`). The LINE head does
  the same since 2026-11-22 (same owner rule): its recount from the per-line `segments`
  (`line_pair`) leaves out every line that is only missed AND lies in `exempt_lines` — llvm-cov
  reports the invocation lines of a multi-line macro call at 0 while the statement ran
  (`crates/bot/src/worktree_handoff.rs`, ~85 such lines capping its raw line coverage near
  71.5%); covered lines always count, and a dead statement on a non-macro line still fails. Branches are not
  a head (owner gate A, 2026-10-30, PLAN.md step 6): stable cannot measure them (`--branch` needs
  `-Z`, i.e. nightly) and a report that carries them never fails on them; measured numbers and
  the nightly recipe: [branch coverage](#branch-coverage-nightly-2026-10-30). A head with
  nothing to measure is unmeasured, never failing: a file with no coverable lines. A failing test run
  (llvm-cov exits non-zero) still gates: the rate is parsed from the output, per-file
  coverage from the report llvm-cov wrote, else the file counts as unmeasured and fails
  closed. Exception (2026-10-29): a staged file the report omits because it holds only
  comments, attributes and one-line `mod`/`use` declarations (`crates/common/src/lib.rs`)
  is unmeasured and passes (`declarations_only`). So does a staged build script, root `build.rs` or
  `crates/<pkg>/build.rs` (`build_script`, 2026-11-01): llvm-cov never instruments one; keep its
  logic in a tested lib module behind a `#[path]` shim (`crates/bot/build.rs` -> `src/skill_pack.rs`).
- A below-100% package names its failures: `check-tests-pass: <pkg>: N failing, first K:
  a, b`, then the first panic line of each block (`assertion \`left == right\` failed`,
  `left: …`) - added 2026-10-28 when `rule_check::r4/r5` failed with `left: []` and the
  verdict line alone could not say why.
- Cost and order (2026-10-28, corrected the same day): a round with `bot` staged was ~10-15 min
  at the old 1-core cap; at 4 cores (2 build jobs, 4 test threads, 6 GB) the same round was
  **2m04s** on 2026-10-28 (`bot` 2612/2612, [git-hooks-env](git-hooks-env.md) has the numbers).
  4 build jobs broke the 6 GB cap (rustc 0xc0000409). Since 2026-10-31 **1 build job**: with 2,
  every `bot` round died with 0xc0000409 even on an idle machine (`bot` grew; its two rustc
  processes peaked at 11.9 GB commit); 1 job = `bot` 3047/3047 + harness in 5m27s.
  Run the touched package's own tests first (`cargo test -p <pkg> -- <filter>`), then let the hook
  pay for coverage; the gate is the slowest way to learn that a test fails. The run does not
  outlive its shell: keep it foreground, or poll it inside the same turn - a killed run leaves
  `default_*.profraw` behind ([worktrees](worktrees.md#removing-a-worktree-2026-10-28)).
- Output: fail, exit 1, one line per failing metric:
  `check-tests-pass: <pkg>: pass rate <pct>% (<p>/<ran>) below the 100% gate; add or fix tests (docs/dev-scripts.md#check-tests-pass)`,
  `check-tests-pass: <pkg>: <staged path> line|regions (stmts)|functions coverage <pct>% (<c>/<total>) below the 80% gate; add tests (...)`,
  the same line with ` and under its baseline <pct>% (must stay >= <pct>%, never above 80%)` when
  the file has a ratchet entry and dropped past it,
  `check-tests-pass: <pkg>: <staged path> is not in the coverage report; gate fails closed`,
  `check-tests-pass: <pkg>: cargo llvm-cov failed (<exit status>): <first line starting error[ or error:> (...)`,
  or, with no such line, `... failed (<exit status>) with no error line; last output: <last line>`
  (a crate name like `thiserror` never counts as the error; `cargo_failure`).
  Pass, exit 0, one line per package: `check-tests-pass ok: <pkg> pass <p>/<ran> (100%), file coverage <n> staged file(s) at the 80% floor or their ratchet baseline (lines, regions, functions; branches unmeasured on stable)`;
  nothing to run: `check-tests-pass ok: no source staged` / `check-tests-pass ok: no Cargo.toml; nothing to run` /
  `check-tests-pass ok: merge commit on main`. Exit 2: unknown option, git failure, cargo not
  spawnable, unreadable/unparsable report.
- Needs the pinned `llvm-tools` component and `cargo-llvm-cov 0.9.2`. Before measuring a
  staged package, the gate checks `cargo llvm-cov --version`; missing/wrong versions block the
  gate with `op=llvm_cov_version`. To keep an existing install, use
  `cargo install cargo-llvm-cov --version 0.9.2 --locked --root <tool-dir>` and put
  `<tool-dir>/bin` first on the gate's `PATH`; verify with `cargo llvm-cov --version`.
  0.9.1 can skip instrumentation when Cargo passes `--crate-name` in a Windows `@argfile`
  ([agent-lessons](agent-lessons.md)).
- Tests: `cargo test -p xtask check_tests_pass` (29 tests; `branches_are_not_a_gate_head`,
  `a_baseline_holds_a_below_floor_file_within_its_slack`,
  `a_baseline_never_demands_more_than_the_floor`, `the_baseline_json_round_trips`,
  `a_staged_file_is_judged_against_its_baseline_entry`,
  `only_a_file_that_existed_at_head_may_keep_a_below_floor_level`); live:
  [smoke-git-hooks](#smoke-git-hooks) `tests_pass_gate_measures_pass_rate_and_coverage` (the
  ratchet end to end: an entry under the measured level lets a 50% file through, an entry of 90.0
  fails with `must stay >= 79.9%, never above 80%`, `--update-baseline` then writes the real
  level in one run) and `the_hook_skips_the_coverage_gate_and_the_manual_check_still_gates` (the
  hook accepts a below-floor commit with no `check-tests-pass` line and `gate ok: 8 check(s)`; the smoke still asserts 10, `TODO.md` PB.4,
  while the manual check still rejects it).
- The coverage subprocess drops inherited `SAENGHARNESS_*` and `DEEPSEEK_*` names
  case-insensitively; other env (including `PATH`) and the parent env stay unchanged. Test
  fixtures can set env for their own children. Plain `cargo test` does not use this filter.
- Gotchas: repo-locating `GIT_*` env git exports to hooks is scrubbed per call (`util::git_env`),
  so checks and temp-repo tests target their own dirs; the check never prunes
  `target/llvm-cov-target` - `cargo xtask disk` does not count it either.
- Generic seams cost coverage (seen 2026-10-31, M9.8): a `pub fn` test seam with `impl Trait` /
  closure params is monomorphized once per caller (prod + each test closure), every copy counts
  as regions, and the production copy stays uncovered - `lifecycle.rs` fell 79.6% -> 74.8% lines
  after adding a covered seam. Fix: take `Vec<_>` / `&mut dyn FnMut(..)` (one instance); the same
  file then passed >= 80%.
- Coverage mapping: a `tests/*.rs` target that loads src code via `#[path]` records the
  coverage-map filename as `tests\..\src\...`, which cargo-llvm-cov's `tests\` ignore regex
  drops - the gate JSON then shows the file at 0% while the test binary's own profile shows
  the real numbers (seen live 2026-10-28: `harness_builtins` 96% real vs 0% reported). Unit
  tests for bin modules live in-src (`#[cfg(test)] mod tests` in the file) - the repo
  convention - and their target is the bin's unittests (`cargo test -p <pkg> --bin <name>`),
  not `--test all`.
- Per-binary duplicate records (2026-10-29, measured): the HAND_OFF suspicion that duplicate
  function records per test binary drag a file's `functions`/`regions` down was disproved -
  the per-file summary already merges them; no dedup in the gate. Low numbers were real gaps.
- Unreachable-by-design regions (2026-10-29, `crates/bot/src/lifecycle.rs`): field expressions
  inside `tracing::*!` macros count 0 even with a subscriber installed; a global no-op
  subscriber (`fake::log_sink()` in `crates/bot/tests/fake/mod.rs`, `set_global_default` under
  a `Once`) still covers the macros' enabled branches (~6 regions). Budget the 80% around them.
- Flaky Thai/English test (2026-10-29, confirmed): `commands::progress_command_and_shorthand_answer_from_the_preference` read `📡 Live progress on` (en) 1 run in 2. Cause: `wiring::build` calls `i18n::load` with the config's `UI_LANG` (example default `en`), flipping the process-wide `i18n::CURRENT` while parallel tests assert Thai. Fix: `crates/bot/tests/wiring.rs` passes `UI_LANG = th`. Lesson: a test that builds the real boot wiring sets process globals; pin them to the defaults other tests assume, or scope with `i18n::scoped`.
- Flaky log-capture test (2026-10-30, confirmed): `agy_turn::stall_hook_logs_the_tripped_verdict` failed 1 run in 8 of the full `bot --test all` at 4 threads with `no log line with "agy: stall watch tripped" in []`. Cause: a `tracing` callsite first hit while no subscriber wants it caches `Interest::never` process-wide, so a later `subscriber::with_default` capture on another thread never sees it. Fix: the test's `logged` helper calls `fake::log_sink()` (the global always-on `Sink`) before `with_default` (`crates/bot/tests/agy_turn.rs`); 0 fails in 12 runs. Lesson: any per-test log capture in a test binary first installs the global `fake::log_sink()`; never a second `set_global_default`.
- Lifting `dispatch/commands.rs` + `lifecycle/wiring.rs` (2026-10-29, browser_setup commit):
  `commands.rs` 73.3% -> 82.4% lines by calling `fake::log_sink()` in the commands rig (log
  fields count as regions) plus tests for the dark arms (`!browser <task>`, `!goal go`'s turn,
  `!account add`, `!memory`); `FakeJobs` records `start_watched`. `wiring.rs` functions 22.7%
  -> 87.9%: (1) every `.inspect_err(|e| warn!).ok()` closure is a function llvm-cov counts and a
  healthy boot never runs - `or_off!` (a `match`) replaced nine of them; (2) the account hooks,
  slots and boot loops run only when a test calls both `Wiring` closures by hand
  (`tests/wiring.rs` `the_boot_hooks_and_loops_run_through_the_built_commands`: build `Shared` +
  `Jobs`, call `backend` then `commands`, spawn the loops, drive `failover`/`rows`/`start_login`);
  a missing `CLAUDE_COMMAND` path keeps the probe and login from spawning a real CLI.
- Declarations-only file (2026-10-29): llvm-cov leaves out a file with no coverable code
  (`crates/common/src/lib.rs`, only `pub mod`), and the gate failed it closed against its own
  doc; `declarations_only` now passes it (confirmed, `xtask/src/check_tests_pass.rs`).
- Test recipes found while lifting `lifecycle.rs`: to corrupt a SQLite db under test, run
  `PRAGMA wal_checkpoint(TRUNCATE)` first (page 1 sits in the WAL otherwise and the garbage
  write is ignored); never drive `InstanceLock::acquire_interactive` with the lock held (it opens
  the takeover dialog); `cargo llvm-cov report --text` reads the last run - regenerate it before
  trusting per-line output.
- Gate covers every staged file, old debt included (2026-10-29, step 5): a small edit to
  `harness/src/cli.rs` / `events.rs` / `tools/agents.rs` failed on their pre-existing 64-73%.
  Recipes that lifted them (`crates/harness/tests/headless.rs`, `tools_agents.rs`):
  - Spawn paths using `Program::SelfExe`: in an integration test the child is the test exe;
    `harness run --headless ...` makes libtest reject `--headless` and exit at once, so
    `AgentTool.call` / `SendMessage.call` run their spawn, wait and exit-line code for real.
  - Code reading process env or HOME (`default_session_dir`, `PROFILES_ENV` in `def`): rerun the
    test exe as a child with the env set (`--exact <mod>::<probe> --ignored --nocapture`); the
    `#[ignore]` probe returns early without its marker env. Pattern origin: `tools_web.rs`
    `logs_carry_the_host_never_the_full_url`. Child profiles count in llvm-cov.
  - Save failures: make the session file path a folder mid-run (fake runner's `block_save`).
  - Closures count as functions; `|p| p.into_inner()` mutex-poison closures stay 0 - budget them.
- Keep new logic out of debt files (2026-10-30, bsk install commit, confirmed): a 33-line click
  arm in `router/clicks.rs` pulled its old 61% lines into the gate. Fix: the arm went to the new
  module (`bsk_setup::click`) and `router.rs` routes the kind there (one line). Per-function view
  for a staged file: `cargo llvm-cov -p bot -j 4 --json --output-path <f>`, then group
  `data[0].functions` by first region `(line, col)` summing `count` (each fn is listed once per
  instantiation/crate hash); the zero groups are the real gaps. `.map_err(|e| ..)` /
  `.ok_or_else(|| ..)` closures on paths tests never fail are 0-count functions: prefer
  `.ok_or(value)` when the value is cheap, or drive the error path once.

### Branch coverage (nightly, 2026-10-30)
- Not gated (above). Measured once 2026-10-30 on main `2ba0f5b`, `rustc 1.101.0-nightly (92b5b8c87 2026-10-29)`, all tests passing:
  common 74.7% (1305/1746), memory 80.2% (834/1040), harness 78.2% (1166/1492), bot 78.6% (6777/8627), saengharness 78.9% (60/76).
  45 of 270 files pass lines/regions/functions but sit below 80% branches (bot 28, common 9, harness 6, memory 2; ~189 branches short).
- Gotcha (confirmed): `cargo +nightly llvm-cov -p bot --branch` (cargo-llvm-cov 0.9.1) runs every test but reports bot and saengharness 0/0 - their own crate is not instrumented through the wrapper (common/memory/harness measure fine). Workaround that works:
  `CARGO_TARGET_DIR=<outside repo> RUSTFLAGS="-C instrument-coverage -Z coverage-options=branch --cfg coverage" LLVM_PROFILE_FILE="<dir>/x-%p-%m.profraw" cargo +nightly test -p <pkg> -j 4 -- --test-threads 4`,
  then `<sysroot>/lib/rustlib/x86_64-pc-windows-msvc/bin/llvm-profdata merge -sparse <dir>/*.profraw -o m.profdata` and `llvm-cov export -format=text -summary-only -instr-profile=m.profdata <exe> -object <exe2> ...` over the test exes in `<target>/debug/build/<pkg>/*/out/*.exe` (nightly cargo puts them there, not `deps/`). Filter `data[0].files` to `crates/<pkg>/src/`.
- Cost: nightly toolchain + llvm-tools (`rustup toolchain install nightly --profile minimal --component llvm-tools-preview`), a cold target dir of 7.5 GB, per package bot 162 s, saengharness 135 s, common 70 s, harness 58 s, memory 36 s. Delete the target dir after.
- Remeasured 2026-10-31 on main `1a8d201`, same nightly, all tests passing, after the repo-goal coverage push (S11.32–S11.81):
  common 81.0% (1463/1806), memory 89.5% (931/1040), harness 82.3% (1334/1620), bot 81.1% (7052/8699), saengharness 80.2% (69/86), xtask 81.4% (891/1095).
  Files with branches below 80%: common 17/43, memory 4/21, harness 8/27, bot 53/171, saengharness 1/2, xtask 6/21.
  Lowest of the newly covered files: `bot/src/agy_api/mod.rs` 50% (15/30), `common/src/process/metrics.rs` 50% (2/4), `common/src/process/pty.rs` 57% (16/28), `bot/src/backends/claude_env.rs` 66% (21/32), `common/src/process/job.rs` 71% (24/34), `common/src/codegraph.rs` 71% (101/142).
  Test exes listed with `cargo +nightly test -p <pkg> --no-run --message-format=json` (field `executable`) instead of globbing `build/`. Per package: bot 223 s, saengharness 154 s, memory 107 s, harness 68 s, common 39 s, xtask 26 s; target dir 6.3 GB.
  Gotcha: the saengharness export also holds every workspace crate's files (0% from the root exe); keep only paths starting `src/`.
- Lesson: `--branch` is unstable (`warning: --branch option is unstable`); gating on it would tie every commit to a pinned nightly and block 45 files - the repo goal queue can use the list instead.
## test-layout
- One integration-test binary per package (2026-10-24, disk): each linked test exe carries every
  dep, so 247 `tests/*.rs` files = 237 exes (6.6 GB) + pdb per build. Packages `saengharness` (root),
  `bot`, `common`, `harness`, `memory`: `autotests = false` + `[[test]] name = "all"`,
  `path = "tests/all.rs"`; `all.rs` holds shared helper mods (`fake`, `azdo_fake`,
  `models_fake`, `common_curated`; root ones via `#[path = ...]`) then one `mod <stem>;` per file.
  Test files reach helpers as `use crate::<helper>;`.
- New test file: add `mod <stem>;` to that package's `tests/all.rs` (sorted);
  [check-tests](#check-tests) rejects the commit otherwise.
- Standalone: `crates/harness/tests/rule_hook.rs` (`[[test]] rule_hook`) sets process env
  `SAENGHARNESS_RULE_HOOK`, which `harness/src/tools/terminal.rs` reads; bundled it would leak into
  every harness test. `crates/common/tests/log_panic.rs`, `error_webhook_panic.rs` (`[[test]]`
  each): the panic hook logs through the global subscriber, which a process sets once.
- Inside `all` a test's `module_path!()` is `all::<stem>`, not `<stem>`; assert on
  `module_path!()`, never a hardcoded stem.
- Run one file: `cargo test -p <pkg> --test all <stem>::` (root: no `-p`); one test:
  `--test all <stem>::<path> -- --exact`. Doc refs keep `<pkg>/<stem>::<path>`; `smoke`
  maps them via `checks_doc::TestRef::in_targets`.
- Child-process self-runs need the module prefix: `tools_exec::bash::log_probe_child`,
  `tools_web::log_probe_child`.
- Profile: `[profile.dev.package."*"] debug = false` (deps carry no debug info; workspace crates
  keep `line-tables-only`, so panics still show file:line).
- Fixture drop order (2026-11-12): a fixture that owns a `TempDir` and anything opened inside it
  (SQLite `Connection`, a store `Arc`) declares the `TempDir` LAST (struct field / tuple
  element / `let`): fields drop in declaration order, locals in reverse, and on Windows a dir
  holding an open file is not removable (`TempDir` swallows the error, the `.tmp*` dir stays).
  Never `std::mem::forget` a `TempDir`. Proof test:
  `common/store_migrations::a_fixture_that_drops_its_dir_before_its_connection_leaks_the_dir_on_windows`;
  live count: smoke S8.23 ([agent-lessons](agent-lessons.md#smokes) "TempDir before the connection").
- Store outlives the test body (2026-11-12): a bot fixture whose `tokio::spawn`ed server/job/loop
  keeps the store `Arc` past the body (`lounge::server`, `kanban_api::server`, `memory_api::api`,
  `kanban_runner::fixture`, `jobs::Rig`, `lifecycle::wired`/`Bot::assemble` tests), or a test that opens a second store over the same file
  (`daily_work::store`, the `commands` wakeup tests), and `models_fake::Env`
  (its `tmp` ends up in such fixtures) own a `crate::scratch::Scratch` instead of a `TempDir`:
  same `path()`, and when the one-shot removal fails it re-removes the dir (retry <= 2 s) from a
  thread-local destructor at test-thread exit, after the runtime dropped the holder.
  `crates/bot/tests/scratch/mod.rs` is standalone so both the bot and the root test binary
  include it (`#[path]` in `tests/all.rs`, like `models_fake`). Tests: `bot/scratch_dir::*`.
  Not fixable there: a store pinned in a process-wide `OnceLock`
  (`kanban_runner::the_first_installed_runner_stays`), one dir per binary.

## smoke
```
cargo xtask smoke [--through M<n>] [--checks <file>]
```
- Runs the live `#[ignore]` smokes the `S` rows of [smoke-checks](smoke-checks.md) cite; ticks
  each passing row with today's UTC date and writes the file back (CRLF kept; a re-run replaces
  the date). Milestone end, after `cargo xtask test --all`; must exit 0 for the milestone
  ([AGENTS.md](../AGENTS.md) Milestone loop). Standing approval (our tests); costs real quota.
- One cargo run per `<pkg>/<target>`: `cargo test -p <pkg> --test <target> -- --ignored --exact
  <paths>` (paths deduped), echoed to stderr as `smoke: cargo ...`; a target bundled into `all`
  runs as `--test all` with `<target>::<path>`, one cargo run per file (2026-10-24: one run for
  every bundled smoke ran ~80 live smokes concurrently; 10 rows failed on Discord/CLI contention,
  3 of them passed when rerun alone). The [disk](#disk) guard runs first.
- `--through M<n>`: only rows <= M<n>; a `todo` row there fails. Without it every `S` row runs and
  `todo` rows only print. An `owner` row (ref `owner`: the soak, S9.2) prints
  `S<m>.<k> owner` and never fails, with or without `--through` (2026-11-01). `--checks <file>`: default `docs/smoke-checks.md`.
- Output, one line per row: `S<m>.<k> ok`, `S<m>.<k> FAILED` plus `  <its panic message (file:line:col)>`
  (`test_task::failure_of`; no `---- <test> stdout ----` block: the first error line),
  `S<m>.<k> todo`, `S<m>.<k> owner`. Invalid doc: its format failures (see [smoke-checks.md rows](#smoke-checksmd-rows)), exit 1, nothing
  run.
- Exit 0 all ran rows passed; 1 a row failed, a `todo` in range, or doc invalid; 2 bad option,
  unreadable/unwritable file, cargo not spawnable.
- Real run 2026-10-22, `--through M4`: S4.1, S4.3, S4.4, S4.2 ok, exit 0.
- Gotcha (confirmed 2026-10-23): `test --all` then `smoke` grew `target/debug/deps` to 56 GB and
  filled C: (3 MB free); 14 rows FAILED with `linking with link.exe failed: exit code: 1140` /
  `1180` (LNK1180 = out of disk), not code bugs. Fix: delete stale `target/debug/deps/*.exe|*.pdb`
  (`find target/debug/deps -maxdepth 1 \( -name '*.exe' -o -name '*.pdb' \) -mmin +30 -delete`)
  and `target/debug/incremental`, rerun. Check `df -h /c` >= 40 GB before a milestone close.
  Since 2026-10-24 (TODO Disk D1–D6): one test binary per package ([test-layout](#test-layout)),
  deps without debug info, the [disk](#disk) guard prunes before `test`/`smoke`, worktrees share
  `target/` ([worktrees](worktrees.md)).

- Gotcha (confirmed 2026-10-25): `smoke_install::*` rows (S10.5, S10.13, S10.14) FAIL under
  `cargo xtask smoke` with ``failed to remove file `...\target\debug\xtask.exe` ``: the smoke runs
  `cargo xtask install`, which relinks the `xtask.exe` the smoke runner itself runs from. Not a
  code bug; they pass run directly: `cargo test -p saengharness --test all -- --ignored
  smoke_install::` (3 passed, 26.6 s warm). Fixed 2026-10-25 (`smoke::free_built_exe`): before
  any row the runner renames its running image to `<target>/debug/smoke-runner/xtask.exe` and
  copies it back (mtime kept, cargo sees it fresh), so the built exe is a file no process runs.
  A re-exec from a copy did not work: `cargo run` keeps the built exe running until the child
  exits. A stale `smoke-runner/xtask.exe` still running (two smokes at once) fails with
  `cannot remove (another smoke running?) ...`, exit 2. Smoke: S10.15.
- Gotcha (2026-10-25): a row whose text spans a line break (e.g. a reply with blank lines) breaks
  the parse (`ticked S<m>.<k> needs a 4th field YYYY-MM-DD`); write `\n` in the row text. One test
  ref per row: a glob such as `install_* (3)` fails `is not <package>[/<target>]::<test path>`.

## config-set
```
cargo xtask config-set <key> <value> [--section <name>] [--file <path>] [--dry-run]
```
- Rewrites ONE `key = value` line of a TOML config; every other byte kept (CRLF, BOM, indent,
  trailing `# comment`). For the owner's live config, whose values agents must not read
  (AGENTS.md); boot repair only adds missing keys, never changes one.
- Default `--file` = `<repo>/config.toml`; the running bot reads
  `%LOCALAPPDATA%\Saengharness\config.toml`, so run `install.cmd` after (or pass that path).
- `<value>` = TOML literal: `200`, `'"text"'`, `true`. `--section` = table name without brackets
  (`saengharness`, `profile_x`); needed when the key sits in more than one table.
- Output (never a value): `config-set: [<section>] <key> at <file>:<line> changed|unchanged|would change`.
- Exit 0 ok; 2: `<key> not found[ in [<s>]]`, `<key> is in [a] line n, [b] line m; pick one with --section`,
  `<key> = <value> is not valid TOML: ...`, missing file, bad option.
- Line-based (`xtask/src/config_set.rs`): a `key =` line inside a multi-line string would match; no
  config holds one. Write = temp file + rename.
- Example (owner 2026-11-14): `cargo xtask config-set goal_continuations 200`.
- A key new in `config.example.toml` and not yet in the file exits 2 `<key> not found in [<s>]`;
  `cargo xtask install` (repair) adds it with the example default, then set it.
  Seen 2026-12-07: `models_card_timeout_s`.
- Smoke: [smoke-config-set](#smoke-config-set).

## disk
```
cargo xtask disk [--floor <GB>] [--dry-run]
```
- Free space of the drive holding the target dir (`cargo metadata` `target_directory`: env
  `CARGO_TARGET_DIR`, `.cargo/config.toml` incl. the shared [worktrees](worktrees.md) one; else
  `<repo>/target`). `test` and `smoke` run it first with `disk::FLOOR_GB` (20). Measured 2026-10-24 from a clean
  `target/debug`: `test --all` leaves 5 GB, + `smoke --through M8` 6 GB (was ~60 GB peak).
- Under the floor: deletes `target/debug/deps/*.exe|*.pdb|*.dwp` + extension-less files (Unix
  test binaries) and `target/debug/incremental/`; keeps `.rlib`/`.rmeta`/`.d`/`.dll`/`.lib`, so
  the next build relinks, no recompile. A file a running cargo holds open stays.
- Output: `disk: <n> GB free (floor <n> GB)`; pruned: `disk: pruned <x.y> GB (<n> test
  binaries/pdb + incremental; ...)` (`would prune` with `--dry-run`, nothing deleted).
- Exit 0 free >= floor (after pruning); 2 still under:
  `` xtask disk: only <n> GB free on the target drive after pruning, floor <n> GB; free space elsewhere or `cargo clean` (docs/dev-scripts.md#disk) ``;
  2 also on bad option or unreadable free space.
- Free space API: `GetDiskFreeSpaceExW` (windows-sys, Windows) / `statvfs` (libc, Unix).
- Smoke: [smoke-disk-guard](#smoke-disk-guard).

## git-hooks
- `.githooks/pre-commit` (sh run by git; Git for Windows ships sh; LF via `.gitattributes`,
  mode 100755): prepends `$HOME/.cargo/bin` to PATH, then `cargo xtask gate`, which runs
  check-runtime + check-branch + check-author + check-fmt + check-config +
  check-lang + check-silent + check-tests in one
  process and
  prints each check's timestamp and milliseconds ([gate](#gate)); non-zero rejects the commit.
  `check-tests-pass` is not in the chain since 2026-11-21 (it was 96.5% of a commit's cost): run it
  by hand, `cargo xtask check-tests-pass`, before a merge.
- `.githooks/pre-push` (same setup): `cargo xtask check-push` reading git's push lines; non-zero
  rejects the push ([check-branch](#check-branch)).
- `.githooks/post-commit` + `.githooks/post-rewrite` (git-guard, [git-guard](git-guard.md)):
  post-commit always runs — `--no-verify` skips only pre-commit/commit-msg — and stamps every
  commit into `<git-common-dir>/git-guard.log` as `ok` (pre-commit's pending marker present)
  or `no-verify` (bypassed); post-rewrite stamps rewritten commits `rebase`. The bot's
  `git_guard` scan reads that log and alerts the main channel ([git-guard](git-guard.md)).
  Install comes free with `core.hooksPath .githooks`.
- Enable once per clone: `git config core.hooksPath .githooks`, plus the commit address ([check-author](#check-author)).
  Check: `git config core.hooksPath` prints `.githooks`.
- The seven smoke tests serialize on the file-local `HOOK_RUN` mutex: parallel `cargo xtask`
  invocations relink the shared xtask.exe while another invocation executes it, failing with
  os error 5 (Access denied) - the merge gotcha at [merge](#merge), seen live 2026-10-28.
- Incident (2026-10-28, fixed): git calls from a test that inherited the hook's `GIT_*` env
  (before `util::git_env` scrubbed them) left `core.worktree = <worktree path>` written into
  the shared repo config (exact writer command unknown, suspected: init/worktree under the
  leaked env). Symptom: `git status` in the main checkout scanned the worktree instead - its
  committed files showed as phantom untracked entries that `ls` could not see, and the shared
  index picked up worktree content (later EOL-only `M` noise over ~170 files after unsetting).
  Fix: `git config --unset core.worktree` (one command; linked worktrees unaffected), then
  `git checkout -- .` in the main checkout (content verified unchanged: `git diff` empty).
  Check first whenever status and `ls` disagree: `git config core.worktree; git rev-parse --show-toplevel`.
- The hook inherits the agent shell's `SAENGHARNESS_*`/`HARNESS_*` (and `CLAUDE_CONFIG_DIR`), and
  those reach the package tests: ~100 `bot` tests fail, the verdict reads `pass rate 96.1%
  (2509/2611)` on a tree that is green when the same tests run clean. Commit with them unset -
  [git-hooks-env](git-hooks-env.md) has the `ENVU` one-liner.
- A commit the owner did not ask for in the same turn never reaches these hooks: the in-turn rule
  hook rejects it first with `Blocked by the owner's rules. R4 (Commits): ...`
  ([rule-check](rule-check.md)). The fix is the owner's word - env fixes, a bigger memory cap or
  a retry change nothing.
- Never bypass with `git commit --no-verify`.

## test-bot
```
cargo xtask test-bot [--dry-run]
```
- Starts the test bot in the foreground ([Open](architecture.md#open) 37,
  [lifecycle](lifecycle.md#test-bot)): `cargo build -p saengharness` (debug: a release exe asks for
  UAC), then `<target>/debug/saengharness --config <repo>/.dev/config.toml`; `<target>` = env
  `CARGO_TARGET_DIR` (a relative value is taken from the repo), else `<repo>/target`.
- Needs `.dev/config.toml` (the owner copies `config.toml` there; never staged). Missing:
  `xtask test-bot: <repo>\.dev\config.toml missing: copy config.toml there (else the bot creates it from the embedded config) and set the test channel in it`,
  exit 2, nothing built.
- Channel guard (`check_channel`), before the `--dry-run` output and any build:
  `DISCORD_CHANNEL_ID` of `.dev\config.toml` (a leftover `config.local.toml` is ignored; names flattened as `common::config::file`: `KEY` or `[section] key`), must be all digits
  and differ from env `DISCORD_CHANNEL_ID` of the xtask process (trimmed): the channel of the bot
  hosting the shell (the hosting bot exports its own into every child). No env value (the owner's
  terminal): only the digits check. The repo-root config is not compared: it names the bot's own
  channel, the test channel until the real bot runs there
  ([architecture](architecture.md#amendments-after-the-gates), gate B). Refusals, exit 2:
  `xtask test-bot: DISCORD_CHANNEL_ID missing in <dev config>: set the test channel in <dev config>`,
  `xtask test-bot: DISCORD_CHANNEL_ID "<value>" in <file> is not a channel id: set the test channel in <dev config>`,
  `xtask test-bot: DISCORD_CHANNEL_ID <id> in <file> is the hosting bot's channel (env DISCORD_CHANNEL_ID): set the test channel in <dev config>`.
  A TOML syntax error prints `<file>:<line>: <message>`, never the line (the file holds secrets).
- Env: cleared, then only `KEEP` in `xtask/src/test_bot.rs` (OS, shell and CLI basics, any case)
  plus `SAENGHARNESS_DATA_DIR=<repo>/.dev`: lock, DB and logs land in `.dev\`. Why: the hosting bot
  exports `DISCORD_*`, API keys and its own prefixed settings into its children, and env beats both config files.
- `--dry-run`: prints `would run: <exe> --config <config>` and `env: <kept names, sorted>` (never
  values), exit 0; builds and starts nothing.
- Any other option: `xtask test-bot: unknown options ["--all"]; usage: cargo xtask test-bot [--dry-run]`,
  exit 2.
- Output: `running: <exe> --config <config>`, then the bot's own output. Build failure
  `xtask test-bot: build failed: <first error>`; exe not launchable
  `xtask test-bot: <exe>: <error>`; both exit 2.
- Stop: Ctrl+C (the bot shares the terminal's console, so it leaves it visible).
- Exit: the bot's exit code (1 when it has none); 2 usage or setup error.
- Real (M2.6): `xtask test-bot: C:\1\_Rust\Saengharness\.wt\lifecycle\.dev\config.toml missing: copy config.toml there and set the test channel (the bot would create it from the embedded main config)`.
- Real (2026-10-21, R5): `.dev\config.local.toml` written (coexistence sample, test channel);
  `cargo xtask test-bot --dry-run` printed `xtask test-bot: C:\1\_Rust\Saengharness\.dev\config.toml missing: copy config.toml there (the bot would create it from the embedded main config); the test channel goes in config.local.toml beside it`,
  exit 2: the owner copies `config.toml` to `.dev\`.
- Real (2026-10-21, gate B): from a session of another bot (env `DISCORD_CHANNEL_ID` set, the
  repo-root and both `.dev\` files naming the bot's own channel) `cargo xtask test-bot --dry-run`
  printed `would run: C:\1\_Rust\Saengharness\target\debug\saengharness.exe --config C:\1\_Rust\Saengharness\.dev\config.toml`
  and the kept names, exit 0.
- Tests: `cargo test -p xtask test_bot` (7).

## deploy
- Owner only; agents never run it. Same for the startup task.
- Dropped (owner gate C, 2026-10-31, M9.8): `cargo xtask install` already builds, stops, copies and
  starts; `deploy` stays an unknown task (`xtask: unknown task
  "deploy"; tasks: …`, exit 2). Hidden start: [lifecycle](lifecycle.md#hidden-start-relaunch_hidden_if_shown-needs_hidden_relaunch-hidden_relaunch_args).

## install
```
install.cmd           (double-click; args pass through to install.ps1)
install.ps1 [-Dir <path>] [-Config <file> | -New] [-ReplaceConfig] [-Channel <id>] [-Owner <id>]
            [-Backend <key>] [-NoAutostart] [-AddPath] [-NoStart] [-DryRun] [-NonInteractive]
            [-StateFile <file>]
cargo xtask install [--dir <path>] [--config <file> | --new] [--replace-config] [--channel <id>]
            [--owner <id>] [--backend <key>] [--no-autostart] [--no-start] [--dry-run]
            [--prepare-root]
```
- A new or edited `assets/system-prompts/*.md` reaches the bot only through a rebuild (`cargo xtask install`): `crates/bot/build.rs` embeds the files at build time (`[anvil] system_prompt` in config.md).
- Installs the release bot on this machine from the local clone, ready to use (Windows; Linux below;
  other OSes exit 2). Owner runs it (it creates
  the startup task through the bot); agents only `-DryRun` / `-NoStart` into a temp dir, by
  absolute path ([gotchas](#gotchas)).
- `install.cmd` (repo root, CRLF): host = `pwsh` when `where pwsh` finds it, else `powershell`
  (5.1); `<host> -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*`; `pause` only
  on a non-zero exit.
- `install.ps1` (PowerShell 7 or Windows PowerShell 5.1, ASCII; banner shows `PowerShell
  <version>`): wizard, UI only; output `-> step`, `[OK]`, `[!]`, `[X]`. Not admin and not
  `-NoStart`/`-DryRun`: relaunches itself elevated with the same host (`Start-Process
  (Get-Process -Id $PID).Path -Verb RunAs`, bound params re-quoted) and the first window exits.
  A parameter given skips its step; `-NonInteractive` takes defaults. Steps:
  0. saved answers: `-StateFile` (default `%LOCALAPPDATA%\Saengharness\install-last.json`)
     exists: shows them, `1) use them 2) start over` (`-NonInteractive` uses them); none:
     `1) install with the defaults 2) choose each step` (`1` = `-NonInteractive` defaults).
     Timed (`Read-TimedChoice` / `Read-KeyWithin`, `[Console]::KeyAvailable` poll): no key in
     5 s = `-> no key in 5 s: installing with the saved answers|defaults`, log `answer: <title>
     = timeout 5s`, then no further question (go/cancel included); no real console = timeout at
     once; a wrong key restarts the 5 s. Use = each
     saved answer fills its step as if passed (parameters still win); replayed exactly: a saved `Config`
     file or `New` replaces the installed config every run (`--replace-config`, old one backed
     up to `.bak-<secs>`); saved file gone (full path; the clone was renamed or moved) = `[!] saved config file
     not found, ignored: <file>`, then step 3 as if none was saved: the installed config is kept, with none
     installed the prompt or its default; only a passed `-Config` fails with `[X] config not found: <file>`, exit 1; `New`
     with no token and no prompt (5 s timeout, `-NonInteractive`) = `[X] saved answer "create
     new" needs the token: set SAENGHARNESS_INSTALL_TOKEN or start over`, exit 1; both empty =
     installed config kept without asking. Written after every successful non-`-DryRun` install (JSON: `Dir`,
     `Config`, `New`, `Channel` (typed only, `""` = keep current), `Owner`, `Backend`,
     `Autostart`, `AddPath`); never the token or `-ReplaceConfig`. Unreadable file: `[!]
     ignoring unreadable saved answers <file>`, wizard runs fresh. An over-the-shoulder admin
     elevation reads that admin's `%LOCALAPPDATA%`.
  1. prerequisites (`Install-Prereqs`, table `$Prereqs`): Git (`git.exe`), Rust (`Find-Cargo`:
     `CARGO` env, `%USERPROFILE%\.cargo\bin\cargo.exe`, PATH), VS Build Tools C++ (`Test-Msvc`:
     `vswhere -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64`), Node.js (`node.exe`).
     Any missing: `[!] missing: <names>`, then `step 1/9: install <names> with winget?` `1) install
     them 2) skip (continue without) 3) cancel` (exit 0); asked even after the 5 s timeout, so
     nothing installs without a yes; `-NonInteractive` installs nothing and prints the commands; no
     `winget` = warn. Yes: `winget install -e --id <id> --silent --disable-interactivity
     --accept-package-agreements --accept-source-agreements` per tool (`Git.Git`,
     `Rustlang.Rustup`, `Microsoft.VisualStudio.BuildTools` + `--override "--quiet --wait
     --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"`,
     `OpenJS.NodeJS.LTS`), winget output to the log only; session PATH reloaded from the registry;
     `[OK] <name> installed` or `[!] <name> still missing`. `-DryRun`: `would run: winget ...`.
     Then cargo or MSVC still missing = `[X]` + fix, exit 1; no git / node = warn only (no node =
     exe without REA).
  2. folder: Enter = `%LOCALAPPDATA%\Saengharness`, or type/paste. Then, every run, before step 3:
     `install --prepare-root` (`--dry-run` with `-DryRun`) via `Invoke-Xtask` (same filter as
     step 9); non-zero = `[X] root config.toml prepare failed; log: <file>`, exit 1.
  3. config: installed `config.toml` exists: `1) keep 2) replace` (`-NonInteractive` keeps unless
     `-ReplaceConfig` or a saved `Config`/`New`). Else `1) <repo>\config.toml 2) paste path 3) create new`; new asks the
     owner id (optional), backend `1) anvil 2) claude 3) agy` (an old saved or passed `harness` / `gemini` is written as `anvil` / `agy`).
  4. token: hidden `Read-Host -AsSecureString` (env `SAENGHARNESS_INSTALL_TOKEN` wins), every run,
     any config source: Enter keeps what the landing config has; a typed token is written into
     it (never saved to the answers, never logged beyond `(given, hidden)` / `(kept)`); a saved
     answer `New` with no token and no prompt (5 s timeout, `-NonInteractive`) = `[X] saved
     answer "create new" needs the token: set SAENGHARNESS_INSTALL_TOKEN or start over`, exit 1; no
     token anywhere else = `[!] no token: set DISCORD_BOT_TOKEN in config.toml before the bot can
     connect`.
  5. channel id: shows the current value of the config (a leftover `config.local.toml` is ignored); Enter keeps, digits only.
  6. autostart at logon `1) yes 2) no`.
  7. add `<dir>` to user PATH `1) yes 2) no` (default no; HKCU `Path` raw `REG_EXPAND_SZ`,
     appended when absent, broadcast via a dummy user var; never the machine PATH; an
     over-the-shoulder admin account writes that admin's HKCU).
  8. summary (token shown `(hidden)` / `(kept)` / `(none)`), `1) install 2) cancel`.
  9. `cargo run --manifest-path <repo>\xtask\Cargo.toml -- install <flags>`, token via env;
     `install: ` lines shown as `[OK]`. Ends with `Install finished|FAILED - press any key to close` (`[Console]::ReadKey`;
     `Press Enter to close` when stdin is redirected) unless `-NonInteractive`.
  `target\` stays after an install (owner 2026-12-04), so the next one builds only what changed; it grows
  with every toolchain or dependency change: [clean](#clean) by hand frees the disk.
  Helpers testable by dot-sourcing (`Main` runs only when not dot-sourced): `ConvertTo-Choice`,
  `Test-Digits`, `Add-PathEntry`, `Get-TopKey`; a driver overrides `Read-KeyWithin` after the
  dot-source (the script's own definition would replace an earlier one). Exit 0 installed or cancelled, 1 on failure.
- Linux (`xtask/src/install_linux.rs`, the Linux installer): `cargo xtask install` dispatches there under `cfg(target_os = "linux")`; other OSes: `xtask install: supported OSes: Windows (Task Scheduler + UAC) and Linux (systemd --user)`, exit 2. Run as the normal user; root needs `--allow-root` (then a system unit in `/etc/systemd/system`).
  ```
  cargo xtask install [--dir <path>] [--config <file> | --new] [--replace-config] [--channel <id>]
      [--owner <id>] [--backend <key>] [--no-autostart] [--no-start] [--dry-run]
      [--non-interactive|-y] [--jobs <n>] [--target-dir <path>] [--clean] [--allow-root] [--help]
  ```
  Shared flags parse through `install::parse` (same rules as Windows); `--prepare-root` and `--now` are Windows-only (usage error). `--jobs` default 4 (positive number), `--target-dir` default env `CARGO_TARGET_DIR`, else `${XDG_CACHE_HOME:-~/.cache}/Saengharness/target` (never the repo: it may sit on NTFS), `--clean` deletes only that default dir, `--dir` default `${XDG_DATA_HOME:-~/.local/share}/saengharness`. Empty XDG vars count as unset.
  Steps (`install: step n/6: ...`): 1 prerequisites `cargo git cc curl` (missing = hint + exit 1, only a warning with `--dry-run`; installs nothing; no `systemctl` = autostart off with a warning); 2 `install::prepare_root` (repo `config.toml` from the example, repair, touch `crates/common/build.rs`); then `Build and install now? [Y/n]` when stdin is a terminal and not `-y`/`--dry-run`; 3 `cargo build --release -p saengharness --jobs <n>` with `CARGO_TARGET_DIR` set, retried once at `--jobs 2` after a rustc OOM (`install::out_of_memory`; only when `<n>` > 2); 4 copy to `<dir>/saengharness.new` (0755), rename over `<dir>/saengharness` (safe while the old one runs); 5 `<dir>/config.toml` seeded when absent or `--replace-config` (old one backed up `.bak-<secs>`, picks carried), edits applied (`DISCORD_BOT_TOKEN`, `DISCORD_CHANNEL_ID`, `DISCORD_OWNER_ID`, `[saengharness] backend`; no `autostart` key), written 0600 via temp + rename; token from env `SAENGHARNESS_INSTALL_TOKEN`, else a hidden `/dev/tty` prompt (`stty -echo`), plus a channel prompt; never on argv, printed (`(hidden)`) or logged; 6 `saengharness.service` in `${XDG_CONFIG_HOME:-~/.config}/systemd/user`: `daemon-reload`, `enable`, `restart` (`--user`); `--no-start` = no restart, `--no-autostart` = no unit (prints the manual command). Unit text: `unit_text` (`%` doubled; a quote or newline in `--dir` is refused). Non-root prints the `loginctl enable-linger` hint.
  Output `install: ...` / `install: warn: ...` (stderr); log `${XDG_STATE_HOME:-~/.local/state}/Saengharness/logs/install-<yyyymmdd-HHMMSS>.log` (mode 0600, `<time> <LEVEL> <text>`, cargo output as DEBUG), newest 20 kept. Exit: 0 installed / dry run / cancelled / `--help`; 1 failure (`install: error: <cause>`); 2 usage error (`xtask install: <cause>; usage: ...`).
  Not covered: the bash `ERR` trap (errors carry their cause), `realpath -m` (a relative path is joined to the cwd; `..` and symlinks are not resolved). The side-effect code (`effects`) compiles on every OS; only the `cfg(unix)` lines (uid via `libc::geteuid`, mode 0600 in `private_options`, chmod 0755 in `make_executable`) are not compiled on Windows (stubs: non-root uid, default mode, no-op). Unit tests run on any OS (`cargo test -p xtask install`); the real install flow is unrun.
- Debug log (read it first when an install fails): `-LogFile`, default
  `%LOCALAPPDATA%\Saengharness\logs\install-<yyyyMMdd-HHmmss>.log`, one per run, newest 20
  kept (`Remove-OldLogs`); path printed under the banner (`  log: <file>`) and in every `[X]` line.
  The UAC relaunch gets `-LogFile` too, so both windows write one file. Line:
  `<yyyy-MM-dd HH:mm:ss.fff> <LEVEL> <text>`, LEVEL = `INFO` (`->` lines, `run:`, `exit <code>
  after <n>s`), `OK` (`[OK]`), `WARN` (`[!]`), `ERROR` (`[X]`, `at: <position> stack: <trace>` on
  a throw), `DEBUG` (log only): `start: script|host|ps|edition`, `start: user|admin|os|cwd`,
  `start: params=`, `saved answers: <json> reuse=`, `vswhere:`, `answer: <prompt> = <value>`
  (token only `(given, hidden)` / `(skipped)`), `decided: dir|keep|replace|config|new|token|channel`,
  `decided: autostart|add_path|nostart|dryrun`, `relaunch elevated: <host> <argv>`,
  `xtask: <args> (cargo= manifest=)`, every raw xtask line, `xtask: exit <code> after <n>s`,
  `user PATH before:`. Grep: `rg ' (ERROR|WARN) |exit ' <log>`; a run with `exit 0 ... (handed to
  the elevated copy)` and nothing after = the UAC copy never started (declined or blocked).
- `cargo xtask install` (`xtask/src/install.rs`), the logic: `prepare_root` first, every run
  (owner, 2026-10-25): `<repo>\config.toml` missing = copy of `config.example.toml`; then
  `common::config::repair::repair` against the example on disk (not the copy xtask embedded;
  renames an old `[harness]` table to `[anvil]`, then adds missing keys, backup
  `<file>.bak-<unix secs>`); then touch `crates/common/build.rs` so the build
  embeds it even when the installed config is kept, skipped when the newest
  `<target>/release/build/common-*/out` (by `embedded_config.rs` mtime, which must say `Some`) holds
  the same `config.toml` bytes (`last_embedded`, newest `embedded_config.rs` under `target/release/build/common-<hash>/out` (old cargo layout) or `common/<hash>/out` (cargo 1.100); a touch = ~10 min rebuild of `common` + dependents) ([config gotcha](config.md#embedded-config-and-startup-repair-repairbootstrap));
  a broken root config = exit 2 `xtask install: root config: <parse error>`. `--prepare-root` stops
  there (exit 0). Then `cargo build --release -p saengharness` (release embeds the `requireAdministrator` manifest, the
  repo-root `config.toml`); `create_dir_all <dir>`.
  Staged update (owner 2026-11-09, drain-then-swap; [update](update.md)): when a process runs
  exactly `<dir>\saengharness.exe` (`running`, the `stop` match without stopping; a PowerShell
  failure = exit 2 `could not tell whether <exe> runs`) and no `--now`: no stop, no copy; the
  config steps below run, then `stage` copies the build to `saengharness.exe.new.tmp` and renames it
  over `saengharness.exe.new` (each rerun replaces it: the bot swaps the newest), prints `install:
  update staged <dir>\saengharness.exe.new; the running bot swaps it in when no job runs`, exit 0, no
  start. The running bot parks new jobs, swaps `.new` in once idle and restarts
  ([update](update.md)). `--now` or no running bot: the copy path below, then a leftover `.new` is
  removed (`stage: removed stale`, else `install: warn: stale <file> not removed`). Dry run
  prints `would stage:` instead of `would stop:`/`would copy:`.
  Copy path: stop every
  `saengharness` process whose image path is exactly `<dir>\saengharness.exe` (PowerShell
  `Stop-Process -Force`, wait 15 s; other copies such as the test bot untouched); copy the exe
  (`replace_exe`: `os error 32` = `install: warn: <exe> in use, retry <n>: <error>`, stop + copy again every
  1 s, 30 tries, then exit 2 `copy <exe>: still in use after 30 tries: <error>`; any other copy error fails at once);
  seed `<dir>\config.toml` when absent or with `--replace-config` (old file to
  `<file>.bak-<unix secs>`; a replace carries the old file's runtime picks into the seed text,
  `seed_text` -> `common::config::picks::carry` ([runtime picks](config.md#runtime-picks-picksrs),
  owner 2026-11-01: the saved `Config` answer replays `--replace-config` every install and reset
  the dashboard picks); output `install: kept pick [anvil] default_profile` per carried key,
  `install: dropped pick [profile_x] effort (section gone|profile gone)` per skipped one, debug
  `picks: carried=N skipped=N`, names only; a file that does not parse = `install: warn: picks not carried: <error>` and the
  plain seed), else keep (a leftover `<dir>\config.local.toml` is ignored, left as it is); apply the edits; start
  the exe detached (`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB`;
  access denied by the installer's job: retried without breakaway, debug `start: breakaway
  denied; started inside the job`; cwd `<dir>`, env scrubbed like
  [test-bot](#test-bot) with `SAENGHARNESS_DATA_DIR=<dir>`). Its boot creates the `Saengharness`
  onlogon task `/rl highest` ([tray](tray.md#startup-task-startup_task)).
- Edits (`set_key`: replace, else insert first in the section, else append the section; `""` =
  top level, before the first header; keeps CRLF/LF and every other line): `[saengharness] autostart`
  `"true"` (`""` with `--no-autostart`); `DISCORD_BOT_TOKEN` from env `SAENGHARNESS_INSTALL_TOKEN`
  (blank skipped, printed `(hidden)`); `DISCORD_CHANNEL_ID` / `DISCORD_OWNER_ID` (digits only);
  `[saengharness] backend`. Each goes to `config.toml` (`apply`), after the merge, so it wins.
- Options: `--dir` default `%LOCALAPPDATA%\Saengharness` (data dir = config dir, so lock, DB, logs
  land there); `--config` default `<repo>\config.toml`; `--new` seeds `config.example.toml`
  (excludes `--config`); `--no-start` skips the start (no task until the first start);
  `--dry-run` prints `would create|repair|embed|build|stop|copy|seed|keep|set|start` lines, changes
  nothing (a root config still missing does not fail the seed check). The craft/REA tools ride
  inside the exe ([craft](craft.md#vendored-tools)): the first boot extracts them and points
  `[craft]` / `[rea] command` at the copies — the installer writes neither.
- craft-anything = built from `vendors/craft-anything-patched` by [craft-build](#craft-build)
  right before the bot build (owner 2026-11-17; was the pinned release zip): no release API, no
  download; an unchanged source skips the craft build ([craft](craft.md#vendored-tools));
  `--dry-run` prints `would build: cargo xtask craft-build ...` + `would build: cargo build
  --release -p saengharness --jobs 4`.
- rea-agents, cua-driver, rust-anything = newest upstream release on every install (owner
  2026-12-09): the bot build runs with env `SAENGHARNESS_VENDOR_STAMP=<unix secs>`
  (`install::build_env`, also `install_linux.rs`); `crates/bot/build.rs` reruns on it
  (`rerun-if-env-changed`; [freshness](craft.md#vendored-tools)).
  `SAENGHARNESS_VENDOR_CHANNEL=pinned` in the install's env forces the pins. Output: one `warning: bot@...: vendored: <tool> <ver> source=latest|cache|pin`
  per tool, plus `vendored: <tool> latest unavailable (<reason>), using <cache|pin> <ver>` on a
  fallback ([craft](craft.md#vendored-tools)).
- The install build also runs with env `CARGO_PROFILE_RELEASE_INCREMENTAL=true`
  (`install::INCREMENTAL_ENV`, also `install_linux.rs`; owner 2026-12-11; `[profile.release]` in
  Cargo.toml unchanged). Every install changes the vendor stamp, so only the bot crate reruns:
  4m37s without, ~1 min with (43-68 s measured). The first build after the change is a one-time
  cold rebuild (~9 min); a root config change still rebuilds from `common` (~5 min);
  `target/release/incremental` grows the target dir (`saengharness-clean` frees it).
- The release build is capped at `--jobs 4` ([`BUILD_JOBS`], `xtask/src/install.rs`): the default
  one-per-core ran rustc out of memory on a busy machine (2026-11-21, `memory allocation of
  2359312 bytes failed` compiling `harness` with `llama-server` at 22 GB). A rustc OOM prints
  `install: rustc ran out of memory; retrying the build with --jobs 2` and rebuilds at
  [`RETRY_JOBS`]; a second failure exits 2 with `build failed: rustc ran out of memory
  (<line>); close memory-hungry apps and rerun the install`.

## craft-build
- `cargo xtask craft-build [--dry-run] [--cache <dir>]` (`xtask/src/craft_build.rs`): builds
  `craft-anything-cli` (release) in `vendors/craft-anything-patched` and copies it to
  `<cache>\craft-patched\` (`--cache` default `%LOCALAPPDATA%\Saengharness\vendored-cache`).
- Skip: sha256 of the vendor files git sees (tracked + untracked, gitignored ones out; no git =
  every file but top-level `target\`) equals `SOURCE` beside a
  cached exe = no cargo run, even after `target\` was cleaned. A toolchain change alone does not
  rebuild: delete `<cache>\craft-patched\SOURCE`.
- Output: `craft-build ok: <ver> -> <exe> (<bytes>, <s>s)` | `craft-build ok: unchanged <ver>`
  (built, same exe) | `craft-build ok: source unchanged <ver> (source <sha8>), no build`; a
  `craft-build: debug:` line per decision and per cargo output line on failure. Cold build
  ~6-7 min. Exit 0; 2 on a missing vendor dir, build failure (first `error` line) or copy error.
- rust-anything has no xtask since 2026-12-04: `crates/bot/build.rs` downloads its pinned release zip
  ([rust-anything](rust-anything.md#vendoring)).
- First boot after an install: `bot::vendored::install` extracts every embedded bundle whose
  `VERSION` marker is stale to `<data>\vendor\` and writes the absolute commands with
  `common::config::write` (one backup); a bundle that fails only warns and the craft tools stay
  off. `saengharness vendor extract [--data-dir <dir>] [--force]` runs the same thing by hand.
- Output: `install: root config: created <file> from config.example.toml`, `install: root config:
  complete <file>` | `repaired <file> (renamed <n>: [harness] -> [anvil]; added <n>: <keys>)`
  (each part only when it has entries; `install::repair_line`), `install: building release (cold build ~10 min, no output until it ends)` (or `install: building release (incremental, usually about 1 min, no output until it ends)` when `target/release` exists; `install::build_line`), `install: rustc ran out of memory; retrying the build with --jobs 2`,
  `install: copied <exe>`,
  `install: backup <file>`, `install: seeded|kept <config> (autostart on|off)`,
  `install: set <key> = <value>`, `install: started <exe>; check: schtasks /query /tn Saengharness`,
  `install: warn: built exe lacks the current
  assets/Lara2.ico (copied in with an older mtime); rebuilding` (then touches `crates/bot/src/tray.rs`
  and builds again). Detail lines `install: debug: <text>`
  (install.ps1 logs them, console skips them): `plan: dir= exe= built= source= seed=
  replace= autostart= start= dry_run= edits=[..]` (token `(hidden)`), `embed: touched <build.rs> so the
  build embeds the root config` / `embed: root config unchanged since the last build; <build.rs> not touched`, `build ok in <n>s (<n> output lines)`, `embed: assets/Lara2.ico (<n> bytes) in exe = <bool>`, on build failure every cargo line as
  `cargo: <line>`, `stop: <status> stopped pids: <ids>` / `stop: <exe> absent, nothing to stop`,
  `copy: <bytes> bytes <built>`, `start: pid <pid> cwd <dir>`.
- Exit 0 installed; 2 one line: `xtask install: <seed> missing: pass --config <file> or --new`,
  `xtask install: build failed: <first error>`, `xtask install: could not stop <exe> (<status>); exit it from the tray`,
  `xtask install: copy <exe>: <error>`, `xtask install: config migrate failed: <first stderr line>`, `xtask install: start <exe>: <error>`,
  `--channel needs digits only, got ".."`, `--backend needs a backend key, got ".."`,
  `--new and --config exclude each other`, unknown option.
- Before the first install: the seeded config's `DISCORD_CHANNEL_ID` must not be a channel
  another bot serves (coexistence with another bot).
- Unverified: the real UAC prompt from a double-click; a real console session; real start + task
  creation; console hidden when the task starts it ([Open](architecture.md#open) 24).
- Bug (confirmed 2026-10-24): wizard hung after `[OK] started <exe>` (no `done`, no PATH add, no
  answers saved) for the bot's whole life. Cause: `start` spawned the bot with inherited stdio, so
  it held the write end of the `cargo run | ForEach-Object` pipe in `install.ps1`; `DETACHED_PROCESS`
  does not drop inherited handles. Fix: `Stdio::null()` x3 in `start` (`xtask/src/install.rs`).
  Lesson: a detached child of a piped process must get null stdio. Smoke runs `--no-start`, so it
  cannot catch this.
- Same bug, second cause (confirmed 2026-10-24, owner rerun still stuck after `started`): null stdio
  is not enough. Rust's spawn passes every inheritable handle, and xtask's own std handles are
  inherited from cargo, i.e. install.ps1's pipe, so the bot still held it. Fix: `detach` clears
  `HANDLE_FLAG_INHERIT` on our stdin/stdout/stderr (`SetHandleInformation`) before the spawn.
  Test `a_detached_child_does_not_hold_the_callers_output_pipe` (self-exec probe detaches a 30 s
  `ping`; before the fix `output pipe held 29s by the detached child`). Lesson: test a detach
  with a real pipe and a long-lived child.
- Same bug, third cause (confirmed 2026-10-24: two real `install.cmd` runs stuck after `started`;
  an owner window from 13:50 resumed only when the next install stopped its bot at 18:14). The
  second fix was incomplete: cargo's `Stdio::inherit` hands xtask the pipe twice (std handle +
  an inheritable duplicate), clearing the std handles left the duplicate, and the one-hop test
  never had one. Fix: `detach(cmd_line, dir, env)` calls `CreateProcessW` with
  `bInheritHandles = FALSE` (`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP |
  CREATE_UNICODE_ENVIRONMENT`; windows-sys features `Win32_Security`, `Win32_System_Threading`);
  the bot gets no std handles. Test now two hops (test -> middle `status()` -> probe), red before
  (`output pipe held 29s`), also asserts `sleeper pid`. Real run after: `xtask: exit 0 after 3s`,
  `OK done`, bot booted and reposted the dashboard. Lesson: a pipe test must copy the real
  process chain; any `std::process::Command` spawn can leak inherited duplicates.
- Installed bot died silently twice after an install (suspected, 2026-10-24): the bot was born in
  the wizard's job (`nested=true`); closing the wizard window may close a kill-on-close job. Fix:
  breakaway on start (above) + exit trace logs ([logging](logging.md#incident-2026-10-24-installed-bot-died-silently-twice)).
- Gotcha (confirmed 2026-10-24): cargo rebuilds on mtimes only. `assets/Lara2.ico` copied in from
  another repo kept its 2026-08-18 mtime, so `cargo build --release` stayed fresh and the installed
  exe kept the old icon. Install now checks the icon bytes in the built exe (`embeds_icon`).
- Gotcha (confirmed 2026-10-29): `cargo xtask install` run by an agent from inside the running
  bot fails `os error 32` (the bot exe in use) when launched from a non-elevated detached
  scheduled task. Works: a one-shot scheduled task with RunLevel Highest (detached from the bot's
  job), unregistered after (`exit 0`, bot restarted). Owner-authorized only.
- Gotcha (2026-11-02): owner's `install.cmd` failed `copy <dir>\saengharness.exe: ... (os error 32)`
  right after `stop: exit code: 0 stopped pids: 32512`; the old bot stayed down. Root cause
  suspected: the file stayed locked briefly after the process exited (bot idle, one pid; holder not
  captured, gone before anyone looked; 1 of 20 logged installs; Defender real-time scan off; 40
  kill + overwrite runs of a small exe did not reproduce). Fix: `replace_exe` retry. Still failing
  after 30 tries = a real holder: find it with Resource Monitor or `handle.exe`, rerun install.
- Tests: `cargo test -p xtask install`. Smoke: [smoke-install](#smoke-install).

## clean
```
saengharness-clean.cmd [-DryRun]   (repo root, CRLF; double-click or by absolute path)
```
- Deletes the repo build cache: allowlist `target\` only (~23 GB on 2026-10-24: `debug` 22G,
  `release` 1.4G). Never `.dev\`, `config.toml`, `.wt\`, `spikes\`, `.git\`, `.claude\`.
- Guard: `%~dp0` must hold `Cargo.toml` + `install.ps1`, else `[X] not the Saengharness repo
  root: <dir>`, exit 1.
- Not admin (`net session` fails) and not `-DryRun`: relaunches itself elevated (`Start-Process
  %ComSpec% -Verb RunAs -Wait`, arg `-Elevated`), waits, returns its exit code; the elevated
  window `pause`s; UAC declined = `[X] UAC declined`, exit 1.
- Output per path: `would remove: <p>` (`-DryRun`), `-> removing <p>` then `[OK] removed: <p>`,
  `[OK] already gone: <p>`, or `[X] still there: <p> (a running test bot or cargo holds a file)`.
  It never kills a process: stop the test bot / cargo, rerun.
- Exit: 0 every path gone (or dry run); 1 a path stayed, wrong folder, UAC declined.
- Checked 2026-10-24 on a temp fake root: locked file = `[X] still there` exit 1; unlocked =
  removed exit 0; rerun = already gone exit 0; real repo `-DryRun` = `would remove: ...\target`.
  Elevation relaunch not run (agent shell was admin).

## saengharness claude-account prepare
```
saengharness claude-account prepare <dir> [--source <dir>] [--dry-run]
```
- CLI twin of the 👤 panel ➕ add
  ([claude-accounts](claude-accounts.md)). Code: `bot::claude::account::prepare` +
  `login_command` (over `plan_setup` / `apply_setup`), glue `claude_account_prepare` in
  `src/main.rs`. Needs no config file.
- Source default `~/.claude`. Links `plugins/ skills/ agents/ commands/` (Windows junction via
  `mklink /J`, symlink elsewhere), copies `settings.json`; never credentials, `.claude.json`,
  `projects/`. Idempotent: existing entries skipped. `--dry-run` prints the plan only.
- Output: one `mkdir <dst>` / `link  <dst>  <- <src>` / `copy  <dst>  <- <src>` line per step (or
  `nothing to do (already set up)`), then the login line (`$env:CLAUDE_CONFIG_DIR = "<dir>"; claude
  # then type /login`). After login add the dir to `[claude] config_dirs`.
- Exit: 0 ok; 1 `error: source dir not found: <dir>` or a link/copy failure.
- Tests: `crates/bot/tests/claude_account.rs` `prepare_*`, `tests/root_cli.rs`
  `claude_account_prepare_runs_from_home_and_fails_on_a_missing_source`; smoke S9.42
  `tests/smoke_claude_account_prepare.rs`.

## saengharness diag log
```
saengharness [--config <file>] diag log [-n 20] [--level WARNING] [--grep <regex>] [--since <time>] [--file <path>]...
```
- Code: `crates/common/src/log/read.rs` (`parse`, `select`,
  `render`, `Filter`, `grep`, `LEVELS`); glue `diag_log` in `src/main.rs`.
- Default file: `<data dir>/logs/saengharness.log` ([config](config.md#config-file-and-data-dir-pathsrs));
  settings loaded read-only (no repair). Rotated `.1`–`.3` only via `--file`. Missing files are
  skipped; none left: `error: no log file found`, exit 1.
- Record = a head line `[YYYY-MM-DD HH:MM:SS,mmm] [LEVEL]` plus the head-less lines below it (a
  `trace` field). LF or CRLF; invalid UTF-8 replaced.
- `-n`: last n records per file, 0 = all. `--level`: TRACE, DEBUG, INFO, WARNING, ERROR, any case
  (clap rejects others). `--grep`: case-insensitive regex over every line of a record; a bad
  regex exits 1. `--since`: `HH:MM` (5 chars or fewer) = on the latest record's day, else
  compared as text against `YYYY-MM-DD HH:MM:SS`.
- Output per file: `== <path>: <n> record(s)`, then each record: head cut to 300 chars, `    … N
  lines` when more than 3 lines follow, the last 3 (trimmed, cut to 300). Exit 0.
- Example (e2e test): `== <tmp>\data\logs\saengharness.log: 1 record(s)` /
  `[2026-10-08 10:07:00,001] [ERROR] thread crashed` / `    boom`.
- Notes: labels are full paths; no `CRITICAL` (Rust has none); the
  default file is the configured data dir's, not `dist/` + repo root.
- Tests: `cargo test -p common --test all log_read::` (13: the logger's own output read back, CRLF + TRACE, plus the
  job/thread/feature helpers); `cargo test -p saengharness --test all diag_cli::` (5: every flag on a data
  dir's log; no file; job; feature; thread).

## saengharness diag job
```
saengharness [--config <file>] diag job <id> [--file <path>]...
```
- Code: `read::{rotated, id_regex, mentions, pick,
  span}` in `crates/common/src/log/read.rs`; glue `diag_job` in `src/main.rs`.
- Files: default = every rotated log on disk, oldest first (`read::rotated`: legacy `.3`..`.1`,
  then `saengharness.log.<YYYY-MM-DD>[.<n>]`, then `saengharness.log`; missing skipped); `--file` replaces them, in the order given.
- Record kept when any of its lines holds `<id>` as a word (not inside a longer id: `-`, `_`,
  letters and digits around it break the match). Job ids are 8 hex chars (`new_job_id`).
- Output: `== job <id>: <n> record(s)`, each record rendered like `diag log`, then
  `first <time>, last <time>, duration <XhYmZs|YmZs|Zs>`.
- Example (real, 2026-10-22): `first 2026-10-22 10:00:00, last 2026-10-22 10:01:05, duration 1m5s`.
- Exit: 0 found; 1 `error: no log lines for job <id>`.

## saengharness diag thread
```
saengharness [--config <file>] diag thread <channel> [-n 40]
```
- Everything known about one channel/thread id, read-only. Code: `read::{session_files,
  transcript_rows, pending_rows, claude_transcripts}`, `store::open_read_only`; glue
  `diag_thread` in `src/main.rs`.
- Sections, in order:
  - `== log: <n> record(s) mentioning <channel>`: last `-n` records (all rotated files, oldest
    first) holding the id as a word.
  - `== session dir <data>/sessions/<channel>: <n> entry(s)`: per file `name  size B  mtime
    "preview"` (120 chars, `\n` for newlines); over 64 KiB `(over 64 KiB, not read)`; non-UTF-8
    `(binary)`; dirs `name/  mtime`. Missing dir: the error after the colon.
  - `== db <data>/saengharness.db` (opened `SQLITE_OPEN_READ_ONLY`, no migration; missing:
    `(no db)`), then `== transcript: <n> row(s)` (last `-n`, oldest first: `#id time
    backend=… prompt(len=N): "…" result(len=N): "…"`) and `== pending_jobs: <n> row(s)`
    (`job=… backend=… pid=…|- started=… prompt(len=N): "…"`).
  - `== claude transcripts: <n> file(s)`: `<home>/.claude*/projects/*<channel>*/*.jsonl` as
    `path  size B  mtime`; content never read. Home = `USERPROFILE`, else `HOME`.
- Example (real, 2026-10-22): `  note.txt  6 B  2026-10-22 14:37:51  "hello\n"`.
- Output is buffered: printed only when something was found.
- Exit: 0; 1 `error: nothing found for channel <channel> (no log lines, session dir, db rows or
  claude transcripts)`.

## saengharness diag feature
```
saengharness [--config <file>] diag feature <prefix> [-n 40] [--level INFO]
```
- Records whose message starts with `<prefix>: ` ([convention](logging.md#agent-log-convention-owner-2026-10-22)),
  at `--level` or above (same values as `diag log`), last `-n` across all rotated files.
  Code: `read::has_feature`; glue `diag_feature` in `src/main.rs`.
- Output: `== feature <prefix>: <n> record(s)`, then the records.
- Example (real, 2026-10-22): `[2026-10-22 10:00:03,500] [WARNING] llm: retrying attempt=1 max=2
  wait_ms=2000 error=timeout`.
- Exit: 0; 1 `error: no log lines for feature <prefix>`.

## saengharness diag smoke
```
saengharness [--config <file>] diag smoke claude|agy|usage [--model M]... [--effort E]... [--dir PATH]... [--jobs 4] [--timeout S]
```
- Costs real requests. Code: `bot::diag_smoke` (pure:
  `combos`, `targets`, `claude_verdict`, `agy_verdict`, `transient`, `line`, `usage_summary`;
  spawn: `run_capture`), glue `diag_smoke` / `diag_smoke_usage` in `src/main.rs`.
- `claude`: `claude -p ping --model <key> --effort <e> --output-format json` (+ the warmup
  isolation flags, `usage::warmup_args`) per `profile::CLAUDE_MODEL_CHOICES` key x effort, from a
  temp dir; `--dir` repeatable = one pass per profile with `CLAUDE_CONFIG_DIR` (none = the CLI's
  default account; an inherited `CLAUDE_CONFIG_DIR` is always stripped). Timeout 120 s.
- `agy`: stream-json like the bot (`agy::build_args`, stdin `agy::stdin_line("ping")`) per
  `agy::profile::MODELS` id x effort; a model without a ladder runs once with no `--effort` (an
  `--effort` filter skips it). `No capacity`/`503` retried once (`(retried)` prefix). Timeout 180 s
  (`--print-timeout`) + 30 s wall.
- `usage`: one real `oauth/usage` fetch per account (`--dir`, else `Accounts::account_dirs`) on a
  throwaway db (the bot's `claude_usage_cache` is never read or written), then a within-TTL
  re-read of the first good token that must make 0 HTTP calls. `--model`/`--effort`/`--jobs` ignored.
- Output: one line per combo `OK  |FAIL <model> <effort|-> [<dir leaf>] <reply> [<model the
  CLI reported>]`, then `<ok>/<n> ok`. usage: `TTL=300s`, `✓ <email> (<plan>) weekly=N% 5h=N% <ms>ms`
  or `✗ <email|dir>: <error>` (`no OAuth token` = logged out: empty `accessToken`), the cache
  line, `HTTP calls: N`.
- Example (real, 2026-10-31): `OK   haiku            low     .claude-2 พร้อมแล้ว มีงานอะไรให้ทำ [claude-haiku-5-5]`;
  `OK   gemini-3.8-flash low     pong [gemini-3.8-flash]`.
- Exit: 0 all ok; 1 `error: <k> of <n> ping(s) failed` / `error: usage smoke failed` /
  `error: no model x effort combo matches the filters` / a CLI not found.
- Tests: `crates/bot/tests/diag_smoke.rs` (12, `run_capture` on fake `.cmd` CLIs; `tests/diag_cli.rs` `smoke_*` 3 run the exe on fake CLIs; red by mutation: ladderless model dropped, cache miss passed).
  Smoke S9.40 `tests/smoke_diag_smoke.rs`.

## saengharness diag procs
```
saengharness [--config <file>] diag procs [--full]
```
- Stray-process census. Read-only: kills nothing. Code:
  `bot::diag_procs` (pure: `parse_census`, `words`, `is_main`, `is_diag`, `markers`, `classify`,
  `shorten`, `render`; spawn: `census`), glue `diag_procs` in `src/main.rs`.
- Census: one Windows PowerShell `Get-CimInstance Win32_Process | ConvertTo-Json` (pid, ppid,
  name, command line; 60 s cap).
- Main = `saengharness.exe` with no subcommand (`--config <file>` allowed). Everything under a main
  (ParentProcessId walk) = `CHILD`. A process with no main above it is a `LEFTOVER` when it is a
  `saengharness.exe` (harness, mcp, tray-host) or its command line holds a marker: the data dir's
  `sessions` path, `CLAUDE_COMMAND` / `AGY_COMMAND` when set as a path (a bare `claude` would flag
  an unrelated CLI). Never listed: this run, its census child, any other `saengharness diag` run.
- `-p` / `--prompt` / `--single` payloads cut to 20 chars + `...` (`--full` keeps them).
- Output: `== Saengharness main process ==` (`RUNNING  PID=`), `== Running under the bot ==`
  (`CHILD    PID= PPID=` + command line), `== Leftover bot processes (no running bot above them)
  ==` (`LEFTOVER`), then `All clear.` or `Found <n> leftover Saengharness process(es).`
- Exit: 0 no leftover; 1 leftover found; 1 `error: process census failed (...)`.
- Gotcha: the ParentProcessId walk trusts the parent pid (no creation-time check; `ponytail:` in
  `classify`).
- Tests: `crates/bot/tests/diag_procs.rs` (10, one real census), `tests/diag_cli.rs`
  `procs_flags_a_marked_child_and_clears_when_it_ends`; smoke S9.41 `tests/smoke_diag_procs.rs`.

## smoke-memory
- `cargo test --test all smoke_memory:: -- --ignored --nocapture` (`tests/smoke_memory.rs`). Standing
  approval as a test we own; costs one claude haiku turn (~15 s).
- Needs: `claude` on PATH or env `CLAUDE_COMMAND`; the account = the CLI's default (or env
  `CLAUDE_CONFIG_DIR`). No bot, no config, no Discord.
- Does: temp repo with `big.py` (2 KB); fake memory API on `127.0.0.1:0` (401 unless the per-run
  bearer); writes `read_gate.json`, `--settings`, `--mcp-config` with the bot's builders
  (`read_gate::write_context`, `hooks::claude_settings_args`, `hooks::mcp_config_args_with`);
  runs `claude -p` with the bot's CLI env (`read_gate::hook_env` + `log::child_env` pair); temp
  repo is `git init` + `git add big.py`, then `codegraph::build_repo_map` (what `memory_inject`
  runs before a turn); prompt orders `mem_search`, `outline big.py`, `unfold big.py Parser.parse`,
  whole-file `Read`.
- Asserts: `.git/saengharness-codegraph.db` is a file and the repo map names `Parser`; token not in
  the MCP config file; every API hit authorized; mem-search and by-file both hit; mem_search
  result has `SMOKE-MARKER-7731`; outline lists `helper_0`; unfold returns `text.split()`; Read
  denied by the gate; temp `logs/saengharness.log` has `read-gate: denied` and `mcp: request`.
  Rows S4.1 + S4.3.
- Output: `--nocapture` prints hits, tool results, the subprocess log. Exit 0 pass; failing
  assert names the broken link (`bearer mismatch (401)...`, `MCP never called the API`,
  `Read was not denied by the gate`, `hook did not log to SAENGHARNESS_LOGS_DIR`).
- Real run 2026-10-22: pass in 13 s.

## smoke-memory-ui
- `cargo test --test all smoke_memory_ui:: -- --ignored --nocapture` (`tests/smoke_memory_ui.rs`). Row
  S4.2. No quota; real Discord.
- Needs: `.dev/config.toml` with `DISCORD_BOT_TOKEN` and
  `DISCORD_CHANNEL_ID` = the test channel; loaded with process env ignored. Refuses a channel equal
  to env `DISCORD_CHANNEL_ID` (the hosting bot's): `DISCORD_CHANNEL_ID in .dev is the hosting
  bot's channel; set the test channel`.
- Does: temp DB; `approval on`; stages a fact through `MemoryUi::after_turn` (marker); posts the
  `!memory pending` card via `Out` (`Twilight`); fetches it; `MemoryUi::click("saengharness:memory:ok:<id>")`
  (the router's path: a bot cannot press its own button); edits the card as the router does;
  fetches again; deletes the card.
- Asserts (after the delete): not ephemeral (flag 64); fact in the embed; ok/no buttons present;
  click without error; edited card drops the fact and its buttons; `list_text` has the fact.
- Unverified: a real client click.
- Real run 2026-10-22: pass.

## smoke-memory-feed
- `cargo test --test all smoke_memory_feed:: -- --ignored --nocapture` (`tests/smoke_memory_feed.rs`).
  Row S4.4. Costs one claude haiku turn (no observer since 2026-12-10).
- Needs: `claude` on PATH or env `CLAUDE_COMMAND`, logged in. Data dir = temp dir: never an installed bot's or `.dev\`.
- Does: temp repo with a buggy `calc.py`; `claude -p --output-format stream-json --verbose
  --model haiku --allowedTools=Read <prompt>`; stdout to `job_s1.stdout`;
  `TraceCapture::before_cleanup`; `Feed::after_turn` (no marker: one raw observation).
- Asserts: `traces/job_s1.jsonl` exists; >= 1 `tool_uses` row; 1 `experience` row `done`;
  observations >= 1.
- Output: `stream <bytes> bytes, <n> tool_use, tool_uses rows <n>, experience <n>, observations <n>, summaries <n>`.
- Gotcha: `--allowedTools` is variadic; `--allowedTools Read <prompt>` swallows the prompt
  (claude answers with no tool call: `0 tool_use, queued observe 0`). Use `--allowedTools=Read`.
- Real run 2026-10-22: pass, 1 tool_use, 1 observation.

## smoke-git-hooks
- `cargo test --test all smoke_git_hooks:: -- --ignored --nocapture` (`tests/smoke_git_hooks.rs`, row S8.16).
  No quota; needs git, cargo.
- Three of them are red on an unchanged `main` (seen 2026-12-04): they assert older behaviour, the code is right. Do not
  chase them as your own regression; causes in `TODO.md` PB.3-PB.5.
- Does: temp `git init`; `core.hooksPath` = this checkout's `.githooks`; temp
  `.cargo/config.toml` alias `xtask` = `run --quiet --manifest-path <checkout>/xtask/Cargo.toml --`;
  three real `git commit`s.
- Asserts: `src/lib.rs` without tests commits (`check-smoke ok: no test staged`); adding a
  `#[cfg(test)]` module alone is rejected with
  `src/lib.rs: test changed but no tests/smoke_*.rs staged`; `src/bin.rs` holding a NUL byte plus `#[cfg(test)]` is rejected (`src/bin.rs: test changed`);
  same as the second plus `tests/smoke_lib.rs` commits; a `Cargo.toml` with `[[test]] all` plus
  `tests/orphan.rs` missing from `tests/all.rs` is rejected with
  `tests/orphan.rs: not a mod of tests/all.rs`, then commits once `mod orphan;` is added
  (`check-tests ok: 1 packages, 2 modules`); `src/drop.rs` with an unlogged `let _ =` is rejected
  with `src/drop.rs:2: let-underscore drops an error without a log line` (`check-silent --list src/`
  prints `src/drop.rs:2: let-underscore`, `1 site(s) under src/`), then commits once the
  line carries `// silent-ok: smoke`; `src/key.rs` with `StrKey::new("SAENGHARNESS_NEW", "")` is
  rejected with `src/key.rs:1: config key SAENGHARNESS_NEW is not in config.example.toml`, then
  commits once the example lists `[saengharness] new` and the file reads `keys::SAENGHARNESS_NEW`
  (`check-config ok:`). The first commit stages a minimal `config.example.toml`. These commits run
  on branch `2026-10-26-120000`. `hooked_repo` writes `rustfmt.toml` `disable_all_formatting = true`
  so check-fmt passes the one-line fixtures.
- `pre_commit_rejects_an_unformatted_rs_file` (S11.116): deletes that `rustfmt.toml`; `src/lib.rs`
  `pub fn a(){ }` is rejected with `src/lib.rs: not rustfmt-clean` before check-tests-pass runs,
  then `pub fn a() {}` commits (`check-fmt ok: 1 staged .rs file(s)`).
- Second test `branch_rule_blocks_direct_main_work_and_bad_names` (bare `remote.git`): commit on
  `main` rejected (`direct commit on main`); a `--no-verify` seed (fixture only) pushed to main
  rejected (`main takes only merge commits`); branch `feature-x` commit and push rejected (name
  rule); the timestamp branch commits and pushes; `merge --no-ff` into main pushes
  (`check-push ok`); a new branch commit, now behind origin/main, is rejected on push
  (`<branch> is behind origin/main`), passes after `git rebase origin/main` +
  `push --force-with-lease`; a branch commit fast-forwarded into main is rejected on push.
- Third test `merge_task_merges_pushes_and_cleans_up`: three worktree branches committed and
  pushed through the hooks (`…120000` adds `b.txt`, `…120002` edits `config.example.toml`,
  `…120003` adds `d.txt`, its worktree then removed); main then moves on the remote (a
  `--no-verify` fixture commit editing `config.example.toml`). `cargo xtask merge feature-x` exits
  1 (`not a YYYY-MM-DD-HHMMSS work branch`); on a detached HEAD it exits 1 (`run it in the main
  checkout on main`); a tracked edit in the `…120000` worktree exits 1
  (`uncommitted changes`); `…120002` exits 1 (`rebase onto origin/main failed`), no rebase left in
  progress, branch head unchanged; `core.hooksPath` then moves to a temp `hooks/pre-push` that
  `touch`es `<checkout>/xtask/src/merge.rs` before running the real one (a merged branch editing
  xtask; without `target/hook` the push fails `failed to remove file ...\xtask.exe`); `…120000` exits 0 (`rebased onto origin/main`), remote main has
  1 merge commit holding the file, the moved main commit is an ancestor of `main^2`, remote branch,
  worktree dir and local branch gone; `…120003` (no worktree) exits 0 via a temp worktree. The xtask alias sits in the temp
  root's `.cargo/` (gotcha: cargo concatenates alias arrays of nested configs, so a second copy
  gives `xtask: unknown task "run"`).
- Output: `--nocapture` prints each commit's exit code and hook output.
- Real run 2026-10-22: pass in 5.3 s (37 s with the build); without `--text` it fails
  `wrong rejection reason` on the NUL case. Run 2026-10-24 with check-tests: pass in 16.9 s. Run 2026-10-25 with check-silent: pass in 17.8 s. Run 2026-10-25 with check-config: pass in 24.5 s. Run 2026-10-26 with check-branch/check-push: both pass (branch test 14.5 s); with merge: 3 pass in 37 s (merge test 6.1 s). Run 2026-10-26 with rebase-before-merge + behind-main push check: 3 pass in 46 s (red first: push of a behind branch passed; merge lacked `uncommitted changes`).

## smoke-gate-timing
- `cargo test --test all smoke_gate_timing:: -- --ignored --nocapture` (`tests/smoke_gate_timing.rs`,
  row S11.122). Needs cargo; no account.
- Does: real `cargo xtask gate --only check-runtime` (a `start` line with an ISO UTC `at=`, an `ok`
  line with `ms=`, the `gate ok: 1 check(s) in <n> ms` total), real
  `cargo xtask gate --only check-nope` (non-zero, lists every check), and reads
  `.githooks/pre-commit` to pin that the hook runs `cargo xtask gate` exactly once (never the old
  chained `cargo xtask check-*` form).
- Unverified: the full ten-check run (timed by hand in [gate](#gate)).
- Real run 2026-11-04: 3 tests pass in 5.03 s.

## smoke-config-set
- `cargo test --test all smoke_config_set:: -- --ignored --nocapture` (`tests/smoke_config_set.rs`,
  row S8.24). No quota; needs cargo.
- Does: real `cargo xtask config-set` on a temp copy of `config.example.toml` (dry run, real run,
  ambiguous key refused); asserts only the one line changed and no value printed.

## smoke-disk-guard
- `cargo test --test all smoke_disk_guard:: -- --ignored --nocapture` (`tests/smoke_disk_guard.rs`,
  row S8.15). No quota; needs cargo.
- Does: real `cargo xtask disk --floor 0` (exit 0, `GB free (floor 0 GB)`), then
  `--floor 1000000 --dry-run` (exit 2, `would prune` + the reason line, `target/debug/deps` file
  count unchanged).
- Real run 2026-10-24: pass in 0.64 s.

## smoke-install
- `cargo test --test all smoke_install:: -- --ignored --nocapture` (`tests/smoke_install.rs`).
  Gotcha: an install whose root config changed touches `crates/common/build.rs` (xtask depends on `common`), so parallel
  tests relink `target/debug/xtask.exe` while another runs it: `Access is denied. (os error 5)`;
  the tests hold a mutex. The first install after a root config change is a full release rebuild
  (~10 min); later ones skip the touch.
  Rows: `smoke_install::` in [smoke-checks](smoke-checks.md). Needs cargo + MSVC.
- Run one test by its full name: `cargo test -p saengharness --test all smoke_install::<name> -- --ignored --nocapture`.
  The prefix `install_ps1_` also matches a real release build: 25 min in a cold worktree (2026-12-04);
  `install_ps1_ignores_a_saved_config_file_that_is_gone` alone takes about 20 s once compiled.
- Does: real `cargo xtask install --dir <temp>\Saengharness Home --config <temp seed> --channel 42 --no-start`
  (exit 0, `install: seeded`, `install: root config: `, debug `embed: touched ` or `embed: root config unchanged`, exe size = `target/release/saengharness.exe`, config = seed with the
  top-level channel + `autostart = "true"`, CRLF kept); owner edit, rerun: `install: kept`, debug
  `embed: root config unchanged since the last build`, edit
  kept + autostart added. Real `install.ps1 -NonInteractive -NoStart` with a seed + a leftover
  `<dir>\config.local.toml`: no output names it, the file is left as it is, its
  `[memory] port = 9` never reaches `config.toml`, `[OK] root config: `, `-Channel 77` written, `-NoAutostart`;
  rerun keeps; `-ReplaceConfig` backs up and reseeds. Wizard: dot-sources `install.ps1`, swaps
  `Read-Host` for scripted answers (bad choice, bad channel, hidden token), `-DryRun`, plus the
  helpers; saved answers: real run writes `-StateFile`, a rerun with no `-Dir` reuses folder +
  autostart off; wizard `1` fills every step (only go/cancel asks), `2` asks all again,
  `<timeout>` on saved = saved with no question, `<timeout>` with none = defaults
  (`LOCALAPPDATA` = temp, folder `<temp>\Saengharness`, repo config, autostart on). The
  `install.ps1` legs run under `powershell.exe` 5.1 and `pwsh` 7 (skipped with `pwsh not
  found` when absent). Never starts the bot, never creates the task, never elevates. Debug log:
  real leg asserts `INFO step 1/8`, `install: debug: plan:`, `build ok in`, `OK done`, `INFO exit 0
  after`; wizard leg asserts typed answers, `WARN type a number 1-3`, `xtask: install --dir`, token
  `(given, hidden)` and `tok-secret` absent (pass 3/3 2026-10-24, 5.1 + 7).
- Real run 2026-10-24: pass 3/3 (first run caught `stop` exiting 1 with no bot running; fixed).
  Saved answers + pwsh: pass 3/3 on 5.1.22621 + 7.6.4. `install.cmd -DryRun -NonInteractive`
  by hand: `PowerShell 7.6.4`; with PATH lacking pwsh: `PowerShell 5.1.22621`.

## Gotchas
- `cargo fmt -p bot` reformats unrelated files (2026-10-26, confirmed). Symptom: commit rejected by
  `check-silent` on `crates/bot/src/kanban_api.rs:243` though only 6 other paths were staged.
  Cause: `origin/main` is not fmt-clean; fmt rewrote 11 untouched files and `check-silent` scans the
  working tree. Fix: `git restore` the fmt-only files, recommit. Lesson: format only your own files
  (`rustfmt --edition 2024 <paths>`) or restore the rest before committing. Resolved 2026-10-27:
  `cargo fmt --all` over 19 drifted files; the `kanban_api.rs` trailing `// silent-ok` moved to the
  line above `.unwrap_or_default()` so `check-silent` still sees it; `cargo fmt --all -- --check`
  is clean on main from there.
- Bare script name runs the wrong script (2026-10-24, confirmed). Symptom: `cmd /c install.cmd
  --dry-run` from the repo root ran nvm's `%APPDATA%\nvm\install.cmd` elevated; with empty input
  it ran `setx /M PATH`, truncating the machine Path to 1024 chars, set machine `NVM_HOME=""`,
  wrote `C:\PATH.txt` / `C:\settings.txt`. Root cause: the agent shell sets
  `NoDefaultCurrentDirectoryInExePath=1`, so cmd searches PATH, not the cwd. Fix: machine Path
  rebuilt from the inherited process PATH (truncated value saved to
  `%USERPROFILE%\machine-path-truncated-2026-10-24.txt`), empty machine `NVM_HOME` removed, the two
  files deleted; the installer renamed `saengharness-install.cmd`. Lesson: run every script by
  absolute path (`& 'C:\...\saengharness-install.cmd'`); give repo scripts unique names; stdin from
  `$null` (the wrapper `pause`s).
  Update 2026-10-24: owner chose `install.cmd` + `install.ps1` (Hermes-style wizard), so the
  repo name collides with nvm's again; the guard is the absolute path
  (`& 'C:\...\Saengharness\install.ps1' -DryRun -NonInteractive`). `Read-Host` reads the
  console, not stdin: drive the wizard by dot-sourcing (see [smoke-install](#smoke-install)).
  Recurred 2026-10-24 19:51 (agent ran `cmd /c install.cmd` again): same machine Path cut,
  machine `NVM_HOME=""`, `C:\PATH.txt` rewritten. Backup + rebuilt value in
  `%TEMP%\path-restore\`. Then `& "C:\1\_Rust\Saengharness\install.cmd"` ran the real
  installer (`OK done`). Lesson stands: never a bare `install.cmd`, even from the repo root.
  Restored (owner gate A): elevated `Registry.LocalMachine` `SetValue('Path', v, ExpandString)`
  on `System\CurrentControlSet\Control\Session Manager\Environment` (1481 chars), deleted empty
  `NVM_HOME`, `SendMessageTimeout(HWND_BROADCAST, WM_SETTINGCHANGE, "Environment")`, deleted
  `C:\PATH.txt` / `C:\settings.txt`. Rebuild source = the pre-run process PATH nvm dumps to
  `C:\PATH.txt` (registry head + entries after the 1024-char cut). Check: fresh
  `Get-Command pwsh,gh,docker` with `$env:Path` from `GetEnvironmentVariable('Path','Machine')`.
