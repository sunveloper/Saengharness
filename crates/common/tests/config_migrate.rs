//! `config::migrate`: old names renamed in place, everything else byte-identical.

use std::fs;
use std::path::Path;

use common::config::migrate;

fn migrate_text(text: &str) -> (String, Vec<String>) {
    migrate::migrate_text(Path::new("config.toml"), text).unwrap()
}

#[test]
fn renames_old_sections_and_keys_keeping_the_rest() {
    let old = r#"# Saengharness settings
DISCORD_BOT_TOKEN = ""  # fake
HARNESS_FOO = "x"

[harness]
# which port
port = 37777   # trailing comment

[azdo]
backend = "claude"
"#;
    let new = r#"# Saengharness settings
DISCORD_BOT_TOKEN = ""  # fake
ANVIL_FOO = "x"

[anvil]
# which port
port = 37777   # trailing comment

[azdo]
backend = "claude"
"#;
    let (migrated, lines) = migrate_text(old);
    assert_eq!(migrated, new);
    assert_eq!(
        lines,
        [
            "config.toml: HARNESS_FOO -> ANVIL_FOO",
            "config.toml: [harness] -> [anvil]",
        ]
    );
}

#[test]
fn renames_an_inline_old_section() {
    let (migrated, lines) = migrate_text("harness = { port = 37777 }\n");
    assert_eq!(migrated, "anvil = { port = 37777 }\n");
    assert_eq!(lines, ["config.toml: [harness] -> [anvil]"]);
}

#[test]
fn conflicts_and_by_hand_names_are_left_alone() {
    let cases: [(&str, &[&str]); 3] = [
        (
            "HARNESS_FOO = \"old\"\nANVIL_FOO = \"new\"\nANVIL_MODEL = \"top\"\n\n\
             [harness]\nmodel = \"x\"\n",
            &[
                "config.toml: conflict: HARNESS_FOO and ANVIL_FOO are both set — left both",
                "config.toml: conflict: [harness] model and ANVIL_MODEL are both set — left both",
            ],
        ),
        (
            "harness.port = 1\n\n[anvil]\nhost = \"h\"\n",
            &["config.toml: conflict: [harness] and [anvil] are both set — left both"],
        ),
        (
            "harness.port = 1\n",
            &["config.toml: [harness] port reads as ANVIL_PORT — rename it by hand"],
        ),
    ];
    for (text, expected) in cases {
        let (migrated, lines) = migrate_text(text);
        assert_eq!(migrated, text);
        assert_eq!(lines, expected);
    }
}

#[test]
fn nothing_to_migrate_leaves_the_text_byte_identical() {
    let example = include_str!("../../../config.example.toml");
    let text = "# c\nDISCORD_BOT_TOKEN = \"\"\n\n[saengharness]\nbackend = \"harness\" # c\n";
    for text in [example, text] {
        let (migrated, lines) = migrate_text(text);
        assert_eq!(migrated, text);
        assert!(lines.is_empty(), "{lines:?}");
    }
}

#[test]
fn bom_and_crlf_survive() {
    let (migrated, lines) = migrate_text("\u{feff}# c\r\n[harness]\r\nport = 1\r\n");
    assert_eq!(migrated, "\u{feff}# c\r\n[anvil]\r\nport = 1\r\n");
    assert_eq!(lines.len(), 1, "{lines:?}");
}

#[test]
fn a_result_that_would_load_differently_is_refused() {
    // Two old headers differing in case would both become [anvil]: a duplicate table.
    let text = "[harness]\na = 1\n\n[HARNESS]\nb = 2\n";
    let err = migrate::migrate_text(Path::new("config.toml"), text)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "config.toml: cannot migrate — the result would load differently; edit it by hand"
    );
}

#[test]
fn broken_file_is_an_error_with_its_line() {
    let err = migrate::migrate_text(Path::new("config.toml"), "# c\n[memory\n")
        .unwrap_err()
        .to_string();
    assert!(err.starts_with("config.toml: "), "{err}");
    assert!(err.contains("line 2"), "{err}");
}

#[test]
fn a_leftover_local_file_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let local = dir.path().join("config.local.toml");
    fs::write(&cfg, "[harness]\nport = 1\n").unwrap();
    fs::write(&local, "[memory\n").unwrap();
    let lines = migrate::run(&cfg, false).unwrap();
    assert_eq!(lines, [format!("{}: [harness] -> [anvil]", cfg.display())]);
    assert_eq!(fs::read_to_string(&cfg).unwrap(), "[anvil]\nport = 1\n");
    assert_eq!(fs::read_to_string(&local).unwrap(), "[memory\n");
}

/// The example is public: personal values (e-mail addresses, Discord ids) stay blank in it.
#[test]
fn the_example_names_no_person() {
    let example = include_str!("../../../config.example.toml");
    let personal = regex::Regex::new(r"[\w.+-]+@[\w-]+\.\w+|\b\d{17,20}\b").unwrap();
    let found: Vec<_> = personal.find_iter(example).map(|m| m.as_str()).collect();
    assert!(found.is_empty(), "{found:?}");
}
