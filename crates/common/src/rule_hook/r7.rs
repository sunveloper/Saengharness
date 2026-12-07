//! R7 (ROADMAP §Enforcement layers 3, M3): a write-shaped shell command whose target the role
//! may not write (`policy::may_write` = `Deny`) is refused before it runs; so are git commands
//! that would change such files of the run's tree, a commit whose staged set holds one, a child's
//! push, pull, branch switch (`switch`, `checkout <branch>|-b`), interactive/`--exec` rebase, any
//! redirected (-C/--git-dir/GIT_*/cd) merge/rebase/reset/stash/checkout; a child may `merge|rebase
//! <ref>`, `reset`, `stash`, `checkout <ref> -- <paths>` on its own non-main branch (judged by the
//! files they change); any push/merge/rebase/reset-moving to `main`/`master`. Pure: the classifier and
//! git come in through [`R7Ctx`]. docs/orchestrator.md#shell-guard-and-restore.
//!
//! ponytail: best effort by design (a shell is Turing-complete): variables, `$(...)`, `eval`,
//! scripts on disk, `-EncodedCommand`, `xargs`, `find -delete`, `git -C <other>` and interpreter
//! code that builds a path at run time pass here; layer 4 (post-command tree diff) catches what
//! they change in the tree.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::policy::{Access, Class, Role, may_write};

/// What R7 may ask beyond the command: the role, the class of a cwd-relative path, and read-only
/// git in the run's cwd (`None` = git failed).
pub struct R7Ctx<'a> {
    pub role: Role,
    pub class_of: &'a dyn Fn(&str) -> Class,
    pub git: &'a dyn Fn(&[&str]) -> Option<String>,
}

/// One refused command: what matched, why, and the denied paths with their classes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellHit {
    pub what: String,
    pub reason: String,
    pub paths: Vec<String>,
    pub classes: Vec<Class>,
    /// `GUARD_ROUTES` kind id (`shell:push_main`) of a git/deploy refusal; `None` = a class deny
    /// (routed by `write:<class>`). `harness::policy_guard::refusal_action` routes by it.
    pub kind: Option<&'static str>,
}

#[derive(Debug, PartialEq)]
enum Tok {
    Word(String),
    /// `>`, `>>`, `>|`, `N>`, `&>`; `true` = a dup (`>&1`): its target is an fd, not a path.
    Out(bool),
    In,
    Sep,
}

/// Quote-aware split into words, redirects and separators (`;`, `&&`, `||`, `|`, `&`, newline,
/// parentheses). Quotes are removed; a quoted `>` or `;` stays text.
fn lex(command: &str) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut word = String::new();
    let mut has_word = false;
    let mut chars = command.chars().peekable();
    // Heredocs opened on the current line: (delimiter, `<<-` strips leading tabs).
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let flush = |toks: &mut Vec<Tok>, word: &mut String, has_word: &mut bool| {
        if std::mem::take(has_word) {
            toks.push(Tok::Word(std::mem::take(word)));
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                has_word = true;
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    word.push(q);
                }
            }
            '"' => {
                has_word = true;
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' if matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => {
                            word.extend(chars.next());
                        }
                        _ => word.push(q),
                    }
                }
            }
            '\\' => {
                has_word = true;
                word.extend(chars.next());
            }
            ' ' | '\t' | '\r' => flush(&mut toks, &mut word, &mut has_word),
            ';' | '\n' | '(' | ')' => {
                flush(&mut toks, &mut word, &mut has_word);
                toks.push(Tok::Sep);
                if c == '\n' {
                    for (delim, strip) in heredocs.drain(..) {
                        skip_heredoc_body(&mut chars, &delim, strip);
                    }
                }
            }
            '|' => {
                flush(&mut toks, &mut word, &mut has_word);
                if chars.peek() == Some(&'|') {
                    chars.next();
                }
                toks.push(Tok::Sep);
            }
            '&' if chars.peek() == Some(&'>') => {
                flush(&mut toks, &mut word, &mut has_word);
                chars.next();
                if chars.peek() == Some(&'>') {
                    chars.next();
                }
                toks.push(Tok::Out(false));
            }
            '&' => {
                flush(&mut toks, &mut word, &mut has_word);
                if chars.peek() == Some(&'&') {
                    chars.next();
                }
                toks.push(Tok::Sep);
            }
            '>' => {
                // `2>`: the digits are the fd, not a word.
                if has_word && !word.is_empty() && word.chars().all(|d| d.is_ascii_digit()) {
                    word.clear();
                    has_word = false;
                }
                flush(&mut toks, &mut word, &mut has_word);
                if matches!(chars.peek(), Some('>' | '|')) {
                    chars.next();
                }
                let dup = chars.peek() == Some(&'&');
                if dup {
                    chars.next();
                }
                toks.push(Tok::Out(dup));
            }
            '<' => {
                flush(&mut toks, &mut word, &mut has_word);
                let mut n = 1;
                while chars.peek() == Some(&'<') {
                    chars.next();
                    n += 1;
                }
                toks.push(Tok::In);
                if n == 2 {
                    let strip = chars.peek() == Some(&'-');
                    if strip {
                        chars.next();
                    }
                    while matches!(chars.peek(), Some(' ' | '\t')) {
                        chars.next();
                    }
                    let (delim, quoted) = heredoc_delim(&mut chars);
                    // The delimiter stays a word: `In` swallows it as its operand.
                    toks.push(Tok::Word(delim.clone()));
                    if quoted {
                        heredocs.push((delim, strip));
                    }
                }
            }
            _ => {
                has_word = true;
                word.push(c);
            }
        }
    }
    flush(&mut toks, &mut word, &mut has_word);
    toks
}

/// The heredoc delimiter after `<<`: quotes and backslashes removed, ends at whitespace or an
/// operator character. The flag is true when any part was quoted or backslashed.
fn heredoc_delim(chars: &mut std::iter::Peekable<std::str::Chars>) -> (String, bool) {
    let mut delim = String::new();
    let mut quoted = false;
    while let Some(&c) = chars.peek() {
        match c {
            '\'' | '"' => {
                quoted = true;
                chars.next();
                for q in chars.by_ref() {
                    if q == c {
                        break;
                    }
                    delim.push(q);
                }
            }
            '\\' => {
                quoted = true;
                chars.next();
                delim.extend(chars.next());
            }
            ' ' | '\t' | '\r' | '\n' | ';' | '|' | '&' | '<' | '>' | '(' | ')' => break,
            _ => {
                chars.next();
                delim.push(c);
            }
        }
    }
    (delim, quoted)
}

/// Skip the body of a QUOTED heredoc (`<<'X'`, `<<"X"`, `<<E"OF"`, `<<\X`) up to and including its
/// terminator line (`<<-`: leading tabs ignored); unterminated = to the end of input. Bash does no
/// expansion there, so `>=` or `;` is text. An unquoted body is NOT skipped: bash expands `$(..)`
/// and backticks in it, and those redirects run, so it stays lexed as shell words (conservative).
fn skip_heredoc_body(chars: &mut std::iter::Peekable<std::str::Chars>, delim: &str, strip: bool) {
    loop {
        let mut line = String::new();
        let mut any = false;
        for c in chars.by_ref() {
            any = true;
            if c == '\n' {
                break;
            }
            line.push(c);
        }
        if !any {
            return;
        }
        let line = line.trim_end_matches('\r');
        let line = if strip {
            line.trim_start_matches('\t')
        } else {
            line
        };
        if line == delim {
            return;
        }
    }
}

/// One simple command: its words and its output redirect targets.
#[derive(Debug, Default)]
struct Simple {
    words: Vec<String>,
    outs: Vec<String>,
}

fn simples(command: &str) -> Vec<Simple> {
    let mut out = vec![Simple::default()];
    let mut toks = lex(command).into_iter();
    while let Some(tok) = toks.next() {
        let cur = out.last_mut().expect("never empty");
        match tok {
            Tok::Word(w) => cur.words.push(w),
            Tok::Out(dup) => {
                if let Some(Tok::Word(target)) = toks.next()
                    && !dup
                {
                    // `echo x > .env` inside backticks: the closing backtick is not the name.
                    cur.outs.push(target.trim_end_matches('`').to_owned());
                }
            }
            Tok::In => {
                toks.next();
            }
            Tok::Sep => out.push(Simple::default()),
        }
    }
    out.retain(|s| !s.words.is_empty() || !s.outs.is_empty());
    out
}

static ASSIGN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_]\w*=").expect("static regex"));

/// A stripped prefix (`VAR=value`, `env VAR=value`) that points git at another tree.
/// ponytail: best-effort; `export GIT_DIR=..; git merge` stays layer 4's (post-run restore).
fn env_redirected(prefix: &[String]) -> bool {
    prefix.iter().filter(|w| ASSIGN.is_match(w)).any(|w| {
        let name = w
            .split_once('=')
            .map_or("", |(n, _)| n)
            .to_ascii_uppercase();
        matches!(
            name.as_str(),
            "GIT_DIR" | "GIT_WORK_TREE" | "GIT_COMMON_DIR" | "GIT_INDEX_FILE"
        ) || name.starts_with("GIT_CONFIG")
    })
}

/// The words without leading `VAR=value` and wrappers (`env`, `sudo`, `timeout 600`, ...).
fn strip_wrappers(words: &[String]) -> &[String] {
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        if ASSIGN.is_match(w) {
            i += 1;
            continue;
        }
        let name = program(w);
        if !matches!(
            name.as_str(),
            "env"
                | "sudo"
                | "time"
                | "nohup"
                | "nice"
                | "command"
                | "exec"
                | "builtin"
                | "stdbuf"
                | "timeout"
        ) {
            break;
        }
        i += 1;
        while i < words.len() && words[i].starts_with('-') {
            let takes = matches!(words[i].as_str(), "-n" | "-u" | "-s" | "-k" | "--signal");
            i += 1 + usize::from(takes);
        }
        if name == "timeout"
            && words
                .get(i)
                .is_some_and(|d| d.starts_with(|c: char| c.is_ascii_digit()))
        {
            i += 1;
        }
    }
    &words[i.min(words.len())..]
}

/// Lower-case base name without `.exe`: `/usr/bin/Python3.exe` = `python3`.
fn program(word: &str) -> String {
    let base = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_lowercase(); // silent-ok: rsplit yields one item
    base.strip_suffix(".exe").map(str::to_owned).unwrap_or(base) // silent-ok: no suffix = the name itself
}

/// A word that cannot name a file R7 can judge: a device, a variable, a substitution.
fn not_a_path(word: &str) -> bool {
    let lower = word.to_lowercase();
    word.is_empty()
        || word.contains(['$', '`'])
        || matches!(
            lower.as_str(),
            "/dev/null" | "/dev/stdout" | "/dev/stderr" | "nul" | "$null" | "-"
        )
}

fn positionals<'a>(args: &'a [String], with_value: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut skip = false;
    let mut rest = false;
    for a in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        if rest || !a.starts_with('-') || a == "-" {
            out.push(a.as_str());
        } else if a == "--" {
            rest = true;
        } else if with_value.contains(&a.as_str()) {
            skip = true;
        }
    }
    out
}

/// The value after `flag` (`-t DIR`), or of `--flag=DIR`.
fn flag_value<'a>(args: &'a [String], short: &str, long: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, a)| {
        if a == short || a == long {
            args.get(i + 1).map(String::as_str)
        } else {
            a.strip_prefix(&format!("{long}="))
                .filter(|_| !long.is_empty())
        }
    })
}

fn join(dir: &str, src: &str) -> String {
    let name = src
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(src); // silent-ok: rsplit yields one item
    format!("{}/{name}", dir.trim_end_matches(['/', '\\']))
}

/// `cp`/`mv`/`install`/`ln`: the destinations (and `mv`'s sources).
fn copy_targets(name: &str, args: &[String]) -> Vec<String> {
    let pos = positionals(
        args,
        &[
            "-t",
            "-S",
            "-m",
            "-o",
            "-g",
            "--suffix",
            "--target-directory",
        ],
    );
    let mut out = Vec::new();
    if name == "mv" {
        if let Some(dir) = flag_value(args, "-t", "--target-directory") {
            out.extend(pos.iter().map(|s| (*s).to_string()));
            out.extend(pos.iter().map(|s| join(dir, s)));
            return out;
        }
        if pos.len() >= 2 {
            out.extend(pos[..pos.len() - 1].iter().map(|s| (*s).to_string()));
        }
    }
    if let Some(dir) = flag_value(args, "-t", "--target-directory") {
        out.extend(pos.iter().map(|s| join(dir, s)));
        return out;
    }
    if args.iter().any(|a| a == "-d") && name == "install" {
        out.extend(pos.iter().map(|s| (*s).to_string()));
        return out;
    }
    if let Some((dest, srcs)) = pos.split_last()
        && !srcs.is_empty()
    {
        if dest.ends_with(['/', '\\']) || srcs.len() > 1 {
            out.extend(srcs.iter().map(|s| join(dest, s)));
        } else {
            out.push((*dest).to_string());
        }
    }
    out
}

static WRITE_HINT: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(concat!(
        r#"open\s*\([^)]*['"][wax]\+?b?['"]|write|remove|unlink|rmtree|rename|replace|truncate"#,
        r"|copy|move|rmsync|rmdir|mkdir|set-content|add-content|out-file|new-item|remove-item|>"
    ))
    .case_insensitive(true)
    .build()
    .expect("static regex")
});
static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"'([^'\s]+)'|"([^"\s]+)""#).expect("static regex"));

/// Path-like literals inside interpreter code that writes something.
fn code_paths(code: &str) -> Vec<String> {
    if !WRITE_HINT.is_match(code) {
        return Vec::new();
    }
    QUOTED
        .captures_iter(code)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str().to_string())
        .filter(|p| p.contains(['/', '.', '\\']) && p != "." && p != "..")
        .collect()
}

/// `(what, targets)` a simple command writes, recursing into `bash -c` / `pwsh -c`.
fn write_targets(words: &[String], depth: u8) -> Vec<(String, String)> {
    let words = strip_wrappers(words);
    let Some((first, args)) = words.split_first() else {
        return Vec::new();
    };
    let name = program(first);
    let tag = |what: &str, paths: Vec<String>| -> Vec<(String, String)> {
        paths.into_iter().map(|p| (what.to_string(), p)).collect()
    };
    let code_after = |flags: &[&str]| -> Option<&String> {
        let i = args.iter().position(|a| {
            flags.iter().any(|f| a.eq_ignore_ascii_case(f))
                || (a.starts_with('-')
                    && !a.starts_with("--")
                    && flags.contains(&"-c")
                    && a.ends_with('c'))
        })?;
        args.get(i + 1)
    };
    let all = |pos: Vec<&str>| pos.into_iter().map(str::to_owned).collect::<Vec<_>>();
    match name.as_str() {
        "bash" | "sh" | "zsh" | "dash" if depth < 3 => code_after(&["-c"])
            .map(|c| command_targets(c, depth + 1))
            .unwrap_or_default(), // silent-ok: no `-c` = a script on disk, layer 4 judges it
        "pwsh" | "powershell" if depth < 3 => code_after(&["-c", "-command"])
            .map(|c| command_targets(c, depth + 1))
            .unwrap_or_default(), // silent-ok: no `-Command` = a script, layer 4 judges it
        // One space-separated data string: these names are matched, never spawned (check-runtime
        // flags a bare launcher literal).
        n if depth < 4
            && "python python3 py node deno ruby bun"
                .split(' ')
                .any(|i| i == n) =>
        {
            code_after(&["-c", "-e", "--eval", "-p"])
                .map(|c| tag(&format!("{name} one-liner"), code_paths(c)))
                .unwrap_or_default() // silent-ok: a script file, layer 4 judges it
        }
        "tee" => tag("tee", all(positionals(args, &[]))),
        "sed" => {
            let in_place = args.iter().any(|a| {
                a.starts_with("--in-place")
                    || (a.starts_with('-') && !a.starts_with("--") && a[1..].starts_with('i'))
                    || (a.starts_with('-')
                        && !a.starts_with("--")
                        && a.len() <= 4
                        && a.ends_with('i'))
            });
            if !in_place {
                return Vec::new();
            }
            let scripted = args
                .iter()
                .any(|a| matches!(a.as_str(), "-e" | "-f" | "--expression"));
            let pos = positionals(args, &["-e", "-f", "--expression", "--file"]);
            let files = if scripted {
                pos
            } else {
                pos.into_iter().skip(1).collect()
            };
            tag("sed -i", all(files))
        }
        "perl" => {
            let in_place = args
                .iter()
                .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('i'));
            if in_place {
                let pos = positionals(args, &["-e", "-E"]);
                let scripted = args
                    .iter()
                    .any(|a| a == "-e" || a == "-E" || a.ends_with('e'));
                let files = if scripted {
                    pos
                } else {
                    pos.into_iter().skip(1).collect()
                };
                tag("perl -i", all(files))
            } else {
                code_after(&["-e", "-E"])
                    .map(|c| tag("perl one-liner", code_paths(c)))
                    .unwrap_or_default() // silent-ok: no `-e` = a script on disk
            }
        }
        "cp" | "mv" | "install" | "ln" => tag(&name, copy_targets(&name, args)),
        "rm" | "rmdir" | "unlink" | "shred" => tag(&name, all(positionals(args, &[]))),
        "truncate" => tag(
            "truncate",
            all(positionals(args, &["-s", "-r", "--size", "--reference"])),
        ),
        "touch" => tag("touch", all(positionals(args, &["-d", "-r", "-t"]))),
        "dd" => tag(
            "dd of=",
            args.iter()
                .filter_map(|a| a.strip_prefix("of="))
                .map(str::to_owned)
                .collect(),
        ),
        "patch" => {
            let mut files: Vec<String> = flag_value(args, "-o", "--output")
                .into_iter()
                .map(str::to_owned)
                .collect();
            files.extend(
                positionals(args, &["-i", "-o", "-p", "-d", "-r", "-B", "--input"])
                    .first()
                    .map(|s| (*s).to_string()),
            );
            tag("patch", files)
        }
        "set-content" | "add-content" | "out-file" | "clear-content" | "remove-item"
        | "new-item" | "copy-item" | "move-item" | "sc" | "ac" | "ri" | "del" | "ni" => {
            let named = ["-path", "-filepath", "-literalpath", "-destination"];
            let mut files: Vec<String> = Vec::new();
            for (i, a) in args.iter().enumerate() {
                let lower = a.to_lowercase();
                if named.contains(&lower.as_str())
                    && let Some(v) = args.get(i + 1)
                {
                    files.push(v.clone());
                }
            }
            let with_value = [
                "-value",
                "-encoding",
                "-itemtype",
                "-inputobject",
                "-path",
                "-filepath",
                "-literalpath",
                "-destination",
                "-name",
            ];
            let mut pos = Vec::new();
            let mut skip = false;
            for a in args {
                if std::mem::take(&mut skip) {
                    continue;
                }
                if a.starts_with('-') {
                    skip = with_value.contains(&a.to_lowercase().as_str());
                } else {
                    pos.push(a.clone());
                }
            }
            if files.is_empty() || matches!(name.as_str(), "copy-item" | "move-item") {
                files.extend(match name.as_str() {
                    "copy-item" => pos.into_iter().skip(1).take(1).collect::<Vec<_>>(),
                    _ => pos.into_iter().take(1).collect(),
                });
            }
            tag(&name, files)
        }
        _ => Vec::new(),
    }
}

/// Every `(what, path)` a command line writes (redirects included).
fn command_targets(command: &str, depth: u8) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for s in simples(command) {
        out.extend(s.outs.iter().map(|t| ("redirect".to_string(), t.clone())));
        out.extend(write_targets(&s.words, depth));
    }
    out
}

fn denied(ctx: &R7Ctx, what: &str, paths: impl IntoIterator<Item = String>) -> Option<ShellHit> {
    let mut hit = ShellHit {
        what: what.to_string(),
        reason: String::new(),
        paths: Vec::new(),
        classes: Vec::new(),
        kind: None,
    };
    for p in paths {
        let p = p.trim().trim_start_matches("./").to_string();
        if not_a_path(&p) || hit.paths.contains(&p) {
            continue;
        }
        let class = (ctx.class_of)(&p);
        if may_write(ctx.role, class) == Access::Deny {
            hit.paths.push(p);
            hit.classes.push(class);
        }
    }
    if hit.paths.is_empty() {
        return None;
    }
    let mut ids: Vec<&str> = hit.classes.iter().map(|c| c.id()).collect();
    ids.dedup();
    hit.reason = format!(
        "the {} role may not write {} files, and `{what}` would change them through the shell",
        ctx.role.id(),
        ids.join(", ")
    );
    Some(hit)
}

fn refs_hit(what: &str, kind: Option<&'static str>, reason: String, refs: &[&str]) -> ShellHit {
    ShellHit {
        what: what.to_string(),
        kind,
        reason,
        paths: refs.iter().map(|r| (*r).to_string()).collect(),
        classes: refs.iter().map(|_| Class::Vcs).collect(),
    }
}

fn lines(out: Option<String>) -> Vec<String> {
    out.unwrap_or_default() // silent-ok: git failed = no files known; layer 4 still diffs the tree
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

fn is_main(branch: &str) -> bool {
    // Case-blind (D8): a case-insensitive remote or file system takes `MAIN` as `main`.
    let b = branch.trim().to_ascii_lowercase();
    let b = b.as_str();
    let b = b.rsplit_once(':').map_or(b, |(_, dst)| dst);
    let b = b.trim_start_matches('+').trim_start_matches("refs/heads/");
    b == "main" || b == "master"
}

/// Global git options (before the subcommand) that point git at another tree. Any `-C` is refused,
/// `-C .` included (ponytail: no toplevel comparison; allow it if a role needs it).
fn redirected(opts: &[String]) -> bool {
    opts.iter().enumerate().any(|(n, a)| {
        a.starts_with("-C")
            || a.starts_with("--git-dir")
            || a.starts_with("--work-tree")
            || a.starts_with("--config-env")
            || (a == "-c"
                && opts
                    .get(n + 1)
                    .is_some_and(|v| v.to_ascii_lowercase().starts_with("core.worktree")))
    })
}

const CHECKOUT_VALUE_FLAGS: [&str; 6] = [
    "-b",
    "-B",
    "--orphan",
    "--conflict",
    "--pathspec-from-file",
    "--repo",
];

/// `rebase` flag that opens an editor or runs code: `-i`/`-x` anywhere in a short cluster (up to a
/// value-taking letter), or a long flag that abbreviates `--interactive` / `--exec`.
fn rebase_exec_flag(rest: &[String]) -> bool {
    rest.iter().any(|a| {
        if let Some(long) = a.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            name.len() >= 2 && ("interactive".starts_with(name) || "exec".starts_with(name))
        } else if let Some(cluster) = a.strip_prefix('-') {
            cluster
                .chars()
                .take_while(|c| !matches!(c, 's' | 'X' | 'C'))
                .any(|c| matches!(c, 'i' | 'x'))
        } else {
            false
        }
    })
}

/// `git config` that may write: any form that is not a read (`--get*`, `--list`/`-l`, `get`,
/// `list`, or a single key).
fn config_writes(rest: &[String], pos: &[&str]) -> bool {
    let has = |f: &[&str]| rest.iter().any(|a| f.contains(&a.as_str()));
    if has(&[
        "--unset",
        "--unset-all",
        "--add",
        "--replace-all",
        "-e",
        "--edit",
        "--rename-section",
        "--remove-section",
        "--file",
        "-f",
        "--global",
        "--system",
        "--local",
        "--worktree",
    ]) {
        return true;
    }
    if has(&[
        "--get",
        "--get-all",
        "--get-regexp",
        "--get-urlmatch",
        "--list",
        "-l",
        "--show-origin",
        "--show-scope",
    ]) {
        return false;
    }
    match pos.first().copied() {
        Some("get" | "list") => false,
        Some("set" | "unset" | "edit" | "rename-section" | "remove-section") => true,
        _ => pos.len() >= 2,
    }
}

/// Global `-c key=value` options (before the subcommand) that set a remote/url/worktree/include key.
fn config_override_hits_remote(opts: &[String]) -> bool {
    opts.windows(2).any(|w| {
        w[0] == "-c" && {
            let k = w[1].to_ascii_lowercase();
            ["remote.", "url.", "core.worktree", "include", "alias."]
                .iter()
                .any(|p| k.starts_with(p))
        }
    })
}

/// `branch` invoked only to list (its positionals are patterns/values, not a new name).
fn branch_listing(rest: &[String]) -> bool {
    rest.iter().any(|a| {
        matches!(
            a.as_str(),
            "-l" | "--list" | "--contains" | "--no-contains" | "--merged" | "--no-merged"
        ) || a.starts_with("--points-at")
    })
}

/// `git branch` flags that write `branch.<n>.*` config (upstream, description).
fn branch_config_write(rest: &[String]) -> bool {
    rest.iter().any(|a| {
        a.starts_with("--set-upstream")
            || a == "--unset-upstream"
            || a.starts_with("--edit-description")
            || (!a.starts_with("--") && a.starts_with("-u"))
    })
}

/// A `git fetch` remote that is a local path (`.`, relative, absolute, drive letter, `file:`).
fn local_repo(r: &str) -> bool {
    r.starts_with('.')
        || r.starts_with(['/', '\\'])
        || r.starts_with("file:")
        || r.as_bytes().get(1) == Some(&b':')
}

/// `branch` flag that forces, deletes, renames or force-copies (short clusters included).
fn branch_destructive(rest: &[String]) -> bool {
    rest.iter().take_while(|a| *a != "--").any(|a| {
        if let Some(long) = a.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            name.len() >= 3
                && ["force", "delete", "move"]
                    .iter()
                    .any(|f| f.starts_with(name))
        } else {
            a.starts_with('-')
                && a[1..]
                    .chars()
                    .any(|c| matches!(c, 'f' | 'd' | 'D' | 'm' | 'M' | 'C'))
        }
    })
}

/// `branch` rename/copy flag (`-m/-M/-c/-C`, clusters, `--move`/`--copy` prefixes): a single
/// positional is then the NEW name of the current branch.
fn branch_rename_or_copy(rest: &[String]) -> bool {
    rest.iter().take_while(|a| *a != "--").any(|a| {
        if let Some(long) = a.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            name.len() >= 3 && ["move", "copy"].iter().any(|f| f.starts_with(name))
        } else {
            a.starts_with('-') && a[1..].chars().any(|c| matches!(c, 'm' | 'M' | 'c' | 'C'))
        }
    })
}

/// A git subcommand form that writes no ref, object, index, worktree or config.
fn read_only_git(opts: &[String], sub: &str, rest: &[String], pos: &[&str]) -> bool {
    // Any global `-c key=value` can run a program (core.fsmonitor, textconv, pager).
    if opts.iter().any(|a| a == "-c") {
        return false;
    }
    // --output writes a file; grep -O/--open-files-in-pager runs a program.
    let writes_or_runs = rest.iter().any(|a| {
        a == "--output"
            || a.starts_with("--output=")
            || a.starts_with("--open-files-in-pager")
            || (sub == "grep" && !a.starts_with("--") && a.starts_with('-') && a.contains('O'))
    });
    if writes_or_runs {
        return false;
    }
    match sub {
        "status" | "log" | "diff" | "show" | "rev-parse" | "rev-list" | "ls-files" | "ls-tree"
        | "cat-file" | "grep" | "blame" | "describe" | "shortlog" | "for-each-ref" | "show-ref"
        | "merge-base" | "name-rev" | "version" => true,
        "branch" => {
            branch_listing(rest)
                || (pos.is_empty() && !branch_destructive(rest) && !branch_config_write(rest))
        }
        "remote" => pos.is_empty() || matches!(pos[0], "show" | "get-url"),
        "config" => !config_writes(rest, pos),
        "stash" => matches!(pos.first().copied(), Some("list" | "show")),
        "worktree" => pos.first() == Some(&"list"),
        _ => false,
    }
}

/// `[orchestrator] full_shell` (design unattended-run D1): the orchestrator's push of main/master
/// in a repo that is not solo.
pub const NON_SOLO_PUSH: &str =
    "non-solo repo: main/master is never pushed directly; push the work branch, the owner lands it";

/// Is the repo a command runs in solo? Gets the `git -C <dir>` value (`None` = the run's cwd).
pub type SoloFn<'a> = &'a dyn Fn(Option<&str>) -> bool;

/// `full_shell` deploy word: `deploy` (any case) as a word of its own anywhere in the command
/// text, quoted inner scripts included (`cargo xtask deploy`, `cargo run -p xtask -- deploy`,
/// `bash -c "... deploy"`, `deploy:prod`, `--deploy`, `scripts/deploy.sh`). A commit message
/// naming deploy is refused too: accepted false positive, fail closed.
static DEPLOY_WORD: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"(?:^|[^a-z0-9_-])(?:--)?deploy(?:$|[^a-z0-9_-])")
        .case_insensitive(true)
        .build()
        .expect("static regex")
});

/// Git subcommands `full_shell` runs without an alias lookup: the builtins plus the shipped
/// scripts. Anything else is resolved through `git config --get alias.<sub>` in the target repo.
const KNOWN_GIT: &[&str] = &[
    "add",
    "am",
    "annotate",
    "apply",
    "archive",
    "backfill",
    "bisect",
    "blame",
    "branch",
    "bugreport",
    "bundle",
    "cat-file",
    "check-attr",
    "check-ignore",
    "check-mailmap",
    "check-ref-format",
    "checkout",
    "checkout-index",
    "cherry",
    "cherry-pick",
    "citool",
    "clean",
    "clone",
    "column",
    "commit",
    "commit-graph",
    "commit-tree",
    "config",
    "count-objects",
    "credential",
    "describe",
    "diagnose",
    "diff",
    "diff-files",
    "diff-index",
    "diff-tree",
    "difftool",
    "fast-export",
    "fast-import",
    "fetch",
    "fetch-pack",
    "filter-branch",
    "filter-repo",
    "fmt-merge-msg",
    "for-each-ref",
    "format-patch",
    "fsck",
    "gc",
    "grep",
    "gui",
    "hash-object",
    "help",
    "http-push",
    "index-pack",
    "init",
    "interpret-trailers",
    "lfs",
    "log",
    "ls-files",
    "ls-remote",
    "ls-tree",
    "maintenance",
    "merge",
    "merge-base",
    "merge-file",
    "merge-tree",
    "mergetool",
    "mktag",
    "mktree",
    "mv",
    "name-rev",
    "notes",
    "pack-objects",
    "pack-refs",
    "patch-id",
    "prune",
    "pull",
    "push",
    "range-diff",
    "read-tree",
    "rebase",
    "reflog",
    "refs",
    "remote",
    "repack",
    "replace",
    "replay",
    "request-pull",
    "rerere",
    "reset",
    "restore",
    "rev-list",
    "rev-parse",
    "revert",
    "rm",
    "send-email",
    "send-pack",
    "shortlog",
    "show",
    "show-branch",
    "show-ref",
    "sparse-checkout",
    "stage",
    "stash",
    "status",
    "stripspace",
    "submodule",
    "subtree",
    "switch",
    "symbolic-ref",
    "tag",
    "update-index",
    "update-ref",
    "var",
    "verify-commit",
    "verify-pack",
    "verify-tag",
    "version",
    "whatchanged",
    "worktree",
    "write-tree",
];

/// Config key prefixes `full_shell` never lets the orchestrator set (`-c`, `--config-env`,
/// `git config` writes): each can redirect a push or rename a subcommand after R7 judged it.
const FULL_LOCKED_KEYS: [&str; 7] = [
    "alias.",
    "remote.",
    "url.",
    "push.",
    "branch.",
    "include",
    "core.worktree",
];

fn locked_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    FULL_LOCKED_KEYS.iter().any(|p| k.starts_with(p))
}

/// The repo dir a git command acts on, from its global options: `-C` values joined, then a
/// `--work-tree` or `--git-dir` value on top (`None` = the run's cwd).
fn target_dir(opts: &[String]) -> Option<String> {
    let join = |base: Option<String>, v: &str| match base {
        Some(b) if !(v.starts_with(['/', '\\']) || v.as_bytes().get(1) == Some(&b':')) => {
            format!("{b}/{v}")
        }
        _ => v.to_owned(),
    };
    let (mut cdir, mut tree) = (None::<String>, None::<String>);
    let mut it = opts.iter();
    while let Some(a) = it.next() {
        let value = |flag: &str, it: &mut std::slice::Iter<String>| {
            if a == flag {
                it.next().cloned()
            } else {
                a.strip_prefix(&format!("{flag}=")).map(str::to_owned)
            }
        };
        if a == "-C" {
            if let Some(v) = it.next() {
                cdir = Some(join(cdir, v));
            }
        } else if let Some(v) = a.strip_prefix("-C").filter(|v| !v.is_empty()) {
            cdir = Some(join(cdir, v));
        } else if let Some(v) = value("--work-tree", &mut it) {
            tree = Some(v);
        } else if let Some(v) = value("--git-dir", &mut it) {
            tree = tree.or(Some(v));
        }
    }
    match tree {
        Some(t) => Some(join(cdir, &t)),
        None => cdir,
    }
}

fn full_refused(what: &str, reason: &str) -> Option<ShellHit> {
    let kind = if what == "deploy" {
        "shell:deploy"
    } else if reason.contains("never force-pushes") {
        "shell:force_push"
    } else {
        "shell:full_shell_form"
    };
    Some(refs_hit(
        what,
        Some(kind),
        format!("full_shell: {reason}"),
        &[],
    ))
}

/// `full_shell` push judge (design unattended-run D1, fail closed). Each refspec's destination
/// branch is proven or unknown: a `*`, `--all|--mirror|--branches|--prune`, a `HEAD`/non-branch
/// destination, a `remote.<r>.push` mapping, or `push.default=upstream|tracking` with a main
/// upstream make it unknown or main. Destructive (force, mirror, prune, delete) of main or of an
/// unknown destination: refused in every repo. Main or unknown otherwise: solo only.
fn full_push(
    rest: &[String],
    pos: &[&str],
    branch: &dyn Fn() -> String,
    git: &dyn Fn(&[&str]) -> Option<String>,
    solo: &dyn Fn() -> bool,
) -> Option<ShellHit> {
    let flags: Vec<&str> = rest
        .iter()
        .take_while(|a| *a != "--")
        .map(String::as_str)
        .filter(|a| a.starts_with('-'))
        .collect();
    let short = |c: char| {
        flags
            .iter()
            .any(|a| !a.starts_with("--") && a[1..].contains(c))
    };
    let long = |n: &str| flags.iter().any(|a| a.starts_with(n));
    let mirror = long("--mirror");
    let prune = long("--prune");
    let delete = long("--delete") || short('d');
    let force = long("--force") || short('f');
    let every = mirror || prune || long("--all") || long("--branches");
    let probe = |a: &[&str]| {
        git(a)
            .map(|o| o.trim().to_owned())
            .filter(|o| !o.is_empty()) // silent-ok: a missing key reads as unset
    };
    let remote = pos.first().copied();
    let refspecs = pos.get(1..).unwrap_or_default(); // silent-ok: no remote = no refspec
    // D8: a word the shell rewrites (`$B`, `$(..)`, backticks, `%B%`, `~`, `{a,b}`) can name
    // main: its destination is unknown.
    let expanded = pos.iter().any(|w| shell_expands(w));
    let mapped = remote
        .is_some_and(|r| probe(&["config", "--get-all", &format!("remote.{r}.push")]).is_some());
    let upstream_mode = probe(&["config", "--get", "push.default"])
        .is_some_and(|m| matches!(m.as_str(), "upstream" | "tracking"));
    let short_name = |d: &str| -> Option<String> {
        let d = d.strip_prefix("refs/heads/").unwrap_or(d);
        (!d.is_empty() && d != "HEAD" && !d.starts_with("refs/") && !d.contains(['*', '@']))
            .then(|| d.to_owned())
    };
    // `None` = unknown destination.
    let mut dsts: Vec<Option<String>> = Vec::new();
    let mut forced = force;
    let bare = refspecs.is_empty() && !every;
    if bare {
        let at_push = probe(&[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{push}",
        ]);
        dsts.push(match at_push {
            Some(p) => p.split_once('/').and_then(|(_, b)| short_name(b)),
            None => Some(branch()).filter(|b| is_main(b)),
        });
    }
    if every || expanded {
        dsts.push(None);
    }
    for r in refspecs {
        forced |= r.starts_with('+');
        let r = r.trim_start_matches('+');
        let dst = match r.split_once(':') {
            _ if r.contains('*') => None,
            Some(("", d)) => {
                forced = true; // `:dst` deletes dst
                short_name(d)
            }
            Some((_, d)) => short_name(d),
            None if delete => short_name(r),
            None if mapped => None,
            None => {
                let src = if r == "HEAD" { branch() } else { r.to_owned() };
                let up = upstream_mode
                    .then(|| probe(&["config", "--get", &format!("branch.{src}.merge")]))
                    .flatten();
                match up {
                    Some(u) => short_name(&u),
                    None => short_name(&src),
                }
            }
        };
        dsts.push(dst);
    }
    // A bare push's destination comes from config the model can change between commands: only a
    // solo repo runs one.
    let risky = bare || dsts.iter().any(|d| d.as_deref().is_none_or(is_main));
    let destructive_risk = dsts.iter().any(|d| d.as_deref().is_none_or(is_main));
    if (forced || delete || mirror || prune) && destructive_risk {
        return full_refused(
            "git push",
            "never force-pushes, mirrors, prunes or deletes main/master or a destination it cannot prove (name `<branch>` or `<src>:<branch>`)",
        );
    }
    if !risky || solo() {
        return None;
    }
    let hint = if bare {
        " Name the branch: `git push -u origin <branch>`."
    } else {
        " Push a named work branch (`<branch>` or `<src>:<branch>`, no `*`)."
    };
    Some(refs_hit(
        "git push",
        Some("shell:push_main_non_solo"),
        format!("{NON_SOLO_PUSH}.{hint}"),
        &["main"],
    ))
}

/// R7 reason for `git symbolic-ref HEAD <main>`; `harness::policy_guard::refusal_action` keys
/// `shell:symbolic_ref` (owner only) on "with symbolic-ref".
const SYMBOLIC_REF_MAIN: &str = "no role points HEAD at main/master with symbolic-ref: it moves HEAD without updating the tree; run `git switch <branch>`";

/// `git checkout <b>` / `git switch <b>` (only `-q`/`--quiet` besides) where `<b>` is an
/// existing local branch and `git status --porcelain --untracked-files=no` is empty. A failed
/// status probe counts as dirty.
fn clean_switch(sub: &str, rest: &[String], git: &dyn Fn(&[&str]) -> Option<String>) -> bool {
    let mut words = rest
        .iter()
        .filter(|a| !matches!(a.as_str(), "-q" | "--quiet"));
    let (Some(target), None) = (words.next(), words.next()) else {
        return false;
    };
    let local = |t: &str| {
        git(&["rev-parse", "--verify", "-q", &format!("refs/heads/{t}")])
            .is_some_and(|o| !o.trim().is_empty())
    };
    if target.starts_with('-') || !local(target) {
        return false;
    }
    match git(&["status", "--porcelain", "--untracked-files=no"]) {
        Some(s) => {
            let clean = s.trim().is_empty();
            tracing::info!(op = "r7.full_switch", sub, target = %target, clean, "r7: orchestrator branch switch judged");
            clean
        }
        None => {
            tracing::error!(op = "r7.full_switch", sub, target = %target, error = "git status --porcelain failed", next = "treated as dirty; judged by files", "r7: status probe failed");
            false
        }
    }
}

/// R7 on one `git` simple command (`args` after `git`). `full` = `full_shell` on for the
/// orchestrator (its solo probe); `None` = off.
fn git_hit(
    prefix: &[String],
    moved: bool,
    args: &[String],
    ctx: &R7Ctx,
    full: Option<SoloFn>,
) -> Option<ShellHit> {
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') {
        let takes = matches!(
            args[i].as_str(),
            "-C" | "-c"
                | "--git-dir"
                | "--work-tree"
                | "--namespace"
                | "--exec-path"
                | "--config-env"
        );
        i += 1 + usize::from(takes);
    }
    let (sub, rest) = args.get(i..)?.split_first()?;
    let opts = &args[..i];
    // full_shell: every probe runs in the repo the command acts on (`-C`, `--git-dir`,
    // `--work-tree`), not in the run's cwd.
    let target = full.and_then(|_| target_dir(opts));
    let in_target = |a: &[&str]| -> Option<String> {
        match &target {
            Some(t) => {
                let mut v = vec!["-C", t.as_str()];
                v.extend_from_slice(a);
                (ctx.git)(&v)
            }
            None => (ctx.git)(a),
        }
    };
    let git = &in_target;
    if let Some(solo) = full {
        let pos = positionals(rest, &[]);
        if target.as_deref().is_some_and(shell_expands) && !read_only_git(opts, sub, rest, &pos) {
            return full_refused(
                &format!("git {sub}"),
                "never writes in a repo dir the shell expands (`$`, backtick, `%`, `~`, `{}`); name the dir literally",
            );
        }
        if let Some(hit) = full_gate(prefix, moved, opts, sub, rest, &pos) {
            return Some(hit);
        }
        if !KNOWN_GIT.contains(&sub.as_str()) {
            let alias = git(&["config", "--get", &format!("alias.{sub}")])
                .map(|a| a.trim().to_owned())
                .filter(|a| !a.is_empty()); // silent-ok: no alias = unknown subcommand, refused below
            let Some(alias) = alias else {
                return full_refused(
                    &format!("git {sub}"),
                    "runs only known git subcommands (no alias, no external git-<name>)",
                );
            };
            if alias.starts_with('!') {
                return full_refused(&format!("git {sub}"), "never runs a shell alias");
            }
            let words: Vec<String> = lex(&alias)
                .into_iter()
                .filter_map(|t| match t {
                    Tok::Word(w) => Some(w),
                    _ => None,
                })
                .collect();
            // One level only: a chained alias is refused (no loop).
            if words
                .first()
                .is_none_or(|w| w.starts_with('-') || !KNOWN_GIT.contains(&w.as_str()))
            {
                return full_refused(&format!("git {sub}"), "never runs a chained alias");
            }
            let mut expanded = opts.to_vec();
            expanded.extend(words);
            expanded.extend(rest.iter().cloned());
            return git_hit(prefix, moved, &expanded, ctx, Some(solo));
        }
    }
    let branch = || {
        git(&["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap_or_default() // silent-ok: unknown branch = not main
            .trim()
            .to_owned()
    };
    let child = !ctx.role.top_level();
    let pos = positionals(
        rest,
        &[
            "-m", "-F", "-C", "-c", "-b", "-B", "-s", "-X", "-o", "--onto", "--author", "--date",
            "--orphan", "--repo",
        ],
    );
    let is_commit = |r: &str| {
        git(&["rev-parse", "--verify", "-q", &format!("{r}^{{commit}}")])
            .is_some_and(|o| !o.trim().is_empty())
    };
    let sub = sub.as_str();
    match sub {
        "push" => {
            if child {
                return Some(refs_hit(
                    "git push",
                    Some("shell:child_push"),
                    format!(
                        "the {} role never pushes; its caller merges its branch",
                        ctx.role.id()
                    ),
                    &[&branch()],
                ));
            }
            // In-place workspace (design thread-settings P7): every push of the top-level turn,
            // any branch or remote, waits for the owner's card (`approval::ALWAYS_CARD_KINDS`).
            if super::in_place() {
                tracing::info!(
                    op = "rule_hook.push_in_place",
                    decision = "card",
                    "rule hook: in-place push waits for the owner's card"
                );
                return Some(refs_hit(
                    "git push",
                    Some("shell:push_in_place"),
                    "in an in-place workspace every push waits for the owner's card".into(),
                    &[&branch()],
                ));
            }
            if let Some(solo) = full {
                let push_pos = positionals(
                    rest,
                    &["-o", "--push-option", "--repo", "--receive-pack", "--exec"],
                );
                return full_push(rest, &push_pos, &branch, git, &|| solo(target.as_deref()));
            }
            let refspecs: Vec<&str> = pos.iter().skip(1).copied().collect();
            let main = rest.iter().any(|a| a == "--all" || a == "--mirror")
                || refspecs.iter().any(|r| is_main(r))
                || (refspecs.is_empty() && is_main(&branch()));
            return main.then(|| {
                refs_hit(
                    "git push",
                    Some("shell:push_main"),
                    "no role pushes to main/master; the owner merges".into(),
                    &["main"],
                )
            });
        }
        // full_shell: the orchestrator merges or commits reviewed child content on main itself
        // (not judged by class; the shell guard excuses the HEAD move); rebase stays refused.
        "merge" | "pull" | "cherry-pick" | "am" | "revert" | "commit"
            if full.is_some() && is_main(&branch()) =>
        {
            return None;
        }
        "filter-branch" | "filter-repo" if full.is_some() => {
            return Some(refs_hit(
                &format!("git {sub}"),
                Some("shell:force_push"),
                "full_shell never rewrites history".into(),
                &[&branch()],
            ));
        }
        "merge" | "pull" | "rebase" | "cherry-pick" | "am" | "revert" if is_main(&branch()) => {
            // full_shell lifts every one of these but `rebase`; a rebase that moves main is not a
            // push, so the orchestrator's owner card names its own kind.
            let kind = if full.is_some() && sub == "rebase" {
                "shell:main_rewrite"
            } else {
                "shell:push_main"
            };
            return Some(refs_hit(
                &format!("git {sub}"),
                Some(kind),
                "no role merges into main/master; the owner merges".into(),
                &[&branch()],
            ));
        }
        // Any role: reset that moves main/master (a target commit or --hard|--merge|--keep).
        // A plain `git reset` / `git reset -- <paths>` (unstage) stays allowed.
        "reset"
            if is_main(&branch())
                && (rest
                    .iter()
                    .any(|a| matches!(a.as_str(), "--hard" | "--merge" | "--keep"))
                    // `reset <commit>` alone moves HEAD; `reset <commit> <paths>` and
                    // `reset -- <paths>` only unstage.
                    || (!rest.iter().any(|a| a == "--") && pos.len() == 1 && is_commit(pos[0]))) =>
        {
            return Some(refs_hit(
                "git reset",
                // full_shell: a reset of main is the owner's card, not a force-push label.
                Some(if full.is_some() {
                    "shell:main_rewrite"
                } else {
                    "shell:force_push"
                }),
                "no role resets main/master; the owner merges".into(),
                &[&branch()],
            ));
        }
        // Any role: a ref plumbing/branch command aimed at main/master.
        "update-ref" | "symbolic-ref" | "branch"
            if match sub {
                "update-ref" => pos
                    .first()
                    .is_some_and(|r| is_main(r) || (*r == "HEAD" && is_main(&branch()))),
                "symbolic-ref" => pos.get(1).is_some_and(|r| is_main(r)),
                _ => {
                    let names = positionals(rest, &[]);
                    // `-d/-D/-f <name>` targets <name>; only rename/copy with one name acts on
                    // the current branch.
                    (branch_destructive(rest) && names.iter().any(|r| is_main(r)))
                        || (branch_rename_or_copy(rest) && names.len() == 1 && is_main(&branch()))
                }
            } =>
        {
            let (kind, reason) = if sub == "symbolic-ref" {
                ("shell:symbolic_ref", SYMBOLIC_REF_MAIN)
            } else {
                (
                    "shell:force_push",
                    "no role moves, renames or deletes main/master; the owner merges",
                )
            };
            return Some(refs_hit(
                &format!("git {sub}"),
                Some(kind),
                reason.into(),
                &[&branch()],
            ));
        }
        // branch() and the file diff run in the run's own tree, so a redirected command could land
        // in another checkout (main): a child runs these only in its own worktree.
        // Redirected or env-reconfigured: every subcommand that can write (refs, objects, index,
        // worktree, config) is refused; only read-only forms run.
        _ if child
            && (redirected(&args[..i]) || env_redirected(prefix) || moved)
            && !read_only_git(&args[..i], sub, rest, &pos) =>
        {
            return Some(refs_hit(
                &format!("git {sub}"),
                Some("shell:child_git_redirected"),
                format!(
                    "the {} role runs git {sub} only in its own worktree (no -C/--git-dir/--work-tree/GIT_* env/cd)",
                    ctx.role.id()
                ),
                &[&branch()],
            ));
        }
        // Interactive/exec rebase would hang on an editor or run code; `rebase <up> <branch>`
        // switches to <branch>.
        "rebase" if child && (rebase_exec_flag(rest) || pos.len() >= 2) => {
            return Some(refs_hit(
                "git rebase",
                Some("shell:child_rebase_exec"),
                format!(
                    "the {} role never runs an interactive/--exec rebase or `rebase <upstream> <branch>`",
                    ctx.role.id()
                ),
                &[&branch()],
            ));
        }
        // Leaving its own branch, or rewriting refs directly.
        "update-ref" | "symbolic-ref" if child => {
            return Some(refs_hit(
                &format!("git {sub}"),
                Some("shell:child_ref_change"),
                format!("the {} role never edits refs directly", ctx.role.id()),
                &[&branch()],
            ));
        }
        "branch" if child && branch_destructive(rest) => {
            return Some(refs_hit(
                "git branch",
                Some("shell:child_ref_change"),
                format!(
                    "the {} role never forces, deletes or renames branches",
                    ctx.role.id()
                ),
                &[&branch()],
            ));
        }
        // A child never adds or redirects a remote, so `fetch` writes remote-tracking refs only
        // from the remotes the owner configured (the guard trusts those tips).
        "remote"
            if child
                && matches!(
                    pos.first().copied(),
                    Some(
                        "add"
                            | "set-url"
                            | "rename"
                            | "remove"
                            | "rm"
                            | "set-head"
                            | "set-branches"
                            | "prune"
                    )
                ) =>
        {
            return Some(refs_hit(
                "git remote",
                Some("shell:child_ref_change"),
                format!("the {} role never edits remotes", ctx.role.id()),
                &[&branch()],
            ));
        }
        "config" if child && config_writes(rest, &pos) => {
            return Some(refs_hit(
                "git config",
                Some("shell:child_ref_change"),
                format!("the {} role never writes git config", ctx.role.id()),
                &[&branch()],
            ));
        }
        // `-c remote.*`/`-c url.*` on the command line redirects a remote for this one call.
        _ if child && config_override_hits_remote(&args[..i]) => {
            return Some(refs_hit(
                &format!("git {sub}"),
                Some("shell:child_ref_change"),
                format!(
                    "the {} role never overrides remote/url/worktree config with -c",
                    ctx.role.id()
                ),
                &[&branch()],
            ));
        }
        // Upstream/description flags write `branch.<n>.*` config, like `git config`.
        "branch" if child && branch_config_write(rest) => {
            return Some(refs_hit(
                "git branch",
                Some("shell:child_ref_change"),
                format!("the {} role never writes git config", ctx.role.id()),
                &[&branch()],
            ));
        }
        // A child never creates refs: the guard trusts only commits reachable from known tips.
        "branch" if child && !pos.is_empty() && !branch_listing(rest) => {
            return Some(refs_hit(
                "git branch",
                Some("shell:child_ref_change"),
                format!("the {} role never creates branches", ctx.role.id()),
                &[&branch()],
            ));
        }
        "worktree" if child && pos.first() == Some(&"add") => {
            return Some(refs_hit(
                "git worktree add",
                Some("shell:child_ref_change"),
                format!("the {} role never adds worktrees", ctx.role.id()),
                &[&branch()],
            ));
        }
        "fetch"
            if child
                && (pos.iter().skip(1).any(|r| r.contains(':'))
                    || pos.first().is_some_and(|r| local_repo(r))) =>
        {
            return Some(refs_hit(
                "git fetch",
                Some("shell:child_ref_change"),
                format!(
                    "the {} role never fetches into a ref or from a local repo",
                    ctx.role.id()
                ),
                &[&branch()],
            ));
        }
        "stash" if child && pos.first() == Some(&"branch") => {
            return Some(refs_hit(
                "git stash branch",
                Some("shell:child_ref_change"),
                format!(
                    "the {} role never creates or switches branches; it works on its own branch",
                    ctx.role.id()
                ),
                &[&branch()],
            ));
        }
        "checkout"
            if child && {
                let dd = rest.iter().position(|a| a == "--");
                let before = positionals(&rest[..dd.unwrap_or(rest.len())], &CHECKOUT_VALUE_FLAGS);
                let flags = rest.iter().take_while(|a| *a != "--");
                let leaves = flags.clone().any(|a| {
                    a == "--detach"
                        || a == "--track"
                        || a.starts_with("--orphan")
                        || a.starts_with("--track=")
                        || a.starts_with("--detach=")
                        || (a.starts_with('-')
                            && !a.starts_with("--")
                            && a.len() > 1
                            && a[1..].contains(['b', 'B', 'd', 't']))
                });
                let remote = |x: &str| {
                    git(&[
                        "for-each-ref",
                        "--format=%(refname)",
                        &format!("refs/remotes/*/{x}"),
                    ])
                    .is_some_and(|o| !o.trim().is_empty())
                };
                leaves
                    || pos.first() == Some(&"-")
                    || (before.len() == 1
                        && pos.len() == 1
                        && (is_commit(pos[0]) || remote(pos[0])))
            } =>
        {
            return Some(refs_hit(
                "git checkout",
                Some("shell:child_ref_change"),
                format!(
                    "the {} role never switches branches; it works on its own branch",
                    ctx.role.id()
                ),
                &[&branch()],
            ));
        }
        "switch" | "pull" if child => {
            return Some(refs_hit(
                &format!("git {sub}"),
                Some("shell:child_ref_change"),
                format!(
                    "the {} role never switches or pulls branches; it works on its own branch",
                    ctx.role.id()
                ),
                &[&branch()],
            ));
        }
        // full_shell (design cpp-feedback-guards D3): the orchestrator switches a clean tree to an
        // existing local branch; a dirty tree or any other form is judged by files below.
        "checkout" | "switch"
            if full.is_some() && ctx.role == Role::Orchestrator && clean_switch(sub, rest, git) =>
        {
            return None;
        }
        _ => {}
    }
    let what = format!("git {sub}");
    let files: Vec<String> = match sub {
        "commit" => {
            let mut f = lines(git(&["diff", "--cached", "--name-only"]));
            let all = rest.iter().any(|a| {
                a == "--all" || (a.starts_with('-') && !a.starts_with("--") && a.contains('a'))
            });
            if all {
                f.extend(lines(git(&["diff", "--name-only"])));
            }
            f
        }
        "checkout" | "restore" => {
            let dashdash = rest.iter().any(|a| a == "--");
            let new_branch = rest
                .iter()
                .any(|a| matches!(a.as_str(), "-b" | "-B" | "--orphan"));
            // `checkout <ref> <path>...` is a file restore, not a branch switch.
            let restore = child && !new_branch && pos.len() > 1 && is_commit(pos[0]);
            if sub == "checkout"
                && !dashdash
                && !restore
                && (new_branch || pos.first().is_some_and(|t| is_commit(t)))
            {
                if child {
                    return Some(refs_hit(
                        "git checkout",
                        Some("shell:child_ref_change"),
                        format!(
                            "the {} role never switches branches; it works on its own branch",
                            ctx.role.id()
                        ),
                        &[&branch()],
                    ));
                }
                // `-b <new> <start>`: the start point's files land as `switch -c` does.
                match pos.first() {
                    Some(target) => lines(git(&["diff", "--name-only", "HEAD", target])),
                    None => Vec::new(),
                }
            } else if pos.is_empty() {
                Vec::new()
            } else {
                let mut a = vec!["diff", "--name-only", "--"];
                a.extend(pos.iter().copied().skip(usize::from(restore)));
                lines(git(&a))
            }
        }
        "switch" => {
            // `-c`/`-C` values are already out of `pos`; `--create <new>` is not.
            let create = rest.iter().any(|a| a == "--create");
            match pos.get(usize::from(create)) {
                Some(target) => lines(git(&["diff", "--name-only", "HEAD", target])),
                None => Vec::new(),
            }
        }
        "stash" => match pos.first().copied() {
            None | Some("push" | "save") => lines(git(&["diff", "--name-only", "HEAD"])),
            Some("pop" | "apply") => {
                let r = pos.get(1).copied().unwrap_or("stash@{0}"); // silent-ok: git's own default stash
                lines(git(&["stash", "show", "--name-only", r]))
            }
            _ => Vec::new(),
        },
        "reset" => {
            if rest
                .iter()
                .any(|a| matches!(a.as_str(), "--hard" | "--merge" | "--keep"))
            {
                let mut f = lines(git(&["diff", "--name-only", "HEAD"]));
                if let Some(target) = pos.first() {
                    f.extend(lines(git(&["diff", "--name-only", "HEAD", target])));
                }
                f
            } else {
                Vec::new()
            }
        }
        "rebase"
            if rest
                .iter()
                .any(|a| matches!(a.as_str(), "--continue" | "--skip" | "--abort")) =>
        {
            lines(git(&["diff", "--name-only", "HEAD"]))
        }
        "merge" | "rebase" | "pull" => {
            let target = match sub {
                "pull" => "@{u}".to_string(),
                _ => (*pos.first()?).to_string(),
            };
            lines(git(&["diff", "--name-only", &format!("HEAD...{target}")]))
        }
        "cherry-pick" | "revert" => pos
            .iter()
            .flat_map(|c| lines(git(&["show", "--name-only", "--format=", c])))
            .collect(),
        "apply" | "am" => {
            if rest
                .iter()
                .any(|a| matches!(a.as_str(), "--check" | "--stat" | "--numstat" | "--summary"))
            {
                return None;
            }
            let mut a = vec!["apply", "--numstat"];
            a.extend(pos.iter().copied());
            lines(git(&a))
                .iter()
                .filter_map(|l| l.splitn(3, '\t').nth(2).map(str::to_owned))
                .collect()
        }
        "clean" => {
            if rest.iter().any(|a| {
                a == "-n"
                    || a == "--dry-run"
                    || (a.starts_with('-') && !a.starts_with("--") && a.contains('n'))
            }) {
                return None;
            }
            let mut flags: Vec<String> = Vec::new();
            for a in rest {
                if a.starts_with("--") {
                    if a != "--force" && a != "--interactive" {
                        flags.push(a.clone());
                    }
                } else if let Some(cluster) = a.strip_prefix('-') {
                    let kept: String = cluster
                        .chars()
                        .filter(|c| !matches!(c, 'f' | 'i' | 'n'))
                        .collect();
                    if !kept.is_empty() {
                        flags.push(format!("-{kept}"));
                    }
                } else {
                    flags.push(a.clone());
                }
            }
            let mut a = vec!["clean", "-n"];
            a.extend(flags.iter().map(String::as_str));
            lines(git(&a))
                .iter()
                .filter_map(|l| l.strip_prefix("Would remove ").map(str::to_owned))
                .collect()
        }
        "worktree" if pos.first() == Some(&"remove") => {
            let target = pos
                .get(1)
                .copied()
                .unwrap_or("")
                .trim_end_matches(['/', '\\']); // silent-ok: no path = git refuses itself
            let top = git(&["rev-parse", "--show-toplevel"]).unwrap_or_default(); // silent-ok: unknown top = only `.` matches
            let own = target.is_empty()
                || target == "."
                || (!top.trim().is_empty()
                    && target.replace('\\', "/").eq_ignore_ascii_case(top.trim()));
            // A child removes no worktree at all (design child-git-own-branch G3).
            if child {
                return Some(refs_hit(
                    "git worktree remove",
                    Some("shell:child_ref_change"),
                    format!("the {} role never removes worktrees", ctx.role.id()),
                    &[target],
                ));
            }
            return own.then(|| {
                refs_hit(
                    "git worktree remove",
                    None,
                    "the run's own working tree is never removed".into(),
                    &[target],
                )
            });
        }
        _ => Vec::new(),
    };
    denied(ctx, &what, files)
}

/// R7: the first part of `command` that writes a file the role may not write, or a git action
/// it may not take; `None` = let it run.
pub fn shell_write_hit(command: &str, ctx: &R7Ctx) -> Option<ShellHit> {
    hit_in(command, ctx, false, None)
}

/// [`shell_write_hit`] with `[orchestrator] full_shell` on (design unattended-run D1,
/// orchestrator-git-open D1): for the orchestrator the shell is not judged by file class (no
/// class hit at all); only the dangerous set names its `kind` (force/mirror/delete push of main,
/// non-solo main push, reset or rebase on main, branch -D main, filter-branch/filter-repo,
/// redirected git, deploy), which `harness::shell_guard` runs at once. A child role is judged as
/// [`shell_write_hit`].
pub fn shell_write_hit_full(command: &str, ctx: &R7Ctx, solo: SoloFn) -> Option<ShellHit> {
    if ctx.role != Role::Orchestrator {
        return shell_write_hit(command, ctx);
    }
    if DEPLOY_WORD.is_match(command) {
        return full_refused(
            "deploy",
            "never deploys: the word `deploy` appears in the command (a deploy is the owner's; reword a message that only names it)",
        );
    }
    // Every path reads as `generated` (`Access::Ignore`), so `denied` never hits and later
    // segments of a chain are still scanned for a kind. The own-worktree removal guard is no
    // class judgement and stays.
    let unjudged = |_: &str| Class::Generated;
    let ctx = R7Ctx {
        role: ctx.role,
        class_of: &unjudged,
        git: ctx.git,
    };
    hit_in(command, &ctx, false, Some(solo))
}

/// A word the shell may rewrite before git sees it (D8): `$` (variables, `$(..)`), a backtick,
/// `%` (cmd variables), a leading `~`, or a `{..}` brace pair.
fn shell_expands(word: &str) -> bool {
    word.contains(['$', '`', '%'])
        || word.starts_with('~')
        || word.contains("/~")
        || (word.contains('{') && word.contains('}'))
}

/// `full_shell` refusals before the subcommand arms: redirected git, locked config keys, and the
/// push plumbing R7 cannot judge.
fn full_gate(
    prefix: &[String],
    moved: bool,
    opts: &[String],
    sub: &str,
    rest: &[String],
    pos: &[&str],
) -> Option<ShellHit> {
    let what = format!("git {sub}");
    if (moved || env_redirected(prefix)) && !read_only_git(opts, sub, rest, pos) {
        return full_refused(
            &what,
            "runs git in another repo only with `git -C <dir>` or the tool's cwd (no cd anywhere in the command line, no GIT_* env)",
        );
    }
    let mut it = opts.iter();
    while let Some(a) = it.next() {
        let key = match a.as_str() {
            "-c" | "--config-env" => it.next().map(String::as_str),
            _ => a.strip_prefix("--config-env="),
        };
        if key.is_some_and(locked_key) {
            return full_refused(
                &what,
                "never overrides alias/remote/url/push/branch/include config on the command line",
            );
        }
    }
    if sub == "config" && config_writes(rest, pos) && pos.iter().any(|k| locked_key(k)) {
        return full_refused(
            "git config",
            "never writes alias/remote/url/push/branch/include config",
        );
    }
    let plumbing = matches!(sub, "send-pack" | "http-push")
        || (sub == "subtree" && pos.first() == Some(&"push"));
    if plumbing {
        return full_refused(&what, "pushes only with `git push`");
    }
    None
}

/// A directory change (`cd`, `pushd`, ...) anywhere in a child's command line: git's branch and
/// file probes run in the run's own tree, so a later merge could land in another checkout.
/// A `cd` to `.` or to the run's own git toplevel (absolute literal path) stays in the tree.
/// ponytail: relative targets, any target with a `..` segment (symlink escape), pushd/popd,
/// `cd -`, variables refuse; canonicalize against the run dir if that ever matters.
fn changes_dir(simples: &[Simple], ctx: &R7Ctx) -> bool {
    simples.iter().any(|s| {
        let words = strip_wrappers(&s.words);
        let Some(w) = words.first() else {
            return false;
        };
        match program(w).as_str() {
            "popd" | "pushd" => true,
            "cd" | "chdir" | "set-location" | "sl" => !own_toplevel(&words[1..], ctx),
            _ => false,
        }
    })
}

/// Lexical form to compare directories: `/` separators, msys `/c/x` as `c:/x`, no `.`/`..`
/// segments or trailing `/`, lowercase on Windows.
fn norm_dir(p: &str) -> String {
    let mut p = p.replace('\\', "/");
    let b = p.as_bytes();
    if b.len() >= 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && (b.len() == 2 || b[2] == b'/')
    {
        p = format!("{}:{}", &p[1..2], &p[2..]);
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let lead = if p.starts_with('/') { "/" } else { "" };
    let out = format!("{lead}{}", parts.join("/"));
    if cfg!(windows) {
        out.to_lowercase()
    } else {
        out
    }
}

/// True when a cd's `args` are one literal target equal to `.` or the git toplevel.
fn own_toplevel(args: &[String], ctx: &R7Ctx) -> bool {
    let [t] = args else {
        return false;
    };
    if t == "." {
        return true;
    }
    if t.contains(['$', '`', '~', '*', '?', '%']) {
        return false;
    }
    // A `..` after a symlink leaves the tree, and a lexical collapse cannot see it.
    if t.replace('\\', "/").split('/').any(|seg| seg == "..") {
        return false;
    }
    let abs = t.starts_with('/') || t.starts_with('\\') || t.as_bytes().get(1) == Some(&b':');
    abs && (ctx.git)(&["rev-parse", "--show-toplevel"])
        .is_some_and(|top| !top.trim().is_empty() && norm_dir(top.trim()) == norm_dir(t))
}

/// `shell_write_hit` body; `moved` = an outer command line already changed directory.
fn hit_in(command: &str, ctx: &R7Ctx, moved: bool, full: Option<SoloFn>) -> Option<ShellHit> {
    let all = simples(command);
    let moved = moved || ((!ctx.role.top_level() || full.is_some()) && changes_dir(&all, ctx));
    for s in all {
        let words = strip_wrappers(&s.words);
        if let Some(hit) = denied(ctx, "redirect", s.outs.iter().cloned()) {
            return Some(hit);
        }
        // full_shell: a git push hidden behind a command runner cannot be judged.
        if full.is_some()
            && words.first().is_some_and(|w| {
                matches!(program(w).as_str(), "xargs" | "parallel" | "find" | "watch")
            })
            && words
                .iter()
                .skip(1)
                .any(|w| program(w) == "git" || w == "push" || w == "send-pack")
        {
            return full_refused(
                "git via a runner",
                "never runs git through xargs/parallel/find/watch; run the git command itself",
            );
        }
        if words.first().is_some_and(|w| program(w) == "git") {
            let prefix = &s.words[..s.words.len() - words.len()];
            if let Some(mut hit) = git_hit(prefix, moved, &words[1..], ctx, full) {
                // Name the tripping segment: in a chain the reason alone cannot say which one.
                if hit.kind == Some("shell:full_shell_form") {
                    hit.reason = format!("{} [segment: `{}`]", hit.reason, s.words.join(" "));
                }
                return Some(hit);
            }
            continue;
        }
        let mut targets = write_targets(words, 0);
        // `bash -c "git push"`: the inner git is judged too.
        if let Some(inner) = words
            .first()
            .filter(|w| {
                matches!(
                    program(w).as_str(),
                    "bash" | "sh" | "zsh" | "pwsh" | "powershell"
                )
            })
            .and(words.iter().skip(1).find(|w| !w.starts_with('-')))
            && (full.is_some() || inner.contains("git "))
            && let Some(hit) = hit_in(inner, ctx, moved, full)
        {
            return Some(hit);
        }
        // full_shell: `cmd /c ...` and `eval ...` run their words as a command line too.
        if full.is_some() {
            let inner = match words.first().map(|w| program(w)).as_deref() {
                Some("cmd") => words
                    .iter()
                    .position(|w| matches!(w.to_ascii_lowercase().as_str(), "/c" | "/k" | "/r"))
                    .map(|p| words[p + 1..].join(" ")),
                Some("eval") => Some(words[1..].join(" ")),
                _ => None,
            };
            if let Some(inner) = inner
                && let Some(hit) = hit_in(&inner, ctx, moved, full)
            {
                return Some(hit);
            }
        }
        if let Some((what, _)) = targets.first().cloned()
            && let Some(hit) = denied(ctx, &what, targets.drain(..).map(|(_, p)| p))
        {
            return Some(hit);
        }
    }
    None
}
