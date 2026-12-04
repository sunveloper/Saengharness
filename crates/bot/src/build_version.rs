//! The build's version string `vYYYY.MM.DD.HHMMSS` (owner 2026-11-09, docs/tray.md#version),
//! shown on the tray icon, in `saengharness --version` and the `boot: start` log line. Derived at
//! build time from git, no tracked file (a file every commit rewrites would conflict on every
//! merge): the branch name when it is a task branch `YYYY-MM-DD-HHMMSS`; on `main` the branch
//! of the last `Merge branch '<name>'` commit (`cargo xtask merge` makes one per task); else the
//! HEAD commit time; else `v0.0.0`.
//!
//! Compiled twice: as this lib module (tested) and by `crates/bot/build.rs` through `#[path]`,
//! so it uses only std. The build script runs git and prints [`ENV`]; `bot::VERSION` reads it.

/// The rustc env var the build script sets; read through [`VERSION`].
pub const ENV: &str = "SAENGHARNESS_BUILD_VERSION";
/// No git at build time (a source tarball).
pub const UNKNOWN: &str = "v0.0.0";

/// `v2026.11.09.120458` from a task branch name `2026-11-09-120458`; `None` for any other name.
pub fn from_branch(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.trim().split('-').collect();
    let widths = [4, 2, 2, 6];
    let ok = parts.len() == widths.len()
        && parts
            .iter()
            .zip(widths)
            .all(|(p, w)| p.len() == w && p.bytes().all(|b| b.is_ascii_digit()));
    ok.then(|| format!("v{}", parts.join(".")))
}

/// The version for `branch` (`git rev-parse --abbrev-ref HEAD`), `subject` (HEAD's subject) and
/// `time` (HEAD's committer time as `YYYY-MM-DD-HHMMSS`, local); first rule that matches wins.
pub fn derive(branch: Option<&str>, subject: Option<&str>, time: Option<&str>) -> String {
    let merged = subject
        .and_then(|s| s.trim().strip_prefix("Merge branch '"))
        .and_then(|s| s.split('\'').next());
    [branch, merged, time]
        .into_iter()
        .flatten()
        .find_map(from_branch)
        .unwrap_or_else(|| UNKNOWN.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_branch_name_becomes_the_version() {
        assert_eq!(
            from_branch("2026-11-09-120458").as_deref(),
            Some("v2026.11.09.120458")
        );
        for bad in [
            "main",
            "2026-11-09",
            "2026-11-09-12045",
            "2026-1x-09-120458",
            "",
        ] {
            assert_eq!(from_branch(bad), None, "{bad}");
        }
    }

    #[test]
    fn main_takes_the_merged_branch_else_the_commit_time() {
        let merge = Some("Merge branch '2026-11-09-120458'");
        assert_eq!(
            derive(Some("2026-11-09-132203"), merge, None),
            "v2026.11.09.132203"
        );
        assert_eq!(
            derive(Some("main"), merge, Some("2026-11-10-080000")),
            "v2026.11.09.120458"
        );
        assert_eq!(
            derive(Some("main"), Some("fix: x"), Some("2026-11-10-080000")),
            "v2026.11.10.080000"
        );
        assert_eq!(derive(None, None, None), UNKNOWN);
    }
}
