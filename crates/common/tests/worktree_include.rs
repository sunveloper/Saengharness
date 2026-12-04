//! `common::worktree_include::copy_includes`: the `.worktreeinclude` list copied into a worktree.

use std::path::Path;

use common::process::{GitOpts, git_text};
use common::worktree_include::{LIST_FILE, copy_includes, plain_entry, unlink_links};

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A directory link at `link` pointing at `target`: a junction on Windows (no privilege needed),
/// a symlink on unix.
fn dir_link(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(out.status.success(), "mklink /J: {out:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn listed_files_are_copied_once_and_bad_entries_are_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    // main and wt in different parents: `../out.txt` names an existing file beside main and a
    // missing one beside wt, so only the `..` rejection keeps it out.
    let (main, wt) = (tmp.path().join("a/main"), tmp.path().join("b/wt"));
    std::fs::create_dir_all(&wt).unwrap();
    write(
        &main.join(LIST_FILE),
        "# header\r\n\r\n.dev/config.toml\r\n.dev/missing.toml\r\nkeep.txt\r\n../out.txt\r\n",
    );
    write(&main.join(".dev/config.toml"), "k = 1\n");
    write(&main.join(".dev/bot.db"), "db");
    write(&main.join("keep.txt"), "main\n");
    write(&wt.join("keep.txt"), "wt\n");
    write(&tmp.path().join("a/out.txt"), "outside\n");
    assert_eq!(copy_includes(&main, &wt).unwrap(), [".dev/config.toml"]);
    assert!(!tmp.path().join("b/out.txt").exists(), "`..` entry copied");
    assert_eq!(
        std::fs::read_to_string(wt.join(".dev/config.toml")).unwrap(),
        "k = 1\n"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("keep.txt")).unwrap(),
        "wt\n",
        "never overwritten"
    );
    assert!(!wt.join(".dev/bot.db").exists(), "only listed files");
    assert!(!wt.join(".dev/missing.toml").exists());
    let meta = std::fs::symlink_metadata(wt.join(".dev")).unwrap();
    assert!(meta.is_dir() && !meta.file_type().is_symlink());
    // Second run: the copy exists, nothing copied.
    assert!(copy_includes(&main, &wt).unwrap().is_empty());
}

#[test]
fn only_plain_relative_entries_pass() {
    for ok in [".dev/config.toml", "a/b.txt", "./x"] {
        assert!(plain_entry(ok), "{ok}");
    }
    for bad in [
        "../out.txt",
        "a/../../x",
        "/abs.txt",
        "\\abs.txt",
        "C:/drive.txt",
        "C:x",
        "\\\\srv\\share\\x",
    ] {
        assert!(!plain_entry(bad), "{bad}");
    }
}
#[test]
fn no_list_file_copies_nothing_and_a_blocked_target_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, wt) = (tmp.path().join("main"), tmp.path().join("wt"));
    std::fs::create_dir_all(&main).unwrap();
    assert!(copy_includes(&main, &wt).unwrap().is_empty());
    write(&main.join(LIST_FILE), ".dev/config.toml\n");
    write(&main.join(".dev/config.toml"), "k\n");
    write(&wt.join(".dev"), "a file where the dir goes");
    assert!(
        copy_includes(&main, &wt)
            .unwrap_err()
            .contains("cannot create")
    );
}

/// `<tmp>/my repo` (a space in the path): a git repo ignoring `node_modules/`, `.venv/`, `lnk/`,
/// `taken/`, listing those plus the tracked dir `src/` as link entries; each has a real dir with
/// one file except `lnk`, a link to `<tmp>/elsewhere`. Returns (main, wt).
fn link_fixture(tmp: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let main = tmp.join("my repo");
    let wt = tmp.join("my repo-wt/feat");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    let opts = GitOpts {
        scrub_env: true,
        ..Default::default()
    };
    git_text(&main, &["init", "-q"], &opts).unwrap();
    write(
        &main.join(".gitignore"),
        "node_modules/\n.venv/\nlnk/\ntaken/\n",
    );
    write(
        &main.join(LIST_FILE),
        "node_modules/\nsrc/\nlnk/\ntaken/\nmissing/\n",
    );
    write(&main.join("node_modules/pkg/index.js"), "main\n");
    write(&main.join("src/a.rs"), "src\n");
    write(&main.join("taken/x"), "main\n");
    write(&wt.join("taken/x"), "wt\n");
    write(&tmp.join("elsewhere/y"), "y\n");
    dir_link(&tmp.join("elsewhere"), &main.join("lnk"));
    (main, wt)
}

fn is_link(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

#[test]
fn a_gitignored_dir_entry_is_linked_and_unsafe_ones_are_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, wt) = link_fixture(tmp.path());
    assert_eq!(copy_includes(&main, &wt).unwrap(), ["node_modules/"]);
    assert!(is_link(&wt.join("node_modules")));
    assert_eq!(
        std::fs::read_to_string(wt.join("node_modules/pkg/index.js")).unwrap(),
        "main\n",
        "the link resolves to main's dir"
    );
    assert!(
        !wt.join("src").exists(),
        "a tracked (not ignored) dir linked"
    );
    assert!(!wt.join("lnk").exists(), "a source that is a link linked");
    assert!(!wt.join("missing").exists());
    assert!(
        !is_link(&wt.join("taken")),
        "an existing destination replaced"
    );
    assert_eq!(std::fs::read_to_string(wt.join("taken/x")).unwrap(), "wt\n");
    // Second run: the destination exists now, nothing linked.
    assert!(copy_includes(&main, &wt).unwrap().is_empty());
}

#[test]
fn unlink_links_removes_the_link_only_and_keeps_main_contents() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, wt) = link_fixture(tmp.path());
    copy_includes(&main, &wt).unwrap();
    assert_eq!(unlink_links(&main, &wt).unwrap(), ["node_modules/"]);
    assert!(std::fs::symlink_metadata(wt.join("node_modules")).is_err());
    assert_eq!(
        std::fs::read_to_string(main.join("node_modules/pkg/index.js")).unwrap(),
        "main\n"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("taken/x")).unwrap(),
        "wt\n",
        "a real dir of the worktree is not touched"
    );
    assert!(unlink_links(&main, &wt).unwrap().is_empty(), "idempotent");
    // No list file: nothing to unlink.
    assert!(
        unlink_links(&tmp.path().join("none"), &wt)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_failed_unlink_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, wt) = link_fixture(tmp.path());
    // An unreadable list (a dir where the file goes) is a failure, not "nothing to unlink".
    let other = tmp.path().join("other");
    std::fs::create_dir_all(other.join(LIST_FILE)).unwrap();
    assert!(
        unlink_links(&other, &wt)
            .unwrap_err()
            .contains("cannot read")
    );
    // A link that cannot be removed: a read-only junction (Windows `RemoveDirectoryW` refuses it)
    // or a read-only parent dir (unix).
    copy_includes(&main, &wt).unwrap();
    let locked = if cfg!(windows) {
        wt.join("node_modules")
    } else {
        wt.clone()
    };
    let original = std::fs::symlink_metadata(&locked).unwrap().permissions();
    let mut ro = original.clone();
    ro.set_readonly(true);
    std::fs::set_permissions(&locked, ro).unwrap();
    let got = unlink_links(&main, &wt);
    std::fs::set_permissions(&locked, original).unwrap();
    let err = got.unwrap_err();
    assert!(err.contains("cannot remove link"), "{err}");
    assert!(is_link(&wt.join("node_modules")), "link kept on failure");
    assert!(main.join("node_modules/pkg/index.js").exists());
}

#[test]
fn a_link_on_the_source_or_destination_path_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, wt, outside) = (
        tmp.path().join("main"),
        tmp.path().join("wt"),
        tmp.path().join("outside"),
    );
    write(&main.join(LIST_FILE), ".dev/config.toml\nsub/x.txt\n");
    // Source side: main/.dev is a link to a dir outside main.
    write(&outside.join("config.toml"), "outside\n");
    dir_link(&outside, &main.join(".dev"));
    // Destination side: wt/sub is a link to a dir outside wt.
    write(&main.join("sub/x.txt"), "x\n");
    std::fs::create_dir_all(&wt).unwrap();
    let sink = tmp.path().join("sink");
    std::fs::create_dir_all(&sink).unwrap();
    dir_link(&sink, &wt.join("sub"));
    assert!(copy_includes(&main, &wt).unwrap().is_empty());
    assert!(!wt.join(".dev").exists(), "read through a source link");
    assert!(
        !sink.join("x.txt").exists(),
        "wrote through a destination link"
    );
}
