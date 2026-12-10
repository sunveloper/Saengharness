//! Memory store + search (M4.2): store CRUD, privacy, caps, session id, FTS/trigram/word
//! search, RRF, filters, ICU version, Thai retrieval set.

use common::store::{Migrations, open};
use memory::search::{
    self, Filters, ICU_SEGMENTER_VERSION, SearchOptions, ensure_segmenter_version,
    search_observations, search_summaries, search_user_prompts, segment_query, trigram_terms,
};
use memory::store::{
    self, NewObservation, NewSummary, NewToolUse, NewUserPrompt, Order, SCHEMA, create_session,
    get_observations, get_session, insert_observation, insert_summary, insert_tool_use,
    insert_user_prompt, memory_session_id, normalize_path, strip_tags,
};
use rusqlite::Connection;

const PROJ: &str = "th-project";

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(
        &dir.path().join("memory.db"),
        &[Migrations {
            crate_name: "memory",
            steps: &[
                SCHEMA,
                memory::store::DEDUP_SCHEMA,
                memory::store::OUTCOMES_SCHEMA,
            ],
        }],
    )
    .unwrap();
    (dir, conn)
}

fn obs_at(
    conn: &mut Connection,
    sid: &str,
    project: &str,
    title: &str,
    narrative: &str,
    epoch: i64,
) -> i64 {
    insert_observation(
        conn,
        &NewObservation {
            memory_session_id: sid.into(),
            project: project.into(),
            obs_type: "discovery".into(),
            title: title.into(),
            narrative: Some(narrative.into()),
            prompt_number: 1,
            created_at_epoch: Some(epoch),
            ..Default::default()
        },
    )
    .unwrap()
    .expect("stored")
}

fn obs(conn: &mut Connection, sid: &str, project: &str, title: &str, narrative: &str) -> i64 {
    obs_at(conn, sid, project, title, narrative, 1_700_000_000_000)
}

fn summary(conn: &mut Connection, sid: &str, project: &str, request: &str) -> i64 {
    insert_summary(
        conn,
        &NewSummary {
            memory_session_id: sid.into(),
            project: project.into(),
            request: Some(request.into()),
            prompt_number: 1,
            created_at_epoch: Some(1_700_000_000_000),
            ..Default::default()
        },
    )
    .unwrap()
}

fn prompt(conn: &mut Connection, project: &str, text: &str, epoch: Option<i64>) -> i64 {
    insert_user_prompt(
        conn,
        &NewUserPrompt {
            content_session_id: "c".into(),
            memory_session_id: "m".into(),
            project: project.into(),
            prompt_number: 1,
            prompt_text: text.into(),
            created_at_epoch: epoch,
        },
    )
    .unwrap()
}

fn opts(project: &str) -> SearchOptions {
    SearchOptions {
        filters: Filters {
            project: Some(project.into()),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn titles(conn: &Connection, q: &str, project: &str) -> Vec<String> {
    search_observations(conn, q, &opts(project))
        .unwrap()
        .into_iter()
        .map(|o| o.title)
        .collect()
}

fn requests(conn: &Connection, q: &str, project: &str) -> Vec<String> {
    search_summaries(conn, q, &opts(project))
        .unwrap()
        .into_iter()
        .map(|s| s.request.unwrap_or_default())
        .collect()
}

// ---- session id ----

#[test]
fn session_id_is_stable_safe_and_per_project() {
    let a = memory_session_id("1556/92:8", "git:github.com/x/a");
    assert_eq!(a, memory_session_id("1556/92:8", "git:github.com/x/a"));
    assert_ne!(a, memory_session_id("1556/92:8", "git:github.com/x/b"));
    assert!(a.starts_with("saengharness-1556-92-8-"), "{a}");
    let suffix = a.trim_start_matches("saengharness-1556-92-8-");
    assert_eq!(suffix.len(), 12);
    assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(!a.contains('/') && !a.contains(':') && !a.contains('\\'));
    assert!(memory_session_id("///", "p").starts_with("saengharness-unknown-"));
    // sha1("p")[:12]; normcase is identity for "p" on every OS.
    assert_eq!(memory_session_id("c", "p"), "saengharness-c-516b9783fca5");
}

#[cfg(windows)]
#[test]
fn session_id_normcases_windows_paths() {
    assert_eq!(
        memory_session_id("c", "path:C:/Repo/X"),
        memory_session_id("c", "path:c:\\repo\\x")
    );
}

// ---- sessions ----

#[test]
fn create_session_is_idempotent_and_readable() {
    let (_d, mut conn) = db();
    let id = create_session(&mut conn, "content-1", "mem-1", PROJ, Some("hello")).unwrap();
    assert_eq!(
        create_session(&mut conn, "content-1", "mem-1", PROJ, Some("other")).unwrap(),
        id
    );
    let s = get_session(&conn, "mem-1").unwrap().unwrap();
    assert_eq!(
        (s.id, s.project.as_str(), s.user_prompt.as_deref()),
        (id, PROJ, Some("hello"))
    );
    assert!(get_session(&conn, "missing").unwrap().is_none());
}

// ---- privacy ----

#[test]
fn strip_tags_removes_private_and_context_blocks() {
    assert_eq!(strip_tags("a <private>secret</private> b"), "a  b");
    assert_eq!(
        strip_tags("<memory-context>ctx</memory-context>keep"),
        "keep"
    );
    assert_eq!(
        strip_tags("<foo-mem-context a=1>old</foo-mem-context>keep"),
        "keep"
    );
    assert_eq!(strip_tags("<system-reminder>r</system-reminder>x"), "x");
    // A close inside the opener's own attribute span does not close it.
    assert_eq!(strip_tags("<private data=\"</private>\">s</private>t"), "t");
    // Nested same name: removed ranges merge, everything inside goes.
    assert_eq!(
        strip_tags("<private>a<private>b</private>c</private>d"),
        "d"
    );
    // Unclosed and unrelated tags stay.
    assert_eq!(strip_tags("x <private>open"), "x <private>open");
    assert_eq!(
        strip_tags("<private-note>n</private-note>"),
        "<private-note>n</private-note>"
    );
}

#[test]
fn private_text_never_reaches_the_db() {
    let (_d, mut conn) = db();
    assert_eq!(
        insert_observation(
            &mut conn,
            &NewObservation {
                memory_session_id: "m".into(),
                project: PROJ.into(),
                obs_type: "change".into(),
                title: " <private>only secret</private> ".into(),
                ..Default::default()
            },
        )
        .unwrap(),
        None,
        "empty title after strip is skipped"
    );
    let id = obs(
        &mut conn,
        "m",
        PROJ,
        "Visible",
        "keep <private>hunter2</private> this",
    );
    let o = &get_observations(&conn, &[id], Order::Relevance).unwrap()[0];
    assert_eq!(o.narrative.as_deref(), Some("keep  this"));
    let leaked: i64 = conn
        .query_row(
            "SELECT count(*) FROM observations WHERE seg LIKE '%hunter2%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(leaked, 0);
}

// ---- caps, dedupe, files ----

#[test]
fn cap_chars_keeps_whole_thai_and_emoji_chars_up_to_the_exact_limit() {
    let text = "สวัสดี😀ครับ"; // 6 Thai + 1 emoji + 4 Thai = 11 chars
    assert_eq!(store::cap_chars(text, 7), "สวัสดี😀");
    assert_eq!(store::cap_chars(text, 6), "สวัสดี");
    assert_eq!(store::cap_chars(text, 11), text);
    assert_eq!(store::cap_chars(text, 12), text);
    assert_eq!(store::cap_chars(text, 0), "");
    assert_eq!(store::cap_chars("", 3), "");
    assert_eq!(store::clean("  😀😀😀  ", 2), "😀😀");
}

#[test]
fn fields_and_prompts_are_capped_by_chars() {
    let (_d, mut conn) = db();
    let id = obs(
        &mut conn,
        "m",
        PROJ,
        "Long",
        &"ก".repeat(store::FIELD_MAX_CHARS + 1000),
    );
    let o = &get_observations(&conn, &[id], Order::Relevance).unwrap()[0];
    assert_eq!(
        o.narrative.as_ref().unwrap().chars().count(),
        store::FIELD_MAX_CHARS
    );

    let pid = prompt(
        &mut conn,
        PROJ,
        &"x".repeat(store::PROMPT_MAX_CHARS + 5),
        None,
    );
    let n: i64 = conn
        .query_row(
            "SELECT length(prompt_text) FROM user_prompts WHERE id = ?1",
            [pid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n as usize, store::PROMPT_MAX_CHARS);
}

#[test]
fn duplicate_observation_returns_existing_id() {
    let (_d, mut conn) = db();
    let a = obs(&mut conn, "m", PROJ, "Same", "body");
    let b = obs(&mut conn, "m", PROJ, "Same", "body");
    let c = obs(&mut conn, "other", PROJ, "Same", "body");
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn obs_files_are_normalized() {
    assert_eq!(normalize_path("C:\\a\\\\b//c/"), "C:/a/b/c");
    let (_d, mut conn) = db();
    let id = insert_observation(
        &mut conn,
        &NewObservation {
            memory_session_id: "m".into(),
            project: PROJ.into(),
            obs_type: "change".into(),
            title: "Files".into(),
            files_read: vec!["src\\a.rs".into()],
            files_modified: vec!["src//b.rs/".into()],
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT kind, path FROM obs_files WHERE observation_id = ?1 ORDER BY kind")
        .unwrap()
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            ("modified".into(), "src/b.rs".into()),
            ("read".into(), "src/a.rs".into())
        ]
    );
    let o = &get_observations(&conn, &[id], Order::Relevance).unwrap()[0];
    assert_eq!(o.files_read, vec!["src/a.rs".to_string()]);
}

#[test]
fn tool_use_is_stored_once_and_capped() {
    let (_d, mut conn) = db();
    let t = NewToolUse {
        tool_use_id: "tu-1".into(),
        content_session_id: "c".into(),
        memory_session_id: "m".into(),
        project: PROJ.into(),
        tool_name: "Read".into(),
        tool_input: "{\"p\":\"<private>k</private>x\"}".into(),
        tool_response: "y".repeat(store::FIELD_MAX_CHARS + 10),
        cwd: Some("C:\\w".into()),
        prompt_number: 1,
        observation_id: None,
        created_at_epoch: None,
    };
    let a = insert_tool_use(&mut conn, &t).unwrap();
    assert_eq!(insert_tool_use(&mut conn, &t).unwrap(), a);
    let (input, len): (String, i64) = conn
        .query_row(
            "SELECT tool_input, length(tool_response) FROM tool_uses WHERE id = ?1",
            [a],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(input, "{\"p\":\"x\"}");
    assert_eq!(len as usize, store::FIELD_MAX_CHARS);
}

// ---- reads ----

#[test]
fn get_by_ids_keeps_relevance_order_or_sorts_by_date() {
    let (_d, mut conn) = db();
    let a = obs_at(&mut conn, "m", PROJ, "A", "a", 3);
    let b = obs_at(&mut conn, "m", PROJ, "B", "b", 1);
    let c = obs_at(&mut conn, "m", PROJ, "C", "c", 2);
    let ids = |v: Vec<store::Observation>| v.into_iter().map(|o| o.id).collect::<Vec<_>>();
    assert_eq!(
        ids(get_observations(&conn, &[c, a, b], Order::Relevance).unwrap()),
        vec![c, a, b]
    );
    assert_eq!(
        ids(get_observations(&conn, &[c, a, b], Order::DateAsc).unwrap()),
        vec![b, c, a]
    );
    assert_eq!(
        ids(get_observations(&conn, &[c, a, b], Order::DateDesc).unwrap()),
        vec![a, c, b]
    );
    assert!(
        get_observations(&conn, &[], Order::Relevance)
            .unwrap()
            .is_empty()
    );
}

// ---- segmentation (worker thai-segment cases) ----

#[test]
fn segment_query_splits_thai_and_keeps_latin_parts() {
    assert_eq!(
        segment_query("การประชุมในวันจันทร์"),
        vec!["การ", "ประชุม", "ใน", "วัน", "จันทร์"]
    );
    assert_eq!(
        segment_query("ตรวจ foo-bar การประชุม"),
        vec!["ตรวจ", "foo", "bar", "การ", "ประชุม"]
    );
    assert_eq!(segment_query("ประชุม ประชุม"), vec!["ประชุม"]);
    assert_eq!(
        segment_query("ประชุม, (วันจันทร์)"),
        vec!["ประชุม", "วัน", "จันทร์"]
    );
}

#[test]
fn trigram_terms_keep_only_indexable_parts() {
    assert_eq!(trigram_terms("การประชุม ใน"), vec!["การ", "ประชุม"]);
    assert_eq!(trigram_terms("claude 数据库"), vec!["claude", "数据库"]);
    assert!(trigram_terms("a ab ใน").is_empty());
}

// ---- Thai hybrid search (worker search-thai-hybrid cases) ----

#[test]
fn thai_words_in_another_order_match() {
    let (_d, mut conn) = db();
    obs(
        &mut conn,
        "m",
        PROJ,
        "การประชุมทีม",
        "การประชุมในวันจันทร์เลื่อนไปบ่าย",
    );
    assert_eq!(titles(&conn, "ประชุมวันจันทร์", PROJ), vec!["การประชุมทีม"]);
}

#[test]
fn thai_words_separated_by_spaces_match() {
    let (_d, mut conn) = db();
    obs(&mut conn, "m", PROJ, "ประชุมทีม", "สรุปการประชุมวันศุกร์");
    assert_eq!(titles(&conn, "วันศุกร์ ประชุม", PROJ), vec!["ประชุมทีม"]);
}

#[test]
fn row_in_both_lists_ranks_above_trigram_only_row() {
    let (_d, mut conn) = db();
    obs_at(
        &mut conn,
        "m",
        PROJ,
        "บันทึกการประชุม",
        "การประชุมในวันจันทร์",
        1_700_000_000_000,
    );
    obs_at(
        &mut conn,
        "m",
        PROJ,
        "ประชุมด่วน",
        "การบ้าน วันนี้ต้องประชุม จันทร์หน้าส่งงาน",
        1_700_000_100_000,
    );
    assert_eq!(
        titles(&conn, "การประชุม วันจันทร์", PROJ),
        vec!["บันทึกการประชุม", "ประชุมด่วน"]
    );
}

#[test]
fn row_with_every_word_ranks_above_trigram_only_row() {
    let (_d, mut conn) = db();
    obs_at(
        &mut conn,
        "m",
        PROJ,
        "ดูหนัง",
        "กับเขาไปดูหนัง",
        1_700_000_000_000,
    );
    obs_at(&mut conn, "m", PROJ, "กับดัก", "กับดักหนู", 1_700_000_100_000);
    assert_eq!(titles(&conn, "ไปกับ", PROJ), vec!["ดูหนัง", "กับดัก"]);
}

#[test]
fn short_thai_words_match_through_word_index_and_like() {
    let (_d, mut conn) = db();
    obs(&mut conn, "m", PROJ, "งานบ้าน", "ไปในสวนตอนเช้า");
    assert_eq!(titles(&conn, "ไป ใน", PROJ), vec!["งานบ้าน"]);
    assert_eq!(titles(&conn, "เช้าไป", PROJ), vec!["งานบ้าน"]);
    assert_eq!(
        titles(&conn, "ใน", PROJ),
        vec!["งานบ้าน"],
        "under 3 chars: LIKE"
    );
}

#[test]
fn project_filter_holds_on_hybrid_path() {
    let (_d, mut conn) = db();
    obs(&mut conn, "m", PROJ, "การประชุมทีม", "การประชุมในวันจันทร์");
    obs(
        &mut conn,
        "m2",
        "other-project",
        "การประชุมอื่น",
        "การประชุมในวันจันทร์",
    );
    assert_eq!(
        titles(&conn, "ประชุมวันจันทร์", "TH-PROJECT"),
        vec!["การประชุมทีม"]
    );
}

#[test]
fn thai_summaries_match_by_words() {
    let (_d, mut conn) = db();
    summary(&mut conn, "sum-th", PROJ, "การประชุมในวันจันทร์");
    assert_eq!(
        requests(&conn, "ประชุมวันจันทร์", PROJ),
        vec!["การประชุมในวันจันทร์"]
    );
    assert_eq!(requests(&conn, "วันใน", PROJ), vec!["การประชุมในวันจันทร์"]);
}

#[test]
fn update_and_delete_keep_both_indexes_in_sync() {
    let (_d, mut conn) = db();
    let id = obs(&mut conn, "m", PROJ, "งานบ้าน", "ไปในสวนตอนเช้า");
    assert_eq!(titles(&conn, "เช้าไป", PROJ).len(), 1);
    let text = "นอนอยู่บ้านทั้งวัน";
    conn.execute(
        "UPDATE observations SET narrative = ?1, seg = ?2 WHERE id = ?3",
        (
            text,
            search::observation_shadow("งานบ้าน", None, Some(text), &[], &[]),
            id,
        ),
    )
    .unwrap();
    assert!(titles(&conn, "เช้าไป", PROJ).is_empty());
    assert_eq!(titles(&conn, "วันอยู่", PROJ), vec!["งานบ้าน"]);
    conn.execute("DELETE FROM observations WHERE id = ?1", [id])
        .unwrap();
    assert!(titles(&conn, "อยู่บ้านทั้งวัน", PROJ).is_empty());
    for t in [
        "observations_fts",
        "observations_fts_tri",
        "summaries_fts",
        "summaries_fts_tri",
    ] {
        // External-content tables: integrity-check fails when the index holds a stale row.
        conn.execute(
            &format!("INSERT INTO {t}({t}) VALUES('integrity-check')"),
            [],
        )
        .unwrap();
    }
}

// ---- Latin FTS path (worker query-semantics / any-term / empty-input) ----

fn latin_db() -> (tempfile::TempDir, Connection) {
    let (d, mut conn) = db();
    obs(
        &mut conn,
        "obs-1",
        "fts-project",
        "Plugin version cleanup",
        "We fixed the orphaned plugin version left behind by the installer.",
    );
    obs(
        &mut conn,
        "obs-2",
        "fts-project",
        "Plugin cleanup",
        "This mention has plugin and version but not the missing term.",
    );
    summary(
        &mut conn,
        "sum-1",
        "fts-project",
        "Trace orphaned plugin version mismatch during startup",
    );
    obs(
        &mut conn,
        "retry",
        "proj",
        "Payment retry limit raised",
        "The charge retry limit went from three to five after the outage",
    );
    obs(
        &mut conn,
        "retry-only",
        "proj",
        "Retry backoff",
        "Exponential backoff between attempts",
    );
    obs(
        &mut conn,
        "auth",
        "proj",
        "Login token lifetime",
        "Access tokens now expire after eight days",
    );
    obs(
        &mut conn,
        "glued",
        "proj",
        "payload解析 retry重试 limit限制",
        "mixed-script note",
    );
    summary(
        &mut conn,
        "sum-retry",
        "proj",
        "Raise the payment retry limit after the outage",
    );
    summary(&mut conn, "sum-retry-only", "proj", "Retry policy review");
    summary(
        &mut conn,
        "sum-glued",
        "proj",
        "payload解析 retry重试 limit限制",
    );
    summary(
        &mut conn,
        "sum-auth",
        "proj",
        "Shorten the login token lifetime",
    );
    (d, conn)
}

#[test]
fn latin_terms_are_anded_not_phrased() {
    let (_d, conn) = latin_db();
    assert_eq!(
        titles(&conn, "orphaned plugin version", "fts-project"),
        vec!["Plugin version cleanup"]
    );
    assert_eq!(
        titles(&conn, "version orphaned", "fts-project"),
        vec!["Plugin version cleanup"]
    );
    assert_eq!(
        requests(&conn, "orphaned plugin version", "fts-project"),
        vec!["Trace orphaned plugin version mismatch during startup"]
    );
    assert_eq!(
        titles(&conn, "orphaned - plugin & version", "fts-project"),
        vec!["Plugin version cleanup"]
    );
    assert_eq!(
        requests(&conn, "orphaned — plugin version", "fts-project"),
        vec!["Trace orphaned plugin version mismatch during startup"]
    );
}

#[test]
fn long_queries_require_every_word_and_do_not_overflow() {
    let (_d, conn) = latin_db();
    let wall: String = (0..1000).map(|i| format!("w{i} ")).collect();
    let mut o = opts("fts-project");
    o.filters.types = vec!["discovery".into()];
    o.filters.date_start = Some(0);
    o.filters.date_end = Some(i64::MAX);
    o.filters.concepts = vec!["c".into()];
    o.filters.files = vec!["f".into()];
    assert!(search_observations(&conn, &wall, &o).unwrap().is_empty());
    assert!(
        search_summaries(&conn, &wall, &opts("fts-project"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn long_substring_query_requires_every_fragment() {
    // Fragments of longer tokens: FTS (whole tokens) finds nothing, the substring list decides.
    let (_d, mut conn) = db();
    let frags: Vec<String> = (0..40).map(|i| format!("frag{i}x")).collect();
    let body: Vec<String> = frags.iter().map(|f| format!("pre{f}post")).collect();
    obs(
        &mut conn,
        "obs-long",
        "fts-project",
        "Long record",
        &body.join(" "),
    );
    assert_eq!(
        titles(&conn, &frags.join(" "), "fts-project"),
        vec!["Long record"]
    );
    assert!(
        titles(
            &conn,
            &format!("{} absentfragment", frags.join(" ")),
            "fts-project"
        )
        .is_empty()
    );
}

#[test]
fn natural_language_question_widens_to_any_term() {
    let (_d, conn) = latin_db();
    let q = "when did we change the payment retry limit";
    let rows = titles(&conn, q, "proj");
    assert!(!rows.is_empty());
    assert_eq!(rows[0], "Payment retry limit raised");
    assert_eq!(
        requests(&conn, q, "proj")[0],
        "Raise the payment retry limit after the outage"
    );
    assert!(titles(&conn, q, "other").is_empty());
}

#[test]
fn keyword_queries_stay_strict() {
    let (_d, conn) = latin_db();
    assert_eq!(
        titles(&conn, "payment retry limit", "proj"),
        vec!["Payment retry limit raised"]
    );
    assert_eq!(
        requests(&conn, "payment retry limit", "proj"),
        vec!["Raise the payment retry limit after the outage"]
    );
    assert!(titles(&conn, "nonexistentterm", "proj").is_empty());
    assert!(titles(&conn, "outage dashboards", "proj").is_empty());
}

#[test]
fn substring_beats_any_term_for_latin_glued_to_ideographs() {
    let (_d, conn) = latin_db();
    assert_eq!(
        titles(&conn, "payload retry limit", "proj"),
        vec!["payload解析 retry重试 limit限制"]
    );
    assert_eq!(
        requests(&conn, "payload retry limit", "proj"),
        vec!["payload解析 retry重试 limit限制"]
    );
}

#[test]
fn widened_results_page_cleanly() {
    let (_d, conn) = latin_db();
    let q = "how was the retry handled";
    let all = search_observations(&conn, q, &opts("proj")).unwrap();
    assert_eq!(all.len(), 2);
    let mut o = opts("proj");
    o.limit = 1;
    o.offset = 1;
    let second: Vec<i64> = search_observations(&conn, q, &o)
        .unwrap()
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(second, vec![all[1].id]);
    o.offset = 5;
    assert!(search_observations(&conn, q, &o).unwrap().is_empty());
}

#[test]
fn hostile_match_syntax_never_errors() {
    let (_d, conn) = latin_db();
    for q in [
        "''",
        "C:\\temp",
        "say \"hi",
        "100%",
        "a-b",
        "NOT",
        "file_1.txt",
        "*",
        "(",
        "\"",
        "ab",
        "ประชุม\"",
        "用户%验证",
    ] {
        search_observations(&conn, q, &opts("proj")).unwrap_or_else(|e| panic!("{q}: {e}"));
        search_summaries(&conn, q, &opts("proj")).unwrap_or_else(|e| panic!("{q}: {e}"));
        search_user_prompts(&conn, q, &opts("proj")).unwrap_or_else(|e| panic!("{q}: {e}"));
    }
}

#[test]
fn empty_query_needs_a_filter() {
    let (_d, mut conn) = db();
    obs(&mut conn, "m", "empty-input-project", "Only", "row");
    prompt(&mut conn, "empty-input-project", "hello there", None);
    let none = SearchOptions::default();
    assert!(search_observations(&conn, "", &none).unwrap().is_empty());
    assert!(search_summaries(&conn, "  ", &none).unwrap().is_empty());
    assert!(search_user_prompts(&conn, "", &none).unwrap().is_empty());
    assert_eq!(
        search_observations(&conn, "", &opts("empty-input-project"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        search_user_prompts(&conn, "", &opts("empty-input-project"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        search_user_prompts(&conn, "there", &opts("empty-input-project"))
            .unwrap()
            .len(),
        1
    );
    assert!(
        search_user_prompts(&conn, "absent", &opts("empty-input-project"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn type_date_concept_and_file_filters_apply() {
    let (_d, mut conn) = db();
    let mk = |t: &str, epoch: i64, concept: &str, file: &str| NewObservation {
        memory_session_id: "m".into(),
        project: "p".into(),
        obs_type: t.into(),
        title: format!("deploy {t} {epoch}"),
        concepts: vec![concept.into()],
        files_modified: vec![file.into()],
        created_at_epoch: Some(epoch),
        ..Default::default()
    };
    insert_observation(&mut conn, &mk("bugfix", 10, "gotcha", "src/a.rs")).unwrap();
    insert_observation(&mut conn, &mk("feature", 20, "pattern", "src/b.rs")).unwrap();
    insert_observation(&mut conn, &mk("bugfix", 30, "pattern", "lib/c.rs")).unwrap();
    let run = |f: Filters, order: Order| -> Vec<String> {
        search_observations(
            &conn,
            "deploy",
            &SearchOptions {
                filters: f,
                order,
                ..Default::default()
            },
        )
        .unwrap()
        .into_iter()
        .map(|o| o.title)
        .collect()
    };
    let p = || Filters {
        project: Some("p".into()),
        ..Default::default()
    };
    assert_eq!(
        run(
            Filters {
                types: vec!["bugfix".into()],
                ..p()
            },
            Order::DateAsc
        ),
        vec!["deploy bugfix 10", "deploy bugfix 30"]
    );
    assert_eq!(
        run(
            Filters {
                date_start: Some(15),
                date_end: Some(30),
                ..p()
            },
            Order::DateDesc
        ),
        vec!["deploy bugfix 30", "deploy feature 20"]
    );
    assert_eq!(
        run(
            Filters {
                concepts: vec!["gotcha".into()],
                ..p()
            },
            Order::Relevance
        ),
        vec!["deploy bugfix 10"]
    );
    assert_eq!(
        run(
            Filters {
                files: vec!["src/".into()],
                ..p()
            },
            Order::DateAsc
        ),
        vec!["deploy bugfix 10", "deploy feature 20"]
    );
}

// ---- ICU version ----

#[test]
fn icu_version_matches_lockfile_and_is_stored() {
    let lock =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock")).unwrap();
    let locked = lock
        .split("[[package]]")
        .find(|p| p.contains("name = \"icu_segmenter\""))
        .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = \"")))
        .map(|v| v.trim_end_matches('"').to_string())
        .unwrap();
    assert_eq!(ICU_SEGMENTER_VERSION, locked);

    let (_d, mut conn) = db();
    let id = obs(&mut conn, "m", PROJ, "งานบ้าน", "ไปในสวนตอนเช้า");
    assert_eq!(
        ensure_segmenter_version(&mut conn).unwrap(),
        0,
        "first stamp re-segments nothing"
    );
    let stored: String = conn
        .query_row(
            "SELECT value FROM memory_meta WHERE key = 'icu_segmenter'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, ICU_SEGMENTER_VERSION);

    // Simulate an older segmentation: stale seg + old version stamp.
    conn.execute("UPDATE observations SET seg = 'stale' WHERE id = ?1", [id])
        .unwrap();
    conn.execute(
        "UPDATE memory_meta SET value = '0.0.0' WHERE key = 'icu_segmenter'",
        [],
    )
    .unwrap();
    // "ในไป": only the word index answers it (trigram needs the glued run, LIKE the substring).
    assert!(titles(&conn, "ในไป", PROJ).is_empty());
    assert_eq!(ensure_segmenter_version(&mut conn).unwrap(), 1);
    assert_eq!(titles(&conn, "ในไป", PROJ), vec!["งานบ้าน"]);
}

// ---- Thai retrieval set: top-3 >= 19/20 ----

const THAI_DOCS: &[(&str, &str)] = &[
    (
        "แก้บั๊กการเชื่อมต่อฐานข้อมูล",
        "การเชื่อมต่อฐานข้อมูลหลุดเมื่อเซิร์ฟเวอร์รีสตาร์ท จึงเพิ่มการลองใหม่อัตโนมัติ",
    ),
    (
        "ปรับหน้าตาแดชบอร์ด",
        "เปลี่ยนสีปุ่มและจัดวางการ์ดบนแดชบอร์ดใหม่ให้อ่านง่ายขึ้น",
    ),
    ("ระบบแจ้งเตือนทางอีเมล", "ส่งอีเมลแจ้งเตือนเมื่องานล้มเหลวเกินสามครั้ง"),
    ("การสำรองข้อมูลรายวัน", "ตั้งเวลาสำรองข้อมูลทุกเที่ยงคืนและเก็บไว้เจ็ดวัน"),
    ("ภาษีในใบแจ้งหนี้", "คำนวณภาษีมูลค่าเพิ่มเจ็ดเปอร์เซ็นต์ก่อนออกใบแจ้งหนี้"),
    ("ระบบสมาชิก", "บังคับให้รหัสผ่านยาวอย่างน้อยสิบสองตัวอักษร"),
    (
        "รายงานประจำเดือน",
        "สรุปยอดขายแยกตามสาขาและส่งให้ผู้จัดการทุกสิ้นเดือน",
    ),
    ("คลังสินค้า", "ตัดสต็อกสินค้าอัตโนมัติเมื่อมีคำสั่งซื้อเข้ามา"),
    ("การแปลภาษาในแอป", "เพิ่มคำแปลภาษาไทยให้เมนูตั้งค่าทั้งหมด"),
    ("ความเร็วหน้าเว็บ", "บีบอัดรูปภาพและเปิดแคชเพื่อให้หน้าเว็บโหลดเร็วขึ้น"),
    (
        "บันทึกการทำงานของระบบ",
        "แยกไฟล์บันทึกตามวันและลบไฟล์เก่ากว่าสามสิบวัน",
    ),
    ("การชำระเงิน", "รองรับการสแกนคิวอาร์โค้ดพร้อมเพย์เพื่อชำระเงิน"),
    ("ปฏิทินทีม", "ซิงค์ตารางนัดหมายกับปฏิทินของทีมทุกสิบห้านาที"),
    ("การจัดส่งพัสดุ", "คำนวณค่าขนส่งตามน้ำหนักพัสดุและระยะทาง"),
    ("แชทบอทตอบลูกค้า", "บอทตอบคำถามที่พบบ่อยของลูกค้าตลอดยี่สิบสี่ชั่วโมง"),
    ("สิทธิ์การเข้าถึงไฟล์", "จำกัดสิทธิ์ให้เฉพาะผู้ดูแลระบบลบเอกสารได้"),
    ("นำเข้าข้อมูล", "อ่านไฟล์เอ็กเซลแล้วตรวจสอบคอลัมน์ก่อนบันทึกลงตาราง"),
    (
        "เครื่องพิมพ์ใบเสร็จ",
        "แก้ปัญหาเครื่องพิมพ์ใบเสร็จพิมพ์ภาษาไทยเป็นตัวอักษรเพี้ยน",
    ),
    ("ระบบลางาน", "พนักงานยื่นใบลาพักร้อนและหัวหน้าอนุมัติผ่านมือถือ"),
    ("ตรวจจับการทุจริต", "ตรวจจับธุรกรรมผิดปกติเมื่อมียอดโอนสูงกว่าค่าเฉลี่ยมาก"),
];

const THAI_DISTRACTORS: &[(&str, &str)] = &[
    ("ย้ายฐานข้อมูล", "ย้ายฐานข้อมูลลูกค้าไปเซิร์ฟเวอร์ใหม่"),
    ("ปุ่มดาวน์โหลด", "เพิ่มปุ่มดาวน์โหลดรายงานเป็นไฟล์พีดีเอฟ"),
    ("อีเมลต้อนรับ", "ส่งอีเมลต้อนรับสมาชิกใหม่หลังสมัคร"),
    ("รูปโปรไฟล์", "อัปโหลดรูปภาพโปรไฟล์ได้ไม่เกินห้าเมกะไบต์"),
    ("ตารางเวรพนักงาน", "จัดตารางเวรพนักงานกะดึกทุกสัปดาห์"),
    ("ลูกค้าคืนสินค้า", "ลูกค้าคืนสินค้าได้ภายในเจ็ดวันพร้อมใบเสร็จ"),
];

const THAI_QUERIES: &[&str] = &[
    "ฐานข้อมูลหลุด",
    "สีปุ่ม",
    "อีเมลแจ้งเตือน",
    "เที่ยงคืนสำรองข้อมูล",
    "ภาษีมูลค่าเพิ่ม",
    "รหัสผ่านยาว",
    "ยอดขาย สาขา",
    "ตัดสต็อก",
    "คำแปลเมนู",
    "บีบอัดรูปภาพ",
    "ไฟล์บันทึกเก่า",
    "พร้อมเพย์",
    "ตารางนัดหมาย",
    "ค่าขนส่งพัสดุ",
    "คำถามที่พบบ่อย",
    "ผู้ดูแลระบบลบเอกสาร",
    "ไฟล์เอ็กเซล",
    "ตัวอักษรเพี้ยน",
    "อนุมัติใบลา",
    "ธุรกรรมผิดปกติ",
];

#[test]
fn thai_retrieval_set_top3_at_least_19_of_20() {
    assert!(THAI_QUERIES.len() >= 20 && THAI_QUERIES.len() == THAI_DOCS.len());
    let (_d, mut conn) = db();
    let mut want = Vec::new();
    for (i, (t, n)) in THAI_DOCS.iter().enumerate() {
        want.push(obs_at(
            &mut conn,
            "m",
            PROJ,
            t,
            n,
            1_700_000_000_000 + i as i64,
        ));
    }
    for (t, n) in THAI_DISTRACTORS {
        obs(&mut conn, "m", PROJ, t, n);
    }
    let mut misses = Vec::new();
    for (q, id) in THAI_QUERIES.iter().zip(&want) {
        let top: Vec<i64> = search_observations(&conn, q, &opts(PROJ))
            .unwrap()
            .iter()
            .take(3)
            .map(|o| o.id)
            .collect();
        if !top.contains(id) {
            misses.push(*q);
        }
    }
    assert!(misses.len() <= 1, "top-3 misses: {misses:?}");
    const { assert!(search::MAX_SUBSTRING_TERMS >= 500) };
}

// ---- P15 any-term query: dedup, cap, document-frequency drop ----

#[test]
fn any_term_query_dedups_case_insensitively_before_the_cap() {
    let (_d, mut conn) = db();
    obs(&mut conn, "m", "p15a", "only the bar word", "zzz one");
    // 58 repeats of foo/FOO, then bar, then a token no row has: dedup leaves 3 terms.
    let q = format!("{} bar nowhere", "foo FOO ".repeat(29));
    assert_eq!(titles(&conn, &q, "p15a"), vec!["only the bar word"]);
}

#[test]
fn any_term_query_caps_at_40_terms() {
    let (_d, mut conn) = db();
    obs(&mut conn, "m", "p15b", "early term row", "w3 here");
    obs(&mut conn, "m", "p15b", "late term row", "w45 here");
    let q: String = (0..60).map(|i| format!("w{i} ")).collect();
    assert_eq!(titles(&conn, &q, "p15b"), vec!["early term row"]);
}

#[test]
fn any_term_query_drops_common_tokens_when_a_rare_one_exists() {
    let (_d, mut conn) = db();
    for i in 0..25 {
        obs(
            &mut conn,
            "m",
            "p15c",
            &format!("filler {i}"),
            "common stuff",
        );
    }
    obs(&mut conn, "m", "p15c", "target row", "common rareword");
    let got = titles(&conn, "common rareword missingtoken", "p15c");
    assert_eq!(got, vec!["target row"]);
}

#[test]
fn any_term_query_keeps_the_rarest_when_every_token_is_common() {
    let (_d, mut conn) = db();
    for i in 0..25 {
        let words = if i < 3 {
            "alpha beta"
        } else {
            "alpha beta gamma"
        };
        obs(&mut conn, "m", "p15d-other", &format!("row {i}"), words);
    }
    obs(&mut conn, "m", "p15d", "beta only", "beta");
    obs(&mut conn, "m", "p15d", "alpha only", "alpha");
    // df: alpha 26, beta 26, gamma 23 of 52 rows: all >= 30%; rarest (gamma) is kept alone.
    obs(&mut conn, "m", "p15d", "gamma only", "gamma");
    let got = titles(&conn, "alpha beta gamma", "p15d");
    assert_eq!(got, vec!["gamma only"]);
}

// ---- P17 prompt search: all terms any order, BM25 ----

#[test]
fn prompt_search_matches_all_terms_in_any_order() {
    let (_d, mut conn) = db();
    prompt(
        &mut conn,
        "p17",
        "there is a bug in token auth today",
        Some(1),
    );
    prompt(&mut conn, "p17", "token auth works", Some(2));
    let got = search_user_prompts(&conn, "auth token bug", &opts("p17")).unwrap();
    assert_eq!(got.len(), 1);
    assert!(got[0].prompt_text.contains("bug in token auth"));
}

#[test]
fn prompt_search_ranks_by_bm25_then_newest() {
    let (_d, mut conn) = db();
    let long = format!("auth token bug {}", "filler ".repeat(40));
    prompt(&mut conn, "p17b", &long, Some(5));
    prompt(&mut conn, "p17b", "auth token bug", Some(1));
    prompt(&mut conn, "p17b", "bug token auth", Some(3));
    let got: Vec<i64> = search_user_prompts(&conn, "auth token bug", &opts("p17b"))
        .unwrap()
        .iter()
        .map(|p| p.created_at_epoch)
        .collect();
    // short prompts beat the long one; equal scores: newest (3) before 1
    assert_eq!(got, vec![3, 1, 5]);
}
