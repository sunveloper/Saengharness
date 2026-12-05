//! The dashboard's ⚙️ profile panel (M10.8): a card listing `[profile_*]` / `[provider_*]`, the
//! add / edit modals and their writes, remove with a confirm row. Pure: the dashboard does the
//! IO (`pp:` actions). Keys go through the key_entry card. Doc: `docs/harness.md#profile-panel`.

use std::path::Path;

use common::config::profiles::{
    self, ANVIL_SECTION, Catalog, DEFAULT_PROFILE, PEAK_DAY_KEYS, PEAK_KEY, PROFILE_PREFIX,
    PROVIDER_PREFIX, Profile, Provider, Week, Window,
};
use common::config::write::{self, Change, Value};
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ButtonStyle, SelectMenuOption};

use crate::cards::PREFIX;
use crate::dashboard::{KIND, button, row, select};
use crate::out::{DeleteButton, Input, Message, Modal};
use crate::t;

/// Day names of the peak text, Monday first (the [`Week`] order).
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/// Discord's select option cap.
const MAX_OPTIONS: usize = 25;

/// What a remove names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Profile(String),
    Provider(String),
}

impl Target {
    /// `profile:<name>` / `provider:<name>` (select values, confirm ids).
    pub fn parse(value: &str) -> Option<Self> {
        match value.split_once(':')? {
            ("profile", name) => Some(Self::Profile(name.into())),
            ("provider", name) => Some(Self::Provider(name.into())),
            _ => None,
        }
    }

    pub fn value(&self) -> String {
        match self {
            Self::Profile(name) => format!("profile:{name}"),
            Self::Provider(name) => format!("provider:{name}"),
        }
    }
}

/// `"mon-fri 08:00-11:00,13:00-17:00; sun 10:00-12:00"`: `;`-separated groups, each days
/// (`mon`, `mon-fri`, `mon,wed`) then windows; a group without days = every day. Blank = none.
pub fn parse_peak(text: &str) -> Result<Week, String> {
    let mut week = Week::default();
    for group in text.split(';').map(str::trim).filter(|g| !g.is_empty()) {
        let (days, windows) = match group.split_once(char::is_whitespace) {
            Some((days, windows)) if days.starts_with(|c: char| c.is_ascii_alphabetic()) => {
                (parse_days(days)?, windows)
            }
            _ => ((0..7).collect(), group),
        };
        let windows = profiles::parse_windows(windows)?;
        for day in days {
            week[day] = windows.clone();
        }
    }
    Ok(week)
}

fn parse_days(text: &str) -> Result<Vec<usize>, String> {
    let day = |name: &str| {
        DAYS.iter()
            .position(|d| d.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| format!("day {name:?} must be one of {}", DAYS.join(",")))
    };
    let mut days = Vec::new();
    for part in text.split(',') {
        let (from, to) = match part.split_once('-') {
            Some((a, b)) => (day(a)?, day(b)?),
            None => (day(part)?, day(part)?),
        };
        if from > to {
            return Err(format!("days {part:?} must run mon to sun"));
        }
        days.extend(from..=to);
    }
    Ok(days)
}

/// [`parse_peak`]'s text of `week`: bare windows when every day is the same, else equal days
/// grouped (runs as `a-b`), days without a window left out.
pub fn format_week(week: &Week) -> String {
    if week.iter().all(|day| day == &week[0]) {
        return format_windows(&week[0]);
    }
    let mut groups: Vec<(Vec<usize>, &Vec<Window>)> = Vec::new();
    for (day, windows) in week.iter().enumerate().filter(|(_, w)| !w.is_empty()) {
        match groups.iter_mut().find(|(_, w)| *w == windows) {
            Some((days, _)) => days.push(day),
            None => groups.push((vec![day], windows)),
        }
    }
    groups
        .iter()
        .map(|(days, windows)| format!("{} {}", format_days(days), format_windows(windows)))
        .collect::<Vec<_>>()
        .join("; ")
}

fn format_days(days: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &day in days {
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == day => *end = day,
            _ => runs.push((day, day)),
        }
    }
    runs.iter()
        .map(|&(a, b)| match a == b {
            true => DAYS[a].to_string(),
            false => format!("{}-{}", DAYS[a], DAYS[b]),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn format_windows(windows: &[Window]) -> String {
    let time = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
    windows
        .iter()
        .map(|&(a, b)| format!("{}-{}", time(a), time(b)))
        .collect::<Vec<_>>()
        .join(",")
}

/// The trimmed `i`th modal value; a missing one is blank.
fn field(values: &[String], i: usize) -> &str {
    values.get(i).map_or("", |v| v.trim())
}

fn valid_name(kind: &str, name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    match ok {
        true => Ok(()),
        false => Err(t!(
            th: format!("❌ ชื่อ {kind} ใช้ได้แค่ a-z 0-9 _ - : `{name}`"),
            en: format!("❌ A {kind} name takes only a-z 0-9 _ - : `{name}`")
        )),
    }
}

/// The name to write and the values after it: `editing` = the edit modal (no name input).
fn named<'a>(
    kind: &str,
    editing: Option<&'a str>,
    values: &'a [String],
    exists: impl Fn(&str) -> bool,
) -> Result<(&'a str, &'a [String]), String> {
    match editing {
        Some(name) if exists(name) => Ok((name, values)),
        Some(name) => Err(t!(
            th: format!("❌ ไม่มี {kind} `{name}` แล้ว: กด 🔄 แล้วลองใหม่"),
            en: format!("❌ {kind} `{name}` no longer exists: press 🔄 and try again")
        )),
        None => {
            let name = field(values, 0);
            valid_name(kind, name)?;
            if exists(name) {
                return Err(t!(
                    th: format!("❌ {kind} `{name}` มีอยู่แล้ว: เลือกแก้จากเมนูแทน"),
                    en: format!("❌ {kind} `{name}` already exists: pick it from the edit menu instead")
                ));
            }
            Ok((name, values.get(1..).unwrap_or_default())) // silent-ok: no values = all blank
        }
    }
}

fn read(path: &Path) -> Result<Catalog, String> {
    profiles::read(path).map_err(|e| {
        t!(
            th: format!("❌ อ่าน profile ไม่ได้: {e}"),
            en: format!("❌ Could not read the profiles: {e}")
        )
    })
}

fn save(path: &Path, changes: &[Change]) -> Result<(), String> {
    write::apply(path, changes)
        .map(|_| ())
        .map_err(|e| t!(th: format!("❌ บันทึกไม่ได้: {e}"), en: format!("❌ Could not save: {e}")))
}

/// `[profile_<name>]` from the modal: add = `[name, provider, model, effort, ctx]`, edit
/// (`editing`) = `[provider, model, effort, ctx]`; blank effort / ctx removes the key. Returns the
/// name; a refusal writes nothing.
pub fn save_profile(
    path: &Path,
    editing: Option<&str>,
    values: &[String],
) -> Result<String, String> {
    let catalog = read(path)?;
    let (name, rest) = named("profile", editing, values, |n| {
        catalog.profiles.iter().any(|p| p.name == n)
    })?;
    let (provider, model, effort, ctx) = (
        field(rest, 0),
        field(rest, 1),
        field(rest, 2),
        field(rest, 3),
    );
    if !catalog.providers.iter().any(|p| p.name == provider) {
        let names: Vec<_> = catalog.providers.iter().map(|p| p.name.as_str()).collect();
        let names = names.join(", ");
        return Err(t!(
            th: format!("❌ ไม่มี provider `{provider}`: มี {names}"),
            en: format!("❌ No provider `{provider}`: available {names}")
        ));
    }
    if model.is_empty() {
        return Err(t!(th: "❌ ต้องใส่ model", en: "❌ A model is required").into());
    }
    let section = format!("{PROFILE_PREFIX}{name}");
    let set = |key: &str, value: Value| Change::Set(section.clone(), key.into(), value);
    let unset = |key: &str| Change::Unset(section.clone(), key.into());
    let mut changes = vec![set("provider", provider.into()), set("model", model.into())];
    changes.push(match effort {
        "" => unset("effort"),
        effort => set("effort", effort.into()),
    });
    changes.push(match ctx {
        "" => unset("context_tokens"),
        ctx => match ctx.parse::<i64>() {
            Ok(n) if n > 0 => set("context_tokens", n.into()),
            _ => {
                return Err(t!(
                    th: format!("❌ context_tokens ต้องเป็นจำนวนเต็มบวก: `{ctx}`"),
                    en: format!("❌ context_tokens must be a positive integer: `{ctx}`")
                ));
            }
        },
    });
    save(path, &changes)?;
    Ok(name.to_string())
}

/// `[provider_<name>]` from the modal: add = `[name, base_url, peak]`, edit = `[base_url, peak]`
/// ([`parse_peak`] text; every day the same = `peak`, else `peak = ""` plus `peak_<day>` keys).
/// The key stays as it is (key_entry card). Returns the name; a refusal writes nothing.
pub fn save_provider(
    path: &Path,
    editing: Option<&str>,
    values: &[String],
) -> Result<String, String> {
    let catalog = read(path)?;
    let (name, rest) = named("provider", editing, values, |n| {
        catalog.providers.iter().any(|p| p.name == n)
    })?;
    let url = field(rest, 0);
    if url.is_empty() {
        return Err(t!(th: "❌ ต้องใส่ base_url", en: "❌ A base_url is required").into());
    }
    let week = parse_peak(field(rest, 1)).map_err(|e| format!("❌ peak: {e}"))?;
    let section = format!("{PROVIDER_PREFIX}{name}");
    let set = |key: &str, value: String| Change::Set(section.clone(), key.into(), value.into());
    let mut changes = vec![set("base_url", url.into())];
    changes.extend(
        PEAK_DAY_KEYS
            .iter()
            .map(|key| Change::Unset(section.clone(), (*key).into())),
    );
    if week.iter().all(|day| day == &week[0]) {
        changes.push(set(PEAK_KEY, format_windows(&week[0])));
    } else {
        changes.push(set(PEAK_KEY, String::new()));
        for (day, windows) in week.iter().enumerate().filter(|(_, w)| !w.is_empty()) {
            changes.push(set(PEAK_DAY_KEYS[day], format_windows(windows)));
        }
    }
    save(path, &changes)?;
    Ok(name.to_string())
}

/// Drops the section; a provider a profile still names is refused, a removed default profile
/// clears `[anvil] default_profile` (the first profile runs).
pub fn remove(path: &Path, target: &Target) -> Result<(), String> {
    let catalog = read(path)?;
    let changes = match target {
        Target::Profile(name) => {
            if !catalog.profiles.iter().any(|p| &p.name == name) {
                return Err(t!(
                    th: format!("❌ ไม่มี profile `{name}` แล้ว"),
                    en: format!("❌ Profile `{name}` no longer exists")
                ));
            }
            let mut changes = vec![Change::Drop(format!("{PROFILE_PREFIX}{name}"))];
            if catalog.default_profile.as_ref() == Some(name) {
                changes.push(Change::Set(
                    ANVIL_SECTION.into(),
                    DEFAULT_PROFILE.into(),
                    "".into(),
                ));
            }
            changes
        }
        Target::Provider(name) => {
            if !catalog.providers.iter().any(|p| &p.name == name) {
                return Err(t!(
                    th: format!("❌ ไม่มี provider `{name}` แล้ว"),
                    en: format!("❌ Provider `{name}` no longer exists")
                ));
            }
            let users: Vec<_> = catalog
                .profiles
                .iter()
                .filter(|p| &p.provider == name)
                .map(|p| p.name.as_str())
                .collect();
            if !users.is_empty() {
                let users = users.join(", ");
                return Err(t!(
                    th: format!(
                        "❌ provider `{name}` ยังใช้อยู่ใน profile: {users} (ลบหรือย้าย profile ก่อน)"
                    ),
                    en: format!(
                        "❌ Provider `{name}` is still used by profile: {users} (remove or move the profile first)"
                    )
                ));
            }
            vec![Change::Drop(format!("{PROVIDER_PREFIX}{name}"))]
        }
    };
    save(path, &changes)
}

/// The provider a renderer may show: the retired Anvil provider `agy` (Gemini over the bot's own
/// `/agy/v1` proxy, gone 2026-12-02; Gemini runs only as its own ACP backend now) stays hidden
/// even when an older `config.toml` still holds it. One rule for every renderer (this card and
/// `dashboard::provider_options`).
pub fn provider_shown(name: &str) -> bool {
    name != "agy"
}

/// The panel card: profiles (⭐ = `default`, the resolved default), providers, then the edit /
/// remove selects and the add buttons; `confirm` swaps the controls for a remove confirm row.
pub fn card(catalog: &Catalog, default: Option<&str>, confirm: Option<&Target>) -> Message {
    let mut lines = vec!["⚙️ **Profiles**".to_string()];
    for p in catalog
        .profiles
        .iter()
        .filter(|p| provider_shown(&p.provider))
    {
        let mark = if Some(p.name.as_str()) == default {
            "⭐"
        } else {
            "•"
        };
        let mut line = format!("{mark} `{}` · {} · `{}`", p.name, p.provider, p.model);
        if let Some(effort) = &p.effort {
            line += &format!(" · {effort}");
        }
        if let Some(ctx) = p.context_tokens {
            line += &format!(" · ctx {ctx}");
        }
        lines.push(line);
    }
    if !catalog.profiles.iter().any(|p| provider_shown(&p.provider)) {
        lines.push("—".into());
    }
    lines.push("🔌 **Providers**".into());
    for p in catalog.providers.iter().filter(|p| provider_shown(&p.name)) {
        let key = if p.api_key.is_empty() { "—" } else { "✅" };
        let mut line = format!("• `{}` · {} · key {key}", p.name, p.base_url);
        let peak = p.peak.as_ref().map(format_week).unwrap_or_default(); // silent-ok: no peak key = nothing to show
        if !peak.is_empty() {
            line += &format!(" · peak {peak}");
        }
        lines.push(line);
    }
    if !catalog.providers.iter().any(|p| provider_shown(&p.name)) {
        lines.push("—".into());
    }
    let components = match confirm {
        Some(target) => {
            let (kind, name) = match target {
                Target::Profile(name) => ("profile", name),
                Target::Provider(name) => ("provider", name),
            };
            lines.push(t!(
                th: format!("\n🗑️ ลบ {kind} `{name}`?"),
                en: format!("\n🗑️ Remove {kind} `{name}`?")
            ));
            vec![row(vec![
                button(
                    &format!("pp:confirm:{}", target.value()),
                    t!(th: "ลบ", en: "Remove"),
                    "✅",
                    ButtonStyle::Danger,
                ),
                button(
                    "pp:cancel",
                    t!(th: "ยกเลิก", en: "Cancel"),
                    "↩️",
                    ButtonStyle::Secondary,
                ),
            ])]
        }
        None => controls(catalog),
    };
    Message {
        content: lines.join("\n"),
        components,
        delete_button: DeleteButton::Always,
        ..Message::default()
    }
}

fn controls(catalog: &Catalog) -> Vec<Component> {
    // ponytail: the first 25 entries only (Discord's option cap); page the selects past that.
    let options: Vec<SelectMenuOption> = catalog
        .profiles
        .iter()
        .filter(|p| provider_shown(&p.provider))
        .map(|p| (Target::Profile(p.name.clone()), "👤"))
        .chain(
            catalog
                .providers
                .iter()
                .filter(|p| provider_shown(&p.name))
                .map(|p| (Target::Provider(p.name.clone()), "🔌")),
        )
        .take(MAX_OPTIONS)
        .map(|(target, emoji)| SelectMenuOption {
            default: false,
            description: None,
            emoji: Some(
                twilight_model::channel::message::EmojiReactionType::Unicode { name: emoji.into() },
            ),
            label: target.value().replacen(':', " ", 1),
            value: target.value(),
        })
        .collect();
    let mut components = Vec::new();
    if !options.is_empty() {
        components.push(select(
            "pp:edit",
            t!(th: "✏️ แก้…", en: "✏️ Edit…").into(),
            options.clone(),
        ));
        components.push(select(
            "pp:remove",
            t!(th: "🗑️ ลบ…", en: "🗑️ Remove…").into(),
            options,
        ));
    }
    let mut add_profile = button(
        "pp:add_profile",
        t!(th: "เพิ่ม profile", en: "Add profile"),
        "👤",
        ButtonStyle::Primary,
    );
    if let Component::Button(b) = &mut add_profile {
        b.disabled = !catalog.providers.iter().any(|p| provider_shown(&p.name));
    }
    components.push(row(vec![
        add_profile,
        button(
            "pp:add_provider",
            t!(th: "เพิ่ม provider", en: "Add provider"),
            "🔌",
            ButtonStyle::Primary,
        ),
        button(
            "pp:refresh",
            t!(th: "รีเฟรช", en: "Refresh"),
            "🔄",
            ButtonStyle::Secondary,
        ),
    ]));
    components
}

fn optional(label: &str, placeholder: &str, max_length: u16) -> Input {
    Input {
        min_length: 0,
        required: false,
        ..Input::required(label, placeholder, 0, max_length)
    }
}

fn prefill(inputs: &mut [Input], values: Vec<String>) {
    for (input, value) in inputs.iter_mut().zip(values) {
        input.value = (!value.is_empty()).then_some(value);
    }
}

fn save_id(kind: &str, name: Option<&str>) -> String {
    match name {
        Some(name) => format!("{PREFIX}{KIND}:pp:save:{kind}:{name}"),
        None => format!("{PREFIX}{KIND}:pp:save:{kind}"),
    }
}

/// Add (`None`: name first) or edit modal of a profile; submit = `pp:save:profile[:<name>]`.
pub fn profile_modal(profile: Option<&Profile>) -> Modal {
    let mut inputs = vec![
        Input::required(
            "provider",
            t!(th: "ชื่อ provider ที่มีอยู่", en: "Name of an existing provider"),
            1,
            100,
        ),
        Input::required("model", t!(th: "เช่น gpt-5.5", en: "e.g. gpt-5.5"), 1, 200),
        optional(
            "effort",
            t!(
                th: "low / medium / high (ว่าง = ไม่ส่ง)",
                en: "low / medium / high (blank = not sent)"
            ),
            20,
        ),
        optional(
            "context_tokens",
            t!(th: "เช่น 400000 (ว่าง = ค่าเริ่มต้น)", en: "e.g. 400000 (blank = default)"),
            12,
        ),
    ];
    match profile {
        Some(p) => prefill(
            &mut inputs,
            vec![
                p.provider.clone(),
                p.model.clone(),
                p.effort.clone().unwrap_or_default(), // silent-ok: no effort = blank input
                p.context_tokens.map(|n| n.to_string()).unwrap_or_default(), // silent-ok: no ctx = blank input
            ],
        ),
        None => inputs.insert(
            0,
            Input::required(
                t!(th: "ชื่อ profile", en: "Profile name"),
                "a-z 0-9 _ -",
                1,
                40,
            ),
        ),
    }
    Modal {
        custom_id: save_id("profile", profile.map(|p| p.name.as_str())),
        title: match profile {
            Some(p) => t!(
                th: format!("แก้ profile {}", p.name),
                en: format!("Edit profile {}", p.name)
            )
            .chars()
            .take(45)
            .collect(),
            None => t!(th: "เพิ่ม profile", en: "Add profile").into(),
        },
        inputs,
    }
}

/// Add (`None`: name first) or edit modal of a provider; submit = `pp:save:provider[:<name>]`.
pub fn provider_modal(provider: Option<&Provider>) -> Modal {
    let mut inputs = vec![
        Input::required(
            "base_url",
            t!(th: "เช่น https://api.example.com/v1", en: "e.g. https://api.example.com/v1"),
            1,
            300,
        ),
        optional(
            t!(th: "peak (เวลาไทย)", en: "peak (Thai time)"),
            t!(
                th: "mon-fri 08:00-11:00; sun 10:00-12:00 (ว่าง = ไม่มี)",
                en: "mon-fri 08:00-11:00; sun 10:00-12:00 (blank = none)"
            ),
            300,
        ),
    ];
    match provider {
        Some(p) => prefill(
            &mut inputs,
            vec![
                p.base_url.clone(),
                p.peak.as_ref().map(format_week).unwrap_or_default(), // silent-ok: no peak = blank input
            ],
        ),
        None => inputs.insert(
            0,
            Input::required(
                t!(th: "ชื่อ provider", en: "Provider name"),
                "a-z 0-9 _ -",
                1,
                40,
            ),
        ),
    }
    Modal {
        custom_id: save_id("provider", provider.map(|p| p.name.as_str())),
        title: match provider {
            Some(p) => t!(
                th: format!("แก้ provider {}", p.name),
                en: format!("Edit provider {}", p.name)
            )
            .chars()
            .take(45)
            .collect(),
            None => t!(th: "เพิ่ม provider", en: "Add provider").into(),
        },
        inputs,
    }
}
