//! Settings file: flattening one TOML file to env-style
//! names.

use std::path::{Path, PathBuf};

use common::config::file::{self, float_text, to_env_string};

fn write(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(&path, text).unwrap();
    path
}

fn load(text: &str) -> Vec<(String, String)> {
    let dir = tempfile::tempdir().unwrap();
    let entries = file::load(&write(dir.path(), text)).unwrap();
    entries.into_iter().map(|e| (e.name, e.value)).collect()
}

fn load_err(text: &str) -> (PathBuf, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), text);
    let err = file::load(&path).unwrap_err().to_string();
    (path, err)
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn value(toml_text: &str) -> toml::Value {
    toml_text
        .parse::<toml::Table>()
        .unwrap()
        .remove("x")
        .unwrap()
}

#[test]
fn flatten_sections_and_top_level() {
    let flat = load(
        "DISCORD_BOT_TOKEN = \"x\"\n\n[azdo]\npat = \"x\"\norg = \"y\"\n\n[saengharness]\ndata_dir = \"d\"\n",
    );
    assert_eq!(
        flat,
        pairs(&[
            ("DISCORD_BOT_TOKEN", "x"),
            ("AZDO_PAT", "x"),
            ("AZDO_ORG", "y"),
            ("SAENGHARNESS_DATA_DIR", "d"),
        ])
    );
}

#[test]
fn bool_int_float_array_conversion() {
    let flat = load(
        "debug = true\nverify_off = false\nretries = 3\nnegative = -7\nratio = 1.5\n\
         steps = [\"merge\", \"prune\"]\nmixed = [1, true, \"x\"]\n",
    );
    assert_eq!(
        flat,
        pairs(&[
            ("DEBUG", "true"),
            ("VERIFY_OFF", "false"),
            ("RETRIES", "3"),
            ("NEGATIVE", "-7"),
            ("RATIO", "1.5"),
            ("STEPS", "merge,prune"),
            ("MIXED", "1,true,x"),
        ])
    );
}

#[test]
fn bool_before_int() {
    assert_eq!(to_env_string(&toml::Value::Boolean(true)).unwrap(), "true");
    assert_eq!(
        to_env_string(&toml::Value::Boolean(false)).unwrap(),
        "false"
    );
}

#[test]
fn datetime_isoformat() {
    let flat = load(
        "when = 1979-05-27T07:32:00\nday = 1979-05-27\nat = 07:32:00\n\
         zoned = 1979-05-27T00:32:00.5-07:00\nutc = 1979-05-27T07:32:00Z\n",
    );
    assert_eq!(
        flat,
        pairs(&[
            ("WHEN", "1979-05-27T07:32:00"),
            ("DAY", "1979-05-27"),
            ("AT", "07:32:00"),
            ("ZONED", "1979-05-27T00:32:00.500000-07:00"),
            ("UTC", "1979-05-27T07:32:00+00:00"),
        ])
    );
}

#[test]
fn array_of_non_scalars_rejected() {
    // A `[None]` list has no TOML form. Type names are `str`, `int`, `list`, `dict`.
    for (bad, kind) in [
        ("x = [{ a = 1 }]", "dict"),
        ("x = [[1, 2]]", "list"),
        ("x = [1979-05-27T07:32:00]", "datetime"),
        ("x = [1979-05-27]", "date"),
        ("x = [07:32:00]", "time"),
    ] {
        assert_eq!(
            to_env_string(&value(bad)).unwrap_err(),
            format!("list values may only hold str/int/float/bool, got {kind}")
        );
    }
    assert_eq!(
        to_env_string(&value("x = { a = 1 }")).unwrap_err(),
        "unsupported settings value type dict"
    );
}

#[test]
fn nested_table_rejected() {
    for text in ["[a]\nb = { c = 1 }\n", "[a.b]\nc = 1\n"] {
        let (path, msg) = load_err(text);
        assert!(msg.contains(&path.display().to_string()), "{msg}");
        assert!(msg.contains("[a] 'b' is a table"), "{msg}");
    }
}

#[test]
fn array_of_tables_rejected() {
    let (path, msg) = load_err("[[a]]\nb = 1\n");
    assert!(msg.contains(&path.display().to_string()), "{msg}");
    assert!(
        msg.contains("top-level key 'a' is an array of tables"),
        "{msg}"
    );

    let (_, msg) = load_err("[a]\n[[a.b]]\nc = 1\n");
    assert!(msg.contains("[a] 'b' is an array of tables"), "{msg}");
}

#[test]
fn duplicate_flattened_name_rejected() {
    let (path, msg) = load_err("AZDO_PAT = \"top\"\n\n[azdo]\npat = \"section\"\n");
    assert_eq!(
        msg,
        format!(
            "{}: AZDO_PAT is defined twice — by top-level key 'AZDO_PAT' and by [azdo] 'pat'",
            path.display()
        )
    );
}

#[test]
fn syntax_error_carries_path_and_line() {
    let (path, msg) = load_err("ok = 1\nthis is not toml =\n");
    assert!(msg.starts_with(&format!("{}: ", path.display())), "{msg}");
    assert!(msg.contains("(at line 2, column "), "{msg}");
    assert!(!msg.contains('\n'), "one line: {msg}");
}

#[test]
fn leading_bom_is_ignored() {
    let flat = load("\u{feff}A = \"1\"\r\n[b]\r\nc = 2\r\n");
    assert_eq!(flat, pairs(&[("A", "1"), ("B_C", "2")]));
}

#[test]
fn float_text_keeps_a_decimal_point() {
    let cases = [
        (1.5, "1.5"),
        (3.0, "3.0"),
        (-0.0, "-0.0"),
        (0.0001, "0.0001"),
        (0.00001, "1e-05"),
        (1e15, "1000000000000000.0"),
        (1e16, "1e+16"),
        (1.5e300, "1.5e+300"),
        (f64::INFINITY, "inf"),
        (f64::NEG_INFINITY, "-inf"),
        (f64::NAN, "nan"),
    ];
    for (f, text) in cases {
        assert_eq!(float_text(f), text, "{f:?}");
    }
}
