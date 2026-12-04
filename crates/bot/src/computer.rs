//! Computer use (owner 2026-11-10, gate C; docs/computer.md): a base tool set of every Anvil
//! thread (owner 2026-11-10: no `!tool on`, no consent card; the model's call runs at once).
//! `[computer] command` starts cua-driver's stdio MCP server (57 tools,
//! `tools/list` 158 KB); the main agent sees ONE compact tool [`TOOL`] (`computer_use {action,
//! ...}`, mirrors hermes-agent's `computer_use` tool) with a sticky window
//! target, plus the craft-style gateway `computer__find` / `computer__schema` / `computer__call`
//! over the raw driver. The bot sets [`turn_env`] on every Anvil turn; the bin's harness
//! adapter reads it back ([`from_env`]). Rendering and pictures reuse [`crate::roblox::render`].
//! Owner 2026-11-15 (gate A, ideas from `vercel-labs/agent-desktop`): frontmost = highest
//! `z_index`, cloaked/tool windows hidden, cua's capture warnings shown, `capture text=`,
//! `launch_app` targets the new window, `wait text=`, input lost in transport flagged.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use common::config::Settings;
use common::config::keys;
use serde_json::{Map, Value, json};

use crate::craft::{ENV_ALLOW, Gateway, Server, TIMEOUT};
use crate::mcp_client::{McpClient, text_of};
use crate::roblox::{Reply, render};

/// Tool name prefix and the label in messages and logs.
pub const SERVER: &str = "computer";
/// cua-driver's refusal once its idle TTL (~600 s, measured 2026-11-17) ended the session.
const SESSION_ENDED: &str = "this session has ended";
/// Turn env: the server's argv as a JSON array; unset = no computer tool this turn.
pub const ARGV_ENV: &str = "SAENGHARNESS_COMPUTER_ARGV";
/// Turn env: the catalog cache path (the thread's session dir).
pub const CATALOG_ENV: &str = "SAENGHARNESS_COMPUTER_CATALOG";
pub const CATALOG_NAME: &str = "computer_catalog.json";
pub const TOOL: &str = "computer_use";
pub const FIND: &str = "computer__find";
pub const SCHEMA: &str = "computer__schema";
pub const CALL: &str = "computer__call";
/// cua-driver phones home by default; the bot turns it off (hermes does the same).
pub const TELEMETRY_ENV: (&str, &str) = ("CUA_DRIVER_RS_TELEMETRY_ENABLED", "0");
/// Elements listed in a capture's text (hermes `_DEFAULT_MAX_ELEMENTS`); the rest are counted.
pub const MAX_ELEMENTS: usize = 100;
/// `wait` ceiling in seconds (hermes: 30).
pub const MAX_WAIT_SECS: f64 = 30.0;
/// `wait text=` default and ceiling: cua's `verify_state` refuses `timeout_ms` over 10000.
pub const MAX_VERIFY_SECS: f64 = 10.0;
/// How long `launch_app` looks for the new process's window (cua usually lists it in its reply;
/// measured 2026-11-15: charmap 1.5 s, Store Notepad 5 s, both with the window in the reply).
pub const LAUNCH_WAIT: Duration = Duration::from_secs(10);
const LAUNCH_POLL: Duration = Duration::from_millis(250);
/// A picture's base64 ceiling (the harness drops bigger ones): PNG → JPEG, shrunk until it fits.
pub const MAX_IMAGE_BASE64: usize = 1024 * 1024;
const SHRINK_DIMS: [u32; 4] = [1456, 1200, 1024, 800];
const SHRINK_QUALITIES: [u8; 3] = [80, 65, 50];

/// `[computer] command` split like a POSIX shell, the vendored copy healing a missing program
/// (`vendored::heal`); `None` when blank or badly quoted (ERROR).
pub fn argv(settings: &Settings) -> Option<Vec<String>> {
    let raw = settings.str(keys::COMPUTER_COMMAND);
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let mut words = match shlex::split(raw).filter(|w| !w.is_empty()) {
        Some(words) => words,
        None => {
            tracing::error!(
                key = keys::COMPUTER_COMMAND.name,
                reason = "unbalanced quote",
                next = "no computer tool this turn",
                "computer: command not parsed"
            );
            return None;
        }
    };
    let data_dir = common::paths::Paths::new(
        settings.config_file(),
        settings.get(common::paths::DATA_DIR_KEY).as_deref(),
    )
    .data_dir;
    if let Some(missing) = crate::vendored::heal("cua", &data_dir, &mut words) {
        tracing::info!(
            key = keys::COMPUTER_COMMAND.name,
            missing = %missing,
            program = %crate::vendored::installed_program(&data_dir, "cua").display(),
            "computer: vendored copy used"
        );
    }
    Some(words)
}

/// The env every Anvil harness turn gets; empty when no command is set (then no tool).
pub fn turn_env(settings: &Settings, session_dir: &Path) -> Vec<(String, String)> {
    let Some(argv) = argv(settings) else {
        return Vec::new();
    };
    vec![
        (ARGV_ENV.into(), json!(argv).to_string()),
        (
            CATALOG_ENV.into(),
            session_dir
                .join(CATALOG_NAME)
                .to_string_lossy()
                .into_owned(),
        ),
    ]
}

/// The server's env: [`ENV_ALLOW`] only (third-party code: no bot tokens or API keys) plus
/// [`TELEMETRY_ENV`].
pub fn child_env(parent: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = parent
        .into_iter()
        .filter(|(k, _)| ENV_ALLOW.contains(&k.to_ascii_uppercase().as_str()))
        .collect();
    env.push((TELEMETRY_ENV.0.into(), TELEMETRY_ENV.1.into()));
    env
}

/// [`turn_env`] back: a [`Computer`] over the real server; `None` = off.
pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Option<Computer> {
    let raw = get(ARGV_ENV).filter(|a| !a.trim().is_empty())?;
    let argv: Vec<String> = match serde_json::from_str(&raw) {
        Ok(argv) => argv,
        Err(e) => {
            tracing::error!(env = ARGV_ENV, error = %e, next = "no computer tool this turn", "computer: argv env unparsable");
            return None;
        }
    };
    if argv.is_empty() {
        return None;
    }
    let catalog = get(CATALOG_ENV)
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from);
    Some(Computer::new(spawning(argv, catalog)))
}

/// A gateway that spawns `argv` with [`child_env`] on first need.
pub fn spawning(argv: Vec<String>, catalog: Option<PathBuf>) -> Gateway {
    let spawn_argv = argv.clone();
    Gateway::new(
        argv,
        catalog,
        Box::new(move || {
            let client = McpClient::start(&spawn_argv, child_env(std::env::vars()), None, TIMEOUT)?;
            Ok(Box::new(client) as Box<dyn Server>)
        }),
    )
    .with_label(SERVER, FIND)
}

/// What one model-facing tool does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The compact `computer_use` tool.
    Use,
    Find,
    Schema,
    Call,
}

/// One model-facing tool.
#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub target: Target,
    pub description: String,
    pub parameters: Value,
}

/// The four tools: [`TOOL`] then the gateway three. No server round trip: the schema is fixed.
pub fn specs() -> Vec<ToolSpec> {
    [
        (TOOL, Target::Use, USE_DESCRIPTION, use_schema()),
        (
            FIND,
            Target::Find,
            "Search every raw cua-driver desktop tool (clipboard, launch_app, zoom, verify_state, set_window_frame, ...) by keywords. Prefer computer_use; use these when it lacks an action.",
            json!({"type": "object", "properties": {
                "query": {"type": "string"}, "limit": {"type": "integer", "default": 10}},
                "required": ["query"]}),
        ),
        (
            SCHEMA,
            Target::Schema,
            "Input schema of one raw cua-driver tool (name from computer__find).",
            json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}),
        ),
        (
            CALL,
            Target::Call,
            "Run one raw cua-driver tool by name (from computer__find, args per computer__schema). Window tools take pid + window_id from computer_use list_windows.",
            json!({"type": "object", "properties": {
                "name": {"type": "string"}, "args": {"type": "object"}},
                "required": ["name"]}),
        ),
    ]
    .into_iter()
    .map(|(name, target, description, parameters)| ToolSpec {
        name: name.into(),
        target,
        description: description.into(),
        parameters,
    })
    .collect()
}

const USE_DESCRIPTION: &str = "Drive the Windows desktop via cua-driver: screenshots, mouse, keyboard, scroll, drag. Input is delivered in the background (the target window is never raised, the owner's cursor and focus are untouched; works on hidden/minimized windows). Workflow: action='capture' (mode='som' default: screenshot + numbered interactable elements) then click by `element` index; `capture` is free, other actions change the owner's desktop. Re-capture after a state-changing action (or pass capture_after=true). The target window sticks from the last capture; `app` picks another by name/title. `list_windows` first when unsure what is open.";

const ACTIONS: [&str; 16] = [
    "capture",
    "click",
    "double_click",
    "right_click",
    "middle_click",
    "drag",
    "scroll",
    "type",
    "key",
    "set_value",
    "wait",
    "list_apps",
    "list_windows",
    "focus_app",
    "launch_app",
    "zoom",
];

/// The `computer_use` parameters: hermes' schema minus `pid` / `window_id` / `delivery_mode` /
/// `bring_to_front` / `raise_window` (background only; `focus_app` is the one foreground step).
pub fn use_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {"type": "string", "enum": ACTIONS,
                "description": "capture (free, no side effects); click/double_click/right_click/middle_click (element or coordinate); drag; scroll; type (text); key (combo); set_value (select/slider without opening the menu); wait; list_apps; list_windows; focus_app (brings a window to the front: the one visible change); launch_app; zoom (a region of the target window at native resolution)."},
            "mode": {"type": "string", "enum": ["som", "vision", "ax"],
                "description": "capture: som (default) = screenshot + numbered elements; vision = screenshot only; ax = elements only (no image)."},
            "app": {"type": "string",
                "description": "Window to target by app name or title substring (e.g. 'notepad', 'Chrome'); omitted = the sticky target from the last capture, else the frontmost window. app='screen' = the whole display (image only, no elements)."},
            "element": {"type": "integer", "description": "Element index from the last capture (preferred over coordinate)."},
            "coordinate": {"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2,
                "description": "[x, y] in the captured window's screenshot pixels, top-left origin."},
            "modifiers": {"type": "array", "items": {"type": "string", "enum": ["ctrl", "shift", "alt", "win"]},
                "description": "Modifier keys held during a click/drag/scroll."},
            "from_element": {"type": "integer"}, "to_element": {"type": "integer"},
            "from_coordinate": {"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2},
            "to_coordinate": {"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2},
            "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
            "amount": {"type": "integer", "description": "Scroll ticks (default 3)."},
            "text": {"type": "string", "description": "type: the text (special keys go through key); capture: only elements whose label/value has it; wait: until a label has it."},
            "keys": {"type": "string", "description": "key: a combo like 'ctrl+s', 'alt+f4', 'enter', 'escape', 'tab', 'down'."},
            "value": {"type": "string", "description": "set_value: the option label or value."},
            "seconds": {"type": "number", "description": "wait: seconds (max 30; 10 with text)."},
            "region": {"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4,
                "description": "zoom: [x, y, width, height] in the captured window's pixels."},
            "capture_after": {"type": "boolean", "description": "Take a capture after the action and include it."}
        },
        "required": ["action"]
    })
}

/// The window the input actions go to: the last capture's `pid` + `window_id`, and the
/// `snapshot_id` that validates element indices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sticky {
    pub pid: u64,
    pub window_id: u64,
    pub snapshot_id: Option<String>,
    pub title: String,
}

/// One turn's computer-use state: the gateway (lazily started server) + the sticky target.
pub struct Computer {
    pub gateway: Gateway,
    pub target: Option<Sticky>,
    /// Is this window id invisible to the owner? [`hidden_window`]; tests swap in a fake.
    pub hidden: fn(u64) -> bool,
    /// How long `launch_app` looks for the new window ([`LAUNCH_WAIT`]).
    pub launch_wait: Duration,
}

impl Computer {
    pub fn new(gateway: Gateway) -> Self {
        Self {
            gateway,
            target: None,
            hidden: hidden_window,
            launch_wait: LAUNCH_WAIT,
        }
    }

    /// One model-facing tool call; every failure becomes an error [`Reply`] (ERROR logged).
    pub fn run(&mut self, target: &Target, args: Map<String, Value>) -> Reply {
        let str_arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default(); // silent-ok: absent argument = empty, the server says what is missing
        let out = match target {
            Target::Use => return self.run_use(&args),
            Target::Find => {
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10);
                self.gateway
                    .find(str_arg("query"), limit as usize)
                    .map(text)
            }
            Target::Schema => self
                .gateway
                .schema(str_arg("name"))
                .map(|(t, is_error)| Reply {
                    is_error,
                    ..text(t)
                }),
            Target::Call => {
                let call_args = args.get("args").cloned().unwrap_or(Value::Null); // silent-ok: no args = {}
                let name = str_arg("name").to_owned();
                self.call(&name, call_args).map(|r| render(&r))
            }
        };
        out.unwrap_or_else(|e| failed(target, e))
    }

    /// The `computer_use` tool: validate, resolve the target, call the driver, shape the result.
    fn run_use(&mut self, args: &Map<String, Value>) -> Reply {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default(); // silent-ok: refused below as unknown action
        if !ACTIONS.contains(&action) {
            return refuse(format!(
                "unknown action {action:?}; one of {}",
                ACTIONS.join(", ")
            ));
        }
        let result = match action {
            "wait" => match text_arg(args) {
                Some(needle) => self.wait_for(args, needle),
                None => {
                    let secs = args
                        .get("seconds")
                        .and_then(Value::as_f64)
                        .unwrap_or(1.0) // silent-ok: no seconds = 1 s
                        .clamp(0.0, MAX_WAIT_SECS);
                    std::thread::sleep(Duration::from_secs_f64(secs));
                    Ok(text(format!("waited {secs:.1}s")))
                }
            },
            "list_apps" => self.call("list_apps", json!({})).map(|r| render(&r)),
            "list_windows" => self.list_windows_text(),
            "launch_app" => {
                let name = args.get("app").and_then(Value::as_str).unwrap_or_default(); // silent-ok: refused below
                if name.is_empty() {
                    return refuse("launch_app needs app=<name or path>");
                }
                self.launch(name)
            }
            "capture" => self.capture(args),
            "focus_app" => self
                .resolve(args)
                .and_then(|t| {
                    self.act(
                        "focus_app",
                        "bring_to_front",
                        json!({"pid": t.pid, "window_id": t.window_id}),
                    )
                })
                .map(|r| render(&r)),
            _ => self.input(action, args),
        };
        let mut reply = result.unwrap_or_else(|e| failed(&Target::Use, e));
        if action != "capture"
            && !reply.is_error
            && args.get("capture_after") == Some(&Value::Bool(true))
        {
            let mut after = Map::new();
            after.insert("action".into(), json!("capture"));
            let shot = self
                .capture(&after)
                .unwrap_or_else(|e| failed(&Target::Use, e));
            reply.text = format!("{}\n\n--- capture after ---\n{}", reply.text, shot.text);
            reply.images.extend(shot.images);
            reply.is_error = shot.is_error;
        }
        reply
    }

    /// One driver call. cua-driver ends a session idle for ~600 s and then refuses every call
    /// with [`SESSION_ENDED`] (an `isError` reply, so the server is not restarted): one
    /// `start_session` (the call's own `session` label, else the implicit one) and one retry.
    /// The refused call never ran, so the retry cannot repeat an input.
    fn call(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let out = self.gateway.call_raw(name, args.clone())?;
        if out["isError"] != true || !text_of(&out).contains(SESSION_ENDED) {
            return Ok(out);
        }
        let restart = match args.get("session") {
            Some(label) => json!({"session": label}),
            None => json!({}),
        };
        tracing::info!(tool = name, session = %restart, next = "start_session, retry once", "computer: driver session ended");
        let started = self.gateway.call_raw("start_session", restart.clone())?;
        if started["isError"] == true {
            tracing::error!(tool = name, session = %restart, error = %text_of(&started), next = "original refusal to the model", "computer: start_session failed");
            return Ok(out);
        }
        self.gateway.call_raw(name, args)
    }

    /// A driver call that changes the desktop. A transport failure (timeout, server exit) may
    /// come after the driver delivered it, so the error says to look before repeating it
    /// (agent-desktop: `delivery_uncertain`, retry unsafe). A driver refusal is an `Ok` reply.
    fn act(&mut self, action: &str, tool: &str, args: Value) -> Result<Value, String> {
        let (pid, window_id) = (args["pid"].clone(), args["window_id"].clone());
        self.call(tool, args).map_err(|e| {
            tracing::error!(action, tool, %pid, %window_id, error = %e, next = "error to the model: capture before repeating", "computer: action outcome unknown");
            format!("{e}; the {action} may have taken effect anyway: capture (or list_windows) before repeating it")
        })
    }

    /// The on-screen windows as `pid=.. window_id=.. app "title"` lines, frontmost first.
    fn list_windows_text(&mut self) -> Result<Reply, String> {
        let windows = self.windows()?;
        let lines: Vec<String> = windows
            .iter()
            .map(|w| {
                format!(
                    "pid={} window_id={} {} {:?}{}",
                    w["pid"],
                    w["window_id"],
                    w["app_name"].as_str().unwrap_or(""),
                    w["title"].as_str().unwrap_or(""),
                    if w["minimized"] == true {
                        " (minimized)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        Ok(text(if lines.is_empty() {
            "no on-screen window".into()
        } else {
            lines.join("\n")
        }))
    }

    fn windows(&mut self) -> Result<Vec<Value>, String> {
        self.windows_of(None)
    }

    /// `list_windows` (one pid's when given) -> the app windows the owner can see, frontmost
    /// first: cua's `z_index` is higher closer to the front, `null` = order unknown (last).
    fn windows_of(&mut self, pid: Option<u64>) -> Result<Vec<Value>, String> {
        let mut args = json!({"on_screen_only": true});
        if let Some(pid) = pid {
            args["pid"] = json!(pid);
        }
        let out = self.call("list_windows", args)?;
        if out["isError"] == true {
            return Err(render(&out).text);
        }
        let mut windows: Vec<Value> = out["structuredContent"]["windows"]
            .as_array()
            .cloned()
            .unwrap_or_default(); // silent-ok: no structured windows = empty list, said so
        let hidden = self.hidden;
        windows.retain(|w| is_app_window(w) && !w["window_id"].as_u64().is_some_and(hidden));
        windows.sort_by_key(|w| std::cmp::Reverse(w["z_index"].as_i64()));
        Ok(windows)
    }

    /// `launch_app`: cua starts the app in the background (no focus change), so the frontmost
    /// window stays the owner's; the new process's window becomes the target, from the reply's
    /// `windows` or else `list_windows pid=` every [`LAUNCH_POLL`] for `launch_wait`.
    fn launch(&mut self, name: &str) -> Result<Reply, String> {
        let out = self.act("launch_app", "launch_app", json!({"name": name}))?;
        let sc = &out["structuredContent"];
        let Some(pid) = sc["pid"].as_u64().filter(|_| out["isError"] != true) else {
            return Ok(render(&out));
        };
        let started = Instant::now();
        let hidden = self.hidden;
        let mut window = sc["windows"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|w| w["window_id"].as_u64().is_some_and(|id| !hidden(id)))
            .cloned();
        let mut polls = 0;
        while window.is_none() {
            polls += 1;
            window = self
                .windows_of(Some(pid))
                .map_err(|e| format!("launched {name:?} pid={pid}, then list_windows failed: {e}"))?
                .into_iter()
                .next();
            if window.is_some() || started.elapsed() + LAUNCH_POLL > self.launch_wait {
                break;
            }
            std::thread::sleep(LAUNCH_POLL);
        }
        let waited_ms = started.elapsed().as_millis() as u64;
        if let Some(w) = window {
            let sticky = Sticky {
                pid,
                window_id: w["window_id"].as_u64().unwrap_or(0), // silent-ok: found by its window_id above
                snapshot_id: None,
                title: w["title"].as_str().unwrap_or("").into(),
            };
            tracing::info!(
                pid,
                window_id = sticky.window_id,
                polls,
                waited_ms,
                "computer: launch target set"
            );
            let line = format!(
                "launched {name:?} pid={pid}; target: {:?} window_id={} (actions without app= go here; capture it next)",
                sticky.title, sticky.window_id
            );
            self.target = Some(sticky);
            return Ok(text(line));
        }
        // A console tool, or a launcher that handed off to another process (cua still says
        // `running: true`, measured with whoami.exe): no window of this pid ever shows.
        tracing::warn!(
            pid,
            polls,
            waited_ms,
            next = "target unchanged; the model is told",
            "computer: launch found no window"
        );
        let stays = match &self.target {
            Some(t) => format!("the target stays {:?}", t.title),
            None => "no target yet".into(),
        };
        Ok(text(format!(
            "launched {name:?} pid={pid}; no window for pid {pid} after {:.1}s; {stays}; list_windows, then capture app=<name>",
            self.launch_wait.as_secs_f64()
        )))
    }

    /// `wait text=`: cua `verify_state` re-reads the target's tree until an element whose label
    /// contains `needle` (case-insensitive) shows, for `seconds` (default and ceiling
    /// [`MAX_VERIFY_SECS`]). Not seen = `unknown`, never proof of absence.
    fn wait_for(&mut self, args: &Map<String, Value>, needle: &str) -> Result<Reply, String> {
        let target = self.resolve(args)?;
        let secs = args
            .get("seconds")
            .and_then(Value::as_f64)
            .unwrap_or(MAX_VERIFY_SECS) // silent-ok: no seconds = the driver's ceiling
            .clamp(0.0, MAX_VERIFY_SECS);
        let out = self.call(
            "verify_state",
            json!({"pid": target.pid, "window_id": target.window_id,
                "timeout_ms": (secs * 1000.0).round() as u64, "include_screenshot": false,
                "expect": [{"element": {"selector": {"label_contains": needle}, "exists": true}}]}),
        )?;
        if out["isError"] == true {
            return Ok(render(&out));
        }
        let sc = &out["structuredContent"];
        let status = sc["status"].as_str().unwrap_or("unknown");
        let predicate = &sc["predicates"][0];
        tracing::info!(
            pid = target.pid,
            window_id = target.window_id,
            text_len = needle.chars().count(),
            status,
            elapsed_ms = sc["elapsed_ms"].as_u64(),
            "computer: wait text"
        );
        if status == "satisfied" {
            // silent-ok: an unparsable observation only drops the element's name from the reply
            let seen = predicate["observed_json"]
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            let seen = seen.map_or(String::new(), |e| {
                format!(
                    ": {} {:?}",
                    e["role"].as_str().unwrap_or("?"),
                    e["label"].as_str().unwrap_or("")
                )
            });
            let after = sc["elapsed_ms"].as_f64().unwrap_or(0.0) / 1000.0;
            return Ok(text(format!(
                "seen text={needle:?} after {after:.1}s{seen} (capture before clicking it by element)"
            )));
        }
        let reason = predicate["unknown_reason"]
            .as_str()
            .map_or(String::new(), |r| format!(": {r}"));
        Ok(text(format!(
            "not seen text={needle:?} within {secs:.1}s (verify_state {status}{reason}); not proof it is absent: capture to look"
        )))
    }

    /// The target of an action: `app` (name/title substring, case-insensitive) when given, else
    /// the sticky one, else the frontmost window (which then sticks).
    fn resolve(&mut self, args: &Map<String, Value>) -> Result<Sticky, String> {
        let app = args
            .get("app")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|a| !a.is_empty());
        if app.is_none()
            && let Some(t) = &self.target
        {
            return Ok(t.clone());
        }
        let windows = self.windows()?;
        let picked = match app {
            Some(app) => {
                let needle = app.to_ascii_lowercase();
                windows.into_iter().find(|w| {
                    [w["app_name"].as_str(), w["title"].as_str()]
                        .into_iter()
                        .flatten()
                        .any(|s| s.to_ascii_lowercase().contains(&needle))
                })
            }
            None => windows.into_iter().next(),
        };
        let Some(w) = picked else {
            return Err(match app {
                Some(app) => format!(
                    "no on-screen window matches app={app:?}; use action=list_windows for the names"
                ),
                None => "no on-screen window; use action=list_windows or launch_app".into(),
            });
        };
        let sticky = Sticky {
            pid: w["pid"].as_u64().unwrap_or_default(), // silent-ok: a window without pid fails at the driver with its own message
            window_id: w["window_id"].as_u64().unwrap_or(0), // silent-ok: same
            snapshot_id: None,
            title: w["title"].as_str().unwrap_or("").into(),
        };
        self.target = Some(sticky.clone());
        Ok(sticky)
    }

    /// `capture`: `app=screen` = `get_desktop_state` (image only); else `get_window_state` of
    /// the target, elements listed (cap [`MAX_ELEMENTS`]; `text=` = cua `query`: the matches +
    /// their parents, indices kept), [`capture_notes`], the PNG shrunk to a JPEG.
    fn capture(&mut self, args: &Map<String, Value>) -> Result<Reply, String> {
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or("som"); // silent-ok: default mode
        let app = args.get("app").and_then(Value::as_str).unwrap_or("");
        if app.trim().eq_ignore_ascii_case("screen") {
            let out = self.call("get_desktop_state", json!({}))?;
            return Ok(shrink_images(render(&out)));
        }
        let target = self.resolve(args)?;
        let mut call_args = json!({"pid": target.pid, "window_id": target.window_id});
        if mode == "ax" {
            call_args["include_screenshot"] = json!(false);
        }
        if mode == "vision" {
            call_args["capture_mode"] = json!("vision");
        }
        let query = text_arg(args);
        if let Some(q) = query {
            call_args["query"] = json!(q);
        }
        let out = self.call("get_window_state", call_args)?;
        if out["isError"] == true {
            return Ok(render(&out));
        }
        let sc = &out["structuredContent"];
        if let Some(snapshot) = sc["snapshot_id"].as_str()
            && let Some(t) = &mut self.target
        {
            t.snapshot_id = Some(snapshot.to_owned());
        }
        let mut reply = Reply::default();
        let mut head = format!(
            "window {:?} pid={} window_id={}",
            target.title, target.pid, target.window_id
        );
        if let (Some(w), Some(h)) = (
            sc["screenshot_width"].as_u64(),
            sc["screenshot_height"].as_u64(),
        ) {
            head.push_str(&format!(" screenshot {w}x{h}"));
        }
        let elements = sc["elements"].as_array().cloned().unwrap_or_default(); // silent-ok: a vision capture has none
        let mut lines = vec![head];
        if mode != "vision" {
            lines.push(match query {
                Some(q) => format!(
                    "elements={} of {} (text={q:?}: matches + their parents; click by element index)",
                    elements.len(),
                    sc["total_element_count"]
                        .as_u64()
                        .unwrap_or(elements.len() as u64)
                ),
                None => format!("elements={} (click by element index)", elements.len()),
            });
        }
        let notes = capture_notes(sc);
        if !notes.is_empty() {
            tracing::info!(
                pid = target.pid,
                window_id = target.window_id,
                degraded = sc["degraded"] == true,
                notes = notes.len(),
                "computer: capture flagged by the driver"
            );
        }
        lines.extend(notes);
        if mode != "vision" {
            lines.extend(elements.iter().take(MAX_ELEMENTS).map(element_line));
            if elements.len() > MAX_ELEMENTS {
                lines.push(format!(
                    "... {} more elements; capture text=<word> lists only the matching ones",
                    elements.len() - MAX_ELEMENTS
                ));
            }
        }
        if let Some(err) = sc["screenshot_error"].as_str() {
            lines.push(format!("screenshot unavailable: {err}"));
        }
        reply.text = lines.join("\n");
        if mode != "ax" {
            let shot = render(&out);
            reply.images = shot.images;
        }
        Ok(shrink_images(reply))
    }

    /// click / double_click / right_click / middle_click / drag / scroll / type / key /
    /// set_value / zoom against the sticky target, element indices validated by the snapshot.
    fn input(&mut self, action: &str, args: &Map<String, Value>) -> Result<Reply, String> {
        let target = self.resolve(args)?;
        let mut a = Map::new();
        a.insert("pid".into(), json!(target.pid));
        a.insert("window_id".into(), json!(target.window_id));
        // element index (+ the snapshot that validates it) or a coordinate pair, when given.
        let point = |a: &mut Map<String, Value>, el: &str, xy: &str| {
            if let Some(i) = args.get(el).and_then(Value::as_u64) {
                a.insert("element_index".into(), json!(i));
                if let Some(s) = &target.snapshot_id {
                    a.insert("snapshot_id".into(), json!(s));
                }
            } else if let Some([x, y]) = pair(args.get(xy)) {
                a.insert("x".into(), json!(x));
                a.insert("y".into(), json!(y));
            }
        };
        let modifiers = args.get("modifiers").cloned();
        let name = match action {
            "click" | "double_click" | "right_click" | "middle_click" => {
                point(&mut a, "element", "coordinate");
                if !a.contains_key("element_index") && !a.contains_key("x") {
                    return Ok(refuse(
                        "click needs element=<index from capture> or coordinate=[x, y]",
                    ));
                }
                if let Some(m) = modifiers {
                    a.insert("modifier".into(), m);
                }
                match action {
                    "double_click" => "double_click",
                    other => {
                        let button = match other {
                            "right_click" => "right",
                            "middle_click" => "middle",
                            _ => "left",
                        };
                        a.insert("button".into(), json!(button));
                        "click"
                    }
                }
            }
            "drag" => {
                let from = pair(args.get("from_coordinate"));
                let to = pair(args.get("to_coordinate"));
                let (Some([fx, fy]), Some([tx, ty])) = (from, to) else {
                    return Ok(refuse(
                        "drag needs from_coordinate=[x, y] and to_coordinate=[x, y] (element indices are not supported for drag; read the element frames from capture)",
                    ));
                };
                a.insert("from_x".into(), json!(fx));
                a.insert("from_y".into(), json!(fy));
                a.insert("to_x".into(), json!(tx));
                a.insert("to_y".into(), json!(ty));
                if let Some(m) = modifiers {
                    a.insert("modifier".into(), m);
                }
                "drag"
            }
            "scroll" => {
                let Some(direction) = args.get("direction").and_then(Value::as_str) else {
                    return Ok(refuse("scroll needs direction=up|down|left|right"));
                };
                a.insert("direction".into(), json!(direction));
                a.insert(
                    "amount".into(),
                    json!(
                        args.get("amount")
                            .and_then(Value::as_u64)
                            .unwrap_or(3)
                            .clamp(1, 50)
                    ),
                );
                point(&mut a, "element", "coordinate");
                "scroll"
            }
            "type" => {
                let Some(text) = args.get("text").and_then(Value::as_str) else {
                    return Ok(refuse("type needs text=<string>"));
                };
                a.insert("text".into(), json!(text));
                point(&mut a, "element", "coordinate");
                "type_text"
            }
            "key" => {
                let Some(keys) = args.get("keys").and_then(Value::as_str) else {
                    return Ok(refuse("key needs keys=<combo>, e.g. 'ctrl+s' or 'enter'"));
                };
                let combo = key_combo(keys);
                if combo.is_empty() {
                    return Ok(refuse("key: empty combo"));
                }
                point(&mut a, "element", "coordinate");
                if combo.len() == 1 {
                    a.insert("key".into(), json!(combo[0]));
                    "press_key"
                } else {
                    a.insert("keys".into(), json!(combo));
                    "hotkey"
                }
            }
            "set_value" => {
                let Some(value) = args.get("value").and_then(Value::as_str) else {
                    return Ok(refuse("set_value needs value=<string> and element=<index>"));
                };
                a.insert("value".into(), json!(value));
                point(&mut a, "element", "coordinate");
                if !a.contains_key("element_index") {
                    return Ok(refuse("set_value needs element=<index from capture>"));
                }
                "set_value"
            }
            "zoom" => {
                let Some(region) = args.get("region").and_then(Value::as_array) else {
                    return Ok(refuse("zoom needs region=[x, y, width, height]"));
                };
                let r: Vec<u64> = region.iter().filter_map(Value::as_u64).collect();
                if r.len() != 4 {
                    return Ok(refuse(
                        "zoom needs region=[x, y, width, height] (4 integers)",
                    ));
                }
                // cua-driver 0.21 takes corners (x1,y1,x2,y2); x/y/width/height = "Missing
                // required region coordinates" (confirmed against the real driver, 2026-11-17).
                a.insert("x1".into(), json!(r[0]));
                a.insert("y1".into(), json!(r[1]));
                a.insert("x2".into(), json!(r[0] + r[2]));
                a.insert("y2".into(), json!(r[1] + r[3]));
                "zoom"
            }
            _ => return Ok(refuse(format!("unsupported action {action:?}"))),
        };
        let out = if name == "zoom" {
            self.call(name, Value::Object(a))?
        } else {
            self.act(action, name, Value::Object(a))?
        };
        Ok(shrink_images(render(&out)))
    }
}

/// The `text` argument trimmed; `None` when absent or blank.
fn text_arg(args: &Map<String, Value>) -> Option<&str> {
    args.get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// What cua says about a capture's reliability, one line each: `degraded` (an empty or partial
/// UIA walk) with its `escalation` (`px` = act by coordinate off the picture), and
/// `capture_coverage` (Chromium: the browser's own bubbles sit outside a window capture).
/// Empty for a normal capture.
pub fn capture_notes(sc: &Value) -> Vec<String> {
    let mut notes = Vec::new();
    if sc["degraded"] == true {
        notes.push(format!(
            "degraded: {}",
            sc["degraded_reason"]
                .as_str()
                .unwrap_or("the element data is not authoritative")
        ));
    }
    if let Some(e) = sc["escalation"].as_object() {
        notes.push(format!(
            "escalation: {}: {}",
            e.get("recommended").and_then(Value::as_str).unwrap_or("?"),
            e.get("reason").and_then(Value::as_str).unwrap_or("")
        ));
    }
    let gaps: Vec<String> = sc["capture_coverage"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| v["status"].as_str().map(|s| format!("{k} {s}")))
        .collect();
    if !gaps.is_empty() {
        notes.push(format!(
            "coverage: {}; capture app=screen shows what a window capture misses",
            gaps.join(", ")
        ));
    }
    notes
}

/// A window `list_windows` reports on screen that the owner cannot see: DWM-cloaked (a
/// suspended UWP host such as `TextInputHost.exe`, measured full screen at z 1 on 2026-11-15;
/// also a window on another virtual desktop) or a `WS_EX_TOOLWINDOW` (Program Manager) —
/// agent-desktop `passes_filter`. A handle it cannot read counts as visible.
#[cfg(windows)]
pub fn hidden_window(window_id: u64) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongW, WS_EX_TOOLWINDOW,
    };
    let hwnd = window_id as usize as windows_sys::Win32::Foundation::HWND;
    let mut cloaked: u32 = 0;
    // SAFETY: `cloaked` is a live u32 and its size is passed; a stale handle only fails the call.
    let read = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    } == 0;
    // SAFETY: reads a window long; a stale handle returns 0.
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    (read && cloaked != 0) || ex_style & WS_EX_TOOLWINDOW != 0
}

/// No DWM off Windows: nothing is hidden.
#[cfg(not(windows))]
pub fn hidden_window(_window_id: u64) -> bool {
    false
}

/// Not the desktop shell (Progman/WorkerW), the taskbar, or cua's own cursor overlay.
fn is_app_window(w: &Value) -> bool {
    let app = w["app_name"].as_str().unwrap_or("").to_ascii_lowercase();
    let title = w["title"].as_str().unwrap_or("").to_ascii_lowercase();
    !(app.starts_with("cua-driver")
        || title.starts_with("cua.")
        || title == "program manager"
        || title.starts_with("shell_traywnd")
        || title.starts_with("workerw"))
}

/// `[i] Role "label"` (+ `=value`, `(disabled)`) for one `structuredContent.elements` item.
fn element_line(e: &Value) -> String {
    let mut line = format!(
        "[{}] {} {:?}",
        e["element_index"],
        e["role"].as_str().unwrap_or("?"),
        e["label"].as_str().unwrap_or("")
    );
    if let Some(v) = e["value"].as_str().filter(|v| !v.is_empty()) {
        line.push_str(&format!(" ={v:?}"));
    }
    if e["enabled"] == false {
        line.push_str(" (disabled)");
    }
    if let (Some(x), Some(y), Some(w), Some(h)) = (
        e["frame"]["x"].as_i64(),
        e["frame"]["y"].as_i64(),
        e["frame"]["w"].as_i64(),
        e["frame"]["h"].as_i64(),
    ) {
        line.push_str(&format!(" @{x},{y} {w}x{h}"));
    }
    line
}

/// A `[x, y]` argument as two integers.
fn pair(v: Option<&Value>) -> Option<[i64; 2]> {
    let arr = v?.as_array()?;
    match arr.as_slice() {
        [x, y] => Some([x.as_f64()? as i64, y.as_f64()? as i64]),
        _ => None,
    }
}

/// `'ctrl+shift+t'` -> `["ctrl", "shift", "t"]`, hermes/mac names mapped to Windows ones
/// (`cmd`/`super`/`meta` -> `win`, `option` -> `alt`, `return` -> `enter`).
pub fn key_combo(keys: &str) -> Vec<String> {
    keys.split('+')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(|k| match k.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "super" | "meta" | "windows" => "win".into(),
            "option" => "alt".into(),
            "control" => "ctrl".into(),
            "return" => "enter".into(),
            "esc" => "escape".into(),
            other => other.to_owned(),
        })
        .collect()
}

/// Every picture over [`MAX_IMAGE_BASE64`] re-encoded as a JPEG, shrunk until it fits; one
/// that never fits is dropped with a note in the text (the harness would drop it anyway).
pub fn shrink_images(mut reply: Reply) -> Reply {
    let mut kept = Vec::with_capacity(reply.images.len());
    for (media_type, data) in reply.images {
        if data.len() <= MAX_IMAGE_BASE64 {
            kept.push((media_type, data));
            continue;
        }
        match shrink(&data) {
            Some(jpeg) => kept.push(("image/jpeg".into(), jpeg)),
            None => reply
                .text
                .push_str("\n[picture dropped: too large even after shrinking]"),
        }
    }
    reply.images = kept;
    reply
}

/// `data` (base64 PNG/JPEG) as a base64 JPEG under [`MAX_IMAGE_BASE64`], or `None`.
fn shrink(data: &str) -> Option<String> {
    let engine = base64::engine::general_purpose::STANDARD;
    let bytes = engine.decode(data).ok()?; // silent-ok: undecodable = dropped with the note
    let img = image::load_from_memory(&bytes).ok()?; // silent-ok: same, the caller notes the drop
    for max in SHRINK_DIMS {
        let sized = if img.width() > max || img.height() > max {
            img.resize(max, max, image::imageops::FilterType::Triangle)
        } else {
            img.clone()
        };
        let rgb = sized.to_rgb8();
        for quality in SHRINK_QUALITIES {
            let mut out = std::io::Cursor::new(Vec::new());
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                .encode_image(&rgb)
                .ok()?; // silent-ok: an encode failure drops the picture with the note
            let encoded = engine.encode(out.get_ref());
            if encoded.len() <= MAX_IMAGE_BASE64 {
                return Some(encoded);
            }
        }
    }
    None
}

fn text(text: String) -> Reply {
    Reply {
        text,
        ..Reply::default()
    }
}

fn refuse(reason: impl Into<String>) -> Reply {
    Reply {
        text: reason.into(),
        is_error: true,
        ..Reply::default()
    }
}

fn failed(target: &Target, e: String) -> Reply {
    tracing::error!(target = ?target, error = %e, next = "error to the model; next call restarts the server", "computer: call failed");
    refuse(format!("{SERVER}: {e}"))
}
