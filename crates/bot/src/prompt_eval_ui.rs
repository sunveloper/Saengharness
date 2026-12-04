//! Prompt-eval Discord UI (docs/prompt-eval.md): the `!eval` card, the paged prompt picker,
//! the `!eval` text subcommands and the run driver that edits one progress card in place.
//! Includes the `!eval` dispatch handlers.
//!
//! Every render reads [`Eval::get_state`] and the run registry, so the card never drifts from
//! what another card or a text command wrote. Custom ids are `saengharness:eval:<action>[:..]`;
//! stateless, they route for any thread after a restart.

mod command;
mod drive;
pub mod host;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use twilight_model::channel::message::component::{ButtonStyle, SelectMenuOption};
use twilight_model::channel::message::{Component, Embed};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::cards::Cards;
use crate::model_pick;
use crate::out::edit_queue::EditQueue;
use crate::out::{DeleteButton, Edit, Interaction, Message, MessageRef};
use crate::prompt_eval::Eval;
use crate::prompt_eval::embeds::{self, BLURPLE, DARK_GREY, field};
use crate::prompt_eval::run;
use crate::prompt_eval::{Config, EvalHost, EvalState, MODE_CALIBRATION, MODE_SUITE, suite};
use crate::t;

pub const KIND: &str = "eval";
pub const OPEN_ID: &str = "saengharness:eval:open";
const COMMAND: &str = "!eval";
const TITLE: &str = "🧪 Prompt eval suite";
fn footer_text() -> &'static str {
    t!(
        th: "ตัวตรวจอ่านผลงานอย่างเดียว — แก้ไฟล์ไม่ได้ สั่งงานตัวที่ถูกทดสอบไม่ได้ \
             คุยกับใครไม่ได้ (แก้ไฟล์เมื่อไหร่ คะแนนถูกทิ้งทันที) · รันทีละ prompt",
        en: "The judge only reads the output — it cannot edit files, command the examinee \
             or talk to anyone (any file edit and the score is discarded) · one prompt at a time"
    )
}
/// The picker's select-all option value; never a prompt stem (stems come from `*.md` names).
const ALL: &str = "__all__";
/// Stems per picker page: Discord's 25-option cap minus the select-all option.
const PAGE: usize = 24;
const MAX_ROWS: usize = 5;
fn stop_after() -> &'static str {
    t!(
        th: "⏹️ จะหยุดหลังจบ prompt ปัจจุบัน",
        en: "⏹️ Will stop after the current prompt"
    )
}
fn stop_now() -> &'static str {
    t!(
        th: "🔴 หยุดทันที — kill job ปัจจุบันแล้ว จะไม่รัน prompt ถัดไป",
        en: "🔴 Stopped now — the current job is killed, no further prompt will run"
    )
}
fn idle() -> &'static str {
    t!(th: "ไม่มี eval รันอยู่", en: "No eval is running")
}

fn id(action: &str) -> String {
    format!("saengharness:{KIND}:{action}")
}

/// What `!eval <args>` answers with; `Start` = the caller spawns [`EvalUi::drive`].
#[derive(Debug)]
pub enum Reply {
    Text(String),
    Card(Message),
    Start(&'static str),
}

pub struct EvalUi {
    store: Arc<Eval>,
    cfg: Config,
    host: Arc<dyn EvalHost>,
    queue: EditQueue,
    cards: Option<Arc<Cards>>,
    /// Progress repaint period while a run is live.
    pub tick: Duration,
}

/// The 🧪 dashboard button; opens the same card as `!eval`.
pub fn dashboard_button() -> Component {
    button(
        "Prompt eval",
        "🧪",
        ButtonStyle::Secondary,
        OPEN_ID.into(),
        false,
    )
}

fn button(
    label: &str,
    emoji: &str,
    style: ButtonStyle,
    custom_id: String,
    disabled: bool,
) -> Component {
    crate::components::button(custom_id, label, Some(emoji), style, disabled)
}

use crate::components::{option, row};

fn select(
    custom_id: String,
    placeholder: &str,
    options: Vec<SelectMenuOption>,
    multi: bool,
) -> Component {
    let placeholder = placeholder.to_owned();
    row(vec![if multi {
        crate::components::multi_select(custom_id, placeholder, options)
    } else {
        crate::components::select(custom_id, placeholder, options, false)
    }])
}

fn backticked(items: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    items
        .into_iter()
        .map(|i| format!("`{}`", i.as_ref()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn card_edit(message: Message) -> Edit {
    Edit {
        content: Some(message.content),
        embeds: Some(message.embeds),
        components: Some(message.components),
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}

fn text(content: impl Into<String>) -> Message {
    Message {
        content: content.into(),
        ..Message::default()
    }
}

/// Whole lines into fields of at most 1024 chars, named `name`, then `name (ต่อ)` (en: `name (cont.)`).
fn line_fields(
    name: &str,
    lines: &[String],
) -> Vec<twilight_model::channel::message::embed::EmbedField> {
    let mut parts: Vec<String> = Vec::new();
    for line in lines {
        match parts.last_mut() {
            Some(last) if last.chars().count() + 1 + line.chars().count() <= embeds::FIELD_MAX => {
                last.push('\n');
                last.push_str(line);
            }
            _ => parts.push(line.chars().take(embeds::FIELD_MAX).collect()),
        }
    }
    parts
        .into_iter()
        .enumerate()
        .map(|(i, v)| {
            field(
                &if i == 0 {
                    name.to_owned()
                } else {
                    t!(
                        th: format!("{name} (ต่อ)"),
                        en: format!("{name} (cont.)")
                    )
                },
                v,
                false,
            )
        })
        .collect()
}

impl EvalUi {
    pub fn new(
        store: Arc<Eval>,
        cfg: Config,
        host: Arc<dyn EvalHost>,
        queue: EditQueue,
        cards: Option<Arc<Cards>>,
    ) -> Self {
        Self {
            store,
            cfg,
            host,
            queue,
            cards,
            tick: Duration::from_secs(2),
        }
    }

    pub fn store(&self) -> &Arc<Eval> {
        &self.store
    }

    pub fn queue(&self) -> &EditQueue {
        &self.queue
    }

    fn stems(&self) -> Vec<String> {
        suite::discover_prompts(&self.cfg.suite_dir)
            .iter()
            .map(|p| suite::prompt_stem(p))
            .collect()
    }

    // ── The card ──────────────────────────────────────────────────

    fn slot_value(&self, backend: &str, model: Option<&str>, effort: Option<&str>) -> String {
        let models = &self.store.models;
        let mut value = format!("`{backend}`");
        if model_pick::has_model_choices(models, backend) {
            value.push('\n');
            value.push_str(&model_pick::choice_label(models, backend, model, effort));
        }
        value
    }

    fn card_embed(&self, channel: u64, state: &EvalState) -> Embed {
        let prompts = suite::discover_prompts(&self.cfg.suite_dir);
        let run = run::active_run(channel);
        let mut embed = embeds::embed(TITLE, None, if run.is_some() { BLURPLE } else { DARK_GREY });
        embed.fields.push(field(
            t!(th: "ตัวที่ถูกทดสอบ", en: "Target under test"),
            self.slot_value(
                &state.target,
                state.target_model.as_deref(),
                state.target_effort.as_deref(),
            ),
            true,
        ));
        embed.fields.push(field(
            t!(th: "ตัวตรวจ/ให้คะแนน", en: "Judge / scorer"),
            self.slot_value(
                &state.judge,
                state.judge_model.as_deref(),
                state.judge_effort.as_deref(),
            ),
            true,
        ));
        let selected = &state.selected_prompts;
        let in_set = |p: &Path| selected.contains(&suite::prompt_stem(p));
        let count = if selected.is_empty() {
            t!(
                th: format!("{} ไฟล์ (ทั้งหมด)", prompts.len()),
                en: format!("{} files (all)", prompts.len())
            )
        } else {
            let picked = prompts.iter().filter(|p| in_set(p)).count();
            t!(
                th: format!("{picked}/{} ไฟล์ (เลือกเอง)", prompts.len()),
                en: format!("{picked}/{} files (picked)", prompts.len())
            )
        };
        embed.fields.push(field(
            t!(th: "prompt ในชุด", en: "Prompts in the suite"),
            count,
            true,
        ));
        let calibratable = suite::calibratable_prompts(&self.cfg.suite_dir).len();
        embed.fields.push(field(
            "reference build",
            if calibratable > 0 {
                t!(
                    th: format!(
                        "{calibratable}/{} prompt · สอบเทียบผ่านที่ ≥ {}",
                        prompts.len(),
                        self.cfg.calibration_min
                    ),
                    en: format!(
                        "{calibratable}/{} prompts · calibration passes at ≥ {}",
                        prompts.len(),
                        self.cfg.calibration_min
                    )
                )
            } else {
                t!(
                    th: format!("ยังไม่มี — `{COMMAND} promote <run-dir>`"),
                    en: format!("None yet — `{COMMAND} promote <run-dir>`")
                )
            },
            false,
        ));
        if !prompts.is_empty() {
            let lines: Vec<String> = prompts
                .iter()
                .map(|p| {
                    let mark = match (selected.is_empty(), in_set(p)) {
                        (true, _) => "•",
                        (false, true) => "✅",
                        (false, false) => "▫️",
                    };
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        // silent-ok: Option file_name; empty label is the fallback
                        .unwrap_or_default();
                    format!("{mark} `{name}`")
                })
                .collect();
            embed
                .fields
                .extend(line_fields(t!(th: "รายการ", en: "List"), &lines));
        }
        if let Some(problem) = suite::suite_problem(&self.cfg.suite_dir) {
            embed.fields.push(field("⚠️", problem, false));
        }
        if let Some(run) = run {
            embed.fields.push(field(
                t!(th: "กำลังรัน", en: "Running"),
                format!(
                    "prompt {}/{} · `{}`",
                    run.index,
                    run.total,
                    // silent-ok: Option prompt stem; absent before the first prompt starts
                    run.prompt.unwrap_or_default()
                ),
                false,
            ));
        }
        // ponytail: 25-field cap; a suite past ~20 prompts' worth of list fields loses the tail.
        embed.fields.truncate(25);
        embed.footer = embeds::footer(footer_text().into());
        embed
    }

    fn backend_select(&self, action: &str, placeholder: &str, current: &str) -> Component {
        let options = crate::dispatch::BACKENDS
            .map(String::from)
            .into_iter()
            .chain(self.store.models.profile_backends())
            .map(|b| {
                option(
                    crate::backend_taxonomy::option_label(&b),
                    b.clone(),
                    Some(format!("`{b}`")),
                    None,
                    b == current,
                )
            })
            .collect();
        select(id(action), placeholder, options, false)
    }

    fn model_select(
        &self,
        action: &str,
        placeholder: &str,
        backend: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Option<Component> {
        let choices = model_pick::select_options(&self.store.models, backend, model, effort);
        (!choices.is_empty()).then(|| {
            let options = choices
                .into_iter()
                .map(|c| {
                    option(
                        c.label,
                        c.value,
                        c.description,
                        Some(c.emoji).filter(|e| !e.is_empty()),
                        c.default,
                    )
                })
                .collect();
            select(id(action), placeholder, options, false)
        })
    }

    fn card_components(&self, channel: u64, state: &EvalState) -> Vec<Component> {
        let running = run::is_running(channel);
        let problem = suite::suite_problem(&self.cfg.suite_dir).is_some();
        let has_prompts = !suite::discover_prompts(&self.cfg.suite_dir).is_empty();
        let calibratable = !suite::calibratable_prompts(&self.cfg.suite_dir).is_empty();
        let ctx = button(
            &format!("Local ctx: {}", state.local_ctx),
            "🧠",
            ButtonStyle::Secondary,
            id("local_ctx"),
            false,
        );
        let target_local = self.host.local_url(&state.target).is_some();
        let judge_local = self.host.local_url(&state.judge).is_some();

        let mut rows = vec![self.backend_select(
            "target",
            t!(th: "เลือก backend ที่จะทดสอบ...", en: "Pick the backend to test..."),
            &state.target,
        )];
        rows.extend(self.model_select(
            "target_model",
            t!(th: "โมเดลของตัวที่ถูกทดสอบ...", en: "Model of the target under test..."),
            &state.target,
            state.target_model.as_deref(),
            state.target_effort.as_deref(),
        ));
        let ctx_at = target_local.then_some(rows.len());
        rows.push(self.backend_select(
            "judge",
            t!(
                th: "เลือก backend ที่จะตรวจและให้คะแนน...",
                en: "Pick the backend that judges and scores..."
            ),
            &state.judge,
        ));
        rows.extend(self.model_select(
            "judge_model",
            t!(th: "โมเดลของตัวตรวจ...", en: "Model of the judge..."),
            &state.judge,
            state.judge_model.as_deref(),
            state.judge_effort.as_deref(),
        ));
        let ctx_at = ctx_at.or(judge_local.then_some(rows.len()));

        let stop_after = button(
            t!(th: "หยุดหลังจบ prompt นี้", en: "Stop after this prompt"),
            "⏹️",
            ButtonStyle::Danger,
            id("stop"),
            !running,
        );
        let mut buttons = vec![
            button(
                t!(th: "เริ่มรันชุดทดสอบ", en: "Run the suite"),
                "▶️",
                ButtonStyle::Success,
                id("start"),
                running || problem,
            ),
            button(
                t!(th: "สอบเทียบเกณฑ์", en: "Calibrate rubric"),
                "🎯",
                ButtonStyle::Secondary,
                id("calibrate"),
                running || !calibratable,
            ),
            stop_after,
            button(
                t!(th: "หยุดทันที", en: "Stop now"),
                "🔴",
                ButtonStyle::Danger,
                id("stop_now"),
                !running,
            ),
            button(
                t!(th: "เลือก prompt", en: "Pick prompts"),
                "🗂️",
                ButtonStyle::Secondary,
                id("pick"),
                !has_prompts,
            ),
        ];
        if let Some(at) = ctx_at {
            if rows.len() + 2 <= MAX_ROWS {
                rows.insert(at, row(vec![ctx]));
            } else if !running {
                // ponytail: no free row (both model selects shown); while idle the ctx toggle
                // borrows stop-after's slot (stop-after is disabled then anyway); while running it
                // is dropped. A sixth row would need Components V2.
                buttons[2] = ctx;
            }
        }
        rows.push(row(buttons));
        rows
    }

    /// The `!eval` card for `channel` as of now.
    pub fn card(&self, channel: u64) -> Message {
        let state = self.store.get_state(channel);
        Message {
            embeds: vec![self.card_embed(channel, &state)],
            components: self.card_components(channel, &state),
            delete_button: DeleteButton::Never,
            ..Message::default()
        }
    }

    // ── Prompt picker ─────────────────────────────────────────────

    /// The picker message for `page`; `card` = the main card to repaint after a change.
    pub fn picker(&self, channel: u64, card: Option<u64>, page: usize) -> Message {
        let stems = self.stems();
        let selected = self.store.get_state(channel).selected_prompts;
        let pages = stems.len().div_ceil(PAGE).max(1);
        let page = page.min(pages - 1);
        let card = card.unwrap_or(0);
        let content = if selected.is_empty() {
            t!(
                th: format!("เลือก prompt ที่จะทดสอบ — ตอนนี้: ทุกไฟล์ ({} ไฟล์)", stems.len()),
                en: format!("Pick the prompts to test — now: all files ({} files)", stems.len())
            )
        } else {
            t!(
                th: format!(
                    "เลือก prompt ที่จะทดสอบ — ตอนนี้: {}/{}",
                    selected.len(),
                    stems.len()
                ),
                en: format!(
                    "Pick the prompts to test — now: {}/{}",
                    selected.len(),
                    stems.len()
                )
            )
        };
        let mut options = vec![option(
            t!(th: "ทั้งหมด", en: "All").into(),
            ALL.into(),
            None,
            None,
            selected.is_empty(),
        )];
        options.extend(stems.iter().skip(page * PAGE).take(PAGE).map(|s| {
            option(
                s.clone(),
                s.clone(),
                None,
                None,
                selected.is_empty() || selected.contains(s),
            )
        }));
        let mut components = vec![select(
            id(&format!("pick:{card}:{page}")),
            t!(th: "เลือก prompt ที่จะทดสอบ...", en: "Pick the prompts to test..."),
            options,
            true,
        )];
        if pages > 1 {
            let mut nav = Vec::new();
            if page > 0 {
                nav.push(button(
                    t!(th: "ก่อนหน้า", en: "Previous"),
                    "◀",
                    ButtonStyle::Secondary,
                    id(&format!("page:{card}:{}", page - 1)),
                    false,
                ));
            }
            if page + 1 < pages {
                nav.push(button(
                    t!(th: "ถัดไป", en: "Next"),
                    "▶",
                    ButtonStyle::Secondary,
                    id(&format!("page:{card}:{}", page + 1)),
                    false,
                ));
            }
            components.push(row(nav));
        }
        Message {
            content,
            components,
            delete_button: DeleteButton::Never,
            ..Message::default()
        }
    }

    /// Fold one page's ticks into the stored selection; other pages' picks stay. Empty = all.
    fn apply_pick(&self, channel: u64, page: usize, values: &[String]) -> EvalState {
        let stems = self.stems();
        let stored = self.store.get_state(channel).selected_prompts;
        let partial = !stored.is_empty();
        let chosen: Vec<String> = if partial && values.iter().any(|v| v == ALL) {
            Vec::new()
        } else {
            let on_page: Vec<&String> = stems.iter().skip(page * PAGE).take(PAGE).collect();
            let base: Vec<&String> = if partial {
                stems.iter().filter(|s| stored.contains(s)).collect()
            } else {
                stems.iter().collect()
            };
            let keep: Vec<String> = stems
                .iter()
                .filter(|s| (base.contains(s) && !on_page.contains(s)) || values.contains(s))
                .cloned()
                .collect();
            if keep.len() == stems.len() {
                Vec::new()
            } else {
                keep
            }
        };
        tracing::info!(
            channel,
            selected = chosen.len(),
            total = stems.len(),
            "eval-ui: prompt selection"
        );
        self.store.set_selected_prompts(channel, &chosen)
    }

    // ── Clicks ────────────────────────────────────────────────────

    async fn defer(&self, interaction: &mut Interaction) {
        if interaction.acknowledged {
            return;
        }
        match self.queue.out().defer_update(interaction).await {
            Ok(()) => interaction.acknowledged = true,
            Err(error) => tracing::warn!(%error, "eval-ui: interaction defer failed"),
        }
    }

    async fn send(&self, channel: Id<ChannelMarker>, message: &Message) {
        if let Err(error) = self.queue.out().send(channel, message).await {
            tracing::warn!(%channel, %error, "eval-ui: send failed");
        }
    }

    async fn repaint(&self, channel: Id<ChannelMarker>, interaction: &mut Interaction) {
        self.queue
            .respond_edit(interaction, card_edit(self.card(channel.get())))
            .await;
    }

    /// One component click on an eval card or picker.
    pub async fn click(
        self: &Arc<Self>,
        channel: Id<ChannelMarker>,
        custom_id: &str,
        values: &[String],
        interaction: &mut Interaction,
    ) {
        let ch = channel.get();
        let action = custom_id
            .strip_prefix(&format!("saengharness:{KIND}:"))
            .unwrap_or("");
        let first = values.first().map(String::as_str).unwrap_or("");
        tracing::info!(channel = ch, action, "eval-ui: click");
        let (verb, rest) = action.split_once(':').unwrap_or((action, ""));
        match verb {
            "open" => {
                self.defer(interaction).await;
                self.send(channel, &self.card(ch)).await;
            }
            "target" | "judge" | "target_model" | "judge_model" => {
                if !first.is_empty() {
                    let written = match verb {
                        "target" => self.store.set_target(ch, first),
                        "judge" => self.store.set_judge(ch, first),
                        "target_model" => self.store.set_target_pick(ch, first),
                        _ => self.store.set_judge_pick(ch, first),
                    };
                    if written.is_none() {
                        tracing::warn!(
                            channel = ch,
                            action,
                            value = first,
                            "eval-ui: value refused"
                        );
                    }
                }
                self.repaint(channel, interaction).await;
            }
            "local_ctx" => {
                self.store.toggle_local_ctx(ch);
                self.repaint(channel, interaction).await;
            }
            "start" | "calibrate" => {
                let mode = if verb == "start" {
                    MODE_SUITE
                } else {
                    MODE_CALIBRATION
                };
                self.repaint(channel, interaction).await;
                tokio::spawn(self.clone().drive(channel, mode, interaction.message));
            }
            "stop" => {
                let stopped = run::request_stop(ch);
                self.repaint(channel, interaction).await;
                self.send(channel, &text(if stopped { stop_after() } else { idle() }))
                    .await;
            }
            "stop_now" => {
                // Ack before the kill: it can block for seconds.
                self.defer(interaction).await;
                let host = self.host.clone();
                let stopped =
                    tokio::task::spawn_blocking(move || run::request_hard_stop(&*host, ch))
                        .await
                        .unwrap_or(false);
                self.repaint(channel, interaction).await;
                self.send(channel, &text(if stopped { stop_now() } else { idle() }))
                    .await;
            }
            "pick" if rest.is_empty() => {
                self.defer(interaction).await;
                let card = interaction.message.map(|m| m.message.get());
                self.send(channel, &self.picker(ch, card, 0)).await;
            }
            "pick" | "page" => {
                let (card, page) = rest.split_once(':').unwrap_or((rest, "0"));
                let card: u64 = card.parse().unwrap_or(0);
                let page: usize = page.parse().unwrap_or(0);
                let mut edit = card_edit(self.picker(ch, Some(card), page));
                if verb == "pick" {
                    let state = self.apply_pick(ch, page, values);
                    let total = self.stems().len();
                    let summary = if state.selected_prompts.is_empty() {
                        t!(
                            th: format!("✅ จะรันทุก prompt ({total} ไฟล์)"),
                            en: format!("✅ Will run every prompt ({total} files)")
                        )
                    } else {
                        t!(
                            th: format!(
                                "✅ จะรัน {}/{total} prompt: {}",
                                state.selected_prompts.len(),
                                backticked(&state.selected_prompts)
                            ),
                            en: format!(
                                "✅ Will run {}/{total} prompts: {}",
                                state.selected_prompts.len(),
                                backticked(&state.selected_prompts)
                            )
                        )
                    };
                    edit = card_edit(self.picker(ch, Some(card), page));
                    edit.content = Some(summary);
                }
                self.queue.respond_edit(interaction, edit).await;
                if verb == "pick" && card != 0 {
                    let target = MessageRef {
                        channel,
                        message: Id::new(card),
                    };
                    self.queue
                        .flush_edit(target, card_edit(self.card(ch)))
                        .await;
                }
            }
            _ => {
                tracing::warn!(channel = ch, custom_id, "eval-ui: unknown click");
                self.defer(interaction).await;
            }
        }
    }
}
