//! `!work sync` and the `/work` Taskboard store (docs/work-board.md): sprint filter, assigned
//! items and their parents, incremental comments, the read-time board model, scope failures,
//! the generic-layout fallback and the `!work sync` command.

use crate::azdo_fake::{FakeAzdo, Request, Taskboard};
use crate::fake;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bot::work::azdo::AzdoConfig;
use bot::work::board::{self, BoardStore, MINE, PARENT};
use bot::work::board_sync::{BoardSync, Outcome, Step, SyncProgress, parse_scopes, progress_embed};
use bot::work::{Config, Store, Work, WorkHost};
use chrono::NaiveDate;
use serde_json::{Value, json};
use twilight_model::id::Id;

const ME: &str = "me@x.com";
const TEAM: &str = "TeamA";

fn azdo_cfg(url: &str) -> AzdoConfig {
    AzdoConfig {
        org_url: url.to_owned(),
        project: "Proj".to_owned(),
        team: TEAM.to_owned(),
        pat: "pat".to_owned(),
        api_version: "7.1".to_owned(),
        iteration_path: String::new(),
        assignee: String::new(),
        http_timeout: Duration::from_secs(10),
        retry_unit: Duration::ZERO,
    }
}

#[allow(clippy::too_many_arguments)]
fn raw(
    id: i64,
    kind: &str,
    state: &str,
    mail: &str,
    parent: Option<i64>,
    rank: Option<f64>,
    remaining: Option<f64>,
    rev: i64,
) -> Value {
    let mut f = json!({
        "System.Title": format!("item {id}"),
        "System.State": state,
        "System.WorkItemType": kind,
        "System.AssignedTo": {"displayName": format!("N {mail}"), "uniqueName": mail},
        "System.Description": "<p>raw <b>html</b></p>",
    });
    if let Some(p) = parent {
        f["System.Parent"] = json!(p);
    }
    if let Some(r) = rank {
        f["Microsoft.VSTS.Common.BacklogPriority"] = json!(r);
    }
    if let Some(r) = remaining {
        f["Microsoft.VSTS.Scheduling.RemainingWork"] = json!(r);
    }
    let relations = parent.map_or(json!([]), |p| {
        json!([{"rel": "System.LinkTypes.Hierarchy-Reverse",
                "url": format!("https://x/_apis/wit/workItems/{p}"),
                "attributes": {"name": "Parent"}}])
    });
    json!({"id": id, "rev": rev, "fields": f, "relations": relations})
}

fn iteration(id: &str, name: &str, path: &str, start: &str, finish: &str, frame: &str) -> Value {
    json!({"id": id, "name": name, "path": path,
           "attributes": {"startDate": format!("{start}T00:00:00Z"),
                          "finishDate": format!("{finish}T00:00:00Z"), "timeFrame": frame}})
}

fn comment(id: i64, date: &str) -> Value {
    json!({"id": id, "text": format!("<p>c{id}</p>"), "createdDate": date,
           "createdBy": {"displayName": "Ann", "uniqueName": "ann@x.com"}})
}

/// Sp 1 (Phase 1) holds 10 (mine, parent 100), 11 (someone else's, parent 100), 12 (mine,
/// parentless); 100 sits in no synced sprint and belongs to someone else.
fn base() -> Taskboard {
    Taskboard {
        iterations: vec![
            iteration(
                "it1",
                "Sp 1",
                "Proj\\Phase 1\\Sp 1",
                "2026-11-16",
                "2026-11-27",
                "current",
            ),
            iteration(
                "it2",
                "Sp 1",
                "Proj\\Phase 2\\Sp 1",
                "2026-12-01",
                "2026-12-12",
                "future",
            ),
            iteration(
                "it3",
                "Sp 12",
                "Proj\\Phase 2\\Sp 12",
                "2027-01-04",
                "2027-01-15",
                "future",
            ),
            iteration("x1", "Sp1", "Proj\\Sp1", "2026-01-01", "2026-01-02", "past"),
            iteration(
                "x2",
                "Sprint 1",
                "Proj\\Sprint 1",
                "2026-01-01",
                "2026-01-02",
                "past",
            ),
            iteration(
                "x3",
                "Sp 0",
                "Proj\\Sp 0",
                "2026-01-01",
                "2026-01-02",
                "past",
            ),
        ],
        sprint_items: vec![("it1".into(), vec![10, 11, 12])],
        columns: vec![
            json!({"name": "To Do", "order": 0, "mappings": [{"workItemType": "Task", "state": "New"}]}),
            json!({"name": "In Progress", "order": 1, "mappings": [{"workItemType": "Task", "state": "In Progress"}]}),
            json!({"name": "Done", "order": 2, "mappings": [{"workItemType": "Task", "state": "Done"}]}),
        ],
        working_days: ["monday", "tuesday", "wednesday", "thursday", "friday"]
            .map(String::from)
            .to_vec(),
        items: vec![
            raw(
                10,
                "Task",
                "In Progress",
                ME,
                Some(100),
                Some(2.0),
                Some(3.5),
                1,
            ),
            raw(
                11,
                "Task",
                "New",
                "other@x.com",
                Some(100),
                Some(1.0),
                Some(9.0),
                1,
            ),
            raw(12, "Task", "New", ME, None, None, Some(1.0), 1),
            raw(
                100,
                "Product Backlog Item",
                "Committed",
                "other@x.com",
                None,
                Some(5.0),
                None,
                1,
            ),
        ],
        types: vec![
            json!({"name": "Task", "referenceName": "Microsoft.VSTS.WorkItemTypes.Task", "color": "F2CB1D",
                   "icon": {"url": "ICON/task.svg"},
                   "states": [{"name": "New", "color": "b2b2b2", "category": "Proposed"},
                              {"name": "In Progress", "color": "007acc", "category": "InProgress"},
                              {"name": "Blocked", "color": "cc0000", "category": "InProgress"},
                              {"name": "Done", "color": "339933", "category": "Completed"}]}),
            json!({"name": "Product Backlog Item", "referenceName": "Microsoft.VSTS.WorkItemTypes.ProductBacklogItem",
                   "color": "009CCC", "states": [{"name": "Committed", "color": "007acc", "category": "InProgress"}]}),
        ],
        process_id: Some("proc-1".into()),
        layout_status: 200,
        comments: vec![(10, vec![vec![comment(1, "2026-11-20T01:00:00Z")]])],
        fail_teams: Vec::new(),
        team_sprint_items: Vec::new(),
    }
}

/// A fake whose board the test edits between syncs. `ICON/` in a type's icon url is replaced
/// by the fake's own url so the icon fetch stays inside `org_url`.
fn live(board: Taskboard) -> (FakeAzdo, Arc<Mutex<Taskboard>>) {
    let shared = Arc::new(Mutex::new(board));
    let read = shared.clone();
    let fake = FakeAzdo::start(move |req: &Request| {
        read.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .reply(req)
    });
    {
        let mut b = shared.lock().unwrap();
        for t in &mut b.types {
            if let Some(u) = t["icon"]["url"].as_str() {
                t["icon"]["url"] = json!(u.replace("ICON", &fake.url));
            }
        }
    }
    (fake, shared)
}

struct Rig {
    sync: Arc<BoardSync>,
    store: Arc<BoardStore>,
    _tmp: crate::scratch::Scratch,
}

fn rig(url: &str, assignee: &str, scopes: &[&str]) -> Rig {
    let tmp = crate::scratch::Scratch::new();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let store = Arc::new(BoardStore::new(
        conn,
        "Microsoft.VSTS.Scheduling.RemainingWork",
        assignee,
    ));
    let raw: Vec<String> = scopes.iter().map(|s| s.to_string()).collect();
    let sync = Arc::new(BoardSync::new(
        azdo_cfg(url),
        store.clone(),
        parse_scopes(&raw, "Proj", TEAM),
        assignee,
    ));
    Rig {
        sync,
        store,
        _tmp: tmp,
    }
}

fn scope() -> String {
    format!("Proj/{TEAM}")
}

fn roles(store: &BoardStore, iteration: &str) -> HashMap<i64, String> {
    store.members(&scope(), iteration).into_iter().collect()
}

fn comment_calls(fake: &FakeAzdo) -> Vec<String> {
    fake.requests()
        .iter()
        .filter(|r| r.path().ends_with("/comments"))
        .map(|r| r.path().to_owned())
        .collect()
}

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 20).unwrap()
}

// ── Sync ──────────────────────────────────────────────────────────

#[test]
fn sprint_filter_keeps_only_sp_n() {
    for kept in ["Sp 1", "Sp 12"] {
        assert!(board::sprint_number(kept).is_ok(), "{kept} must be kept");
    }
    assert_eq!(board::sprint_number("Sp 12"), Ok(12));
    for skipped in [
        "Sp1", "SP 1", "Sprint 1", "Sp 1a", "Sp 0", "Sp 1 ", " Sp 1", "Sp  1",
    ] {
        assert!(
            board::sprint_number(skipped).is_err(),
            "{skipped:?} must be skipped"
        );
    }
}

#[tokio::test]
async fn sync_stores_only_the_sp_n_sprints_of_the_team() {
    let (fake, _board) = live(base());
    let r = rig(&fake.url, ME, &[]);
    r.sync.run().await.expect("sync");
    let tree = r.store.tree_at(today());
    assert_eq!(tree.len(), 1);
    let names: Vec<&str> = tree[0].sprints.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Sp 1", "Sp 1", "Sp 12"]);
}

#[tokio::test]
async fn sync_keeps_assigned_items_and_their_parents() {
    let (fake, _board) = live(base());
    let r = rig(&fake.url, ME, &[]);
    let report = r.sync.run().await.expect("sync");
    let got = roles(&r.store, "it1");
    assert_eq!(got.get(&10).map(String::as_str), Some(MINE));
    assert_eq!(got.get(&12).map(String::as_str), Some(MINE));
    assert_eq!(got.get(&100).map(String::as_str), Some(PARENT), "{got:?}");
    assert!(
        !got.contains_key(&11),
        "someone else's sibling is not synced"
    );
    assert!(r.store.item(11).is_none());
    let parent = r.store.item(100).expect("parent stored");
    assert_eq!(parent.header.assigned_mail, "other@x.com");
    assert_eq!((report.items, report.parents, report.sprints), (3, 1, 3));
    // The parent sits in no synced sprint: it was read by a second `$expand=all` call.
    let reads: Vec<String> = fake
        .requests()
        .iter()
        .filter(|q| q.path().ends_with("/_apis/wit/workitems"))
        .map(|q| q.query("ids").unwrap_or_default())
        .collect();
    assert_eq!(reads, ["10,11,12", "100"], "{reads:?}");
    assert!(
        fake.requests()
            .iter()
            .filter(|q| q.path().ends_with("/_apis/wit/workitems"))
            .all(|q| q.query("$expand").as_deref() == Some("all"))
    );
    // HTML stays raw in the store.
    let detail = r.store.item(10).unwrap();
    assert_eq!(
        detail.fields["System.Description"],
        "<p>raw <b>html</b></p>"
    );
    assert_eq!(detail.relations[0].id, Some(100));
    assert_eq!(detail.relations[0].title.as_deref(), Some("item 100"));
}

#[tokio::test]
async fn assignee_match_ignores_case() {
    let mut b = base();
    b.items[2] = raw(12, "Task", "New", "ME@X.COM", None, None, None, 1);
    let (fake, _board) = live(b);
    let r = rig(&fake.url, "Me@x.com", &[]);
    r.sync.run().await.expect("sync");
    let got = roles(&r.store, "it1");
    assert_eq!(got.get(&12).map(String::as_str), Some(MINE), "{got:?}");
    assert_eq!(got.get(&10).map(String::as_str), Some(MINE), "{got:?}");
}

#[tokio::test]
async fn resync_drops_an_item_that_left_the_sprint() {
    let mut b = base();
    b.comments
        .push((12, vec![vec![comment(7, "2026-11-21T00:00:00Z")]]));
    let (fake, board) = live(b);
    let r = rig(&fake.url, ME, &[]);
    r.sync.run().await.expect("first sync");
    assert!(r.store.item(12).is_some());
    assert_eq!(r.store.item(12).unwrap().comments.len(), 1);
    board.lock().unwrap().sprint_items = vec![("it1".into(), vec![10, 11])];
    r.sync.run().await.expect("second sync");
    assert!(r.store.item(12).is_none(), "12 left every synced sprint");
    assert!(!roles(&r.store, "it1").contains_key(&12));
    assert!(r.store.item(10).is_some());
    assert!(
        r.store.item(100).is_some(),
        "the parent still has a child here"
    );
}

#[tokio::test]
async fn comments_reread_only_when_rev_changed() {
    let (fake, board) = live(base());
    let r = rig(&fake.url, ME, &[]);
    r.sync.run().await.expect("first sync");
    let first = comment_calls(&fake).len();
    assert_eq!(first, 3, "10, 12 and parent 100 are new");
    r.sync.run().await.expect("second sync");
    assert_eq!(
        comment_calls(&fake).len(),
        first,
        "nothing changed: no comment read"
    );
    board.lock().unwrap().items[0] = raw(
        10,
        "Task",
        "In Progress",
        ME,
        Some(100),
        Some(2.0),
        Some(3.5),
        2,
    );
    r.sync.run().await.expect("third sync");
    let calls = comment_calls(&fake);
    assert_eq!(calls.len(), first + 1);
    assert!(
        calls.last().unwrap().ends_with("/workItems/10/comments"),
        "{calls:?}"
    );
    assert_eq!(r.store.item(10).unwrap().comments.len(), 1);
}

#[tokio::test]
async fn comments_follow_the_continuation_token() {
    let mut b = base();
    b.comments = vec![(
        10,
        vec![
            vec![
                comment(1, "2026-11-18T00:00:00Z"),
                comment(2, "2026-11-19T00:00:00Z"),
            ],
            vec![comment(3, "2026-11-20T00:00:00Z")],
        ],
    )];
    let (fake, _board) = live(b);
    let r = rig(&fake.url, ME, &[]);
    let report = r.sync.run().await.expect("sync");
    let detail = r.store.item(10).unwrap();
    let ids: Vec<i64> = detail.comments.iter().map(|c| c.comment_id).collect();
    assert_eq!(ids, [3, 2, 1], "every page, newest first");
    assert_eq!(detail.comments[0].html, "<p>c3</p>");
    assert_eq!(detail.comments[0].author_mail, "ann@x.com");
    assert_eq!(report.comments, 3);
    let tokens: Vec<Option<String>> = fake
        .requests()
        .iter()
        .filter(|q| q.path().ends_with("/workItems/10/comments"))
        .map(|q| q.query("continuationToken"))
        .collect();
    assert_eq!(tokens, [None, Some("1".to_owned())]);
}

// ── Board model ───────────────────────────────────────────────────

#[tokio::test]
async fn board_places_cards_by_column_mapping_and_falls_back_by_category() {
    let mut b = base();
    b.sprint_items = vec![("it1".into(), vec![10, 13, 14, 15])];
    b.items.extend([
        raw(
            13,
            "Task",
            "Blocked",
            ME,
            Some(100),
            Some(1.0),
            Some(2.0),
            1,
        ),
        raw(14, "Bug", "Weird", ME, Some(100), Some(3.0), Some(4.0), 1),
        raw(15, "Task", "New", ME, Some(100), Some(4.0), None, 1),
    ]);
    let (fake, _board) = live(b);
    let r = rig(&fake.url, ME, &[]);
    r.sync.run().await.expect("sync");
    let sb = r
        .store
        .sprint_board_at(&scope(), "it1", today())
        .expect("board");
    let names: Vec<&str> = sb.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["To Do", "In Progress", "Done"]);
    assert_eq!(sb.rows.len(), 1, "{:?}", sb.rows);
    let row = &sb.rows[0];
    assert_eq!(row.item.id, 100);
    let ids = |col: usize| row.cells[col].iter().map(|c| c.id).collect::<Vec<_>>();
    // 14 (Bug, unmapped state, no category) -> first column; 15 mapped New.
    assert_eq!(ids(0), [14, 15]);
    // 13 Blocked shares InProgress with the mapped `In Progress`; rank 1 before 10's rank 2.
    assert_eq!(ids(1), [13, 10]);
    assert!(ids(2).is_empty());
    let totals: Vec<f64> = sb.columns.iter().map(|c| c.total).collect();
    assert_eq!(totals, [4.0, 5.5, 0.0]);
    assert_eq!(row.total, 9.5);
    assert!(sb.types.contains_key("Task"));
    assert_eq!(sb.types["Task"].icon_svg, "<svg/>");
}

#[tokio::test]
async fn board_rows_are_parents_and_parentless_mine_in_rank_order() {
    let mut b = base();
    b.sprint_items = vec![("it1".into(), vec![10, 12, 16])];
    b.items.extend([
        raw(16, "Task", "New", ME, Some(101), Some(1.0), None, 1),
        raw(
            101,
            "Product Backlog Item",
            "Committed",
            ME,
            None,
            Some(1.0),
            None,
            1,
        ),
    ]);
    let (fake, _board) = live(b);
    let r = rig(&fake.url, ME, &[]);
    r.sync.run().await.expect("sync");
    let sb = r.store.sprint_board_at(&scope(), "it1", today()).unwrap();
    let rows: Vec<i64> = sb.rows.iter().map(|r| r.item.id).collect();
    // 101 rank 1, 100 rank 5, 12 parentless without a rank (nulls last).
    assert_eq!(rows, [101, 100, 12]);
    assert!(
        sb.rows[0].item.mine,
        "a row assigned to the owner is flagged mine"
    );
    assert!(!sb.rows[1].item.mine);
    assert!(sb.rows[2].cells.iter().all(Vec::is_empty));
}

#[tokio::test]
async fn duplicate_sprint_names_get_the_phase_label() {
    let (fake, _board) = live(base());
    let r = rig(&fake.url, ME, &[]);
    r.sync.run().await.expect("sync");
    let tree = r.store.tree_at(today());
    let labels: Vec<&str> = tree[0].sprints.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(labels, ["Sp 1 · Phase 1", "Sp 1 · Phase 2", "Sp 12"]);
    let sp = &tree[0].sprints[0];
    assert_eq!((sp.work_days, sp.work_days_left), (10, 6));
    assert_eq!(tree[0].default_sprint.as_deref(), Some("it1"));
    assert_eq!(
        (tree[0].team.as_str(), tree[0].project.as_str()),
        (TEAM, "Proj")
    );
    assert!(tree[0].synced_at.is_some());
}

// ── Failures ──────────────────────────────────────────────────────

fn team_board(team: &str, ids: &[i64]) -> (String, Vec<(String, Vec<i64>)>) {
    (team.to_owned(), vec![("it1".to_owned(), ids.to_vec())])
}

#[tokio::test]
async fn failed_scope_keeps_previous_rows() {
    let mut b = base();
    b.team_sprint_items = vec![
        team_board("TeamA", &[10, 11, 12]),
        team_board("TeamB", &[10, 11]),
    ];
    let (fake, board) = live(b);
    let r = rig(&fake.url, ME, &["Proj/TeamA", "Proj/TeamB"]);
    r.sync.run().await.expect("both scopes");
    let b_members: HashMap<i64, String> =
        r.store.members("Proj/TeamB", "it1").into_iter().collect();
    assert!(!b_members.contains_key(&12), "12 is only on TeamA");
    // TeamA's board loses 12 while TeamB fails: 12 has no member left, but prune waits.
    {
        let mut b = board.lock().unwrap();
        b.fail_teams = vec!["TeamB".into()];
        b.team_sprint_items[0] = team_board("TeamA", &[10, 11]);
    }
    let report = r.sync.run().await.expect("one scope still commits");
    assert_eq!(report.scopes, 1);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, "Proj/TeamB");
    let tree = r.store.tree_at(today());
    let b_node = tree.iter().find(|s| s.scope == "Proj/TeamB").unwrap();
    assert!(b_node.last_error.contains("404"), "{}", b_node.last_error);
    assert_eq!(b_node.sprints.len(), 3, "TeamB's sprints kept");
    let a_node = tree.iter().find(|s| s.scope == "Proj/TeamA").unwrap();
    assert!(a_node.last_error.is_empty());
    assert!(!roles(&r.store, "it1").contains_key(&12));
    assert!(
        r.store.item(12).is_some(),
        "a failed scope blocks pruning for the run"
    );
    // Every scope succeeds again: 12 is pruned.
    board.lock().unwrap().fail_teams.clear();
    r.sync.run().await.expect("both scopes");
    assert!(r.store.item(12).is_none(), "pruned after a full run");
    // Every scope failing is an error.
    board.lock().unwrap().fail_teams = vec!["TeamA".into(), "TeamB".into()];
    assert!(r.sync.run().await.is_err());
}

fn count(fake: &FakeAzdo, pred: impl Fn(&str) -> bool) -> usize {
    fake.requests().iter().filter(|q| pred(q.path())).count()
}

/// TeamA sees Task + PBI, TeamB sees Task + Bug; 12 sits on both boards.
fn two_scopes_one_project() -> Taskboard {
    let mut b = base();
    b.items.push(raw(14, "Bug", "New", ME, None, None, None, 1));
    b.types.push(
        json!({"name": "Bug", "referenceName": "Microsoft.VSTS.WorkItemTypes.Bug",
        "color": "CC293D", "icon": {"url": "ICON/bug.svg"},
        "states": [{"name": "New", "color": "b2b2b2", "category": "Proposed"}]}),
    );
    b.comments
        .push((12, vec![vec![comment(5, "2026-11-21T00:00:00Z")]]));
    b.team_sprint_items = vec![
        team_board("TeamA", &[10, 11, 12]),
        team_board("TeamB", &[12, 14]),
    ];
    b
}

fn assert_type_kept(store: &BoardStore, id: i64, icon: bool) {
    let item = store.item(id).unwrap();
    assert!(
        item.layout.contains("Details"),
        "{id}: layout {:?}",
        item.layout
    );
    let info = item.type_info.unwrap();
    if icon {
        assert_eq!(info.icon_svg, "<svg/>", "{id}: icon");
    }
}

#[tokio::test]
async fn scopes_of_one_project_keep_each_others_type_icons_and_layouts() {
    let (fake, board) = live(two_scopes_one_project());
    let r = rig(&fake.url, ME, &["Proj/TeamA", "Proj/TeamB"]);
    let report = r.sync.run().await.expect("both scopes");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_type_kept(&r.store, 10, true); // Task
    assert_type_kept(&r.store, 100, false); // PBI, only on TeamA
    assert_type_kept(&r.store, 14, true); // Bug, only on TeamB
    // Types, process id, icons and layouts are read once per project; 12's comments once.
    assert_eq!(count(&fake, |p| p.ends_with("/wit/workitemtypes")), 1);
    assert_eq!(count(&fake, |p| p.ends_with("/properties")), 1);
    assert_eq!(count(&fake, |p| p.ends_with("/task.svg")), 1);
    assert_eq!(count(&fake, |p| p.contains(".Task/layout")), 1);
    assert_eq!(count(&fake, |p| p.ends_with("/workItems/12/comments")), 1);
    // TeamA fails before its types are read; TeamB alone must not wipe PBI's layout.
    board.lock().unwrap().fail_teams = vec!["TeamA".into()];
    let report = r.sync.run().await.expect("TeamB commits");
    assert_eq!(report.failed.len(), 1);
    assert_type_kept(&r.store, 100, false);
    assert_type_kept(&r.store, 10, true);
    assert_type_kept(&r.store, 14, true);
}

#[tokio::test]
async fn store_write_failure_records_last_error() {
    let (fake, _board) = live(base());
    let r = rig(&fake.url, ME, &["Proj/TeamA", "Proj/TeamB"]);
    r.sync.run().await.expect("both scopes");
    let conn = common::store::open(&r._tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_b BEFORE INSERT ON azdo_board_sprints WHEN NEW.scope = 'Proj/TeamB'
         BEGIN SELECT RAISE(ABORT, 'forced write failure'); END;",
    )
    .unwrap();
    let report = r.sync.run().await.expect("TeamA commits");
    assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
    let tree = r.store.tree_at(today());
    let b_node = tree.iter().find(|s| s.scope == "Proj/TeamB").unwrap();
    assert!(
        b_node.last_error.contains("forced write failure"),
        "last_error {:?}",
        b_node.last_error
    );
}

#[test]
fn missing_names_the_project_the_http_layer_requires() {
    let tmp = crate::scratch::Scratch::new();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let store = Arc::new(BoardStore::new(conn, "x", ME));
    let mut cfg = azdo_cfg("http://127.0.0.1:1");
    cfg.project = String::new();
    let scopes = parse_scopes(&["Proj/TeamA".into()], "", TEAM);
    let sync = BoardSync::new(cfg, store, scopes, ME);
    assert_eq!(sync.missing(), Some("AZDO_PROJECT"));
}

#[tokio::test]
async fn layout_403_falls_back_to_generic() {
    let mut b = base();
    b.layout_status = 403;
    let (fake, _board) = live(b);
    let r = rig(&fake.url, ME, &[]);
    let report = r
        .sync
        .run()
        .await
        .expect("a layout 403 is not a sync failure");
    assert!(report.failed.is_empty());
    assert_eq!(r.store.item(10).unwrap().layout, "");
    // With the permission the layout is stored.
    let (fake, _board) = live(base());
    let r = rig(&fake.url, ME, &[]);
    r.sync.run().await.unwrap();
    assert!(r.store.item(10).unwrap().layout.contains("Details"));
}

// ── `!work sync` ──────────────────────────────────────────────────

struct NoHost;

impl WorkHost for NoHost {
    fn run(&self, _backend: &str, _prompt: &str, _channel: u64, _job: &str) -> String {
        panic!("!work sync never runs a turn")
    }
    fn prepare_session(&self, _channel: u64) -> Result<PathBuf, String> {
        Ok(std::env::temp_dir())
    }
    fn bind_thread(&self, _thread: u64, _backend: &str, _repo: &str) {}
    fn kill_job(&self, _job: &str) {}
}

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

struct WorkRig {
    work: Arc<Work>,
    discord: Arc<fake::Fake>,
    _tmp: crate::scratch::Scratch,
}

fn work_rig(url: &str, extra: &[(&str, &str)]) -> WorkRig {
    work_rig_with(url, extra, Some(900))
}

fn work_rig_main(url: &str, main: Option<u64>) -> WorkRig {
    work_rig_with(url, &[], main)
}

fn work_rig_with(url: &str, extra: &[(&str, &str)], main: Option<u64>) -> WorkRig {
    let mut pairs = vec![
        ("AZDO_ORG_URL", url),
        ("AZDO_PROJECT", "Proj"),
        ("AZDO_TEAM", TEAM),
        ("AZDO_PAT", "pat"),
        ("AZDO_SYNC_ASSIGNEE", ME),
    ];
    pairs.extend_from_slice(extra);
    let mut cfg = Config::from_settings(&settings(&pairs));
    cfg.azdo.retry_unit = Duration::ZERO;
    let tmp = crate::scratch::Scratch::new();
    let open = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let store = Arc::new(BoardStore::new(
        open(),
        &cfg.sync_sum_field,
        &cfg.sync_assignee,
    ));
    let sync = BoardSync::new(
        cfg.azdo.clone(),
        store,
        parse_scopes(&cfg.sync_scopes, &cfg.azdo.project, &cfg.azdo.team),
        &cfg.sync_assignee,
    );
    let discord = fake::Fake::new();
    let work = Work::new(
        cfg,
        Arc::new(Store::new(open())),
        Arc::new(NoHost),
        fake::new_queue(&discord),
        main,
    );
    work.attach_board(Arc::new(sync), 8766);
    WorkRig {
        work,
        discord,
        _tmp: tmp,
    }
}

impl WorkRig {
    fn texts(&self) -> Vec<String> {
        self.discord
            .lock()
            .sent
            .iter()
            .filter(|(_, m)| m.embeds.is_empty())
            .map(|(_, m)| m.content.clone())
            .collect()
    }
}

#[tokio::test]
async fn work_sync_command_replies_and_posts_the_summary() {
    let (fake, _board) = live(base());
    let r = work_rig(&fake.url, &[]);
    r.work.handle_command(Id::new(900), "sync").await;
    let first = r.texts();
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].starts_with("🔄"), "{first:?}");
    r.work.join_background().await;
    let texts = r.texts();
    assert_eq!(texts.len(), 2, "{texts:?}");
    let summary = &texts[1];
    assert!(summary.starts_with("✅ sync"), "{summary}");
    assert!(summary.contains("1 team · 3 sprint · 3 "), "{summary}");
    assert!(summary.contains("http://127.0.0.1:8766/work"), "{summary}");
    // The status card names the page and the sync time; help lists the command.
    r.work.handle_command(Id::new(900), "status").await;
    r.work.handle_command(Id::new(900), "help").await;
    let texts = r.texts();
    assert!(
        texts[2].contains("🗂️ Taskboard: http://127.0.0.1:8766/work"),
        "{}",
        texts[2]
    );
    assert!(texts[3].contains("`!work sync`"), "{}", texts[3]);
}

#[tokio::test]
async fn work_sync_refuses_without_an_assignee() {
    let fake = FakeAzdo::start(|_req: &Request| panic!("no HTTP call without an assignee"));
    let r = work_rig(
        &fake.url,
        &[("AZDO_SYNC_ASSIGNEE", ""), ("AZDO_ASSIGNEE", "")],
    );
    r.work.handle_command(Id::new(900), "sync").await;
    r.work.join_background().await;
    let texts = r.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("AZDO_SYNC_ASSIGNEE"), "{}", texts[0]);
    assert!(fake.requests().is_empty());
}

#[test]
fn sync_assignee_falls_back_to_assignee() {
    let cfg = Config::from_settings(&settings(&[
        ("AZDO_SYNC_ASSIGNEE", ""),
        ("AZDO_ASSIGNEE", "a@x.com"),
    ]));
    assert_eq!(cfg.sync_assignee, "a@x.com");
    let cfg = Config::from_settings(&settings(&[]));
    assert_eq!(cfg.sync_assignee, "");
    assert!(cfg.sync_scopes.is_empty());
    assert_eq!(
        cfg.sync_sum_field,
        "Microsoft.VSTS.Scheduling.RemainingWork"
    );
    assert_eq!(
        parse_scopes(&["A/B".into(), "bad".into()], "P", "T"),
        [("A".to_owned(), "B".to_owned())]
    );
}

// ── Busy hold and progress card (docs/designs/work-sync-progress.md) ──

/// Polls `cond` up to 15 s: other tests of this binary run syncs too, and `common::busy` is
/// process-wide.
async fn eventually(cond: impl Fn() -> bool) -> bool {
    for _ in 0..300 {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    cond()
}

#[tokio::test]
async fn sync_holds_the_idle_busy_flag() {
    let board = Arc::new(Mutex::new(base()));
    let read = board.clone();
    let stalled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let first = stalled.clone();
    let fake = FakeAzdo::start(move |req: &Request| {
        // The first call stalls so the run is observably in flight.
        if !first.swap(true, std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(600));
        }
        read.lock().unwrap().clone().reply(req)
    });
    let r = rig(&fake.url, ME, &[]);
    let sync = r.sync.clone();
    let run = tokio::spawn(async move { sync.run().await });
    assert!(
        eventually(|| common::busy::active().contains(&"work-sync")).await,
        "no work-sync hold during the run"
    );
    assert!(!run.is_finished(), "run ended before the stall");
    run.await.unwrap().unwrap();
    assert!(
        eventually(|| !common::busy::active().contains(&"work-sync")).await,
        "work-sync still held after run returned"
    );
}

#[tokio::test]
async fn progress_lists_each_step_and_the_outcome() {
    let (fake, _board) = live(base());
    let r = rig(&fake.url, ME, &[]);
    let rx = r.sync.subscribe();
    assert!(rx.borrow().is_none(), "no sync yet");
    let report = r.sync.run().await.unwrap();
    let p = rx.borrow().clone().expect("progress after a run");
    assert_eq!(p.outcome, Some(Outcome::Ok));
    assert_eq!(p.run_id, report.run_id);
    assert!(p.current.is_none());
    // Step text follows the UI language: assert the order and the numbers, not the words.
    let text: Vec<String> = p.steps.iter().map(|s| s.text.clone()).collect();
    assert_eq!(
        text.len(),
        9,
        "sprints, columns, ids, items, parents, types, comments, store, prune: {text:?}"
    );
    assert!(text[0].contains('3'), "3 sprints kept: {}", text[0]);
    assert!(text[3].contains('3'), "3 items read: {}", text[3]);
    assert!(text[6].contains('1'), "1 comment read: {}", text[6]);
    assert!(text[7].contains("store"), "store write step: {}", text[7]);
    assert!(p.steps.iter().all(|s| s.ok), "{text:?}");
}

fn progress(
    steps: &[(&str, bool)],
    current: Option<&str>,
    outcome: Option<Outcome>,
) -> SyncProgress {
    SyncProgress {
        run_id: 1,
        started: std::time::Instant::now(),
        steps: steps
            .iter()
            .map(|(t, ok)| Step {
                scope: "Proj/TeamA".to_owned(),
                text: (*t).to_owned(),
                ok: *ok,
            })
            .collect(),
        current: current.map(str::to_owned),
        outcome,
        ended: None,
        report: None,
    }
}

fn card_text(e: &twilight_model::channel::message::Embed) -> String {
    format!(
        "{} | {} | {}",
        e.author.as_ref().map_or("", |a| a.name.as_str()),
        e.description.as_deref().unwrap_or(""),
        e.fields
            .iter()
            .map(|f| format!("{}={}", f.name, f.value))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

#[test]
fn progress_embed_shows_current_step_and_elapsed() {
    let p = progress(
        &[("sprints: 3 kept", true)],
        Some("Proj/TeamA · comments 2/9"),
        None,
    );
    let now = p.started + Duration::from_secs(65);
    let running = card_text(&progress_embed(&p, now, "http://x/work"));
    assert!(
        running.contains("✅ Proj/TeamA · sprints: 3 kept"),
        "{running}"
    );
    assert!(
        running.contains("⏳ Proj/TeamA · comments 2/9"),
        "{running}"
    );
    assert!(running.contains("⏱️=1m 5s"), "{running}");
    assert!(running.contains("🔄"), "{running}");

    let mut done = progress(&[("store: ok", true)], None, Some(Outcome::Ok));
    done.ended = Some(done.started + Duration::from_secs(7));
    done.report = Some(bot::work::board_sync::SyncReport {
        scopes: 1,
        sprints: 3,
        items: 5,
        ..Default::default()
    });
    let text = card_text(&progress_embed(
        &done,
        done.started + Duration::from_secs(99),
        "http://x/work",
    ));
    assert!(text.contains("✅") && !text.contains("⏳"), "{text}");
    assert!(text.contains("⏱️=7s"), "elapsed frozen at the end: {text}");
    assert!(text.contains("http://x/work"), "{text}");

    let failed = progress(&[("boom", false)], None, Some(Outcome::Failed));
    let text = card_text(&progress_embed(&failed, failed.started, "u"));
    assert!(
        text.contains("❌ Proj/TeamA · boom") && text.starts_with("❌"),
        "{text}"
    );
    let partial = progress(&[], None, Some(Outcome::Partial));
    assert!(card_text(&progress_embed(&partial, partial.started, "u")).starts_with("⚠️"));
}

#[tokio::test]
async fn work_sync_posts_a_progress_card_in_the_main_channel() {
    let (fake, _board) = live(base());
    let r = work_rig(&fake.url, &[]);
    r.work.handle_command(Id::new(900), "sync").await;
    r.work.join_background().await;
    let landed = eventually(|| {
        r.discord.lock().edits.last().is_some_and(|(_, e)| {
            let embeds = e.embeds.as_deref().unwrap_or_default();
            embeds[0]
                .author
                .as_ref()
                .is_some_and(|a| a.name.starts_with('✅'))
        })
    })
    .await;
    let s = r.discord.lock();
    assert!(landed, "no final card edit: {:?}", s.edits);
    let cards: Vec<_> = s
        .sent
        .iter()
        .filter(|(_, m)| !m.embeds.is_empty())
        .collect();
    assert_eq!(cards.len(), 1, "one card per sync");
    assert_eq!(cards[0].0, 900, "card goes to the main channel");
}

#[tokio::test]
async fn work_sync_without_a_main_channel_posts_no_card_and_still_summarises() {
    let (fake, _board) = live(base());
    let r = work_rig_main(&fake.url, None);
    r.work.handle_command(Id::new(900), "sync").await;
    r.work.join_background().await;
    // Let a (wrongly) started driver post before asserting it did not.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let texts = r.texts();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].starts_with("✅ sync"), "{texts:?}");
    let s = r.discord.lock();
    assert!(
        s.sent.iter().all(|(_, m)| m.embeds.is_empty()),
        "no card without main"
    );
    assert!(s.edits.is_empty(), "{:?}", s.edits);
}
