//! `system_prompt_pack.rs` (the build-time embed of `assets/system-prompts/*.md`) and
//! `system_prompts.rs` (the resolver, the writer, the per-turn file). Temp dirs and made-up
//! files only. Design: docs/designs/model-system-prompts.md D1, D2, D4.

use std::path::{Path, PathBuf};

use bot::system_prompt_pack::{CODE_FILE, build, code, list};
use bot::system_prompts::{
    MAX_NAMES, NONE_PIN, names_in, new_thread_pick_at_in, new_thread_pick_in, pick_in, pin_value,
    set_pick_in, text_in, turn_file,
};
use common::config::{load, picks};

const FILES: &[(&str, &str)] = &[("A.md", "text a"), ("B.md", "text b")];

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).unwrap();
}

#[test]
fn list_takes_only_md_files_sorted_and_not_recursive() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "b.md", "b");
    write(tmp.path(), "a.md", "a");
    write(tmp.path(), "c.txt", "c");
    write(tmp.path(), ".gitkeep", "");
    std::fs::create_dir_all(tmp.path().join("sub")).unwrap();
    write(&tmp.path().join("sub"), "d.md", "d");
    std::fs::create_dir_all(tmp.path().join("dir.md")).unwrap();
    let names: Vec<String> = list(tmp.path()).unwrap().into_iter().map(|f| f.0).collect();
    assert_eq!(names, ["a.md", "b.md"]);
}

#[test]
fn code_escapes_both_literals() {
    let files = vec![(
        "q\"u\\ote.md".to_owned(),
        PathBuf::from("C:\\x\\q\"u\\ote.md"),
    )];
    assert_eq!(
        code(&files),
        "&[\n    (\"q\\\"u\\\\ote.md\", include_str!(\"C:\\\\x\\\\q\\\"u\\\\ote.md\")),\n]\n"
    );
    assert_eq!(code(&[]), "&[\n]\n");
}

#[test]
fn build_writes_the_slice_and_names_the_rerun_line_even_for_a_missing_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("r/assets/system-prompts");
    std::fs::create_dir_all(&dir).unwrap();
    write(&dir, "m.md", "made up");
    let manifest = tmp.path().join("r/crates/bot");
    let out = tmp.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let line = build(
        Some(manifest.display().to_string()),
        Some(out.display().to_string()),
    )
    .unwrap();
    assert!(line.starts_with("cargo:rerun-if-changed="), "{line}");
    assert!(line.ends_with("system-prompts"), "{line}");
    let text = std::fs::read_to_string(out.join(CODE_FILE)).unwrap();
    assert!(text.contains("(\"m.md\", include_str!("), "{text}");
    // A missing dir = the empty slice, the rerun line still printed.
    std::fs::remove_dir_all(&dir).unwrap();
    let line = build(
        Some(manifest.display().to_string()),
        Some(out.display().to_string()),
    )
    .unwrap();
    assert!(line.ends_with("system-prompts"), "{line}");
    assert_eq!(
        std::fs::read_to_string(out.join(CODE_FILE)).unwrap(),
        "&[\n]\n"
    );
    let unset = build(None, Some(out.display().to_string())).unwrap_err();
    assert_eq!(unset, "CARGO_MANIFEST_DIR and OUT_DIR must be set");
    let unwritable = build(
        Some(manifest.display().to_string()),
        Some(out.join("nope").display().to_string()),
    )
    .unwrap_err();
    assert!(unwritable.starts_with("cannot write "), "{unwritable}");
}

#[test]
fn names_cap_at_24_and_text_is_found_by_name() {
    assert_eq!(names_in(FILES), ["A.md", "B.md"]);
    assert_eq!(text_in(FILES, "B.md"), Some("text b"));
    assert_eq!(text_in(FILES, "C.md"), None);
    let owned: Vec<(String, String)> = (0..30)
        .map(|i| (format!("{i:02}.md"), "x".into()))
        .collect();
    let many: Vec<(&str, &str)> = owned
        .iter()
        .map(|(n, t)| (n.as_str(), t.as_str()))
        .collect();
    let names = names_in(&many);
    assert_eq!(names.len(), MAX_NAMES);
    assert_eq!(names[0], "00.md");
}

#[test]
fn a_stored_name_that_is_not_embedded_resolves_to_none() {
    assert_eq!(pick_in(FILES, "A.md").as_deref(), Some("A.md"));
    assert_eq!(pick_in(FILES, " A.md ").as_deref(), Some("A.md"));
    assert_eq!(pick_in(FILES, ""), None);
    assert_eq!(pick_in(FILES, "gone.md"), None);
}

#[test]
fn set_pick_writes_a_covered_key_and_the_resolver_reads_the_file_each_call() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, "[anvil]\nsystem_prompt = \"\"\nvision = true\n").unwrap();
    let settings = load(&config, |_| None).unwrap();
    assert_eq!(new_thread_pick_in(FILES, &settings), None);
    set_pick_in(FILES, &config, Some("B.md")).unwrap();
    // `Settings` was loaded before the write: the resolver still sees the new file.
    assert_eq!(
        new_thread_pick_in(FILES, &settings).as_deref(),
        Some("B.md")
    );
    let doc: toml::Table = std::fs::read_to_string(&config).unwrap().parse().unwrap();
    assert_eq!(doc["anvil"]["system_prompt"].as_str(), Some("B.md"));
    // The write touches only keys the runtime picks cover.
    for (section, value) in &doc {
        let Some(table) = value.as_table() else {
            continue;
        };
        let changed = table.get("system_prompt").is_some();
        assert!(
            !changed || picks::covers(section, "system_prompt"),
            "{section}"
        );
    }
    assert!(picks::covers("anvil", "system_prompt"));
    assert!(picks::covers("harness", "system_prompt"), "old spelling");
    set_pick_in(FILES, &config, None).unwrap();
    assert_eq!(new_thread_pick_in(FILES, &settings), None);
}

/// The dashboard reads the file alone (no `Settings`), the turn reads `Settings` + the file: both
/// give one answer, also for a name not embedded and for a file without the key.
#[test]
fn the_dashboard_reader_and_the_turn_reader_agree() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.toml");
    for text in [
        "[anvil]\nsystem_prompt = \"A.md\"\n",
        "[anvil]\nsystem_prompt = \"Gone.md\"\n",
        "[harness]\nsystem_prompt = \"B.md\"\n",
        "[anvil]\nvision = true\n",
    ] {
        std::fs::write(&config, text).unwrap();
        let settings = load(&config, |_| None).unwrap();
        assert_eq!(
            new_thread_pick_at_in(FILES, &config),
            new_thread_pick_in(FILES, &settings),
            "{text}"
        );
    }
    std::fs::write(&config, "[anvil]\nsystem_prompt = \"B.md\"\n").unwrap();
    assert_eq!(
        new_thread_pick_at_in(FILES, &config).as_deref(),
        Some("B.md")
    );
}

#[test]
fn set_pick_refuses_a_name_that_is_not_embedded_before_any_write() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.toml");
    let before = "[anvil]\nsystem_prompt = \"A.md\"\n";
    std::fs::write(&config, before).unwrap();
    let error = set_pick_in(FILES, &config, Some("gone.md")).unwrap_err();
    assert!(error.contains("gone.md"), "{error}");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
    // A config that cannot be written is an error too, not a panic.
    let error = set_pick_in(FILES, &tmp.path().join("missing/config.toml"), None).unwrap_err();
    assert!(!error.is_empty());
}

#[test]
fn the_pin_value_is_the_name_or_a_dash() {
    assert_eq!(pin_value(Some("A.md")), "A.md");
    assert_eq!(pin_value(None), NONE_PIN);
}

#[test]
fn turn_file_writes_the_text_for_an_embedded_pin_and_nothing_otherwise() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("s").join("system_prompt.md");
    assert_eq!(turn_file(FILES, "-", &path), None);
    assert_eq!(turn_file(FILES, "", &path), None);
    assert_eq!(turn_file(FILES, "gone.md", &path), None);
    assert!(!path.exists());
    assert_eq!(
        turn_file(FILES, "B.md", &path).as_deref(),
        Some(path.as_path())
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "text b");
    // Unchanged text is not rewritten; changed text is.
    assert!(turn_file(FILES, "B.md", &path).is_some());
    assert!(turn_file(FILES, "A.md", &path).is_some());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "text a");
    // A directory where the file goes: the write fails, no env.
    let blocked = tmp.path().join("blocked.md");
    std::fs::create_dir_all(&blocked).unwrap();
    assert_eq!(turn_file(FILES, "A.md", &blocked), None);
}
