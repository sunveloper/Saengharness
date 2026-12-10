use memory::obs::{MARKER_FORMAT, Obs, take_obs};

fn valid(text: &str) -> memory::obs::ObsFields {
    match take_obs(text).1 {
        Obs::Valid(f) => f,
        other => panic!("expected Valid, got {other:?}"),
    }
}

#[test]
fn valid_marker_parsed_and_stripped() {
    let text = "Done.\nSAENGHARNESS_OBS {\"title\":\"Fix x\",\"type\":\"bugfix\",\"summary\":\"Fixed x\",\"facts\":[\"a\"],\"files\":[\"src/a.rs\"]}";
    let (clean, obs) = take_obs(text);
    assert_eq!(clean, "Done.");
    let Obs::Valid(f) = obs else { panic!() };
    assert_eq!(f.title, "Fix x");
    assert_eq!(f.obs_type, "bugfix");
    assert_eq!(f.summary, "Fixed x");
    assert_eq!(f.facts, ["a"]);
    assert_eq!(f.files, ["src/a.rs"]);
}

#[test]
fn missing_marker_leaves_text() {
    assert_eq!(take_obs("just chat"), ("just chat".into(), Obs::Missing));
}

#[test]
fn invalid_json_is_invalid_and_stripped() {
    let (clean, obs) = take_obs("ok\nSAENGHARNESS_OBS not json");
    assert_eq!(clean, "ok");
    assert!(matches!(obs, Obs::Invalid(_)));
}

#[test]
fn missing_title_or_summary_is_invalid() {
    let (_, a) = take_obs("SAENGHARNESS_OBS {\"summary\":\"s\"}");
    assert!(matches!(a, Obs::Invalid(r) if r.contains("title")));
    let (_, b) = take_obs("SAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"  \"}");
    assert!(matches!(b, Obs::Invalid(r) if r.contains("summary")));
}

#[test]
fn unknown_type_becomes_change() {
    let f = valid("SAENGHARNESS_OBS {\"title\":\"t\",\"type\":\"weird\",\"summary\":\"s\"}");
    assert_eq!(f.obs_type, "change");
    let g = valid("SAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"s\"}");
    assert_eq!(g.obs_type, "change");
}

#[test]
fn overlong_fields_cut_in_chars() {
    let long = "é".repeat(500);
    let files: Vec<String> = (0..30).map(|i| format!("f{i}")).collect();
    let facts: Vec<String> = (0..9).map(|i| format!("k{i}")).collect();
    let json = serde_json::json!({"title": long, "summary": long, "facts": facts, "files": files});
    let f = valid(&format!("SAENGHARNESS_OBS {json}"));
    assert_eq!(f.title.chars().count(), 80);
    assert_eq!(f.summary.chars().count(), 400);
    assert_eq!(f.facts.len(), 5);
    assert_eq!(f.files.len(), 20);
}

#[test]
fn last_marker_line_wins() {
    let f = valid(
        "SAENGHARNESS_OBS {\"title\":\"one\",\"summary\":\"s\"}\nSAENGHARNESS_OBS {\"title\":\"two\",\"summary\":\"s\"}",
    );
    assert_eq!(f.title, "two");
}

#[test]
fn private_spans_stripped() {
    let f =
        valid("SAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"a <private>secret</private>b\"}");
    assert!(!f.summary.contains("secret"), "{}", f.summary);
}

#[test]
fn prose_naming_marker_not_taken() {
    let text = "I will end with SAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"s\"} later";
    assert_eq!(take_obs(text), (text.into(), Obs::Missing));
}

#[test]
fn format_names_marker() {
    assert!(MARKER_FORMAT.contains("SAENGHARNESS_OBS {"));
}
