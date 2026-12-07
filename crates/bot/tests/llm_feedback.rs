//! LLM self-feedback (owner 2026-11-21): the tolerant `<llm_feedback>` parser, the `llm_feedback`
//! table (dedupe, count, last N, the WARN path), the one-button card, the qualifying predicate and
//! the feedback turn's one-line confirmation. Doc: docs/llm-feedback.md.

use std::path::Path;

use bot::cards::Cards;
use bot::dispatch::TurnKind;
use bot::llm_feedback::{self, ASK_PROMPT, CUSTOM_ID, Item, Meta, Parsed};

use crate::scratch::Scratch;

fn open(dir: &Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).unwrap()
}

fn meta(repo: &str) -> Meta {
    Meta {
        job: "1a2b3c4d".into(),
        channel: 42,
        repo: repo.into(),
        backend: "anvil".into(),
        model: "cc · opus".into(),
        role: "orchestrator".into(),
    }
}

fn item(kind: &str, text: &str) -> Item {
    Item {
        kind: kind.into(),
        text: text.into(),
        fix: String::new(),
    }
}

/// Every shape a model writes the block in: the named tag, a bare tag, a mismatched close, an
/// invented name, upper case, the bare array, the `{"items": ...}` object and one object per line.
#[test]
fn the_parser_reads_every_block_shape_and_strips_it() {
    let cases: Vec<(&str, &str)> = vec![
        (
            "intro\n<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"read_files is slow\"}]}</llm_feedback>",
            "intro",
        ),
        (
            "intro\n<feedback>[{\"kind\":\"rule\",\"text\":\"the rules repeat\"}]</feedback>",
            "intro",
        ),
        (
            "intro\n<LLM_FEEDBACK_V2>[{\"kind\":\"friction\",\"text\":\"no test seam\"}]</llm_feedback>",
            "intro",
        ),
        (
            "intro\n<my_feedback_notes>{\"items\":[{\"kind\":\"suggestion\",\"text\":\"one command for the gate\"}]}</my_feedback_notes>",
            "intro",
        ),
        (
            "intro\n[{\"kind\":\"tool\",\"text\":\"bare array\"}]",
            "intro",
        ),
        (
            "intro\n{\"items\":[{\"kind\":\"tool\",\"text\":\"bare object\"}]}",
            "intro",
        ),
        (
            "intro\n<llm_feedback>\n{\"kind\":\"tool\",\"text\":\"first line\"}\n{\"kind\":\"rule\",\"text\":\"second line\"}\n</llm_feedback>",
            "intro",
        ),
    ];
    for &(text, visible) in &cases {
        let (stripped, items) = llm_feedback::strip_and_extract(text);
        assert_eq!(stripped, visible, "{text}");
        assert!(!items.is_empty(), "{text}");
    }
    let (_, items) = llm_feedback::strip_and_extract(cases[6].0);
    assert_eq!(
        items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        ["first line", "second line"]
    );
}

/// A tag or a JSON block the reply only mentions (a code span) stays text; a reply without a block
/// is unchanged.
#[test]
fn a_block_inside_backticks_and_plain_prose_stay_text() {
    let quoted = "write it as `<llm_feedback>{\"items\":[]}</llm_feedback>` in the reply";
    let (stripped, items) = llm_feedback::strip_and_extract(quoted);
    assert_eq!(stripped, quoted);
    assert!(items.is_empty());
    let plain = "No block here, just an answer.";
    assert_eq!(
        llm_feedback::strip_and_extract(plain),
        (plain.to_owned(), Vec::new())
    );
}

/// The narration split (ROADMAP §4): a whole block is cut, an open one is held from its tag, a
/// quoted tag and plain prose pass.
#[test]
fn the_narration_split_cuts_whole_blocks_and_holds_an_open_one() {
    let split = llm_feedback::narration_split;
    assert_eq!(
        split("a <llm_feedback>{\"items\":[]}</llm_feedback> b"),
        ("a  b".to_owned(), None)
    );
    assert_eq!(
        split("a <LLM_FEEDBACK_v2>{\"items\":["),
        (
            "a".to_owned(),
            Some("<LLM_FEEDBACK_v2>{\"items\":[".to_owned())
        )
    );
    let quoted = "use `<llm_feedback>` here";
    assert_eq!(split(quoted), (quoted.to_owned(), None));
    assert_eq!(split("plain"), ("plain".to_owned(), None));
}

/// Kinds outside the three the prompt names (incl. the old `suggestion`), a missing kind and a
/// problem past 700 chars are tamed: kind `friction`, problem cut; at most five items.
#[test]
fn items_are_capped_and_kinds_are_normalized() {
    let long = "x".repeat(900);
    let text = format!(
        "<llm_feedback>{{\"items\":[{{\"kind\":\"Tool\",\"text\":\"  spaced  \"}},{{\"text\":\"no kind\"}},{{\"kind\":\"wild\",\"text\":\"unknown kind\"}},{{\"kind\":\"rule\",\"text\":\"{long}\"}},{{\"kind\":\"rule\",\"text\":\"\"}},{{\"kind\":\"rule\",\"text\":\"a\"}},{{\"kind\":\"rule\",\"text\":\"b\"}},{{\"kind\":\"rule\",\"text\":\"c\"}},{{\"kind\":\"rule\",\"text\":\"d\"}},{{\"kind\":\"rule\",\"text\":\"e\"}},{{\"kind\":\"rule\",\"text\":\"f\"}}]}}</llm_feedback>"
    );
    let (stripped, items) = llm_feedback::strip_and_extract(&text);
    assert_eq!(stripped, "");
    assert_eq!(items.len(), 5);
    assert_eq!(items[0], item("tool", "spaced"));
    assert_eq!(items[1].kind, "friction");
    assert_eq!(items[2].kind, "friction");
    assert_eq!(items[3].text.chars().count(), 700);
}

/// New shape: `problem` + optional `proposed_fix` (cut to 450); the old `text`/`fix` keys and the
/// old kind `suggestion` still read.
#[test]
fn the_new_shape_reads_problem_and_fix_and_the_old_shape_still_parses() {
    let long = "y".repeat(500);
    let text = format!(
        "<llm_feedback>{{\"items\":[{{\"kind\":\"tool\",\"problem\":\" p1 \",\"proposed_fix\":\" f1 \"}},{{\"kind\":\"rule\",\"problem\":\"p2\"}},{{\"kind\":\"rule\",\"problem\":\"p3\",\"proposed_fix\":\"{long}\"}},{{\"kind\":\"rule\",\"problem\":\"p4\",\"proposed_fix\":7}},{{\"kind\":\"suggestion\",\"text\":\"old\",\"fix\":\"oldfix\"}}]}}</llm_feedback>"
    );
    let (_, items) = llm_feedback::strip_and_extract(&text);
    assert_eq!(items.len(), 5);
    assert_eq!(
        (items[0].text.as_str(), items[0].fix.as_str()),
        ("p1", "f1")
    );
    assert_eq!(items[1].fix, "");
    assert_eq!(items[2].fix.chars().count(), 450);
    assert_eq!(items[3].fix, "");
    assert_eq!(
        items[4],
        Item {
            kind: "friction".into(),
            text: "old".into(),
            fix: "oldfix".into()
        }
    );
}

/// The fix is stored in its own column and shown as a `Fix:` line by the list and the export.
#[test]
fn the_fix_is_stored_and_shown_in_the_list_and_the_export() {
    let tmp = Scratch::new();
    let conn = open(tmp.path());
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(llm_feedback)")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(cols.iter().any(|c| c == "fix"), "{cols:?}");
    let with_fix = Item {
        kind: "tool".into(),
        text: "read failed".into(),
        fix: "retry inside the tool".into(),
    };
    let m = meta("C:/repo");
    assert_eq!(
        llm_feedback::insert(&conn, &m, &[with_fix, item("rule", "no fix here")]).unwrap(),
        2
    );
    let rows = llm_feedback::last(&conn, "C:/repo", 10).unwrap();
    let list = llm_feedback::render_list("C:/repo", &rows, 2);
    assert!(list.contains("\n  Fix: retry inside the tool"), "{list}");
    assert_eq!(list.matches("Fix:").count(), 1, "{list}");
    let export = llm_feedback::export_rows(&conn, None).unwrap();
    let files = llm_feedback::render_export(&export, "all", "20261203-1200", 1_000_000);
    assert!(
        files[0]
            .content
            .contains("read failed\nFix: retry inside the tool\n"),
        "{}",
        files[0].content
    );
    assert_eq!(files[0].content.matches("Fix:").count(), 1);
}

/// Insert, dedupe per repo (the same trimmed text once), count and the last N newest first.
#[test]
fn the_store_inserts_dedupes_counts_and_lists_the_last_entries() {
    let tmp = Scratch::new();
    let conn = open(tmp.path());
    let m = meta("C:/repo");
    assert_eq!(
        llm_feedback::insert(&conn, &m, &[item("tool", "a"), item("rule", " b ")]).unwrap(),
        2
    );
    assert_eq!(llm_feedback::count(&conn, "C:/repo").unwrap(), 2);
    // Same text, same repo: nothing new. The same text in another repo: its own row.
    assert_eq!(
        llm_feedback::insert(&conn, &m, &[item("tool", "a")]).unwrap(),
        0
    );
    assert_eq!(
        llm_feedback::insert(&conn, &meta("C:/other"), &[item("tool", "a")]).unwrap(),
        1
    );
    assert_eq!(llm_feedback::count(&conn, "C:/repo").unwrap(), 2);
    for n in 0..12 {
        llm_feedback::insert(&conn, &m, &[item("friction", &format!("n{n}"))]).unwrap();
    }
    let last = llm_feedback::last(&conn, "C:/repo", 10).unwrap();
    assert_eq!(last.len(), 10);
    assert_eq!(last[0].text, "n11");
    assert_eq!(last[9].text, "n2");
}

/// ROADMAP §4 P3: dedupe uses the preference rule's normal form (case, runs of whitespace), so a
/// re-cased or re-spaced repeat is not a new row; before, only the exact trimmed text matched.
#[test]
fn the_store_dedupes_on_the_normal_form_of_the_text() {
    let tmp = Scratch::new();
    let conn = open(tmp.path());
    let m = meta("C:/repo");
    assert_eq!(
        llm_feedback::insert(&conn, &m, &[item("tool", "read_files is slow")]).unwrap(),
        1
    );
    assert_eq!(
        llm_feedback::insert(&conn, &m, &[item("tool", "Read_files  IS	slow")]).unwrap(),
        0
    );
    assert_eq!(
        llm_feedback::insert(&conn, &m, &[item("tool", "a",), item("tool", "A")]).unwrap(),
        1,
        "two forms of one text in one reply: one row"
    );
}

/// ROADMAP §4 P3: a thread with no repo stores under the empty key; `!feedback list` names that
/// pool instead of printing empty backticks.
#[test]
fn the_no_repo_rows_are_listed_by_name() {
    let tmp = Scratch::new();
    let cards = Cards::new(open(tmp.path()));
    cards
        .with_conn(|conn| llm_feedback::insert(conn, &meta(""), &[item("tool", "no repo note")]))
        .unwrap();
    let list = llm_feedback::list_text(&cards, "");
    assert!(!list.contains("``"), "{list}");
    assert!(list.contains("no repo note"), "{list}");
}

/// Owner 2026-11-24: `!feedback clear` resets this machine's whole table — every repo, the
/// no-repo pool included — and reports how many rows went; a second clear removes nothing. The
/// store's text is the one the command posts; a dead table reads as the failure line.
#[test]
fn the_store_clears_every_repo_and_reports_the_count() {
    let tmp = Scratch::new();
    let cards = Cards::new(open(tmp.path()));
    cards.with_conn(|conn| {
        llm_feedback::insert(
            conn,
            &meta("C:/repo"),
            &[item("tool", "a"), item("rule", "b")],
        )
        .unwrap();
        llm_feedback::insert(conn, &meta("git:x/y"), &[item("tool", "c")]).unwrap();
        llm_feedback::insert(conn, &meta(""), &[item("tool", "pooled")]).unwrap();
        assert_eq!(llm_feedback::clear(conn).unwrap(), 4);
        assert_eq!(llm_feedback::count(conn, "C:/repo").unwrap(), 0);
        assert_eq!(llm_feedback::count(conn, "git:x/y").unwrap(), 0);
        assert_eq!(llm_feedback::count(conn, "").unwrap(), 0);
        assert_eq!(llm_feedback::clear(conn).unwrap(), 0);
    });
    assert_eq!(
        llm_feedback::clear_text(&cards),
        llm_feedback::cleared(0),
        "an empty table clears to 0"
    );
    cards
        .with_conn(|conn| llm_feedback::insert(conn, &meta("C:/repo"), &[item("tool", "again")]))
        .unwrap();
    assert_eq!(llm_feedback::clear_text(&cards), llm_feedback::cleared(1));
    assert!(
        llm_feedback::cleared(1).contains("`!feedback`"),
        "names the command"
    );
    // A table that is gone: the failure line, never a panic.
    cards.with_conn(|conn| conn.execute_batch("DROP TABLE llm_feedback").unwrap());
    assert_eq!(
        llm_feedback::clear_text(&cards),
        llm_feedback::clear_failed()
    );
}

/// Owner 2026-11-27: the export content is pure and testable: scope filter, oldest first,
/// version + role in the header, a row-count footer, numbered parts over the size cap, and an
/// empty scope makes no file.
#[test]
fn the_export_filters_the_scope_orders_oldest_first_and_counts_rows() {
    let tmp = Scratch::new();
    let cards = Cards::new(open(tmp.path()));
    cards.with_conn(|conn| {
        llm_feedback::insert(
            conn,
            &meta("git:github.com/x/cpp"),
            &[item("tool", "first")],
        )
        .unwrap();
        llm_feedback::insert(conn, &meta("C:/other"), &[item("rule", "elsewhere")]).unwrap();
        llm_feedback::insert(
            conn,
            &meta("git:github.com/x/cpp"),
            &[item("friction", "second")],
        )
        .unwrap();
    });
    let one = llm_feedback::export_files(&cards, Some("git:github.com/x/cpp")).unwrap();
    assert_eq!(one.len(), 1);
    let text = &one[0].content;
    assert!(one[0].name.starts_with("feedback-cpp-") && one[0].name.ends_with(".md"));
    assert!(!text.contains("elsewhere"), "{text}");
    assert!(
        text.find("first").unwrap() < text.find("second").unwrap(),
        "{text}"
    );
    let header = text.lines().next().unwrap();
    assert!(
        header.starts_with("## #1 ")
            && header.contains("[tool] cpp · anvil/cc · opus orchestrator")
    );
    assert!(header.ends_with(&format!(" {}", bot::VERSION)), "{header}");
    assert!(text.ends_with("-- 2 row(s)\n"), "{text}");
    let all = llm_feedback::export_files(&cards, None).unwrap();
    assert!(all[0].name.starts_with("feedback-all-"));
    assert!(all[0].content.contains("elsewhere") && all[0].content.ends_with("-- 3 row(s)\n"));
    // No rows in scope: no file. A dead table: None.
    assert!(
        llm_feedback::export_files(&cards, Some(""))
            .unwrap()
            .is_empty()
    );
    // A tiny cap splits into numbered parts, each with its own footer; no section is cut.
    let rows = cards
        .with_conn(|conn| llm_feedback::export_rows(conn, None))
        .unwrap();
    let parts = llm_feedback::render_export(&rows, "all", "20261127-2028", 1);
    let names: Vec<_> = parts.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "feedback-all-20261127-2028-part1of3.md",
            "feedback-all-20261127-2028-part2of3.md",
            "feedback-all-20261127-2028-part3of3.md"
        ]
    );
    assert!(parts.iter().all(|f| f.content.ends_with("-- 1 row(s)\n")));
    cards.with_conn(|conn| conn.execute_batch("DROP TABLE llm_feedback").unwrap());
    assert!(llm_feedback::export_files(&cards, None).is_none());
}

/// The help text and the usage line read one command list.
#[test]
fn help_lists_every_subcommand_and_the_usage_line_points_at_it() {
    let help = llm_feedback::help_text();
    let usage = llm_feedback::usage_line();
    for command in llm_feedback::COMMANDS {
        assert!(
            help.contains(&format!("`{command}`")),
            "{command} in {help}"
        );
        assert!(
            usage.contains(&format!("`{command}`")),
            "{command} in {usage}"
        );
    }
    assert_eq!(llm_feedback::COMMANDS.len(), 6);
    assert!(llm_feedback::COMMANDS.iter().all(|c| !c.ends_with(" help")));
    assert!(llm_feedback::COMMANDS.contains(&"!feedback req|request|ask"));
    assert!(usage.contains("type bare `!feedback`") || usage.contains("พิมพ์ `!feedback` เฉย"));
    assert!(help.contains("show this command list") || help.contains("แสดงรายการคำสั่งนี้"));
    assert!(
        help.contains("ask the model for feedback on this task now")
            || help.contains("ถามโมเดลขอ feedback")
    );
}

/// ROADMAP §5.4 pin (the shared tag-block scanner): the feedback parser's own rules, which differ
/// from the follow-up chips' — a stray close tag and an unclosed open tag stay visible text (the
/// chips cut both), nested tags are one block, a fenced `"items"` block is parsed, a code span in
/// an item's text comes back as written.
#[test]
fn the_feedback_scanner_keeps_strays_and_unclosed_tags_as_text() {
    let strip = llm_feedback::strip_and_extract;
    assert_eq!(
        strip("a </llm_feedback> b"),
        ("a </llm_feedback> b".to_owned(), Vec::new())
    );
    assert_eq!(
        strip("a <llm_feedback>{\"items\":["),
        ("a <llm_feedback>{\"items\":[".to_owned(), Vec::new())
    );
    let (visible, items) =
        strip("x <feedback><llm_feedback>[{\"text\":\"inner\"}]</llm_feedback></feedback> y");
    assert_eq!(visible, "x  y");
    assert_eq!(items, vec![item("friction", "inner")]);
    let (visible, items) =
        strip("intro\n```json\n{\"items\":[{\"kind\":\"rule\",\"text\":\"fenced\"}]}\n```");
    // As shipped: the bare tail is cut from its `{`, so the opening fence stays (the chips cut it).
    assert_eq!(visible, "intro\n```json");
    assert_eq!(items, vec![item("rule", "fenced")]);
    let (visible, items) = strip(
        "see `x` <llm_feedback>[{\"kind\":\"tool\",\"text\":\"use `rg -uu`\"}]</llm_feedback>",
    );
    assert_eq!(visible, "see `x`");
    assert_eq!(items, vec![item("tool", "use `rg -uu`")]);
    assert_eq!(
        llm_feedback::parse_reply("<llm_feedback>not json</llm_feedback>"),
        Parsed::Malformed("the block is not JSON")
    );
}

/// A store that never migrated is a WARN line, never a panic: the turn still shows its line.
#[test]
fn a_broken_store_warns_and_the_line_still_renders() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let cards = Cards::new(conn);
    let line = llm_feedback::record(
        &cards,
        &meta("C:/repo"),
        "<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"a\"}]}</llm_feedback>",
    );
    assert_eq!(line, llm_feedback::confirmation(0, 0));
    assert_eq!(
        llm_feedback::list_text(&cards, "C:/repo"),
        llm_feedback::unreadable_list()
    );
}

/// The list: the newest ten of this repo and the total.
#[test]
fn the_list_shows_the_last_ten_and_the_total() {
    let tmp = Scratch::new();
    let conn = open(tmp.path());
    let cards = Cards::new(open(tmp.path()));
    for n in 0..12 {
        llm_feedback::insert(&conn, &meta("C:/repo"), &[item("tool", &format!("n{n}"))]).unwrap();
    }
    let text = llm_feedback::list_text(&cards, "C:/repo");
    let rows: Vec<&str> = text.lines().filter(|line| line.starts_with("• ")).collect();
    assert_eq!(rows.len(), 10, "{text}");
    assert!(rows[0].ends_with(" n11"), "{text}");
    assert!(rows[9].ends_with(" n2"), "{text}");
    assert!(text.contains("12"), "{text}");
}

/// The card: one button, the router's custom id, one content line.
#[test]
fn the_card_holds_exactly_one_button_with_the_router_id() {
    use twilight_model::channel::message::Component;
    let card = llm_feedback::card();
    let buttons: Vec<String> = card
        .components
        .iter()
        .filter_map(|c| match c {
            Component::ActionRow(row) => Some(&row.components),
            _ => None,
        })
        .flatten()
        .filter_map(|c| match c {
            Component::Button(b) => b.custom_id.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(buttons, [CUSTOM_ID]);
    assert_eq!(CUSTOM_ID, "saengharness:feedback:ask");
    assert!(!card.content.is_empty());
}

/// Owner 2026-12-07: a turn that changed the repo gets the sync-docs button in the feedback
/// card's one row (docs/sync-docs.md).
#[test]
fn sync_docs_card_adds_its_button_to_the_feedback_row() {
    use twilight_model::channel::message::Component;
    let card = llm_feedback::card_with_sync_docs();
    let [Component::ActionRow(row)] = card.components.as_slice() else {
        panic!("one row: {:?}", card.components);
    };
    let ids: Vec<Option<String>> = row
        .components
        .iter()
        .filter_map(|c| match c {
            Component::Button(b) => Some(b.custom_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids,
        [
            Some(CUSTOM_ID.to_owned()),
            Some("saengharness:syncdocs:run".to_owned())
        ]
    );
    assert_eq!(
        llm_feedback::SYNC_DOCS_CUSTOM_ID,
        "saengharness:syncdocs:run"
    );
    assert_eq!(card.content, llm_feedback::card().content);
}

/// Real work = the gate settled green, or the tree moved; a red or unverified turn alone is not.
#[test]
fn only_a_green_verdict_or_a_changed_tree_qualifies() {
    assert!(llm_feedback::qualifies(Some(true), false));
    assert!(llm_feedback::qualifies(None, true));
    assert!(llm_feedback::qualifies(Some(false), true));
    assert!(!llm_feedback::qualifies(Some(false), false));
    assert!(!llm_feedback::qualifies(None, false));
}

/// The feedback turn: only the ask prompt, only a good turn; the block is stored and the visible
/// answer is one confirmation line.
#[test]
fn a_feedback_turn_stores_its_items_and_shows_one_line() {
    let tmp = Scratch::new();
    let cards = Cards::new(open(tmp.path()));
    let reply = "sure\n<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"a\"},{\"kind\":\"rule\",\"text\":\"b\"}]}</llm_feedback>";
    assert_eq!(
        llm_feedback::turn(&cards, &meta("C:/repo"), TurnKind::Owner, reply, false),
        None
    );
    assert_eq!(
        llm_feedback::turn(&cards, &meta("C:/repo"), TurnKind::FeedbackAsk, reply, true),
        None,
        "an error turn keeps its error text"
    );
    let line = llm_feedback::turn(
        &cards,
        &meta("C:/repo"),
        TurnKind::FeedbackAsk,
        reply,
        false,
    )
    .expect("the feedback turn");
    assert_eq!(line, llm_feedback::confirmation(2, 2));
    let count = cards.with_conn(|c| llm_feedback::count(c, "C:/repo").unwrap());
    assert_eq!(count, 2);
}

/// Nothing to report (a well-formed block without items, or plain prose): `Empty`, the empty
/// line, and no row — feedback is never mandatory.
#[test]
fn a_reply_with_nothing_to_report_is_empty_and_stores_nothing() {
    for reply in [
        "<llm_feedback>{\"items\":[]}</llm_feedback>",
        "<llm_feedback></llm_feedback>",
        "<llm_feedback>[ ]</llm_feedback>",
        "Nothing to report — the turn went fine.",
    ] {
        assert_eq!(llm_feedback::parse_reply(reply), Parsed::Empty, "{reply}");
    }
    let tmp = Scratch::new();
    let cards = Cards::new(open(tmp.path()));
    let line = llm_feedback::turn(
        &cards,
        &meta("C:/repo"),
        TurnKind::FeedbackAsk,
        "Nothing to report.",
        false,
    )
    .expect("a feedback turn");
    assert_eq!(line, llm_feedback::empty_line());
    assert_eq!(
        cards.with_conn(|c| llm_feedback::count(c, "C:/repo").unwrap()),
        0
    );
}

/// A feedback tag that does not read is `Malformed`: the thread gets the note with the exact
/// shape, nothing lands in the store, and the model's next turn can copy the block.
#[test]
fn a_malformed_block_tells_the_model_the_shape_and_stores_nothing() {
    let bad = [
        "<llm_feedback>not json</llm_feedback>",
        "<llm_feedback>{not json}</llm_feedback>",
        "<llm_feedback>{\"items\":\"tool\"}</llm_feedback>",
        "<llm_feedback>[{\"kind\":\"tool\"}]</llm_feedback>",
        "<llm_feedback>{\"items\":[{\"text\":\"   \"}]}</llm_feedback>",
    ];
    for reply in bad {
        assert!(
            matches!(llm_feedback::parse_reply(reply), Parsed::Malformed(_)),
            "{reply}"
        );
    }
    let tmp = Scratch::new();
    let cards = Cards::new(open(tmp.path()));
    let note = llm_feedback::turn(
        &cards,
        &meta("C:/repo"),
        TurnKind::FeedbackAsk,
        bad[0],
        false,
    )
    .expect("a feedback turn");
    assert!(
        note.contains(
            "<llm_feedback>{\"items\":[{\"kind\":\"tool|rule|friction\",\"problem\":\"...\",\"proposed_fix\":\"...\"}]}</llm_feedback>"
        ),
        "{note}"
    );
    assert!(note.contains("1..=5"), "the item range: {note}");
    assert!(note.contains("not JSON"), "the reason: {note}");
    assert_eq!(
        cards.with_conn(|c| llm_feedback::count(c, "C:/repo").unwrap()),
        0
    );
}

/// The note follows the language pick; the three outcomes are distinct (a well-formed reply is
/// never mistaken for an empty or a malformed one).
#[test]
fn the_three_outcomes_stay_distinct_and_the_note_follows_the_language() {
    let items = llm_feedback::parse_reply(
        "<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"slow read\"}]}</llm_feedback>",
    );
    assert!(matches!(items, Parsed::Items(ref list) if list.len() == 1));
    assert_eq!(
        llm_feedback::parse_reply("nothing to report"),
        Parsed::Empty
    );
    assert!(matches!(
        llm_feedback::parse_reply("<feedback>oops</feedback>"),
        Parsed::Malformed(_)
    ));
    let th = llm_feedback::malformed_note("oops");
    let en = {
        let _en = bot::i18n::scoped(bot::i18n::Lang::En);
        llm_feedback::malformed_note("oops")
    };
    assert!(th.contains("ใช้ไม่ได้") && th.contains("oops"), "{th}");
    assert!(en.contains("did not read") && en.contains("oops"), "{en}");
    assert!(
        th.contains("<llm_feedback>{\"items\"") && en.contains("<llm_feedback>{\"items\""),
        "{th}\n{en}"
    );
}

/// Both language arms render; the prompt is English only.
#[test]
fn the_confirmation_follows_the_language_and_the_prompt_is_english() {
    let th = llm_feedback::confirmation(1, 3);
    let en = {
        let _en = bot::i18n::scoped(bot::i18n::Lang::En);
        llm_feedback::confirmation(1, 3)
    };
    assert!(th.contains("ใหม่") && th.contains('3'), "{th}");
    assert!(en.contains("new") && en.contains('3'), "{en}");
    assert!(
        !ASK_PROMPT
            .chars()
            .any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c)),
        "a prompt to the backend is English only"
    );
    assert!(ASK_PROMPT.starts_with("Review your execution from the start of this task until now."));
}

/// Owner 2026-11-27: the ask wants real problems only; a suggestion is optional and an empty block
/// is the right answer when nothing went wrong. No stored row is ever part of an ask.
#[test]
fn the_prompt_asks_for_real_problems_only_and_allows_an_empty_block() {
    assert!(
        ASK_PROMPT.contains("Report ONLY genuine blockers or high-cost friction"),
        "{ASK_PROMPT}"
    );
    assert!(ASK_PROMPT.contains("- Empty by Default"), "{ASK_PROMPT}");
    assert!(
        ASK_PROMPT.contains("(max 5 items; omit `proposed_fix` if no clear fix exists)"),
        "{ASK_PROMPT}"
    );
    assert!(
        ASK_PROMPT.contains("(max 700 chars)") && ASK_PROMPT.contains("(max 450 chars)"),
        "{ASK_PROMPT}"
    );
    assert!(
        ASK_PROMPT.ends_with("output exactly:\n<llm_feedback>{\"items\":[]}</llm_feedback>"),
        "{ASK_PROMPT}"
    );
    assert!(
        ASK_PROMPT.contains("\n\nStrict Filtering Criteria:\n- "),
        "{ASK_PROMPT}"
    );
    assert!(!ASK_PROMPT.contains("already stored"), "{ASK_PROMPT}");
}

/// The criteria are `-` bullets: a numbered list made `multi_item::detect` count 4 items and the
/// job injected the multi-item planning block into the feedback ask.
#[test]
fn the_prompt_is_not_a_multi_item_request() {
    assert_eq!(bot::multi_item::detect(ASK_PROMPT), None);
}

/// Owner 2026-11-22: the feedback is about the harness and the rules it gives, never the codebase
/// being worked on; the one repair turn names the reason and the exact shape.
#[test]
fn the_prompt_forbids_repo_specifics_and_the_repair_names_the_reason() {
    assert!(
        ASK_PROMPT.contains("Never mention files, business logic, bugs, or test failures"),
        "{ASK_PROMPT}"
    );
    let repair = llm_feedback::repair_prompt("the block is not JSON");
    assert!(repair.starts_with(ASK_PROMPT), "{repair}");
    assert!(repair.contains("the block is not JSON"), "{repair}");
    assert!(repair.contains(llm_feedback::SHAPE), "{repair}");
}

/// Owner 2026-11-27: a migrated db has the `version` and `role` columns, a stored row carries
/// `crate::VERSION` and the meta's role, the same text under two roles stores twice (dedupe is per
/// repo and role) and the list line names the role.
#[test]
fn a_row_carries_the_version_and_role_and_dedupes_per_role() {
    let tmp = Scratch::new();
    let conn = open(tmp.path());
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(llm_feedback)")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        cols.iter().any(|c| c == "version") && cols.iter().any(|c| c == "role"),
        "{cols:?}"
    );
    let mut coder = meta("C:/repo");
    coder.role = "coder".into();
    let same = [item("tool", "the terminal hides exit codes")];
    assert_eq!(
        llm_feedback::insert(&conn, &meta("C:/repo"), &same).unwrap(),
        1
    );
    assert_eq!(
        llm_feedback::insert(&conn, &coder, &same).unwrap(),
        1,
        "another role stores it"
    );
    assert_eq!(
        llm_feedback::insert(&conn, &coder, &same).unwrap(),
        0,
        "the same role does not"
    );
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT version, role FROM llm_feedback ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            (bot::VERSION.to_owned(), "orchestrator".to_owned()),
            (bot::VERSION.to_owned(), "coder".to_owned())
        ]
    );
    let list = llm_feedback::render_list(
        "C:/repo",
        &llm_feedback::last(&conn, "C:/repo", 10).unwrap(),
        2,
    );
    assert!(list.contains("• `tool` `coder` the terminal"), "{list}");
    assert!(
        llm_feedback::render_list(
            "r",
            &[llm_feedback::Entry {
                ts: 0,
                role: String::new(),
                kind: "tool".into(),
                text: "x".into(),
                fix: String::new()
            }],
            1
        )
        .contains("• `tool` x"),
        "a blank role is not printed"
    );
}

/// Owner 2026-11-27: only sub-agents whose session ran since the last ask are asked, newest
/// first, at most `MAX_CHILD_ASKS`; a bad `agent.json` and a folder without a session are skipped.
#[test]
fn children_to_ask_filters_by_mtime_caps_and_skips_bad_folders() {
    let tmp = Scratch::new();
    let agents = tmp.path().join("agents");
    let child = |name: &str, meta: &str, session: bool, age_secs: u64| {
        let dir = agents.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent.json"), meta).unwrap();
        if session {
            let file = dir.join("main.json");
            std::fs::write(&file, "{}").unwrap();
            let when = std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs);
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(when)
                .unwrap();
        }
    };
    let ok =
        |role: &str| format!(r#"{{"description":"d","model":"m","agent":"{role}","cwd":"C:/wt"}}"#);
    child("old", &ok("scout"), true, 10_000);
    child("fresh-a", &ok("coder"), true, 100);
    child("fresh-b", &ok("reviewer"), true, 50);
    child("broken", "{not json", true, 10);
    child("nosession", &ok("writer"), false, 0);
    let since = llm_feedback_now() - 5_000;
    let got = llm_feedback::children_to_ask(tmp.path(), since);
    let names: Vec<&str> = got.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        ["fresh-b", "fresh-a"],
        "newest first, old/broken/no-session dropped"
    );
    assert_eq!(got[0].role, "reviewer");
    assert_eq!(got[1].cwd.as_deref(), Some("C:/wt"));
    assert_eq!(
        llm_feedback::children_to_ask(tmp.path(), 0).len(),
        3,
        "since 0 = every child"
    );
    assert!(llm_feedback::children_to_ask(&tmp.path().join("none"), 0).is_empty());
    for n in 0..10 {
        child(&format!("many-{n}"), &ok("coder"), true, 20 + n);
    }
    assert_eq!(
        llm_feedback::children_to_ask(tmp.path(), since).len(),
        llm_feedback::MAX_CHILD_ASKS
    );
}

fn llm_feedback_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// The combined line sums every agent and names the non-zero roles.
#[test]
fn the_combined_confirmation_sums_the_agents() {
    let line = {
        let _en = bot::i18n::scoped(bot::i18n::Lang::En);
        llm_feedback::combined_confirmation(
            &[
                ("orchestrator".into(), 2),
                ("coder".into(), 2),
                ("reviewer".into(), 0),
            ],
            23,
        )
    };
    assert_eq!(
        line,
        "📝 feedback: 4 new · 23 total (orchestrator 2, coder 2)"
    );
    let th = llm_feedback::combined_confirmation(&[("coder".into(), 1)], 3);
    assert!(th.contains("ใหม่") && th.contains("coder 1"), "{th}");
}
