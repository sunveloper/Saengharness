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
        for group in sprint_groups(groups, sprint, &open) {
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

fn sprint_groups(
    groups: &[WorkPlanGroup],
    sprint: &Sprint,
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
                add(card, None);
                for child in own.iter().filter(|c| open(c)) {
                    add(card, Some(child));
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
    let dates = match (short_date(&sprint.start), short_date(&sprint.finish)) {
        (Some(s), Some(f)) => format!(" ({s} - {f})"),
        _ => String::new(),
    };
    let name = cut(&sprint.name, 80);
    t!(
        th: format!("\nสปรินต์: {name}{dates}"),
        en: format!("\nSprint: {name}{dates}")
    )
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
