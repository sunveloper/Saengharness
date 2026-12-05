//! Per-command output filters (docs/efficiency.md#filters, design
//! docs/designs/token-efficiency-p1-filters.md D2-D4): the call's `command` picks a filter that
//! drops known noise from git / cargo / pytest / npm / docker output and keeps every failure block.
//!
//! A filter works on the normalized lines and only ever removes lines it recognises as noise (or,
//! for `git log`, rewrites a commit header to one line). A shape it does not recognise leaves the
//! text unchanged. Ideas only from rtk CLI filter shapes; no code copied (docs/third-party-notices.md).

pub mod cargo;
pub mod docker;
pub mod git;
pub mod npm;
pub mod pytest;

/// Programs whose output is VCS text: only their own filter runs and Elide cuts a plain prefix
/// (a subject like `fix: error in parser` is not an error line).
const VCS: [&str; 5] = ["git", "gh", "glab", "hg", "jj"];

/// A parsed command line: the one program it runs, its subcommand and the words after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cmd {
    /// Basename, lowercase, without quotes, `.exe` or `.cmd`; `python -m pytest` reads as `pytest`.
    pub program: String,
    /// First non-flag word after the program (git skips `-C <dir>` / `-c <k=v>`, cargo `+toolchain`).
    pub sub: Option<String>,
    /// Every word after the subcommand (the whole tail when there is none).
    pub args: Vec<String>,
}

enum Piece {
    /// Text and whether any part of it was quoted.
    Word(String, bool),
    Sep,
    Pipe,
}

/// Shell words with `&&`, `||`, `;` and newline as `Sep` and a lone `|` as `Pipe`. `None` for
/// anything a filter must not guess at: a subshell, a command substitution, a background `&`, an
/// unterminated quote.
fn tokenize(command: &str) -> Option<Vec<Piece>> {
    let chars: Vec<char> = command.chars().collect();
    let mut out = Vec::new();
    let (mut cur, mut has, mut quoted) = (String::new(), false, false);
    let flush = |out: &mut Vec<Piece>, cur: &mut String, has: &mut bool, quoted: &mut bool| {
        if *has {
            out.push(Piece::Word(std::mem::take(cur), *quoted));
        }
        (*has, *quoted) = (false, false);
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\'' => {
                let end = chars[i + 1..].iter().position(|&q| q == '\'')?;
                cur.extend(&chars[i + 1..i + 1 + end]);
                (has, quoted) = (true, true);
                i += end + 2;
                continue;
            }
            '"' => {
                (has, quoted) = (true, true);
                i += 1;
                loop {
                    match *chars.get(i)? {
                        '"' => break,
                        '`' => return None,
                        '$' if chars.get(i + 1) == Some(&'(') => return None,
                        '\\' if matches!(chars.get(i + 1), Some('"' | '\\' | '$')) => {
                            cur.push(chars[i + 1]);
                            i += 2;
                        }
                        q => {
                            cur.push(q);
                            i += 1;
                        }
                    }
                }
            }
            '`' | '(' | ')' => return None,
            '$' if next == Some('(') => return None,
            ' ' | '\t' | '\r' => flush(&mut out, &mut cur, &mut has, &mut quoted),
            '\n' | ';' => {
                flush(&mut out, &mut cur, &mut has, &mut quoted);
                out.push(Piece::Sep);
            }
            '|' => {
                flush(&mut out, &mut cur, &mut has, &mut quoted);
                if next == Some('|') {
                    i += 1;
                    out.push(Piece::Sep);
                } else {
                    out.push(Piece::Pipe);
                }
            }
            '&' if next == Some('&') => {
                flush(&mut out, &mut cur, &mut has, &mut quoted);
                i += 1;
                out.push(Piece::Sep);
            }
            // `2>&1`, `>&2`, `&>file`: part of a redirect word. Any other `&` backgrounds.
            '&' if next == Some('>') || cur.ends_with(['>', '<']) => {
                cur.push(c);
                has = true;
            }
            '&' => return None,
            // A backslash before a space escapes it; elsewhere it is a path separator.
            '\\' if next == Some(' ') => {
                cur.push(' ');
                has = true;
                i += 1;
            }
            _ => {
                cur.push(c);
                has = true;
            }
        }
        i += 1;
    }
    flush(&mut out, &mut cur, &mut has, &mut quoted);
    Some(out)
}

/// `NAME=value`
fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `2>&1`, `>file`, `>>`, `<`, `&>`: the operator part, so `redirect_target` can tell whether the
/// next word is its file.
fn redirect_operand(word: &str) -> Option<&str> {
    let rest = word.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&');
    let operand = rest.strip_prefix(['>', '<'])?;
    Some(operand.trim_start_matches(['>', '<']))
}

/// Parsed command, or `None` when no filter may apply: a pipe, more than one command left after
/// the leading `cd` / `pushd` segments, an unparsable line, a `$VAR` program.
pub fn parse(command: &str) -> Option<Cmd> {
    let mut remaining = segments(command)?.into_iter();
    let segment = remaining.next()?;
    if remaining.next().is_some() {
        return None;
    }
    parse_segment(segment)
}

/// Non-empty segments of a pipe-free line, leading `cd` / `pushd` segments removed.
fn segments(command: &str) -> Option<Vec<Vec<(String, bool)>>> {
    let mut segments: Vec<Vec<(String, bool)>> = vec![Vec::new()];
    for piece in tokenize(command)? {
        match piece {
            Piece::Pipe => return None,
            Piece::Sep => segments.push(Vec::new()),
            Piece::Word(w, q) => segments.last_mut()?.push((w, q)),
        }
    }
    segments.retain(|s| !s.is_empty());
    while segments.len() > 1 && matches!(segments[0][0].0.as_str(), "cd" | "pushd") {
        segments.remove(0);
    }
    Some(segments)
}

/// A chain of 2+ git commands, at least one of them `add` / `commit` / `checkout` / `stash`:
/// the lossless EOL fold applies to the chain's combined output.
fn git_chain(command: &str) -> Option<&'static Filter> {
    let segs = segments(command)?;
    if segs.len() < 2 {
        return None;
    }
    let cmds: Vec<Cmd> = segs.into_iter().map(parse_segment).collect::<Option<_>>()?;
    let all_git = cmds.iter().all(|c| c.program == "git");
    (all_git
        && cmds
            .iter()
            .any(|c| select(c).is_some_and(|f| f.name == GIT_EOL.name)))
    .then_some(&GIT_EOL)
}

fn parse_segment(segment: Vec<(String, bool)>) -> Option<Cmd> {
    let mut words: Vec<String> = Vec::new();
    let mut iter = segment.into_iter();
    while let Some((w, q)) = iter.next() {
        if !q && let Some(operand) = redirect_operand(&w) {
            if operand.is_empty() {
                iter.next();
            }
        } else if words.is_empty() && is_assignment(&w) {
            continue;
        } else {
            words.push(w);
        }
    }
    let first = words.first()?;
    let base = first.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let program = [".exe", ".cmd"]
        .iter()
        .find_map(|ext| base.strip_suffix(ext))
        .unwrap_or(&base);
    if program.is_empty() || program.starts_with('$') {
        return None;
    }
    // Matched as one phrase: a bare launcher name as a literal trips `check-runtime`, and this is
    // command text to read, never a spawn.
    let phrase = format!(
        "{program} {}",
        words
            .iter()
            .skip(1)
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(" ")
    );
    let (program, rest) = if matches!(
        phrase.as_str(),
        "python -m pytest" | "python3 -m pytest" | "py -m pytest"
    ) {
        ("pytest".to_owned(), &words[3..])
    } else {
        (program.to_owned(), &words[1..])
    };
    let mut i = 0;
    while let Some(w) = rest.get(i) {
        match w.as_str() {
            "-C" | "-c" if program == "git" => i += 2,
            w if w.starts_with('-') || (program == "cargo" && w.starts_with('+')) => i += 1,
            _ => break,
        }
    }
    let (sub, args) = match rest.get(i) {
        Some(sub) if program != "pytest" => (Some(sub.clone()), rest[i + 1..].to_vec()),
        _ => (None, rest.to_vec()),
    };
    Some(Cmd { program, sub, args })
}

/// The command is a VCS tool call (D3).
pub fn is_vcs(command: &str) -> bool {
    parse(command).is_some_and(|c| VCS.contains(&c.program.as_str()))
}

/// The command is `git diff` or `git show` (its elision marker names a paging form).
pub fn is_diff_or_show(command: &str) -> bool {
    parse(command)
        .is_some_and(|c| c.program == "git" && matches!(c.sub.as_deref(), Some("diff" | "show")))
}

/// Any `;` / `&&` / `|` segment of the command is `git diff` or `git show`: gates only the elision
/// paging hint, never a filter (`is_diff_or_show` keeps the single-command rule).
pub fn has_diff_or_show(command: &str) -> bool {
    let Some(pieces) = tokenize(command) else {
        return false;
    };
    let mut segs: Vec<Vec<(String, bool)>> = vec![Vec::new()];
    for piece in pieces {
        match piece {
            Piece::Pipe | Piece::Sep => segs.push(Vec::new()),
            Piece::Word(w, q) => segs.last_mut().unwrap().push((w, q)),
        }
    }
    segs.into_iter().filter(|s| !s.is_empty()).any(|s| {
        parse_segment(s).is_some_and(|c| {
            c.program == "git" && matches!(c.sub.as_deref(), Some("diff" | "show"))
        })
    })
}

/// Filtered lines plus a note for the marker (empty = none), or `None` when the text is not the
/// shape the filter knows.
type Apply = fn(&[&str]) -> Option<(Vec<String>, String)>;

/// A filter that has no note.
fn plain(lines: Vec<String>) -> Option<(Vec<String>, String)> {
    Some((lines, String::new()))
}

/// One command filter (design D4).
pub struct Filter {
    pub name: &'static str,
    /// Stage label, `filter:<name>`.
    pub label: &'static str,
    /// Lines are dropped for good: the raw text goes to the stash and a marker names it.
    pub lossy: bool,
    /// VCS filters skip the needle guard (a commit subject is not an error line).
    pub vcs: bool,
    run: Apply,
}

static GIT_STATUS: Filter = Filter {
    name: "git_status",
    label: "filter:git_status",
    lossy: false,
    vcs: true,
    run: git::status,
};
static GIT_EOL: Filter = Filter {
    name: "git_eol",
    label: "filter:git_eol",
    lossy: false,
    vcs: true,
    run: git::eol_only,
};
static GIT_DIFF: Filter = Filter {
    name: "git_diff",
    label: "filter:git_diff",
    lossy: false,
    vcs: true,
    run: git::diff,
};
static GIT_LOG: Filter = Filter {
    name: "git_log",
    label: "filter:git_log",
    lossy: true,
    vcs: true,
    run: git::log,
};
static CARGO_BUILD: Filter = Filter {
    name: "cargo_build",
    label: "filter:cargo_build",
    lossy: true,
    vcs: false,
    run: cargo::build,
};
static CARGO_TEST: Filter = Filter {
    name: "cargo_test",
    label: "filter:cargo_test",
    lossy: true,
    vcs: false,
    run: cargo::test,
};
static PYTEST: Filter = Filter {
    name: "pytest",
    label: "filter:pytest",
    lossy: true,
    vcs: false,
    run: pytest::run,
};
static NPM_INSTALL: Filter = Filter {
    name: "npm_install",
    label: "filter:npm_install",
    lossy: true,
    vcs: false,
    run: npm::install,
};
static DOCKER_BUILD: Filter = Filter {
    name: "docker_build",
    label: "filter:docker_build",
    lossy: true,
    vcs: false,
    run: docker::build,
};

fn has_arg(args: &[String], bad: &[&str]) -> bool {
    args.iter().any(|a| {
        bad.iter()
            .any(|b| a == b || (b.ends_with('=') && a.starts_with(b)))
    })
}

/// The filter a parsed command selects (D4 `matches` column).
pub fn select(cmd: &Cmd) -> Option<&'static Filter> {
    let args = &cmd.args;
    // One phrase, see `parse`: `check-runtime` flags a bare launcher name literal.
    // silent-ok: no subcommand is an empty string, not an error
    let phrase = format!("{} {}", cmd.program, cmd.sub.as_deref().unwrap_or_default());
    if matches!(
        phrase.as_str(),
        "npm install" | "npm i" | "npm ci" | "npm add"
    ) {
        return Some(&NPM_INSTALL);
    }
    match (cmd.program.as_str(), cmd.sub.as_deref()) {
        ("git", Some("status"))
            if !has_arg(args, &["-s", "--short", "--porcelain", "--porcelain="])
                && !args
                    .iter()
                    .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('s')) =>
        {
            Some(&GIT_STATUS)
        }
        ("git", Some("add" | "commit" | "checkout" | "stash")) => Some(&GIT_EOL),
        ("git", Some("diff"))
            if !has_arg(
                args,
                &[
                    "--stat",
                    "--stat=",
                    "--name-only",
                    "--name-status",
                    "--numstat",
                    "--shortstat",
                    "--summary",
                    "--check",
                    "--raw",
                    "--compact-summary",
                ],
            ) =>
        {
            Some(&GIT_DIFF)
        }
        ("git", Some("log"))
            if !has_arg(
                args,
                &[
                    "--oneline",
                    "--format=",
                    "--pretty=",
                    "--pretty",
                    "-p",
                    "--patch",
                    "--stat",
                    "--stat=",
                    "--graph",
                    "--name-only",
                    "--name-status",
                    "--numstat",
                    "--shortstat",
                    "--raw",
                ],
            ) =>
        {
            Some(&GIT_LOG)
        }
        ("cargo", Some("build" | "b" | "check" | "c" | "clippy")) => Some(&CARGO_BUILD),
        ("cargo", Some("test" | "t")) => Some(&CARGO_TEST),
        ("pytest" | "py.test", _) => Some(&PYTEST),
        ("pnpm", Some("install" | "i" | "add")) => Some(&NPM_INSTALL),
        ("docker", Some("build")) => Some(&DOCKER_BUILD),
        ("docker", Some("buildx")) if args.first().map(String::as_str) == Some("build") => {
            Some(&DOCKER_BUILD)
        }
        _ => None,
    }
}

const MARKER_START: &str = "[filter ";

/// True when `text` already holds a filter marker line (a second pass must not filter again).
pub fn has_marker(text: &str) -> bool {
    text.lines().any(|l| l.starts_with(MARKER_START))
}

/// What a filter made of a text; the pipeline guards it before keeping it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub label: &'static str,
    pub text: String,
    pub lossy: bool,
    pub vcs: bool,
}

/// The filtered text of `text` for `command`, or `None`: no filter for the command, a shape the
/// filter does not know, nothing to drop, or a lossy filter with no `stash_dir` to point at.
pub fn run(command: &str, text: &str, stash_dir: Option<&str>, hash12: &str) -> Option<Candidate> {
    let f = match parse(command) {
        Some(cmd) => select(&cmd)?,
        None => git_chain(command)?,
    };
    let dir = stash_dir.filter(|_| f.lossy);
    if f.lossy && dir.is_none() {
        return None;
    }
    let trailing = if text.ends_with('\n') { "\n" } else { "" };
    let lines: Vec<&str> = text
        .strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .collect();
    let (mut out, note) = (f.run)(&lines)?;
    if out.iter().map(String::as_str).eq(lines.iter().copied()) {
        return None;
    }
    if let Some(dir) = dir {
        let note = if note.is_empty() {
            note
        } else {
            format!(" ({note})")
        };
        out.push(format!(
            "{MARKER_START}{}: {} lines not shown{note}; full output: {}/{hash12}.log]",
            f.name,
            lines.len().saturating_sub(out.len()),
            dir.trim_end_matches(['/', '\\']),
        ));
    }
    Some(Candidate {
        label: f.label,
        text: out.join("\n") + trailing,
        lossy: f.lossy,
        vcs: f.vcs,
    })
}
