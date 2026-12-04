//! `.worktreeinclude`: gitignored files a fresh `git worktree add` lacks but a run needs (e.g.
//! `.dev/config.toml` for the smokes). The list sits at the main checkout's root, one
//! repo-relative file path per line; blank lines and `#` comments are ignored, CRLF tolerated.
//! [`copy_includes`] copies each listed regular file from the main tree into a worktree: plain
//! copies only, never over an existing file, never through or as a link (docs/worktrees.md).
//! An entry ending in `/` names a gitignored dependency dir (e.g. `node_modules/`): it is LINKED
//! (junction on Windows, symlink on unix) instead, and [`unlink_links`] removes those links
//! before any `git worktree remove` (docs/designs/cpp-feedback-guards.md D6).

use std::path::{Component, Path};
use std::time::Duration;

use crate::process::{GitOpts, git_text};

/// The list file's name at the main tree's root.
pub const LIST_FILE: &str = ".worktreeinclude";

/// Copies every entry of `<main>/.worktreeinclude` that is a regular file in `main` and missing
/// in `wt` (parents created); returns the copied entries as listed. No list file = `Ok(empty)`.
/// An entry failing [`plain_entry`] is skipped with a WARN, so is one with a symlink/junction on
/// any component of its source or destination path (reads and writes stay inside both trees).
/// An entry ending in `/` is linked by [`link_entry`] instead and listed in the result as written.
pub fn copy_includes(main: &Path, wt: &Path) -> Result<Vec<String>, String> {
    let Some((list_path, list)) = read_list(main)? else {
        return Ok(Vec::new());
    };
    let mut copied = Vec::new();
    let mut linked = 0;
    for line in list.lines() {
        let entry = line.trim();
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        if !plain_entry(entry) {
            tracing::warn!(op = "worktree.include", entry, list = %list_path.display(), next = "entry skipped", "worktree include: entry not a plain relative path");
            continue;
        }
        if let Some(dir) = entry.strip_suffix('/') {
            if link_entry(main, wt, entry, Path::new(dir)) {
                copied.push(entry.to_owned());
                linked += 1;
            }
            continue;
        }
        let rel = Path::new(entry);
        let src = main.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&src) else {
            continue; // silent-ok: a listed file absent in main is not needed here
        };
        if link_on_path(main, rel) || link_on_path(wt, rel) || !meta.is_file() {
            tracing::warn!(
                op = "worktree.include",
                entry,
                next = "entry skipped",
                "worktree include: a link on the source or destination path, or not a regular file"
            );
            continue;
        }
        let dst = wt.join(rel);
        if std::fs::symlink_metadata(&dst).is_ok() {
            continue; // never overwrite (a link at dst counts as present)
        }
        if let Some(dir) = dst.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        std::fs::copy(&src, &dst)
            .map_err(|e| format!("cannot copy {} -> {}: {e}", src.display(), dst.display()))?;
        copied.push(entry.to_owned());
    }
    if linked > 0 {
        tracing::info!(op = "worktree.include", wt = %wt.display(), linked, "worktree include: dirs linked");
    }
    Ok(copied)
}

/// `<main>/.worktreeinclude` as `(path, text)`; `None` = no list file.
fn read_list(main: &Path) -> Result<Option<(std::path::PathBuf, String)>, String> {
    let list_path = main.join(LIST_FILE);
    match std::fs::read_to_string(&list_path) {
        Ok(text) => Ok(Some((list_path, text))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", list_path.display())),
    }
}

/// Links `<wt>/<rel>` to `<main>/<rel>` when the source is a real directory with no link on its
/// path, the entry is gitignored in `main` and the destination (and every link on its path) is
/// absent; else WARN `link_skipped` with the reason. A failed link is an ERROR, never fatal.
fn link_entry(main: &Path, wt: &Path, entry: &str, rel: &Path) -> bool {
    let src = main.join(rel);
    let dst = wt.join(rel);
    let skip = |reason: &str| {
        tracing::warn!(op = "worktree.include", entry, src = %src.display(), dst = %dst.display(), reason, next = "entry skipped", "worktree include: link_skipped");
        false
    };
    match std::fs::symlink_metadata(&src) {
        Err(e) => return skip(&format!("source missing: {e}")),
        Ok(_) if link_on_path(main, rel) => return skip("source is a link"),
        Ok(meta) if !meta.is_dir() => return skip("source not a directory"),
        Ok(_) => {}
    }
    if std::fs::symlink_metadata(&dst).is_ok() {
        return skip("destination exists");
    }
    if link_on_path(wt, rel) {
        return skip("link on destination path");
    }
    let opts = GitOpts {
        scrub_env: true,
        timeout: Some(Duration::from_secs(60)),
        ..Default::default()
    };
    match git_text(main, &["check-ignore", "-q", entry], &opts) {
        Ok(_) => {}
        Err(e) if e.trim().is_empty() => return skip("not gitignored"), // exit 1, no output
        Err(e) => return skip(&format!("check-ignore failed: {}", e.trim())),
    }
    let made = dst
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(|e| format!("cannot create parent: {e}"))
        .and_then(|()| link_dir(&src, &dst));
    match made {
        Ok(()) => true,
        Err(error) => {
            tracing::error!(op = "worktree.include", entry, src = %src.display(), dst = %dst.display(), %error, next = "entry skipped, worktree continues without the link", "worktree include: link_failed");
            false
        }
    }
}

/// Creates `dst` as a directory link to `src` (junction on Windows, no privilege needed; symlink
/// on unix) and checks a link exists at `dst` afterwards.
fn link_dir(src: &Path, dst: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use crate::process::{ConsoleMode, Program, plain_command};
        let (src_s, dst_s) = (cmd_path(src)?, cmd_path(dst)?);
        // ponytail: `cmd` through the PATH-search program kind (no `Builtin::Cmd` yet); add one
        // to pin System32 when another caller needs cmd builtins.
        let mut cmd = plain_command(&Program::McpServer("cmd".into()), ConsoleMode::NoWindow)
            .map_err(|e| format!("cmd: {e}"))?;
        cmd.args(["/C", "mklink", "/J", &dst_s, &src_s]);
        let out = cmd.output().map_err(|e| format!("mklink /J: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "mklink /J exit {:?}: {} {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(src, dst).map_err(|e| format!("symlink: {e}"))?;
    match std::fs::symlink_metadata(dst) {
        Ok(meta) if is_link(&meta) => Ok(()),
        _ => Err(format!("no link at {} after creating it", dst.display())),
    }
}

/// `path` as a `cmd /C mklink` argument: absolute, `\` separators, no `\\?\` prefix. A cmd
/// metacharacter is refused: an unquoted `&` or `|` from a tracked list would run a command.
#[cfg(windows)]
fn cmd_path(path: &Path) -> Result<String, String> {
    let abs = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s = abs.to_string_lossy().replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned();
    if s.contains(['%', '^', '&', '|', '<', '>', '"', '!']) {
        return Err(format!("{s}: path has a cmd metacharacter"));
    }
    Ok(s)
}

/// Removes every `dir/` link [`copy_includes`] made in `wt` (main's list): the link itself, never
/// its target, then verifies it is gone. Returns the entries unlinked; a real directory or a
/// missing path is left alone. Any failure = `Err` (ERROR logged): the caller must keep `wt`.
pub fn unlink_links(main: &Path, wt: &Path) -> Result<Vec<String>, String> {
    let fail = |entry: &str, error: String| {
        tracing::error!(op = "worktree.include", dir = %wt.display(), entry, %error, next = "worktree kept for the owner", "worktree include: unlink_failed");
        error
    };
    let Some((_, list)) = read_list(main).map_err(|e| fail(LIST_FILE, e))? else {
        return Ok(Vec::new());
    };
    let mut unlinked = Vec::new();
    for line in list.lines() {
        let entry = line.trim();
        let Some(dir) = entry.strip_suffix('/').filter(|_| plain_entry(entry)) else {
            continue; // file entries are copies; bad entries were never linked
        };
        let dst = wt.join(dir);
        let meta = match std::fs::symlink_metadata(&dst) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(fail(entry, format!("{}: {e}", dst.display()))),
        };
        if !is_link(&meta) {
            continue; // a real dir belongs to the worktree
        }
        remove_link(&dst, &meta)
            .map_err(|e| fail(entry, format!("cannot remove link {}: {e}", dst.display())))?;
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Err(fail(
                entry,
                format!("link {} still exists after removal", dst.display()),
            ));
        }
        unlinked.push(entry.to_owned());
    }
    if !unlinked.is_empty() {
        tracing::info!(op = "worktree.include", dir = %wt.display(), unlinked = unlinked.len(), entries = ?unlinked, "worktree include: links removed");
    }
    Ok(unlinked)
}

/// The link itself: a Windows directory link (junction) goes through `remove_dir`, which never
/// touches the target; any other link through `remove_file`.
fn remove_link(link: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return std::fs::remove_dir(link);
        }
    }
    let _ = meta; // silent-ok: only Windows reads the attributes
    std::fs::remove_file(link)
}

/// `entry` is a plain relative path: only normal components (no root, drive, `..`, no `:`;
/// `\` read as `/`).
pub fn plain_entry(entry: &str) -> bool {
    let entry = entry.replace('\\', "/"); // a Windows separator counts on every OS
    !entry.contains(':')
        && Path::new(&entry)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Some existing prefix of `root/rel` below `root` (the file itself included) is a symlink or,
/// on Windows, any reparse point (a junction). Walks until the first missing component.
fn link_on_path(root: &Path, rel: &Path) -> bool {
    let mut at = root.to_path_buf();
    for part in rel.components() {
        at.push(part);
        let Ok(meta) = std::fs::symlink_metadata(&at) else {
            return false; // silent-ok: nothing below a missing component exists yet
        };
        if is_link(&meta) {
            return true;
        }
    }
    false
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}
