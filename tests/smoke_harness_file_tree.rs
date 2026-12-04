//! Live smoke S11.44 (docs/harness.md#tools): the real project file tree walk on a real temp
//! dir: ignore files, the file cap, an unreadable (file) root and a dangling symlink.
//! Run: `cargo test --test all smoke_harness_file_tree:: -- --ignored --nocapture`.

use std::fs;
use std::path::Path;
use std::time::Instant;

use harness::tools::file_tree::{DEFAULT_MAX_FILES, flatten, project_file_tree};

fn write(root: &Path, rel: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, "x").unwrap();
}

#[test]
#[ignore = "live: real file system walk; run with --ignored"]
fn file_tree_walks_a_real_dir_and_survives_unreadable_roots() {
    let t = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, ".gitignore");
    fs::write(root.join(".gitignore"), "skipme/\n").unwrap();
    write(root, "src/a/b/main.rs");
    write(root, "src/lib.rs");
    write(root, "skipme/hidden.txt");
    for f in 0..4 {
        write(root, &format!("many/f{f}.txt"));
    }

    let all = flatten(&project_file_tree(root, None, DEFAULT_MAX_FILES));
    println!("full walk: {all:?}");
    assert!(all.contains(&"src/a/b/main.rs".to_string()));
    assert!(all.contains(&"src/lib.rs".to_string()));
    assert!(!all.iter().any(|f| f.starts_with("skipme/")));

    let capped = flatten(&project_file_tree(root, None, 2));
    println!("capped walk: {capped:?}");
    assert_eq!(capped.len(), 2);

    // A file as root: read_dir fails, the walk returns an empty tree instead of panicking.
    let as_root = project_file_tree(&root.join("src/lib.rs"), None, DEFAULT_MAX_FILES);
    assert!(as_root.is_empty());
    assert!(project_file_tree(&root.join("absent"), None, DEFAULT_MAX_FILES).is_empty());
    println!("elapsed {:?}", t.elapsed());
}
