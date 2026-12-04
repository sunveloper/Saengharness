//! `saengharness diag procs`: the bot's main process, what runs under it, and leftover bot children
//! with no running bot above them (after a crash or a tray Exit). See
//! docs/dev-scripts.md#saengharness-diag-procs. Pure logic here; the
//! census is one PowerShell `Get-CimInstance Win32_Process` call ([`census`]).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use common::process::{Builtin, Program, ProgramInputs};
use serde_json::Value;

/// The bot's image name.
pub const IMAGE: &str = "saengharness.exe";
/// Prompt payloads after these flags are cut to [`PROMPT_KEEP`] chars unless `--full`.
const PROMPT_FLAGS: &[&str] = &["-p", "--prompt", "--single"];
const PROMPT_KEEP: usize = 20;
const CENSUS: &str = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,CommandLine | ConvertTo-Json -Compress";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    /// `""` when Windows hides it (another user's or a protected process).
    pub cmd: String,
}

/// `ConvertTo-Json` output: an array, or one object for a single process.
pub fn parse_census(json: &str) -> Result<Vec<Proc>, String> {
    let v: Value =
        serde_json::from_str(json.trim()).map_err(|e| format!("census is not JSON: {e}"))?;
    let items = match v {
        Value::Array(a) => a,
        one @ Value::Object(_) => vec![one],
        other => return Err(format!("census is not a list: {other}")),
    };
    Ok(items
        .iter()
        .filter_map(|p| {
            Some(Proc {
                pid: u32::try_from(p.get("ProcessId")?.as_u64()?).ok()?, // silent-ok: a row without a pid is skipped
                ppid: p
                    .get("ParentProcessId")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0), // silent-ok: no parent = 0 (root)
                name: p
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(), // silent-ok: nameless row keeps ""
                cmd: p
                    .get("CommandLine")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(), // silent-ok: hidden command line = ""
            })
        })
        .collect())
}

/// Windows command-line words: whitespace splits outside double quotes; quotes dropped.
pub fn words(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut any) = (false, false);
    for c in cmd.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

/// The bot itself: `saengharness.exe` with no subcommand (only `--config <file>` allowed).
pub fn is_main(p: &Proc) -> bool {
    if !p.name.eq_ignore_ascii_case(IMAGE) {
        return false;
    }
    let mut rest = words(&p.cmd).into_iter().skip(1);
    while let Some(w) = rest.next() {
        if w == "--config" {
            rest.next();
        } else if !w.starts_with("--config=") {
            return false;
        }
    }
    true
}

/// A `saengharness diag ...` run (this command or another one): an owner tool, never bot work.
pub fn is_diag(p: &Proc) -> bool {
    p.name.eq_ignore_ascii_case(IMAGE) && {
        let mut rest = words(&p.cmd).into_iter().skip(1);
        let mut first = None;
        while let Some(w) = rest.next() {
            if w == "--config" {
                rest.next();
            } else if !w.starts_with("--config=") {
                first = Some(w);
                break;
            }
        }
        first.as_deref() == Some("diag")
    }
}

/// Command-line substrings that only a process spawned by (or for) this install carries: its
/// sessions dir, and the claude / agy commands when configured as a path (a bare `claude` would
/// flag an unrelated CLI on the machine). Empty and duplicate entries dropped.
pub fn markers(sessions_dir: &Path, inputs: &ProgramInputs) -> Vec<String> {
    let mut out = vec![sessions_dir.display().to_string()];
    for cmd in [&inputs.claude_command, &inputs.agy_command]
        .into_iter()
        .flatten()
    {
        if cmd.contains(['/', '\\']) {
            out.push(cmd.clone());
        }
    }
    let mut seen = HashSet::new();
    out.retain(|m| !m.trim().is_empty() && seen.insert(m.to_lowercase()));
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub mains: Vec<Proc>,
    /// Everything under a running main (the bot's live work).
    pub children: Vec<Proc>,
    /// Bot processes (marker or a non-main `saengharness.exe`) with no running main above them.
    pub leftovers: Vec<Proc>,
}

/// Sort the census. `me` (this diag process), its direct children and any other `diag` run are
/// never listed.
// ponytail: descendants follow ParentProcessId only; a reused parent pid can adopt an unrelated
// process (CIM gives no cheap creation-time check here). Upgrade: compare CreationDate.
pub fn classify(procs: &[Proc], markers: &[String], me: u32) -> Report {
    let mains: Vec<Proc> = procs
        .iter()
        .filter(|p| p.pid != me && is_main(p))
        .cloned()
        .collect();
    let mut kids: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in procs {
        kids.entry(p.ppid).or_default().push(p);
    }
    let mut under: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = mains.iter().map(|m| m.pid).collect();
    let main_pids: HashSet<u32> = stack.iter().copied().collect();
    while let Some(pid) = stack.pop() {
        for k in kids.get(&pid).into_iter().flatten() {
            if k.pid != pid && !main_pids.contains(&k.pid) && under.insert(k.pid) {
                stack.push(k.pid);
            }
        }
    }
    let lower: Vec<String> = markers.iter().map(|m| m.to_lowercase()).collect();
    let ours = |p: &Proc| {
        p.name.eq_ignore_ascii_case(IMAGE) || {
            let cmd = p.cmd.to_lowercase();
            lower.iter().any(|m| cmd.contains(m.as_str()))
        }
    };
    let mut report = Report {
        mains,
        ..Report::default()
    };
    for p in procs {
        // this diag run and its own census child are not the bot's work
        if p.pid == me || p.ppid == me || main_pids.contains(&p.pid) || is_diag(p) {
            continue;
        }
        if under.contains(&p.pid) {
            report.children.push(p.clone());
        } else if ours(p) {
            report.leftovers.push(p.clone());
        }
    }
    report
}

/// Cut the payload after `-p` / `--prompt` / `--single` to 20 chars + `...` (quoted or up to the
/// next ` --`); the rest of the command line stays whole. A flag followed by another flag is
/// left alone (`-p --output-format`).
pub fn shorten(cmd: &str) -> String {
    let mut out = String::new();
    let mut rest = cmd;
    while let Some((at, flag_len)) = next_flag(rest) {
        let (head, tail) = rest.split_at(at + flag_len);
        out.push_str(head);
        let spaces = tail.len() - tail.trim_start().len();
        let (gap, value) = tail.split_at(spaces);
        out.push_str(gap);
        if spaces == 0 || value.starts_with('-') || value.is_empty() {
            rest = value;
            continue;
        }
        let (quote, body, after) = match value.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let body = &value[1..];
                let end = body.find(q).unwrap_or(body.len()); // silent-ok: unclosed quote runs to the end
                let after = body.get(end + 1..).unwrap_or(""); // silent-ok: no closing quote = nothing after
                (Some(q), &body[..end], after)
            }
            _ => {
                let end = value.find(" --").unwrap_or(value.len()); // silent-ok: no next flag = value runs to the end
                (None, &value[..end], &value[end..])
            }
        };
        let short = if body.chars().count() > PROMPT_KEEP {
            format!("{}...", body.chars().take(PROMPT_KEEP).collect::<String>())
        } else {
            body.to_string()
        };
        match quote {
            Some(q) => out.extend([q.to_string(), short, q.to_string()]),
            None => out.push_str(&short),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Byte offset and length of the next prompt flag that stands as its own word.
fn next_flag(s: &str) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let mut best: Option<(usize, usize)> = None;
    for flag in PROMPT_FLAGS {
        let mut from = 0;
        while let Some(i) = s[from..].find(flag).map(|i| i + from) {
            let end = i + flag.len();
            let before = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let after = end == s.len() || bytes[end].is_ascii_whitespace();
            if before && after {
                if best.is_none_or(|(b, _)| i < b) {
                    best = Some((i, flag.len()));
                }
                break;
            }
            from = end;
        }
    }
    best
}

/// The report as the `.ps1` printed it; `full` keeps prompts whole.
pub fn render(r: &Report, full: bool) -> String {
    let cmd = |p: &Proc| if full { p.cmd.clone() } else { shorten(&p.cmd) };
    let mut out = String::from("== Saengharness main process ==\n");
    if r.mains.is_empty() {
        out.push_str("  (not running)\n");
    }
    for p in &r.mains {
        out.push_str(&format!("  RUNNING  PID={:<7} {}\n", p.pid, p.name));
    }
    let list = |title: &str, tag: &str, ps: &[Proc], out: &mut String| {
        out.push_str(&format!("\n== {title} ==\n"));
        if ps.is_empty() {
            out.push_str("  (none)\n");
        }
        for p in ps {
            out.push_str(&format!(
                "  {tag} PID={:<7} PPID={:<7} {}\n           {}\n",
                p.pid,
                p.ppid,
                p.name,
                cmd(p)
            ));
        }
    };
    list("Running under the bot", "CHILD   ", &r.children, &mut out);
    list(
        "Leftover bot processes (no running bot above them)",
        "LEFTOVER",
        &r.leftovers,
        &mut out,
    );
    out.push('\n');
    if r.leftovers.is_empty() {
        out.push_str("All clear.\n");
    } else {
        out.push_str(&format!(
            "Found {} leftover Saengharness process(es).\n",
            r.leftovers.len()
        ));
    }
    out
}

/// Every process with its command line, through Windows PowerShell (`Get-CimInstance`).
pub fn census(cwd: &Path) -> Result<Vec<Proc>, String> {
    let args: Vec<String> = ["-NoProfile", "-NonInteractive", "-Command", CENSUS]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (code, out, err) = crate::diag_smoke::run_capture(
        &Program::WinBuiltin(Builtin::PowerShell),
        &ProgramInputs::default(),
        &args,
        &[],
        None,
        cwd,
        Duration::from_secs(60),
    );
    if code != Some(0) {
        return Err(format!("process census failed ({code:?}): {}", err.trim()));
    }
    parse_census(&out)
}
