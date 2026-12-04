//! `saengharness diag smoke claude|agy|usage`: ping each CLI once per model x effort the dashboard
//! offers, and fetch each Claude account's usage once. Pure parts (combos,
//! verdicts, summary) are tested; [`run_capture`] spawns the real CLI. docs/dev-scripts.md#saengharness-diag-smoke.

use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::process::{ConsoleMode, JobObject, Program, ProgramInputs, SpawnSpec, std_command};
use serde_json::Value;

/// Detail text kept per line.
const WIDTH: usize = 160;
/// agy results that get one retry.
const TRANSIENT: [&str; 2] = ["No capacity", "503"];

/// One ping to send: account dir (`None` = the CLI's default), model, effort (`""` = no flag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub dir: Option<String>,
    pub model: String,
    pub effort: String,
}

/// `(model, effort)` pairs: each model's ladder filtered by `efforts`; a model without a ladder
/// runs once with no effort, unless an effort filter is given. `models` empty = every model.
pub fn combos(
    table: &[(&str, &[&str])],
    models: &[String],
    efforts: &[String],
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (model, ladder) in table {
        if !models.is_empty() && !models.iter().any(|m| m == model) {
            continue;
        }
        if ladder.is_empty() {
            if efforts.is_empty() {
                out.push(((*model).to_string(), String::new()));
            }
            continue;
        }
        out.extend(
            ladder
                .iter()
                .filter(|e| efforts.is_empty() || efforts.iter().any(|f| f == *e))
                .map(|e| ((*model).to_string(), (*e).to_string())),
        );
    }
    out
}

/// Every combo on every dir (`dirs` empty = one pass on the CLI's default account).
pub fn targets(dirs: &[String], combos: &[(String, String)]) -> Vec<Target> {
    let dirs: Vec<Option<String>> = if dirs.is_empty() {
        vec![None]
    } else {
        dirs.iter().cloned().map(Some).collect()
    };
    dirs.iter()
        .flat_map(|dir| {
            combos.iter().map(move |(model, effort)| Target {
                dir: dir.clone(),
                model: model.clone(),
                effort: effort.clone(),
            })
        })
        .collect()
}

fn cut(text: &str) -> String {
    common::text::clip_chars(&text.trim().replace('\n', " "), WIDTH).to_owned()
}

fn last_line(code: Option<i32>, stdout: &str, stderr: &str) -> String {
    let text = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let last = text.lines().rev().find(|l| !l.trim().is_empty());
    let code = code.map_or_else(|| "?".to_string(), |c| c.to_string());
    format!("exit {code}: {}", last.map_or("no output".to_string(), cut))
}

/// `(ok, detail)` of one `claude -p ping --output-format json` run.
pub fn claude_verdict(code: Option<i32>, stdout: &str, stderr: &str) -> (bool, String) {
    // silent-ok: non-JSON stdout is judged by its last line below
    let data: Option<Value> = serde_json::from_str(stdout.trim()).ok();
    if let Some(data) = data.filter(|d| d.get("result").is_some()) {
        let detail = cut(&match &data["result"] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });
        if data["is_error"].as_bool().unwrap_or(false) || code != Some(0) {
            return (false, detail);
        }
        let models: Vec<&str> = data["modelUsage"]
            .as_object()
            .map(|m| m.keys().map(String::as_str).collect())
            // silent-ok: Option: no modelUsage = no model tag
            .unwrap_or_default();
        return if models.is_empty() {
            (true, detail)
        } else {
            (true, format!("{detail} [{}]", models.join(",")))
        };
    }
    (false, last_line(code, stdout, stderr))
}

/// `(ok, detail)` of one agy stream-json run: the last `result` event decides, tagged with the
/// model `init` reported.
pub fn agy_verdict(code: Option<i32>, stdout: &str, stderr: &str) -> (bool, String) {
    let (mut model, mut result) = (String::new(), None::<Value>);
    for event in stdout
        .lines()
        // silent-ok: non-JSON lines in the stream are skipped by design
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        match event["event"].as_str() {
            Some("init") => {
                if let Some(m) = event["init"]["model"].as_str().filter(|m| !m.is_empty()) {
                    model = m.to_string();
                }
            }
            Some("result") => {
                result = Some(if event["result"].is_object() {
                    event["result"].clone()
                } else {
                    event
                });
            }
            _ => {}
        }
    }
    let Some(result) = result else {
        return (false, last_line(code, stdout, stderr));
    };
    let ok = result["status"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("SUCCESS"))
        && code == Some(0);
    let pick = |k: &str| {
        result[k]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let detail = cut(&if ok {
        pick("response")
    } else {
        pick("error").or_else(|| pick("response"))
    }
    // silent-ok: Option: a result with no text gives an empty detail
    .unwrap_or_default());
    if model.is_empty() {
        (ok, detail)
    } else {
        (ok, format!("{detail} [{model}]"))
    }
}

/// Whether a failed agy detail is worth one retry.
pub fn transient(detail: &str) -> bool {
    TRANSIENT.iter().any(|m| detail.contains(m))
}

/// One result line (`OK  ` / `FAIL`), the dir's leaf name before the detail.
pub fn line(target: &Target, ok: bool, detail: &str) -> String {
    let tag = target
        .dir
        .as_deref()
        .and_then(|d| Path::new(d).file_name())
        .map(|n| format!("{} ", n.to_string_lossy()))
        // silent-ok: Option: no dir = no tag
        .unwrap_or_default();
    let effort = if target.effort.is_empty() {
        "-"
    } else {
        &target.effort
    };
    format!(
        "{} {:<16} {:<7} {tag}{detail}",
        if ok { "OK  " } else { "FAIL" },
        target.model,
        effort
    )
}

/// One account's usage fetch: `Ok((plan, five_hour %, seven_day %, ms))` or the error text.
pub type UsageResult = Result<(String, Option<f64>, Option<f64>, u128), String>;

/// `(exit_code, lines)` of the usage smoke: a failed
/// account or a within-TTL re-read that hit HTTP fails it.
pub fn usage_summary(results: &[(String, UsageResult)], cache_calls: usize) -> (i32, Vec<String>) {
    let pct = |v: Option<f64>| v.map_or("—".to_string(), |v| format!("{v:.0}%"));
    let mut ok = true;
    let mut lines: Vec<String> = results
        .iter()
        .map(|(label, r)| match r {
            Ok((plan, five, week, ms)) => {
                let plan = if plan.is_empty() { "?" } else { plan };
                format!(
                    "✓ {label} ({plan}) weekly={} 5h={} {ms}ms",
                    pct(*week),
                    pct(*five)
                )
            }
            Err(detail) => {
                ok = false;
                format!("✗ {label}: {detail}")
            }
        })
        .collect();
    if cache_calls > 0 {
        ok = false;
        lines.push(format!(
            "✗ cache: re-read within TTL made {cache_calls} HTTP call(s) — cache broken"
        ));
    } else {
        lines.push("✓ cache: re-read within TTL made 0 HTTP calls".into());
    }
    (if ok { 0 } else { 1 }, lines)
}

/// `utilization` of window `key` (`five_hour`, `seven_day`) in a usage payload.
pub fn utilization(data: &Value, key: &str) -> Option<f64> {
    data.get(key)?.get("utilization")?.as_f64()
}

/// Runs `program args` in `cwd` with `env` and `stdin`, killing the tree after `timeout`;
/// `(exit code or None on timeout/spawn error, stdout, stderr or the error)`. Blocking.
pub fn run_capture(
    program: &Program,
    inputs: &ProgramInputs,
    args: &[String],
    env: &[(String, String)],
    stdin: Option<&str>,
    cwd: &Path,
    timeout: Duration,
) -> (Option<i32>, String, String) {
    let spec = SpawnSpec {
        program,
        inputs,
        args: args.iter().map(Into::into).collect(),
        cwd: Some(cwd.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut cmd = match std_command(&spec) {
        Ok(c) => c,
        Err(e) => return (None, String::new(), e.to_string()),
    };
    cmd.envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (None, String::new(), e.to_string()),
    };
    let job = JobObject::new();
    job.assign(child.id());
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take())
        && let Err(e) = pipe.write_all(text.as_bytes())
    {
        tracing::warn!(error = %e, "diag-smoke: stdin write failed");
    }
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut r) = r
                && let Err(e) = r.read_to_end(&mut bytes)
            {
                tracing::warn!(error = %e, "diag-smoke: output read failed");
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            _ => break None,
        }
    };
    if code.is_none() && !common::process::kill_process_tree(child.id()) {
        tracing::warn!("diag-smoke: tree kill failed");
    }
    let joined = |h: std::thread::JoinHandle<String>| {
        h.join().unwrap_or_else(|_| {
            tracing::warn!("diag-smoke: output drain thread panicked");
            String::new()
        })
    };
    let (out, err) = (joined(out), joined(err));
    drop(job);
    match code {
        Some(code) => (Some(code), out, err),
        None => (None, out, format!("timeout after {}s", timeout.as_secs())),
    }
}

/// A temp dir removed on drop (WARN when removal fails).
pub struct TempDir(std::path::PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> std::io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            tracing::warn!(path = %self.0.display(), error = %e, "diag-smoke: temp dir not removed");
        }
    }
}
