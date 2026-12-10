# Rules for agents in the Saengharness repo

Repo-only rules; where they differ from the owner's general rules (global CLAUDE.md / backend
rules), these win. Read [README.md](README.md) next; open only the one `docs/` page it points to
for your task, plus [agent-lessons](docs/agent-lessons.md) before your first commit (env scrub,
line endings, hook output, coverage seams); add a lesson there when one bites you.

## Git (owner, 2026-10-21; branch rule 2026-10-26)
- `origin` = `https://github.com/sunveloper/Saengharness` (public; recreated 2026-12-04, its history starts there with one commit).
- Commit ids written in docs and comments up to 2026-12-04 belong to deleted history and resolve nowhere:
  search the text or the date instead.
- Own branch per task (owner, 2026-10-26; auto-merge rule 2026-12-09; worktree threads only):
  before the first code edit, create a branch named `YYYY-MM-DD-HHMMSS` (local time) in its own
  worktree: `git worktree add ../saengharness-wt/<branch> -b <branch> origin/main`
  ([worktrees](docs/worktrees.md)). Never `git switch` in the main checkout: it stays on `main` for
  the owner.
- Always merge and clean up on completion (owner, 2026-12-09): `main` takes no direct commit or
  push, enforced by `check-branch` (pre-commit) and `check-push` (pre-push)
  ([check-branch](docs/dev-scripts.md#check-branch)). Whenever a branch or worktree is created, once
  the work is verified and finished, always merge it into `main` from the main checkout via
  `cargo xtask merge <branch>` (rebase if behind, `merge --no-ff`, push `main`, then delete the
  remote branch, worktree and local branch; [merge](docs/dev-scripts.md#merge)). Never leave any
  extra branch or worktree behind — only `main` may remain (remove any helper/sub-agent branch or
  worktree too once merged).
  Exception (owner, 2026-12-07): an in-place thread (Saengharness thread settings, env
  `SAENGHARNESS_WORKSPACE=in_place`) commits on the checked-out branch, `main` included, and
  pushes only after the owner's push card.
- Commits allowed since M3 (owner gate, 2026-10-22); overrides the global commit rule.
- Commit right after each verified change (tests green); stage only the paths you
  changed (`git add <paths>`, never `-A` unless the owner says "all files" / "ทุกไฟล์"); push
  the branch right after (`git push -u origin <branch>`); never force-push unless the owner orders it.
  Exception (owner gate C, 2026-10-26): `check-push` rejects a work branch behind `origin/main`;
  then `git fetch origin && git rebase origin/main` and `git push --force-with-lease` on your own
  work branch only. `cargo xtask merge` rebases a behind branch itself.
- No attribution trailer in commit messages: overrides the global trailer rule.
- Done criterion (owner 2026-11-27, replaces "smoke with every test"): the unit tests of the touched
  packages/files pass (`cargo test -p <pkg> <filter>` for the touched tests). Smoke tests and
  coverage are optional and manual: `cargo xtask smoke`, `cargo xtask check-smoke`,
  `cargo xtask check-tests-pass` by hand; never required, never run by the hook. `.githooks/pre-commit` runs one `cargo xtask gate` ([gate](docs/dev-scripts.md#gate)) that chains `check-runtime` + `check-branch` + `check-author` (commits only from the owner's address) + `check-fmt` (staged `.rs` rustfmt-clean) + `check-config` + `check-lang` + `check-silent` + `check-tests` and rejects otherwise. Manual only (`cargo xtask gate --only <check>`): `check-smoke` (left the chain owner 2026-11-27) and `check-tests-pass` (staged `.rs` source: its packages' tests pass 100% and each file's line/region/function coverage >= 80%, or >= its own floor in `xtask/coverage-baseline.json`; `cargo llvm-cov` capped at 4 cores + 6 GB RAM; left the chain owner 2026-11-21, not required before a merge since 2026-11-27);
  enable once per clone: `git config core.hooksPath .githooks` and `git config user.email 50315313+sunveloper@users.noreply.github.com`
  ([git-hooks](docs/dev-scripts.md#git-hooks)). Never `--no-verify`.
- Never stage `config.toml`, `config.local.toml`, `*.db*`, `target/`, `dist/`, `.dev/`, `spikes/`.

## Standing approvals (gate answer B)
- No need to ask: Rust toolchain install/update; `cargo build|check|clippy|fmt`; tests you added
  or changed; `cargo xtask <task>` except `deploy`; `cargo xtask test --all` once at the end of
  each milestone (foreground, once, never per file); start/stop the test bot.
- Owner only: `cargo xtask deploy`, the startup task.

## Boundaries
- EGM upstream (`assets/egm/`, [docs/orchestrator.md](docs/orchestrator.md#egm-personas)): env `XTASK_EGM_DIR` = root of a local clone of
  github.com/google/elephant-goldfish-model; unset: ask the owner, never search the disk. Read-only
  reference; personas are copied verbatim and the SHA in `assets/egm/NOTICE` bumped in the same change.
- Never read or copy secret values from `config.toml`; the owner copies it in. Builds embed config,
  so `target/` and every built exe hold secrets: never share or upload them.
- Coexistence: web port 8766; the test bot uses the test channel and the `.dev\` data dir, never
  the main channel.
- The repo is public: no real Discord id, e-mail address, home IP, or name of the owner's other repos, projects and
  colleagues in a tracked file. Docs and comments name a thread by its alias (`TH01`...; a new one takes the next free
  number), code uses `example.com` and made-up ids. `C01` = the main channel, `M01` = a message.
- Never send ephemeral Discord messages (`ephemeral` flag, "Only you can see this").
- Gemini / Antigravity terms (owner, 2026-12-06; narrowed to Gemini/Antigravity only, 2026-12-09):
  every change touching the Gemini / Antigravity (`agy`) backend must stay within Google
  Antigravity's terms of service and usage policies (`https://antigravity.google/terms`,
  [agy-api](docs/agy-api.md#terms-compliant-path-study-of-nightly-labsopenbot-2026-12-04):
  unmodified CLI through its supported interfaces only; no reuse of consumer login/OAuth tokens
  outside the CLI, no scraping or calling undocumented endpoints, no bypassing rate limits or
  quotas, no sharing or pooling subscriptions across users). Unsure whether a change is allowed:
  cite the term and ask the owner (gate) before building it.
  Exception (owner gate, 2026-12-10): the Gemini Enterprise web UI on the owner's aipass seat may be
  driven through the bot's own Chrome (DOM over CDP only) per
  [ge-browser-transport](docs/designs/ge-browser-transport.md); the owner read the aipass terms and
  accepts the seat risk. Still no internal-endpoint calls, request interception, cookie/token
  extraction, parallel chats or seat sharing.
- Never read, open, grep or quote the content of `assets/system-prompts/*.md` (owner, 2026-12-07):
  the owner's per-model system prompts. File names may be listed. Code and tests use a temp dir
  with made-up files; only the running bot reads the real ones.
- Vendored upstream tools follow their latest release (owner, 2026-12-09;
  [release policy](docs/craft.md#vendored-tools)): rea-agents, cua-driver and rust-anything resolve
  the newest upstream version on every `cargo xtask install`; a pin is a fallback
  (`SAENGHARNESS_VENDOR_CHANNEL=pinned` forces it). Never add a new pinned-only vendored upstream
  tool. Exception: craft-anything stays our patched fork in `vendors/craft-anything-patched/`
  (upstream 0.6.1 + AES-key / decrypt patches), updated by hand only; never replace it with upstream.
- Repo memory stays native (owner, 2026-12-10; replaces the 2026-12-09 MCP rule, design
  [claude-mem-mcp](docs/designs/claude-mem-mcp.md) rejected): capture (the same-turn
  `SAENGHARNESS_OBS` marker, no observer LLM), store, search and `mem_search` in `crates/memory`
  are ours to extend and fix. Upstream
  [thedotmack/claude-mem](https://github.com/thedotmack/claude-mem) is a reference only: pick
  single features or logic worth having, never aim for parity, never vendor or run it. Every
  review of upstream records the upstream commit it diffed up to in
  [third-party notices](docs/third-party-notices.md#thedotmackclaude-mem) (`Reviewed up to`),
  and the next review diffs from that commit.
- `spikes/` is throwaway (gitignored). Results go to [docs/spikes.md](docs/spikes.md); recorded
  CLI output goes to `tests/fixtures/` after redaction (emails, account ids, tokens).
- Blocked or unsure: ask the owner (a gate question), do not guess.

## Toolchain
- cargo: `%USERPROFILE%\.cargo\bin\cargo.exe` by full path until the hosting bot restarts with
  the new PATH. Version pinned in `rust-toolchain.toml`.
- MSVC: VS Build Tools 2026 (`C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools`),
  workload `Microsoft.VisualStudio.Workload.VCTools`.

## Milestone loop
- Start: add the milestone's tasks to the root `TODO.md` — the one open-work page of this repo
  (owner, 2026-11-04). The root holds `README.md`, `AGENTS.md`, `CLAUDE.md` and `TODO.md`; a spec
  handed to another agent goes in that same `TODO.md`. There is no `docs/todo.md`.
- Every change: in the same change update the feature doc, the README row and
  `config.example.toml`.
- End (owner 2026-11-27): `cargo xtask test --all` once. No smoke run, no smoke row required.

## Config keys (owner, 2026-10-25)
- Every config variable has its default in `config.example.toml` (so repair adds it to an older
  `config.toml` and a fresh clone sees it) and is read as `keys::NAME`
  ([config keys](docs/config.md#keys-configkeys)); `cargo xtask check-config` blocks the commit
  otherwise ([check-config](docs/dev-scripts.md#check-config)).
- Install repairs and embeds the root `config.toml` every run; the exe recreates a missing one
  from that embedded copy ([install](docs/dev-scripts.md#install)).

## Language of bot text (owner, 2026-10-31)
- Text the bot itself posts to Discord follows the UI language: `t!(th: .., en: ..)`.
- Every prompt the bot sends to a backend LLM is English only: no `t!`, no Thai, never follows the
  language switch ([prompts to backends](docs/i18n.md#prompts-to-backends)). One exception:
  `dispatch::repo_instruction_prompt` (a thread's first message) follows the UI language, since
  the model answers in that message's language whatever the rules say.

## UI state comes from one source
- A fact the owner sees in Discord (account/model/backend a new thread gets, defaults, what is
  allowed) has ONE resolver; every renderer (dashboard embed, select `default=`, popups, `!command`
  replies, post-change confirmations) reads it. Never render the stored value where the resolved
  value is what the owner sees.
- Adding a dimension to such a fact updates every renderer in the same change; an "applied" reply
  reads the resolver after the write.
- Each such fact has one test asserting two renderers agree when stored and resolved values differ.
- A UI change is done when its unit tests pass (owner 2026-11-27); a Discord smoke through the test
  channel is optional; if run, list what it cannot drive (a real client click, modals) as unverified.
