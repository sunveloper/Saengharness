//! `skill_hint`: owner-turn trigger, ranking and the `[Skill hint]` block
//! (docs/skill-hint.md, docs/designs/skill-import-and-hint.md B).

use bot::dispatch::TurnKind;
use bot::skill_hint::{self, Ask};

fn lib(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(n, d)| ((*n).to_owned(), (*d).to_owned()))
        .collect()
}

fn ask(query: &str, find: bool) -> Option<Ask> {
    Some(Ask {
        query: query.to_owned(),
        find,
    })
}

#[test]
fn trigger_thai_forms() {
    assert_eq!(skill_hint::trigger("ใช้สกิล expo-ui"), ask("expo-ui", false));
    assert_eq!(
        skill_hint::trigger("ช่วย หาสกิล react performance\nแล้วทำต่อ"),
        ask("react performance", true)
    );
    assert_eq!(skill_hint::trigger("ใช้ทักษะ oil-ui"), ask("oil-ui", false));
    assert_eq!(skill_hint::trigger("หาทักษะ deploy"), ask("deploy", true));
    assert_eq!(
        skill_hint::trigger("ใช้ skill `oil-ui`"),
        ask("oil-ui", false)
    );
    assert_eq!(skill_hint::trigger("หา Skill deploy"), ask("deploy", true));
}

#[test]
fn trigger_english_forms() {
    assert_eq!(
        skill_hint::trigger("Please use the skill oil-ui now"),
        ask("oil-ui now", false)
    );
    assert_eq!(
        skill_hint::trigger("USE SKILL: expo-ui"),
        ask("expo-ui", false)
    );
    assert_eq!(
        skill_hint::trigger("find a skill for react"),
        ask("for react", true)
    );
    assert_eq!(
        skill_hint::trigger("search skills deploy"),
        ask("deploy", true)
    );
    assert_eq!(skill_hint::trigger("hello there"), None);
    assert_eq!(skill_hint::trigger("reuse skill x"), None);
}

#[test]
fn rank_exact_folded_then_overlap() {
    let skills = lib(&[
        ("oil-ui", "Design web pages"),
        ("react-perf", "React performance tips"),
        ("ui-kit", "react ui components"),
    ]);
    let ranked = skill_hint::rank("oil ui", &skills);
    assert_eq!(ranked[0].0, "oil-ui");
    // name hit x3 + description hit x1 beats a description-only hit; ties by name.
    let ranked = skill_hint::rank("react", &skills);
    let names: Vec<&str> = ranked.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["react-perf", "ui-kit"]);
    assert!(skill_hint::rank("zzz", &skills).is_empty());
}

#[test]
fn exact_match_anvil_call() {
    let skills = lib(&[("oil-ui", "Design web pages"), ("other", "x")]);
    let hint = skill_hint::for_turn(TurnKind::Owner, "ใช้สกิล oil-ui", &skills, "anvil").unwrap();
    assert_eq!(
        hint.text,
        "[Skill hint] The owner asked for skill `oil-ui`. Load it first: skill {\"name\": \"oil-ui\"}."
    );
    assert!(hint.exact);
    assert_eq!(hint.matched, 1);
}

#[test]
fn exact_match_claude_call() {
    let skills = lib(&[("oil-ui", "Design web pages")]);
    let hint =
        skill_hint::for_turn(TurnKind::Owner, "use skill oil-ui", &skills, "claude").unwrap();
    assert_eq!(
        hint.text,
        "[Skill hint] The owner asked for skill `oil-ui`. Load it first: the Skill tool with skill \"oil-ui\"."
    );
}

#[test]
fn fuzzy_lists_top_five() {
    let long = "react ".repeat(40);
    let skills = lib(&[
        ("react-a", "a"),
        ("react-b", "b"),
        ("react-c", "c"),
        ("react-d", "d"),
        ("react-e", long.trim()),
        ("react-f", "f"),
        ("vue", "not it"),
    ]);
    let hint = skill_hint::for_turn(TurnKind::Owner, "หาสกิล react", &skills, "anvil").unwrap();
    assert!(!hint.exact);
    assert_eq!(hint.matched, 6);
    let lines: Vec<&str> = hint.text.lines().collect();
    assert_eq!(lines[0], "[Skill hint] Local skills matching `react`:");
    // react-e ranks first: its description also holds the token.
    assert!(
        lines[1].starts_with("- react-e: react react"),
        "{}",
        lines[1]
    );
    assert!(lines[1].chars().count() <= "- react-e: ".len() + 120);
    assert_eq!(
        &lines[2..6],
        [
            "- react-a: a",
            "- react-b: b",
            "- react-c: c",
            "- react-d: d"
        ]
    );
    assert_eq!(
        lines[6],
        "Load the best fit now with skill {\"name\": \"<name>\"} before answering; only if none of these fits the request, say so and continue without one."
    );
    assert_eq!(lines.len(), 7);
}

#[test]
fn no_match_names_the_query() {
    let skills = lib(&[("oil-ui", "Design web pages")]);
    let hint =
        skill_hint::for_turn(TurnKind::Owner, "find skill kubernetes", &skills, "claude").unwrap();
    assert_eq!(
        hint.text,
        "[Skill hint] No local skill matches `kubernetes`; list them with the skill tool or `!skills`."
    );
    assert_eq!(hint.matched, 0);
}

#[test]
fn drafts_and_role_skills_excluded() {
    let skills = lib(&[
        ("role-coder", "coder role"),
        ("specialty-db", "coder db"),
        ("coder-draft", "coder ⏳ draft"),
    ]);
    let hint = skill_hint::for_turn(TurnKind::Owner, "use skill coder", &skills, "anvil").unwrap();
    assert_eq!(hint.matched, 0);
}

#[test]
fn transcript_strips_the_hint() {
    let skills = lib(&[("react-a", "a"), ("react-b", "b")]);
    let owner = "หาสกิล react\nthen fix the page";
    let hint = skill_hint::for_turn(TurnKind::Owner, owner, &skills, "anvil").unwrap();
    // As `Jobs` builds it: hint, blank line, owner text; folded new-thread rules wrap outside.
    let prompt = format!("{}\n\n{owner}", hint.text);
    assert_eq!(
        bot::session::transcript::strip_injected_blocks(&prompt),
        owner
    );
    let folded = bot::clear::folded_rules_text(&["rule one".to_owned()]).unwrap();
    let prompt = format!("{folded}{prompt}");
    assert_eq!(
        bot::session::transcript::strip_injected_blocks(&prompt),
        owner
    );
}

#[test]
fn no_hint_off_owner_turn_or_unknown_backend_or_no_trigger() {
    let skills = lib(&[("oil-ui", "Design web pages")]);
    assert!(skill_hint::for_turn(TurnKind::Bot, "use skill oil-ui", &skills, "anvil").is_none());
    assert!(
        skill_hint::for_turn(TurnKind::GoalLoop, "use skill oil-ui", &skills, "claude").is_none()
    );
    assert!(skill_hint::for_turn(TurnKind::Owner, "use skill oil-ui", &skills, "agy").is_none());
    assert!(skill_hint::for_turn(TurnKind::Owner, "fix the bug", &skills, "anvil").is_none());
    // A bare trigger with no query gets no hint.
    assert!(skill_hint::for_turn(TurnKind::Owner, "ใช้สกิล", &skills, "anvil").is_none());
}
