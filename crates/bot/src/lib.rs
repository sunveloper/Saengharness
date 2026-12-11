//! Discord bot: dispatch, backends, owner flow, background jobs.

pub mod agy;
pub mod api_proxy;
pub mod approval_card;
pub mod attachments;
pub mod auth_alert;
/// Auto follow-up chips (`!auto`, owner 2026-11-22).
pub mod auto_chip;
pub mod backend_taxonomy;
pub mod backends;
pub mod balance;
pub mod bg_check;
pub mod bsk_setup;
pub mod budget;
pub mod build_version;
pub mod call_usage;
pub mod capabilities;
pub mod card_job;
pub mod cards;
pub mod catch_up;
pub mod cc_api;
pub mod chatgpt_api;
pub mod claude;
pub mod claude_api;
pub mod clear;
pub mod cli_update;
pub mod codex;
pub mod compact_button;
pub mod compact_offer;
pub mod components;
pub mod computer;
pub mod craft;
pub mod ctx;
pub mod dashboard;
pub mod diag_procs;
pub mod diag_smoke;
pub mod dispatch;
pub mod exit_trace;
pub mod explorer;
pub mod feature_usage;
pub mod feedback;
pub mod forget;
pub mod gate;
pub mod gate_card;
pub mod ge_web;
/// Headless Git for Windows install at boot (`docs/harness.md#shell`).
pub mod git_bash_install;
pub mod git_guard;
pub mod goal;
pub mod goal_ui;
pub mod grok;
pub mod grok_api;
pub mod harness;
pub mod held_message;
pub mod held_notice;
pub mod hooks;
pub mod i18n;
pub mod idle_restart;
pub mod job_hold;
pub mod job_phase;
pub mod jobs;
pub mod kanban;
pub mod kanban_api;
pub mod kanban_runner;
pub mod keeper;
pub mod key_entry;
pub mod kill_job;
pub mod lan;
pub mod learning;
pub mod lifecycle;
pub mod live_progress;
pub mod llm_feedback;
pub mod loop_runs;
pub mod lounge;
pub mod marker_feedback;
pub mod mcp_client;
pub mod mcp_memory;
pub mod mcp_subagent;
pub mod memory_api;
pub mod memory_feed;
pub mod memory_inject;
pub mod memory_tool;
pub mod memory_ui;
pub mod model_pick;
pub mod model_resolve;
pub mod models_card;
pub mod multi_item;
pub mod next_turn;
pub mod opencode_api;
pub mod opencode_go;
pub mod opencode_usage;
pub mod orchestrator;
pub mod out;
pub mod output_schema;
pub mod owner_emails;
pub mod path_rules;
pub mod peak;
pub mod post_turn;
pub mod preference;
pub mod profile_panel;
pub mod profiles;
pub mod prompt_eval;
pub mod prompt_eval_ui;
pub mod prompt_notes;
pub mod quota;
pub mod read_gate;
pub mod repetition;
pub mod report;
pub mod retired;
pub mod roblox;
pub mod router;
pub mod rule_check;
pub mod runner;
pub mod runtime_watchdog;
pub mod rust_anything;
pub mod scheduler;
pub mod self_repair;
pub mod send_file;
pub mod session;
pub mod skill_hint;
pub mod skill_pack;
pub mod skills;
pub mod sloppy_guard;
pub mod startup_task;
pub mod state;
pub mod state_sync;
pub mod storage_cleanup;
pub mod system_prompt_pack;
pub mod system_prompts;
pub mod tag_block;
pub mod terminal;
pub mod thread_naming;
pub mod thread_presence;
pub mod thread_settings;
pub mod tool_ui;
pub mod tray;
pub mod tree_watch;
pub mod turn_usage;
pub mod update;
pub mod usage_board;
pub mod usage_report;
pub mod vendored;
pub mod vendored_build;
pub mod verify_gate;
pub mod wakeup;
pub mod watch;
pub mod web_docs;
pub mod work;
pub mod work_board_api;

/// Log `preview` field (docs/logging.md "Agent log convention"): the first 120 chars of `text`,
/// line breaks as spaces; never log a whole prompt or reply.
pub fn log_preview(text: &str) -> String {
    text.chars()
        .take(120)
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

/// Anvil rename backfill (owner 2026-11-05): every stored `harness` / `harness:<p>` backend key in
/// the bot tables becomes `anvil` / `anvil:<p>`, once (a schema step; the store logs it as
/// `store: migrated`). `harnessx` and other lookalikes stay; old keys still read
/// ([`harness::backend_profile`]), so a row this misses keeps working.
const ANVIL_BACKFILL: &str = "
UPDATE transcript SET backend = 'anvil' || substr(backend, 8)
  WHERE backend = 'harness' OR backend LIKE 'harness:%';
UPDATE pending_jobs SET backend = 'anvil' || substr(backend, 8)
  WHERE backend = 'harness' OR backend LIKE 'harness:%';
UPDATE turn_usage SET backend = 'anvil' || substr(backend, 8)
  WHERE backend = 'harness' OR backend LIKE 'harness:%';
UPDATE kanban_boards SET backend = 'anvil' || substr(backend, 8)
  WHERE backend = 'harness' OR backend LIKE 'harness:%';
UPDATE kanban_cards SET backend = 'anvil' || substr(backend, 8)
  WHERE backend = 'harness' OR backend LIKE 'harness:%';
UPDATE lead SET primary_backend = 'anvil' || substr(primary_backend, 8)
  WHERE primary_backend = 'harness' OR primary_backend LIKE 'harness:%';
UPDATE lead SET fallback = 'anvil' || substr(fallback, 8)
  WHERE fallback = 'harness' OR fallback LIKE 'harness:%';
UPDATE lead SET fallback2 = 'anvil' || substr(fallback2, 8)
  WHERE fallback2 = 'harness' OR fallback2 LIKE 'harness:%';
INSERT INTO feature_usage (day, name, count, first, last)
  SELECT day, 'backend:anvil', count, first, last FROM feature_usage WHERE name = 'backend:harness'
  ON CONFLICT (day, name) DO UPDATE SET count = count + excluded.count,
    first = min(first, excluded.first), last = max(last, excluded.last);
DELETE FROM feature_usage WHERE name = 'backend:harness';
UPDATE eval_state SET body = replace(replace(body, '\"harness:', '\"anvil:'), '\"harness\"', '\"anvil\"')
  WHERE body LIKE '%\"harness%';
";

/// agy rename backfill (Anvil spec step 2, owner 2026-11-05): every stored `gemini` backend key
/// in the bot tables becomes `agy`, once (a schema step, logged as `store: migrated` with its
/// `rows`). `geminix`, `short:gemini` and an eval arm named `gemini` stay; old keys still read
/// ([`agy::OLD_KEY`]), so a row this misses keeps working.
const AGY_BACKFILL: &str = "
UPDATE transcript SET backend = 'agy' WHERE backend = 'gemini';
UPDATE pending_jobs SET backend = 'agy' WHERE backend = 'gemini';
UPDATE turn_usage SET backend = 'agy' WHERE backend = 'gemini';
UPDATE kanban_boards SET backend = 'agy' WHERE backend = 'gemini';
UPDATE kanban_cards SET backend = 'agy' WHERE backend = 'gemini';
UPDATE lead SET primary_backend = 'agy' WHERE primary_backend = 'gemini';
UPDATE lead SET fallback = 'agy' WHERE fallback = 'gemini';
UPDATE lead SET fallback2 = 'agy' WHERE fallback2 = 'gemini';
INSERT INTO feature_usage (day, name, count, first, last)
  SELECT day, 'backend:agy', count, first, last FROM feature_usage WHERE name = 'backend:gemini'
  ON CONFLICT (day, name) DO UPDATE SET count = count + excluded.count,
    first = min(first, excluded.first), last = max(last, excluded.last);
DELETE FROM feature_usage WHERE name = 'backend:gemini';
UPDATE eval_state SET body = replace(replace(body, '\"target\":\"gemini\"', '\"target\":\"agy\"'),
    '\"judge\":\"gemini\"', '\"judge\":\"agy\"')
  WHERE body LIKE '%\"gemini\"%';
";

// Inert since `!lead` was deleted; history is never deleted: the tables stay, nothing reads them.
// Each string is a step of [`MIGRATIONS`], byte for byte as shipped.
const LEAD_SCHEMA: &str = "CREATE TABLE lead (
    channel_id INTEGER PRIMARY KEY,
    enabled INTEGER NOT NULL,
    primary_backend TEXT NOT NULL,
    fallback TEXT,
    fallback2 TEXT,
    max_rounds INTEGER NOT NULL,
    strategy TEXT NOT NULL
);
CREATE TABLE lead_model (
    channel_id INTEGER NOT NULL,
    slot TEXT NOT NULL,
    model TEXT NOT NULL,
    effort TEXT,
    PRIMARY KEY (channel_id, slot)
);";

// inert since !lead was deleted; history is never deleted
const LEAD_EXTRA_REPO_SCHEMA: &str =
    "ALTER TABLE lead ADD COLUMN repo_epoch INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lead ADD COLUMN extra_repo TEXT;
CREATE TRIGGER lead_repo_reset AFTER UPDATE OF enabled ON lead
WHEN OLD.enabled != NEW.enabled BEGIN
    UPDATE lead SET repo_epoch = OLD.repo_epoch + 1, extra_repo = NULL
    WHERE channel_id = NEW.channel_id;
END;";

// inert since !lead was deleted; history is never deleted
const LEAD_PHASE_SCHEMA: &str = "ALTER TABLE lead ADD COLUMN mode TEXT NOT NULL DEFAULT 'full';
ALTER TABLE lead ADD COLUMN phase TEXT NOT NULL DEFAULT 'design';
ALTER TABLE lead ADD COLUMN design_doc TEXT;
ALTER TABLE lead ADD COLUMN base_sha TEXT;
ALTER TABLE lead ADD COLUMN goldfish TEXT;";

// inert since !lead was deleted; history is never deleted
const LEASE_SCHEMA: &str = "CREATE TABLE leases (
    repo_key TEXT PRIMARY KEY,
    holder_channel INTEGER NOT NULL,
    job_id TEXT NOT NULL,
    scope TEXT NOT NULL,
    acquired_at INTEGER NOT NULL,
    renewed_at INTEGER NOT NULL,
    took_over_from TEXT
);";

/// The bot's SQLite schema, for [`common::store::open`].
/// This exe's build version `vYYYY.MM.DD.HHMMSS` ([`build_version`], docs/tray.md#version).
pub const VERSION: &str = env!("SAENGHARNESS_BUILD_VERSION");

pub const MIGRATIONS: common::store::Migrations = common::store::Migrations {
    crate_name: "bot",
    steps: &[
        "CREATE TABLE outbox (
            job_id TEXT PRIMARY KEY,
            channel_id INTEGER NOT NULL,
            chunks TEXT NOT NULL,
            queued_at REAL NOT NULL,
            late INTEGER NOT NULL
        );",
        "CREATE TABLE cards (
            id INTEGER PRIMARY KEY,
            kind TEXT NOT NULL,
            channel_id INTEGER NOT NULL,
            message_id INTEGER NOT NULL UNIQUE,
            state TEXT NOT NULL,
            choice TEXT,
            created_at REAL NOT NULL,
            expires_at REAL
        );",
        "CREATE TABLE restart_marker (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            body TEXT NOT NULL
        );",
        "CREATE TABLE dashboard (
            channel_id INTEGER PRIMARY KEY,
            message_id INTEGER NOT NULL
        );",
        crate::claude::account::SCHEMA,
        crate::agy::profile::SCHEMA,
        crate::live_progress::SCHEMA,
        crate::session::pending::SCHEMA,
        crate::session::transcript::SCHEMA,
        crate::clear::CARRYOVER_SCHEMA,
        // The M5.9 harness model store; dropped by M10.4e below, kept so step order holds.
        "CREATE TABLE harness_models (backend TEXT PRIMARY KEY, model TEXT NOT NULL);",
        crate::gate::SCHEMA,
        crate::goal::SCHEMA,
        crate::preference::SCHEMA,
        crate::tree_watch::SCHEMA,
        crate::verify_gate::SCHEMA,
        crate::self_repair::SCHEMA,
        crate::report::SCHEMA,
        crate::loop_runs::SCHEMA,
        crate::skills::SCHEMA,
        crate::budget::SCHEMA,
        LEASE_SCHEMA,
        crate::feedback::SCHEMA,
        crate::learning::SCHEMA,
        LEAD_SCHEMA,
        crate::prompt_eval::SCHEMA,
        crate::work::SCHEMA,
        crate::kanban::SCHEMA,
        crate::lounge::SCHEMA,
        crate::feature_usage::SCHEMA,
        // M10.4b / M10.4d: one-time rewrites of retired backend keys, already applied; kept empty
        // so the step count (the stored schema version) stays the same.
        "",
        "",
        // M10.4e: harness models come from the profile; the per-backend pick table is gone.
        "DROP TABLE IF EXISTS harness_models;",
        crate::turn_usage::SCHEMA,
        crate::i18n::SCHEMA,
        // Owner 2026-10-26: the dashboard is two messages; the second holds the backend parts.
        "ALTER TABLE dashboard ADD COLUMN backend_message_id INTEGER;",
        // M11 T5: a harness `schedule_wakeup` is a one-shot task, deleted once it fires.
        "ALTER TABLE scheduled_tasks ADD COLUMN once INTEGER NOT NULL DEFAULT 0;",
        // Owner 2026-10-27: the sub-agent screen is a third message, shown only on harness.
        "ALTER TABLE dashboard ADD COLUMN sub_agent_message_id INTEGER;",
        // Owner 2026-10-28: the goal loop (Antigravity `/goal`): on, continuations, cap.
        crate::goal::LOOP_SCHEMA,
        // Owner 2026-11-03: the dashboard 🧰 craft provider pick (craft-anything / REA).
        crate::craft::SCHEMA,
        // Owner 2026-11-04: a failed-over thread's home account, for the failback.
        "ALTER TABLE claude_account_pin ADD COLUMN home TEXT;",
        // Owner 2026-11-05 (Anvil rename): the `harness` backend key is `anvil` now.
        ANVIL_BACKFILL,
        // Owner 2026-11-05 (Anvil spec step 2): the `gemini` backend key is `agy` now.
        AGY_BACKFILL,
        // Owner 2026-11-09: jobs parked while an update drains, replayed by the successor.
        crate::update::SCHEMA,
        // Owner 2026-11-09: a wakeup waits for the owner's confirm card (`lounge::WAKE_*`).
        crate::lounge::STATE_SCHEMA,
        // Owner 2026-11-11: another repo's job id waits for the owner's ✅ (`job_hold`).
        crate::job_hold::SCHEMA,
        // Owner 2026-11-14: unattended goal loops (failed-turn count, wall-clock deadline).
        crate::goal::RETRY_SCHEMA,
        // Owner 2026-11-15: when the goal loop started, for the block's time spent.
        crate::goal::STARTED_SCHEMA,
        // Owner 2026-11-18: the draining notice the successor replaces (`update::Notice`).
        crate::update::NOTICE_SCHEMA,
        // Owner 2026-11-19: goal item progress and the loop's no-progress count.
        crate::goal::PROGRESS_SCHEMA,
        LEAD_EXTRA_REPO_SCHEMA,
        // Keep shipped migration numbers stable. Add new steps at the end.
        crate::work::AUTO_SCHEMA,
        // Owner 2026-11-21: LLM self-feedback (the card, `!feedback`, the per-repo item store).
        crate::llm_feedback::SCHEMA,
        // Owner 2026-11-22: the `!auto` follow-up loop's per-thread state.
        crate::auto_chip::SCHEMA,
        // Owner 2026-11-23 (ROADMAP §5.2): the job's `TurnKind` on its pending marker.
        crate::session::pending::KIND_SCHEMA,
        // Owner 2026-11-23 (ROADMAP §5.1 decision 4): the `!auto` chain's turn count and start.
        crate::auto_chip::LIMIT_SCHEMA,
        // Owner 2026-11-23 (ROADMAP §2): the thread that owns a repo goal's loop.
        crate::goal::LOOP_CHANNEL_SCHEMA,
        // ROADMAP §5.3: one `loop_switch` table for `!work` and `!kanban`, seeded from the old rows.
        crate::card_job::SWITCH_SCHEMA,
        // ROADMAP2 M3 (2026-11-24): EGM mode / phase / design doc / base sha / goldfish slot.
        LEAD_PHASE_SCHEMA,
        // Owner 2026-11-24 (ROADMAP4 M2): the `!auto` chain's ledger of queued chips.
        crate::auto_chip::SEEN_SCHEMA,
        // Owner 2026-11-27: the feedback row's app version and the answering agent's role.
        crate::llm_feedback::VERSION_SCHEMA,
        crate::llm_feedback::ROLE_SCHEMA,
        // Owner 2026-11-28: the `/work` Taskboard mirror `!work sync` fills (docs/work-board.md).
        crate::work::board::SCHEMA,
        // Owner 2026-11-29 (token-efficiency L6): per-call and per-tool telemetry rows.
        crate::call_usage::CALL_SCHEMA,
        crate::call_usage::TOOL_SCHEMA,
        // Owner 2026-11-29: `!work now` approval cards and the row's group (work-now-approval.md).
        crate::work::APPROVAL_SCHEMA,
        // Owner 2026-12-03: the feedback item's proposed fix (docs/llm-feedback.md).
        crate::llm_feedback::FIX_SCHEMA,
        // Owner 2026-12-05: the `grok` backend's dashboard model/effort pick (docs/grok-cli.md).
        crate::grok::profile::SCHEMA,
        // Owner 2026-12-05: the `codex` backend's dashboard model/effort pick (docs/codex-cli.md).
        crate::codex::profile::SCHEMA,
        // Owner 2026-12-05: per-repo owner author emails, one author for the solo check.
        crate::owner_emails::SCHEMA,
        // Owner 2026-12-07: the per-thread settings card (mode, parked first turn).
        crate::thread_settings::SCHEMA,
        // Owner 2026-12-07: thread settings phase 2, the workspace (phase-1 rows read worktree).
        crate::thread_settings::WORKSPACE_SCHEMA,
        // Owner 2026-12-08: workspace switch, the branch to return to and the one-shot prompt flag.
        crate::thread_settings::SWITCH_SCHEMA,
        // Owner 2026-12-09: `!work now` per-sprint run-all summaries (work-sprint-batch.md).
        crate::work::BATCH_SCHEMA,
        // Owner 2026-12-09: mode switch any time, the one-shot `mode_switch` prompt flag.
        crate::thread_settings::MODE_NOTE_SCHEMA,
        // Owner 2026-12-11: pick which cards a sprint batch runs (work-batch-pick.md).
        crate::work::BATCH_PICK_SCHEMA,
    ],
};
