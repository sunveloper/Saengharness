//! Bot features the harness runs in-process. The harness never links the bot, so the bin wires
//! bot functions into harness seams here, before the agent starts. docs/harness.md.

/// Install every seam. Each adapter reads its per-turn env (set by the bot's `harness_turn`)
/// at call time and stays inert when that env is unset.
pub fn install() {
    harness::tools::files::set_read_gate(Box::new(read_gate));
    harness::tools::set_host_tools(Box::new(host_tools));
}

/// Set by [`prompt_hook`] on a pressed review turn: the `memory` tool then stages a
/// replace/remove (TS `createMemoryTurn(nudge !== null)`). One process = one turn.
static REVIEW_TURN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The curated memory review turn (design prompt-injections step 3 B, 2026-12-07): the nudge is
/// an owner-pressed "review memory" button now, never appended by count. On the turn that
/// button started (its prompt holds `NUDGE_TAG`) the hook appends only the delete rule
/// (`NUDGE_GATE`) and marks the turn a review turn; any other turn gets nothing.
pub fn prompt_hook() -> harness::run::PromptHook {
    Box::new(|prompt, history, tools| {
        let block =
            bot::memory_tool::review_nudge(prompt, history, tools, &|k| std::env::var(k).ok())?;
        REVIEW_TURN.store(true, std::sync::atomic::Ordering::Relaxed);
        log(
            harness::log::Level::Info,
            "memory tool: review nudge added",
            serde_json::json!({ "history": history.len() }),
        );
        Some(block)
    })
}

/// The bot tools this turn gets: the memory tools only while the memory API runs; the curated
/// `memory` tool when the bot set its env.
///
/// Retired 2026-12-02: the Gemini sub-agent tool is not offered any more (Gemini/agy is
/// disabled). [`SubagentTool`] stays compiled but no caller registers it.
fn host_tools() -> Vec<Box<dyn harness::tools::Tool>> {
    let mut tools: Vec<Box<dyn harness::tools::Tool>> = Vec::new();
    if std::env::var(bot::mcp_subagent::SESSION_DIR_ENV).is_ok_and(|d| !d.trim().is_empty()) {
        log(
            harness::log::Level::Info,
            "subagent tool: skipped",
            serde_json::json!({ "reason": "Gemini (agy) is disabled" }),
        );
    } else {
        log(
            harness::log::Level::Info,
            "subagent tool: skipped",
            serde_json::json!({ "reason": "no sub-agent env this turn" }),
        );
    }
    if std::env::var(bot::memory_tool::DB_ENV).is_ok_and(|d| !d.trim().is_empty()) {
        tools.push(Box::new(CuratedMemoryTool {
            def: bot::memory_tool::harness_tool(),
            turn: std::sync::Mutex::new(memory::curated::ToolTurn::new(false)),
        }));
    } else {
        log(
            harness::log::Level::Info,
            "memory tool: skipped",
            serde_json::json!({ "reason": "no curated memory env this turn" }),
        );
    }
    if std::env::var(bot::mcp_memory::URL_ENV).is_ok_and(|u| !u.trim().is_empty()) {
        tools.extend(
            bot::mcp_memory::harness_tools()
                .into_iter()
                .map(|t| Box::new(MemoryTool(t)) as Box<dyn harness::tools::Tool>),
        );
    } else {
        log(
            harness::log::Level::Info,
            "memory tools: skipped",
            serde_json::json!({ "reason": "memory API not running this turn" }),
        );
    }
    if std::env::var(bot::wakeup::DB_ENV).is_ok_and(|d| !d.trim().is_empty()) {
        tools.push(Box::new(WakeupTool));
    } else {
        log(
            harness::log::Level::Info,
            "schedule_wakeup: skipped",
            serde_json::json!({ "reason": "no scheduler env this turn" }),
        );
    }
    if std::env::var(bot::craft::ARGV_ENV).is_ok_and(|a| !a.trim().is_empty()) {
        if let Some(gateway) = bot::craft::Gateway::from_env() {
            let gateway = std::sync::Arc::new(std::sync::Mutex::new(gateway));
            tools.extend(
                bot::craft::harness_tools().into_iter().map(|t| {
                    Box::new(CraftTool(t, gateway.clone())) as Box<dyn harness::tools::Tool>
                }),
            );
        }
    } else {
        log(
            harness::log::Level::Info,
            "craft tools: skipped",
            serde_json::json!({ "reason": "no craft command this turn" }),
        );
    }
    tools.extend(roblox_tools(&|k| std::env::var(k).ok()));
    tools.extend(computer_tools(&|k| std::env::var(k).ok()));
    tools.extend(rust_anything_tools(&|k| std::env::var(k).ok()));
    tools
}

/// A sub-agent that is not `role`: a main-agent-only bundle stays off. The role's own child
/// gets it (ROADMAP §Per-role tools: rust-anything for `coder`, computer use for `reviewer`);
/// `tools::all_with` then keeps only the role's row.
fn child_except(role: harness::roles::Role) -> bool {
    harness::tools::agents::nested()
        && harness::roles::Role::of(&harness::tools::agents::parent_id()) != Some(role)
}

/// 🦀 rust-anything (owner 2026-11-18, base tool like computer use): the gateway three over one
/// lazily started `rust-anything mcp`; main agent only. The env is what creates them
/// (`bot::rust_anything::turn_env`).
fn rust_anything_tools(get: &dyn Fn(&str) -> Option<String>) -> Vec<Box<dyn harness::tools::Tool>> {
    if child_except(harness::roles::Role::Coder) {
        return Vec::new();
    }
    let Some(gateway) = bot::rust_anything::from_env(get) else {
        return Vec::new();
    };
    let specs = bot::rust_anything::specs();
    log(
        harness::log::Level::Info,
        "rust tools: offered",
        serde_json::json!({ "tools": specs.len() }),
    );
    let gateway = std::sync::Arc::new(std::sync::Mutex::new(gateway));
    specs
        .into_iter()
        .map(|spec| {
            let gw = gateway.clone();
            let target = spec.target.clone();
            Box::new(McpHostTool {
                label: "rust",
                name: spec.name,
                description: spec.description,
                parameters: spec.parameters,
                run: Box::new(move |args| {
                    let mut gw = gw.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    bot::rust_anything::run(&mut gw, &target, args)
                }),
            }) as Box<dyn harness::tools::Tool>
        })
        .collect()
}

/// 🎮 Roblox Studio (`!tool on`, owner 2026-11-07): the main agent only (a sub-agent inherits the
/// env but never the bundle, like `browser`).
fn roblox_tools(get: &dyn Fn(&str) -> Option<String>) -> Vec<Box<dyn harness::tools::Tool>> {
    if harness::tools::agents::nested() {
        return Vec::new();
    }
    let Some((mut gateway, direct)) = bot::roblox::from_env(get) else {
        return Vec::new();
    };
    let specs = bot::roblox::specs(&mut gateway, &direct);
    log(
        harness::log::Level::Info,
        "roblox tools: offered",
        serde_json::json!({ "tools": specs.len(), "direct": direct.len() }),
    );
    let gateway = std::sync::Arc::new(std::sync::Mutex::new(gateway));
    specs
        .into_iter()
        .map(|spec| {
            let gw = gateway.clone();
            let target = spec.target.clone();
            Box::new(McpHostTool {
                label: "roblox",
                name: spec.name,
                description: spec.description,
                parameters: spec.parameters,
                run: Box::new(move |args| {
                    let mut gw = gw.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    bot::roblox::run(&mut gw, &target, args)
                }),
            }) as Box<dyn harness::tools::Tool>
        })
        .collect()
}

/// 🖥️ Computer Use (owner 2026-11-10, base tool: no `!tool on`, no consent): `computer_use` + the
/// gateway three over one shared `bot::computer::Computer` (sticky target + lazily started
/// cua-driver); main agent only. The env is what creates them (`bot::computer::turn_env`).
fn computer_tools(get: &dyn Fn(&str) -> Option<String>) -> Vec<Box<dyn harness::tools::Tool>> {
    if child_except(harness::roles::Role::Reviewer) {
        return Vec::new();
    }
    let Some(computer) = bot::computer::from_env(get) else {
        return Vec::new();
    };
    let specs = bot::computer::specs();
    log(
        harness::log::Level::Info,
        "computer tools: offered",
        serde_json::json!({ "tools": specs.len() }),
    );
    let computer = std::sync::Arc::new(std::sync::Mutex::new(computer));
    specs
        .into_iter()
        .map(|spec| {
            let c = computer.clone();
            let target = spec.target.clone();
            Box::new(McpHostTool {
                label: "computer",
                name: spec.name,
                description: spec.description,
                parameters: spec.parameters,
                run: Box::new(move |args| {
                    let mut c = c.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    c.run(&target, args)
                }),
            }) as Box<dyn harness::tools::Tool>
        })
        .collect()
}

/// One model-facing tool over a shared MCP gateway (roblox, computer). `run` does blocking stdio
/// round trips (up to `bot::craft::TIMEOUT`), so it is called on a scoped thread. Pictures come
/// back as a parts array (`media()`), so the loop sends them to the model like `read_files` does.
struct McpHostTool {
    label: &'static str,
    name: String,
    description: String,
    parameters: serde_json::Value,
    run:
        Box<dyn Fn(serde_json::Map<String, serde_json::Value>) -> bot::roblox::Reply + Send + Sync>,
}

impl harness::tools::Tool for McpHostTool {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: self.name.clone(),
            description: Some(self.description.clone()),
            parameters: self.parameters.clone(),
        }
    }

    fn media(&self) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        input: serde_json::Value,
        _ctx: &'a harness::tools::ToolCtx,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<String, harness::tools::ToolError>> + Send + 'a>,
    > {
        Box::pin(async move {
            // silent-ok: non-object tool input means no args; the server reports missing fields
            let args = input.as_object().cloned().unwrap_or_default();
            // Blocking stdio round trips (up to `bot::craft::TIMEOUT`): off the async worker.
            let reply = std::thread::scope(|s| {
                s.spawn(|| (self.run)(args))
                    .join()
                    .unwrap_or_else(|_| bot::roblox::Reply {
                        text: format!("{}: gateway panicked", self.label),
                        is_error: true,
                        ..Default::default()
                    })
            });
            log(
                harness::log::Level::Info,
                &format!("{} tools: called", self.label),
                serde_json::json!({ "tool": self.name, "error": reply.is_error, "images": reply.images.len() }),
            );
            Ok(roblox_output(reply))
        })
    }
}

/// The tool output: plain text, or with pictures the parts array `image::split_output` reads.
fn roblox_output(reply: bot::roblox::Reply) -> String {
    let text = if reply.is_error {
        format!("Error: {}", reply.text)
    } else {
        reply.text
    };
    if reply.images.is_empty() {
        return text;
    }
    let note = format!(
        "{text}\n[IMAGE] {} picture(s) follow this result.",
        reply.images.len()
    );
    let mut parts = vec![serde_json::json!({ "type": "json", "value": note.trim_start() })];
    parts.extend(reply.images.into_iter().map(|(media_type, data)| {
        serde_json::json!({ "type": "media", "data": data, "mediaType": media_type })
    }));
    serde_json::Value::Array(parts).to_string()
}

fn log(level: harness::log::Level, msg: &str, fields: serde_json::Value) {
    // The bot's own tracing has no subscriber in the harness process: log on its stderr.
    harness::log::Logger::from_env().stderr(level, msg, Some(fields));
}

/// `repo-memory__mem_search` / `__outline` / `__unfold` over `bot::mcp_memory`.
struct MemoryTool(bot::mcp_memory::HarnessTool);

impl harness::tools::Tool for MemoryTool {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: self.0.name.clone(),
            description: Some(self.0.description.clone()),
            parameters: self.0.parameters.clone(),
        }
    }

    fn call<'a>(
        &'a self,
        input: serde_json::Value,
        _ctx: &'a harness::tools::ToolCtx,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<String, harness::tools::ToolError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let cfg = bot::mcp_memory::Config::from_env();
            let out = bot::mcp_memory::harness_call(
                self.0.tool,
                input,
                &cfg,
                &bot::mcp_memory::CodegraphFolds,
            );
            if out.is_null() {
                log(
                    harness::log::Level::Warn,
                    "memory tools: no answer",
                    serde_json::json!({ "tool": self.0.tool }),
                );
                return Err(harness::tools::ToolError::Crash("no answer".into()));
            }
            log(
                harness::log::Level::Info,
                "memory tools: called",
                serde_json::json!({ "tool": self.0.tool, "error": out.get("errorMessage").is_some() }),
            );
            harness::tools::json(out)
        })
    }
}

/// `craft__craft_find` / `__craft_schema` / `__craft_call` over one lazily started
/// `bot::craft::Gateway`.
struct CraftTool(
    bot::mcp_memory::HarnessTool,
    std::sync::Arc<std::sync::Mutex<bot::craft::Gateway>>,
);

impl harness::tools::Tool for CraftTool {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: self.0.name.clone(),
            description: Some(self.0.description.clone()),
            parameters: self.0.parameters.clone(),
        }
    }

    fn call<'a>(
        &'a self,
        input: serde_json::Value,
        _ctx: &'a harness::tools::ToolCtx,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<String, harness::tools::ToolError>> + Send + 'a>,
    > {
        Box::pin(async move {
            // silent-ok: non-object tool input means no args; the tool reports missing fields
            let args = input.as_object().cloned().unwrap_or_default();
            // Blocking stdio round trips (up to `bot::craft::TIMEOUT`): off the async worker.
            let (text, is_error) = std::thread::scope(|s| {
                s.spawn(|| {
                    let mut gw = self
                        .1
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    gw.run_tool(self.0.tool, &args)
                })
                .join()
                .unwrap_or_else(|_| ("craft: gateway panicked".into(), true))
            });
            log(
                harness::log::Level::Info,
                "craft tools: called",
                serde_json::json!({ "tool": self.0.tool, "error": is_error }),
            );
            // The server's own error (bad input, unknown tool) is an answer the model acts on, not a crash.
            Ok(if is_error {
                format!("Error: {text}")
            } else {
                text
            })
        })
    }
}

/// `schedule_wakeup` over `bot::wakeup`: a one-shot scheduled task for this thread in bot.db.
struct WakeupTool;

impl harness::tools::Tool for WakeupTool {
    fn def(&self) -> common::llm::ToolDef {
        let (name, description, parameters) = bot::wakeup::schema();
        common::llm::ToolDef {
            name,
            description: Some(description),
            parameters,
        }
    }

    fn call<'a>(
        &'a self,
        input: serde_json::Value,
        _ctx: &'a harness::tools::ToolCtx,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<String, harness::tools::ToolError>> + Send + 'a>,
    > {
        Box::pin(async move {
            // SQLite under a busy timeout: keep the other runtime workers free.
            let out = tokio::task::block_in_place(|| {
                bot::wakeup::call_now(&input, &|k| std::env::var(k).ok())
            });
            let error = out.get("errorMessage").and_then(serde_json::Value::as_str);
            log(
                if error.is_some_and(|e| e.contains("store")) {
                    harness::log::Level::Warn
                } else {
                    harness::log::Level::Info
                },
                "schedule_wakeup: called",
                serde_json::json!({ "task": out.get("taskId"), "error": error }),
            );
            // Unconditional (not the log threshold): the bot's reply notice reads it.
            if let Some(line) = bot::wakeup::marker(&input, &out) {
                eprintln!("{line}");
            }
            harness::tools::json(out)
        })
    }
}

/// `memory` over `bot::memory_tool`: the curated MEMORY/USER stores on the bot DB. One run =
/// one turn, so the consolidation cap lives here. A staged write waits on `!memory pending`.
struct CuratedMemoryTool {
    def: bot::mcp_memory::HarnessTool,
    turn: std::sync::Mutex<memory::curated::ToolTurn>,
}

impl harness::tools::Tool for CuratedMemoryTool {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: self.def.name.clone(),
            description: Some(self.def.description.clone()),
            parameters: self.def.parameters.clone(),
        }
    }

    fn call<'a>(
        &'a self,
        input: serde_json::Value,
        _ctx: &'a harness::tools::ToolCtx,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<String, harness::tools::ToolError>> + Send + 'a>,
    > {
        Box::pin(async move {
            // SQLite under a busy timeout: keep the other runtime workers free.
            let out = tokio::task::block_in_place(|| {
                let mut turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
                turn.review_turn = REVIEW_TURN.load(std::sync::atomic::Ordering::Relaxed);
                bot::memory_tool::harness_call(input, &mut turn, &|k| std::env::var(k).ok())
            });
            // silent-ok: Option, a result without an error field is a success
            let error = out["error"].as_str().unwrap_or_default();
            log(
                if error.starts_with("Memory store error") {
                    harness::log::Level::Warn
                } else {
                    harness::log::Level::Info
                },
                "memory tool: called",
                serde_json::json!({
                    "success": out["success"].as_bool().unwrap_or(false),
                    "staged": out["staged"].as_bool().unwrap_or(false)
                        || out["proposal_staged"].as_bool().unwrap_or(false),
                    "error": error,
                }),
            );
            harness::tools::json(out)
        })
    }
}

/// `gemini-subagent__gemini_subagent` over `bot::mcp_subagent`: one agy call per prompt, the
/// thread's agy conversation resumed from the session dir.
///
/// Retired 2026-12-02 (Gemini/agy disabled): never registered; kept compiled so the adapter and
/// its [`bot::mcp_subagent::AgyCall`] refusal stay honest.
#[allow(dead_code)]
struct SubagentTool(bot::mcp_memory::HarnessTool);

impl harness::tools::Tool for SubagentTool {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: self.0.name.clone(),
            description: Some(self.0.description.clone()),
            parameters: self.0.parameters.clone(),
        }
    }

    fn call<'a>(
        &'a self,
        input: serde_json::Value,
        _ctx: &'a harness::tools::ToolCtx,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<String, harness::tools::ToolError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let agy = bot::mcp_subagent::AgyCall::from_env();
            let started = std::time::Instant::now();
            // agy runs for up to its timeout: keep the other runtime workers free.
            let out = tokio::task::block_in_place(|| {
                bot::mcp_subagent::harness_call(input, &mut |prompt| agy.call(prompt))
            });
            // silent-ok: Option, a non-string result has no text to classify
            let text = out.as_str().unwrap_or_default();
            let error = text.starts_with("Gemini error") || text == "prompt is required";
            log(
                if error {
                    harness::log::Level::Warn
                } else {
                    harness::log::Level::Info
                },
                "subagent tool: called",
                serde_json::json!({
                    "ms": started.elapsed().as_millis() as u64,
                    "model": agy.model,
                    "error": error,
                    "len": text.len(),
                }),
            );
            harness::tools::json(out)
        })
    }
}

/// read_files gate: `bot::read_gate` over the context in `SAENGHARNESS_READ_GATE`.
fn read_gate(
    paths: &[String],
    _cwd: &std::path::Path,
) -> std::collections::HashMap<String, String> {
    let Some(context) = std::env::var_os(bot::read_gate::HARNESS_ENV) else {
        return Default::default();
    };
    let context = std::path::Path::new(&context);
    if !context.is_file() {
        log(
            harness::log::Level::Warn,
            "read_files: read gate skipped",
            serde_json::json!({
                "context": context.to_string_lossy(),
                "reason": "context missing, fail open",
            }),
        );
        return Default::default();
    }
    // silent-ok: no memory token in env means an empty token
    let token = std::env::var(bot::mcp_memory::TOKEN_ENV).unwrap_or_default();
    bot::read_gate::harness_notes(paths, context, &token, &bot::mcp_memory::CodegraphFolds)
}

#[cfg(test)]
mod tests {
    //! The adapters run through the seams they install: `install()` wires
    //! `host_tools` into `harness::tools::all()` (the adapters come back as boxes)
    //! and `read_gate` into `read_files` (a whole-file read calls it). Every adapter
    //! reads its per-turn env at call time and stays inert when a var is unset, so
    //! each test scrubs the host's leaked `SAENGHARNESS_*` turn env, sets its own, and
    //! removes it on drop (even through a panic). All tests take one serial mutex:
    //! env and the seams' static state are process-global. Real side effects stay
    //! small but real: a wakeup row and a curated memory add land in a temp bot.db,
    //! while the memory API, the craft server and agy stay unreachable on purpose (their full
    //! round trips run in the `smoke_*` files).
    use harness::tools::{Tool, ToolCtx, ToolError};
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use super::{install, prompt_hook};

    /// Every env key the adapters read (and the host process leaks into a test run).
    const TURN_ENV_KEYS: &[&str] = &[
        bot::mcp_subagent::SESSION_DIR_ENV,
        bot::memory_tool::DB_ENV,
        bot::memory_tool::PROJECT_ENV,
        bot::memory_tool::APPROVAL_ENV,
        // `memory_tool::ENABLED_ENV`/`USER_ENABLED_ENV` are private consts.
        "SAENGHARNESS_MEMORY_ENABLED",
        "SAENGHARNESS_MEMORY_USER_ENABLED",
        bot::memory_tool::NUDGE_INTERVAL_ENV,
        bot::mcp_memory::URL_ENV,
        bot::mcp_memory::TOKEN_ENV,
        bot::wakeup::DB_ENV,
        bot::wakeup::CHANNEL_ENV,
        bot::craft::ARGV_ENV,
        bot::craft::CATALOG_ENV,
        bot::read_gate::HARNESS_ENV,
        bot::roblox::ARGV_ENV,
        bot::roblox::DIRECT_ENV,
        bot::roblox::CATALOG_ENV,
        bot::computer::ARGV_ENV,
        bot::computer::CATALOG_ENV,
        bot::rust_anything::ARGV_ENV,
        bot::rust_anything::CATALOG_ENV,
        harness::tools::agents::DEPTH_ENV,
    ];

    /// The keys the host env leaks: the adapter env must start scrubbed in every test.
    fn scrub() {
        for key in TURN_ENV_KEYS {
            unsafe { std::env::remove_var(key) };
        }
    }

    /// One test's turn env: scrub the host's leaked keys, set `pairs`, remove them on drop.
    struct TurnEnv(Vec<&'static str>);

    impl TurnEnv {
        fn set(pairs: &[(&'static str, &str)]) -> Self {
            scrub();
            for (key, value) in pairs {
                unsafe { std::env::set_var(key, value) };
            }
            Self(pairs.iter().map(|(key, _)| *key).collect())
        }
    }

    impl Drop for TurnEnv {
        fn drop(&mut self) {
            for key in &self.0 {
                unsafe { std::env::remove_var(key) };
            }
        }
    }

    /// Env and the installed seams are process-global: the whole binary shares them.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tool_ctx(cwd: &Path) -> ToolCtx {
        ToolCtx {
            cwd: cwd.to_path_buf(),
            session_dir: cwd.join("builtin-seams-session"),
            read_allow: Vec::new(),
            read_allow_all: false,
        }
    }

    /// The adapters call `tokio::task::block_in_place`, so a multi-thread runtime it is.
    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(fut)
    }

    fn call(tool: &dyn Tool, input: Value) -> Result<String, ToolError> {
        let ctx = tool_ctx(&std::env::temp_dir());
        block_on(tool.call(input, &ctx))
    }

    /// The harness's tools this turn: the built-ins plus whatever `host_tools` adds under `env`.
    /// Installs the seams first (a OnceLock no-op after the first call).
    fn all_tools() -> Vec<Box<dyn Tool>> {
        install();
        harness::tools::all(&std::env::temp_dir(), None)
    }

    fn named<'a>(tools: &'a [Box<dyn Tool>], name: &str) -> &'a dyn Tool {
        let tool = tools
            .iter()
            .find(|t| t.def().name == name)
            .unwrap_or_else(|| {
                let names: Vec<String> = tools.iter().map(|t| t.def().name).collect();
                panic!("tool {name} not offered: {names:?}")
            });
        &**tool
    }

    /// One adapter call by name through the installed seams; the walk covers every `def()`.
    fn call_named(name: &str, input: Value) -> Result<String, ToolError> {
        let tools = all_tools();
        call(named(&tools, name), input)
    }

    /// The host tools `all()` must and must not offer, per test.
    const HOST_TOOLS: [&str; 8] = [
        "memory",
        "repo-memory__mem_search",
        "repo-memory__outline",
        "repo-memory__unfold",
        "schedule_wakeup",
        "craft__craft_find",
        "craft__craft_schema",
        "craft__craft_call",
    ];

    fn temp_db(dir: &Path) -> PathBuf {
        dir.join("bot.db")
    }

    #[test]
    fn install_wires_host_tools_and_read_gate_once() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let db = temp_db(dir.path());
        let _env = TurnEnv::set(&[
            (
                bot::mcp_subagent::SESSION_DIR_ENV,
                dir.path().to_str().unwrap(),
            ),
            (bot::memory_tool::DB_ENV, db.to_str().unwrap()),
            (bot::mcp_memory::URL_ENV, "http://127.0.0.1:1"),
            (bot::wakeup::DB_ENV, db.to_str().unwrap()),
            (bot::craft::ARGV_ENV, r#"["craft-not-on-path-xyz"]"#),
        ]);
        install();
        let names: Vec<String> = all_tools().iter().map(|t| t.def().name).collect();
        for host_only in HOST_TOOLS {
            assert!(names.iter().any(|n| n == host_only), "{names:?}");
        }
        // The seams are OnceLock: a second install is a no-op, the first adapters stay.
        install();
        let again: Vec<String> = all_tools().iter().map(|t| t.def().name).collect();
        assert_eq!(names, again);
        // 2026-12-02: Gemini/agy is disabled, so its sub-agent tool is never wired.
        assert!(
            !names
                .iter()
                .any(|n| n == "gemini-subagent__gemini_subagent"),
            "{names:?}"
        );
    }

    /// 2026-12-02: Gemini/agy is disabled, so the host tool is never offered — even with the
    /// sub-agent env set — and the retained call refuses with the disabled text.
    #[test]
    fn no_gemini_subagent_tool_is_offered_and_the_call_refuses() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let _env = TurnEnv::set(&[(
            bot::mcp_subagent::SESSION_DIR_ENV,
            dir.path().to_str().unwrap(),
        )]);
        let names: Vec<String> = all_tools().iter().map(|t| t.def().name).collect();
        assert!(
            !names
                .iter()
                .any(|n| n == "gemini-subagent__gemini_subagent"),
            "{names:?}"
        );
        let call = bot::mcp_subagent::AgyCall::from_env();
        assert_eq!(call.call("hi"), bot::mcp_subagent::DISABLED);
    }

    /// 🎮 Roblox Studio (owner 2026-11-07): a server that cannot start still offers the gateway
    /// three (direct tools need its catalog), whose call answers the failure as an error text;
    /// a sub-agent gets none.
    #[test]
    fn roblox_tools_offer_the_gateway_when_the_server_is_down_and_skip_sub_agents() {
        let _serial = serial();
        let argv = r#"["roblox-mcp-not-on-path-xyz"]"#;
        let _env = TurnEnv::set(&[
            (bot::roblox::ARGV_ENV, argv),
            (bot::roblox::DIRECT_ENV, "execute_luau"),
        ]);
        let tools = all_tools();
        let names: Vec<String> = tools
            .iter()
            .map(|t| t.def().name)
            .filter(|n| n.starts_with("roblox__"))
            .collect();
        assert_eq!(names, ["roblox__find", "roblox__schema", "roblox__call"]);
        assert!(named(&tools, "roblox__call").media());
        let out = call(named(&tools, "roblox__find"), json!({ "query": "luau" })).unwrap();
        assert!(out.starts_with("Error: roblox: "), "{out}");
        drop(_env);
        let _nested = TurnEnv::set(&[
            (bot::roblox::ARGV_ENV, argv),
            (harness::tools::agents::DEPTH_ENV, "1"),
        ]);
        assert!(
            !all_tools()
                .iter()
                .any(|t| t.def().name.starts_with("roblox__"))
        );
    }

    /// 🖥️ Computer Use (owner 2026-11-10): the four tools appear with the env set, a dead driver
    /// answers an error text, a sub-agent gets none.
    #[test]
    fn computer_tools_offer_the_four_when_set_and_skip_sub_agents() {
        let _serial = serial();
        let argv = r#"["cua-driver-not-on-path-xyz","mcp"]"#;
        let _env = TurnEnv::set(&[(bot::computer::ARGV_ENV, argv)]);
        let tools = all_tools();
        let names: Vec<String> = tools
            .iter()
            .map(|t| t.def().name)
            .filter(|n| n.starts_with("computer"))
            .collect();
        assert_eq!(
            names,
            [
                "computer_use",
                "computer__find",
                "computer__schema",
                "computer__call"
            ]
        );
        assert!(named(&tools, "computer_use").media());
        let out = call(
            named(&tools, "computer_use"),
            json!({ "action": "list_windows" }),
        )
        .unwrap();
        assert!(out.starts_with("Error: computer: "), "{out}");
        let out = call(named(&tools, "computer_use"), json!({ "action": "fly" })).unwrap();
        assert!(out.starts_with("Error: unknown action"), "{out}");
        drop(_env);
        let _nested = TurnEnv::set(&[
            (bot::computer::ARGV_ENV, argv),
            (harness::tools::agents::DEPTH_ENV, "1"),
        ]);
        assert!(
            !all_tools()
                .iter()
                .any(|t| t.def().name.starts_with("computer"))
        );
    }

    /// 🦀 rust-anything (owner 2026-11-18): the gateway three appear with the env set, a dead
    /// server answers an error text, a sub-agent gets none.
    #[test]
    fn rust_anything_tools_offer_the_gateway_three_and_skip_sub_agents() {
        let _serial = serial();
        let argv = r#"["rust-anything-not-on-path-xyz","mcp"]"#;
        let _env = TurnEnv::set(&[(bot::rust_anything::ARGV_ENV, argv)]);
        let tools = all_tools();
        let names: Vec<String> = tools
            .iter()
            .map(|t| t.def().name)
            .filter(|n| n.starts_with("rust__"))
            .collect();
        assert_eq!(names, ["rust__find", "rust__schema", "rust__call"]);
        let out = call(named(&tools, "rust__find"), json!({ "query": "gate" })).unwrap();
        assert!(out.starts_with("Error: rust: "), "{out}");
        drop(_env);
        let _nested = TurnEnv::set(&[
            (bot::rust_anything::ARGV_ENV, argv),
            (harness::tools::agents::DEPTH_ENV, "1"),
        ]);
        assert!(
            !all_tools()
                .iter()
                .any(|t| t.def().name.starts_with("rust__"))
        );
    }

    /// ROADMAP §Per-role tools: a `coder` child gets rust-anything and a `reviewer` child computer
    /// use (the main-agent-only gates let the role's own child through); every other child none.
    #[test]
    fn a_role_child_gets_its_own_host_bundle_only() {
        let _serial = serial();
        let rust = r#"["rust-anything-not-on-path-xyz","mcp"]"#;
        let computer = r#"["cua-driver-not-on-path-xyz","mcp"]"#;
        let _env = TurnEnv::set(&[
            (bot::rust_anything::ARGV_ENV, rust),
            (bot::computer::ARGV_ENV, computer),
            (harness::tools::agents::DEPTH_ENV, "1"),
        ]);
        let host = |role: &str| -> Vec<String> {
            harness::tools::agents::set_parent(&harness::agent::AgentDef {
                id: role.into(),
                model: String::new(),
            });
            let names = all_tools()
                .iter()
                .map(|t| t.def().name)
                .filter(|n| n.starts_with("rust__") || n.starts_with("computer"))
                .collect();
            harness::tools::agents::set_parent(&harness::agent::AgentDef {
                id: harness::agent::DEFAULT_AGENT.into(),
                model: String::new(),
            });
            names
        };
        assert_eq!(host("coder"), ["rust__find", "rust__schema", "rust__call"]);
        assert_eq!(
            host("reviewer"),
            [
                "computer_use",
                "computer__find",
                "computer__schema",
                "computer__call"
            ]
        );
        assert!(host("scout").is_empty());
        assert!(host("base3").is_empty());
    }

    #[test]
    fn roblox_output_is_text_or_a_parts_array_with_the_pictures() {
        let plain = bot::roblox::Reply {
            text: "ok".into(),
            ..Default::default()
        };
        assert_eq!(super::roblox_output(plain), "ok");
        let shot = bot::roblox::Reply {
            text: String::new(),
            images: vec![("image/jpeg".into(), "QUJD".into())],
            is_error: true,
        };
        let (text, pictures) = harness::tools::image::split_output(&super::roblox_output(shot));
        assert_eq!(
            text,
            "Error: 
[IMAGE] 1 picture(s) follow this result."
        );
        assert_eq!(pictures.len(), 1);
    }

    #[test]
    fn prompt_hook_is_silent_when_the_nudge_is_off() {
        let _serial = serial();
        let _env = TurnEnv::set(&[(bot::memory_tool::NUDGE_INTERVAL_ENV, "0")]);
        let hook = prompt_hook();
        assert!(hook("hello", &[], &["memory".to_string()]).is_none());
    }

    #[test]
    fn prompt_hook_appends_the_gate_only_on_a_pressed_review_turn() {
        let _serial = serial();
        let _env = TurnEnv::set(&[
            (bot::memory_tool::NUDGE_INTERVAL_ENV, "1"),
            ("SAENGHARNESS_MEMORY_USER_ENABLED", "1"),
        ]);
        let hook = prompt_hook();
        let tools = ["memory".to_string()];
        assert!(
            hook("hello", &[], &tools).is_none(),
            "no tag: nothing appended"
        );
        let block = hook(bot::memory_tool::NUDGE_BODY, &[], &tools).expect("pressed review");
        assert_eq!(block, bot::memory_tool::NUDGE_GATE.trim_start());
    }

    /// The bot's `!tool` table and env name match what the harness reads (no shared crate).
    #[test]
    fn the_bot_and_the_harness_agree_on_the_unlockable_tools() {
        assert_eq!(bot::session::UNLOCKABLE_TOOLS, harness::tools::UNLOCKABLE);
        assert_eq!(
            bot::session::UNLOCKED_TOOLS_ENV,
            harness::tools::UNLOCKED_ENV
        );
    }

    #[test]
    fn host_tools_stay_inert_without_turn_env() {
        let _serial = serial();
        let _env = TurnEnv::set(&[]);
        let names: Vec<String> = all_tools().iter().map(|t| t.def().name).collect();
        for host_only in HOST_TOOLS {
            assert!(!names.iter().any(|n| n == host_only), "{names:?}");
        }
    }

    #[test]
    fn host_tools_offer_a_tool_per_set_env() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let db = temp_db(dir.path());
        let _env = TurnEnv::set(&[
            (
                bot::mcp_subagent::SESSION_DIR_ENV,
                dir.path().to_str().unwrap(),
            ),
            (bot::memory_tool::DB_ENV, db.to_str().unwrap()),
            (bot::mcp_memory::URL_ENV, "http://127.0.0.1:1"),
            (bot::wakeup::DB_ENV, db.to_str().unwrap()),
            (bot::craft::ARGV_ENV, r#"["craft-not-on-path-xyz"]"#),
        ]);
        let names: Vec<String> = all_tools().iter().map(|t| t.def().name).collect();
        for name in HOST_TOOLS {
            assert!(names.iter().any(|n| n == name), "{names:?}");
        }
    }

    #[test]
    fn memory_tool_answers_the_api_failure_text() {
        let _serial = serial();
        // Port 1 refuses instantly: the API is down, and the MCP text says so.
        let _env = TurnEnv::set(&[(bot::mcp_memory::URL_ENV, "http://127.0.0.1:1")]);
        let out = call_named("repo-memory__mem_search", json!({ "query": "coverage" })).unwrap();
        assert!(out.contains("mem_search failed"), "{out}");
    }

    #[test]
    fn craft_tool_reports_the_gateway_failure_as_an_answer() {
        let _serial = serial();
        let _env = TurnEnv::set(&[(bot::craft::ARGV_ENV, r#"["craft-not-on-path-xyz"]"#)]);
        // The craft server cannot spawn: the failure is an answer the model acts on, never a crash.
        let out = call_named("craft__craft_schema", json!({})).unwrap();
        assert!(out.starts_with("Error: craft:"), "{out}");
    }

    #[test]
    fn wakeup_tool_schedules_into_the_bot_db() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let _env = TurnEnv::set(&[
            (bot::wakeup::DB_ENV, temp_db(dir.path()).to_str().unwrap()),
            (bot::wakeup::CHANNEL_ENV, "42"),
        ]);
        let out = call_named(
            "schedule_wakeup",
            json!({ "delay_seconds": 60, "prompt": "check the build" }),
        )
        .unwrap();
        let value: Value = serde_json::from_str(&out).unwrap();
        assert!(value["errorMessage"].is_null(), "{out}");
        assert!(!value["taskId"].is_null(), "{out}");
    }

    #[test]
    fn wakeup_tool_reports_a_store_failure_as_a_warning() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        // The DB path is a directory: the store cannot open, and the error names it.
        let _env = TurnEnv::set(&[
            (bot::wakeup::DB_ENV, dir.path().to_str().unwrap()),
            (bot::wakeup::CHANNEL_ENV, "42"),
        ]);
        let out = call_named(
            "schedule_wakeup",
            json!({ "delay_seconds": 60, "prompt": "check the build" }),
        )
        .unwrap();
        assert!(out.contains("scheduler store unavailable"), "{out}");
    }

    #[test]
    fn curated_memory_tool_saves_an_add_on_the_bot_db() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let _env = TurnEnv::set(&[
            (
                bot::memory_tool::DB_ENV,
                temp_db(dir.path()).to_str().unwrap(),
            ),
            (bot::memory_tool::PROJECT_ENV, "coverage-project"),
            ("SAENGHARNESS_MEMORY_ENABLED", "1"),
            (bot::memory_tool::APPROVAL_ENV, "0"),
        ]);
        let out = call_named(
            "memory",
            json!({
                "target": "memory",
                "action": "add",
                "content": "Coverage fact: the harness runs the curated memory tool in-process.",
            }),
        )
        .unwrap();
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["success"], json!(true), "{out}");
        assert!(
            value["error"].as_str().unwrap_or_default().is_empty(),
            "{out}"
        );
    }

    #[test]
    fn curated_memory_tool_reports_a_store_error_as_a_warning() {
        let _serial = serial();
        // The tool is offered only with a DB env, so build under it, then clear it: the call
        // reads the env again and reports the missing store as a failed result.
        let dir = tempfile::tempdir().unwrap();
        let tools = {
            let _env = TurnEnv::set(&[(
                bot::memory_tool::DB_ENV,
                temp_db(dir.path()).to_str().unwrap(),
            )]);
            all_tools()
        };
        let out = call(
            named(&tools, "memory"),
            json!({ "target": "memory", "action": "add", "content": "x" }),
        )
        .unwrap();
        assert!(out.contains("Memory store error"), "{out}");
    }

    /// 2026-12-02: Gemini/agy is disabled, so a sub-agent call through the retained adapter
    /// answers the refusal instead of asking for a prompt.
    #[test]
    /// 2026-12-02: Gemini/agy is disabled, so a sub-agent call refuses before it ever looks at
    /// the prompt (name kept for `tests/smoke_root_builtins.rs`).
    #[test]
    fn subagent_tool_rejects_an_empty_prompt() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let _env = TurnEnv::set(&[(
            bot::mcp_subagent::SESSION_DIR_ENV,
            dir.path().to_str().unwrap(),
        )]);
        let call = bot::mcp_subagent::AgyCall::from_env();
        for prompt in ["", "hi"] {
            assert_eq!(call.call(prompt), bot::mcp_subagent::DISABLED);
        }
    }

    /// A real file whose `read_files` whole-file read drives the installed read gate.
    fn gate_fixture(dir: &Path) -> String {
        std::fs::write(dir.join("target.rs"), "needle-read-gate\n").unwrap();
        dir.join("target.rs").to_string_lossy().into_owned()
    }

    #[test]
    fn read_gate_fails_open_without_turn_env() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let _env = TurnEnv::set(&[]);
        let out = call_named("read_files", json!({ "paths": [gate_fixture(dir.path())] })).unwrap();
        assert!(out.contains("needle-read-gate"), "{out}");
    }

    #[test]
    fn read_gate_fails_open_when_the_context_file_is_missing() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        let _env = TurnEnv::set(&[(bot::read_gate::HARNESS_ENV, missing.to_str().unwrap())]);
        let out = call_named("read_files", json!({ "paths": [gate_fixture(dir.path())] })).unwrap();
        assert!(out.contains("needle-read-gate"), "{out}");
    }

    #[test]
    fn read_gate_passes_paths_to_the_context_when_present() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let context = dir.path().join("context.json");
        std::fs::write(&context, "{}").unwrap();
        let _env = TurnEnv::set(&[(bot::read_gate::HARNESS_ENV, context.to_str().unwrap())]);
        // A context that decides nothing fails open: the file comes back unannotated.
        let out = call_named("read_files", json!({ "paths": [gate_fixture(dir.path())] })).unwrap();
        assert!(out.contains("needle-read-gate"), "{out}");
    }
}
