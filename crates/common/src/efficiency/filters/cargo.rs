//! `cargo build|check|clippy` and `cargo test`: progress noise goes, every diagnostic block and
//! every failure block stays whole.

use super::plain;

type Out = Option<(Vec<String>, String)>;

/// Cargo's status words, right-aligned in a 12-column gutter: `   Compiling serde v1.0.193`.
const PROGRESS: [&str; 8] = [
    "Compiling",
    "Checking",
    "Downloaded",
    "Downloading",
    "Updating",
    "Locking",
    "Adding",
    "Blocking",
];

fn is_progress(line: &str) -> bool {
    let Some(first) = line.split_whitespace().next() else {
        return false;
    };
    // `Blocking waiting for file lock ..`, `Compiling x v1 (path)`, `Downloaded 3 crates`.
    line.starts_with(' ') && PROGRESS.contains(&first) || line.starts_with("Blocking waiting ")
}

/// `test name ... ok` (a passing test; `... ignored`, `... FAILED` and `... bench:` stay).
fn is_ok_test(line: &str) -> bool {
    line.starts_with("test ") && line.ends_with(" ... ok")
}

fn is_running_count(line: &str) -> bool {
    let rest = line.strip_prefix("running ");
    rest.and_then(|r| r.strip_suffix(" tests").or_else(|| r.strip_suffix(" test")))
        .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
}

/// What `prune` does with a line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Keep,
    Drop,
    /// Kept as is, blank lines included (a failure block).
    Verbatim,
}

/// Applies `act` to every line. A blank line right after a dropped line, or after another blank,
/// goes too, so removing a run of progress lines leaves no gap.
fn prune(lines: &[&str], mut act: impl FnMut(&str) -> Act) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut after_drop = false;
    for l in lines {
        match act(l) {
            Act::Drop => {
                after_drop = true;
                continue;
            }
            Act::Keep
                if l.trim().is_empty()
                    && (after_drop || out.last().is_none_or(|p| p.trim().is_empty())) =>
            {
                continue;
            }
            _ => {}
        }
        after_drop = false;
        out.push((*l).to_owned());
    }
    out
}

/// `cargo build|check|clippy`: the progress lines go.
pub fn build(lines: &[&str]) -> Out {
    if !lines.iter().any(|l| is_progress(l)) {
        return None;
    }
    plain(prune(lines, |l| {
        if is_progress(l) { Act::Drop } else { Act::Keep }
    }))
}

/// `cargo test`: progress lines, `running N tests` and passing `test .. ok` lines go. From a
/// `failures:` or `---- <name> stdout ----` line to the binary's `test result:` line nothing is
/// touched. Text without a `running N tests` line (the build failed first) is left whole.
pub fn test(lines: &[&str]) -> Out {
    if !lines.iter().any(|l| is_running_count(l)) {
        return None;
    }
    let mut verbatim = false;
    plain(prune(lines, |l| {
        if l.starts_with("failures:") || l.starts_with("---- ") {
            verbatim = true;
        }
        let act = if verbatim {
            Act::Verbatim
        } else if is_progress(l) || is_running_count(l) || is_ok_test(l) {
            Act::Drop
        } else {
            Act::Keep
        };
        if l.starts_with("test result:") {
            verbatim = false;
        }
        act
    }))
}

/// Line appended to a `cargo test` output whose every `test result:` line ran nothing.
pub const ZERO_TESTS_NOTE: &str = "note: 0 tests ran; the test filter matched nothing";

/// True when `text` has at least one `test result:` line and each reads `0 passed; 0 failed`.
pub fn ran_zero_tests(text: &str) -> bool {
    let mut results = text
        .lines()
        .filter(|l| l.starts_with("test result:"))
        .peekable();
    results.peek().is_some() && results.all(|l| l.contains(" 0 passed; 0 failed"))
}

/// The zero-test note for a `cargo test` command whose final `text` ran nothing and lacks it.
/// Added after the filter gate: a short output never pays enough for the filter to be kept.
pub fn zero_tests_note(command: &str, text: &str) -> Option<&'static str> {
    let cmd = super::parse(command)?;
    let is_test = super::select(&cmd).is_some_and(|f| f.name == "cargo_test");
    (is_test && ran_zero_tests(text) && !text.lines().any(|l| l == ZERO_TESTS_NOTE))
        .then_some(ZERO_TESTS_NOTE)
}
