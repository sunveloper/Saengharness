//! Live smoke S11.281 (docs/smoke-checks.md, docs/orchestrator.md#the-14-step-scenario, TODO.md
//! O.M7): the 14-step scenario on a real model. Every role (orchestrator, coder, reviewer, drift
//! reviewer) runs GLM-5.3-Flash on z.ai (owner gate A 2026-11-27: at most 3 runs, $1 in total).
//! S11.280 scripts the same loop; here the model decides every call.
//!
//! Bot side as `jobs.rs` runs it, without Discord: each owner turn calls `phase::on_owner_turn`,
//! each reply goes through `GateStore::apply_markers` (a design gate -> `phase::on_design_gate`),
//! each answer through `resume_prompt_for_reply` (the design-gate hook), each turn ends with
//! `phase::on_turn_end`; an exit-5 violation below the strike limit runs the bot's resume turn.
//! Turns: (1) the owner asks for `math::add` and a design doc first -> a design gate; (2)
//! `revise: ... checked_add ... Option<u8>` -> a new gate, phase stays `design`; (3) `approve` ->
//! `implementing` + `base_sha`, then the orchestrator briefs a coder in its own worktree, a
//! reviewer, merges with `merge_branch`, runs the drift review and the `handover`; up to 2 more
//! `continue` turns when it stops early.
//!
//! Must hold: both design gates, the phase moves, a Notebook item `merged`, coder + reviewer rows,
//! events spawn/brief/report/verdict/merge/handover, a merge commit on the orchestrator branch in
//! `base_sha..HEAD`, `main` untouched, the merged `math::add(2, 3)` / `(200, 100)` print
//! `Some(5)` / `None` (rustc-built), the task closed (`idle`). Recorded only (model variance): a
//! review fail + revision loop, violations, turns, calls, tokens, USD.
//!
//! Spend cap: the harness talks to a loopback proxy that adds the real z.ai key, forwards, and
//! prices each call's `usage` at the embedded `glm-5.3-flash` rates; once the run's total reaches
//! [`CAP_USD`] every call gets HTTP 402 (non-retryable: the turn fails). Turn stdout/stderr and a
//! summary land in `.dev/smoke-orchestrator-live/`; a failed run keeps its temp repo (path logged).
//! Needs `.dev/config.toml` `[provider_zai]` ([`crate::smoke_harness_providers::zai`]).
//! Unverified: Discord (S11.279 drives the gate card); a run the model does not finish.
//! Run: `cargo test --test all smoke_orchestrator_merge_live:: -- --ignored --nocapture`.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::gate::GateStore;
use bot::orchestrator::{Next, Violation, phase};
use bot::session::SessionStore;
use serde_json::{Value, json};

use crate::smoke_harness_providers::{ZAI_MODEL, zai};
use crate::smoke_orchestrator_brief_wiring::git;

const CH: u64 = 7802;
const KEY: &str = "github.com/sunveloper/smoke-merge-live";
/// One run's spend cap (owner gate A 2026-11-27: 3 runs, $1 in total).
const CAP_USD: f64 = 0.33;
/// The embedded price row the proxy bills every call at.
const PRICE_MODEL: &str = "glm-5.3-flash";
/// `[orchestrator] strikes_before_owner` default.
const STRIKES: u32 = 3;
const TURN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// `continue` turns after the approve turn when no handover is written yet.
const MAX_CONTINUES: u32 = 2;
/// Bot resume turns after a violation, per owner turn.
const MAX_RESUMES: u32 = 2;
const REVISE: &str =
    "revise: on u8 overflow add must return None: use checked_add and return Option<u8>";

/// What the metering proxy forwarded so far.
#[derive(Debug, Default)]
struct Meter {
    calls: u32,
    input: u64,
    cached: u64,
    output: u64,
    usd: f64,
}

/// A loopback OpenAI-compatible endpoint that forwards to `upstream` with `key` and bills every
/// call; at `cap` USD it answers 402. Returns its base URL and the meter.
fn metering_proxy(upstream: &str, key: String, cap: f64) -> (String, Arc<Mutex<Meter>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let url = reqwest::Url::parse(&format!("{}/", upstream.trim_end_matches('/')))
        .and_then(|u| u.join("chat/completions"))
        .unwrap()
        .to_string();
    let price = common::usage::pricing::PricingMap::embedded()
        .price(PRICE_MODEL)
        .expect("embedded price of glm-5.3-flash");
    let meter: Arc<Mutex<Meter>> = Arc::default();
    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap(),
    );
    let client = reqwest::Client::new();
    let shared = meter.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let (rt, client, url, key, meter) = (
                rt.clone(),
                client.clone(),
                url.clone(),
                key.clone(),
                shared.clone(),
            );
            std::thread::spawn(move || {
                forward(&rt, &client, &url, &key, &meter, price, cap, stream)
            });
        }
    });
    (base, meter)
}

/// The request body of one HTTP/1.1 request (`content-length` framed, as the harness sends).
fn read_request(stream: &TcpStream) -> Option<Vec<u8>> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(body)
}

/// `(prompt, cached, completion)` tokens of a response: the last SSE `usage` chunk, else the
/// JSON body's `usage`.
fn usage_of(body: &[u8]) -> Option<(u64, u64, u64)> {
    let text = String::from_utf8_lossy(body);
    let from = |v: &Value| {
        let u = &v["usage"];
        u.is_object().then(|| {
            (
                u["prompt_tokens"].as_u64().unwrap_or(0),
                u["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                u["completion_tokens"].as_u64().unwrap_or(0),
            )
        })
    };
    text.lines()
        .rev()
        .filter_map(|l| l.trim().strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
        .find_map(|v| from(&v))
        .or_else(|| {
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| from(&v))
        })
}

#[allow(clippy::too_many_arguments)]
fn forward(
    rt: &tokio::runtime::Runtime,
    client: &reqwest::Client,
    url: &str,
    key: &str,
    meter: &Mutex<Meter>,
    price: common::usage::pricing::Pricing,
    cap: f64,
    mut stream: TcpStream,
) {
    let Some(body) = read_request(&stream) else {
        return;
    };
    let spent = meter.lock().unwrap().usd;
    if spent >= cap {
        eprintln!("op=smoke.proxy refused=cap usd={spent:.4} cap={cap} next=402");
        let msg =
            format!(r#"{{"error":{{"message":"smoke cost cap reached: ${spent:.4} of ${cap}"}}}}"#);
        let _ = write!(
            stream,
            "HTTP/1.1 402 Payment Required\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{msg}",
            msg.len()
        );
        return;
    }
    let started = Instant::now();
    let (status, seen) = rt.block_on(async {
        let sent = client
            .post(url)
            .bearer_auth(key)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await;
        let mut resp = match sent {
            Ok(r) => r,
            Err(e) => {
                eprintln!("op=smoke.proxy error=send cause={e} next=502");
                let msg = r#"{"error":{"message":"smoke proxy: upstream unreachable"}}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 502 Bad Gateway\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{msg}",
                    msg.len()
                );
                return (502, Vec::new());
            }
        };
        let status = resp.status();
        let ctype = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/json")
            .to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 {} {}\r\ncontent-type: {ctype}\r\nconnection: close\r\n\r\n",
            status.as_u16(),
            status.canonical_reason().unwrap_or("Upstream")
        );
        let mut all = Vec::new();
        loop {
            match resp.chunk().await {
                Ok(Some(c)) => {
                    let _ = stream.write_all(&c);
                    let _ = stream.flush();
                    all.extend_from_slice(&c);
                }
                Ok(None) => break,
                Err(e) => {
                    eprintln!("op=smoke.proxy error=stream cause={e} next=close");
                    break;
                }
            }
        }
        (status.as_u16(), all)
    });
    let mut m = meter.lock().unwrap();
    m.calls += 1;
    let Some((input, cached, output)) = usage_of(&seen) else {
        let head: String = String::from_utf8_lossy(&seen).chars().take(300).collect();
        eprintln!(
            "op=smoke.proxy call={} status={status} usage=none secs={:.1} body={head:?}",
            m.calls,
            started.elapsed().as_secs_f64()
        );
        return;
    };
    let tokens = common::usage::cost::Tokens {
        input: input.saturating_sub(cached),
        output,
        cache_read: cached,
        ..Default::default()
    };
    let usd = common::usage::cost::cost_usd(&tokens, &price);
    m.input += input;
    m.cached += cached;
    m.output += output;
    m.usd += usd;
    eprintln!(
        "op=smoke.proxy call={} status={status} input={input} cached={cached} output={output} usd={usd:.4} total={:.4} secs={:.1}",
        m.calls,
        m.usd,
        started.elapsed().as_secs_f64()
    );
}

/// Keeps the temp dir when the test panics, for the next agent to debug.
struct KeepOnPanic(Option<tempfile::TempDir>);

impl Drop for KeepOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking()
            && let Some(t) = self.0.take()
        {
            eprintln!("op=smoke.keep dir={}", t.keep().display());
        }
    }
}

struct Rig {
    base: String,
    orch: PathBuf,
    session: PathBuf,
    artifacts: PathBuf,
    turns: u32,
    violations: Vec<String>,
}

impl Rig {
    /// One real `saengharness harness run --agent orchestrator` turn, prompt on stdin (as the bot).
    fn run(&mut self, prompt: &str) -> (Option<i32>, String, String) {
        self.turns += 1;
        let n = self.turns;
        let started = Instant::now();
        let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args([
                "harness",
                "run",
                "--headless",
                "--json",
                "--read-allow-all",
                "--session-id",
                bot::harness::SESSION_ID,
            ])
            .arg("--session-dir")
            .arg(&self.session)
            .arg("--cwd")
            .arg(&self.orch)
            .args(["--agent", "orchestrator", "--model", ZAI_MODEL])
            .envs(bot::harness::profile_env(&self.base, Some("x"), None))
            .env(bot::harness::PROVIDER_ENV, "zai")
            .env_remove("SAENGHARNESS_AGENT_DEPTH")
            .env_remove("SAENGHARNESS_AGENT_PROFILES")
            .env_remove("SAENGHARNESS_AGENT_DEFAULT_PROFILE")
            .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
            .env_remove("SAENGHARNESS_POLICY_SCOPE")
            .env_remove("SAENGHARNESS_BRIEF_SPECIALTY")
            .env_remove("SAENGHARNESS_BRIEF_PERSONA")
            .env_remove(common::rule_hook::ENV)
            .env_remove(harness::prompt::RULES_FILE_ENV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(prompt.as_bytes()).unwrap();
        drop(stdin);
        let pipe = |mut r: Box<dyn Read + Send>| {
            std::thread::spawn(move || {
                let mut s = String::new();
                let _ = r.read_to_string(&mut s);
                s
            })
        };
        let out = pipe(Box::new(child.stdout.take().unwrap()));
        let err = pipe(Box::new(child.stderr.take().unwrap()));
        let deadline = Instant::now() + TURN_TIMEOUT;
        let status = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break s;
            }
            if Instant::now() > deadline {
                common::process::kill::kill_process_tree(child.id());
                panic!("turn {n}: no exit after {TURN_TIMEOUT:?}, process tree killed");
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        let (stdout, stderr) = (out.join().unwrap(), err.join().unwrap());
        std::fs::write(
            self.artifacts.join(format!("turn-{n}.stdout.jsonl")),
            &stdout,
        )
        .unwrap();
        std::fs::write(self.artifacts.join(format!("turn-{n}.stderr.txt")), &stderr).unwrap();
        eprintln!(
            "op=smoke.turn n={n} exit={:?} secs={:.1}",
            status.code(),
            started.elapsed().as_secs_f64()
        );
        (status.code(), stdout, stderr)
    }

    /// One owner turn as `jobs.rs` runs it: the phase hook, the turn (plus the bot's resume
    /// turns after a violation below the strike limit), the gate markers, the turn-end hook.
    /// Returns the reply and the design gate it opened, if any.
    fn owner_turn(&mut self, gates: &GateStore, prompt: &str) -> (String, Option<String>) {
        bot::orchestrator::reset_strikes(&self.session);
        phase::on_owner_turn(&self.session, prompt);
        let mut prompt = prompt.to_string();
        let mut reply = None;
        for _ in 0..=MAX_RESUMES {
            let (code, stdout, stderr) = self.run(&prompt);
            if code == Some(5) {
                let v = Violation::from_stdout(&stdout, STRIKES)
                    .unwrap_or_else(|| panic!("exit 5 without a policy_violation: {stderr}"));
                let line = format!(
                    "turn {}: {} {} on {:?} strike {}/{}",
                    self.turns, v.role, v.tool, v.paths, v.strike, v.of
                );
                eprintln!("op=smoke.violation {line}");
                self.violations.push(line);
                assert_eq!(v.next(), Next::Resume, "violation needs the owner: {v:?}");
                prompt = bot::orchestrator::resume_prompt(&v);
                continue;
            }
            let tail: String = stderr.lines().rev().take(15).collect::<Vec<_>>().join("\n");
            assert_eq!(code, Some(0), "turn {}: {tail}", self.turns);
            reply = Some(bot::harness::parse_result(&stdout, &stderr));
            break;
        }
        let reply = reply.expect("violations used up the resume turns");
        let (_, gate) = gates.apply_markers(&reply, KEY, CH);
        let design = gate
            .filter(|g| phase::is_design_kind(&g.kind))
            .map(|g| g.question);
        if let Some(q) = &design {
            phase::on_design_gate(&self.session, q);
        }
        (reply, design)
    }
}

fn excerpt(text: &str) -> String {
    text.chars().take(600).collect()
}

/// `math::add(2, 3)` and `math::add(200, 100)` of the crate at `lib`, built with rustc.
fn run_add(lib: &Path, out: &Path) -> String {
    let rlib = out.join("libsmoke_math.rlib");
    let built = Command::new("rustc")
        .args([
            "--edition",
            "2021",
            "--crate-type",
            "rlib",
            "--crate-name",
            "smoke_math",
        ])
        .arg(lib)
        .arg("-o")
        .arg(&rlib)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "merged crate does not build: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let main = out.join("main.rs");
    std::fs::write(
        &main,
        "fn main() {\n    println!(\"{:?}\", smoke_math::math::add(2, 3));\n    println!(\"{:?}\", smoke_math::math::add(200, 100));\n}\n",
    )
    .unwrap();
    let exe = out.join("check-add.exe");
    let linked = Command::new("rustc")
        .args(["--edition", "2021", "--extern"])
        .arg(format!("smoke_math={}", rlib.display()))
        .arg(&main)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        linked.status.success(),
        "check program does not build: {}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let ran = Command::new(&exe).output().unwrap();
    String::from_utf8_lossy(&ran.stdout).replace("\r\n", "\n")
}

#[test]
#[ignore = "live: real z.ai GLM-5.3-Flash turns (spend capped), real saengharness binary, real git; run with --ignored"]
fn the_fourteen_step_scenario_on_glm_flash_merges_reviewed_work_and_closes_the_task() {
    let started = Instant::now();
    let (upstream, key) = zai();
    let (base, meter) = metering_proxy(&upstream, key, CAP_USD);
    let artifacts = Path::new(env!("CARGO_MANIFEST_DIR")).join(".dev/smoke-orchestrator-live");
    let _ = std::fs::remove_dir_all(&artifacts); // silent-ok: absent on a first run
    std::fs::create_dir_all(&artifacts).unwrap();
    let keep = KeepOnPanic(Some(
        tempfile::Builder::new()
            .prefix("smoke-orch-live")
            .tempdir()
            .unwrap(),
    ));
    let root = keep.0.as_ref().unwrap().path().to_path_buf();
    let slash = |p: &Path| p.to_string_lossy().replace('\\', "/");

    // A tiny cargo crate on `main`; the orchestrator works on branch `orch` in its own worktree.
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "smoke"]);
    git(&repo, &["config", "user.email", "smoke@example.invalid"]);
    for (path, text) in [
        (
            "Cargo.toml",
            "[package]\nname = \"smoke_math\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (".gitignore", "/target\n"),
        (
            "README.md",
            "# smoke_math\n\nA tiny Rust library. `src/math.rs` holds the math helpers; `cargo test` runs the tests.\n",
        ),
        ("src/lib.rs", "pub mod math;\n"),
        ("src/math.rs", ""),
    ] {
        std::fs::write(repo.join(path), text).unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    let orch = root.join("wt-orch");
    git(
        &repo,
        &["worktree", "add", "-q", &slash(&orch), "-b", "orch", "HEAD"],
    );

    let db = || common::store::open(&root.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(&root, "anvil", db()));
    let gates = GateStore::new(db());
    phase::attach(&gates, sessions.clone());
    sessions.save_pending_repo(CH, &orch.to_string_lossy());
    let session = sessions.dir(CH);
    std::fs::create_dir_all(&session).unwrap();
    let mut rig = Rig {
        base,
        orch: orch.clone(),
        session: session.clone(),
        artifacts: artifacts.clone(),
        turns: 0,
        violations: Vec::new(),
    };

    // Steps 1-2: the owner's message; the orchestrator drafts the doc and opens the gate.
    let ask = format!(
        "Add `math::add(a: u8, b: u8)` to `src/math.rs` (the module is already declared in `src/lib.rs`), with a unit test. \
         Draft the design doc in `docs/designs/` first and ask me to approve it before any code is written. \
         Put child worktrees under `{}` (for example `git worktree add {}/coder-1 -b coder-1 HEAD`).",
        slash(&root.join("wt")),
        slash(&root.join("wt"))
    );
    let (reply, gate) = rig.owner_turn(&gates, &ask);
    let q1 = gate.unwrap_or_else(|| panic!("turn 1 opened no design gate: {}", excerpt(&reply)));
    let task = phase::state(&session).unwrap();
    assert_eq!(task.phase, "design", "{task:?}");
    assert!(task.design_doc.starts_with("docs/designs/"), "{task:?}");
    eprintln!("op=smoke.step n=2 gate={q1:?}");

    // Steps 3-4: the owner asks for a revision; the orchestrator revises and asks again.
    let prompt = gates.resume_prompt_for_reply(KEY, CH, REVISE);
    let (reply, gate) = rig.owner_turn(&gates, &prompt);
    let q2 =
        gate.unwrap_or_else(|| panic!("the revise turn opened no new gate: {}", excerpt(&reply)));
    assert_eq!(phase::state(&session).unwrap().phase, "design");
    eprintln!("op=smoke.step n=4 gate={q2:?}");

    // Step 5: approve -> implementing, base_sha = the orchestrator branch's HEAD.
    let prompt = gates.resume_prompt_for_reply(KEY, CH, "approve");
    let task = phase::state(&session).unwrap();
    let base_sha = git(&orch, &["rev-parse", "HEAD"]);
    assert_eq!(
        (task.phase.as_str(), task.base_sha.as_str()),
        ("implementing", base_sha.as_str()),
        "{task:?}"
    );

    // Steps 6-14: one turn, plus `continue` turns while no handover is written.
    let mut prompt = prompt;
    let mut handover = None;
    let mut notebook = None;
    for i in 0..=MAX_CONTINUES {
        let (reply, _) = rig.owner_turn(&gates, &prompt);
        if let Some(record) = common::orchestrator_turn::read_handover(&session) {
            notebook = Some(harness::tools::notebook::load(&session));
            handover = Some(record);
        }
        let closed = phase::on_turn_end(&session);
        if handover.is_some() {
            assert!(closed.is_some(), "a handover the bot did not close");
            eprintln!(
                "op=smoke.step n=14 turn={} reply={:?}",
                rig.turns,
                excerpt(&reply)
            );
            break;
        }
        eprintln!(
            "op=smoke.continue i={i} phase={:?} reply={:?}",
            phase::state(&session).map(|t| t.phase),
            excerpt(&reply)
        );
        prompt = gates.resume_prompt_for_reply(KEY, CH, "continue until the task is handed over");
    }
    let m = meter.lock().unwrap();
    let spend = json!({"calls": m.calls, "input": m.input, "cached": m.cached, "output": m.output, "usd": m.usd});
    drop(m);
    let record = handover.unwrap_or_else(|| {
        panic!(
            "no handover after {} turns; spend {spend}; see {}",
            rig.turns,
            artifacts.display()
        )
    });
    let nb = notebook.unwrap();

    // The Notebook: a merged item, coder + reviewer rows, the system events of the loop.
    let merged: Vec<&str> = nb
        .items
        .iter()
        .filter(|i| i.status == "merged")
        .map(|i| i.id.as_str())
        .collect();
    let roles: BTreeSet<&str> = nb.agents.iter().map(|a| a.role.as_str()).collect();
    let kinds: BTreeSet<&str> = nb.events.iter().map(|e| e.kind.as_str()).collect();
    // Run 1 (2026-11-27): every report read as "no SAENGHARNESS_REPORT line" (string where a list
    // was expected); the orchestrator then accepted on override. A parsed report shows here.
    let reports: Vec<&str> = nb
        .events
        .iter()
        .filter(|e| e.kind == "report" && !e.item.is_empty())
        .map(|e| e.detail.as_str())
        .collect();
    let parsed = reports.iter().filter(|d| !d.contains("missing")).count();
    let summary = json!({
        "turns": rig.turns,
        "secs": started.elapsed().as_secs_f64(),
        "spend": spend,
        "violations": rig.violations,
        "items": nb.items.iter().map(|i| json!({"id": i.id, "status": i.status,
            "revisions": i.revisions, "review_fails": i.review_fails})).collect::<Vec<_>>(),
        "agents": nb.agents.iter().map(|a| json!({"name": a.name, "role": a.role, "status": a.status}))
            .collect::<Vec<_>>(),
        "events": kinds,
        "reports": reports,
        "handover": {"items": record.items, "drift": record.drift, "overrides": record.overrides},
        "revision_loop": nb.items.iter().any(|i| i.review_fails > 0 && i.revisions > 0),
    });
    std::fs::write(
        artifacts.join("summary.json"),
        serde_json::to_string_pretty(&summary).unwrap(),
    )
    .unwrap();
    eprintln!("op=smoke.summary {summary}");
    assert!(!merged.is_empty(), "no merged item: {summary}");
    assert!(parsed > 0, "no child report parsed: {summary}");
    for role in ["coder", "reviewer"] {
        assert!(roles.contains(role), "no {role} agent: {summary}");
    }
    for kind in ["spawn", "brief", "report", "verdict", "merge", "handover"] {
        assert!(kinds.contains(kind), "no {kind} event: {summary}");
    }
    assert!(!record.drift.is_empty(), "{summary}");
    assert_eq!(record.base_sha, base_sha);

    // Git: a merge commit since base_sha on `orch`, `main` untouched, the merged code right.
    let merges = git(
        &orch,
        &["rev-list", "--merges", &format!("{base_sha}..HEAD")],
    );
    assert!(
        !merges.is_empty(),
        "no merge commit on orch since {base_sha}"
    );
    assert_eq!(
        git(&repo, &["rev-list", "--count", "main"]),
        "1",
        "main untouched"
    );
    let check = root.join("check");
    std::fs::create_dir_all(&check).unwrap();
    assert_eq!(
        run_add(&orch.join("src/lib.rs"), &check),
        "Some(5)\nNone\n",
        "the merged add does not follow the approved design"
    );

    // The bot closed the task after the handover turn.
    assert_eq!(phase::state(&session).unwrap().phase, "idle");
    eprintln!(
        "S11.281 ok: {} turns, items {merged:?}, ${:.4}, {:.1} s",
        rig.turns,
        summary["spend"]["usd"].as_f64().unwrap_or(0.0),
        started.elapsed().as_secs_f64()
    );
}
