//! `/api/keep/*` over a real loopback socket, the turn env and the CLI client
//! (docs/designs/agy-usage.md Part 2, K1/K2/K4).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bot::keeper::api::{self, CliOp, KeepService};
use bot::keeper::{Keeper, KeeperLimits};
use reqwest::StatusCode;
use serde_json::{Value, json};

struct Server {
    base: String,
    svc: Arc<KeepService>,
    work: PathBuf,
    exe: PathBuf,
    client: reqwest::Client,
    _dir: tempfile::TempDir,
}

async fn server(enabled: bool) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let keeper = Arc::new(Keeper::new(
        dir.path().join("data"),
        KeeperLimits {
            max_per_thread: 2,
            max_total: 5,
            idle_ttl: Duration::from_secs(60),
            log_max_bytes: 1 << 20,
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let svc = Arc::new(KeepService::new(keeper, port, enabled));
    let app = api::routes(svc.clone());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Server {
        base: format!("http://127.0.0.1:{port}"),
        svc,
        work,
        exe: dir.path().join("saengharness.exe"),
        client: reqwest::Client::new(),
        _dir: dir,
    }
}

impl Server {
    /// The thread's token, as a turn of `thread` would hand it to its backend.
    fn token(&self, thread: u64) -> String {
        let env = self.svc.turn_env(thread, &self.work, None, &self.exe);
        env.into_iter()
            .find(|(k, _)| k == api::TOKEN_ENV)
            .unwrap()
            .1
    }

    async fn call(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> (StatusCode, Value) {
        let url = format!("{}/api/keep/{path}", self.base);
        let mut req = if method == "GET" {
            self.client.get(url)
        } else {
            self.client
                .post(url)
                .header("content-type", "application/json")
                .body(body.unwrap_or("{}").to_owned())
        };
        req = req.header("authorization", format!("Bearer {token}"));
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

fn sleeper() -> Value {
    if cfg!(windows) {
        json!({"name": "web", "program": "ping", "args": ["-n", "30", "127.0.0.1"]})
    } else {
        json!({"name": "web", "program": "sleep", "args": ["30"]})
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.svc.keeper.stop_all("test");
    }
}

#[tokio::test]
async fn keeper_api_round_trip() {
    let s = server(true).await;
    let t = s.token(1);
    let (st, v) = s
        .call(&t, "POST", "start", Some(&sleeper().to_string()))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "web");
    assert!(v["pid"].as_u64().unwrap() > 0);
    let (st, v) = s.call(&t, "GET", "list", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["processes"][0]["state"], "running");
    let (st, _) = s.call(&t, "GET", "log?name=web&lines=5", None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = s.call(&t, "POST", "stop", Some(r#"{"name":"web"}"#)).await;
    assert_eq!(st, StatusCode::OK);
    let (_, v) = s.call(&t, "GET", "list", None).await;
    assert!(v["processes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn keeper_api_wrong_token_is_401() {
    let s = server(true).await;
    s.token(1);
    let (st, _) = s.call("not-a-token", "GET", "list", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn keeper_api_other_thread_cannot_see_or_stop() {
    let s = server(true).await;
    let (a, b) = (s.token(1), s.token(2));
    assert_ne!(a, b);
    let (st, _) = s
        .call(&a, "POST", "start", Some(&sleeper().to_string()))
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, v) = s.call(&b, "GET", "list", None).await;
    assert!(v["processes"].as_array().unwrap().is_empty());
    let (st, _) = s.call(&b, "POST", "stop", Some(r#"{"name":"web"}"#)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s.call(&b, "GET", "log?name=web", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, v) = s.call(&a, "GET", "list", None).await;
    assert_eq!(v["processes"][0]["state"], "running");
}

#[tokio::test]
async fn keeper_api_refuses_command_cwd_and_bad_json() {
    let s = server(true).await;
    let t = s.token(1);
    let push = json!({"name": "p", "program": "git", "args": ["push", "origin", "main"]});
    let (st, v) = s.call(&t, "POST", "start", Some(&push.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    let deploy = json!({"name": "d", "program": "npm", "args": ["run", "deploy"]});
    let (st, _) = s.call(&t, "POST", "start", Some(&deploy.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let outside = std::env::temp_dir().to_string_lossy().into_owned();
    let mut body = sleeper();
    body["cwd"] = json!(outside);
    let (st, _) = s.call(&t, "POST", "start", Some(&body.to_string())).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s.call(&t, "POST", "start", Some("{nope")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (_, v) = s.call(&t, "GET", "list", None).await;
    assert!(v["processes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn keeper_api_disabled_refuses_everything() {
    let s = server(false).await;
    assert!(s.svc.turn_env(1, &s.work, None, &s.exe).is_empty());
    let (st, _) = s.call("x", "GET", "list", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[test]
fn keeper_turn_env_vars_when_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = Arc::new(Keeper::new(
        dir.path(),
        KeeperLimits {
            max_per_thread: 1,
            max_total: 1,
            idle_ttl: Duration::from_secs(60),
            log_max_bytes: 1024,
        },
    ));
    let on = KeepService::new(keeper.clone(), 4321, true);
    let exe = Path::new(r"C:\bin\saengharness.exe");
    let env: std::collections::HashMap<_, _> =
        on.turn_env(9, dir.path(), None, exe).into_iter().collect();
    assert_eq!(env[api::URL_ENV], "http://127.0.0.1:4321");
    assert_eq!(env[api::EXE_ENV], "C:/bin/saengharness.exe");
    assert_eq!(env[api::TOKEN_ENV].len(), 64);
    // Same thread keeps its token across turns.
    let again = on.turn_env(9, dir.path(), None, exe);
    assert!(
        again
            .iter()
            .any(|(k, v)| k == api::TOKEN_ENV && *v == env[api::TOKEN_ENV])
    );
    let off = KeepService::new(keeper, 4321, false);
    assert!(off.turn_env(9, dir.path(), None, exe).is_empty());
}

#[test]
fn keeper_cli_missing_env_and_refusal_exit_nonzero() {
    let (code, text) = api::cli(&|_| None, &CliOp::List);
    assert_eq!(code, 2);
    assert!(text.contains(api::TOKEN_ENV), "{text}");
    // Nothing listens on port 1: a transport failure, exit 1, one line.
    let env = |k: &str| match k {
        api::URL_ENV => Some("http://127.0.0.1:1".to_string()),
        api::TOKEN_ENV => Some("t".to_string()),
        _ => None,
    };
    let (code, text) = api::cli(&env, &CliOp::List);
    assert_eq!(code, 1);
    assert!(!text.contains('\n'), "{text}");
}

#[test]
fn keeper_refused_command_words() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(api::refused_command("git", &s(&["push"])).is_some());
    assert!(api::refused_command("git", &s(&["reset", "--hard"])).is_some());
    assert!(api::refused_command("npm", &s(&["run", "deploy"])).is_some());
    assert!(api::refused_command("npm", &s(&["run", "dev"])).is_none());
}
