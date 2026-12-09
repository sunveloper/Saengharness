# Saengharness

A Discord-first AI agent: one Rust binary, one binary to run, and every Discord thread is a
workspace with a real coding agent inside it — file and terminal tools, a browser, long-term
memory, and a control panel you drive with buttons.

## What it does

- **Threads are workspaces.** Bind a Discord thread to a folder; each message is a turn the agent
  takes with its tools. Jobs, progress cards, artefacts and follow-ups stay in that thread.
- **Five backends.** The Claude CLI, **Anvil** (the built-in harness, backend key `anvil`, was
  `harness`), which drives any OpenAI-compatible API (DeepSeek, GLM, OpenCode Go, Grok, llama.cpp
  and other local servers), **Gemini** (`agy`): the locally installed Antigravity CLI over ACP
  (`agy acp`, sign-in with `!agy login`, [agy](docs/agy.md)), **Grok** (`grok`): the Grok Build
  CLI over ACP (`grok agent stdio`, sign-in with `!grok login`, [grok-cli](docs/grok-cli.md)), or
  **ChatGPT** (`codex`, alias `!chatgpt`): the OpenAI Codex CLI through `codex app-server` (sign-in
  with `!codex login`, [codex-cli](docs/codex-cli.md)). Model, reasoning effort and Anvil
  profile are picked per thread. The bot's `/agy/v1` proxy stays retired ([agy-api](docs/agy-api.md#agy-api--retired-record)).
- **Agent tools.** Read and write files (images are OCR'd), run a terminal with background tasks,
  search code through a tree-sitter symbol index, search the web and read pages, and drive a
  browser (headless Moli first, then the bot's own Chrome profile) when a page needs one.
- **Sub-agents.** Delegate to child agents with their own session and profile, several at once;
  in a git repo each editing child runs in its own worktree on its own branch, enforced by the
  harness ([worktree guard](docs/harness.md#sub-agents)).
- **Skills.** Bundled skill packs (`!skills`, `!skill <name>`), MCP servers, craft tools for
  taking shipped software apart and rebuilding it, and rust-anything tools for porting code to
  Rust checked against the original.
- **Memory.** Turn observations with full-text and Thai-aware search, curated user/memory stores,
  per-repo goals, scoped preferences, and a carry-over brief for a brand-new thread.
- **Control panel.** A dashboard of buttons and selects (backend, model, effort, profile, system prompt (Anvil), UI
  language), an owner card that approves the orchestrator's per-role sub-agent models, a kanban page, scheduled tasks, `!commands`, and live per-turn token cost.
- **Cost guard.** Per-model pricing, a per-thread token cap, and a per-account Claude usage board.
- **Self-healing.** A turn watchdog that files a repair card, self-restart on idle or high RAM, job
  recovery after a restart, an error webhook, and a tray icon.

## Install

Windows 10/11, Rust (the installer can add it), and a Discord bot token.
Linux: `cargo xtask install` (needs git, cargo, a C compiler, curl; installs a systemd user unit, see [dev-scripts](docs/dev-scripts.md#install)).

```bash
git clone https://github.com/sunveloper/Saengharness
cd "Saengharness"
```

Double-click `install.cmd` (or run `cargo xtask install`). It checks for Git, Rust, the MSVC C++
build tools and Node, offers to install whatever is missing through winget after one confirmation,
asks for the Discord token and owner id, builds the release binary, installs it to
`%LOCALAPPDATA%\Saengharness`, and repairs `config.toml` from `config.example.toml` every run.
Re-running it is safe: saved answers and settings are kept, and so is the build cache (`target\`), so only
what changed is rebuilt. [Vendored tools](docs/craft.md#vendored-tools) covers release resolution,
`SAENGHARNESS_VENDOR_CHANNEL=pinned`, and the patched craft-anything exception.
`saengharness-clean.cmd` frees that disk space.

Start `saengharness.exe` (optionally as a logon startup task). Everything after that happens in
Discord.

## Docs

Each page is written for the agent or developer who has to change that feature next.

- **Getting built** [architecture](docs/architecture.md), [config](docs/config.md),
  [dev-scripts](docs/dev-scripts.md), [smoke-checks](docs/smoke-checks.md),
  [agent-lessons](docs/agent-lessons.md), [worktrees](docs/worktrees.md) (new task worktree:
  `cargo xtask worktree`),
  [git-hooks-env](docs/git-hooks-env.md), [spikes](docs/spikes.md), [open work](TODO.md),
 [done-log](docs/done-log.md), [done 2026-11](docs/done-log-2026-11.md),
  [t3 ideas](docs/t3-ideas.md).
- **Runtime** — [lifecycle](docs/lifecycle.md), [process](docs/process.md), [keeper](docs/keeper.md),
  [store](docs/store.md), [logging](docs/logging.md), [debugging](docs/debugging.md),
  [error-webhook](docs/error-webhook.md), [session](docs/session.md), [out](docs/out.md),
  [router](docs/router.md), [dispatch](docs/dispatch.md).
- **Turns** — [runner](docs/runner.md), [jobs](docs/jobs.md), [watch](docs/watch.md),
  [progress and sub-agent cards](docs/progress.md), [gate](docs/gate.md),
  [held-message](docs/held-message.md) (busy-thread message held behind a 3-button card), [budget](docs/budget.md),
  [verify-gate](docs/verify-gate.md), [sloppy-guard](docs/sloppy-guard.md),
  [llm-feedback](docs/llm-feedback.md) (triage of the stored rows by verdict:
  [llm-feedback-triage](docs/llm-feedback-triage.md)),
  [auto-chip](docs/auto-chip.md), [next-turn](docs/next-turn.md),
  [rule-check](docs/rule-check.md), [held-notice](docs/held-notice.md),
  [multi-item](docs/multi-item.md), [output-schema](docs/output-schema.md),
  [sync-docs](docs/sync-docs.md) (post-turn button), [prompt-injections](docs/prompt-injections.md)
  (every automatic prompt injection, redesign candidates).
- **Agent harness** — [harness](docs/harness.md), [efficiency](docs/efficiency.md), [skills](docs/skills.md) ([skill-hint](docs/skill-hint.md)), [ctx](docs/ctx.md),
  [codegraph](docs/codegraph.md), [browser](docs/browser.md), [craft](docs/craft.md), [roblox](docs/roblox.md), [computer](docs/computer.md), [rust-anything](docs/rust-anything.md),
  [self-repair](docs/self-repair.md), [goal](docs/goal.md),
  [orchestrator](docs/orchestrator.md) ([extra checkouts](docs/orchestrator.md#extra-checkouts), [EGM personas](docs/orchestrator.md#egm-personas), roles, role skills, rule-guard pairing, guards, merge and handover, [design record](docs/orchestrator.md#design-record), [unattended approvals](docs/designs/task-unattended-approvals.md), [per-thread mode card + `!settings`](docs/designs/thread-settings.md), [in-place workspace](docs/orchestrator.md#workspace), [repo branch rules](docs/designs/repo-branch-rules.md)),
  [prompt-eval](docs/prompt-eval.md).
- **Backends** — [claude](docs/claude.md), [claude-accounts](docs/claude-accounts.md),
  [agy](docs/agy.md), [grok-cli](docs/grok-cli.md), [codex-cli](docs/codex-cli.md), [cli-update](docs/cli-update.md), [cc-api](docs/cc-api.md), [claude-api](docs/claude-api.md), [agy-api](docs/agy-api.md), [opencode-go](docs/opencode-go.md), [opencode-api](docs/opencode-api.md), [grok](docs/grok.md), [chatgpt](docs/chatgpt.md), [api-proxy](docs/api-proxy.md), [llm](docs/llm.md).
- **Memory** — [memory-store](docs/memory-store.md), [memory-inject](docs/memory-inject.md),
  [memory-feed](docs/memory-feed.md), [curated-memory](docs/curated-memory.md),
  [preferences](docs/preferences.md), [continuity](docs/continuity.md),
  [experience](docs/experience.md), [observer](docs/observer.md),
  [memory-api](docs/memory-api.md), [feedback](docs/feedback.md), [learning](docs/learning.md).
- **Discord and web UI** — [dashboard](docs/dashboard.md), [i18n](docs/i18n.md),
  [terminal](docs/terminal.md), [kanban](docs/kanban.md), [work-board](docs/work-board.md), [lounge](docs/lounge.md),
  [web-routes](docs/web-routes.md) (+ [openapi.yaml](docs/openapi.yaml), served as `/openapi.yaml`), [tray](docs/tray.md), [daily-work](docs/daily-work.md),
  [card-job](docs/card-job.md).
- **Ops** — [token-usage](docs/token-usage.md), [feature-usage](docs/feature-usage.md),
  [idle-restart](docs/idle-restart.md), [update](docs/update.md), [storage-cleanup](docs/storage-cleanup.md),
  [state-sync](docs/state-sync.md), [git-guard](docs/git-guard.md),
  [health-report](docs/health-report.md),
  [third-party notices](docs/third-party-notices.md).
- **Scripts** (`scripts/`, portable Python) — `feedback_dump.py`: the stored `llm_feedback` rows
  (what the models said slows them down) as markdown/JSON for the next triage pass
  ([usage](docs/llm-feedback.md#reading-the-stored-rows), triage in
  [llm-feedback-triage](docs/llm-feedback-triage.md)).

## License

MIT OR Apache-2.0, at your option — [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE).
Third-party licences:
[third-party notices](docs/third-party-notices.md).
