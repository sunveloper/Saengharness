use common::send_file::{Refusal, check_path, extract, specs};

#[test]
fn json_form() {
    let s = specs(r#"a <send_file>{"path":"a.png","caption":" hi "}</send_file> b"#);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].path(), Some("a.png"));
    assert_eq!(s[0].caption(), "hi");
}

#[test]
fn attribute_form_and_case() {
    let s = specs(r#"<SEND_FILE path="x.txt" caption='c'></SEND_FILE>"#);
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].path(), s[0].caption().as_str()), (Some("x.txt"), "c"));
    let s = specs(r#"<Send_File>{"path":"y"}</Send_File>"#);
    assert_eq!(s[0].path(), Some("y"));
}

#[test]
fn mixed_forms_keep_document_order() {
    let t = r#"<send_file path="b"/> mid <send_file>{"path":"a"}</send_file> <send_file path="c">"#;
    let p: Vec<_> = specs(t)
        .iter()
        .map(|s| s.path().unwrap().to_string())
        .collect();
    assert_eq!(p, ["b", "a", "c"]);
}

#[test]
fn extract_strips_blocks() {
    let (shown, found) =
        extract("Done.\n<send_file>{\"path\":\"a\"}</send_file>\n<send_file path=\"b\"/>\n");
    assert_eq!(shown, "Done.");
    assert_eq!(found.len(), 2);
}

#[test]
fn bad_json_has_no_spec() {
    let s = specs("<send_file>not json</send_file>");
    assert!(s[0].spec.is_none());
    assert_eq!(s[0].raw, "not json");
    assert_eq!(s[0].path(), None);
}

fn setup() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/a.txt"), "hello").unwrap();
    std::fs::write(tmp.path().join("outside.txt"), "x").unwrap();
    (tmp, root)
}

#[test]
fn inside_root_ok_relative_and_absolute() {
    let (_t, root) = setup();
    let roots = [root.clone()];
    let (p, n) = check_path("sub/a.txt", &root, &roots, 100).unwrap();
    assert_eq!(n, 5);
    assert!(p.ends_with("a.txt"));
    let abs = root.join("sub/a.txt");
    assert!(check_path(abs.to_str().unwrap(), &root, &roots, 100).is_ok());
}

#[test]
fn escapes_and_outside_refused() {
    let (t, root) = setup();
    let roots = [root.clone()];
    assert_eq!(
        check_path("../outside.txt", &root, &roots, 100),
        Err(Refusal::Outside)
    );
    assert_eq!(
        check_path("sub/../../outside.txt", &root, &roots, 100),
        Err(Refusal::Outside)
    );
    let abs = t.path().join("outside.txt");
    let err = check_path(abs.to_str().unwrap(), &root, &roots, 100).unwrap_err();
    assert_eq!(err.to_string(), "outside the thread's folders");
}

#[test]
fn secrets_dir_missing_refused() {
    let (_t, root) = setup();
    let roots = [root.clone()];
    for name in [
        ".env",
        ".env.local",
        "config.toml",
        "config.local.toml",
        "a.db",
        "a.db-wal",
        "k.pem",
        "k.key",
        "id_rsa",
        "id_ed25519.pub",
        "a.sqlite",
        "a.db3",
        "a.sqlite3",
    ] {
        std::fs::write(root.join(name), "s").unwrap();
        assert_eq!(
            check_path(name, &root, &roots, 100),
            Err(Refusal::Secret),
            "{name}"
        );
    }
    assert_eq!(
        check_path("sub", &root, &roots, 100),
        Err(Refusal::NotAFile)
    );
    assert_eq!(
        check_path("nope.txt", &root, &roots, 100),
        Err(Refusal::NotFound)
    );
}

#[test]
fn too_big_is_its_own_variant() {
    let (_t, root) = setup();
    let roots = [root.clone()];
    assert_eq!(
        check_path("sub/a.txt", &root, &roots, 4),
        Err(Refusal::TooBig { bytes: 5, max: 4 })
    );
}
