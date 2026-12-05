//! Gemini (agy) model/effort profile picked on the main dashboard. One SQLite row
//! (`SCHEMA`) holds the profile; the body is `{"model": .., "efforts": {model: effort}}`.
//! Precedence for a run: thread `!model` > dashboard pick > `AGY_MODEL` fallback.
use rusqlite::{Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::sync::RwLock;

use crate::t;

/// Table holding the single profile row (`id = 1`). Wave 2 adds it to `MIGRATIONS`.
pub const SCHEMA: &str =
    "CREATE TABLE agy_profile (id INTEGER PRIMARY KEY CHECK (id = 1), body TEXT NOT NULL);";
/// Select option value meaning "no override".
pub const DEFAULT_OPTION: &str = "__default__";
pub const DEFAULT_EFFORT: &str = "medium";
fn default_label() -> &'static str {
    t!(th: "ค่า default (config)", en: "Default (config)")
}

/// One pickable agy model. `efforts` empty = the model takes no `--effort`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub emoji: &'static str,
    pub efforts: &'static [&'static str],
}

/// Offline fallback: the Gemini base models agy 1.5.24 offers over ACP (CLI order, ladders from
/// its `{model}-{effort}` ids). Orchestrator and Claude ids stay reachable via the discovered list.
pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "gemini-4-neon",
        label: "Gemini 4 Neon",
        emoji: "💡",
        efforts: &["low", "medium", "high", "xhigh"],
    },
    ModelSpec {
        id: "gemini-4-carbon",
        label: "Gemini 4 Carbon",
        emoji: "⚫",
        efforts: &["low", "medium", "high"],
    },
    ModelSpec {
        id: "gemini-4-hydrogen",
        label: "Gemini 4 Hydrogen",
        emoji: "💧",
        efforts: &["low", "medium", "high", "xhigh"],
    },
];

impl ModelSpec {
    /// The select-option description (language of the moment); a model only the CLI listed has
    /// none.
    pub fn description(&self) -> &'static str {
        if !MODELS.iter().any(|m| m.id == self.id) {
            ""
        } else {
            t!(th: "เลือก effort ได้", en: "Effort is selectable")
        }
    }
}

/// Every model id the CLI ever offered that [`MODELS`] lacks, so a pick on it validates and
/// labels. Append-only; the first registration of an id wins.
static EXTRA: RwLock<Vec<&'static ModelSpec>> = RwLock::new(Vec::new());

/// The [`ModelSpec`]s of a CLI model list (`(id, name)` in CLI order, best first): a [`MODELS`]
/// id keeps its own row (label, ladder, emoji), so every renderer names it the same; any other
/// id is registered for [`spec`] under the CLI's name with no effort ladder.
// ponytail: an unknown model gets no ladder even when the session offers a `thought_level` select;
// add per-model ladders once a signed-in spike shows the CLI's effort shape.
pub fn discovered_specs(offered: &[(String, String)]) -> Vec<ModelSpec> {
    let leak = |s: &str| -> &'static str { Box::leak(s.to_owned().into_boxed_str()) };
    offered
        .iter()
        .map(|(id, name)| {
            if let Some(m) = spec(Some(id)) {
                return *m;
            }
            let mut extra = EXTRA
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(m) = extra.iter().find(|m| m.id == id.as_str()) {
                return **m;
            }
            // Leaked once per new id: the CLI's model list is small and changes rarely.
            let m: &'static ModelSpec = Box::leak(Box::new(ModelSpec {
                id: leak(id),
                label: leak(name),
                emoji: "♊",
                efforts: &[],
            }));
            extra.push(m);
            *m
        })
        .collect()
}

pub fn spec(model: Option<&str>) -> Option<&'static ModelSpec> {
    let model = model?;
    MODELS.iter().find(|m| m.id == model).or_else(|| {
        EXTRA
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|m| m.id == model)
            .copied()
    })
}

/// Quoted form of an optional string (`'x'`, or `None`), for error texts the owner sees verbatim.
fn quote_repr(s: Option<&str>) -> String {
    match s {
        None => "None".into(),
        Some(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    #[error("unknown Gemini model: {}", quote_repr(Some(.0)))]
    UnknownModel(String),
    #[error("effort {} is not valid for {}", quote_repr(Some(.effort)), quote_repr(.model.as_deref()))]
    BadEffort {
        effort: String,
        model: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    model: Option<String>,
    efforts: BTreeMap<String, String>,
}

impl Default for Profile {
    fn default() -> Self {
        let efforts = MODELS
            .iter()
            .filter(|m| !m.efforts.is_empty())
            .map(|m| (m.id.to_string(), DEFAULT_EFFORT.to_string()))
            .collect();
        Self {
            model: None,
            efforts,
        }
    }
}

impl Profile {
    /// Parse a stored body; anything invalid falls back to the default.
    pub fn from_json(body: &str) -> Self {
        let mut p = Self::default();
        let Ok(serde_json::Value::Object(raw)) = serde_json::from_str(body) else {
            tracing::warn!(
                len = body.len(),
                reason = "not a JSON object",
                "agy: profile body invalid"
            );
            return p;
        };
        let model = raw
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if spec(Some(model)).is_some() {
            p.model = Some(model.to_string());
        } else if !model.is_empty() {
            // A model the CLI no longer offers (e.g. a dropped `gemini-3.8-flash`): no override.
            tracing::warn!(
                model,
                outcome = "default",
                reason = "model not offered",
                "agy: profile model dropped"
            );
        }
        if let Some(stored) = raw.get("efforts").and_then(|v| v.as_object()) {
            // Every stored model on a ladder, so a discovered model keeps its effort too.
            for (key, v) in stored {
                let v = v.as_str().unwrap_or("").trim().to_lowercase();
                if effort_choices(Some(key)).contains(&v.as_str()) {
                    p.efforts.insert(key.clone(), v);
                }
            }
        }
        p
    }

    pub fn to_json(&self) -> String {
        serde_json::json!({ "model": self.model, "efforts": self.efforts }).to_string()
    }

    /// Dashboard-picked model id; None = no override.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// Effort remembered for `model` (None = the picked one); "" when it takes none.
    pub fn effort(&self, model: Option<&str>) -> String {
        let resolved = model.or(self.model());
        self.efforts
            .get(resolved.unwrap_or(""))
            .cloned()
            // silent-ok: HashMap lookup: no effort stored means empty effort
            .unwrap_or_default()
    }

    /// Pick a model (None = no override); returns its effort ("" if none).
    pub fn set_model(&mut self, model: Option<&str>) -> Result<String, ProfileError> {
        if let Some(m) = model
            && spec(Some(m)).is_none()
        {
            return Err(ProfileError::UnknownModel(m.to_string()));
        }
        self.model = model.map(str::to_string);
        Ok(self.effort(Some(model.unwrap_or(""))))
    }

    /// Set the effort of `model` (None = the picked one).
    pub fn set_effort(&mut self, effort: &str, model: Option<&str>) -> Result<(), ProfileError> {
        let resolved = model.or(self.model()).map(str::to_string);
        if !effort_choices(resolved.as_deref()).contains(&effort) {
            return Err(ProfileError::BadEffort {
                effort: effort.to_string(),
                model: resolved,
            });
        }
        self.efforts
            // silent-ok: Option model: no override is stored under the empty key
            .insert(resolved.unwrap_or_default(), effort.to_string());
        Ok(())
    }

    /// `--model`/`--effort` flags for one agy run plus the badge naming what it ran on.
    /// `thread_effort` (the thread's effort pick) beats the dashboard effort when it is on
    /// the model's ladder. No model anywhere = no flags, no badge.
    pub fn cli_flags(
        &self,
        thread_model: &str,
        fallback_model: &str,
        thread_effort: &str,
    ) -> (Vec<String>, Option<String>) {
        let model = [thread_model, self.model().unwrap_or(""), fallback_model]
            .into_iter()
            .find(|m| !m.is_empty());
        let Some(model) = model else {
            return (vec![], None);
        };
        let mut flags = vec!["--model".to_string(), model.to_string()];
        let ladder = effort_choices(Some(model));
        let effort = if ladder.is_empty() {
            String::new()
        } else if ladder.contains(&thread_effort) {
            thread_effort.to_string()
        } else {
            self.effort(Some(model))
        };
        let label = model_label(Some(model));
        if effort.is_empty() {
            return (flags, Some(label));
        }
        flags.extend(["--effort".to_string(), effort.clone()]);
        (flags, Some(format!("{label}·{effort}")))
    }

    /// One-line summary for the dashboard embed.
    pub fn summary(&self) -> String {
        let label = model_label(self.model());
        let effort = if self.model.is_some() {
            self.effort(None)
        } else {
            String::new()
        };
        if effort.is_empty() {
            format!("`{label}`")
        } else {
            format!("`{label}` · effort `{effort}`")
        }
    }
}

pub fn model_label(model: Option<&str>) -> String {
    match (spec(model), model) {
        (Some(s), _) => s.label.to_string(),
        (None, Some(m)) if !m.is_empty() => m.to_string(),
        _ => default_label().to_string(),
    }
}

pub fn effort_choices(model: Option<&str>) -> &'static [&'static str] {
    spec(model).map_or(&[], |s| s.efforts)
}

/// One rung down the ladder; None at the bottom, off the ladder, or without a ladder.
pub fn lower_effort(model: Option<&str>, effort: &str) -> Option<&'static str> {
    let ladder = effort_choices(model);
    let i = ladder.iter().position(|e| *e == effort)?;
    i.checked_sub(1).map(|j| ladder[j])
}

/// Stored profile; a missing or unreadable row is the default.
pub fn load(conn: &Connection) -> Profile {
    match conn
        .query_row("SELECT body FROM agy_profile WHERE id = 1", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()
    {
        Ok(Some(body)) => {
            let p = Profile::from_json(&body);
            tracing::info!(
                model = p.model().unwrap_or(""),
                outcome = "stored",
                "agy: profile read"
            );
            p
        }
        Ok(None) => {
            tracing::info!(outcome = "default", reason = "no row", "agy: profile read");
            Profile::default()
        }
        Err(e) => {
            tracing::warn!(error = %e, outcome = "default", "agy: profile read failed");
            Profile::default()
        }
    }
}

pub fn save(conn: &Connection, p: &Profile) -> rusqlite::Result<()> {
    let body = p.to_json();
    if let Err(e) = conn.execute(
        "INSERT INTO agy_profile (id, body) VALUES (1, ?1) \
         ON CONFLICT(id) DO UPDATE SET body = excluded.body",
        [&body],
    ) {
        tracing::warn!(error = %e, "agy: profile write failed");
        return Err(e);
    }
    tracing::info!(
        model = p.model().unwrap_or(""),
        effort = p.effort(None),
        "agy: profile written"
    );
    Ok(())
}

/// Effort select of the main dashboard; present only when the picked model has a ladder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffortSelect {
    pub model: String,
    pub placeholder: String,
    pub choices: &'static [&'static str],
    pub default: String,
}

/// What the main dashboard's agy selects show (custom ids `agy_model` / `agy_effort`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardSelects {
    pub model_placeholder: String,
    /// Option value marked default: the picked model id or `DEFAULT_OPTION`.
    pub model_default: String,
    pub effort: Option<EffortSelect>,
}

pub fn dashboard_selects(p: &Profile) -> DashboardSelects {
    let model = p.model();
    let label = model_label(model);
    let effort = model
        .filter(|m| !effort_choices(Some(m)).is_empty())
        .map(|m| {
            let current = p.effort(Some(m));
            EffortSelect {
                model: m.to_string(),
                placeholder: format!("🎚️ Gemini Effort ({label}: {current})"),
                choices: effort_choices(Some(m)),
                default: current,
            }
        });
    DashboardSelects {
        model_placeholder: t!(
            th: format!("♊ Gemini Model (ปัจจุบัน: {label})"),
            en: format!("♊ Gemini Model (current: {label})")
        ),
        model_default: model.unwrap_or(DEFAULT_OPTION).to_string(),
        effort,
    }
}

/// The gemini [`crate::model_resolve::ModelStore`]: the `agy_profile` row behind a lock.
/// The table is the CLI's last offered list (cached per process, CLI order), else [`MODELS`].
pub struct DbStore(common::store::Db, RwLock<Option<Vec<ModelSpec>>>);

impl DbStore {
    pub fn new(conn: Connection) -> Self {
        Self(common::store::Db::new(conn), RwLock::new(None))
    }

    /// The pickable Gemini models: the discovered list, else [`MODELS`].
    pub fn models(&self) -> Vec<ModelSpec> {
        self.1
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| MODELS.to_vec())
    }
}

impl crate::model_resolve::ModelStore for DbStore {
    fn discovered(&self, offered: &[(String, String)]) {
        if offered.is_empty() {
            return;
        }
        let list = discovered_specs(offered);
        let mut slot = self
            .1
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref() != Some(&list) {
            tracing::info!(
                models = list.len(),
                first = list[0].id,
                "agy: models discovered"
            );
            *slot = Some(list);
        }
    }

    fn table(&self) -> Vec<crate::claude::profile::ModelSpec> {
        self.models()
            .iter()
            .map(|m| crate::claude::profile::ModelSpec {
                key: m.id,
                api_id: m.id,
                label: m.label,
                emoji: m.emoji,
                description: m.description(),
                efforts: m.efforts,
                plan: None,
            })
            .collect()
    }

    fn model(&self) -> Option<String> {
        load(&self.0.conn()).model().map(str::to_owned)
    }

    fn effort(&self, model: &str) -> Option<String> {
        let ladder = effort_choices(Some(model));
        if ladder.is_empty() {
            return None;
        }
        let stored = load(&self.0.conn()).effort(Some(model));
        if ladder.contains(&stored.as_str()) {
            return Some(stored);
        }
        let fallback = if ladder.contains(&DEFAULT_EFFORT) {
            DEFAULT_EFFORT
        } else {
            ladder[0]
        };
        tracing::warn!(
            model,
            stored = %stored,
            effort = fallback,
            reason = "stored effort not on the ladder",
            "agy: profile effort fallback"
        );
        Some(fallback.to_owned())
    }

    fn set(&self, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
        tracing::info!(
            model = model.unwrap_or(""),
            effort = effort.unwrap_or(""),
            "agy: profile set"
        );
        let conn = self.0.conn();
        let mut p = load(&conn);
        let rejected = |e: ProfileError| {
            tracing::warn!(error = %e, "agy: profile set rejected");
            e.to_string()
        };
        p.set_model(model).map_err(rejected)?;
        if let (Some(m), Some(e)) = (model, effort.filter(|e| !e.is_empty())) {
            p.set_effort(e, Some(m)).map_err(rejected)?;
        }
        save(&conn, &p).map_err(|e| e.to_string())
    }
}
