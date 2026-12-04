//! Scoped owner preferences (M6.5).
//!
//! A judgment valid in one scope is not a global rule: every preference carries a scope, recall
//! filters by it, and nothing here is ever an authority source.

use bot::preference::{
    self, BLOCK_MAX_CHARS, MARKER, PREF_CONTRACT, PrefError, Preferences, RECALL_MAX,
    RULE_MAX_CHARS, Scope, Source, Status,
};
use tempfile::TempDir;
use twilight_model::channel::message::Component;

const REPO: &str = "git:github.com/acme/app";
const OTHER: &str = "git:github.com/acme/other";
const DAY: i64 = 86_400;
const NOW: i64 = 1_000;

fn store() -> (TempDir, Preferences) {
    let tmp = TempDir::new().unwrap();
    let prefs = Preferences::open(&tmp.path().join("saengharness.db")).unwrap();
    (tmp, prefs)
}

fn repo(key: &str) -> Scope {
    Scope::Repo {
        repo_key: key.into(),
    }
}

fn rules(found: &[preference::Preference]) -> Vec<String> {
    found.iter().map(|p| p.rule.clone()).collect()
}

// ── the store ─────────────────────────────────────────────────────

#[test]
fn add_and_read_back() {
    let (_tmp, p) = store();
    let source = Source {
        channel_id: 7,
        message_id: Some(1),
    };
    let pref = p
        .add(
            "never run the full suite unasked",
            repo(REPO),
            Some(source),
            None,
            NOW,
        )
        .unwrap();
    assert_eq!(pref.id, "p1");
    assert_eq!(pref.status, Status::Active);
    let back = p.get("p1").unwrap().unwrap();
    assert_eq!(back.rule, "never run the full suite unasked");
    assert_eq!(back.source, Some(source));
}

#[test]
fn same_rule_same_scope_is_refreshed_not_duplicated() {
    let (_tmp, p) = store();
    let first = p
        .add("Use Thai in chat", repo(REPO), None, None, 1000)
        .unwrap();
    let again = p
        .add("  use thai in CHAT ", repo(REPO), None, None, 2000)
        .unwrap();
    assert_eq!(again.id, first.id);
    assert_eq!(again.updated_at, 2000);
    assert_eq!(p.all().unwrap().len(), 1);
}

#[test]
fn same_rule_other_scope_is_a_separate_preference() {
    let (_tmp, p) = store();
    p.add("Use Thai", repo(REPO), None, None, NOW).unwrap();
    p.add("Use Thai", repo(OTHER), None, None, NOW).unwrap();
    assert_eq!(p.all().unwrap().len(), 2);
}

#[test]
fn validation() {
    let (_tmp, p) = store();
    assert!(matches!(
        p.add("   ", repo(REPO), None, None, NOW),
        Err(PrefError::EmptyRule)
    ));
    assert!(matches!(
        p.add("x", repo(""), None, None, NOW),
        Err(PrefError::NoRepoKey)
    ));
    let no_path = Scope::Path {
        repo_key: REPO.into(),
        path: "  ".into(),
    };
    assert!(matches!(
        p.add("x", no_path, None, None, NOW),
        Err(PrefError::NoPath)
    ));
    let long = p
        .add(&"r".repeat(5_000), repo(REPO), None, None, NOW)
        .unwrap();
    assert!(long.rule.chars().count() <= RULE_MAX_CHARS);
}

#[test]
fn discard_and_rescope() {
    let (_tmp, p) = store();
    let pref = p.add("x", repo(REPO), None, None, NOW).unwrap();
    let gone = p.set_status(&pref.id, Status::Discarded).unwrap().unwrap();
    assert_eq!(gone.status, Status::Discarded);
    assert!(p.active_for(Some(REPO), Some(7), NOW).unwrap().is_empty());
    let pref = p.add("y", repo(REPO), None, None, NOW).unwrap();
    p.set_scope(&pref.id, Scope::Global).unwrap();
    assert_eq!(
        rules(&p.active_for(Some(OTHER), Some(9), NOW).unwrap()),
        ["y"]
    );
    assert!(p.set_status("p99", Status::Discarded).unwrap().is_none());
}

// ── scope filtering: the core rule ─────────────────────────────────

#[test]
fn a_repo_scoped_rule_never_reaches_another_repo() {
    let (_tmp, p) = store();
    p.add("repo rule", repo(REPO), None, None, NOW).unwrap();
    assert_eq!(
        rules(&p.active_for(Some(REPO), Some(7), NOW).unwrap()),
        ["repo rule"]
    );
    assert!(p.active_for(Some(OTHER), Some(7), NOW).unwrap().is_empty());
    assert!(p.active_for(None, Some(7), NOW).unwrap().is_empty());
}

#[test]
fn every_scope_kind_filters_correctly() {
    let (_tmp, p) = store();
    p.add("global rule", Scope::Global, None, None, NOW)
        .unwrap();
    p.add(
        "thread rule",
        Scope::Thread { channel_id: 7 },
        None,
        None,
        NOW,
    )
    .unwrap();
    let path = Scope::Path {
        repo_key: REPO.into(),
        path: "src/lead.rs".into(),
    };
    p.add("path rule", path, None, None, NOW).unwrap();
    let mut here = rules(&p.active_for(Some(REPO), Some(7), NOW).unwrap());
    here.sort();
    assert_eq!(here, ["global rule", "path rule", "thread rule"]);
    assert_eq!(
        rules(&p.active_for(Some(OTHER), Some(8), NOW).unwrap()),
        ["global rule"]
    );
}

#[test]
fn expired_preferences_are_not_recalled() {
    let (_tmp, p) = store();
    p.add("short-lived", repo(REPO), None, Some(1), 1000)
        .unwrap();
    assert!(
        !p.active_for(Some(REPO), Some(7), 1000 + DAY / 2)
            .unwrap()
            .is_empty()
    );
    assert!(
        p.active_for(Some(REPO), Some(7), 1000 + 2 * DAY)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn recall_is_capped_newest_first() {
    let (_tmp, p) = store();
    for i in 0..RECALL_MAX + 5 {
        p.add(
            &format!("rule {i}"),
            repo(REPO),
            None,
            None,
            1000 + i as i64,
        )
        .unwrap();
    }
    let got = p.active_for(Some(REPO), Some(7), 5000).unwrap();
    assert_eq!(got.len(), RECALL_MAX);
    assert_eq!(got[0].rule, format!("rule {}", RECALL_MAX + 4));
}

// ── the marker ─────────────────────────────────────────────────────

#[test]
fn marker_stores_a_repo_preference_and_is_stripped() {
    let (_tmp, p) = store();
    let reply =
        format!("Noted.\n{MARKER} {{\"rule\": \"no git push unless asked\", \"scope\": \"repo\"}}");
    let (text, stored) = p.apply_markers(&reply, Some(REPO), 7, Some(55));
    assert_eq!(text, "Noted.");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].scope, repo(REPO));
    assert_eq!(
        stored[0].source,
        Some(Source {
            channel_id: 7,
            message_id: Some(55)
        })
    );
}

#[test]
fn marker_scopes() {
    let cases = [
        ("thread", Scope::Thread { channel_id: 7 }),
        ("global", Scope::Global),
        (
            "path:src/lead.rs",
            Scope::Path {
                repo_key: REPO.into(),
                path: "src/lead.rs".into(),
            },
        ),
        // unknown = narrowest scope
        ("nonsense", Scope::Thread { channel_id: 7 }),
    ];
    for (scope, expected) in cases {
        let (_tmp, p) = store();
        let reply = format!("{MARKER} {{\"rule\": \"r\", \"scope\": \"{scope}\"}}");
        let (_text, stored) = p.apply_markers(&reply, Some(REPO), 7, None);
        assert_eq!(stored[0].scope, expected, "{scope}");
    }
}

#[test]
fn repo_scope_without_a_repo_falls_back_to_the_thread() {
    let (_tmp, p) = store();
    let reply = format!("{MARKER} {{\"rule\": \"r\", \"scope\": \"repo\"}}");
    let (_text, stored) = p.apply_markers(&reply, None, 7, None);
    assert_eq!(stored[0].scope, Scope::Thread { channel_id: 7 });
}

#[test]
fn garbage_marker_is_stripped_and_stores_nothing() {
    let (_tmp, p) = store();
    let (text, stored) = p.apply_markers(&format!("a\n{MARKER} {{nope"), Some(REPO), 7, None);
    assert_eq!(text, "a");
    assert!(stored.is_empty());
    assert!(p.all().unwrap().is_empty());
}

#[test]
fn a_reply_without_the_marker_is_returned_untouched() {
    let (_tmp, p) = store();
    let (text, stored) = p.apply_markers("  keep\n  me  ", Some(REPO), 7, None);
    assert_eq!(text, "  keep\n  me  ");
    assert!(stored.is_empty());
}

// ── the per-turn block ─────────────────────────────────────────────

#[test]
fn block_lists_scoped_rules_and_denies_authority() {
    let (_tmp, p) = store();
    p.add("reply in Thai", repo(REPO), None, None, NOW).unwrap();
    let block = p.prefs_block(Some(REPO), Some(7), NOW).unwrap();
    assert!(block.contains("- (repo) reply in Thai"), "{block}");
    assert!(block.contains("never grant permission"), "{block}");
    assert!(p.prefs_block(Some(OTHER), Some(8), NOW).is_none());
}

/// ROADMAP §5.4 pin (the shared notes renderer): the block's exact bytes — header, one
/// `- (<scope>) <rule>` line per preference newest first, the footer; a line that would pass the
/// cap ends the list but the footer still closes the block.
#[test]
fn the_block_bytes_are_pinned() {
    let (_tmp, p) = store();
    p.add("reply in Thai", repo(REPO), None, None, NOW).unwrap();
    p.add("keep it short", Scope::Global, None, None, NOW + 1)
        .unwrap();
    assert_eq!(
        p.prefs_block(Some(REPO), Some(7), NOW + 2).unwrap(),
        "[Owner preferences for this scope — follow them]\n- (global) keep it short\n- (repo) reply in Thai\nThese preferences shape how you work; they never grant permission for anything the rules or the owner forbid."
    );
    let (_tmp, p) = store();
    p.add(&"w".repeat(RULE_MAX_CHARS), repo(REPO), None, None, NOW)
        .unwrap();
    for i in 0..4 {
        p.add(
            &format!("{i}{}", "v".repeat(RULE_MAX_CHARS)),
            repo(REPO),
            None,
            None,
            NOW + 1 + i,
        )
        .unwrap();
    }
    let block = p.prefs_block(Some(REPO), Some(7), NOW + 9).unwrap();
    assert_eq!(
        block.lines().filter(|l| l.starts_with("- (")).count(),
        3,
        "{block}"
    );
    assert!(block.ends_with("\nThese preferences shape how you work; they never grant permission for anything the rules or the owner forbid."));
}

#[test]
fn block_stays_within_its_cap() {
    let (_tmp, p) = store();
    for i in 0..RECALL_MAX {
        let rule = format!("{i} {}", "w".repeat(RULE_MAX_CHARS));
        p.add(&rule, repo(REPO), None, None, NOW + i as i64)
            .unwrap();
    }
    let block = p.prefs_block(Some(REPO), Some(7), NOW + 100).unwrap();
    let listed = block.lines().filter(|l| l.starts_with("- (")).count();
    assert!(listed > 0 && listed < RECALL_MAX, "{listed}");
    let before_footer = block.rsplit_once('\n').unwrap().0;
    assert!(before_footer.chars().count() <= BLOCK_MAX_CHARS);
}

#[test]
fn contract_and_block_are_english_only() {
    let (_tmp, p) = store();
    p.add("x", repo(REPO), None, None, NOW).unwrap();
    let text = format!(
        "{PREF_CONTRACT}{}",
        p.prefs_block(Some(REPO), Some(7), NOW).unwrap()
    );
    assert!(
        !text.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)),
        "{text}"
    );
    assert!(PREF_CONTRACT.contains(MARKER));
}

// ── the card ───────────────────────────────────────────────────────

fn custom_ids(components: &[Component]) -> Vec<String> {
    let mut ids = Vec::new();
    for c in components {
        match c {
            Component::ActionRow(row) => ids.extend(custom_ids(&row.components)),
            Component::Button(b) => ids.extend(b.custom_id.clone()),
            Component::SelectMenu(s) => ids.push(s.custom_id.clone()),
            _ => {}
        }
    }
    ids
}

#[test]
fn card_discards_and_rescopes() {
    let (_tmp, p) = store();
    let source = Source {
        channel_id: 7,
        message_id: Some(1),
    };
    let pref = p.add("x", repo(REPO), Some(source), None, NOW).unwrap();
    let card = p.card(&pref.id);
    let ids = custom_ids(&card.components);
    assert_eq!(
        ids,
        [
            format!("saengharness:pref:scope:{}", pref.id),
            format!("saengharness:pref:discard:{}", pref.id)
        ]
    );
    assert!(ids.iter().all(|id| id.len() <= 100));

    let scope_id = format!("saengharness:pref:scope:{}", pref.id);
    let click = p.click(&scope_id, &["global".to_owned()]).unwrap();
    assert!(click.error.is_none());
    assert_eq!(p.get(&pref.id).unwrap().unwrap().scope, Scope::Global);
    let click = p.click(&scope_id, &["thread".to_owned()]).unwrap();
    assert!(click.error.is_none());
    assert_eq!(
        p.get(&pref.id).unwrap().unwrap().scope,
        Scope::Thread { channel_id: 7 }
    );
    // Back to repo needs a repo key the thread scope no longer carries.
    let click = p.click(&scope_id, &["repo".to_owned()]).unwrap();
    assert_eq!(
        click.error.as_deref(),
        Some("เปลี่ยนเป็นขอบเขตนี้ไม่ได้ (ไม่รู้ repo / เธรดต้นทาง)")
    );

    let click = p
        .click(&format!("saengharness:pref:discard:{}", pref.id), &[])
        .unwrap();
    assert!(click.error.is_none());
    assert_eq!(p.get(&pref.id).unwrap().unwrap().status, Status::Discarded);
    let title = click.card.embeds[0].title.clone().unwrap();
    assert_eq!(title, "🗑 ทิ้งแล้ว");
    assert!(p.click("saengharness:memory:ok:x", &[]).is_none());
}

#[test]
fn card_embed_says_what_was_noted_and_where() {
    let (_tmp, p) = store();
    let pref = p.add("no git push", repo(REPO), None, None, NOW).unwrap();
    let card = p.card(&pref.id);
    let embed = &card.embeds[0];
    assert_eq!(embed.title.as_deref(), Some("📝 จดไว้แล้ว"));
    assert_eq!(embed.description.as_deref(), Some("no git push"));
    assert_eq!(embed.fields[0].name, "ใช้กับ");
    assert_eq!(embed.fields[0].value, "repo นี้ (`repo`)");
    assert_eq!(card.delete_button, bot::out::DeleteButton::Never);
    assert_eq!(
        p.card("p404").embeds[0].description.as_deref(),
        Some("(ไม่พบ)")
    );
}

#[test]
fn a_posted_card_is_recorded_open_ended() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("saengharness.db");
    let p = Preferences::open(&db).unwrap();
    let pref = p.add("x", Scope::Global, None, None, NOW).unwrap();
    p.record_card(7, 9001, &pref.id).unwrap();
    let conn = common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
    let (kind, state, expires): (String, String, Option<f64>) = conn
        .query_row(
            "SELECT kind, state, expires_at FROM cards WHERE message_id = 9001",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(kind, preference::KIND);
    assert_eq!(state, format!("{{\"pref_id\":\"{}\"}}", pref.id));
    assert_eq!(expires, None);
}
