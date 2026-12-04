# Git hook environment (GIT_* leak, 2026-10-28)

Symptom (confirmed, seen live twice on work branch `2026-10-28-210757`): a `git commit` that
reaches `.githooks/pre-commit` leaves the repo changed behind its back —
`refs/heads/<branch>` moves to a fixture commit (`8d6b894 init`), `core.bare = true`,
`[user] email = t@t / name = t` appear in `.git/config`, plus a stray `refs/heads/feature` and
`.git/worktrees/repo-feature` pointing at `%TEMP%\.tmpXXXX\repo-feature`. The ref log shows
`commit: init` / `commit: seed` by `t <t@example.com>`, `Test <test@example.com>`, `t <t@t>`.

Root cause (confirmed): git exports `GIT_DIR`, `GIT_INDEX_FILE` and `GIT_WORK_TREE` to hooks.
Every `git` the hook spawns — including the test fixtures of
`cargo xtask check-tests-pass` (`xtask/src/check_tests_pass.rs`, `changes.rs`: `git init`,
`git config user.email`, `git commit -m init|seed`, `git worktree add ... repo-feature`) —
inherits them, so a "temp dir" fixture writes into this repo instead.

Fix (this repo, `.githooks/pre-commit`): unset **every** `GIT_*` variable before the `cargo xtask`
chain (`for v in $(env | sed -n 's/^\(GIT_[A-Za-z_0-9]*\)=.*/\1/p'); do unset "$v"; done`).
Git re-discovers this worktree from the hook's working directory, so the checks still see the
right branch and index.

Second, confirmed cause of the same leak (2026-10-28, reproduced in 0.8 s): `git commit` also
exports `GIT_AUTHOR_NAME/EMAIL/DATE` and `GIT_COMMITTER_*` to the hook. `rule_check`'s tests do
`git commit -c user.email=someone@else.com`, and the inherited `GIT_AUTHOR_EMAIL` overwrote that
identity, so `rule_check::r4_commit_with_second_author_flagged` and
`r5_push_in_shared_repo_flagged` found no finding and failed with `left: []` — under the hook
only (`GIT_AUTHOR_EMAIL=owner@example.com cargo test -p bot -- rule_check::r4` reproduces
it; without it they pass). Raising the coverage cap 4 → 6 GB did not help, which is what ruled
memory out.

Repair of a poisoned repo (no network, origin untouched):

```sh
G="<repo root>/.git"
git --git-dir="$G" config core.bare false
git --git-dir="$G" config --unset user.name
git --git-dir="$G" config user.email 50315313+sunveloper@users.noreply.github.com   # not --unset: check-author refuses the global one
git --git-dir="$G" update-ref refs/heads/<branch> <origin/main sha>
git -C <repo root> worktree prune
git -C <repo root> branch -D feature
cd <work branch worktree> && git reset -q   # rebuilds the index from HEAD; files untouched
```

Second, unrelated symptom of the same commit runs (confirmed): the agent shell leaks
`SAENGHARNESS_*` and `HARNESS_*`, and ~100 bot tests (`backends::`, `harness_rollover`, `ctx_cli`)
fail on them (`check-tests-pass: pass rate 96.1% (2509/2611)`). Plain `cargo test -p bot` on that
same tree is 2530 + 81 green, and `cargo llvm-cov -p bot` green too — so the failures are the
environment, not the code. An agent commit must scrub them:

```sh
ENVU="env $(env | grep -oE '^(SAENGHARNESS|HARNESS|ANVIL)[A-Z_0-9]*|^CLAUDE_CONFIG_DIR|^DEEPSEEK_API_KEY' | sort -u | sed 's/^/-u /' | tr '\n' ' ')"
$ENVU git commit -m '...'
```

- 2026-11-05: `ANVIL` added. The `[harness]` table is `[anvil]` now, so a setting from env is
  `ANVIL_*`. The host still leaks `HARNESS_VISION` / `HARNESS_LOG_LEVEL`, the engine env the bot
  hands its child; env never reads an old name as a setting, but the engine reads them.

- 2026-11-04 (confirmed): the shell also leaked `DEEPSEEK_API_KEY`;
  `backends::harness_turn_runs_this_exe_in_the_thread_session` failed
  (`assertion failed: !seen.env.iter().any(|(k, _)| k == "DEEPSEEK_API_KEY")`) and every changed
  file read `is not in the coverage report; gate fails closed`. Fix: `^DEEPSEEK_API_KEY` added to
  `ENVU` above.

Lesson: a hook is an environment boundary — unset `GIT_*` (and the agent's config vars) before
spawning tests from it; a test fixture must never assume it owns the ambient repo.

Follow-up (owner 2026-10-28, A+C): the gate's caps went 4 GB → 6 GB (`xtask/src/cov_limits.rs`,
still 1 core at that point), and `rule_check::git` now logs a WARN when `SystemGit::run` returns
`None` (`rule check: git failed, rule skipped`) instead of silently emptying the rule's evidence —
that is what made `rule_check::r4_commit_with_second_author_flagged` /
`r5_push_in_shared_repo_flagged` fail with `left: []` under the gate.

Corrected 2026-10-28 (same day, owner gate B — the 1-core figure above was the state then, not
now): the core cap went 1 → 4 (`cov_limits::CORES`) and `RUST_TEST_THREADS` follows it, while
`CARGO_BUILD_JOBS` stays at 2: four instrumented `rustc` processes on `bot` at once blew the
6 GB job cap and rustc died with 0xc0000409 (first 4-job attempt, same code as the 1 GB
crash). Memory cap unchanged at 6 GB. Measured on this machine: uncapped `cargo llvm-cov -p bot
--summary-only` = 1m28s (2530 tests in 21.6 s) for comparison; **a staged `bot` source under the
new caps: `check-tests-pass ok: bot pass 2612/2612 (100%), line coverage 85.7%` in 2m04s** vs
~10 min under the old 1-core caps. AGENTS.md and README now say 4 cores + 6 GB.

Corrected 2026-10-31: `CARGO_BUILD_JOBS` 2 -> 1. Symptom: every commit staging `bot` source
failed `check-tests-pass: bot: cargo llvm-cov failed: ... rustc.exe --crate-name bot ... (exit
code: 0xc0000409)`, also alone on an idle machine (harness passed in the same run). Root cause
(confirmed by measurement): the `bot` lib and its test target build as two instrumented rustc
processes at once and peaked at 11.9 GB commit (PagedMemorySize summed over rustc) inside the
6 GB job object. Fix: `cov_limits::BUILD_JOBS` = 1: peak 8.8 GB commit, gate ok `bot pass
3047/3047` + harness in 327 s. Caps unchanged (4 cores, 6 GB). Lesson: 0xc0000409 here is the
memory cap, not a busy target dir; retry loops only burn time. Agents committing at once also
lock `target/debug/xtask.exe` (`Access is denied`): commit one at a time.

Related gotcha (both fixed 2026-10-28): `docs/dev-scripts.md` held two real NUL bytes (an older
entry about a NUL-byte incident wrote them literally) and `docs/worktrees.md` held one `0x01`
byte - a `C:\1\_Rust` path whose `\1` a tool turned into SOH. Symptom in both: byte-oriented
tools call the page binary (`[FILE_TOO_LARGE] ... is a binary file`), so the edit tools refuse it
and only byte work helps. Fix: rewrite the byte as the intended text (a NUL becomes `\x00` inside
backticks, SOH becomes `1`); `file` must then say `Unicode text`. A byte-level repair needs
`bytes([0])` rather than a `\x00` escape in the script, because the transport already unescapes
one level and a doubled escape silently becomes a real NUL again.
