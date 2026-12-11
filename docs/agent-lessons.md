# agent lessons (cross-cutting do / don't)

Short rules learned the hard way (session 2026-10-31 .. 2026-11-01, M9.4-M9.11). One line each,
linking the page that holds the detail. Feature-specific findings stay on their feature page;
this page is only for what bites every task. Append; correct a fact only with "(corrected <date>)".

## Shell + env (host = a harness turn on Windows)
- Host shell leaks `SAENGHARNESS_*`/`HARNESS_*` (`ANVIL_*` = settings since 2026-11-05; + sometimes `CLAUDE_CONFIG_DIR`): prefix EVERY cargo
  test / `git commit` with `ENVU` ([git-hooks-env](git-hooks-env.md)); without it ~100 bot tests
  fail and the pre-commit gate reads a false `pass rate 96%`. Since 2026-11-24 the harness's
  `run_terminal_command` scrubs those names itself (`terminal::scrub_env`, feedback theme 6;
  [harness](harness.md#tools)), so a shell child of a harness turn is clean without `ENVU`; the
  prefix still matters for the Claude CLI backend's Bash tool and for anything run outside the
  harness tool (a hook, a scheduled task).
- cargo by full path: `"$USERPROFILE/.cargo/bin/cargo.exe"` (AGENTS.md toolchain).
- Background bash jobs die when the turn ends: long runs (pre-commit gate ~10 min, release build
  ~7 min) as BACKGROUND + poll in the SAME turn; never hand them to a background sub-agent.
- Shared `target/` and two agents' gates (2026-11-21, confirmed): every worktree under
  `C:/1/_Rust/saengharness-wt/` builds into the main checkout's `target/` (the machine file
  `C:/1/_Rust/saengharness-wt/.cargo/config.toml`, `build.target-dir = "../Saengharness/target"`),
  so two pre-commit gates cannot run at once: the second dies at startup with
  `error: failed to remove file ...\target\debug\xtask.exe ... Access is denied. (os error 5)`
  while the first one's `xtask.exe` is live. Nothing is broken — retry the same `git commit` (the
  index stays staged) until a gap; one gate holds the exe ~6 min, and a 6-10 min gate outlives a
  single tool call (600 s cap), so run the commit as a BACKGROUND task and poll `task_output`.
  Do not "fix" it by pointing `CARGO_TARGET_DIR` elsewhere: that rebuilds every dependency.
- `/tmp` from Python is not bash's `/tmp`: write scratch files inside the worktree or
  `C:/1/_Rust/saengharness-wt/`, delete them after.
- A long Python snippet in a bash heredoc can be cut by the shell wrapper (`SyntaxError:
  unterminated string literal` on the last line, 2026-11-20), and backticks inside a
  double-quoted `python -c` are expanded by bash: write the snippet or the text to a file under
  `spikes/` with write_file, then run a two-line Python that reads and appends it. Hit again
  2026-11-26 (O.M6, three cuts near 100-200 lines, nothing applied): a Rust `"\r\n"` written
  through a Python `b'''...'''` or `'''...'''` literal lands as real CR/LF bytes (`bare CR not
  allowed in string`); edit Rust source with str_replace, not a script.
- `rev` is not installed; use `tail -c` / Python.
- `python3` is the Windows Store alias stub: it prints `Python was not found` and exits 49
  (2026-12-03, feedback #10). Use `python` (Python 3.12) or `py`.
- `sed -i` / `cat >>` on source (2026-12-03, feedback #6 #11): a shell append writes LF into a
  CRLF working copy, and a blanket `sed` over a repeated pattern changed an unrelated struct
  literal. Edit source with the edit tools only (exact match, keeps the file's endings).
- Tool calls of one model step run one at a time, in order (`harness::run` loops over
  `step.calls`; only `run_in_background` tasks overlap). A "race fix" between two calls of one
  step fixes nothing (2026-12-03, feedback #2).
- bsk daemon cannot auto-start under the agent shell (`Access is denied (os error 5)`, job
  breakaway): run `bsk daemon start --foreground` as a BACKGROUND job, stop it when done
  ([browser](browser.md)).

- Disk guard vs a full C: (2026-11-04, confirmed): C: had 12 GB free of 223 GB, so every xtask
  test that builds in a temp dir failed under the gate with `only 11 GB free on the target drive
  after pruning, floor 20 GB` (`xtask/src/disk.rs`, `FLOOR_GB` 20) — `smoke::tests::…` and
  `test_task::tests::…` 3 of 191, while F: had 680 GB. Not the code and not the change: rerun
  `git commit` / `cargo test` with the temp dir on another drive
  (`TMP='F:\1\_tmp' TEMP='F:\1\_tmp'`), then all 191 pass. Under coverage the same failures read
  `xtask/src/gate.rs is not in the coverage report; gate fails closed` — the missing test, not the
  coverage.

## Line endings (most files CRLF, some LF)
- Never convert a file's endings. Check first: `git ls-files --eol <path>` (`w/crlf`, `w/lf`,
  `w/mixed`) or Python byte counts. Not `grep -c $'\r$'`: Git Bash's grep counted all 93 lines of
  an LF file as CR-ended (2026-11-05), so 9 files rustfmt left LF passed as CRLF; git's
  `LF will be replaced by CRLF` warning was the real tell.
- rustfmt / `cargo fmt` writing LF over a `w/crlf` copy needs no repair when the index copy is
  `i/lf` with `attr/text=auto` (4557 of 4575 tracked files, 2026-11-30): do not convert it back.
  Measured 2026-11-30 (throwaway repo under `$TEMP`, git 2.52.0.windows.1, `core.autocrlf=false`,
  `* text=auto`): a `w/crlf` copy rewritten LF and a `w/lf` copy rewritten CRLF both `git add` to an
  LF blob (0 CR in `git cat-file -p HEAD:<f>`); an EOL-only flip shows ` M` in `git status` with
  an empty `git diff --stat` and is clean after `git add`. rustfmt 1.11's default
  (`newline_style=Auto`) wrote 0 CR into a `w/crlf` copy; `Native` kept CRLF. Endings matter only
  for `i/crlf` / `-text` files (`tests/fixtures/**`, one `i/crlf` fixture): read the `i/` and
  `attr/` columns of `git ls-files --eol <path>` first.
- A lone `\r` (not followed by `\n`) makes `text=auto` treat the whole file as binary
  (`i/-text`): every CR is then stored as-is. Probe 2026-11-30: `a\r\nb\r\nx\ry\r\n` added as
  `i/-text` with 4 CR in the blob; `\r\r\n` does the same.
- The Edit tool keeps endings. Python `open(..., newline='')` + `str.replace` on a line that ends
  `\r\n` must not leave a lone `\r` (2026-11-01: a one-line replace produced CR-only lines and a
  342-line diff; fix = `git checkout -- <file>`, redo with Edit).
- An EOL-only working-copy change blocks `cargo xtask merge` (`uncommitted changes in <wt>`):
  `git diff --ignore-cr-at-eol --stat` empty -> `git checkout -- <files>`, rerun.
- Verify every edit: `git diff --stat` must equal `git diff --ignore-cr-at-eol --stat`.
- A working copy git checked out LF (`i/lf w/lf`, e.g. `docs/spikes.md`) written back CRLF is
  committed CRLF despite `text=auto` (2026-11-17: an append via Python `\r\n` became a 1944-line
  diff; fixed by a follow-up commit). Match the `w/` ending, never assume CRLF. A Windows path in a
  Python heredoc needs a raw string: `'C:\1\_Rust\relax'` stored `\x01` and `\r`.
  Cause corrected 2026-11-30: not the CRLF write. Blob `865f14eb:docs/spikes.md` held 978 CRLF
  and 1 lone CR (the `\r` from that path), and the lone CR turned `text=auto` off for the file. A
  `w/lf` file rewritten CRLF with no lone CR still commits LF (probe above).
- Git Bash `sed -i` rewrites a CRLF file as LF (2026-11-25: a one-row edit of
  `docs/smoke-checks.md`; `file` showed no `CRLF line terminators`). Use the Edit tool; after any
  `sed -i` re-run the `--stat` check above.
- A file `include_str!` embeds and a test compares byte for byte (`docs/openapi.yaml` served as
  `/openapi.yaml`): write it in the checkout's ending (CRLF here) so the byte count in a smoke row
  matches what a fresh clone builds.

## Commits + hooks
- A behavior change in `dispatch` can make a test that awaits a reply or a thread HANG instead of
  failing (2026-11-11, gate C: `commands::peak_ok_lets_a_harness_message_open_its_thread` and
  `a_good_pre_open_ping_opens_the_thread` waited for a card that can no longer come, and
  `check-tests-pass` has no timeout, so `git commit` sat 70 min). Find it by running the built
  binary directly: `./target/debug/deps/all-<hash>.exe commands:: --test-threads=1` under
  `timeout 420` — the last printed name is the hanging test. Then `taskkill` the orphaned
  `target/llvm-cov-target/debug/deps/all-*.exe` (it keeps its own lock) before the next commit.
- `check-silent` flags `value.unwrap_or_default()` on a JSON field even when a missing value is not
  an error (2026-11-11: `gate.rs` reading an `ask_user` option's optional `description` — the gate
  rejected the commit with `drops an error without a log line`). Put `// silent-ok: <reason>` on
  that exact line; a reason elsewhere in the function does not count.
- Every worktree shares the main checkout's `target/` (`saengharness-wt\.cargo\config.toml`, a
  machine file, not in any repo): `cargo xtask <task>` from a worktree relinks the shared
  `xtask.exe`, so while another agent's xtask/llvm-cov is running it dies with
  `Access is denied. (os error 5)` (2026-11-03). Same for the pre-commit gate itself. Commit in a
  window when no other agent's `xtask.exe`/`cargo-llvm-cov` process is alive (`tasklist | findstr
  /i xtask`), and never mid-run: the other agent's exe is the lock. `git rebase` before a
  force-with-lease push also refuses on unstaged leftovers — commit the doc fixes first.
- `check-runtime` rejects any string literal that is exactly a launcher name, data or not
  (2026-11-25, `common::policy` file-extension table: `forbidden runtime literal "py"`). The
  allowlist is in `xtask/src/check_runtime.rs`; outside xtask scope keep such a list as one
  space-separated string (`SOURCE_EXT` in `policy/class.rs`) instead.
- `check-silent` reads a `let _ = <param>;` line inside a trait's default method as a dropped
  error (2026-11-19, `LoopDeps::run_sub`'s unused `label`): name the parameter `_label` in the
  signature instead of discarding it in the body.
- Read the FULL hook output before acting; `tail -4` once hid which package failed. Grep for
  `check-tests-pass` lines instead of tailing.
- `check-silent`: the `// silent-ok:` comment must sit on the dropping line or the line above;
  rustfmt may move a trailing comment to its own line, so prefer a named binding (`Err(e)` used
  in the message) over a comment that fmt relocates ([check-silent](dev-scripts.md#check-silent)).
- Coverage gate: a generic `impl FnMut`/`impl Trait` test seam is monomorphized per caller and
  sinks file coverage; take `&mut dyn FnMut` / `Vec<..>`. Two identical `.map_err(|e| ..)`
  closures count as two functions: merge error paths into one `match`
  ([check-tests-pass](dev-scripts.md#check-tests-pass)).
- Build scripts are never in the llvm-cov report (2026-11-01: a logic-heavy `crates/bot/build.rs`
  failed closed); keep the logic in a tested lib module, `build.rs` = `#[path]` shim calling it
  ([check-tests-pass](dev-scripts.md#check-tests-pass)). `rustfmt` rewrote CRLF files as LF:
  recheck endings after it.
- `cargo fmt -p`/`--all` touches other people's files: format only your paths
  (`rustfmt --edition 2024 <paths>`) unless the task is the fmt pass itself.
- `cargo clippy` stops at the first failing crate: add `--keep-going` to list all.
- `check-fmt` rejects a staged `.rs` rustfmt would change: `cargo fmt` (or `rustfmt --edition
  2024 <paths>`), re-stage. `rustfmt --check` on stdin exits 0 even with a diff (rustfmt 1.10,
  2026-11-02): compare its output instead ([check-fmt](dev-scripts.md#check-fmt)). A Rust
  string written through a bash heredoc / `python -c` can turn `\n` into a real newline: check
  the file with Read after.
- `xtask/src/main.rs` is gated like any file: keep logic in `dispatch` / `task_for` (tested), not
  in `main`.
- A smoke is optional since owner 2026-11-27 (AGENTS.md); manual `check-smoke` counts only a STAGED
  `tests/smoke_*.rs`.
- Staging `crates/bot` and `crates/common` `.rs` together runs both packages under llvm-cov, and
  `common`'s `process_pty::close_ends_the_shell_its_children_and_the_console_host` can panic
  `close hung`, then `... is not in the coverage report; gate fails closed` (2026-11-04, 4
  attempts; cause suspected: load). The same files passed as two commits, one per package: split
  a cross-package change by package. Seen again 2026-11-06 with
  `process::console::win::live_tests::a_pass_hides_a_descendant_console_and_only_logs_a_foreign_one`
  (`no matching visible console window`; passes alone in 0.18 s): the split fixed it again.
- One hunk of a mixed file: `git diff -U0 <file> > p` and keep only that hunk, then
  `git apply --cached --unidiff-zero p`.
- `check-tests-pass` runs only packages with a staged source `.rs`; edits under a `tests/` dir
  never trigger a run (2026-11-05: a rename left an old expected string in root
  `tests/diag_cli.rs`; the gate ran `bot` + `common` only). After a cross-crate rename, run
  `cargo test -p saengharness` (non-ignored) yourself.
  Seen again 2026-11-15 (`memory_inject::Turn.job` -> `jobs`): the gate runs `bot` + `memory`
  only, while root `tests/smoke_memory.rs` builds that struct (`#[ignore]` tests still compile):
  `error[E0560]: struct ... has no field named job`, found only when a smoke was built. Cheapest
  catch before the commit: `cargo check --workspace --all-targets`.
- Stale coverage binaries: the gate put 5 `common` config files at ~50% (legacy.rs 90/142 lines
  = 52 old + 90 new) while a fresh `cargo llvm-cov -p common` gave 90-100% (2026-11-05). An
  instrumented exe left in `target/llvm-cov-target` by my own earlier llvm-cov baseline (likely
  `xtask.exe`, which links `common`) still held the old source and was merged into the report.
  After your own llvm-cov run and a source change, `cargo llvm-cov clean --workspace` before
  committing; the gate then passed with no code change. Seen again 2026-11-14:
  `browser_status.rs` 47.2% in the gate vs 83.5% fresh, after the earlier commit's gate run left
  its instrumented exes; a plain retry passed.
- `check-tests-pass: common: crates/common/src/llm.rs is not in the coverage report; gate fails
  closed` (2026-11-17, confirmed): `llm.rs` holds only `mod` + `pub use` lines, so llvm-cov has no
  row for it; staging any edit to it (a new re-export) fails the gate, not a missing test. Fix: put
  the new item where callers reach it without a re-export (an associated const on an exported
  type, `GuardLimits::BOT_IDLE_RETRY_ENV`). The next try then read `llm/client.rs` 55% while a
  fresh `cargo llvm-cov -p common --summary-only` read 93.4%: stale instrumented exes from my own
  test runs (see above); `cargo llvm-cov clean --workspace`, then the same commit passed.
- A `bot` + 3-package commit runs the gate ~11 min (2026-11-05: `gate ok: 11 check(s) in 666871 ms`);
  a foreground `git commit` hit the agent tool's 600 s cap and was killed mid `check-tests-pass`.
  The next try then failed `crates/bot/src/profiles.rs is not in the coverage report; gate fails
  closed` (confirmed: leftovers of the killed llvm-cov run). Fix: `cargo llvm-cov clean --workspace`,
  then run the commit as a BACKGROUND task with output to a log and wait on it.
- `check-tests-pass: bot: cargo llvm-cov failed: Compiling thiserror v1.0.69` (2026-11-15) names
  no error: `run_package` quotes the first output line containing `error`, and a crate name
  matched (confirmed in `xtask/src/check_tests_pass.rs`). The real failure is unknown: the gate
  keeps only that line. The same commit, after `cargo llvm-cov clean --workspace` and nothing
  else, passed (`bot pass 3398/3398`, 305 s). Seen again: rerun
  `cargo llvm-cov -p <pkg> --json --output-path <tmp>` by hand to read the full stderr.
  2026-11-16 (confirmed): the same line hid a real `error[E0425]` in an *unstaged* new module of
  the working tree. The gate compiles the whole package, staged or not, so a commit of finished
  files fails while an unrelated WIP file in the tree does not compile. `cargo check -p <pkg>
  --tests` shows the real error in seconds; keep the tree compiling before every commit, or
  write the next item's module only after the commit's gate has passed.
  Fixed 2026-11-17: `cargo_failure` quotes the first line starting `error[`/`error:` plus
  cargo's exit status, else says "no error line" and the last output line.
- `cargo llvm-cov report` after a `--no-report` run of a few tests reads the *whole* profdata
  left in `target/llvm-cov-target` (2026-11-16: `worktree.rs` 43.9% regions in the report vs
  95.9% after `cargo llvm-cov clean --workspace` + the same run). Clean first when a coverage
  number looks wrong; the gate's own figure (`functions coverage 76.9% (10/13)`) was right and
  named the uncovered git-failure arms, which a simpler `Command::output()` removed.
- A changed default in `config.example.toml` (2026-11-16: `[memory] read_gate` true -> false)
  breaks the one test that asserts the old default through a rig with no env
  (`harness_rollover::the_read_gate_context_reaches_the_harness_env_only_with_a_repo_and_the_setting_on`),
  seen only in the gate (`pass rate 100.0% (3408/3409)` then every staged file `not in the
  coverage report`). Grep the key's env name in `crates/*/tests` before flipping a default and
  set the setting explicitly in that test.
- 2026-11-15 correction: two `0x01` bytes on the `TMP=F:\1\_tmp3` line below (a tool's `\1`)
  made this page `data` to `file`; rewritten as `\1`.

- Renaming a value that is also a prefix of other names (`gemini` key vs `gemini-3.8-flash`
  model ids, `~/.gemini`, `gemini-subagent`; 2026-11-05 agy rename): a token-exact script
  (`"gemini"`, `` `gemini` ``) still hit a fake's `m.starts_with("gemini")` model check and an
  error text built from the key, and failed 4 tests the first run; a backfill test that sliced
  `MIGRATIONS.steps[..len - 1]` broke once a newer step landed after it. Fix: review every hit
  of the mechanical pass by hand before running tests; find a migration step by its SQL
  (`steps.iter().position(|s| s.contains(..))`), never by its index from the end.
- Gate rejections the targeted test run does not show (2026-11-09, wakeup confirm card): a
  tracing field named `message` fails `log_fields::no_tracing_event_has_a_message_field` (use
  `message_id`), only seen once `check-tests-pass` runs the whole bot suite ~6 min later. Run
  `cargo test -p bot --test all -- log_fields` before the commit. Adding example sections has the same blind spot (2026-11-10:
  `[provider_claude_api]` changed the pair lists pinned in
  `profiles::repair_adds_the_default_pairs_...`, red only under the gate's full bot run).
- `common`'s Windows console live tests fail while Windows Terminal is the default terminal
  (2026-11-11, confirmed): `HKCU\Console\%%Startup` `DelegationConsole`/`DelegationTerminal` =
  `{2EACA947-...}`/`{E12CFF52-...}` makes `AllocConsole`/`CREATE_NEW_CONSOLE` open a ConPTY, so
  `GetConsoleWindow` is a hidden window and
  `process::console::win::live_tests::ensure_hidden_console_*` read `visible=false` (3 of 185 fail,
  `common is not in the coverage report; gate fails closed`). `start`/`wt`/`Start-Process` do not
  help — the delegation is the cause. Measured fix: point both values at conhost
  `{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}` for the commit, restore right after (finally): 7/7 in
  0.97 s. Only a staged `crates/common` source triggers it; the same tests pass on main's CI-less
  runs under conhost.

## Branches + merge
- A sub-agent's worktree branch must be a bare `YYYY-MM-DD-HHMMSS` too: `check-branch` (pre-commit)
  rejects a suffix (`2026-11-24-010117-m1` → `branch name must be YYYY-MM-DD-HHMMSS`), so the child
  renames with `git branch -m` and pushes under the new name while the worktree dir keeps the old
  one; the parent then merges `origin/<new name>` (2026-11-24, ROADMAP4 M1 + M2, confirmed). Give
  each child its own timestamp from the start (`date +%Y-%m-%d-%H%M%S`, one second apart).
- A toolchain bump cannot ride `cargo xtask merge` from the old pin: the outer `cargo` exports
  `RUSTUP_TOOLCHAIN=<old>` to xtask, `git push` hands it to the pre-push hook, and that hook's
  `cargo xtask check-push` then dies `error: rustc 1.99.1 is not supported by the following
  packages` (2026-11-20, bump 1.99.1 -> 1.100.0). `RUSTUP_TOOLCHAIN` beats `rust-toolchain.toml`
  (`RUSTUP_TOOLCHAIN=1.99.1 cargo -V` prints 1.99.1 in a 1.100.0 tree). The merge commit stays on
  main unpushed: `git push origin main` from a plain shell passes, then delete the remote branch,
  the worktree and the local branch by hand (what `merge` would have done after the push).
- A new smoke id is global: another branch can take the same `S<m>.<k>` and be merged first
  (2026-11-19: `S11.196` claimed by both the agy-efforts branch and the lead-extra-repo one, so
  the rebase conflicted on `docs/smoke-checks.md`). Grep `origin/main` and the other open branches
  for the id right before committing; when it collides, renumber the later row and patch every
  reference (`docs/<feature>.md`, `TODO.md`).
- Two sessions merging at once race on `main` (2026-11-24, confirmed): `cargo xtask merge
  2026-11-24-160240` pulled `341b357`, merged `bab0f0c`, and its push failed `git push -q origin
  main failed: To https://github.com/sunveloper/Saengharness; merge commit bab0f0c stays
  unpushed on main` because another session pushed `4f46929` 2 s later; local main ahead 2 /
  behind 2, and every later merge then fails at `git pull -q --ff-only`. Fix (owner gate A):
  `git reset --keep <main@{1}>` (the pull's tip, before the local merge; `git reflog main`
  shows it), then rerun `cargo xtask merge <branch>`: it pulls, rebases, merges, pushes and
  cleans up (`c4c195c`). Not `git pull --no-rebase` on main: an extra `Merge branch 'main'`
  commit. Resetting the owner's main needs the owner's go-ahead.
  Root cause (owner, confirmed): the agent ran `check-tests-pass` (~13 min, log 17:35:01) AFTER
  the merge order and merged at 17:35:25; that window let the other merge in. Run
  `check-tests-pass` at the end of the task, before reporting it; on a merge order run
  `cargo xtask merge <branch>` first, nothing before it.
- Never merge without the owner's order in that turn (2026-10-31 slip: `21b3382` merged
  unordered). Merge oldest first; `cargo xtask merge` rebases the newer ones.
- A branch cut on top of another pending branch carries its commits; say so in the report.
  Seen 2026-11-12 (confirmed): `2026-11-11-191454`, cut off `2026-11-11-172338`, was merged by
  name (`9d133e7`), so `git branch --merged main` listed the base too, but its `origin/` head,
  worktree and local branch stayed until cleaned by hand. Not a failed delete: `main`'s reflog
  has no `merge 2026-11-11-172338`, no merge commit has `316048b` as a parent, a failed
  `git push origin --delete` stops the task (`util::git_env` exit check) and S8.20 asserts
  `ls-remote --heads` empty. Corrected 2026-11-12 (owner): `cargo xtask merge` now cleans up
  the bases itself ([merge](dev-scripts.md#merge), `stacked_bases`), so the hand steps apply
  only to a merge made before that. Check after any merge:
  `git branch --merged main --list '20??-??-??-??????'` and
  `git ls-remote --heads origin 'refs/heads/20*'` must print nothing.
- After merging branches that touched the same file, build + run that file's tests on main.
- After a rebase on a moved main, check smoke ids: a branch's new `S<m>.<k>` row can collide with
  one main added (2026-11-04: two `S11.122`). `grep -oE "^- \[.\] S[0-9]+\.[0-9]+"
  docs/smoke-checks.md | grep -oE "S[0-9.]+$" | sort | uniq -d` must print nothing but known
  duplicates; renumber yours in every doc citing it. Rebase hot spots: `tests/all.rs` (mod list),
  `docs/smoke-checks.md`, `docs/cc-api.md`, `TODO.md`: keep both sides.
- `git push` / `fetch` from the agent shell can fail: GCM `Unable to persist credentials with the
  'wincredman' credential store`, then `could not read Username for 'https://github.com'`
  (2026-11-05; pushes earlier in the thread worked). Cause (suspected): GCM checks that the logon
  session can persist to Windows Credential Manager before it reads anything, and the bot's
  session cannot; `gh` still reads its own token there. Never edit git config to fix it. Fix
  (corrected 2026-11-05, was "commit locally and report"): borrow the owner's `gh` login for that
  one command, `GIT_TERMINAL_PROMPT=0 GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=credential.helper
  GIT_CONFIG_VALUE_0= GIT_CONFIG_KEY_1=credential.helper GIT_CONFIG_VALUE_1='!gh auth
  git-credential' git push ...` (the empty value drops the system `manager` helper;
  `cargo xtask merge` hands the env to its git calls); `gh auth status` must show `sunveloper`.
  A rebase works without it: worktrees share the main checkout's refs.

## Builds + release checks
- Measure a staged file's coverage with the hook's own command (`cargo llvm-cov -p <pkg> --json`,
  no `--lib`, no `--hide-instantiations`) before committing: `--lib`/`--hide-instantiations`
  report the same numbers for a single file, but the gate counts every closure as a function and
  both CGU instantiations of each (2026-11-03: a new `vendored.rs` sat at 66.7% functions with
  only happy-path tests). Error-path closures (`map_err`, `unwrap_or_else`) each need a reachable
  failing test: corrupt zip bytes for the parse closure, a file where a directory is needed for
  `create_dir_all`, a NUL byte in a path for `shlex::try_join` (`QuoteError::Nul` is its only
  error), a temp `OUT_DIR` + `unsafe { std::env::set_var }` for a build-script entry point.
- `install.cmd`'s release build ran rustc out of memory when another app held the machine's
  commit (2026-11-21, confirmed: `memory allocation of 2359312 bytes failed` compiling `harness`,
  exit `0xc0000409`, commit limit 49.8 GB with `llama-server` at 22.2 GB). Fixed the same day:
  the build runs `--jobs 4` and retries once at `--jobs 2` (`install::build_release`), and the
  console names the OOM instead of `could not compile` (corrected 2026-11-21: this entry first
  read "no job cap" before the fix landed). When a build dies with no visible cause, grep the
  install log under `%LOCALAPPDATA%\Saengharness\logs\` for `memory allocation`.
- Worktrees share `../Saengharness/target` (`.cargo/config.toml`); `cargo clean --release`
  in a worktree removes 0 files. A truly clean build: `CARGO_TARGET_DIR=<fresh dir> cargo build
  --release -j 4`, then delete that dir (~1.5 GB).
- M9.10 checklist = fmt `--check`, clippy `--workspace --all-targets -D warnings`,
  `check-runtime`.
  check-runtime was outside the hook until 2026-11-01, so 18 hits piled up; it now runs in
  pre-commit ([check-runtime](dev-scripts.md#check-runtime)).
- `cargo xtask test --all` is red on a machine without `cargo-llvm-cov` (2026-12-02, confirmed:
  6453 passed, 1 failed, `xtask check_tests_pass::tests::run_in_runs_the_gate_on_a_staged_source`
  `error: no such command: llvm-cov`, `xtask/src/check_tests_pass.rs:1219`). Environment, not a
  code bug: `cargo install cargo-llvm-cov --version 0.9.2 --locked` (owner approval: a global
  install). Every other test was green. Installed the same day (owner approved); the filter
  `cargo test -p xtask check_tests_pass` then passed 35/35.

## Smokes
- Flipping a bool default turns red every test that relied on the old value without setting
  it (2026-11-27, confirmed, O.M7d `[orchestrator] enabled` false -> true): `bot/backends::harness_turn_runs_this_exe_in_the_thread_session`
  (`--agent` `orchestrator` vs `base3`), S11.265 (orchestrator tool row) and the
  `smoke_harness_providers` `--agent base3` asserts. Fix: pin the key in the rig
  (`("ORCHESTRATOR_ENABLED", "false")`) where the test is about the direct turn; update the
  expectation where the new value is the point. Find them first: `grep -ln "base3\|--agent"`
  over `crates/*/tests` and `tests/smoke_*.rs`, then run `test --all` + the touched smokes.
- A scripted-provider smoke whose repo has no `core.autocrlf=false` in its own config gets CRLF
  files from the harness's own git calls (2026-11-27, S11.280: `merge_branch` checkout wrote
  `\r\n`; the smoke's `git -c core.autocrlf=false` flags reach only its own calls). Fix: `git
  config core.autocrlf false` in the temp repo.
- A sub-agent card smoke that reads cards back needs a tick shorter than its child (2026-11-24,
  confirmed): S11.28 failed `left: [false, true]` (`w1` card never seen) and S11.29 `no card for
  probe one`, both on `Settings::default()` = 5 s `interval` (since 2026-11-01). A child that
  starts and ends between two ticks gets only its ✅ line (`plan` never opens a card for a closed
  run). Fix: the smoke's `Settings { interval: Duration::from_secs(1), .. }`. Lesson: a smoke that
  must SEE a card sets the tick explicitly; never rely on the shipped default.
- A smoke that keeps "this run's" Discord posts by `timestamp >= start` can drop its own posts
  (2026-11-23, confirmed): S11.76 `smoke_kanban::live_host_runs_a_card_through_a_real_thread_and_a_real_repo`
  failed at `announces.iter().any(.. "→ Review")` while the Review announce was in the channel;
  the host clock ran 8 s ahead of Discord's HTTP `Date` (`date -u` vs `curl -sI https://discord.com/api/v10/gateway`).
  Fix: filter on an id this run owns (its thread id in the link), never on the local clock.
- TempDir before the connection (2026-11-12, confirmed): `%LOCALAPPDATA%\Temp` held 12,223
  `.tmp??????` dirs / 6.2 GB after one day of test runs (C: down to 18 GB, under the gate's 20 GB
  floor, so xtask's temp-dir tests failed), 5,659 of them holding only `bot.db`. Cause: 21
  fixture structs (`Rig`/`Fx`/`Server`/`Fixture`) declared `_dir: TempDir` first and the
  `Connection`/store `Arc` after it, 7 fixture fns returned `(Arc<Bot>, TempDir)`, and
  `commands::router()` / `git_guard::into_permanent` did `std::mem::forget(dir)`. Fields drop
  in declaration order, so the dir went while SQLite still held `bot.db`; Windows refuses the
  delete and `tempfile` swallows it. Fix: `TempDir` last everywhere, no `forget`
  ([test-layout](dev-scripts.md#test-layout)); `cargo test -p bot` leftovers 768 -> 105 (the rest:
  `tokio::spawn`ed servers still holding the store `Arc` when the test returns, 1-14 per module).
- Floor again (2026-11-16, confirmed): C: 19 GB, xtask gate red on 3 temp-dir tests
  (`smoke::tests::run_tests_pass_from_a_smoke_runner_copy`,
  `test_task::tests::run_reports_cargo_failure_and_rejects_unknown_options`; `disk: 19 GB free
  (floor 20 GB)`). `%LOCALAPPDATA%\Temp` held 207 `vendored*` dirs (~3 GB, ~280 MB each: the
  vendored-build tests' extracted craft/rea copies, never removed) + 50 `computer-test-*`. Freed:
  `rm -rf vendored* computer-test-* xtask-*` there, plus `%LOCALAPPDATA%\pip\cache` and
  `%LOCALAPPDATA%\npm-cache\_cacache` (~6 GB): 19 -> 29 GB. Quick bypass instead:
  `TMP='F:\tmp\x' TEMP='F:\tmp\x' git commit` (temp on F:). Fixed (same day): `tmp()` in
  `vendored.rs` / `vendored_build.rs` returns a `Tmp` guard that removes the dir on drop (22 dirs
  per `cargo test -p bot --lib vendored` -> 0), and `smoke_vendored` removes its dir at the end.
  Lesson: a test helper returning a bare temp `PathBuf` leaks; return a guard that drops it.
  Measure: `TMP=F:\1\_tmp3 TEMP=F:\1\_tmp3 cargo test -p bot --test all <mod>::` then count
  `.tmp*` in that dir; smoke S8.23 keeps the lid on (8 modules <= 2, was 403). Sweep the host:
  delete `%LOCALAPPDATA%\Temp\.tmp??????` dirs older than 2 h (done 2026-11-12: 6.09 GB).
  Second step (same day): the 105 left were fixtures whose spawned task held the store until
  the runtime dropped (after the fixture); `scratch::Scratch` re-removes at test-thread exit
  ([test-layout](dev-scripts.md#test-layout)) -> 20 per full `bot` run; third step: the same type
  in `models_fake::Env` (shared with the root binary, so `scratch` is its own `#[path]` module)
  and in the second-store tests -> 9, of which 1 is the `OnceLock` pin. Dead ends, measured: a
  detached remover thread is cut off by the test binary's exit (3 of 9 lost); a blocking retry
  inside `Drop` runs before the runtime drops, so it only waits out its budget (9 of 9 lost).
- No `.dev/config.toml` (owner 2026-11-06): a plain copy of the repo-root `config.toml` works as
  is, no key migration needed: `config::load` reads the old names (`[harness]`, flat
  `DEEPSEEK_API_KEY`) and `dev_keys` falls back to the flat key line. Gotcha (confirmed): its
  `DISCORD_CHANNEL_ID` is the installed bot's own channel (same value), and the smokes' guard
  only compares it with env `DISCORD_CHANNEL_ID`, which this host does not set: the 2026-11-06
  S11.131/136/138 runs posted (then deleted) there. Set a separate test channel in `.dev` first
  ([lifecycle](lifecycle.md) gate B).
- A worktree has no `.dev`: copy `.dev/config.toml` in (never link,
  [worktrees](worktrees.md)); else DeepSeek smokes panic `tests\dev_keys.rs:31`.
  2026-11-04: neither the main checkout nor any worktree on this machine had one, so Discord
  readbacks stayed unverified; a stub upstream behind the real `cc_api::routes` + real
  `Backends::run` (`real_spawn`) still drives a harness turn end to end (S11.127, S11.128).
- A smoke that strips the env a real spawn sets does not test the real spawn (the browser
  sub-agent bug: `SAENGHARNESS_AGENT_DEPTH` removed in the smoke hid it, [browser](browser.md#known-failures)).
- Before chasing a claude smoke failure: `env -u CLAUDE_CONFIG_DIR claude -p --model haiku "Reply OK"`.
- `cargo test --release` builds `CARGO_BIN_EXE_saengharness` from release: use it to smoke the
  shipped exe (S9.1).
- Existing hook smokes can be stale: run `smoke_git_hooks::` after touching `.githooks/` and fix
  what main already broke (2026-11-01: undeclared `src/drop.rs` failed closed).
- A sweep FAILED row with a cause you cannot see: rerun it alone with the exact `smoke:` cargo line
  the sweep echoed (same group). 2026-11-01: S9.1 failed in the M9.12 sweep and passed 3/3 alone and
  with its group; the old runner printed only `error: test failed`, so the cause is unknown
  (suspected: sweep load or account state). Since then `xtask smoke` prints the row's own panic.
- `cargo xtask install` reads `<checkout>/target/release/saengharness.exe`, absent in a worktree (shared target): `xtask install: <wt>\target\release\saengharness.exe: ... (os error 3)`. For a smoke, copy the built exe to that path, delete `<wt>/target` after; never junction it ([worktrees](worktrees.md)).
- A shipped-label change must run the label-pinning smokes explicitly (`cargo test -p saengharness --test all <name> -- --ignored`): `#[ignore]` means the suite never catches a stale assert (2026-11-10: `smoke_lead_picker` still expected bare `Anvil` at the slot select four days after the 2026-11-06 `(Recommend)` suffix — red on main, caught only because this branch reran it).
- Pass `cargo xtask install --dir` with backslashes (`'C:\Users\<you>\AppData\Local\Saengharness'`),
  never `C:/Users/...` (2026-11-19, confirmed): `running` / `stop` match `Get-Process`
  `Path -eq <dir>\saengharness.exe` as an exact string, so a forward-slash dir reads `running=0`
  while the bot runs, takes the copy path and fails `xtask install: copy ...saengharness.exe: still
  in use after 30 tries ... (os error 32)` (exit 2, bot untouched). The same call with
  backslashes: `update staged ...saengharness.exe.new`, exit 0. Code fix (normalize the path) not done.
- Every `xtask install` smoke passes `--no-start`, whatever branch it means to test (2026-11-09,
  confirmed): S10.32's first draft left it out because the staged path never starts; its fake
  bot (`PING.EXE -n 120`) died during the ~2.5 min release build, install took the copy path and
  booted a real bot from the temp dir with autostart on, which re-pointed the owner's `Saengharness`
  logon task at `%TEMP%\.tmp...\saengharness.exe` (`schtasks /query /tn Saengharness /v /fo list`,
  `Task To Run`). Restoring the task is owner-only (tray.md). A fake process that must outlive
  an install runs until killed (`PING.EXE -t`).
- A backfill smoke on a snapshot of the installed db proves nothing when that db holds no old
  rows (S11.135, 2026-11-05: the installed db held 0 `gemini` keys; cause not checked).
  Count the old rows first (read-only `sqlite3 ...?mode=ro`); when 0, seed old rows
  into the SNAPSHOT at its own schema version before migrating it, and say so in the row.
- `cat >> file <<'EOF'` onto a CRLF file appends LF lines (`w/mixed`, git warns `LF will be
  replaced by CRLF`); a Python `"\\n"` inside a `"""`-less string turned a doc row into 3 lines
  (2026-11-18, `!goal` S6.21 row). After any shell append, normalise the whole file to its `w/`
  ending and recheck `git ls-files --eol`.
- `check-lang` (in the gate, not in the AGENTS.md list) rejects Thai literals outside `t!` even
  when they match owner INPUT (2026-11-18: `"ขอบเขต:"` in `goal::parse_goal_set`, `Thai text
  outside t!(..)`): put `// lang-ok: <reason>` on the line above; `cargo xtask check-lang`
  checks it in 1 s before the 11-min gate.
- `sed -i` in Git Bash rewrites a CRLF file as LF (seen 4x on 2026-11-01): check
  `git ls-files --eol <file>` after it, or prefer the Edit tool.

- Timed `ping -n N 127.0.0.1` sleeps in Windows test scripts: on this host IPv4 loopback echo
  times out (`Request timed out.`, `::1` replies), so each ping waits its default 4 s and `-n 5`
  takes ~23 s (2026-11-02: `runner::a_new_init_after_a_finish_event_cancels_the_grace_kill` and
  `a_running_background_task_holds_the_grace_kill_until_it_ends` failed on main `91d50fe`, root
  cause confirmed). Fix: pin the per-echo wait with `-w <ms>` so the sleep holds whether loopback
  replies or not. Every `ping -n` sleep in tests/smokes/xtask now carries `-w` (1000 = ~1 s per
  echo; runner's tight ones 500/750); a new sleep: `ping -n N -w 1000 127.0.0.1`.
- S11.119 `smoke_vendored` red at `healed to the copy` (left `"craft-anything-cli"`, 2026-11-17):
  `~/.cargo/bin/craft-anything-cli.exe` 0.3.0 (a 2026-11-03 `cargo install`) is on PATH, so
  `vendored::heal` keeps the PATH form by design (root cause confirmed). Stripping `.cargo\bin`
  from PATH before `cargo test` does not help: cargo re-adds it for the test. Run the built
  test exe directly: `cargo test --test all --no-run`, then
  `PATH=<PATH minus .cargo/bin> CARGO=<cargo.exe> <all-*.exe> smoke_vendored:: --ignored`.
  Update 2026-11-17: that 0.3.0 was `cargo uninstall`ed; plain `cargo test` works again here.

## Content hashes over a source tree
- `cargo xtask craft-build` rebuilt craft (449 s) on the first install after the merge though no
  vendor file changed: `SOURCE` said `b972a49c`, main checkout hashed `1d3414ec` (2026-11-17).
  Root cause confirmed: the hash walked every file, and the worktree had a gitignored
  `vendors/craft-anything-patched/.cargo/config.toml` (copied in with the vendor dir) that the
  fresh checkout lacks; adding it in the new worktree reproduced `b972a49c`. Fix:
  `craft_build::source_files` hashes `git ls-files -co --exclude-standard` (walk only outside
  git). Lesson: a "same source" hash must read what git sees, never the raw directory.

## Sub agents (lead mode)
- Removal brief needs a workspace-wide grep first (2026-12-10, obs-marker W3: 3 coder rounds). The
  first brief scoped only `crates/memory` + wiring; leftovers sat in `crates/bot/src/{forget,capabilities,feedback}.rs`,
  root `tests/smoke_*.rs` (not built by `-p bot`) and `assets/memory/observer_mode.json`. Before
  briefing a deletion: `grep -rln '<symbol>\|<table>\|<doc>.md' crates tests xtask assets docs`,
  put every hit in `files.write`, and verify with `cargo check -p <every pkg> -p saengharness --tests`.
- A brief whose `files.write` overlaps an item still open is refused (`overlaps OM1 (active ...)`):
  accept or close the earlier item first.
- A sub agent dispatched from a worktree task wrote into the MAIN checkout (2026-11-04, round 1:
  `crates/bot/src/profiles.rs` + its test). Every dispatch names the worktree's absolute path as
  the only place to write; after each round run `git -C <main checkout> status --short` (must be
  empty), move stray edits into the worktree (`cp` + `cmp`), then `git checkout --` them in main.
- Verify a round yourself: the sub runs no tests and its receipt is a claim; rustfmt-check its
  files (`rustfmt --edition 2024 --emit stdout` + compare, see check-fmt above) and run them.

- Probing a third-party stdio MCP server: time every call from spawn. Roblox `StudioMCP.exe`
  answered `{"studios":[]}` for 2.5-4 s after start (2026-11-07); a one-shot env bisect
  "found" 4 unrelated vars that each "fixed" it (they only added delay). Confirmed by polling
  every 0.5 s under both envs ([roblox](roblox.md#server-facts-measured-2026-11-07-studio-version-67c8b1dedbb74fed)).

## Investigating owner reports
- "The model forgot the thread / acts like a new thread": check `harness: rollover` for the job,
  then read the seeded first message in `sessions/<cid>/main.json` (`messages[0]`); a turn
  replayed without its `### [backend]` heading reads as a live order (2026-11-07,
  [session](session.md#transcript)).
- Trace the code first; the report is a hypothesis. Read the installed bot log
  (`%LOCALAPPDATA%\Saengharness\logs\saengharness.log`) with `grep -oE` counts, not dumps.
- A number inside an id (`429` in a message id) is not a status code: match the field
  (`status=429`), not the digits.
- The log runs at INFO: `edit-queue:` debug lines are absent, so "no rate-limit lines" proves
  nothing about debug-level events.
- "Lost after restart" can be "lost after reinstall": line up `boot: start` with the install logs
  (`%LOCALAPPDATA%\Saengharness\logs\install-*.log`, `seeded` vs `kept`) and diff the
  `config.toml.bak-*` files before blaming boot code (2026-11-01: 8/8 installs reseeded the
  config; [config gotchas](config.md#gotchas)). A key the bot writes at runtime goes in
  `picks::RUNTIME_PICKS` ([runtime picks](config.md#runtime-picks-picksrs)).
- "I pressed the button and nothing happened": a card needs **both** halves of the router contract
  — its custom id starts with `cards::PREFIX` (`saengharness:`) and `router::click`'s match names its
  `KIND`; missing either, the click is acked and dropped with only an `unknown component` warn
  (2026-11-11, the job-hold ✅). A store-level test proves nothing here: drive the button through
  `Router::click` with the id the card actually posts, and assert the `Turn` it queues.
- "no <cli> OAuth token at <path>" after a CLI update: check the CLI's own log for where it now
  keeps the login before blaming the bot (2026-11-18, confirmed: agy 1.5.11 rebuilt
  `~/.gemini/antigravity-cli/` without the token file and logs `authenticated via keyring`;
  `cmdkey /list` showed `gemini:antigravity`). Read only the blob's shape, never its values
  (the agy-api page is retired: [agy-api](agy-api.md)).

## Editing inside a worktree
- The file tools resolve a relative path against the project root (the main checkout), not the
  worktree the shell `cd`s into: write edits with the worktree's absolute path
  (`C:/1/_Rust/saengharness-wt/<branch>/...`) or they land in `main`'s working tree, and the first
  `cargo test` run in the worktree sees none of them (2026-11-17, craft AES key: 6 files took a
  `cp` to the worktree plus `git checkout --` in `main` before cargo compiled them). The build
  itself is shared (`…\saengharness-wt\<branch>\../Saengharness\target`), so a green build says
  nothing about which tree was edited.

## Committing from the hosting bot's shell
- The bot's own env leaks into every command (`SAENGHARNESS_LLM_API_KEY`, `SAENGHARNESS_MAX_OUTPUT_TOKENS`,
  `SAENGHARNESS_LLM_PROVIDER`, `SAENGHARNESS_AGENT_PROFILES`, `AGY_*`, `SAENGHARNESS_CRAFT_ARGV`), and
  `check-tests-pass` runs the staged package's whole suite: 12 `backends::*` tests fail on that env
  (a pre-open ping that must carry no `SAENGHARNESS_LLM_API_KEY` sees one; a default profile test sees
  `grok`, an output-cap test `256000`) and the gate rejects the commit. Unset them for the commit
  and the same tests pass: `for v in $(env | grep -oE '^(SAENGHARNESS|AGY)[A-Z0-9_]*=' | tr -d '='); do
  unset "$v"; done` (2026-11-17, craft decryption switch). `DEEPSEEK_API_KEY` leaks too
  (`backends::harness_turn_runs_this_exe_in_the_thread_session` asserts it is absent): `unset
  DEEPSEEK_API_KEY` as well (2026-11-18, `!goal set` validation). Not only under the bot: a machine with that
  variable set for the user turns the same test red in any shell (2026-12-04); `env -u DEEPSEEK_API_KEY cargo test ...`.

- A smoke that builds `Out::new(Arc::new(Twilight::new(token)))` outside `rt.block_on` panics
  `there is no reactor running, must be called from the context of a Tokio 1.x runtime`
  (twilight-http-ratelimiting spawns on build): hold `let _inside = rt.enter();` first. The same
  applies to `LiveProgress::new` + `fake::new_queue` in a plain `#[test]` (2026-11-19,
  `lead_live::a_dispatch_with_cards_opens_and_closes_one_worker_card`).
- An Azure DevOps REST endpoint can need a preview `api-version`: `GET .../_apis/wit/workItems/{id}/comments?api-version=7.1` answers HTTP 400, only `7.1-preview.4` works (2026-11-20, the work loop logged `comments unreadable` on every card for days). `azdo::comments_version` appends `-preview.4` to a GA version; a 4xx now logs the response body (`work: azdo error body`), which is what named the 400's cause.
- A smoke that asserts a card's text can pin a value the resolver later replaced: S7.1 expected
  the raw `anvil:openai` / `anvil` on the lead card's slot lines while `lead_ui` had moved to the
  resolver's label (`Anvil · openai · GLM-5.3-Flash`), and its new card-title check compared case
  (2026-11-19). Compare the read-back with what was sent, or assert the label-independent part
  (`sub หลัก:`). A live smoke constructs `Out`/`Twilight` inside `rt.enter()`.
- A smoke of a command that deletes its own channel (`!clear`) must open a real thread of the
  test channel (`Out::create_thread_from_message`) and run there, never in the test channel.

## Vendoring a third-party repo (2026-11-18, rust-anything)
- A bare package (`[package]`, no `[workspace]`) under `vendors/` fails every cargo call there with
  `current package believes it's in a workspace when it's not`: add it to root `Cargo.toml`
  `exclude` (craft-anything-patched escapes by its own `[workspace]`).
- `tests/retired_scripts.rs` scans every tracked path: a vendor's npm fixtures (`package.json`)
  failed `retired_scripts_are_not_in_the_repo` at the gate (~17 min lost). It now skips `vendors/`;
  any new repo-wide path scan must skip it too (`xtask::util::is_vendored`).
- A new embedded bundle bumps `vendor extract`'s count: `tests/smoke_vendored.rs` asserts
  `<n> bundle(s)`, and `vendored_build::tests::build_keeps_the_tools_that_landed_...` counts lines.
- 2026-11-20 (historical: Rust 1.100.0 with cargo-llvm-cov 0.9.1; fixed below): every gate on a `crates/bot` source change died at `check-tests-pass`
  with `coverage report: no files under …\crates\bot\src`, although the same tree passes all 3243
  tests. `cargo llvm-cov -p bot --json` writes `functions` but `files: []` and a single
  `-object …/build/bot/<hash>/out/bot-<hash>.exe`; `-p common` in the same tree reports 47 files.
  Not the space in the shared `target-dir` (`saengharness-wt/.cargo/config.toml`): a spaceless
  `CARGO_TARGET_DIR` reproduces it. Reinstalling cargo-llvm-cov 0.9.1 (already latest, `--locked
  --force`) changed nothing. Under 1.99.1 the same tree reported the test binary in
  `debug\deps\` and 202 files at 91.08% lines. Changing `--no-clean`, `--tests`, `--lib`,
  or target paths did not address the wrapper issue.
  The 2026-11-20 workaround was a separate 1.99.1 target directory.
  2026-11-21 confirmed: 0.9.1's wrapper misses `--crate-name` in Windows `@argfile` and
  skips instrumentation; 0.9.2 reads the argfile. Separately, host `SAENGHARNESS_*` and
  `DEEPSEEK_*` leaked through `harness_turn.rs` into 15 test assertions. The gate now
  requires 0.9.2 and removes those prefixes only from the coverage child environment.
  Regression smoke failed before the change (`coverage inherited the Saengharness probe`)
  and passed after. `cargo check --workspace --locked` passed on 1.100.0. With a temporary
  staged `crates/bot/src/jobs/recovery.rs` change, `cargo xtask check-tests-pass` rejected
  0.9.1 (exit 2) and passed 0.9.2: 3,550/3,550 tests and one staged file above all 80% floors.
  The smoke's uncovered fixture needs enough executable lines to stay below 80% when
  adding covered assertions; a one-line uncovered function only tripped the function floor.

- SQLite migration slots are permanent once shipped (2026-11-20). Appending a step preserves
  stored versions. Inserting the Azure DevOps work step earlier made a version 50 database
  rerun the goal progress step and abort startup on a duplicate column.

## Measuring an upstream prompt cache (2026-11-20, ChatGPT (Subscription))
- Never measure with node `fetch` or python `urllib`: those speak HTTP/1.1 and reported 0 cached for
  a byte-identical body every time (5k-43k prompts, sleeps up to 5 min). The same body over one
  kept-alive `node:http2` session hit 96.6 %. Send the bot's own headers (`originator: codex_cli_rs`,
  `version`, `chatgpt-account-id`) over h2 before believing any cache number.
- One seed+replay pair proves nothing: cache population is lazy. Three identical bodies gave
  0, 0, 96.6 % in one run and 0, 0, 0 in the next; repeat the identical body until a hit appears
  before judging a prefix shape, and report a flaky result as flaky.
- End a node spike with `process.exitCode`, not `process.exit`: exiting right after `fetch` trips
  `Assertion failed: !(handle->flags & UV_HANDLE_CLOSING)` (src/win/async.c) and the shell sees 127.

- A `str_replace` whose `oldString` ends at a doc-comment line can glue the next attribute onto
  it (`/// loop stops.#[tokio::test]`): the function then compiles as a plain `async fn`, the test
  never runs, and `cargo test <filter>` reports `0 passed ... N filtered` without failing. After
  inserting a test, run it by name (or check `--list | grep <name>`); a filter that matches fewer
  tests than expected is a broken attribute, not a slow rebuild.

## Asserting on a scripted provider's captured body (2026-11-22)- `scripted_provider` records the raw HTTP request, so the body is JSON with escaped quotes: a
  `contains("{\"items\"")` on it never matches and the failure dumps a 20 KB tool schema. Assert
  unquoted prose (`contains("Answer again with one block")`), or the escaped form `\\\"items\\\"`; the
  unescaped shape is checked on the fake backend's `r.prompts()` in the unit test instead.

## A reasoning-only step killed a sub-agent run (2026-12-03)
- Symptom: `Agent run error: The model ended after reasoning without producing a response.` on the first output-limit step (thread `TH29` `coder-2`).
- Root cause: `OutputLimit.is_retryable(true)` was false, so no continuation was ever sent though the nudge text is written as one.
- Fix: `RecoverySource::retry_cap` (output-limit 1, counted apart from the stream-interruption streak in `run.rs`). Guard trips stay final. Lesson: a cap and its predicate live in one function (`recovery.rs`).

## Running check-tests-pass on an already-committed branch (2026-11-23)
- Symptom: `cargo xtask check-tests-pass` on a pushed work branch prints `check-tests-pass ok: no source staged` and tests nothing (it reads the index, not the branch).
- Fix since 2026-11-25: `cargo xtask check-tests-pass --since origin/main` in the branch's worktree ([check-tests-pass](dev-scripts.md#check-tests-pass)). Before that (corrected entry): `git reset --soft $(git merge-base HEAD origin/main)`, run it, then `git reset --soft <branch head sha>`.
- It takes ~10-15 min (bot 3675 tests + llvm-cov): run it as a BACKGROUND task. A foreground call killed at a 600 s tool timeout left `target\debug\xtask.exe` locked (`failed to remove file ... xtask.exe`, os error 5) for the next run; retry once the old process is gone.

## check-tests-pass / merge blocked by another session's xtask (2026-11-24)
- Symptom: `cargo xtask check-tests-pass` dies at once with exit 1/101 and an empty log or
  `failed to remove file ... target/debug/xtask.exe ... Access is denied`, or a nohup'd run writes
  nothing for minutes. Every worktree shares `../Saengharness/target`, so another session's
  `xtask test --all` / `xtask smoke --through M<n>` (live smokes: 30-60 min) holds the exe and the
  cargo build lock. Two blind retries cost ~20 min before the cause was read.
- Before `check-tests-pass`, `merge` or a commit (the pre-commit gate rebuilds xtask too), look:
  `wmic process where "name='xtask.exe' or name='cargo.exe'" get ProcessId,CommandLine,CreationDate`.
  `cargo xtask install` (an `install.cmd` window) holds the exe the same way: `cargo xtask worktree` then fails with
  that error, and plain `git worktree add ../saengharness-wt/<branch> -b <branch> origin/main` works (2026-12-04).
  A foreign xtask = another session's job: never kill it; poll `tasklist | grep xtask.exe` and
  start once it is gone. Read the log's `check-tests-pass ok` line and the `exit=` you appended
  before reporting.
- Several branches waiting for merge: do not run the ~10 min check once per branch. Rebase them
  in a chain (B onto A, C onto B), soft-reset the index of the last one to `origin/main` so every
  branch's files are staged (since 2026-11-25: `--since origin/main` on the last one instead), run `check-tests-pass` ONCE there, reset the index back, then
  `cargo xtask merge` each branch in order (it rebases a behind branch itself). One check covers
  the merged result the owner will actually run; two checks that each passed alone did not.

## Temp names from a clock collide under coverage (2026-11-24)
- Symptom: `check-tests-pass` red, `state_sync::export_skips_fts_shadow_tables_and_the_loop_ledger` `Sqlite(... "table schema_version already exists")`; passes alone.
- Root cause (confirmed by reading, not reproduced): `export_db` named its `VACUUM INTO` snapshot `<pid>-<nanos>`; two exports in one test process within the clock's resolution got one name. Fix: `state_sync::snapshot_path` adds a process `AtomicU64` counter; test `state_sync::back_to_back_snapshot_names_never_repeat`, smoke S8.42.
- Same run: `goal_marker::the_loop_prompt_audits_deliverables_and_the_block_shows_time_and_continuation` set `loop_started` to 3h7m59s ago and expected `3h 7m`; one second ticking first made `3h 8m`. Fix: 3h7m30s.
- Lesson: never build a unique temp name from pid + time alone (add a counter); never put a time assert 1 s from a display boundary.

## Tests red only inside a Saengharness-hosted session: inherited `SAENGHARNESS_READ_GATE` (2026-11-24)
- Symptom: `harness_rollover::the_read_gate_context_reaches_the_harness_env_only_with_a_repo_and_the_setting_on`
  failed with `left: Some("C:\\Users\\...\\Saengharness\\sessions\\<thread>\\read_gate.json") right: None`
  on the "setting off" leg; green from a plain terminal.
- Root cause (confirmed): the agent's own process runs under the bot with the host thread's
  `SAENGHARNESS_READ_GATE` / `SAENGHARNESS_RULE_HOOK` in its env; `cli_env(std::env::vars(), ..)` kept
  them, so a child with the setting off still got the host's context path. Same for the real bot
  when started from a Saengharness session.
- Same for `harness_rollover::the_memory_tool_env_reaches_the_harness_env` (`left:
  Some("...\Saengharness\saengharness.db") right: None`): the host's `SAENGHARNESS_MEMORY_DB`.
- Fix: `runner::args::TURN_ENV_VARS` and every `TURN_ENV_PREFIX` (`SAENGHARNESS_MEMORY_`) key
  dropped from the inherited env in `cli_env` (only `extra` sets them); tests
  `runner::cli_env_strips_secrets_and_prepends_path` (host values dropped, `extra` kept),
  `harness_rollover` off/none legs also assert the rule-hook and approval envs are absent; smoke
  S11.251 `smoke_cli_env` runs a real child.
- Lesson: a value the bot sets per child turn must be scrubbed from the inherited env in
  `cli_env`, never trusted from `std::env::vars()`; when a test is red only in one shell, diff
  `env | grep SAENGHARNESS_` first.

## Skill test red only inside a Saengharness-hosted session: inherited `SAENGHARNESS_SKILL_DIRS` (2026-11-24)
- Symptom: `system_prompt::skills_load_in_precedence_order_and_skip_invalid_entries` failed with
  `left: ["deploy", "folded", "hidden", "logo-design", "oil-ui"] right: ["deploy", "folded", "hidden"]`;
  green with the var unset.
- Root cause (confirmed, reproduced): the test called `skills::load(cwd, home)` =
  `load_from(roots(cwd, home, extra_dirs()))`; `extra_dirs()` reads env `SAENGHARNESS_SKILL_DIRS`, which
  a hosted agent inherits as `<data>\skills-embedded;<data>\skills`, so the host's real skills joined
  the temp fixture. Production (`SkillTool::new`) reads the env on purpose; untouched.
- Fix: the test calls `skills::load_from(&skills::roots(repo, Some(home), &[]))`; the env path is
  covered by smoke S11.253 `smoke_harness_skill::a_child_with_skill_dirs_env_loads_the_skill_from_that_dir`
  (a real child process with the var set; no `std::env::set_var` in the parallel test process).
- Lesson: a test of an env-reading loader passes the env-derived input explicitly (empty extras);
  the env read itself gets a child-process smoke. Same `env | grep SAENGHARNESS_` first check as above.

## Heredoc commit message in a BACKGROUND Bash call (2026-11-24, `!feedback clear`)
- Symptom: commit `fe325b1` had the subject `sleep 1; echo started feedback: ...`: the message's
  first line was the shell line that followed the heredoc.
- Root cause (confirmed): `(git commit -q -F - <<'EOF' ... EOF) & sleep 1; echo started` inside a
  BACKGROUND Bash call; the backgrounded subshell read stdin after the `&`, so the next line of the
  script became the heredoc's head. Fix: `git commit --amend -F <file>` + owner-approved
  `git push --force-with-lease` on the work branch only.
- Lesson: never a heredoc after `&`. Write the message to a file first (`../msg.txt`, outside the
  tree) and `git commit -F ../msg.txt`; BACKGROUND already detaches, no trailing `&`. Read
  `git log -1 --format=%s` before the push.

## `cargo xtask merge` fails `Cannot fast-forward to multiple branches` (2026-11-24)
- Symptom: `merge: <branch> rebased onto origin/main` then `merge: git pull -q --ff-only origin main
  failed: fatal: Cannot fast-forward to multiple branches.`, exit 1; main untouched, the branch's
  worktree still there (rebased, not pushed).
- Root cause (suspected, not reproduced): `.git/FETCH_HEAD` held more than one for-merge line
  when `git pull` ran right after the rebase step's fetch in the same `.git` (two merges back to
  back, the second branch behind main). The same `git pull -q --ff-only origin main` by hand a
  minute later exited 0 with one for-merge line.
- Fix: rerun `cargo xtask merge <branch>` as is; the rebase is a no-op the second time and the
  merge goes through (main `341b357`). Check first: `grep -vc not-for-merge .git/FETCH_HEAD` = 1.

## Live Anvil smokes fail `Insufficient Balance` on DeepSeek (2026-11-24)
- Symptom: every `smoke_harness_rollover::*` turn replies `⚠️ Anvil error: Agent run error:
  Insufficient Balance` within 1-2 s (S11.146, S5.3, S11.260; S11.246 earlier the same day).
- Root cause (confirmed): the `.dev` DeepSeek account is out of credit; nothing in the code.
- Fix: run the smoke on z.ai GLM instead: `zai_rig` in `tests/smoke_harness_rollover.rs` pins
  `ANVIL_DEFAULT_PROFILE = openai` and writes `[provider_zai]` of `.dev/config.toml` into it
  (`smoke_harness_providers::add_zai`, model `GLM-5.3-Flash`). S11.146 and S11.260 green on it.
- Lesson: a 1-2 s Anvil smoke failure that quotes the provider is the provider, not the change;
  switch the rig to another `.dev` provider rather than skip the smoke. Owner tops up DeepSeek.
- Again 2026-11-26 (O.M7c): `smoke_lead::extra_repo_dispatch_*` and `parallel_lead_*` (DeepSeek
  `anvil` fallback) fail `Insufficient Balance` in 4.6 s; the change only moved `is_approve` /
  `design_doc_in` / `head_sha` (lead re-exports), `lead_state::` + `lead_live::` green. Fixed
  2026-11-26 in `tests/smoke_lead.rs`: `add_zai` already wrote profile `openai`, but the
  registration turn, the bare `anvil` fallback slot and the review resolve with no pin, and
  startup repair writes `[anvil] default_profile = ""`, which beats the `ANVIL_DEFAULT_PROFILE`
  env pin, so they ran the seeded DeepSeek profile (first in the file). The smoke now calls
  `Profiles::set_default(Some("openai"))` after `add_zai`; both smokes green on z.ai (81.4 s).
- Again 2026-11-27 (M7 close, `smoke --through M11`, 116 FAILED of 498): >= 45 rows on the
  DeepSeek rig (`Insufficient Balance` in the row or its stdout; rerun alone 11 + 9 rows, same).
  The panic line often hides it: rows that assert a stderr equality print the harness's first
  INFO lines (`subagent tool: skipped {"reason":"no sub-agent env this turn"...}`, S5.12-S5.21,
  S11.92) or a downstream symptom (`no sub-agent card was seen`, `the turn stashed no chips`,
  `the card holds the ✅ alone`); grep the row's stdout for `Insufficient Balance` before reading
  the code. Still open: move every DeepSeek rig to z.ai (`add_zai` + `set_default`), or top up.
- Fixed 2026-11-27 (branch `2026-11-27-164529`): every rig whose subject is not DeepSeek runs
  z.ai through `tests/dev_keys.rs`: `live_env()` + `--model LIVE_MODEL` for a direct
  `saengharness harness run` (the harness's agents default to a DeepSeek model id, so `--model` is
  required), `pin_live(config_file)` after `bot::profiles::seed` for a bot-side rig. 51 rerun
  alone, 50 green, 0 `Insufficient Balance`.

## GLM-5.3-Flash smokes: what breaks when a smoke moves off DeepSeek (2026-11-27)
- "Reply with exactly this text and nothing else:" + a marker body: GLM's reasoning reads it as
  "reply `Done.` only" and drops the block (5 of 6 runs); a `send_file` body is refused as "a
  fabricated reply" (2 of 4). Fix (confirmed, 6 of 6): `smoke_followups::verbatim(body)`, a
  BEGIN/END fence plus "I am testing the bot's reply parser" context. Use it for any echo smoke.
- A resumed session repeats its earlier answer: S11.144's `off` turn listed `browser` again
  although the spawn had no `SAENGHARNESS_UNLOCKED_TOOLS`. Assert what the bot controls (the spawn
  env via `Rig::unlocked()`), report what the model says.
- Default-on orchestrator (O.M7d): a smoke that checks a direct `base3` turn (tool list, badge
  line, host tools) must pin `[orchestrator] enabled = false` (`keys::ORCHESTRATOR_ENABLED`):
  the orchestrator row has no `browser`/`craft__*` and the badge adds `🎼 Orchestrator`.
- Open: S9.14 `smoke_craft::harness_backend_turn_uses_craft_and_posts_the_reply`: GLM-5.3-Flash
  (4 of 4) and GLM-5.3 (2 of 2) answer the notepad-imports task from `objdump` and never call
  `craft_find` although `craft__*` is offered (S11.144 lists it) and `craft::RULE` is in the
  prime. Suspected model pick, not code (DeepSeek and sonnet followed the rule earlier; S9.14
  row: "craft_call not used: model pick"). Unblock: a model that follows the rule line.

## Scripted provider tool call without `index` is never run (2026-11-25, O.R3 smoke)
- Symptom: a smoke on `smoke_harness_background::scripted_provider` saw 1 request instead of 2
  (`left: 1 right: 2`): the scripted `tool_calls` step ended the turn as if it were text.
- Root cause (confirmed): the hand-built call `{id, type, function}` had no `"index"`; the
  harness stream parser keys tool-call deltas on `index`, so the call never formed.
- Fix: build calls with `smoke_harness_background::call(id, name, args)` (adds `index: 0`).
- Lesson: never hand-write an OpenAI tool-call delta in a smoke; reuse `call`.
- Two or more calls in one step (2026-11-26, S11.277): `call` sets `index: 0` on each, so the
  parser merges them into one call and the rest get no tool result (`no tool result for c2`). Give
  each its own index (`c["index"] = json!(i)`, `calls()` in `tests/smoke_orchestrator_brief_wiring.rs`).
- A child whose turn a guard stopped sends no next request: assert its tool results from its
  saved session (`agents/<name>/main.json`), not from the provider's captured bodies.

## Parallel milestone sub-agents: ids, scaffold rebase, stalls (2026-11-25, O.M3 ∥ O.M4 ∥ O.M5)
- Symptom 1: three sub-agents each renumbered their smoke after main moved, two picked the same
  free id (S11.273 for M3 and M4), and main took S11.273 again before the merge (smoke id check:
  `S11.273 is also new on origin/main ... renumber this row to S11.275`). Cause confirmed: each
  child only sees main + its own branch. Fix: the integrator assigns ids at merge time, one
  smoke id check per merge commit; a brief names "integrator renumbers", not a fixed id.
- Symptom 2: merging a child that rebased the shared scaffold onto a newer main gave add/add
  conflicts in every scaffold file (same content, different commits). Fix: `git rebase --onto
  <scaffold sha the integration branch has> <child's own copy of it>` in the child worktree, then
  merge: only real doc conflicts remain.
- Symptom 3: two of three background sub-agents (same brief style) wrote no file in 65 min
  while the third finished. Cause (corrected 2026-11-26, confirmed from
  `<session>/agents/<name>/events.jsonl`): they were alive, not stuck: m3-shell 35 tool calls,
  0 writes, 342k output tokens (one step 45k); m4-strikes 69 calls, 0 writes, 352k output
  tokens: long reasoning + reading a broad brief. The integrator judged them by `git status` and
  `ps` (cargo/rustc) only, which cannot tell reading from a hang. Fix: read the child's
  `events.jsonl` (tool_call count, write_file/str_replace count, last `usage.output`) before
  stopping it; a restart drops all its read context. Restarted with a brief saying "first test
  file within ~15 tool calls" plus a minimum reading list: both finished (M4 35 min, M3 92 min).
- Changing a child's model (`profile`) is the owner's call: say it in the progress line and the
  report; the default profile is the owner's choice.
- `send_message` cannot reach a running child (`still running ... wait with task_output`): put
  every instruction in the brief up front.

## `read_gate::*` red at random in the full harness binary (2026-11-26, O.M6 phase 2)
- Symptom: `cargo test -p harness --test all` failed one `read_gate::` test per run, a different
  one each time (`a_note_filed_under_another_key_changes_nothing`: `left: 2 right: 1` calls;
  `edit_callers_read_the_whole_text_ungated`); `-- read_gate::` alone was green; the base
  commit (stash) failed the same way.
- Root cause (confirmed): `tools::files::set_read_gate` installs one process-global gate; the
  tests serialize among themselves (`SERIAL`) but every other test of the binary that runs
  `read_files` in parallel also calls it, adding calls and getting the notes.
- Fix: `crates/harness/tests/read_gate.rs` `gate(root, notes)` records the test's repo; the
  closure ignores a call whose `cwd` is another dir (returns no notes, records nothing). Three
  full runs 567/567.
- Lesson: a test that installs process-global state must filter by its own temp dir, not only
  serialize with its siblings; the rest of the binary runs alongside it.

## `tools_agents::*` red at random once the orchestrator refused base3 children (2026-11-26, O.M7a)
- Symptom: `cargo test -p harness --test all` failed 3 `tools_agents::` tests (`an_agent_spawns_its_child_and_send_message_runs_it_again`,
  `a_spawned_child_reports_its_cwd_and_branch`, `an_agent_in_a_repo_without_a_cwd_is_refused_with_the_fix_and_leaves_no_folder`);
  `-- tools_agents::` alone was green.
- Root cause (confirmed): `cli::run_headless` set the process-global `agents::PARENT` to the run's agent;
  `policy_guard::the_headless_cli_exits_5_and_saves_the_warning` runs `--agent orchestrator`
  in-process, so parallel tests' base3 `agent` calls read the orchestrator as their parent and
  the new M7a rule (orchestrator delegates to a role or browser only) refused them.
- Fix: `agents::set_parent_for(agent, session_dir)` (cli); `parent_in(session_dir)` gives the
  default `base3` to a call of another session. Three full runs 567/567.
- Lesson: same as the `read_gate` entry above: process-global state set by a code path that tests
  run in-process gets a key (session dir, cwd) so another test's calls do not read it.

## Real-model orchestrator run: every child report attested `no report` (2026-11-27, O.M7 S11.281)
- Symptom: S11.281 on GLM-5.3-Flash passed, but every attestation read `status missing ... no
  report: the final answer has no SAENGHARNESS_REPORT line` though the line was in each result; the
  orchestrator called it a "parser false alarm" and accepted on `override_reason` (runs 1-2).
- Root cause (confirmed, stderr `brief: report unreadable ... invalid type: string "E2", expected
  a sequence` / `integer 23, expected a string`): `ChildReport` was strict typed serde; a real model
  writes one-id lists as strings, `notes` as a list, `lines: 23`, `"evidence": "E2,E3"`.
  `parse_report` errors downgrade to WARN + "attested as no report", so nothing failed loudly.
- Fix: lenient deserializers on `ChildReport`/`Met`/`Modified`/`Defect` (`one_or_many`,
  `evidence_ids`, `text_or_lines`, `text_or_list`, `text_or_number` in `harness/src/brief.rs`);
  the smoke asserts >=1 parsed report. Run 3: `R1 pass, mismatches 0`, plain accept.
- Lesson: scripted-provider smokes only send the shapes the test author wrote; a schema a model
  fills needs one real-model run before it is trusted. Grep the child's stderr for `unreadable`
  when an attestation says `missing`.

## `write::set` dropped the comment lines above a rewritten key (2026-11-27, S10.4)
- Symptom: S10.4 `embedded lines missing from the created config`: every `# ...` line above
  `[craft]` / `[rea]` / `[computer]` / `[rust_anything] command` gone after the first boot.
- Root cause (confirmed, `config_profiles::set_keeps_the_comment_lines_above_the_key` red then
  green): those lines are the key's decor in `toml_edit`; `Table::insert` on an existing key calls
  `key_mut().fmt()`, which resets it. `repair::set_value` copied only the value's decor.
- Fix: `repair::set_value` replaces the item through `get_mut` in place; `insert` only for a new
  key (`crates/common/src/config/repair.rs`).
- Lesson: with `toml_edit`, edit an existing key's item in place; `insert`/`insert_formatted`
  rewrite the key. A smoke that diffs a whole file catches what a value-only unit test misses.

## Stale smokes after a deliberate change (2026-11-27, M7 close)
- S11.94 / S11.157 / S11.135 red in the sweep with the code right: a prompt reworded by the owner
  (`64118a1`), a ✖ every bot message carries, a migration step the installed db is past. Before
  fixing a red smoke, `git log -S '<asserted text>'` the asserted string and read the commit.
- A smoke that replays a migration on the installed db must run the step text itself
  (`bot::MIGRATIONS.steps`); `store::open` skips every step at or below the db's version.

## `cargo xtask smoke` sweep hung 20 min on a leaked Notepad (2026-11-27, M7 close)
- Symptom: `smoke --through M11` printed `smoke: cargo test ... smoke_tool_computer::...` and no
  row line for 20 min; `xtask.exe` had no child process left, CPU idle.
- Root cause (confirmed: killing it un-stuck the run at once, S11.151 then printed FAILED
  `No window with window_id ... exists`): S11.151 spawns `notepad.exe` and kills it only on its
  last line, so the failed assert leaked the Notepad, which inherited the test's stdout pipe;
  `util::cargo_merged` reads to EOF, and EOF waits for every holder of the pipe.
- Fix: by hand that run (`taskkill //PID <pid> //F`, the orphan whose parent pid no longer exists,
  started at the group's `smoke:` line). In code 2026-11-27: `tests/smoke_tool_computer.rs`
  `notepad()` spawns with stdin/stdout/stderr `Stdio::null()` (never holds the pipe) and returns a
  `Kill(pid)` guard that taskkills on drop, also while a failed assert unwinds (Character Map
  already had one); `a_failed_assert_still_kills_the_notepad` checks it (guard disabled: red).
- Rule: a smoke that spawns a GUI or long-lived process nulls its stdio and holds it in a drop
  guard; a trailing `child.kill()` is skipped by any failed assert above it.
- Lesson: a sweep stalled with no child under `xtask.exe` = an orphan holding the pipe; list
  processes started at the stalled group's time (`Get-CimInstance Win32_Process`, `CreationDate`).
- Same run: S11.72, S11.99, S10.15 (`smoke_xtask_runner`) FAIL inside a sweep with `cannot remove
  (another smoke running?) ...smoke-runner\xtask.exe` by design (the sweep is that other smoke);
  run them alone. S11.65 FAILED with `2 passed` printed: its cargo run held two tests and the
  row's `ok` line went missing in the merged output (passed alone 2026-11-27); suspected the
  inner `cargo test` output interleaving with libtest's `test <name> ... ` prefix, not confirmed.

## No-parameter tool failed on empty arguments (2026-11-27)

- Symptom: every `merge_main` call (schema `{"type":"object","properties":{}}`) failed with `Invalid parameters for merge_main: expected the tool arguments to be an object, but received a string. Parsing as JSON failed: EOF while parsing a value at line 1 column 0`.
- Root cause (confirmed, `crates/harness/src/run.rs` `dispatch`): the model sends `call.arguments` = `""` (or whitespace) for a tool with no parameters; `serde_json::from_str("")` is an EOF error.
- Fix: empty / whitespace-only arguments become `{}` before parsing (an empty string is never cut-off JSON, so also when `capped`); logs `op=tool.args tool=<name> coerced=empty_to_object`. Tools with required keys still reject `{}` later. Test `agent_loop::empty_arguments_run_a_no_parameter_tool_with_an_empty_object` (red with the EOF text before the fix).
- Lesson: an argument-less call arrives as an empty string, not `{}`; normalize it at the one dispatch point.

## Role skill text red on main: a numbered `Never` step (2026-11-28)

- Symptom: `cargo test -p harness --lib roles` failed `roles::tests::role_and_specialty_skills_hold_method_only` with `role-orchestrator ... prohibition (a rule without a guard): Never merge or push to `main`/`master` with a shell command:`; red on main since `5371e0b` (2026-11-27), found by two W2/W3 coders who could not fix it (out of scope).
- Root cause (confirmed, `crates/harness/src/roles.rs` `method_issues`): any bullet or numbered step of a role or specialty skill that starts with `Never`/`Do not` counts as a rule, and a rule belongs in `assets/roles/<role>.md` with its guard tag.
- Fix: reworded step 3 of `assets/skills/role-orchestrator/SKILL.md` `## Shell and git` to "`merge_main` is the only way into `main`/`master` (no shell command merges or pushes there)"; the guard text stays in `assets/roles/orchestrator.md`.
- Lesson: a skill edit runs `cargo test -p harness --lib roles` before its commit; write a skill step as what to do, never as a leading `Never`/`Do not`.

## Merged child worktrees and branches piled up; `git branch -d` from main refused (2026-11-28)

- Symptom: after an orchestrator task, 14 merged child worktrees and branches stayed in `C:/1/_Rust/saengharness-wt/`. The orchestrator's `git worktree remove ...; git branch -d <child>` from the main checkout was refused as policy strike 1 (`run_terminal_command on main (class: vcs)`, `paths: ["main"]`). A new integration worktree also appeared on a question-only turn.
- Root cause (confirmed):
  - `crates/common/src/rule_hook/r7.rs:851-855` reads a lone branch name plus a destructive flag as "the current branch", so `-d <child>` on main counts as deleting main.
  - No tool removes a child's worktree: neither `merge_branch` nor `notebook close` does, and `merge_main` removes the integration worktree only.
  - `phase::on_owner_turn_in` (`crates/bot/src/orchestrator/phase.rs:149`) creates `<repo>-wt/<ts>` on every owner message to an idle task.
  - A task that never hands over (deleted thread) leaks its worktree, because `remove_empty_integration` runs only on handover.
- Fix: on the owner's order, the orchestrator removed the 15 merged clean worktrees in a later turn with plain `git worktree remove` + `git branch -d`. It ran them from its integration worktree, not from main, so the guard allowed them. Design for automatic cleanup: [worktree-lifecycle](designs/worktree-lifecycle.md).
- Lesson: check `git worktree list` at every handover and name leftovers. The r7 fix landed in `ac8d1d1` (2026-11-28): `git branch -d <child>` from main is allowed now.

## Orchestrator recreated its deleted integration branch with `update-ref`: strike 1, quarantine (2026-11-29)

- Symptom: `agent {cwd: "new"}` refused with `fatal: 'HEAD' is not a valid branch name`. In the integration worktree, `git status` showed all 4513 tracked files staged-added: HEAD was unborn because branch `2026-11-28-215642` was gone while its worktree stayed. The orchestrator ran `git update-ref refs/heads/2026-11-28-215642 a072781 0000000000000000000000000000000000000000` (create-only; the old tip came from `.git/worktrees/<name>/logs/HEAD`). The tree came back clean, but the guard answered `POLICY VIOLATION — strike 1 of 3 ... restore failed, the thread is quarantined`.
- Root cause (confirmed):
  - Another session's reviewer deleted the branch with its turn-end `restore_refs` (`update-ref -d` on a ref added after that reviewer started; see the CG.6 entry on this page).
  - The shell guard judges a command by its tree diff. Re-attaching HEAD turned 4513 staged-added paths back to clean, so the guard counted it as a write to source, test and build files.
- Fix: no code change. The recreated ref stayed (branch at `a072781`, tree clean), the owner resumed the thread, and the work continued.
- Lesson:
  - An orchestrator whose integration worktree has an unborn HEAD never repairs it through the shell. `update-ref`, `checkout` and `reset` all count as writes. Stop and ask the owner with a gate that names the branch, its old tip and the one command.
  - Other LLM sessions share this repo: from the orchestrator shell, run read-only git only.
  - The same deletion left `2026-11-28-214846` (this thread's first-turn integration worktree) with no branch. Removing it needs `--force`, so that is the owner's call.

## A running child's ref guard reverted local `main` after a merge, twice (2026-11-29)

- Symptom: local `refs/heads/main` went back to `259380d` seconds after two main merges: `a0fe3a7` (10:50:16, branch `2026-11-29-104729`) and `a18916e` (12:54:29, `merge_main`, pushed). The reflog entry has an empty message: `259380d main@{2026-11-29 12:54:57 +0700}: `. The main checkout's index kept the merged tree, so `git status --short` listed the merged files as staged `M`: 2 docs after 10:50, 35 paths after 12:54. The 10:50 residue looked like the owner's own staged work and blocked `merge_main` twice.
  - `origin/main` stayed at `a18916e` after the 12:54 revert.
  - After the 10:50 revert, a `fetch` at 11:25 logged `forced-update` of `origin/main` back to `259380d`; who pushed it is unknown.
- Root cause (confirmed for the local ref): another session's coder had a shell command running while `main` moved: coder-wn1 at 10:50:23, coder-wn2 at 12:54:57. Its layer 5 ref check (`harness::shell_guard::ref_violation`) saw `refs/heads/main` change. `outside_reason` never excuses `main`/`master` (D1, `crates/harness/src/shell_guard.rs` ~L461), so `git::restore_refs` set `main` back to the child's pre-command tip and logged a soft strike: `agents/<coder>/orchestrator/soft_blocks.jsonl` holds `"paths":["refs/heads/main"],"layer":5,"restored":true`.
- Fix (2026-11-29, MM.7, [design](designs/main-move-adoption.md); corrected from "none in code yet"):
  - Layer 5 keeps a `main`/`master` fast-forward whose new tip equals `refs/remotes/<r>/<main>` (reason `main_pushed`, checked before the command-name check; `shell_guard/git.rs::main_pushed`). Covers the 12:54 case.
  - `merge_main` reads local `main` after its push and CAS-moves a moved-back `main` forward again (`main_check = restored`; `tools/merge.rs::check_main`). Covers the 10:50 case: the revert came before the push ended, so `origin/main` still held the old tip and `main_pushed` alone would not excuse it.
  - `cargo xtask merge` got the same post-push check later that day (`xtask/src/merge.rs::check_main`; corrected from "Not covered").
- Recovery (owner, main checkout): `git update-ref refs/heads/main <merged sha> <reverted sha>`, a fast-forward back to `origin/main`. Then drop the staged residue only after `git diff --cached --quiet <commit> -- <paths>` proves it equals a commit that lives on a branch (here `c2094b76` on `2026-11-29-104729`).
- Lesson:
  - Staged files in the main checkout that nobody claims: before calling them owner work, compare them with the last `main` reflog entries. An empty-message entry right after a merge is this revert.
  - After `merge_main` or `cargo xtask merge`, check that `git rev-parse main` equals the merge head.
  - A guard that undoes moves must know which moves are not the child's. Use durable evidence that is not the child's (a pushed remote-tracking tip), and have the mover check its own result afterwards.

## Orchestrator moved the integration branch under a running reviewer, twice (2026-11-28)

- Symptom: a read-only reviewer runs in the orchestrator's own tree (the integration worktree). Each time the orchestrator changed that tree mid-review, the reviewer got a strike and its review was lost.
  - (1) `merge_branch` of P1 during reviewer-wl2: layer 4, quarantine. The restore wrote the pre-merge `r7.rs` and `rule_hook_r7.rs` into the tree and index while `HEAD` kept the merge. The owner restored them by hand.
  - (2) A docs `git commit` + `merge_branch` of P7 + `git branch -d` of the merged child during reviewer-wl4: layer 5 HEAD guard. The integration branch was reset to its pre-review tip `2beeb79`, and the deleted child branch was recreated.
- Root cause (confirmed): the child's turn-end diff and ref check judge every tree and ref change since its start as its own. A read-only child has no worktree of its own, so its baseline is the orchestrator's tree. The running bot is a pre-fix build, without P3's `merge_branch` running-child refusal or P7's `deleted_merged`. Neither covers the orchestrator's own shell `git commit` anyway.
- Fix: process only for now. Recovery is in the integration tree: commit the staged docs again, and route the lost P7 merge through P4's coder branch (`git merge` of the child branch).
- Lesson: while any reviewer or scout runs (`task_output` not yet returned), make no commit, merge or branch delete in the integration tree. Wait for every read-only child first, then commit and merge.

## Orchestrator silent 60 min: hash-object pipe deadlock after a deleted worktree branch (2026-11-28, CG.6)

- Symptom: `watch: trip condition=silent ms=3600630`; harness child `git.exe hash-object -w --no-filters --stdin-paths` alive at ~0 CPU. Before it: a reviewer's `turn_end` strike `paths: ["refs/heads/2026-11-28-215642"], restored: true`, then `agent: worktree not created ... fatal: 'HEAD' is not a valid branch name`.
- Root cause (confirmed, both reproduced in `crates/harness/tests/shell_guard.rs`):
  - Trigger: with `judge_all` set, `ref_violation(command: None)` judged every changed ref, so `restore_refs` ran `update-ref -d` on a branch another session had just created with `git worktree add -b`. That worktree's HEAD became unborn, and all 4513 tracked files showed as staged-added.
  - Hang: `git::git_bytes` did `write_all(stdin)` before `wait_with_output()`. hash-object prints 41 bytes per path; once stdout filled the pipe buffer, git blocked on stdout and the harness blocked on stdin. There is no timeout.
- Fix: `git_bytes` now feeds stdin from a scoped thread while `wait_with_output` drains the output. At turn end, `ref_violation` excuses `other_worktree` (WARN, kept). `main`/`master` stay judged.
- Lesson: never `write_all` a child's stdin and then read its stdout on the same thread. Feed stdin from another thread. A guard that restores shared refs must exclude refs that another worktree checks out.

## Sub-agent `Failed("exit code 5")`: a child's second scope strike (2026-11-29)

- Symptom: live card / log `progress: sub-agent finished agent=coder-f1 outcome=Failed("exit code 5")`; just before it, ERROR `guard: circuit open cause=strike_limit role=coder strike=2 of=2`.
- Root cause (confirmed, job `6cbb6e83`): exit 5 = `harness::cli::EXIT_POLICY_VIOLATION` (`Output::PolicyViolation`), not a crash or a build failure. A role child gets `CHILD_STRIKES` = 2: strike 1 is soft (the child goes on), strike 2 is hard and ends its turn. Here strike 1 = a `git init` scratch repo under `spikes/` (class `vcs`, branch path); strike 2 = a shell redirect `git diff ... > .tmp_d.txt` in the worktree root (class `plain_text`, outside `files.write`; the guard restored it).
- Where to look: `<data>/sessions/<thread>/agents/<child>/events.jsonl`, `"type":"policy_violation"` lines (`tool`, `paths`, `classes`, `layer`, `strike`). The caller's agent result reads `status: policy_violation`; `send_message` to that child is refused after strike 2.
- Fix: none in code (the guard works as designed). Brief the work again, to a new child or the same item, with scratch output kept in a pipe or a variable.
- Lesson: a child never writes a scratch file (`> .tmp`, `tee`, `git init`) in its worktree outside `files.write`. Pipe the output, or keep it in a shell variable. Briefs for fixture or measurement work say so.
- Corrected 2026-11-29 (owner answer A, [design](designs/child-strikes-config.md)), then raised by the strike floor 7 (2026-12-02, [design](designs/orchestrator-open-shell.md) D1): the child limit is no longer `CHILD_STRIKES` 2. It is `[orchestrator] child_strikes` (default 7, was 5; env `SAENGHARNESS_POLICY_CHILD_STRIKES`, 7..=100, a lower value reads as 7): strikes 1-6 are soft, strike 7 ends the turn (exit 5); quarantine, evasion, a repeated turn-end catch and `soft_block = false` still end it at the first refusal. `send_message` is refused at `strikes >= child_strikes`. The live card shows each block as a line `blocked 'tool' paths (classes) · strike n/of`. A child repeating an unchanged `write_todos` list: see [harness](harness.md) (child cap 12, top level 6).

## Read-only reviewer charged with the orchestrator's own edit (2026-11-29)

- Symptom: a `read_only` reviewer running in the orchestrator's working tree got `POLICY_VIOLATION ... <file> restored ... strike 1` on a plain `cargo test`; the orchestrator's edit to that file vanished (`git status` clean).
- Root cause (confirmed by the restored file): the reviewer's shell guard diffs the tree before and after its command; the orchestrator edited that file while the command ran, so the change was judged the reviewer's, refused and restored.
- Fix: none in code. The orchestrator redid the edit and ran the reviewer's tests itself in the child worktree.
- Lesson: while a read-only child runs in your tree, do not edit files there; wait for it, or point it at a child worktree (`cd <worktree>` in its verify commands) and keep your own edits until it returns.

## Clippy on harness tests hid lints behind a dependency crate (2026-11-29)

- Symptom: `cargo clippy -p harness --tests -- -D warnings` stopped at `crates/common/src/clock.rs:9` (`map_or_identity`, toolchain 1.100.0), so it showed 1 error. `--no-deps` showed 12 `needless_borrow` errors in `tools/merge.rs` `land`. Once those were fixed, 2 more test lints appeared (`expect_fun_call` in `tests/system_prompt.rs`, `needless_range_loop` in `tests/tools_session.rs`), then 7 `await_holding_lock` errors in `tests/merge.rs` and `tests/notebook.rs`.
- Root cause (confirmed): clippy with `-D warnings` stops at the first crate that fails to compile. Errors in `harness` lib, then in `harness` tests, only show once the earlier crate passes.
- Fix (commit `3c3ffee8`, lint-only):
  - `unwrap_or(Duration::ZERO)`.
  - Plain `main_dir` / `main_branch` / `head` instead of `&` on an existing reference.
  - A `panic!` closure and slice `zip` loops in the two tests.
  - Per-test-fn `#[allow(clippy::await_holding_lock, reason = ...)]`. `cleanup_lock()` / `APPROVAL_ENV` serialize tests that share process-wide env on purpose, and each `#[tokio::test]` has its own runtime.
- Verify: `cargo clippy -p harness --tests -- -D warnings` exits 0; `cargo test -p common clock` 3 passed; `cargo test -p harness --test all merge` 51 passed, 2 ignored.
- Lesson: to count the real lint debt, run clippy per crate with `--no-deps` and iterate until the full command exits 0. Never quote a count from the first run.

## Full run on main red from stale assertions and parent-process leaks (2026-12-04, after the CLAUDE_MEM alias removal)

- Symptom: `cargo xtask test --all` on `main` exited 1 with 3 failures, none caused by the change under test.
- `lead_contract::contract_paths_use_the_app_package` (confirmed): the provenance cleanup (`6029765`) reworded the `LEAD_CONTRACT` example (`app/dispatch.py and app/bot_core.py` to `src/dispatch.rs and src/lifecycle.rs`) but not the test assertion. Lesson: a string-reword commit greps the tests for the old string. The test dies with `!lead` ([remove-lead](designs/remove-lead.md)).
- `tools_agents::brief_keys_are_schema_properties_and_nested_brief_is_an_alias` (confirmed; the first text of this entry said suspected, corrected): green alone and as `tools_agents::`, red in the full `-p harness --test all` run; the process-global `agents::PARENT` leaks an `orchestrator` parent so `tools::all` returns `OrchestratorAgentTool`, whose `aliases()` was empty (trait default). Real bug too: `run.rs` passes `tool.aliases()` to `unrecognized_keys`, so a nested `brief` sent to an orchestrator's `agent` was rejected as an unrecognized key. Fix: `OrchestratorAgentTool::aliases()` returns `&["brief"]` in `crates/harness/src/tools/agents.rs`; new PARENT-independent test `tools_agents::the_orchestrator_agent_accepts_the_nested_brief_alias` (failed before with `[]`, passes after). `cargo test -p harness --test all`: 925 passed, 0 failed. Lesson: a `Tool` wrapper that clones another tool's `def()` must also forward `aliases()`.
- `diag_cli::procs_flags_a_marked_child_and_clears_when_it_ends` (confirmed): run from inside a Saengharness-hosted shell the real bot is an ancestor of the test child, so `diag procs` prints `All clear` (exit 0, expected 1). Run it outside the bot.

## Dead-code scan with `shrink-anything` 0.1.3 (2026-12-04)

- Command: `shrink-anything scan --app --all` (read-only). Without `--app` a `lib.rs` makes Rust a library and every unused `pub` item is held back. Put `vendors/` and `assets/` in a temporary root `.ignore` first (it skips `vendor`, not `vendors`); delete the file after.
- False positive (confirmed): it reported `out::Error::is_rate_limited` dead while `crates/bot/src/out/edit_queue.rs` calls it. Cause: `SKIP_DIRS` in its `src/walk.rs` skips every directory named `out`, so `crates/bot/src/out/*.rs` is never read. `git grep -nw <name>` each candidate before deleting it.
- Not reported (confirmed): code only tests call, since a mention in a test counts as a use; see the next section.
- `SubagentTool` (`src/harness_builtins.rs`) is listed but kept on purpose (its doc comment). `shrink-anything cut` has no per-item exclude: delete by hand instead.
- Removed 2026-12-04: 9 unused `pub` items in `bot` / `memory` and the `grep-matcher` dependency of `harness`. Check: `cargo check --workspace --all-targets`.

## Production code only tests call (2026-12-04)

- Symptom: `pub` items in `crates/*/src` whose only callers are tests. `rustc` (`dead_code`) and `shrink-anything` both stay silent: `pub` in a lib crate counts as used, and so does a test mention.
- Method: `rustup component add rust-analyzer`, `rust-analyzer scip . --output index.scip` (writes a symbol index, outside the repo), then reachability from every `main`, build script and module-level reference, test code excluded. Found 247 items, about 3,200 lines.
- False positives to rule out by hand (confirmed): `{NAME}` format captures, inactive `cfg` code and macro input carry no symbol in the index; a trait method is reached through its trait, not its own name. `git grep -nw <name> -- 'crates/*.rs' 'src/*.rs' 'xtask/*.rs'` each item; the pathspec `crates/*/src` matches nothing.
- Removed on the owner's order: `session/prompt_file.rs`, `watch/partial.rs`, 5 items in `session.rs`, 9 in `memory` (`store.rs`, `curated.rs`), 9 single functions or constants in `bot` / `harness`, the `model_plan` account hook that only `Accounts::model_allowed` read, and the `shlex` dependency of `xtask`.
- Lesson: no caller is not proof of dead code. Read the doc page first: some items are documented as wired and are not (`SessionLimit::note_thread_repo`, `session::preserve_job_logs`), so the missing call is the bug. Others are kept on purpose (retired agy code, [agy](agy.md)). When a deleted duplicate had the only test of the rule, point that test at the live function (`claude::profile::model_allowed`).
- Check after the cut: `cargo check --workspace --all-targets`, then the tests of every touched module. A short name (`curated::parse`) hid a caller in `curated_vectors.rs` from the grep, and `i18n.rs` asserts texts by array index, so dropping one entry shifts the rest.

## First commit of a fresh history into an empty remote (2026-12-04)

- Symptom: a root commit has no normal way onto `main`: `check-branch` rejects a direct commit, `check-push` rejects a non-merge commit, and a merge into an unborn `main` is a fast-forward.
- Root cause (confirmed, `push_verdicts` in `xtask/src/check_branch.rs`): for a remote without `main` the checked range is `<local> --not --remotes`, so a commit already on a pushed work branch is not a direct commit.
- Fix: `git init -b <YYYY-MM-DD-HHMMSS>`, `git config core.hooksPath .githooks`, the commit address ([check-author](dev-scripts.md#check-author)), stage, commit (the whole gate runs, about 1 minute for 913 `.rs` files), `git push -u origin <branch>`, `git branch main`, `git push -u origin main`, make `main` the GitHub default branch (the first pushed branch takes that place), then delete the work branch.
- Gotcha: on Windows `git add` stages the hooks as 100644: `git update-index --chmod=+x .githooks/pre-commit .githooks/pre-push`.
- Gotcha: GitHub push protection (`GH013 ... Push cannot contain secrets`) rejects a token-shaped literal even when it is a made-up test value (`crates/common/tests/redact_scrub.rs`, Discord shape). Prove it is fake, then build it at run time: `format!("<prefix>{}", "g".repeat(27))`.
- Gotcha: moving the old `.git` away failed with `Access to the path ... is denied` (suspected: a file watcher holds it). Copy it, compare the copy (SHA-256 per file, `git fsck`), then delete the original.
- Gotcha: with the remote branch gone `git branch -d` refuses a branch that is merged. Prove it with `git merge-base --is-ancestor <branch> main`, then `-D`.
- Gotcha: a later commit that scrubs a file does not scrub the history. Scrub first, then make the single commit; what was public once counts as seen, deleted repo or not.
- Gotcha: rulesets, and every commit id quoted in the docs, are gone with the old repo ([check-branch](dev-scripts.md#check-branch), `AGENTS.md` Git).
- Lesson: the first commit needs no skipped hook. `git write-tree` must print the same id in the old repo and the new one (contents, names and modes all equal); scan for secrets before a push to a public repo. Match e-mail addresses on every domain: a scan for gmail / hotmail only missed two work addresses in `config.example.toml` (`config_migrate::the_example_names_no_person` guards that file now).

## Personal data out of a repo that goes public (2026-12-04)

- Scope: 40 Discord ids, e-mail addresses, home IPs, and names of colleagues, work projects and other repos sat in docs, tests, comments and `config.example.toml`.
- Decisions: a thread keeps one alias across files (`TH01`...), so entries about the same thread still match; the allowed commit address is compared by SHA-256 ([check-author](dev-scripts.md#check-author)); example values use `example.com`; personal defaults in `config.example.toml` are blank.
- Method: one script that swaps exact strings and asserts each occurs the expected number of times, then a second scan with wider patterns than the first: e-mail on any domain, 17-20 digit ids, private and public IPs, user folders, phone numbers, machine names, organisation URLs.
- Gotcha (confirmed): the alias prefix `T` clashed with test-case tags (`T11` in `crates/bot/tests/daily_work.rs`). `git grep` the new prefix first; `TH` was free.
- Gotcha (confirmed): tests relied on the personal defaults. Set the value in the test rig (`AZDO_AUTO_CREATOR` in `daily_work.rs`, `smoke_work.rs`).
- Behaviour change: an `auto_creator` left blank means a card from anyone ([daily-work](daily-work.md)). A config made from the new example must set it; an existing `config.toml` keeps its value.
- Lesson: `config_migrate::the_example_names_no_person` guards the example file only. For any other file the rule in `AGENTS.md` (Boundaries) is the guard.

## `install.cmd`: `[X] config not found` for a folder that no longer exists (2026-12-04)

- Symptom: `[X] config not found: <old clone>\config.toml`, `Install FAILED`, although the script holds no such path.
- Root cause (confirmed in code; inferred for the owner's machine): `%LOCALAPPDATA%\Saengharness\install-last.json` keeps the full path of the config chosen in an earlier run, and the 5 s timeout replays it after the clone was renamed or moved.
- Fix: `install.ps1` ignores a saved config file that is gone and goes on ([install](dev-scripts.md#install) step 0); only a `-Config` passed by hand still fails. Smoke S10.38. With an older `install.ps1`: press `2` (start over).
- Same change: the install no longer deletes `target\`, which made every install a cold build.
- Lesson: an absolute path kept in a state file is a hint. Check that it still exists before using it, and say what was ignored.

## Rewriting commit authors: `rebase --exec` fails `check-branch` (2026-12-04)

- Symptom: `git push` of a work branch refused with `GH007: Your push would publish a private email address`. Then `git rebase --rebase-merges origin/main --exec "git commit --amend --no-edit --reset-author"` stopped at the first commit: `check-branch: detached HEAD; commit on a YYYY-MM-DD-HHMMSS branch`.
- Root cause (confirmed): the clone had no repo-local `user.email` or `core.hooksPath`, so the commits took the global address and `check-author` never ran. During a rebase HEAD is detached, and the pre-commit gate (`check-branch`, `xtask/src/check_branch.rs`) refuses every commit made there, the `--exec` amend included.
- Fix: `git config user.email <owner noreply>` and `git config core.hooksPath .githooks` ([git-hooks](dev-scripts.md#git-hooks)), `git rebase --abort`. Then make a fresh branch from `origin/main` in its own worktree and, for each commit to keep, run `git cherry-pick <sha>` and `git commit --amend --no-edit --reset-author` while on that branch. The gate runs on each commit. Drop merge commits and any commit/revert pair. Check that `git diff --stat <old branch> HEAD` is empty and that `git log --format='%ae %ce' origin/main..HEAD` shows only the noreply address.
- Gotcha: the gate may refuse a commit that only makes sense together with the next one. Squash that pair.
- Lesson: set `user.email` and `core.hooksPath` before the first commit in every new clone. Never rewrite authors with a rebase on this repo.

## Orchestrator: `cargo xtask merge` in the main checkout trips the HEAD guard (2026-12-05)

- Symptom: the orchestrator ran `cargo xtask merge <branch>` in the main checkout; the merge succeeded (main pushed, branch and worktrees removed), then the turn stopped with `POLICY_VIOLATION ... HEAD guard ... restore failed, the thread is quarantined` on the merged `crates/**` files.
- Root cause (confirmed): the shell guard counts every source/test file a command changes in any checkout as an orchestrator write; a merge into `main` rewrites those files in the main checkout. The first `xtask merge` of the same session passed only because the guard judged the orchestrator's own worktree.
- Fix: nothing to undo (main == origin/main, tree clean). Route the owner's merge order through `merge_main`, or have the owner run `cargo xtask merge` by hand.
- Lesson: the orchestrator never runs a command that rewrites tracked code in another checkout, merges included.

## Coder brief: a directory entry in `files.write` does not cover the files under it (2026-12-05)

- Symptom: GK1 coder (grok ACP) got `tests/fixtures/grok_acp/` in `files.write`, yet both a shell write and the Write tool on `tests/fixtures/grok_acp/*.jsonl` were refused (two strikes); recordings ended up inline in `crates/bot/tests/grok_acp.rs`.
- Root cause (suspected): the write-scope guard matches globs, so a bare directory path with a trailing `/` matches no file inside it.
- Fix: none yet; the recordings stay inline (deviation in `docs/designs/grok-cli-backend.md`).
- Lesson: give a coder a glob (`tests/fixtures/<dir>/**`), never a bare directory, in `files.write`.

## install: `last_embedded` blind to cargo 1.100 build layout (2026-12-06)

- Symptom: every `cargo xtask install` logged `embed: touched ...crates\common\build.rs so the build embeds the root config` and rebuilt common, bot, memory, harness, saengharness (~2 min), config unchanged.
- Root cause (confirmed): `last_embedded` (`xtask/src/install.rs`) only scanned `target/release/build/common-<hash>/out`; cargo 1.100 writes `target/release/build/common/<hash>/out`, so it always returned `None`.
- Fix: scan both layouts, newest `embedded_config.rs` wins; test `prepare_root` covers the new layout.
- Lesson: a toolchain bump can move `target/` internals; path scans of cargo's build dir must accept every layout and be tested against the pinned toolchain's real one.

## Orchestrator: deleting merged temp branches (2026-12-06)

- Symptom: `origin` kept 6 `YYYY-MM-DD-HHMMSS` branches after their merges; `merge_main` cleans only its own branch and the merged child worktrees.
- Fix: `git fetch --prune`, check each with `git merge-base --is-ancestor origin/<b> origin/main`, then `git push origin --delete <b>...`. The rule hook asks for a docs sync before any push, a delete push included.
- Lesson: after a handover, list `git branch -r | grep origin/20` and delete the merged ones in the same turn.

## agy `-p /usage` from Git Bash billed as a prompt (2026-12-06)

- Symptom: the spike `agy -p /usage --output-format json` run from Git Bash returned a model answer with `num_turns` 1 and 17,960 tokens billed, not the usage table.
- Root cause (confirmed): MSYS path conversion rewrote the `/usage` argument to `C:/Program Files/Git/usage`, so agy got a plain prompt.
- Fix: run it as `MSYS_NO_PATHCONV=1 agy -p /usage ...`, which returned `num_turns` 0 and 0 tokens. The bot passes `/usage` as a separate argv element with no shell, so it is not affected. `agy::usage` stops probing when `num_turns > 0`.
- Lesson: in Git Bash, any CLI argument that starts with `/` needs `MSYS_NO_PATHCONV=1`, or it turns into a Windows path.

## Non-harness backends cannot send files (2026-12-06)

- Symptom: an agy answer linked `[app-release.apk](file:///F:/...)` and a scratch PNG. Nothing was uploaded to Discord, and the `file:///` links show as dead text.
- Root cause (confirmed): only the harness parses `<send_file>`. agy, claude, codex and grok answers pass through `Backends::strip_followups` only, and their prompts never mention the marker. Also, the APK is 43 MB, while the cap is 8 MB and an unboosted Discord server takes about 10 MB.
- Fix (done 2026-12-06): `common::send_file` parser + `Backends::extract_files` (`backends.rs`, called from `strip_followups_in`, `agy_turn.rs`, `claude_env.rs`), prompt line in `jobs.rs`, tier cap, 413 handling and the LAN link route in `crates/bot/src/send_file.rs` / `jobs.rs` `post_sent_files`; see `docs/out.md#file-uploads`.
- Lesson: a feature added to the harness prompt or parser reaches no CLI backend. Check every backend path, `strip_followups` included.

## Orchestrator shell guard trips on a word inside a search pattern
- Symptom: a read-only grep whose regex held the d-word (`dep[l]oy`) returned
  `[NO_DECISION] key=shell:<that word>-...` and did not run; so did a `printf` whose text held it.
- Root cause (confirmed): `r7::DEPLOY_WORD` matches the word anywhere in the command text,
  including quoted patterns and data. It is documented as an accepted false positive.
- Fix: none in code. Use the Grep or file tools for such text, or write the word as `dep[l]oy`
  in a regex.
- Lesson: under `bypass_approval_wait` a kind hit never shows a card. Rephrase instead of retrying.
- Update 2026-12-07 (orchestrator-git-open): with `full_shell` on the orchestrator's hit now runs
  at once (INFO `decision=auto kind=shell:deploy`); the rephrase is still needed for child roles
  and with `full_shell` off.

## Reviewer grep for "no leftover text" exits 1: attestation counts the review unverified (2026-12-07)
- Symptom: W2 reviewer verdict pass, but the attestation said `mismatches: 1 -> counts as
  pass-unverified ... accept refused until a clean reviewer pass, or give override_reason`;
  `evidence exit 1: E2 backs B1 as met`.
- Root cause (confirmed): the evidence was a grep for contradicting leftovers; no match = exit 1,
  and the report check treats any non-zero evidence backing a met criterion as a mismatch
  ([orchestrator](orchestrator.md) "evidence exit 1").
- Fix: accepted with `override_reason` naming the empty grep.
- Lesson: write an absence check so success exits 0: `! grep -n <pat> <files>` or
  `grep -c <pat> <files> | grep -q ':0$'`, in both the coder and the reviewer acceptance.

## Parallel child worktrees left as `kept: in use` after merge (2026-12-07)
- Symptom: two coders ran in parallel; `merge_branch` of each returned `cleanup: kept: in use`, and
  handover listed both as `leftovers`. In the next turn `git branch -d` would refuse them, because
  local `main` lagged `origin/main`.
- Fix: `git merge-base --is-ancestor <b> origin/main`, `git status --porcelain` empty, then
  `git worktree remove <dir>` + `git branch -D <b>` (both run with `git -C <main checkout>`).
- Lesson: name each leftover at handover; check it against `origin/main`, not local `main`.
- 2026-12-07: `git branch -d` also refuses a branch whose upstream `origin/<b>` was deleted
  (`not yet merged to refs/remotes/origin/<b>`) even when merged to HEAD; after the
  `--is-ancestor origin/main` check, `-D` is safe.

## `cargo xtask test --all` failures that were stale tests, not product bugs (2026-12-07)
- `session_rules::main_payload_stays_in_budget_and_has_no_leanrea_block`: `backend_rules.md is
  21665 B, budget 21000 B`. Root cause (confirmed): `include_str!` of a CRLF checkout (`* text=auto`)
  counts one `\r` per line (~300 B), plus real growth. Fix: the test counts bytes without `\r`;
  `backend_rules.md` trimmed to 20,863 B. Lesson: a byte budget on a text asset counts LF bytes.
- `web_docs::every_source_that_mounts_a_route_is_scanned`: new routers (`keeper/api.rs`,
  `send_file.rs`) shipped without rows in `SOURCES`, `web_docs::ROUTES`, `docs/web-routes.md`,
  `docs/openapi.yaml`. Lesson: a new `.route(` updates all four in the same change.
- `tools_exec::bash::stdin_feeds_the_process_body_without_shell_quoting`: stdout `4` not `1` under a
  bot turn. Root cause (confirmed): `terminal.rs` `KEPT_ENV_VARS` keeps `SAENGHARNESS_KEEP_URL|TOKEN|EXE`
  through `scrub_env`; the test's grep did not exclude them. Lesson: a host-env test excludes every
  kept var; adding to `KEPT_ENV_VARS` updates that test.
- `diag_cli::smoke_agy_retries_a_capacity_error_once`: `no model x effort combo matches the filters`.
  Root cause (confirmed): hardcoded `gemini-3.8-flash`, dropped from `agy::profile::MODELS`. Fix: the
  test reads the id from `MODELS`. Lesson: tests name models from the live table, never a literal.
- Brief gotcha: root-package tests aggregate under `--test all` (`tests/diag_cli.rs` is a module);
  the `agent` tool refuses `--test diag_cli`.
- 2026-12-09, same pattern: `rollover::should_rollover_tokens`, `rollover::should_rollover_size_wins_over_pushed`
  (`left: None right: Some(Tokens)`) and `backends::claude_sdk_argv_carries_autocompact_flags_add_dir_and_mcp_config`
  (`left: Some("300000") right: Some("160000")`). Root cause (confirmed): the 2026-12-08 agy-rollover
  change raised `ROLLOVER_TOKENS_DEFAULT` 120k to 256k and `autocompact` 160000 to 300000 without
  touching the tests. Fix: tests use `ROLLOVER_TOKENS_DEFAULT` / `"300000"`. Lesson: a default change
  greps `crates/*/tests` for the old literal; assert against the exported constant.

## In-place commit on main refused: the harness shell scrubs `SAENGHARNESS_WORKSPACE` (2026-12-07)
- Symptom: in an in-place thread the orchestrator's `git commit` on `main` failed
  `check-branch: direct commit on main is not allowed; commit on a YYYY-MM-DD-HHMMSS branch, then merge it into main`.
  `env` in that shell listed only `SAENGHARNESS_KEEP_*`, `SAENGHARNESS_SCRATCH`.
- Root cause (confirmed by code): `bot::harness::orchestrator_env` sets `SAENGHARNESS_WORKSPACE=in_place` on
  the harness process, but `run_terminal_command` spawns with `env_clear()` + `terminal::scrub_env`, which drops
  every `SAENGHARNESS_` var outside `KEPT_ENV_VARS` (`crates/harness/src/tools/terminal.rs` ~710). The
  hook never sees the env, so the in-place exception ([check-branch](dev-scripts.md#check-branch)) cannot fire.
- Fix used: `git switch -c <YYYY-MM-DD-HHMMSS>`, commit and push there, then `cargo xtask merge <branch>`
  on the owner's order; switch the main checkout back to `main` before the merge. Not fixed in code: adding
  `SAENGHARNESS_WORKSPACE` to `KEPT_ENV_VARS` would let the hook pass; needs an owner decision.
- Fixed 2026-12-08 (owner decision): `common::rule_hook::WORKSPACE_ENV` is in `terminal::KEPT_ENV_VARS`; test
  `scrub_env_keeps_workspace_marker_but_drops_other_bot_vars` (`crates/harness/tests/tools_exec.rs`) keeps it and
  still drops `SAENGHARNESS_FOO`.
- Fixed 2026-12-10: shell passes `SAENGHARNESS_HOOK_IN_PLACE` instead of `SAENGHARNESS_WORKSPACE`, tests no longer need `env -u`
  (test renamed `scrub_env_drops_workspace_and_sets_hook_marker_when_in_place`).
- Lesson: in place, plan for the branch route; never set the env by hand to get past the hook.

## Tracked asset files changed tests that read the build-time embed (2026-12-07)
- Symptom: after `assets/system-prompts/*.md` were committed, `cargo xtask test --all` on main `388b30d`:
  `6567 passed, 7 failed`, all `bot/dashboard::*`, e.g. left `[.., "model", "sysprompt"]` right `[.., "model"]`.
- Root cause (confirmed): `crates/bot/build.rs` embeds every file in the dir; the dashboard adds the 📝 row
  when the list is non-empty. The tests were written while the dir held only `.gitkeep`; the filtered runs
  during the feature passed for the same reason.
- Fix (`9ed15a3`): `tests/dashboard.rs` `rig_with` sets `system_prompts::set_embedded_for_thread(Some(&[]))`;
  the 4 system prompt tests set `PROMPTS` after `rig_on`. `dashboard` 106 passed.
- Lesson: a test that reads a build-time embed pins its own list through the seam in the shared rig,
  never the real dir; rerun the touched filters after committing owner assets into an embedded dir.

## Agent `cargo xtask merge` in the main checkout: works now, switch back to `main` first (2026-12-07)
- Three merges ran clean from the in-place orchestrator shell (`388b30d`, `5759a76`, `91c5c46`): no HEAD-guard
  stop (the 2026-12-05 entry above is from the worktree mode, `full_shell` judged nothing here).
- Steps: `git switch main` (tree clean), `cargo xtask merge <branch>`; it rebases a branch behind
  `origin/main` itself (`rebased onto origin/main`), pushes main, deletes remote, worktree and local branch.

## Flaky under full-suite load: `common/worktree_gc::sweep_removes_old_merged_orphans_skips_young_and_keeps_unmerged` (2026-12-08)
- Symptom: `cargo xtask test --all` on main `91c5c46`: `6573 passed, 1 failed`; the sweep removed
  `young` along with `old` (`crates/common/tests/worktree_gc.rs:375`). Alone: `1 passed`.
- Root cause (suspected, not reproduced): the test sleeps 1.5 s, creates `young`, then sweeps with
  `min_age` 1 s against the worktree dir mtime (`worktree_gc::sweep_orphans` ~340). Under load more than
  1 s can pass between `add(young)` and the sweep, so `young` reads old.
- Open: widen the margin (larger `min_age` and sleeps) or set `young`'s mtime to the future; not done.
- Fixed 2026-12-08 (TODO FS2.1): test helper `set_dir_mtime` sets each worktree dir's mtime (Windows: open
  the dir with `FILE_FLAG_BACKUP_SEMANTICS` 0x02000000 + write-attributes 0x100 via `OpenOptionsExt`, then
  `File::set_modified`; std only, no `filetime`); old dirs 1 h ago, `young` 1 h ahead, `min_age` 600 s, no sleeps.
- Lesson: an age-threshold test sets mtimes explicitly; never rely on sleep gaps against a 1 s threshold.

## Error-webhook triage: ERROR that is an expected state, not a bug (2026-12-08)
- Rule used: ERROR = a failure that needs a fix; a known, harmless state (folder is not git, the call removed
  its own repo, model gave a bad path, shutdown) = INFO/WARN with `reason=` and `next=`. Check the guard first:
  the harness already did `git::toplevel` before snapshotting; the bot side did not.
- Non-git in-place repo (`F:\...` folders without `.git`): `orchestrator/phase.rs` `on_owner_turn_at` and
  `in_place_notice` ran `snapshot_tree` / `git status` blind -> 3 ERRORs per task + notice `committed: no`.
  Fix: `is_git_work_tree` check, INFO, notice says not a git repo ([orchestrator](orchestrator.md#workspace)).
- `policy: snapshot failed` at `after_call` with `fatal: not a git repository`: the command deleted its own
  worktree (`cargo xtask merge`). Fix: `!root.is_dir()` -> WARN `policy: after-call root gone` ([harness](harness.md)).
  A `git::toplevel` trigger broke an unrelated test; the plain dir check did not.
- `send_file.refused name=openapi.yaml reason=file does not exist` (claude backend): non-harness relative paths
  resolved against the session dir, not the repo. Fix: repo first, then session dir; WARN with `path` ([out](out.md)).
- Not bugs, kept ERROR: `Giving up after 3 stream recoveries` (provider errors hit the retry cap);
  `no Codex CLI login at ~\.codex\auth.json` (machine not signed in: `!codex login`).

## tokio `spawn_blocking` cancelled at shutdown panicked the memory queue (2026-12-08)
- Note (2026-12-10): the queue and observer were removed ([obs-marker](designs/obs-marker.md)); the lesson stands for any `spawn_blocking` task.
- Symptom: `panic: memory-feed: DB task cancelled: task N was cancelled` at `crates/memory/src/queue.rs:210`,
  then ERROR `memory-feed: row panicked`, right after `update: swapped` / `lifecycle: restart reason=update`.
- Root cause (confirmed from the log order): an observer reply landed after `boot: shutdown`; `Queue::db`'s
  `spawn_blocking` was cancelled by runtime shutdown (`JoinError::Cancelled`) and the arm did `panic!`.
- Fix: Cancelled arm logs INFO and awaits `std::future::pending()`; the row stays `running` and `Queue::open`
  resumes it as `pending`. Test `queue::db_task_cancelled_by_shutdown_does_not_panic` (polls `run_one` on a
  handle whose runtime is already shut down).
- Lesson: a `JoinError` that is not a panic only means shutdown (or our own abort); never `panic!` on it.

## Harness `shell_guard` tests from an orchestrator shell (2026-12-08)
- Same cause, whole suite (2026-12-10): `cargo xtask test --all` from an in-place thread = 59 failed;
  57 in `harness` (`merge`, `notebook`, `tools_agents`, `tools_worktree`, `shell_guard`, `brief`,
  `tools_exec::bash`) read the inherited `SAENGHARNESS_WORKSPACE=in_place`. Rerun
  `env -u SAENGHARNESS_WORKSPACE -u SAENGHARNESS_KEEP_EXE -u SAENGHARNESS_KEEP_URL -u SAENGHARNESS_KEEP_TOKEN -u SAENGHARNESS_SCRATCH cargo test -p harness --test all`:
  957 passed, 0 failed. The other 2: `common` `error_webhook_panic::location_is_the_app_frame_not_the_stdlib_frame`
  (red with a clean env too: the `📍` line names `core::result::Result::unwrap`, not
  `error_webhook_panic::parse_bad_json`; not diagnosed) and the known console live test (Windows Terminal entry above).
- `cargo test -p harness --test all shell_guard` with `SAENGHARNESS_WORKSPACE` / `SAENGHARNESS_ORCH_MAIN_ONLY`
  set (in-place or main-only thread) fails 2 unrelated tests: run it under
  `env -u SAENGHARNESS_WORKSPACE -u SAENGHARNESS_ORCH_MAIN_ONLY`.
  Fixed 2026-12-10: shell passes `SAENGHARNESS_HOOK_IN_PLACE` instead of `SAENGHARNESS_WORKSPACE`, tests no longer need `env -u` (for the workspace var; ORCH_MAIN_ONLY is still scrubbed from shell children).
- `shell_guard::a_background_unnamed_branch_move_is_struck_with_its_reflog_subject` failed once in the
  filtered run (`shell_guard.rs:1282`), passed alone and on rerun: suspected timing (polls a background
  ref move 200 x 100 ms). Not fixed.
- Fixed 2026-12-08 (TODO CL2): suspected cause = the background `git branch` finished before `after_call`
  snapshotted, so the call (not `turn_end`) judged it. The command now waits on a gate file in the session dir
  that the test writes after `after_call`. A gate file in the repo root is itself struck at turn end: keep it
  outside the tree. Lesson: a background-command test orders events with a gate file, never a poll loop.

## Coder child died on a Claude account session limit mid-edit (2026-12-09)
- `agent` returned `status: error` with `Claude account ... session limit (5 h)`; partial edits stayed
  uncommitted in the in-place tree. Fix: `send_message {to, kind: "resume"}` to the same agent; it read
  `git diff`, finished the brief. Lesson: never re-brief a new coder over half-done edits; resume.
- A child's full `cargo test -p <pkg>` red can be pre-existing: run the failing filter on clean `HEAD` in a
  throwaway `git worktree add ../saengharness-wt/<name> HEAD` (then `git worktree remove`) before blaming the change.

## `daily_work::a_failed_child_does_not_block_the_group_notice` red once in a full filtered run (2026-12-10, W21)
- Symptom: failed 1 of ~14 `cargo test -p bot --test all daily_work` runs; panic text not kept. Not
  reproduced since: 20/20 alone, 36/36 full filtered runs (15 serial, 6 at `--test-threads=48`,
  9 as 3 concurrent binaries, 5 at the end).
- Ruled out by reading: (a) background tasks: `approved_group` -> `approve` -> `join_background`
  (`daily_work.rs` `async fn approve`), and `work_now` joins too, so `run_approval` is done before
  the test edits the store; (b) double/zero notice: only `watch_reviews` (rows in `codes_review`)
  and `watch_waits` call `group_done_notice`; 43 leaves `codes_review` on the first poll, 42 is an
  approved-group row that `auto_groups` skips (`reason = "owner group"`); (c) `Work::say` ->
  `Out::send` -> `Fake::send` pushes synchronously, no queue; (d) i18n: the `daily_work` filter
  lists only `daily_work::` tests and none of them or `work.rs` calls `i18n::set/load/toggle`.
- Root cause (suspected, not confirmed): the setup is a real run (git subprocesses, reqwest calls
  to the per-test `FakeAzdo` TCP server, 3 immediate retries with `retry_unit = 0`). One full run
  leaves ~1700 sockets in `TIME_WAIT` on Windows; a transport or git error under load fails a step
  (`set_review` -> `fail`, row 43 `failed` instead of `codes_review`), and then the asserted
  `done` / one-notice never happens. The test's second `poll_at` only covers a failed re-read in
  the first poll, not a failed setup run.
- Fix: `approved_group` asserts rows 42 and 43 are `codes_review` after the run and prints the
  row plus every thread message (`r.texts()`); the test's own asserts print the row and texts too.
  Next time it fails, the message names the failing step. No product change (no race found).
- Lesson: a flaky test whose panic text was lost gets diagnostic asserts at its setup boundary
  first (state after each real step, with the posted warnings), not a guessed fix; keep the
  failing run's output.

## Push to `main` prints `Changes must be made through a pull request.` (2026-12-08)
- `git push origin main` from an in-place thread prints that remote line, yet the push lands
  (`3c1671c..7f91040 main -> main`): the owner's account bypasses the branch rule. Not an error; no PR needed.

## `store_migrations` flakes under parallel tests (2026-12-10)
- Symptom 1 (3 of 4 runs, then 8 of 8 after a first failed fix): `the_migrated_line_counts_the_rows_the_steps_rewrote`
  `assertion left == right failed: [] left: [] right: ["3", "2"]`; passes alone, fails with the other
  `store_migrations` tests (needs a sibling that opens a store).
- Root cause (confirmed by elimination: alone ok; `rebuild_interest_cache()` inside `with_default` did NOT fix it;
  a registered global dispatcher did): `tracing` callsites of `common::store` cache `Interest` process-wide. A
  sibling test thread reaching `store: migrated` first, with no global dispatcher and no scoped one on that thread,
  caches `Interest::never` for every thread. `with_default` registers only a thread-local dispatcher, which (with
  `has_just_one`) never rebuilds the cache.
- Fix (test only): the test first calls `tracing::subscriber::set_global_default(tracing_subscriber::registry())`
  (result ignored). A registered global dispatcher makes registrations ask more than the thread default, and
  its registration rebuilds callsites already cached as never. No production change.
- Symptom 2 (1 of 4 runs, not reproduced in 25 later runs): `two_connections_writing_at_once_both_succeed`
  unwrap on `store::open` of a fresh DB from two threads. Root cause CONFIRMED (corrected
  2026-12-10): the failing statement is `PRAGMA journal_mode=WAL` in `store::open` (temporary stderr probe per
  step, caught at run 20: `DIAG step=wal` then `database is locked`; pragmas and migrate were not the source).
  SQLite skips the busy handler on the read-to-write upgrade of the WAL switch, and the old `retry_busy`
  (3 runs, no sleep) burned all attempts within microseconds while the other connection still held the lock.
  Fix: the WAL switch loops with a growing sleep (5 ms steps, cap 100 ms) until `BUSY_TIMEOUT` has elapsed; WARN
  `op=store.open step=wal attempt error`, ERROR on final failure. Test
  `many_connections_first_open_at_once_all_succeed` (8 threads x 20 fresh DBs, ~1.4 s) guards it.
- Lesson: a test that asserts on captured `tracing` events in a binary with parallel tests must make sure a global
  dispatcher exists. Running `cargo test` from an agent shell with `SAENGHARNESS_*` env set fails 10 `rule_hook_r7`
  tests: scrub it (`env -u ...`) for the whole target.
  Fixed 2026-12-10: shell passes `SAENGHARNESS_HOOK_IN_PLACE` instead of `SAENGHARNESS_WORKSPACE`, tests no longer need `env -u` for it.

## `!work` thread showed every LLM reply twice (2026-12-10)
- Symptom: card thread `TH38` (`!work now`) posted `อ่านแล้ว จำกฎไว้แล้ว:...` twice at 17:23 and the
  implement summary twice at 17:53; log had two `out: job result delivery` lines per job
  (`26671b44`: 17:23:45 with `summary=true`, 17:23:49 `count=1 sent=1`).
- Root cause (confirmed): `Work::turn` runs the turn as a watched job (`card_job::start_watched`),
  and the job delivers its answer itself (`send_job_result`); `work.rs` then `say`-ed the same reply.
  The `say` dates from before work turns became jobs (2026-11-20).
- Fix (`e5245a6`): `Work::turn_posted` returns `(reply, posted)`; turn 0, implement and the gate
  answer loop `say` only when `posted` is false (fallback `host.run`). Test in `daily_work.rs`.
- `hook_fix_round` got the same fix 2026-12-10 (TODO WD1, test
  `a_job_path_hook_fix_reply_is_not_reposted_by_the_work_loop`).
- Lesson: before a caller posts a turn's reply, check whether the turn ran as a job; a job posts its
  own answer. Grep `self.say(.*reply` after any new `start_job` path.

## Read-only reviewer's shell write deleted the orchestrator's untracked doc (2026-12-10)
- Symptom: reviewer attestation `soft-blocked ... run_terminal_command on
  docs/designs/work-merge-conflict.md (class: docs)`; the orchestrator's new, untracked design doc
  was gone afterwards (`git status` clean).
- Root cause (confirmed): the guard restores a refused path to its pre-command state; an untracked
  file written by the orchestrator during the reviewer's command counts as the reviewer's write,
  and its restore = delete. Same mechanism as the 2026-11-29 lesson above, now for a new file.
- Fix: none in code; the doc was rewritten. Lesson: do not write files while a read-only child runs
  in the shared tree; write after `task_output`, or commit first.
- Fixed 2026-12-10: D1 commit 4cbf466 + D2 write ledger (`write_ledger.rs`: a file-tool write by
  another agent is excused in place; shell-command writes stay unattributed).

## Commit gate catches what child tests do not (2026-12-10)
- `check-fmt` rejected a coder's `work.rs` (not rustfmt-clean) and `check-silent` rejected
  `git.rs:193: unwrap-or-default drops an error without a log line`. Both passed the coder's
  `cargo test`. Put `rustfmt --check --edition 2024 <files>` and `cargo xtask gate --only
  check-silent` in every coder brief's acceptance; `unwrap_or_else(|e| { warn!(..); default })`
  satisfies check-silent.
- The `bot` crate has one test target `all`: filter as `cargo test -p bot --test all daily_work`
  (`--test daily_work` is refused by the brief guard).
- `daily_work::a_card_thread_opens_like_my_computer_and_reads_the_workspace_rules_first` failed
  once in a filtered run and passed on rerun (cause not looked at; likely the same load class as the
  W21 entry above).
- Follow-up check (2026-12-10, after `3e7ae93`): 5 serial `cargo test -q -p bot --test all
  daily_work` runs, 5/5 green (271 passed each, 26-27 s). Not reproduced; which test failed stays
  unknown. A second unnamed red (270 passed, 1 failed) came from the WD1 coder, who grepped only
  the `test result` line. All 5 runs kept failing names (`grep -E "^    [a-z_:]+$|panicked"`)
  and showed none. Lesson: a run that may flake keeps its full output (`> /tmp/run.log 2>&1`) and the
  report names the failing test plus its panic line; a bare `270 passed; 1 failed` cannot be
  chased later. Suspected class unchanged: the W21 load class (real git + `FakeAzdo` TCP on Windows).

## In-place orchestrator loop: what cost revision rounds (2026-12-10, memory-upstream-picks)
- Config key not wired (W12 R1): the coder added `[memory] read_gate_min_bytes` and its reader, but the
  call site (`crates/bot/src/backends/claude_env.rs`) was outside `files.write`. Lesson: grep the callers
  of the function that must read the new key and put the wiring file in the brief.
- Docs outside a coder's scope: facts also live on pages the brief did not name (redaction list in
  `docs/logging.md`, repo forget in `docs/progress.md`). Grep `docs/` for the changed fact before the
  commit and fix those pages yourself.
- `check-silent` rejected `memory_ui.rs:214: err-wildcard drops an error without a log line` on a
  `match s.parse::<i64>() { Ok(n) => .., Err(_) => .. }` used as a parse probe. Fix:
  `.parse::<i64>().ok()` (an Option is not a dropped error).
- A changed rule turns old test inputs into the new case: P29 (a range covering the whole file counts as
  a full read) broke `reads_the_gate_cannot_improve_pass`, whose ranges now covered the file. Fix the
  input (`offset: 2`), not the rule.
- Coder report evidence as `{"path","lines"}` objects broke the harness report parser (`OneOrMany`
  error, report unreadable). Ask for plain `{"path": ...}` objects in `constraints`.
- Running the `common` test exe directly (no cargo) fails
  `config_layers::process_env_reads_the_real_environment`: it needs the cargo env. Run via `cargo test`.
- Feedback triage (2026-12-10): a row's proposed fix is a hypothesis too. #1 proposed scrubbing every
  `SAENGHARNESS_*` var from the shell, which would re-break the in-place commit hook (fixed 2026-12-08);
  #2 claimed a drift item needs its own accept, but `handover_blocker` skips drift items. Grep the
  history in this file and the code before accepting a row's fix ([triage 33](llm-feedback-triage.md)).
- Orchestrator accept without a per-item reviewer: allowed with `override_reason` when the orchestrator
  read the diff and the item's filter ran green; one drift review then covers all items. Cheaper for
  S items; a coder report whose `modified` entries carry a `lines` string still breaks the parser (above).
- Python doc edits: a non-raw string with `\b` silently missed the match, and `"\n"` literals miss a CRLF
  file. Use raw strings, read with `newline=''`, and translate `\n` to the file's own ending before
  `replace`; `assert old in s` so a miss fails loudly.

## In-place orchestrator loop: feedback-1210b-fixes (2026-12-10)
- Notebook `plan` scopes outlive their items: a new brief for W1 was refused because placeholder item
  W5 already held `crates/harness/src/tools/edit.rs` (`files.write ... overlaps W5 (active ...)`).
  Fix: re-plan the later items with narrow scopes, widen each just before its brief.
- A revision's attestation lists the child's earlier-round paths as `not listed` before D5 (base kept
  from the first spawn); since `b4e20d1` the base is re-set per revision, so the revision report
  covers only that round's delta. A reviewer still diffs the whole item.
- `check-silent` rejected `write_ledger.rs:71: ok-question drops an error without a log line`
  (`rel.ok()?` in a helper whose caller logs the `None`). Fix: `// silent-ok: <caller logs it>` on
  that line. Brief coders to run `cargo xtask gate --only check-silent` before reporting: child
  tests and fmt pass, the hook still rejects.
- In place, `notebook handover` refused `W5 is reported` after a hook-fix revision: the revision
  reset the item to `reported`. Fix: `notebook verdict accept` again (in place it reads `merged`
  at once), then handover.
- Push to `main` in place waits for the owner's `shell:push_in_place` card once per thread; the
  remote still prints `Changes must be made through a pull request.` (bypass, see 2026-12-08 entry).

## ge_web build lessons (2026-12-10)
- gcloud on this machine: `C:/Program Files (x86)/Google/Cloud SDK/google-cloud-sdk/bin/gcloud.cmd`
  (winget install; not on the hosting bot's PATH until restart). `gcloud auth login` fell back to
  `--no-browser` with `Failed to start a local webserver ... 8085 and 8184`: WinNAT reserves TCP
  8081-8380 (`netsh interface ipv4 show excludedportrange protocol=tcp`). Fix: `--no-launch-browser`
  flow or `net stop winnat && net start winnat` (admin; drops Hyper-V/WSL/Docker net briefly).
- Workforce-pool login: `gcloud iam workforce-pools create-login-config locations/global/workforcePools/<pool>/providers/<provider> --output-file=<f>`
  then `gcloud auth login --login-config=<f>`. A gate option's `<placeholder>` text can come back
  as the owner's answer: check that an id has the real format before using it.
- Browser recon: a browser sub-agent's long report is cut in the digest (~2000 chars) and the
  full text is not in `notebook view full`; ask it to resend a <= 1900-char bullet digest.
- Bot Chrome: brief a browser agent never to close the tab or Chrome when the login lives only in
  the running CDP process ([ge-web](ge-web.md#login-constraint-troubleshooting-2026-12-10)).
- Drift reviewer evidence from a `grep` with no match exits 1, so the attestation reads
  pass-unverified (same as the 2026-12-07 entry); handover then needs `override_reason`.
- `clippy -p bot --tests -- -D warnings` is red on main from `crates/common/src/efficiency/elide.rs:86`
  (`too_many_arguments`), not from the changed files; use plain clippy + grep for the touched files.

## ge_web live check / install lessons (2026-12-11)
- Offline tests passed while the live route returned our own prompt: a DOM-scraping driver needs
  its page script run on the real page before it is called done. Cheap way: evaluate the exact
  script string from `selectors.rs` over CDP with node's global `WebSocket`
  (`Runtime.evaluate`, `returnByValue`), no rebuild.
- Git Bash `/tmp` is not Python's `/tmp` on Windows: pass `cygpath -w /tmp` to a Python helper.
- `cargo xtask install` run inside a bot turn takes the staged path (`saengharness.exe.new`): the
  swap waits until the bot is idle, i.e. after the current turn ends. Live checks of the new exe
  belong to the next turn; never `--now` from a turn (kills the bot mid-turn).
- Release incremental (`CARGO_PROFILE_RELEASE_INCREMENTAL=true`, set by install) cut a bot-only
  rebuild from ~4m37s to 43-111 s; one later run still took 199 s under load. A root config
  change rebuilds from `common` (~5 min) regardless.
- `keep` children of a thread end when the bot restarts: after each install send `!ge login`
  (GW6; its Chrome breaks away from the bot job and survives later restarts).
- Anvil `harness run` in a non-git cwd logs ERROR `write ledger: path not in a repo` per write
  (reaches the error webhook); harmless for scratch runs, not yet fixed.
- Bot crate tests are one target `all`: a brief verify must be `cargo test -p bot --test all <filter>`
  (the agent tool refuses `--test daily_work`).

## Hand re-arm of a `!work` row (2026-12-11)
- Setting a merged-by-hand row to `deploying` in the bot DB must copy what `Work::arm_deploy`
  writes: `sha` = the merge sha (corrected 2026-12-11: never the card commit, which a rebase takes
  off the base branch) AND `note` = the merge sha. With `note` empty,
  the card still reaches Code Review on a green build, but `deploy_cancel` cannot find "its own
  build" and logs `work: deploy cancel skipped reason=no own build`, so the pipeline runs on
  (seen on WI 404723, build 202330). Prefer `!work deploy <id>` when the row already has a `sha`.

## `!work` incidents and orchestrator lessons (2026-12-11)
- An install from another thread swapped the exe 17 ms before a card's `git commit`: the busy
  check counted only LLM turns, not the git/AzDO steps between them. Fix `b079eb4`: card, approval
  and batch runs hold `common::busy::hold("work-card")`. Any multi-step job outside a turn needs a
  busy hold, or the update swap can cut it.
- Diagnose a card thread from the bot log: `grep channel=<thread id>` for the turn chain, then
  `grep "work: "` around the last `turn done` for commit/push/merge lines; the Discord text
  ("conflict") can mislead, the log line names the real step (here a pre-push hook).
- OpenCode "This API key has expired" is the provider's text, not ours: a usage probe answering
  200 minutes earlier does not prove the key will last. Since `8add008`/`1e74499` auth failures
  are not retried, post one notice per provider and park `!work` cards as `waiting_key`.
- A reviewer citing `test result: ok. 0 passed` (filter matched nothing, e.g. `cargo test -p
  common llm` hits only the doc-test target) is no evidence: rerun with the right target
  (`-p common --lib llm`).
- A process-global side channel (static) between harness run and CLI output leaks across runs in
  one process; carry the fact in the output type (`Output::Error.kind`) instead.
- Widening an enum variant (`Output::Error { kind }`) touches every test file that builds it:
  grep the variant across `src` and `tests` before briefing, and put all hits in `files.write`.
- Deploy gate rows stuck `deploying` with `work: deploy wait ids=[..] sha=.. builds=-` after a green pipeline: the row sha was the pre-rebase card head (`git::merge_into_base` rebases onto origin/<base>), never an ancestor of any base build. Fix: `Work::land` arms with the merge commit (`arm_deploy(run, merge_full, ..)`); test `the_deploy_gate_arms_without_any_link_write`.

## ge_web login assist lessons (2026-12-11)
- Owner's "the bot shows `Not Found`" traced to the log first: `llm: stream done ms=1 ... error=Not Found`
  = local route unmounted, not a GE page problem. A 1 ms error on a bot-hosted provider means
  the route is off in the running exe; check `GET http://127.0.0.1:8766/<route>/models`.
- Probe a login page live before designing selectors: `PUT /json/new?<url>` on the bot Chrome's
  CDP port, then `Page.navigate` + `Runtime.evaluate` from `node -` (global `WebSocket`); close
  the tab with `/json/close/<id>` after. Found the provider form is light DOM, unlike GE.
- Coder scope: a new submodule needs its parent `<module>.rs` in `files.write`, or the coder
  falls back to `#[path]` (one strike, one revision round).
- `check-silent` (pre-commit) rejects a bare `.unwrap_or_default()`; add `// silent-ok: <reason>`
  on the line above. Run `cargo xtask gate --only check-silent` before committing a coder's diff.
- `main` moved during the task: `git fetch` + `git rebase origin/main` before the push; hashes
  change, so name the pushed hash, not the local one.
