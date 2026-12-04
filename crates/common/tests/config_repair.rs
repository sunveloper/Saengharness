//! Config repair: add missing keys, never touch the rest.

use std::fs;
use std::path::{Path, PathBuf};

use common::config::repair::{self, Embedded};

const DEFAULTS: &str =
    "TOP = \"d\"\n\n[azdo]\npat = \"\"\nmax = 2\n\n[new]\nitems = [\n  \"a\",\n  \"b\",\n]\n";

fn example(defaults: &str) -> Embedded<'_> {
    Embedded {
        config: None,
        example: defaults,
    }
}

fn repair_raw(dir: &Path, raw: &[u8], defaults: &str) -> (Result<Vec<String>, String>, PathBuf) {
    let cfg = dir.join("config.toml");
    fs::write(&cfg, raw).unwrap();
    let added = repair::repair(&cfg, &example(defaults), "00").map_err(|e| e.to_string());
    (added, cfg)
}

fn parse(path: &Path) -> toml::Table {
    fs::read_to_string(path).unwrap().parse().unwrap()
}

fn backups(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("config.toml.bak-"))
        .collect();
    names.sort();
    names
}

#[test]
fn default_provider_and_profile_sections_are_added_like_any_section() {
    let dir = tempfile::tempdir().unwrap();
    let defaults =
        "[provider_a]\nbase_url = \"http://a\"\n[profile_a]\nmodel = \"m\"\n[provider]\nx = 1\n";
    let raw = "[provider_a]\nbase_url = \"http://mine\"\n";
    let (added, cfg) = repair_raw(dir.path(), raw.as_bytes(), defaults);
    assert_eq!(added.unwrap(), ["profile_a.model", "provider.x"]);
    let text = fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("http://mine") && !text.contains("http://a"),
        "{text}"
    );
}

#[test]
fn an_embedded_config_pair_never_comes_back_only_the_example_pair() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "").unwrap();
    let embedded = Embedded {
        config: Some("[provider_mine]\nbase_url = \"http://mine\"\napi_key = \"secret\"\n"),
        example: "[provider_a]\nbase_url = \"http://a\"\n",
    };
    let added = repair::repair(&cfg, &embedded, "00").unwrap();
    assert_eq!(added, ["provider_a.base_url"]);
    assert!(!fs::read_to_string(&cfg).unwrap().contains("mine"));
}

/// Owner 2026-11-11: `[provider_*]` / `[profile_*] name` reaches an installed `config.toml` by
/// repair — the example's key is added to the section the file already holds, its values kept.
#[test]
fn a_pair_section_gains_the_example_name_key_and_keeps_its_values() {
    let dir = tempfile::tempdir().unwrap();
    let user = "[provider_zai]\nbase_url = \"http://z\"\napi_key = \"sk-1\"\n";
    let example =
        "[provider_zai]\nname = \"Z.ai\"\nbase_url = \"http://example\"\napi_key = \"\"\n";
    let (added, cfg) = repair_raw(dir.path(), user.as_bytes(), example);
    assert_eq!(added.unwrap(), ["provider_zai.name"]);
    let text = fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("name = \"Z.ai\"") && text.contains("api_key = \"sk-1\""),
        "{text}"
    );
}

/// Sub-agent model selection W1: an older owner profile named like an example one gains the
/// example's `tier`; an owner-only profile never gets one.
#[test]
fn an_example_named_profile_gains_tier_an_owner_only_profile_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let user = "[provider_cc]\r\nbase_url = \"http://c\"\r\n\r\n[profile_cc_sonnet]\r\nprovider = \"cc\"\r\nmodel = \"mine\"\r\n\r\n[profile_mine]\r\nprovider = \"cc\"\r\nmodel = \"x\"\r\n";
    let example = "[provider_cc]\nbase_url = \"http://c\"\n\n[profile_cc_sonnet]\nprovider = \"cc\"\nmodel = \"claude-sonnet-5-5\"\ntier = 2\n";
    let (added, cfg) = repair_raw(dir.path(), user.as_bytes(), example);
    assert_eq!(added.unwrap(), ["profile_cc_sonnet.tier"]);
    let table = parse(&cfg);
    assert_eq!(table["profile_cc_sonnet"]["tier"].as_integer(), Some(2));
    assert_eq!(table["profile_cc_sonnet"]["model"].as_str(), Some("mine"));
    assert!(table["profile_mine"].get("tier").is_none());
}

#[test]
fn adds_missing_keys_and_sections_without_touching_user_values() {
    let dir = tempfile::tempdir().unwrap();
    let user = "TOP = \"mine\"\n# keep me\n[azdo]\npat = \"secret\"\n";
    let (added, cfg) = repair_raw(dir.path(), user.as_bytes(), DEFAULTS);
    assert_eq!(added.unwrap(), ["azdo.max", "new.items"]);
    // Line-level repair text: multi-line array copied whole.
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "TOP = \"mine\"\n# keep me\n[azdo]\npat = \"secret\"\nmax = 2\n\n\
         [new]\nitems = [\n  \"a\",\n  \"b\",\n]\n"
    );
}

#[test]
fn missing_top_level_key_lands_before_the_first_section() {
    let dir = tempfile::tempdir().unwrap();
    let user = "[azdo]\npat = \"x\"\nmax = 5\n[new]\nitems = []\n";
    let (added, cfg) = repair_raw(dir.path(), user.as_bytes(), DEFAULTS);
    assert_eq!(added.unwrap(), ["TOP"]);
    let data = parse(&cfg);
    // Appended at the end it would read as azdo.TOP.
    assert_eq!(data["TOP"].as_str(), Some("d"));
    assert!(data["new"].get("TOP").is_none());
}

#[test]
fn complete_file_is_left_byte_identical_and_makes_no_backup() {
    let dir = tempfile::tempdir().unwrap();
    let user = DEFAULTS.replace("\"d\"", "\"x\"");
    let (added, cfg) = repair_raw(dir.path(), user.as_bytes(), DEFAULTS);
    assert!(added.unwrap().is_empty());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), user);
    assert!(backups(dir.path()).is_empty());
}

#[test]
fn bom_and_crlf_survive() {
    let dir = tempfile::tempdir().unwrap();
    let raw = b"\xef\xbb\xbfTOP = \"x\"\r\n[azdo]\r\npat = \"\"\r\n";
    let (added, cfg) = repair_raw(dir.path(), raw, DEFAULTS);
    assert_eq!(added.unwrap(), ["azdo.max", "new.items"]);
    let out = fs::read(&cfg).unwrap();
    assert!(out.starts_with(b"\xef\xbb\xbf"));
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("\r\n"));
    assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");
}

#[test]
fn backup_is_byte_identical_and_only_five_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let user = "TOP = \"x\"\n";
    for i in 0..7 {
        fs::write(&cfg, user).unwrap();
        let stamp = format!("{i:02}");
        repair::repair(&cfg, &example("TOP = \"d\"\nOTHER = 1\n"), &stamp).unwrap();
    }
    let names = backups(dir.path());
    let kept: Vec<String> = (2..7).map(|i| format!("config.toml.bak-{i:02}")).collect();
    assert_eq!(names, kept);
    let newest = fs::read_to_string(dir.path().join(names.last().unwrap())).unwrap();
    assert_eq!(newest, user);
}

#[test]
fn broken_user_file_is_never_auto_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let (added, cfg) = repair_raw(dir.path(), b"this is not toml =\n", DEFAULTS);
    let err = added.unwrap_err();
    assert!(err.contains("config.toml"), "{err}");
    assert!(err.contains("line 1"), "{err}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), "this is not toml =\n");
    assert!(backups(dir.path()).is_empty());
}

#[test]
fn broken_defaults_fail_before_any_write() {
    let dir = tempfile::tempdir().unwrap();
    let (added, cfg) = repair_raw(dir.path(), b"TOP = \"x\"\n", "bad =\n");
    let err = added.unwrap_err();
    assert!(err.contains("config.example.toml"), "{err}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), "TOP = \"x\"\n");
    assert!(backups(dir.path()).is_empty());
}

/// Adapted: `build.rs` embeds the repo files as they are (no build-time repair, no repo
/// write); the runtime repair reads both, embedded config first.
#[test]
fn build_embeds_repaired_config_or_the_example() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let embedded = repair::embedded();
    let example = fs::read_to_string(root.join("config.example.toml")).unwrap();
    assert!(embedded.example == example, "embedded example differs");
    assert_eq!(
        embedded.config.is_some(),
        root.join("config.toml").is_file()
    );
}

#[test]
fn embedded_config_values_first_then_example() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "C = 1\n").unwrap();
    let embedded = Embedded {
        config: Some("A = \"cfg\"\n[s]\nx = \"cfg\"\n"),
        example: "A = \"ex\"\nB = \"ex\"\n[s]\nx = \"ex\"\ny = \"ex\"\n",
    };
    let added = repair::repair(&cfg, &embedded, "00").unwrap();
    assert_eq!(added, ["A", "s.x", "B", "s.y"]);
    let data = parse(&cfg);
    assert_eq!(data["A"].as_str(), Some("cfg"));
    assert_eq!(data["B"].as_str(), Some("ex"));
    assert_eq!(data["s"]["x"].as_str(), Some("cfg"));
    assert_eq!(data["s"]["y"].as_str(), Some("ex"));
}

#[test]
fn key_where_a_section_is_expected_fails_before_any_write() {
    let dir = tempfile::tempdir().unwrap();
    let (added, cfg) = repair_raw(dir.path(), b"azdo = \"flat\"\n", DEFAULTS);
    let err = added.unwrap_err();
    assert!(err.contains("azdo is not a section"), "{err}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), "azdo = \"flat\"\n");
}

#[test]
fn retired_names_are_never_added_back() {
    let dir = tempfile::tempdir().unwrap();
    let retired: String = common::config::legacy::RETIRED
        .iter()
        .chain(&common::config::legacy::RETIRED_SUB_AGENT)
        .map(|name| {
            format!(
                "{} = \"x\"\n",
                name.split_once('_').unwrap().1.to_lowercase()
            )
        })
        .collect();
    let flat = common::config::legacy::RETIRED_DEEPSEEK;
    let defaults = format!("{flat} = \"x\"\nother = 1\n\n[anvil]\n{retired}vision = true\n");
    let (added, cfg) = repair_raw(dir.path(), b"[anvil]\n", &defaults);
    assert_eq!(added.unwrap(), ["other", "anvil.vision"]);
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "other = 1\n[anvil]\nvision = true\n"
    );
    // Under the old `[harness]` header too: the legacy alias names still read there, and the header
    // is renamed with them.
    let (added, _) = repair_raw(
        dir.path(),
        format!("[harness]\n{retired}").as_bytes(),
        &defaults,
    );
    assert_eq!(
        added.unwrap(),
        ["[harness] -> [anvil]", "other", "anvil.vision"]
    );
}

/// `!lead` deleted (owner 2026-12-04): a defaults text that still holds the four retired lead
/// settings never adds them; a `[lead]` table already in the user's file stays as written.
#[test]
fn retired_lead_settings_are_never_added_back() {
    let dir = tempfile::tempdir().unwrap();
    let defaults = "[lead]\nworktrees = false\ngoldfish_max = 3\nreview_rounds = 2\n\n[saengharness]\nsub_failure_cap = 2\nthread_token_cap = 0\n";
    let (added, cfg) = repair_raw(dir.path(), b"[saengharness]\n", defaults);
    assert_eq!(added.unwrap(), ["saengharness.thread_token_cap"]);
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "[saengharness]\nthread_token_cap = 0\n"
    );
    let mine =
        "[lead]\nworktrees = true\n\n[saengharness]\nsub_failure_cap = 5\nthread_token_cap = 1\n";
    let (added, cfg) = repair_raw(dir.path(), mine.as_bytes(), defaults);
    assert!(added.unwrap().is_empty());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), mine);
}

/// Anvil rename (owner 2026-11-05): repair renames the old `[harness]` header to `[anvil]` in
/// place (values, comments, order and endings kept; one backup), then adds what is missing. A
/// second run changes nothing.
#[test]
fn the_old_harness_section_is_renamed_anvil_in_place_once() {
    let dir = tempfile::tempdir().unwrap();
    let raw = "\u{feff}TOP = \"x\"\r\n\r\n# my anvil\r\n[harness]  # mine\r\ndefault_profile = \"cc\" # pick\r\nmodel = \"\"\r\n\r\n[azdo]\r\npat = \"p\"\r\n";
    let defaults = "TOP = \"d\"\n\n[anvil]\ndefault_profile = \"\"\nmodel = \"\"\nvision = true\n\n[azdo]\npat = \"\"\n";
    let (added, cfg) = repair_raw(dir.path(), raw.as_bytes(), defaults);
    assert_eq!(added.unwrap(), ["[harness] -> [anvil]", "anvil.vision"]);
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "\u{feff}TOP = \"x\"\r\n\r\n# my anvil\r\n[anvil]  # mine\r\ndefault_profile = \"cc\" # pick\r\nmodel = \"\"\r\nvision = true\r\n\r\n[azdo]\r\npat = \"p\"\r\n"
    );
    assert_eq!(backups(dir.path()).len(), 1);
    let again = repair::repair(&cfg, &example(defaults), "01").unwrap();
    assert!(again.is_empty(), "{again:?}");
    assert_eq!(backups(dir.path()).len(), 1);
}

/// A file holding both `[harness]` and `[anvil]` is left as it is (the loader reads `[anvil]`
/// first).
#[test]
fn a_clash_or_a_dotted_old_name_is_left_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let defaults = "[anvil]\nmodel = \"\"\n";
    let clash = "[harness]\nmodel = \"old\"\n\n[anvil]\nmodel = \"new\"\n";
    let (added, cfg) = repair_raw(dir.path(), clash.as_bytes(), defaults);
    assert!(added.unwrap().is_empty());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), clash);
    // A flat top-level `HARNESS_X` is renamed; a dotted `harness.x` repeats the old name per line,
    // so it stays as written (as `config migrate` leaves it) and still reads as `[anvil] x`.
    let flat = "HARNESS_MODEL = \"m\"\nharness.vision = false\n";
    let (added, cfg) = repair_raw(
        dir.path(),
        flat.as_bytes(),
        "[anvil]\nmodel = \"\"\nvision = true\n",
    );
    assert_eq!(added.unwrap(), ["HARNESS_MODEL -> ANVIL_MODEL"]);
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "ANVIL_MODEL = \"m\"\nharness.vision = false\n"
    );
}

/// A new section is appended after the file's closing comments.
#[test]
fn new_section_goes_after_trailing_comments() {
    let dir = tempfile::tempdir().unwrap();
    let user = "TOP = \"x\"\n[azdo]\npat = \"x\"\nmax = 1\n# [old]\n# foo = 1\n";
    let (added, cfg) = repair_raw(dir.path(), user.as_bytes(), DEFAULTS);
    assert_eq!(added.unwrap(), ["new.items"]);
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        format!("{user}\n[new]\nitems = [\n  \"a\",\n  \"b\",\n]\n")
    );
}

#[test]
fn backup_stamp_is_utc_date_and_time() {
    assert_eq!(repair::stamp(0), "19700101-000000");
    assert_eq!(repair::stamp(951_782_400), "20000229-000000");
    assert_eq!(repair::stamp(1_700_000_000), "20231114-221320");
}
