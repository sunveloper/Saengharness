//! Model choices shown in selects (M3): the ONE table behind the
//! dashboard dropdowns and every picker outside it (eval target/judge, the
//! session-limit card).
//!
//! claude = model + effort (plan-filtered by the account NEW threads get), agy (key `agy`) = model
//! plus effort when that model has a ladder, a harness backend with a non-empty table = model,
//! anything else = no select. Pickers here never write the global profiles: the caller stores
//! the pick per place and applies it with [`apply_to_thread`].

use crate::claude::profile::{
    CLAUDE_MODEL_CHOICES, ModelSpec, claude_effort_choices, effort_label, model_description,
    model_spec,
};
use crate::model_resolve::{CLAUDE, Models};
use crate::t;

/// Discord rejects an empty option value, so "no override" needs a real one.
pub const DEFAULT_VALUE: &str = "__default__";
pub fn default_label() -> &'static str {
    t!(th: "ค่า default (dashboard)", en: "Default (dashboard)")
}

fn default_description() -> &'static str {
    t!(
        th: "ไม่ override — ใช้ค่าที่ตั้งไว้ใน dashboard",
        en: "No override — use what is set on the dashboard"
    )
}
const GEAR: &str = "⚙️";
/// Discord caps a select at 25 options and label / description at 100 chars.
const MAX_OPTIONS: usize = 25;
const MAX_TEXT: usize = 100;

/// One pickable (model, effort).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// `model|effort` (`model|` without a ladder).
    pub value: String,
    pub model: String,
    pub effort: Option<String>,
    pub label: String,
    pub emoji: String,
    pub description: String,
}

/// A Discord select option, renderer-neutral.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectChoice {
    pub label: String,
    pub value: String,
    pub emoji: String,
    pub description: Option<String>,
    pub default: bool,
}

fn cut(text: &str) -> String {
    common::text::clip_chars(text, MAX_TEXT).to_owned()
}

fn cut_opt(text: &str) -> Option<String> {
    Some(cut(text)).filter(|t| !t.is_empty())
}

/// The pickable models of `backend` (dashboard order, plan-filtered for claude); empty = no
/// select.
pub fn model_specs(models: &Models, backend: &str) -> Vec<ModelSpec> {
    if backend == CLAUDE {
        // Every picker here starts a new thread, so the account new threads get is the one whose
        // plan matters (Fable = Max).
        let allowed = models.claude.allowed_models(None);
        return CLAUDE_MODEL_CHOICES
            .iter()
            .filter(|s| allowed.contains(&s.key))
            .copied()
            .collect();
    }
    models
        .backend(backend)
        .map(|b| b.store.table())
        .unwrap_or_default() // silent-ok: unknown backend has no model table, Option lookup
}

/// The effort ladder of `model` on `backend`; empty = no effort.
fn ladder(models: &Models, backend: &str, model: &str) -> Vec<&'static str> {
    if backend == CLAUDE {
        return claude_effort_choices(model).to_vec();
    }
    match models.backend(backend) {
        Some(b) => b
            .store
            .table()
            .iter()
            .find(|s| s.key == model)
            .map(|s| s.efforts.to_vec())
            .unwrap_or_default(), // silent-ok: unknown model has no effort ladder, Option lookup
        None => Vec::new(),
    }
}

pub fn has_model_choices(models: &Models, backend: &str) -> bool {
    !model_specs(models, backend).is_empty()
}

/// Every pickable (model, effort) of `backend` in dashboard order; empty = no select.
pub fn model_choices(models: &Models, backend: &str) -> Vec<Choice> {
    let mut out = Vec::new();
    for spec in model_specs(models, backend) {
        let efforts = ladder(models, backend, spec.key);
        let efforts: Vec<Option<&str>> = if efforts.is_empty() {
            vec![None]
        } else {
            efforts.into_iter().map(Some).collect()
        };
        for effort in efforts {
            out.push(Choice {
                value: format!("{}|{}", spec.key, effort.unwrap_or("")),
                model: spec.key.to_string(),
                effort: effort.map(Into::into),
                label: match effort {
                    Some(e) => format!("{} · {e}", spec.label),
                    None => spec.label.to_string(),
                },
                emoji: spec.emoji.to_string(),
                description: effort
                    .and_then(effort_label)
                    .map_or_else(|| model_description(&spec), |(_, text)| text)
                    .to_string(),
            });
        }
    }
    out
}

/// A model-only select (the dashboard's), `current` marked default. `default_entry` = (value,
/// label, description) for a leading "no override" option, marked when `current` is empty.
pub fn model_options(
    models: &Models,
    backend: &str,
    current: Option<&str>,
    default_entry: Option<(&str, &str, &str)>,
) -> Vec<SelectChoice> {
    let current = current.unwrap_or("");
    let mut options = Vec::new();
    if let Some((value, label, description)) = default_entry {
        options.push(SelectChoice {
            label: label.into(),
            value: value.into(),
            emoji: GEAR.into(),
            description: cut_opt(description),
            default: current.is_empty(),
        });
    }
    options.extend(
        model_specs(models, backend)
            .into_iter()
            .map(|s| SelectChoice {
                label: s.label.into(),
                value: s.key.into(),
                emoji: s.emoji.into(),
                description: cut_opt(model_description(&s)),
                default: s.key == current,
            }),
    );
    options
}

/// An effort-only select for `model` on `backend` (EFFORT_LABELS text).
pub fn effort_options(
    models: &Models,
    backend: &str,
    model: Option<&str>,
    current: Option<&str>,
) -> Vec<SelectChoice> {
    ladder_options(&ladder(models, backend, model.unwrap_or("")), current)
}

/// One option per effort of `ladder`: the taxonomy's display name (`xhigh` = Extra), the
/// EFFORT_LABELS text below; `current` is the default.
pub fn ladder_options(ladder: &[&str], current: Option<&str>) -> Vec<SelectChoice> {
    ladder
        .iter()
        .copied()
        .map(|effort| {
            let (emoji, text) = match effort_label(effort) {
                Some((emoji, text)) => (emoji.to_string(), text.to_string()),
                None => (GEAR.to_string(), format!("effort {effort}")),
            };
            SelectChoice {
                label: crate::backend_taxonomy::effort_label(effort),
                value: effort.into(),
                emoji,
                description: cut_opt(&text),
                default: Some(effort) == current,
            }
        })
        .collect()
}

/// Display text of a stored pick; the default label when nothing is picked.
pub fn choice_label(
    models: &Models,
    backend: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> String {
    let Some(model) = model.filter(|m| !m.is_empty()) else {
        return default_label().into();
    };
    let effort = effort.filter(|e| !e.is_empty());
    model_choices(models, backend)
        .into_iter()
        .find(|c| c.model == model && c.effort.as_deref() == effort)
        .map(|c| c.label)
        .unwrap_or_else(|| match effort {
            Some(e) => format!("{model} · {e}"),
            None => model.into(),
        })
}

/// Options for the combined model·effort select, the stored pick marked default; empty for a
/// backend with no model select.
pub fn select_options(
    models: &Models,
    backend: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Vec<SelectChoice> {
    let choices = model_choices(models, backend);
    if choices.is_empty() {
        return Vec::new();
    }
    let current = match model.filter(|m| !m.is_empty()) {
        Some(m) => format!("{m}|{}", effort.unwrap_or("")),
        None => DEFAULT_VALUE.into(),
    };
    let mut options = vec![SelectChoice {
        label: default_label().into(),
        value: DEFAULT_VALUE.into(),
        emoji: GEAR.into(),
        description: Some(default_description().into()),
        default: current == DEFAULT_VALUE,
    }];
    options.extend(
        choices
            .into_iter()
            .take(MAX_OPTIONS - 1)
            .map(|c| SelectChoice {
                label: cut(&c.label),
                description: cut_opt(&c.description),
                default: c.value == current,
                value: c.value,
                emoji: c.emoji,
            }),
    );
    options
}

/// (model, effort) of a select value; (None, None) for the default entry. `Err` for a value
/// `backend` does not offer, so a stale card never hands one backend another's model id.
pub fn parse_choice(
    models: &Models,
    backend: &str,
    value: &str,
) -> Result<(Option<String>, Option<String>), String> {
    if value == DEFAULT_VALUE {
        return Ok((None, None));
    }
    model_choices(models, backend)
        .into_iter()
        .find(|c| c.value == value)
        .map(|c| (Some(c.model), c.effort))
        .ok_or_else(|| {
            tracing::warn!(
                backend,
                value,
                reason = "stale card or another backend's id",
                "dashboard: model choice not offered"
            );
            format!("model choice '{value}' is not offered for backend '{backend}'")
        })
}

/// True when (model, effort) is a pick `backend`'s table holds; no model always is. claude is
/// table-wide, not plan-filtered: a stored pick stays valid when the effective account changes.
pub fn is_offered(
    models: &Models,
    backend: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> bool {
    let Some(model) = model.filter(|m| !m.is_empty()) else {
        return true;
    };
    let effort = effort.filter(|e| !e.is_empty());
    if backend == CLAUDE {
        let ladder = claude_effort_choices(model);
        return model_spec(model).is_some()
            && match effort {
                Some(e) => ladder.contains(&e),
                None => ladder.is_empty(),
            };
    }
    model_choices(models, backend)
        .iter()
        .any(|c| c.model == model && c.effort.as_deref() == effort)
}

/// Write the pick as the thread's `!model` / effort overrides (`None` clears), which every
/// runner reads ahead of the dashboard profile.
pub fn apply_to_thread(
    models: &Models,
    channel_id: u64,
    model: Option<&str>,
    effort: Option<&str>,
) {
    models.threads.set_thread_model(channel_id, model);
    let effort_saved = models.threads.set_thread_effort(channel_id, effort);
    tracing::info!(
        channel = channel_id,
        model = model.unwrap_or(""),
        effort = effort.unwrap_or(""),
        effort_saved,
        "backend: thread model override"
    );
    if !effort_saved {
        tracing::warn!(
            channel = channel_id,
            effort = effort.unwrap_or(""),
            reason = "effort not on the widest ladder; nothing written",
            "backend: thread effort not saved"
        );
    }
}
