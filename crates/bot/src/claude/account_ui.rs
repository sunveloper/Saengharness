//! claude account panel, switch/main/remove selects, confirm views, login card (M3). Pure builders and outcome texts only: every function reads
//! the resolver in `account` (never the stored default). Discord routing, panel repaint and
//! the code modal are M3.10 wiring. Doc: `docs/claude-accounts.md`.

use twilight_model::channel::message::component::{ButtonStyle, SelectMenuOption};
use twilight_model::channel::message::embed::{EmbedField, EmbedFooter};
use twilight_model::channel::message::{Component, Embed};

use super::account::{AccountError, Accounts, LOGIN_TIMEOUT_S, TokenStatus, log_account};
use super::usage::dashboard::progress_bar;
use crate::cards::PREFIX;
use crate::out::{Input, Modal};
use crate::t;

pub const KIND: &str = "claude_account";
pub const COLOR: u32 = 0x58_65_F2;
pub fn invalid_code_text() -> &'static str {
    t!(
        th: "❌ โค้ดไม่ถูกต้อง — copy โค้ดทั้งหมดจากหน้าเว็บอีกครั้ง แล้วกด 📋 วางโค้ด บนการ์ดเดิม",
        en: "❌ Invalid code — copy the whole code from the web page again, then press 📋 Paste code on the same card"
    )
}

pub fn expired_flow_text() -> &'static str {
    t!(
        th: "❌ login นี้หมดเวลาแล้ว — กด ➕ / 🔑 ใหม่",
        en: "❌ This login timed out — press ➕ / 🔑 again"
    )
}

pub fn checking_code_text() -> &'static str {
    t!(th: "⏳ กำลังตรวจโค้ด…", en: "⏳ Checking the code…")
}

pub fn card_expired_text() -> &'static str {
    t!(
        th: "⌛ ลิงก์ login หมดอายุ — กด ➕ / 🔑 ใหม่",
        en: "⌛ The login link expired — press ➕ / 🔑 again"
    )
}

pub fn cancelled_text() -> &'static str {
    t!(th: "✖ ยกเลิก login แล้ว", en: "✖ Login cancelled")
}

pub fn main_pick_text() -> &'static str {
    t!(th: "⭐ account ไหนเป็น main?", en: "⭐ Which account is main?")
}

pub fn relogin_pick_text() -> &'static str {
    t!(th: "🔑 account ไหน?", en: "🔑 Which account?")
}

pub fn remove_pick_text() -> &'static str {
    t!(
        th: "➖ account ไหน? (ลบได้เฉพาะที่เพิ่มจาก dashboard)",
        en: "➖ Which account? (only ones added from the dashboard can be removed)"
    )
}

pub fn gone_text() -> &'static str {
    t!(th: "❌ ไม่พบ account นั้นแล้ว", en: "❌ That account is gone")
}

/// The reply to a refused switch (panel select, `!account <n>`).
pub fn switch_refused_text(err: &AccountError) -> String {
    match err {
        AccountError::NeedsLogin(label) => {
            t!(
                th: format!("⚪ `{label}` ต้อง login ใหม่ก่อน — กด 🔑 Login ใหม่ บน panel หรือพิมพ์ `!login`"),
                en: format!("⚪ `{label}` needs a new login first — press 🔑 Login again on the panel, or type `!login`")
            )
        }
        AccountError::UnknownDir(_) | AccountError::Unknown(_) => gone_text().to_owned(),
        other => format!("❌ {other}"),
    }
}

pub fn custom_id(action: &str) -> String {
    format!("{PREFIX}{KIND}:{action}")
}

fn status_text(status: TokenStatus) -> &'static str {
    match status {
        TokenStatus::Ok => t!(th: "🟢 พร้อมใช้", en: "🟢 Ready"),
        TokenStatus::Expired => t!(
            th: "🟠 token หมดอายุ — CLI ต่ออายุเองตอนใช้ ถ้าไม่ได้จะขึ้นว่าต้อง login ใหม่",
            en: "🟠 Token expired — the CLI renews it on use; if it cannot, it will ask for a new login"
        ),
        TokenStatus::None => t!(
            th: "⚪ ต้อง login ใหม่ — กด 🔑 Login ใหม่",
            en: "⚪ Needs a new login — press 🔑 Login again"
        ),
    }
}

/// Every account but `~/.claude` and `[claude] config_dirs`.
pub fn removable_dirs(acc: &Accounts) -> Vec<String> {
    let fixed: Vec<String> = std::iter::once(acc.default_dir().to_string())
        .chain(acc.settings.config_dirs.iter().cloned())
        .filter_map(|d| acc.find(&d))
        .collect();
    acc.account_dirs()
        .into_iter()
        .filter(|d| !fixed.contains(d))
        .collect()
}

fn field(name: String, value: String) -> EmbedField {
    EmbedField {
        inline: false,
        name,
        value,
    }
}

/// Accounts per panel page: twilight sums the 6000 embed budget in UTF-8 bytes (Thai = 3).
pub const PAGE: usize = 8;

/// Panel page count (at least 1).
pub fn pages(acc: &Accounts) -> usize {
    acc.account_dirs().len().div_ceil(PAGE).max(1)
}

/// `page` clamped to the last page.
fn clamp(acc: &Accounts, page: usize) -> usize {
    page.min(pages(acc) - 1)
}

/// The panel page `page` (0-based, clamped): one field per account on it, then the rule, then
/// the controls; `หน้า x/y` footer when there is more than one page.
pub fn panel_embed(acc: &Accounts, page: usize) -> Embed {
    let page = clamp(acc, page);
    let (rows, rule) = acc.rows();
    let total = rows.len();
    let mut fields: Vec<EmbedField> = rows
        .iter()
        .skip(page * PAGE)
        .take(PAGE)
        .map(|r| {
            let mut tags = Vec::new();
            if r.is_effective {
                tags.push(t!(th: "✅ ใช้กับ thread ใหม่", en: "✅ Used for new threads"));
            }
            if r.is_main {
                tags.push("⭐ main");
            }
            let bar = |pct: Option<f64>| match pct {
                Some(p) => format!("`{}` {p:.0}%", progress_bar(p, 10)),
                None => t!(th: "ไม่ทราบ", en: "unknown").into(),
            };
            let (five, weekly) = (bar(r.session), bar(r.weekly));
            let plan = if r.plan.is_empty() { "?" } else { &r.plan };
            let head = if tags.is_empty() {
                String::new()
            } else {
                tags.join("  ") + "\n"
            };
            // At its real cap: the window and the reset's clock + date (owner 2026-11-16).
            let cap = r
                .cap
                .as_ref()
                .map(|cap| cap.note(crate::lounge::now()) + "\n")
                .unwrap_or_default(); // silent-ok: under both caps = no note
            field(
                format!("{}. {}", r.index, r.label),
                format!(
                    "{head}plan: `{plan}`\n5h: {five}\nweekly: {weekly}\n{cap}model: {}\n{}",
                    r.profile,
                    status_text(r.status)
                ),
            )
        })
        .collect();
    // Guard off: no rule field and no confirm hint (`guard_rule_text` is `None`).
    let warns = if rule.is_some() {
        t!(th: " (เตือนก่อนถ้า main ยังใช้ได้)", en: " (asks first while main is still fine)")
    } else {
        ""
    };
    fields.extend(rule.map(|rule| {
        field(
            t!(th: "📏 กฎการเลือก account", en: "📏 Account pick rule").into(),
            rule,
        )
    }));
    fields.push(field(
        t!(th: "🛠 ปุ่ม", en: "🛠 Buttons").into(),
        t!(
            th: format!(
                "**dropdown** เลือก account ให้ thread ใหม่เอง{warns}\n\
         **⭐ ตั้ง main** · **➕ เพิ่ม account** login ผ่านลิงก์ · **🔑 Login ใหม่** · **➖ ลบ** account พร้อมโฟลเดอร์ · **◀ ▶** เปลี่ยนหน้า\n\
         thread ที่เปิดอยู่ไม่เปลี่ยน — พิมพ์ `!account` ใน thread นั้น"
            ),
            en: format!(
                "**dropdown** picks the account for new threads{warns}\n\
         **⭐ Set main** · **➕ Add account** login via link · **🔑 Login again** · **➖ Remove** account with its folder · **◀ ▶** change page\n\
         Open threads do not change — type `!account` in that thread"
            )
        ),
    ));
    Embed {
        author: None,
        color: Some(COLOR),
        description: None,
        fields,
        footer: (pages(acc) > 1).then(|| EmbedFooter {
            icon_url: None,
            proxy_icon_url: None,
            text: t!(
                th: format!("หน้า {}/{} — ทั้งหมด {total} account", page + 1, pages(acc)),
                en: format!("Page {}/{} — {total} accounts in total", page + 1, pages(acc))
            ),
        }),
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some("📧 Claude Account".into()),
        url: None,
        video: None,
    }
}

/// `ownername@example.com - .claude` as `own...ame@example.com - .claude`: the first and last 3
/// chars of the part before `@` (the whole label without one); 6 chars or fewer stay.
pub fn mask_email(label: &str) -> String {
    let (local, rest) = match label.split_once('@') {
        Some((local, domain)) => (local, format!("@{domain}")),
        None => (label, String::new()),
    };
    let chars: Vec<char> = local.chars().collect();
    if chars.len() <= 6 {
        return label.to_owned();
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 3..].iter().collect();
    format!("{head}...{tail}{rest}")
}

/// The dashboard field name: `📧 Claude Account (N)`, N = the profile count.
pub fn dashboard_title(acc: &Accounts) -> String {
    format!("📧 Claude Account ({})", acc.account_dirs().len())
}

/// The dashboard's "📧 Claude Account" value: the masked `effective_dir()` label (what the
/// panel's ✅ row shows), `⭐ main` when that is the main account, its 5h/weekly % from `cached` (the usage cache, never a fetch;
/// `?` unknown) and the next resets as `HH:MM/Day` in local time; then one line per account at
/// its real cap (`account::cap_from_payload` on the same cache) with the window and the reset's
/// clock + date (owner 2026-11-16: `/Sun` alone cannot tell this week from next).
pub fn dashboard_line(
    acc: &Accounts,
    cached: &dyn Fn(&str) -> Option<serde_json::Value>,
) -> String {
    dashboard_line_at(acc, cached, chrono::Utc::now(), &chrono::Local)
}

/// `dashboard_line` with the clock and the zone injected (tests).
pub fn dashboard_line_at<Tz: chrono::TimeZone>(
    acc: &Accounts,
    cached: &dyn Fn(&str) -> Option<serde_json::Value>,
    now: chrono::DateTime<chrono::Utc>,
    tz: &Tz,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let dir = acc.effective_dir();
    let data = cached(&dir);
    let pct = |key| {
        super::account::pct_of_at(data.as_ref(), key, now)
            .map_or("?".to_owned(), |p| format!("{p:.0}"))
    };
    let reset = |key: &str| {
        data.as_ref()?
            .get(key)?
            .get("resets_at")?
            .as_str()
            .map(str::to_owned)
    };
    let main = if acc.is_main(&dir) {
        " · ⭐ main"
    } else {
        " · spare"
    };
    let hint = t!(
        th: "กด 👤 เพื่อดู/เปลี่ยน account",
        en: "Press 👤 to view/switch the account"
    );
    let resets = super::usage::format_reset_short(
        reset("five_hour").as_deref(),
        reset("seven_day").as_deref(),
        now,
        tz,
    );
    let capped: String = acc
        .account_dirs()
        .iter()
        .filter_map(|d| super::account::cap_from_payload_at(d, cached(d).as_ref(), now))
        .map(|cap| {
            format!(
                "\n`{}` {}",
                mask_email(&acc.account_label(&cap.dir)),
                cap.note_at(now.timestamp() as f64, tz)
            )
        })
        .collect();
    // A plan without a 5h window: name it, weekly figure and weekday only.
    let usage = if super::usage::no_five_hour_limit(data.as_ref()) {
        let week = resets.split_once('/').map_or("?", |(_, w)| w);
        format!(
            "{} · {}% · {week}",
            super::usage::no_five_hour_text(),
            pct("seven_day")
        )
    } else {
        format!("{}%/{}% · {resets}", pct("five_hour"), pct("seven_day"))
    };
    format!(
        "`{}`{main} · {usage}{capped}\n{hint}",
        mask_email(&acc.account_label(&dir))
    )
}

/// Select options for `dirs`; with `mark_default` the option of `effective_dir()` (what the ✅
/// row shows), never the stored manual default.
fn account_options(acc: &Accounts, dirs: &[String], mark_default: bool) -> Vec<SelectMenuOption> {
    let all = acc.account_dirs();
    let effective = acc.effective_dir();
    dirs.iter()
        .filter_map(|d| {
            let i = all.iter().position(|a| a == d)? + 1;
            let plan = Accounts::plan_of(d);
            let label: String = format!("{i}. {}", acc.account_label(d))
                .chars()
                .take(100)
                .collect();
            let path: String = d.chars().take(80).collect();
            Some(SelectMenuOption {
                default: mark_default && *d == effective,
                description: Some(if plan.is_empty() {
                    path
                } else {
                    format!("{plan} · {path}")
                }),
                emoji: None,
                label,
                value: i.to_string(),
            })
        })
        .collect()
}

/// The switch select's options for the accounts on panel page `page` (default = the effective
/// account); a dir that needs a login is left out (its panel row says so), except the
/// effective one.
pub fn switch_options(acc: &Accounts, page: usize) -> Vec<SelectMenuOption> {
    let effective = acc.effective_dir();
    let dirs: Vec<String> = acc
        .account_dirs()
        .into_iter()
        .skip(clamp(acc, page) * PAGE)
        .take(PAGE)
        .filter(|d| *d == effective || !acc.needs_login(d))
        .collect();
    account_options(acc, &dirs, true)
}

fn select(action: &str, placeholder: &str, options: Vec<SelectMenuOption>) -> Component {
    crate::components::select(custom_id(action), placeholder.into(), options, false)
}

fn button(id: String, label: &str, emoji: &str, style: ButtonStyle, disabled: bool) -> Component {
    crate::components::button(id, label, Some(emoji), style, disabled)
}

use crate::components::row;

/// Panel controls: the switch select (2+ accounts), then add / main / relogin / remove.
/// The select is page `page`'s accounts (`switch:<page>`, so the repaint stays on it); ◀ ▶
/// (`page:<n>`) when there is more than one page.
pub fn panel_components(acc: &Accounts, page: usize) -> Vec<Component> {
    let page = clamp(acc, page);
    let mut rows = Vec::new();
    let options = switch_options(acc, page);
    if acc.multi() && !options.is_empty() {
        rows.push(row(vec![select(
            &format!("switch:{page}"),
            t!(th: "✅ ตั้ง default สำหรับ thread ใหม่", en: "✅ Set the default for new threads"),
            options,
        )]));
    }
    let last = pages(acc) - 1;
    if last > 0 {
        rows.push(row(vec![
            button(
                custom_id(&format!("page:{}", page.saturating_sub(1))),
                t!(th: "ก่อนหน้า", en: "Previous"),
                "◀",
                ButtonStyle::Secondary,
                page == 0,
            ),
            button(
                custom_id(&format!("page:{}", page + 1)),
                t!(th: "ถัดไป", en: "Next"),
                "▶",
                ButtonStyle::Secondary,
                page == last,
            ),
        ]));
    }
    let no_removable = removable_dirs(acc).is_empty();
    rows.push(row(vec![
        button(
            custom_id("add"),
            t!(th: "เพิ่ม account", en: "Add account"),
            "➕",
            ButtonStyle::Primary,
            false,
        ),
        button(
            custom_id("main_pick"),
            t!(th: "ตั้ง main", en: "Set main"),
            "⭐",
            ButtonStyle::Secondary,
            false,
        ),
        button(
            custom_id("relogin_pick"),
            t!(th: "Login ใหม่", en: "Login again"),
            "🔑",
            ButtonStyle::Secondary,
            false,
        ),
        button(
            custom_id("remove_pick"),
            t!(th: "ลบ", en: "Remove"),
            "➖",
            ButtonStyle::Secondary,
            no_removable,
        ),
    ]));
    rows
}

pub fn main_select(acc: &Accounts) -> Vec<Component> {
    vec![row(vec![select(
        "main",
        t!(th: "⭐ เลือก main account", en: "⭐ Pick the main account"),
        account_options(acc, &acc.account_dirs(), false),
    )])]
}

pub fn relogin_select(acc: &Accounts) -> Vec<Component> {
    vec![row(vec![select(
        "relogin",
        t!(th: "🔑 เลือก account ที่จะ login ใหม่", en: "🔑 Pick the account to log in again"),
        account_options(acc, &acc.account_dirs(), false),
    )])]
}

// ── login offer: `!login <account>`, a thread open that failed on a dead token ──

/// Why an account needs a login, in one line, for whoever has to act on it. `""` = it does not.
pub fn login_hint(acc: &Accounts, dir: &str) -> String {
    if !acc.needs_login(dir) {
        return String::new();
    }
    let label = acc.account_label(dir);
    t!(
        th: format!(
            "\n\n🔑 account `{label}` ต้อง login ใหม่ — พิมพ์ `!login` บอทจะส่งลิงก์ login มาในห้องนี้"
        ),
        en: format!(
            "\n\n🔑 Account `{label}` needs a new login — type `!login` and the bot posts the login link here"
        )
    )
}

/// The `!login <account>` card: what the account is and how the login runs from Discord.
pub fn login_offer_text(acc: &Accounts, dir: &str) -> String {
    let label = acc.account_label(dir);
    let icon = acc.status(dir).icon();
    let minutes = LOGIN_TIMEOUT_S / 60;
    t!(
        th: format!(
            "🔑 **login ใหม่ `{label}`**\n\
         สถานะ token: {icon} · dir: `{dir}`\n\
         กด 🔑 ด้านล่าง → บอทส่งลิงก์ login มาในห้องนี้ → login ในเบราว์เซอร์ (เครื่องไหนก็ได้) → เอาโค้ดมากด 📋 วาง\n\
         หน้าเว็บไม่ให้โค้ด? กด 🔄 บนการ์ดหลัง login เสร็จ — บอทจะยืนยันด้วย ping haiku ให้ (ลิงก์อายุ {minutes} นาที)"
        ),
        en: format!(
            "🔑 **Log in again `{label}`**\n\
         Token status: {icon} · dir: `{dir}`\n\
         Press 🔑 below → the bot posts the login link here → log in in any browser → paste the code with 📋\n\
         No code on the page? Press 🔄 on the card once you are logged in — the bot proves it with a haiku ping (link lives {minutes} min)"
        )
    )
}

/// The card's 🔑: the panel's own `relogin` verb with the account's 1-based index, so a click
/// starts the flow in `router/login.rs` exactly like the panel's select.
pub fn login_offer_components(acc: &Accounts, dir: &str) -> Vec<Component> {
    let index = confirm_switch_view(acc, dir).index;
    vec![row(vec![button(
        custom_id(&format!("relogin:{index}")),
        t!(th: "เริ่ม login", en: "Start the login"),
        "🔑",
        ButtonStyle::Primary,
        false,
    )])]
}

pub fn remove_select(acc: &Accounts) -> Vec<Component> {
    vec![row(vec![select(
        "remove",
        t!(th: "➖ เลือก account ที่จะลบออกจากรายการ", en: "➖ Pick the account to remove from the list"),
        account_options(acc, &removable_dirs(acc), false),
    )])]
}

// ── switch + confirm ─────────────────────────────────────────────────

/// `request_switch` refused to apply silently: main is still fine and another account was
/// picked (confirm = override), or main was picked while over its cap (confirm = forced main).
#[derive(Debug, Clone, PartialEq)]
pub struct ConfirmView {
    pub dir: String,
    /// 1-based position in `account_dirs`; the buttons carry it (`confirm:<n>` / `keep:<n>`),
    /// so a click after a restart still knows the account.
    pub index: usize,
    pub force_main: bool,
    pub confirm_label: String,
    pub confirm_emoji: &'static str,
    pub keep_label: String,
    pub keep_emoji: &'static str,
}

impl ConfirmView {
    pub fn components(&self) -> Vec<Component> {
        vec![row(vec![
            button(
                custom_id(&format!("confirm:{}", self.index)),
                &self.confirm_label,
                self.confirm_emoji,
                ButtonStyle::Danger,
                false,
            ),
            button(
                custom_id(&format!("keep:{}", self.index)),
                &self.keep_label,
                self.keep_emoji,
                ButtonStyle::Secondary,
                false,
            ),
        ])]
    }
}

pub fn confirm_switch_view(acc: &Accounts, dir: &str) -> ConfirmView {
    let found = acc.find(dir);
    let force_main = found.as_ref().is_some_and(|d| *d == acc.get_main_dir());
    let index = found
        .and_then(|d| acc.account_dirs().iter().position(|a| *a == d))
        .map_or(0, |i| i + 1);
    let (confirm_label, confirm_emoji, keep_label, keep_emoji) = if force_main {
        (
            t!(th: "บังคับใช้ main", en: "Force main"),
            "⭐",
            t!(th: "ปล่อยตามกฎ", en: "Follow the rule"),
            "📏",
        )
    } else {
        (
            t!(th: "ยืนยัน สลับเลย", en: "Confirm, switch now"),
            "⚠️",
            t!(th: "ใช้ main ต่อ", en: "Keep main"),
            "⭐",
        )
    };
    ConfirmView {
        dir: dir.to_string(),
        index,
        force_main,
        confirm_label: confirm_label.into(),
        confirm_emoji,
        keep_label: keep_label.into(),
        keep_emoji,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    /// Applied; the reply text (read from the resolver after the write).
    Applied(String),
    /// Not applied; ask with this text and view.
    Confirm { text: String, view: ConfirmView },
}

/// The switch select and the login card's "ตั้งเป็น default" button: both go through the guard.
pub fn pick_default(acc: &Accounts, dir: &str) -> Result<Pick, AccountError> {
    let (applied, warning) = acc.request_switch(dir)?;
    Ok(match (applied, warning) {
        (false, Some(text)) => Pick::Confirm {
            text,
            view: confirm_switch_view(acc, dir),
        },
        _ => Pick::Applied(format!("✅ {}", acc.new_thread_account_text())),
    })
}

/// The panel's switch select (option value = 1-based index). Applied: `None` — post nothing,
/// the caller edits the panel back and repaints the dashboard (both show the ✅ row).
/// Not applied: the confirm question and its view to post.
pub fn switch_selected(
    acc: &Accounts,
    value: &str,
) -> Result<Option<(String, ConfirmView)>, AccountError> {
    let dir = acc.resolve(value).ok_or_else(|| {
        tracing::info!(
            reason = "unknown option value",
            "claude-account: switch refused"
        );
        AccountError::UnknownDir(value.to_string())
    })?;
    Ok(match acc.request_switch(&dir)? {
        (false, Some(text)) => Some((text, confirm_switch_view(acc, &dir))),
        _ => None,
    })
}

/// The confirm button: write the override, then reply from the resolver.
pub fn confirm_switch(acc: &Accounts, view: &ConfirmView) -> Result<String, AccountError> {
    acc.set_override(&view.dir, view.force_main)?;
    tracing::info!(
        requested = %log_account(&view.dir),
        account = %log_account(&acc.effective_dir()),
        force_main = view.force_main,
        "claude-account: switch confirmed"
    );
    Ok(format!(
        "✅ {} {}",
        acc.new_thread_account_text(),
        if view.force_main {
            t!(
                th: "(บังคับ main ทั้งที่เกินเกณฑ์ — กลับไปตามกฎเมื่อ weekly รีเซ็ต)",
                en: "(main forced although over its cap — back to the rule when weekly resets)"
            )
        } else {
            t!(
                th: "(override — กลับมา main เองเมื่อ weekly ของ main รีเซ็ต)",
                en: "(override — back to main on its own when main's weekly resets)"
            )
        }
    ))
}

pub fn keep_text(view: &ConfirmView) -> &'static str {
    if view.force_main {
        t!(th: "📏 ปล่อยตามกฎ", en: "📏 Following the rule")
    } else {
        t!(th: "⭐ ใช้ main ต่อ ไม่สลับ", en: "⭐ Keeping main, no switch")
    }
}

/// The main select: set main (option value = 1-based index), reply what new threads get.
pub fn main_selected(acc: &Accounts, value: &str) -> Result<String, AccountError> {
    let target = acc.resolve(value).unwrap_or_else(|| {
        tracing::warn!(
            reason = "unknown option value, account 1 used",
            "claude-account: main pick fallback"
        );
        acc.default_dir().to_string()
    });
    let chosen = acc.set_main_dir(&target)?;
    let effective = acc.effective_dir();
    let holds = effective == chosen;
    tracing::info!(
        main = %log_account(&chosen),
        account = %log_account(&effective),
        holds,
        "claude-account: main picked"
    );
    Ok(format!(
        "⭐ main account = `{}` — {}{}",
        acc.account_label(&chosen),
        acc.new_thread_account_text(),
        if holds {
            acc.guard_rule_text()
                .map(|rule| format!(" ({rule})"))
                // silent-ok: Option, not an error; guard off shows no rule
                .unwrap_or_default()
        } else {
            t!(th: " (main เกินเกณฑ์อยู่)", en: " (main is over its cap)").into()
        }
    ))
}

pub fn remove_confirm_text(acc: &Accounts, dir: &str) -> String {
    let label = acc.account_label(dir);
    t!(
        th: format!("🗑️ ลบ `{label}`? folder `{dir}` จะถูกลบถาวร (login/settings ในนั้นหายหมด กู้คืนไม่ได้)"),
        en: format!("🗑️ Remove `{label}`? Folder `{dir}` will be deleted for good (its login/settings are lost, no undo)")
    )
}

/// The remove confirm button; it carries the dir, so a stale card never hits a shifted index.
pub fn remove_confirm_components(dir: &str) -> Vec<Component> {
    vec![row(vec![button(
        custom_id(&format!("remove_confirm:{dir}")),
        t!(th: "ยืนยันลบ folder", en: "Confirm folder removal"),
        "🗑️",
        ButtonStyle::Danger,
        false,
    )])]
}

/// The remove confirm button's reply.
pub fn remove_confirmed(acc: &Accounts, dir: &str) -> String {
    let label = acc.account_label(dir);
    match acc.remove_dir(dir) {
        Ok(_) => t!(
            th: format!("✅ ลบ `{label}` แล้ว (folder `{dir}` ถูกลบ)"),
            en: format!("✅ Removed `{label}` (folder `{dir}` deleted)")
        ),
        Err(err) => {
            tracing::warn!(account = %log_account(dir), error = %err, "claude-account: remove failed");
            t!(th: format!("❌ ลบไม่ได้: {err}"), en: format!("❌ Cannot remove: {err}"))
        }
    }
}

// ── login card ───────────────────────────────────────────────────────

pub fn login_card_text(acc: &Accounts, dir: &str, url: &str, new: bool) -> String {
    let label = acc.account_label(dir);
    let what = if new {
        t!(th: "เพิ่ม account ใหม่", en: "Add a new account").to_string()
    } else {
        t!(
            th: format!("login ใหม่ `{label}`"),
            en: format!("Log in again `{label}`")
        )
    };
    let minutes = LOGIN_TIMEOUT_S / 60;
    t!(
        th: format!(
            "🔑 **{what}**\n\
         1. เปิดลิงก์นี้ใน browser (เครื่องไหนก็ได้) แล้ว login ด้วย account ที่ต้องการ:\n{url}\n\
         2. หน้าเว็บจะให้ **โค้ด** — copy มา\n\
         3. กด 📋 วางโค้ด ด้านล่าง แล้ววาง\n\
         (ลิงก์หมดอายุใน {minutes} นาที · dir: `{dir}`)"
        ),
        en: format!(
            "🔑 **{what}**\n\
         1. Open this link in a browser (any machine) and log in with the account you want:\n{url}\n\
         2. The web page gives you a **code** — copy it\n\
         3. Press 📋 Paste code below, then paste it\n\
         (the link expires in {minutes} min · dir: `{dir}`)"
        )
    )
}

/// The card's 📋 / 🔄 / ✖ buttons; `id` = the in-memory login flow (a restart forgets it).
/// 🔄 = logged in without a code: probe the account instead of waiting for one.
pub fn login_card_components(id: u64) -> Vec<Component> {
    vec![row(vec![
        button(
            custom_id(&format!("paste:{id}")),
            t!(th: "วางโค้ด", en: "Paste code"),
            "📋",
            ButtonStyle::Primary,
            false,
        ),
        button(
            custom_id(&format!("check:{id}")),
            t!(th: "login เสร็จแล้ว", en: "Login done"),
            "🔄",
            ButtonStyle::Success,
            false,
        ),
        button(
            custom_id(&format!("cancel:{id}")),
            t!(th: "ยกเลิก", en: "Cancel"),
            "✖",
            ButtonStyle::Secondary,
            false,
        ),
    ])]
}

/// 🔄 and a good code both prove the login with one real `haiku`/`low` ping before saying so.
pub fn proving_text(acc: &Accounts, dir: &str) -> String {
    let label = acc.account_label(dir);
    t!(
        th: format!("⏳ login `{label}` ผ่านแล้ว — กำลังยืนยันด้วย ping `haiku`/`low` (ไม่เกิน 1 นาที)…"),
        en: format!("⏳ `{label}` is logged in — proving it with a `haiku`/`low` ping (up to a minute)…")
    )
}

/// The suffix on a success reply whose ping answered.
pub fn probe_ok_suffix() -> &'static str {
    t!(
        th: " · ✅ ping `haiku`/`low` ผ่าน",
        en: " · ✅ `haiku`/`low` ping answered"
    )
}

/// The block on a reply whose ping did not answer: the login is on disk, the account is not
/// proven (quota, a wiped token, a CLI that cannot start).
pub fn probe_failed_text(output: &str) -> String {
    with_tail(
        t!(
            th: "❌ ping `haiku`/`low` ไม่ตอบ — login ยังไม่ผ่านการยืนยัน; ลอง `!login` อีกครั้ง (ถ้ายังไม่ผ่านดู `logs/` ของบอท)",
            en: "❌ The `haiku`/`low` ping did not answer — the login is not proven; try `!login` again (if it keeps failing read the bot's `logs/`)"
        )
        .into(),
        output,
    )
}

/// 🔄 pressed while the account still has no working token.
pub fn not_logged_in_text(acc: &Accounts, dir: &str, output: &str) -> String {
    let label = acc.account_label(dir);
    let icon = acc.status(dir).icon();
    with_tail(
        t!(
            th: format!(
                "⌛ `{label}` ยัง login ไม่เสร็จ (token: {icon}) — login ในเบราว์เซอร์ให้เสร็จก่อน แล้วค่อยวางโค้ด / กด 🔄 อีกครั้ง"
            ),
            en: format!(
                "⌛ `{label}` is not logged in yet (token: {icon}) — finish the browser login, then paste the code / press 🔄 again"
            )
        ),
        output,
    )
}

/// 📋's modal; its submit comes back as `code:<id>` with the pasted text.
pub fn code_modal(id: u64) -> Modal {
    Modal {
        custom_id: custom_id(&format!("code:{id}")),
        title: t!(th: "วางโค้ด login", en: "Paste the login code").into(),
        inputs: vec![Input::required(
            t!(th: "โค้ดจากหน้าเว็บ", en: "Code from the web page"),
            t!(th: "วางโค้ดทั้งหมดที่ได้", en: "Paste the whole code you got"),
            4,
            400,
        )],
    }
}

pub fn start_failed_text(err: &std::io::Error) -> String {
    t!(
        th: format!("❌ เริ่ม login ไม่ได้: `{err}`"),
        en: format!("❌ Cannot start the login: `{err}`")
    )
}

pub fn preparing_text(dir: &str, new: bool) -> String {
    if new {
        t!(
            th: format!("⏳ เตรียม login (สร้าง {dir})…"),
            en: format!("⏳ Preparing the login (creating {dir})…")
        )
    } else {
        t!(th: "⏳ เตรียม login…", en: "⏳ Preparing the login…").into()
    }
}

pub fn running_text(acc: &Accounts, dir: &str, url: &str) -> String {
    let label = acc.account_label(dir);
    t!(
        th: format!("⏳ login ของ `{label}` ค้างอยู่ — ใช้ลิงก์เดิม:\n{url}"),
        en: format!("⏳ The login for `{label}` is still pending — use the same link:\n{url}")
    )
}

fn with_tail(head: String, output: &str) -> String {
    let trimmed = output.trim();
    let start = trimmed.char_indices().rev().nth(299).map_or(0, |(i, _)| i);
    let tail = &trimmed[start..];
    if tail.is_empty() {
        head
    } else {
        format!("{head}\n```text\n{tail}\n```")
    }
}

pub fn no_url_text(output: &str) -> String {
    with_tail(
        t!(
            th: "❌ `claude auth login` ไม่ได้ให้ลิงก์",
            en: "❌ `claude auth login` gave no link"
        )
        .into(),
        output,
    )
}

pub fn login_failed_text(output: &str) -> String {
    with_tail(
        t!(
            th: "❌ login ไม่สำเร็จ (หมดเวลาหรือ CLI ปิดตัว) — กด ➕ / 🔑 แล้วทำใหม่",
            en: "❌ Login failed (timed out or the CLI exited) — press ➕ / 🔑 and start again"
        )
        .into(),
        output,
    )
}

/// After a good code: register a new dir, then `(reply, offer_default)`. The default offer goes
/// through `pick_default`, never a direct write.
pub fn login_succeeded(
    acc: &Accounts,
    dir: &str,
    new: bool,
) -> Result<(String, bool), AccountError> {
    let dir = if new {
        acc.add_dir(dir)?
    } else {
        dir.to_string()
    };
    let plan = Accounts::plan_of(&dir);
    let is_default = acc.effective_dir() == dir;
    tracing::info!(
        account = %log_account(&dir),
        new,
        plan = %plan,
        is_default,
        "claude-account: login registered"
    );
    let label = acc.account_label(&dir);
    let mut text = match new {
        true => t!(
            th: format!("✅ เพิ่ม `{label}` สำเร็จ"),
            en: format!("✅ Added `{label}`")
        ),
        false => t!(
            th: format!("✅ login ใหม่ `{label}` สำเร็จ"),
            en: format!("✅ Logged in again `{label}`")
        ),
    };
    if !plan.is_empty() {
        text += &format!(" · plan `{plan}`");
    }
    if !is_default {
        text += t!(
            th: " — ตั้งเป็น default ของ thread ใหม่ไหม?",
            en: " — make it the default for new threads?"
        );
    }
    Ok((text, !is_default))
}

pub fn card_done_text(acc: &Accounts, dir: &str) -> String {
    let label = acc.account_label(dir);
    t!(
        th: format!("✅ login `{label}` เสร็จแล้ว"),
        en: format!("✅ Login `{label}` done")
    )
}

/// The ✅ offer after a login; carries the account's 1-based index like `confirm:<n>`.
pub fn set_default_components(acc: &Accounts, dir: &str) -> Vec<Component> {
    let index = confirm_switch_view(acc, dir).index;
    vec![row(vec![button(
        custom_id(&format!("set_default:{index}")),
        t!(th: "ตั้งเป็น default", en: "Set as default"),
        "✅",
        ButtonStyle::Primary,
        false,
    )])]
}
