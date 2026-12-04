//! `saengharness mcp memory`: memory-gateway tests, plus one run through
//! the real memory API and the `--mcp-config` entry.

use std::path::Path;
use std::sync::{Arc, Mutex};

use bot::hooks::{self, MemoryMcp, Subagent};
use bot::mcp_memory::{self, Config, Folds, NoFolds, SERVER_NAME, handle, serve};
use serde_json::{Value, json};

#[derive(Clone)]
struct Reply {
    status: u16,
    body: String,
}

struct Seen {
    path: String,
    auth: Option<String>,
    body: Value,
}

struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

fn worker_with(reply: Reply) -> Fake {
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let log = seen.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
                let log = log.clone();
                let reply = reply.clone();
                async move {
                    let path = req.uri().path().to_string();
                    let auth = req
                        .headers()
                        .get("authorization")
                        .map(|v| v.to_str().unwrap().to_string());
                    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
                        .await
                        .unwrap();
                    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    log.lock().unwrap().push(Seen { path, auth, body });
                    (
                        axum::http::StatusCode::from_u16(reply.status).unwrap(),
                        [("content-type", "application/json")],
                        reply.body,
                    )
                }
            });
            axum::serve(listener, app).await.unwrap();
        });
    });
    Fake {
        url: format!("http://127.0.0.1:{}", rx.recv().unwrap()),
        seen,
    }
}

fn worker() -> Fake {
    worker_with(Reply {
        status: 200,
        body:
            json!({"content": [{"type": "text", "text": "mem-search step 1 of 3: Memory Index"}]})
                .to_string(),
    })
}

fn config(url: &str) -> Config {
    Config {
        url: url.to_string(),
        timeout_s: 5,
        ..Config::default()
    }
}

fn call(cfg: &Config, folds: &dyn Folds, name: &str, args: Value) -> (String, bool) {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": args}});
    let reply = handle(&request, cfg, folds).expect("a call gets a reply");
    let result = &reply["result"];
    (
        result["content"][0]["text"].as_str().unwrap().to_string(),
        result["isError"].as_bool().unwrap(),
    )
}

fn search(cfg: &Config, args: Value) -> (String, bool) {
    call(cfg, &NoFolds, "mem_search", args)
}

#[test]
fn lists_exactly_mem_search_outline_and_unfold() {
    let reply = handle(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        &Config::default(),
        &NoFolds,
    )
    .unwrap();
    let names: Vec<&str> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, mcp_memory::TOOLS);
    assert_eq!(names, ["mem_search", "outline", "unfold"]);
}

#[test]
fn search_posts_to_the_api_with_the_bearer_and_returns_its_text() {
    let w = worker();
    let cfg = Config {
        token: "abc123".into(),
        ..config(&w.url)
    };
    assert_eq!(
        search(&cfg, json!({"query": "rollover floor"})),
        ("mem-search step 1 of 3: Memory Index".to_string(), false)
    );
    let seen = w.seen.lock().unwrap();
    assert_eq!(seen[0].path, "/api/memory/mem-search");
    assert_eq!(seen[0].body["query"], "rollover floor");
    assert_eq!(seen[0].auth.as_deref(), Some("Bearer abc123"));
}

#[test]
fn project_defaults_to_the_turn_repo_and_an_explicit_one_wins() {
    let w = worker();
    let cfg = Config {
        project: "git:github.com/a/b".into(),
        ..config(&w.url)
    };
    search(&cfg, json!({"query": "x"}));
    search(&cfg, json!({"query": "x", "project": "git:github.com/c/d"}));
    search(&config(&w.url), json!({"query": "x"}));
    let seen = w.seen.lock().unwrap();
    assert_eq!(seen[0].body["project"], "git:github.com/a/b");
    assert_eq!(seen[1].body["project"], "git:github.com/c/d");
    assert!(
        seen[2].body.get("project").is_none(),
        "no project is invented"
    );
}

#[test]
fn null_arguments_are_dropped_and_continuations_pass_untouched() {
    let w = worker();
    let cfg = config(&w.url);
    search(
        &cfg,
        json!({"query": "x", "limit": 5, "continuation": null, "selectedIds": null}),
    );
    search(
        &cfg,
        json!({"continuation": "tok", "selectedIds": [7, "12"]}),
    );
    let seen = w.seen.lock().unwrap();
    assert_eq!(seen[0].body, json!({"query": "x", "limit": 5}));
    assert_eq!(
        seen[1].body,
        json!({"continuation": "tok", "selectedIds": [7, "12"]})
    );
}

#[test]
fn no_query_and_no_continuation_never_reaches_the_api() {
    let w = worker();
    let (text, is_error) = search(&config(&w.url), json!({}));
    assert!(is_error);
    assert!(text.contains("query is required"), "{text}");
    assert!(w.seen.lock().unwrap().is_empty());
}

#[test]
fn a_query_is_cut_to_the_documented_limit() {
    let w = worker();
    search(&config(&w.url), json!({"query": "q".repeat(900)}));
    assert_eq!(
        w.seen.lock().unwrap()[0].body["query"]
            .as_str()
            .unwrap()
            .len(),
        500
    );
}

#[test]
fn the_is_error_flag_survives_and_text_blocks_are_joined() {
    let flagged = worker_with(Reply {
        status: 200,
        body: json!({"content": [{"type": "text", "text": "invalid_selection Next: restart."}], "isError": true})
            .to_string(),
    });
    let (text, is_error) = search(&config(&flagged.url), json!({"query": "x"}));
    assert!(is_error && text.contains("invalid_selection"));
    let blocks = worker_with(Reply {
        status: 200,
        body: json!({"content": [{"type": "text", "text": "first"}, {"type": "image", "data": "z"},
            {"type": "text", "text": "second"}]})
        .to_string(),
    });
    assert_eq!(
        search(&config(&blocks.url), json!({"query": "x"})),
        ("first\n\nsecond".into(), false)
    );
}

#[test]
fn failures_answer_as_tool_errors() {
    let (text, is_error) = search(&Config::default(), json!({"query": "x"}));
    assert!(is_error && text.contains("not running this turn"), "{text}");
    let (text, is_error) = search(&config("http://127.0.0.1:9"), json!({"query": "x"}));
    assert!(
        is_error && text.contains("unreachable at http://127.0.0.1:9"),
        "{text}"
    );
    let denied = worker_with(Reply {
        status: 401,
        body: r#"{"error":"unauthorized"}"#.into(),
    });
    let (text, is_error) = search(&config(&denied.url), json!({"query": "x"}));
    assert!(
        is_error && text.contains("401") && text.contains("unauthorized"),
        "{text}"
    );
    let html = worker_with(Reply {
        status: 200,
        body: "<html>nope</html>".into(),
    });
    let (text, is_error) = search(&config(&html.url), json!({"query": "x"}));
    assert!(is_error && text.contains("not JSON"), "{text}");
    let empty = worker_with(Reply {
        status: 200,
        body: json!({"content": []}).to_string(),
    });
    let (text, is_error) = search(&config(&empty.url), json!({"query": "x"}));
    assert!(is_error && text.contains("no text"), "{text}");
}

#[test]
fn jsonrpc_errors_and_notifications() {
    let cfg = Config::default();
    let unknown_tool = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "save_memory", "arguments": {}}});
    assert_eq!(
        handle(&unknown_tool, &cfg, &NoFolds).unwrap()["error"]["code"],
        -32602
    );
    let unknown_method = json!({"jsonrpc": "2.0", "id": 2, "method": "resources/list"});
    assert_eq!(
        handle(&unknown_method, &cfg, &NoFolds).unwrap()["error"]["code"],
        -32601
    );
    // stdio: initialize, a notification (no line), ping.
    let input = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    let mut out = Vec::new();
    serve(input.as_bytes(), &mut out, &cfg, &NoFolds).unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], SERVER_NAME);
    assert_eq!(lines[1]["result"], json!({}));
}

// ── outline / unfold ──

const SOURCE: &str = "import os\n\n\nclass Store:\n    def add(self, row):\n        return row\n";

/// `pkg/store.py` folds; `Store.add` unfolds; anything else lists `Store.add`.
struct FakeFolds;

impl Folds for FakeFolds {
    fn outline(&self, rel: &str, source: &str, _max_chars: usize) -> Option<String> {
        source
            .contains("class Store")
            .then(|| format!("📁 {rel}\n◆ Store (L4-6)"))
    }
    fn unfold(&self, rel: &str, _source: &str, symbol: &str) -> Option<String> {
        (symbol == "Store.add").then(|| format!("{rel} L5-6\n    def add(self, row):"))
    }
    fn closest(&self, _rel: &str, source: &str, _symbol: &str) -> Option<String> {
        source
            .contains("class Store")
            .then(|| "Store.add".to_string())
    }
}

fn code_repo() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("pkg")).unwrap();
    std::fs::write(dir.path().join("pkg").join("store.py"), SOURCE).unwrap();
    std::fs::write(dir.path().join("notes.txt"), "plain text\n").unwrap();
    let cfg = Config {
        repo_root: dir.path().to_string_lossy().into_owned(),
        ..Config::default()
    };
    (dir, cfg)
}

#[test]
fn outline_and_unfold_read_repo_files() {
    let (dir, cfg) = code_repo();
    let (text, is_error) = call(&cfg, &FakeFolds, "outline", json!({"path": "pkg/store.py"}));
    assert!(!is_error && text.contains("📁 pkg/store.py"), "{text}");
    let absolute = dir.path().join("pkg").join("store.py");
    let (text, is_error) = call(
        &cfg,
        &FakeFolds,
        "outline",
        json!({"path": absolute.to_string_lossy()}),
    );
    assert!(!is_error && text.contains("◆ Store"), "{text}");
    let (text, is_error) = call(
        &cfg,
        &FakeFolds,
        "unfold",
        json!({"path": "pkg/store.py", "symbol": "Store.add"}),
    );
    assert!(!is_error && text.contains("def add"), "{text}");
    let (text, is_error) = call(
        &cfg,
        &FakeFolds,
        "unfold",
        json!({"path": "pkg/store.py", "symbol": "Nope"}),
    );
    assert!(
        is_error && text.contains("Closest") && text.contains("Store.add"),
        "{text}"
    );
}

#[test]
fn outline_refuses_and_reports_what_it_cannot_read() {
    let (_dir, cfg) = code_repo();
    let outside = tempfile::tempdir().unwrap();
    let foreign = outside.path().join("x.py");
    std::fs::write(&foreign, SOURCE).unwrap();
    for path in ["../x.py", "../../etc/passwd", foreign.to_str().unwrap()] {
        let (text, is_error) = call(&cfg, &FakeFolds, "outline", json!({"path": path}));
        assert!(
            is_error && text.contains("outside the repo"),
            "{path}: {text}"
        );
    }
    let (text, is_error) = call(&cfg, &FakeFolds, "outline", json!({"path": "pkg/gone.py"}));
    assert!(is_error && text.contains("not a file"), "{text}");
    let (text, is_error) = call(&cfg, &FakeFolds, "outline", json!({"path": "notes.txt"}));
    assert!(is_error && text.contains("read it instead"), "{text}");
    let (text, is_error) = call(
        &Config::default(),
        &FakeFolds,
        "outline",
        json!({"path": "a.py"}),
    );
    assert!(is_error && text.contains("no repo is bound"), "{text}");
    let (text, is_error) = call(&cfg, &FakeFolds, "unfold", json!({"path": "pkg/store.py"}));
    assert!(is_error && text.contains("symbol is required"), "{text}");
}

#[test]
fn mem_search_runs_end_to_end_through_the_memory_api() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn =
        common::store::open(&dir.path().join("saengharness.db"), &[memory::MIGRATIONS]).unwrap();
    memory::store::insert_observation(
        &mut conn,
        &memory::store::NewObservation {
            memory_session_id: "s".into(),
            project: "git:h/o/r".into(),
            obs_type: "decision".into(),
            title: "Rollover floor stays at five percent".into(),
            narrative: Some("secret narrative".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let state = bot::memory_api::ApiState::new(conn, port, "tok".into());
            tx.send(port).unwrap();
            bot::memory_api::serve(listener, Arc::new(state)).await;
        });
    });
    let url = format!("http://127.0.0.1:{}", rx.recv().unwrap());
    let cfg = Config {
        token: "tok".into(),
        project: "git:h/o/r".into(),
        ..config(&url)
    };
    let (text, is_error) = search(&cfg, json!({"query": "rollover floor"}));
    assert!(!is_error, "{text}");
    assert!(
        text.contains("Rollover floor stays at five percent"),
        "{text}"
    );
    assert!(
        !text.contains("secret narrative"),
        "step 1 shows no narrative"
    );
    let (text, is_error) = search(
        &Config {
            token: "wrong".into(),
            ..cfg
        },
        json!({"query": "x"}),
    );
    assert!(is_error && text.contains("401"), "{text}");
}

#[test]
fn mcp_config_adds_the_memory_server_only_when_the_api_is_up() {
    let session = tempfile::tempdir().unwrap();
    let sub = Subagent {
        agy_command: "agy",
        model: "",
        timeout_s: 180,
        lounge_url: "",
    };
    let exe = Path::new("C:/bin/saengharness.exe");
    let memory = MemoryMcp {
        url: "http://127.0.0.1:8766",
        project: "git:host/o/r",
        repo_root: "C:/repo",
    };
    let args = hooks::mcp_config_args_with(session.path(), exe, &sub, Some(&memory), None);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let entry = &written["mcpServers"][SERVER_NAME];
    assert_eq!(entry["args"], json!(["mcp", "memory"]));
    assert_eq!(entry["env"][mcp_memory::URL_ENV], "http://127.0.0.1:8766");
    // The CLI expands the placeholder from its own env (read_gate::hook_env): no token on disk.
    assert_eq!(
        entry["env"][mcp_memory::TOKEN_ENV],
        format!("${{{}}}", mcp_memory::TOKEN_ENV)
    );
    assert_eq!(entry["env"][mcp_memory::PROJECT_ENV], "git:host/o/r");
    assert_eq!(entry["env"][mcp_memory::REPO_ROOT_ENV], "C:/repo");
    let allowed: Vec<&str> = args[3].split(',').collect();
    for tool in mcp_memory::TOOLS {
        assert!(
            allowed.contains(&format!("mcp__{SERVER_NAME}__{tool}").as_str()),
            "{allowed:?}"
        );
    }
    // The gemini-subagent server (and its `Program::Agy` spawn) is retired: 2026-12-02.
    assert!(
        !allowed.iter().any(|t| t.contains(hooks::SUBAGENT_SERVER)),
        "{allowed:?}"
    );
    assert!(!args[3].contains(hooks::SUBAGENT_SERVER), "{}", args[3]);

    // No memory server and no gateway: nothing to configure, so no --mcp-config at all.
    let args = hooks::mcp_config_args_with(session.path(), exe, &sub, None, None);
    assert!(args.is_empty(), "{args:?}");
}

#[test]
fn codegraph_folds_render_outline_unfold_and_closest() {
    let src = "class Foo:\n    def bar(self):\n        return 1\n\n\ndef baz():\n    return 2\n";
    let folds = mcp_memory::CodegraphFolds;
    let outline = folds.outline("m.py", src, 2000).expect("outline");
    assert!(
        outline.contains("bar") && outline.contains("baz"),
        "{outline}"
    );
    assert!(
        folds
            .unfold("m.py", src, "baz")
            .expect("unfold")
            .contains("return 2")
    );
    assert!(folds.unfold("m.py", src, "nope").is_none());
    assert!(
        folds
            .closest("m.py", src, "ba")
            .expect("closest")
            .contains("baz")
    );
    assert!(folds.closest("m.py", "def (:\n", "x").is_none());
}

#[test]
fn harness_tools_carry_the_ts_harness_mcp_names_and_schemas() {
    let tools = mcp_memory::harness_tools();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "repo-memory__mem_search",
            "repo-memory__outline",
            "repo-memory__unfold"
        ]
    );
    assert_eq!(tools[1].tool, "outline");
    assert_eq!(tools[1].parameters["required"], json!(["path"]));
    assert!(tools[0].description.contains("guided steps"));
}

#[tokio::test]
async fn harness_call_answers_inside_a_runtime_with_the_text_as_a_json_string() {
    let fake = worker();
    let cfg = Config {
        token: "tok".into(),
        project: "git:h/o/r".into(),
        ..config(&fake.url)
    };
    let out = mcp_memory::harness_call("mem_search", json!({"query": "floor"}), &cfg, &NoFolds);
    assert_eq!(out, json!("mem-search step 1 of 3: Memory Index"));
    {
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen[0].auth.as_deref(), Some("Bearer tok"));
        assert_eq!(seen[0].body["project"], "git:h/o/r");
    }
    // A failed tool keeps its text: the harness ignores `isError`.
    let out = mcp_memory::harness_call(
        "outline",
        json!({"path": "a.py"}),
        &Config::default(),
        &NoFolds,
    );
    assert!(
        out.as_str().is_some_and(|t| t.contains("no repo is bound")),
        "{out}"
    );
    // A JSON-RPC error is the TS `{errorMessage}` object.
    let out = mcp_memory::harness_call("nope", json!({}), &cfg, &NoFolds);
    assert!(
        out["errorMessage"]
            .as_str()
            .is_some_and(|m| m.contains("Unknown tool")),
        "{out}"
    );
}

#[test]
fn harness_env_needs_the_api_and_carries_the_turn_repo() {
    assert!(mcp_memory::harness_env(None, "C:\repo", "git:h/o/r").is_empty());
    let endpoint = bot::memory_api::Endpoint {
        url: "http://127.0.0.1:9".into(),
        token: "tok".into(),
    };
    let env: std::collections::HashMap<String, String> =
        mcp_memory::harness_env(Some(&endpoint), "C:\repo", "git:h/o/r")
            .into_iter()
            .collect();
    assert_eq!(env[mcp_memory::URL_ENV], "http://127.0.0.1:9");
    assert_eq!(env[mcp_memory::TOKEN_ENV], "tok");
    assert_eq!(env[mcp_memory::PROJECT_ENV], "git:h/o/r");
    assert_eq!(env[mcp_memory::REPO_ROOT_ENV], "C:\repo");
    assert_eq!(env.len(), 4);
}
