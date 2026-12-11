//! `!work now` approval cards (docs/designs/work-now-approval.md, step W1): one Discord card per
//! parent group, with ✅ / ✏️ / ❌. Pure builders here; the clicks and the run live in `Work`.
//! D7: the card shows ids, titles and states only; every AzDO detail rides in the attached
//! `WI-<P>-details.txt` file.

use std::collections::HashMap;

use twilight_model::channel::message::component::ButtonStyle;
use twilight_model::channel::message::embed::EmbedFooter;
use twilight_model::channel::message::{Component, Embed};

use super::azdo::{Sprint, WorkItem, WorkPlanGroup};
use super::{Config, KIND, group_children, pick};
use crate::cards::PREFIX;
use crate::out::{DeleteButton, Edit, Input, Message, Modal};
use crate::t;

pub const OPEN: &str = "open";
pub const APPROVED: &str = "approved";
pub const REJECTED: &str = "rejected";
pub const SUPERSEDED: &str = "superseded";
/// Terminal (stored by `run_approval`, `approved` -> `empty`): approved, but every child was Done
/// by the time it ran. A later click repaints this text.
pub const EMPTY: &str = "empty";

// Sprint batch statuses (docs/designs/work-sprint-batch.md); `open` and `superseded` reuse the
// approval words above.
pub const RUNNING: &str = "running";
/// ⏹ pressed: the card in progress finishes, no further card starts.
pub const STOPPING: &str = "stopping";
pub const STOPPED: &str = "stopped";
/// A card waits for a provider key (docs/designs/llm-auth-expired.md D4); `stop_reason` = the
/// provider. Resumes by itself once the key is saved; ⏹ turns it into `stopped`.
pub const PAUSED: &str = "paused";
/// Terminal: every card of the batch was handled.
pub const FINISHED: &str = "done";

/// The summary's header and card lines stop near here (Discord's 2000-char message, the status
/// line goes after them).
const BATCH_LINES_CHARS: usize = 1500;

/// Child lines on one card; the rest fold into one `และอีก N ใบ` line.
const MAX_LINES: usize = 30;
/// A title on the card is cut here (the full text is in the file).
const TITLE_CHARS: usize = 120;
/// Description budget under Discord's 4096-char embed description limit.
const DESCRIPTION_CHARS: usize = 3900;
/// The edited instructions shown on the card (the owner's own text).
const INSTRUCTIONS_SHOWN: usize = 300;
pub const TITLE_MAX: u16 = 200;
pub const INSTRUCTIONS_MAX: u16 = 4000;

/// One `azdo_work_approvals` row.
#[derive(Clone, Debug, PartialEq)]
pub struct Approval {
    pub id: i64,
    pub parent_id: i64,
    pub child_ids: Vec<i64>,
    pub channel_id: Option<u64>,
    pub message_id: Option<u64>,
    pub status: String,
    /// The owner's edited title; None = the parent title.
    pub title: Option<String>,
    pub instructions: Option<String>,
}

/// One card: the parent header and the children the writes go to (a solo card is its own child).
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalGroup {
    pub parent: WorkItem,
    pub children: Vec<WorkItem>,
    /// The sprint the children came from (default = none shown).
    pub sprint: Sprint,
    /// `(child id, sprint name)` of a child from a later sprint merged onto this card; its line
    /// names that sprint.
    pub child_sprints: Vec<(i64, String)>,
}

/// One `azdo_work_batches` row: the per-sprint summary of a `!work now`.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub id: i64,
    pub sprint_path: String,
    pub sprint_name: String,
    /// The approval cards, in card order.
    pub approval_ids: Vec<i64>,
    /// The header and card lines as posted ([`batch_lines`]); every repaint keeps them.
    pub lines: String,
    pub channel_id: Option<u64>,
    pub message_id: Option<u64>,
    pub status: String,
    /// The approval the run loop started last.
    pub current_approval: Option<i64>,
    pub stop_reason: Option<String>,
    /// docs/designs/work-batch-pick.md D1: the approvals the owner picked (None = all).
    pub selected: Option<Vec<i64>>,
    /// `bug` = run only the Bug children (None = all children).
    pub child_filter: Option<String>,
    /// The posted cards with their bug counts, in card order (the select labels).
    pub cards: Vec<BatchCard>,
}

impl Batch {
    /// The approvals a run walks: the picked ones in card order, else all.
    pub fn run_ids(&self) -> Vec<i64> {
        match self.selected.as_deref() {
            Some(sel) if !sel.is_empty() => self
                .approval_ids
                .iter()
                .copied()
                .filter(|a| sel.contains(a))
                .collect(),
            _ => self.approval_ids.clone(),
        }
    }

    /// The run narrows every card to its Bug children.
    pub fn bug_only(&self) -> bool {
        self.child_filter.as_deref() == Some(BUG_ONLY)
    }
}

/// One posted card of a sprint batch: `(approval id, parent id, parent title, bug children,
/// children)`.
pub type BatchCard = (i64, i64, String, usize, usize);

/// `Batch::child_filter` value of the Bug only run.
pub const BUG_ONLY: &str = "bug";
/// Discord's select menu holds at most this many options.
const SELECT_MAX: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchVerb {
    Run,
    Stop,
    Resume,
    /// The select: stores the picked cards.
    Pick,
    /// Bug only.
    Bugs,
    /// Run selected.
    RunSel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Approve,
    Edit,
    Submit,
    Reject,
}

/// G1: (a) my not-Done cards under their parent; (b) a card of mine with children heads its own
/// group of not-Done children and is not listed under its parent; (c) a card with neither is a
/// solo group. Groups with no child left post nothing. First-seen order, sprint by sprint (the
/// current sprint first). A child in `code_review_state` or `busy` (its row is deploying / in
/// review) is never offered. A parent seen in an earlier sprint keeps that one card: later
/// sprints' children join it, each tagged with its own sprint in `child_sprints`.
pub fn approval_groups(
    plans: &[(Sprint, Vec<WorkPlanGroup>)],
    cfg: &Config,
    busy: impl Fn(i64) -> bool,
) -> Vec<ApprovalGroup> {
    let open = |c: &WorkItem| {
        pick(cfg, c, true).is_ok()
            && !c
                .state
                .trim()
                .eq_ignore_ascii_case(cfg.code_review_state.trim())
            && !busy(c.id)
    };
    let mut out: Vec<ApprovalGroup> = Vec::new();
    for (sprint, groups) in plans {
        for group in sprint_groups(groups, sprint, &|_| true, &open, &open) {
            match out.iter_mut().find(|g| g.parent.id == group.parent.id) {
                Some(seen) => {
                    for child in group.children {
                        if !seen.children.iter().any(|c| c.id == child.id) {
                            if group.sprint.name != seen.sprint.name {
                                seen.child_sprints
                                    .push((child.id, group.sprint.name.clone()));
                            }
                            seen.children.push(child);
                        }
                    }
                }
                None => out.push(group),
            }
        }
    }
    out
}

/// W17 (docs/designs/work-auto-batch.md D1): the automatic loop's parents, grouped like
/// [`approval_groups`] for one sprint. `head` decides a card of mine that has children (it heads
/// its own group; its children pass `child`), `card` every other card of mine (listed under its
/// parent, or a solo group).
pub fn auto_parent_groups(
    groups: &[WorkPlanGroup],
    head: &impl Fn(&WorkItem) -> bool,
    child: &impl Fn(&WorkItem) -> bool,
    card: &impl Fn(&WorkItem) -> bool,
) -> Vec<ApprovalGroup> {
    sprint_groups(groups, &Sprint::default(), head, child, card)
}

/// One sprint's groups: `head` / `child` for a card of mine with children and those children,
/// `open` for every other card of mine.
fn sprint_groups(
    groups: &[WorkPlanGroup],
    sprint: &Sprint,
    head: &impl Fn(&WorkItem) -> bool,
    child: &impl Fn(&WorkItem) -> bool,
    open: &impl Fn(&WorkItem) -> bool,
) -> Vec<ApprovalGroup> {
    let kids = group_children(groups);
    let mut order: Vec<i64> = Vec::new();
    let mut by_parent: HashMap<i64, ApprovalGroup> = HashMap::new();
    let mut add = |parent: &WorkItem, child: Option<&WorkItem>| {
        let group = by_parent.entry(parent.id).or_insert_with(|| {
            order.push(parent.id);
            ApprovalGroup {
                parent: parent.clone(),
                children: Vec::new(),
                sprint: sprint.clone(),
                child_sprints: Vec::new(),
            }
        });
        if let Some(child) = child
            && !group.children.iter().any(|c| c.id == child.id)
        {
            group.children.push(child.clone());
        }
    };
    for g in groups {
        for card in &g.mine {
            let own = kids.get(&card.id).map_or(&[][..], Vec::as_slice);
            if !own.is_empty() {
                if !head(card) {
                    continue;
                }
                add(card, None);
                for kid in own.iter().filter(|c| child(c)) {
                    add(card, Some(kid));
                }
                continue;
            }
            if !open(card) {
                continue;
            }
            match g.parent.as_ref() {
                Some(parent) => add(parent, Some(card)),
                None => add(card, Some(card)),
            }
        }
    }
    order
        .into_iter()
        .filter_map(|id| by_parent.remove(&id))
        .filter(|g| !g.children.is_empty())
        .collect()
}

pub fn custom_id(verb: Verb, approval: i64) -> String {
    let word = match verb {
        Verb::Approve => "approve",
        Verb::Edit => "edit",
        Verb::Submit => "submit",
        Verb::Reject => "reject",
    };
    format!("{PREFIX}{KIND}:{word}:{approval}")
}

/// `saengharness:work:<verb>:<approval_id>`; None for anything else.
pub fn parse_custom_id(id: &str) -> Option<(Verb, i64)> {
    let rest = id
        .strip_prefix(PREFIX)?
        .strip_prefix(KIND)?
        .strip_prefix(':')?;
    let (word, num) = rest.split_once(':')?;
    let verb = match word {
        "approve" => Verb::Approve,
        "edit" => Verb::Edit,
        "submit" => Verb::Submit,
        "reject" => Verb::Reject,
        _ => return None,
    };
    // silent-ok: a non-numeric id is a foreign custom id; the caller logs the bad id
    Some((verb, num.parse().ok()?))
}

pub fn batch_custom_id(verb: BatchVerb, batch: i64) -> String {
    let word = match verb {
        BatchVerb::Run => "run",
        BatchVerb::Stop => "stop",
        BatchVerb::Resume => "resume",
        BatchVerb::Pick => "pick",
        BatchVerb::Bugs => "bugs",
        BatchVerb::RunSel => "runsel",
    };
    format!("{PREFIX}{KIND}:batch:{word}:{batch}")
}

/// `saengharness:work:batch:<verb>:<batch_id>`; None for anything else.
pub fn parse_batch_custom_id(id: &str) -> Option<(BatchVerb, i64)> {
    let rest = id
        .strip_prefix(PREFIX)?
        .strip_prefix(KIND)?
        .strip_prefix(":batch:")?;
    let (word, num) = rest.split_once(':')?;
    let verb = match word {
        "run" => BatchVerb::Run,
        "stop" => BatchVerb::Stop,
        "resume" => BatchVerb::Resume,
        "pick" => BatchVerb::Pick,
        "bugs" => BatchVerb::Bugs,
        "runsel" => BatchVerb::RunSel,
        _ => return None,
    };
    // silent-ok: a non-numeric id is a foreign custom id; the caller logs the bad id
    Some((verb, num.parse().ok()?))
}

fn cut(text: &str, max: usize) -> String {
    common::text::clip_fit(text.trim(), max)
}

/// `14 Dec` from an AzDO `2026-12-14T00:00:00Z`; None when unparsable.
fn short_date(raw: &str) -> Option<String> {
    let day = raw.get(..10)?;
    // silent-ok: a missing or odd date just drops the date range from the sprint line
    let date = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    Some(date.format("%d %b").to_string())
}

/// `\nSprint: Sp 8 (14 Dec - 25 Dec)`; empty when the group has no sprint.
pub fn sprint_line(sprint: &Sprint) -> String {
    if sprint.name.is_empty() {
        return String::new();
    }
    let dates = sprint_dates(sprint);
    let name = cut(&sprint.name, 80);
    t!(
        th: format!("\nสปรินต์: {name}{dates}"),
        en: format!("\nSprint: {name}{dates}")
    )
}

/// ` (14 Dec - 25 Dec)`; empty without both dates.
fn sprint_dates(sprint: &Sprint) -> String {
    match (short_date(&sprint.start), short_date(&sprint.finish)) {
        (Some(s), Some(f)) => format!(" ({s} - {f})"),
        _ => String::new(),
    }
}

/// The summary's header and one line per posted card `(parent id, title, bug children)`, in card
/// order.
pub fn batch_lines(sprint: &Sprint, cards: &[(i64, String, usize)]) -> String {
    let name = cut(&sprint.name, 80);
    let dates = sprint_dates(sprint);
    let n = cards.len();
    let mut text = t!(
        th: format!("### 📦 {name}{dates} — {n} การ์ด"),
        en: format!("### 📦 {name}{dates} — {n} cards")
    );
    let mut shown = 0;
    for (parent, title, bugs) in cards {
        let bug = if *bugs > 0 {
            format!(" · {bugs} bug")
        } else {
            String::new()
        };
        let line = format!("\n• WI #{parent} {}{bug}", cut(title, 80));
        if text.chars().count() + line.chars().count() > BATCH_LINES_CHARS {
            break;
        }
        text.push_str(&line);
        shown += 1;
    }
    if shown < n {
        let rest = n - shown;
        text.push_str(&t!(th: format!("\nและอีก {rest} ใบ"), en: format!("\nand {rest} more")));
    }
    text
}

/// The summary text: the posted lines, then the status line. `current` = the parent id of the
/// card started last; `ran` = the batch's cards approved so far.
fn batch_content(batch: &Batch, current: Option<i64>, ran: usize) -> String {
    let n = batch.approval_ids.len();
    let k = batch
        .current_approval
        .and_then(|a| batch.approval_ids.iter().position(|x| *x == a))
        .map_or(0, |i| i + 1);
    let cur = current.map(|p| format!(" · WI #{p}")).unwrap_or_default(); // silent-ok: None = no card started yet
    let reason = cut(batch.stop_reason.as_deref().unwrap_or_default(), 300); // silent-ok: None = not stopped, no reason to show
    let name = cut(&batch.sprint_name, 80);
    let status = match batch.status.as_str() {
        OPEN => t!(
            th: "🗳️ กด ▶️ เพื่อรันทุกการ์ดทีละใบตามลำดับ".to_owned(),
            en: "🗳️ Press ▶️ to run every card, one at a time, in order".to_owned()
        ),
        RUNNING => t!(
            th: format!("⏳ กำลังรัน {k}/{n}{cur}"),
            en: format!("⏳ Running {k}/{n}{cur}")
        ),
        STOPPING => match current {
            Some(p) => t!(
                th: format!("⏹ จะหยุดหลัง WI #{p}"),
                en: format!("⏹ Stopping after WI #{p}")
            ),
            None => t!(th: "⏹ กำลังหยุด".to_owned(), en: "⏹ Stopping".to_owned()),
        },
        PAUSED => t!(
            th: format!("🔑 รอ key {reason} — จะทำต่อเองหลังบันทึก key ใหม่ (หรือกด ⏹ เพื่อหยุด)"),
            en: format!("🔑 Waiting for the {reason} key — resumes by itself once a new key is saved (or press ⏹ to stop)")
        ),
        STOPPED => t!(
            th: format!("⏸ หยุดแล้ว: {reason} — กด ▶️ ทำต่อ เพื่อรันการ์ดที่ยังเปิดอยู่"),
            en: format!("⏸ Stopped: {reason} — press ▶️ Resume to run the cards still open")
        ),
        FINISHED => t!(
            th: format!("✅ {name}: รันแล้ว {ran}/{n} การ์ด"),
            en: format!("✅ {name}: {ran}/{n} cards ran")
        ),
        SUPERSEDED => t!(
            th: "⏭️ แทนด้วยสรุปใหม่".to_owned(),
            en: "⏭️ Replaced by a newer summary".to_owned()
        ),
        other => format!("• {other}"),
    };
    let mode = if !matches!(
        batch.status.as_str(),
        OPEN | RUNNING | STOPPING | PAUSED | STOPPED
    ) {
        String::new()
    } else if batch.child_filter.as_deref() == Some(BUG_ONLY) {
        t!(th: " · โหมด: เฉพาะ bug".to_owned(), en: " · mode: bug only".to_owned())
    } else if let Some(k) = batch.selected.as_ref().map(Vec::len).filter(|k| *k > 0) {
        t!(th: format!(" · โหมด: เลือก {k} การ์ด"), en: format!(" · mode: {k} selected"))
    } else {
        String::new()
    };
    format!("{}\n{status}{mode}", batch.lines)
}

/// The select row, then the run buttons, of an `open` summary; `open` = the approvals still open.
fn batch_open_rows(batch: &Batch, open: &[i64]) -> Vec<Component> {
    use crate::components::{button, multi_select, option, row};
    let name = cut(&batch.sprint_name, 40);
    let cards: Vec<&BatchCard> = batch.cards.iter().filter(|c| open.contains(&c.0)).collect();
    let picked = |a: i64| batch.selected.as_ref().is_some_and(|s| s.contains(&a));
    let mut rows = Vec::new();
    if !cards.is_empty() {
        let options = cards
            .iter()
            .take(SELECT_MAX)
            .map(|(a, p, title, bugs, n)| {
                option(
                    common::text::clip_fit(
                        &format!("WI #{p} {} · {bugs} bug / {n}", cut(title, 60)),
                        100,
                    ),
                    a.to_string(),
                    None,
                    None,
                    picked(*a),
                )
            })
            .collect();
        rows.push(row(vec![multi_select(
            batch_custom_id(BatchVerb::Pick, batch.id),
            t!(th: "เลือกการ์ดที่จะรัน…".to_owned(), en: "Pick cards to run…".to_owned()),
            options,
        )]));
    }
    let (bugs, total) = cards.iter().fold((0, 0), |(b, t), c| (b + c.3, t + c.4));
    let k = cards.iter().filter(|c| picked(c.0)).count();
    let mut buttons = vec![button(
        batch_custom_id(BatchVerb::Run, batch.id),
        &t!(th: format!("รันทั้งหมด ({name})"), en: format!("Run all ({name})")),
        Some("▶️"),
        ButtonStyle::Success,
        false,
    )];
    if bugs > 0 && bugs < total {
        buttons.push(button(
            batch_custom_id(BatchVerb::Bugs, batch.id),
            &t!(th: format!("เฉพาะ bug ({bugs})"), en: format!("Bug only ({bugs})")),
            Some("🐞"),
            ButtonStyle::Primary,
            false,
        ));
    }
    buttons.push(button(
        batch_custom_id(BatchVerb::RunSel, batch.id),
        &t!(th: format!("รันที่เลือก ({k})"), en: format!("Run selected ({k})")),
        Some("▶️"),
        ButtonStyle::Secondary,
        k == 0,
    ));
    rows.push(row(buttons));
    rows
}

fn batch_buttons(batch: &Batch, open: &[i64]) -> Vec<Component> {
    use crate::components::button;
    let one = match batch.status.as_str() {
        OPEN => return batch_open_rows(batch, open),
        RUNNING | PAUSED => button(
            batch_custom_id(BatchVerb::Stop, batch.id),
            t!(th: "หยุด", en: "Stop"),
            Some("⏹"),
            ButtonStyle::Danger,
            false,
        ),
        STOPPED => button(
            batch_custom_id(BatchVerb::Resume, batch.id),
            t!(th: "ทำต่อ", en: "Resume"),
            Some("▶️"),
            ButtonStyle::Success,
            false,
        ),
        _ => return Vec::new(),
    };
    vec![crate::components::row(vec![one])]
}

/// The summary as first posted (status `open`).
pub fn batch_card(batch: &Batch) -> Message {
    Message {
        content: batch_content(batch, None, 0),
        components: batch_buttons(batch, &batch.approval_ids),
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// The summary repainted from its row's status (see [`batch_content`] for `current`/`ran`).
pub fn batch_repaint(batch: &Batch, current: Option<i64>, ran: usize, open: &[i64]) -> Edit {
    Edit {
        content: Some(batch_content(batch, current, ran)),
        components: Some(batch_buttons(batch, open)),
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}

/// The embed: title, parent type/state, one line per child (ids, titles, states only), footer.
fn embed(group: &ApprovalGroup, url: &str) -> Embed {
    let p = &group.parent;
    let mut description = format!("{} · `{}`", p.work_item_type, p.state);
    description.push_str(&sprint_line(&group.sprint));
    let lines = group.children.len().clamp(1, MAX_LINES);
    // 30 long titles must still fit the description: each line gets its share of the budget.
    let title_max = TITLE_CHARS.min(DESCRIPTION_CHARS / lines - 40);
    let mut shown = 0;
    for child in group.children.iter().take(MAX_LINES) {
        let mut line = format!(
            "\n• WI #{} {} · `{}`",
            child.id,
            cut(&child.title, title_max),
            cut(&child.state, 20)
        );
        if let Some((_, name)) = group.child_sprints.iter().find(|(id, _)| *id == child.id) {
            line.push_str(&format!(" · {}", cut(name, 30)));
        }
        if description.chars().count() + line.chars().count() > DESCRIPTION_CHARS {
            break;
        }
        description.push_str(&line);
        shown += 1;
    }
    let rest: Vec<String> = group.children[shown..]
        .iter()
        .map(|c| format!("#{}", c.id))
        .collect();
    if !rest.is_empty() {
        let ids = common::text::clip_fit(&rest.join(", "), 150);
        description.push_str(&t!(
            th: format!("\nและอีก {} ใบ: {ids}", rest.len()),
            en: format!("\nand {} more: {ids}", rest.len())
        ));
    }
    let n = group.children.len();
    Embed {
        author: None,
        color: Some(0x0058_65F2),
        description: Some(description),
        fields: Vec::new(),
        footer: Some(EmbedFooter {
            icon_url: None,
            proxy_icon_url: None,
            text: t!(
                th: format!("อนุมัติแล้วเปิด 1 thread · เขียน state/link ลง child {n} ใบ · parent ไม่ถูกแตะ · รายละเอียดทั้งหมดอยู่ในไฟล์แนบ"),
                en: format!("Approve opens 1 thread · state/link go to {n} child card(s) · the parent is never written · every detail is in the attached file")
            ),
        }),
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(format!("📋 WI #{} {}", p.id, cut(&p.title, TITLE_CHARS))),
        url: (!url.is_empty()).then(|| url.to_owned()),
        video: None,
    }
}

fn buttons(approval: i64) -> Vec<Component> {
    use crate::components::button;
    vec![crate::components::row(vec![
        button(
            custom_id(Verb::Approve, approval),
            t!(th: "อนุมัติ", en: "Approve"),
            Some("✅"),
            ButtonStyle::Success,
            false,
        ),
        button(
            custom_id(Verb::Edit, approval),
            t!(th: "แก้ไข", en: "Edit"),
            Some("✏️"),
            ButtonStyle::Secondary,
            false,
        ),
        button(
            custom_id(Verb::Reject, approval),
            t!(th: "ไม่ทำ", en: "Skip"),
            Some("❌"),
            ButtonStyle::Danger,
            false,
        ),
    ])]
}

/// The message content: the status line, then the owner's edit (their own text, not AzDO's).
fn content(status: &str, approval: &Approval) -> String {
    let mut text = match status {
        OPEN => t!(th: "🗳️ รออนุมัติ — กด ✅ เพื่อเริ่ม", en: "🗳️ Waiting for you — press ✅ to start"),
        APPROVED => t!(th: "▶️ อนุมัติแล้ว — กำลังเริ่ม", en: "▶️ Approved — starting"),
        REJECTED => t!(th: "🚫 ไม่ทำ", en: "🚫 Skipped"),
        SUPERSEDED => t!(th: "⏭️ แทนด้วยการ์ดใหม่", en: "⏭️ Replaced by a newer card"),
        EMPTY => {
            t!(th: "ไม่มีงานเหลือ — child ทุกใบ Done แล้ว", en: "Nothing left — every child is Done")
        }
        _ => "•",
    }
    .to_owned();
    if let Some(title) = approval.title.as_deref().filter(|t| !t.is_empty()) {
        text.push_str(&t!(
            th: format!("\n✏️ ชื่อที่แก้: **{title}**"),
            en: format!("\n✏️ Edited title: **{title}**")
        ));
    }
    if let Some(note) = approval.instructions.as_deref().filter(|t| !t.is_empty()) {
        let shown = common::text::clip_fit(note, INSTRUCTIONS_SHOWN);
        text.push_str(&t!(
            th: format!("\n📝 คำสั่งเพิ่ม: {shown}"),
            en: format!("\n📝 Instructions: {shown}")
        ));
    }
    text
}

/// The card as first posted (the caller attaches `WI-<P>-details.txt`).
pub fn card(group: &ApprovalGroup, approval: &Approval, url: &str) -> Message {
    Message {
        content: content(OPEN, approval),
        embeds: vec![embed(group, url)],
        components: buttons(approval.id),
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// The card after a click: content and buttons only. `embeds: None` keeps the embed, and an
/// `Edit` has no attachment list, so the details file stays on the message.
pub fn repaint(status: &str, approval: &Approval) -> Edit {
    Edit {
        content: Some(content(status, approval)),
        components: Some(if status == OPEN {
            buttons(approval.id)
        } else {
            Vec::new()
        }),
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}

/// D2: the ✏️ modal: title (short, prefilled) and owner instructions (paragraph, optional).
pub fn modal(approval: &Approval, parent_title: &str) -> Modal {
    let title = approval
        .title
        .clone()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| common::text::clip_chars(parent_title, TITLE_MAX.into()).to_owned());
    Modal {
        custom_id: custom_id(Verb::Submit, approval.id),
        title: common::text::clip_fit(
            &t!(
                th: format!("แก้การ์ด WI #{}", approval.parent_id),
                en: format!("Edit card WI #{}", approval.parent_id)
            ),
            45,
        ),
        inputs: vec![
            Input {
                value: Some(title),
                ..Input::required(
                    t!(th: "ชื่องาน (ใช้ใน commit)", en: "Title (used in the commit)"),
                    "",
                    1,
                    TITLE_MAX,
                )
            },
            Input {
                value: approval.instructions.clone(),
                required: false,
                paragraph: true,
                ..Input::required(
                    t!(th: "คำสั่งเพิ่มถึง LLM", en: "Instructions for the model"),
                    t!(th: "ไม่บังคับ", en: "optional"),
                    0,
                    INSTRUCTIONS_MAX,
                )
            },
        ],
    }
}
