//! codex (`codex` backend) model/effort pick on the main dashboard: one SQLite row (`SCHEMA`),
//! body `{"model": .., "efforts": {model: effort}}`. The select table is the CLI's `model/list`
//! (cached per bot process, refreshed by a turn once older than [`REFRESH`]), else [`MODELS`].
//! Precedence for a run is `model_resolve::Models::resolve`: thread `!model` > pin > this pick >
//! `CODEX_MODEL`. Doc: `docs/codex-cli.md#models`.

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use crate::claude::profile::ModelSpec;
use crate::codex::app_server::CodexModel;

/// Table holding the single pick row (`id = 1`); a `MIGRATIONS` step.
pub const SCHEMA: &str =
    "CREATE TABLE codex_profile (id INTEGER PRIMARY KEY CHECK (id = 1), body TEXT NOT NULL);";
/// Age past which a turn re-reads `model/list`.
pub const REFRESH: Duration = Duration::from_secs(3600);
/// Ladder of most models (`model/list`, codex-cli 0.173.0, 2026-12-05).
pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max", "ultra"];
/// Ladder of the Luna models (no `ultra`).
pub const EFFORTS_NO_ULTRA: &[&str] = &["low", "medium", "high", "xhigh", "max"];

const EMOJI: &str = "🌀";

const fn m(id: &'static str, label: &'static str, efforts: &'static [&'static str]) -> ModelSpec {
    ModelSpec {
        key: id,
        api_id: id,
        label,
        emoji: EMOJI,
        description: "",
        efforts,
        plan: None,
    }
}

/// Offline fallback: the models `model/list` answered (recorded in
/// `tests/fixtures/codex_app_server/handshake_account_models.jsonl`, CLI order).
pub const MODELS: &[ModelSpec] = &[
    m("gpt-6.2-sol", "GPT-6.2-Sol", EFFORTS),
    m("gpt-6.2-astra", "GPT-6.2-Astra", EFFORTS),
    m("gpt-6.1-terra", "GPT-6.1 Terra", EFFORTS),
    m("gpt-6.1-sol", "GPT-6.1-Sol", EFFORTS),
    m("gpt-6-astra", "GPT-6-Astra", EFFORTS),
    m("gpt-6-sol", "GPT-6-Sol", EFFORTS),
    m("gpt-6-luna", "GPT-6-Luna", EFFORTS_NO_ULTRA),
    m("gpt-5.6-luna", "GPT-5.6-Luna", EFFORTS_NO_ULTRA),
];

/// Ids the CLI listed that [`MODELS`] lacks (append-only, leaked once per id).
static EXTRA: RwLock<Vec<&'static ModelSpec>> = RwLock::new(Vec::new());

/// The spec of `id`: [`MODELS`], else one the CLI listed.
pub fn spec(id: &str) -> Option<ModelSpec> {
    MODELS.iter().find(|m| m.key == id).copied().or_else(|| {
        EXTRA
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|m| m.key == id)
            .map(|m| **m)
    })
}

/// The specs of a `model/list` answer (CLI order): a [`MODELS`] id keeps its row; any other id
/// is registered with the CLI's name and ladder.
pub fn listed_specs(listed: &[CodexModel]) -> Vec<ModelSpec> {
    let leak = |s: &str| -> &'static str { Box::leak(s.to_owned().into_boxed_str()) };
    listed
        .iter()
        .map(|cm| {
            if let Some(m) = spec(&cm.id) {
                return m;
            }
            let mut extra = EXTRA
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let efforts: &'static [&'static str] = Box::leak(
                cm.efforts
                    .iter()
                    .map(|e| leak(e))
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            );
            let id = leak(&cm.id);
            let spec: &'static ModelSpec =
                Box::leak(Box::new(m(id, leak(&cm.display_name), efforts)));
            extra.push(spec);
            *spec
        })
        .collect()
}

/// The display name of `model` (the badge, the job summary): the spec label, else the id.
pub fn model_label(model: &str) -> String {
    spec(model).map_or_else(|| model.to_owned(), |s| s.label.to_owned())
}

/// `effort` when `model` lists it (or the model / its ladder is unknown: the CLI decides);
/// `None` with a WARN when the model's ladder lacks it.
pub fn checked_effort(model: Option<&str>, effort: Option<&str>) -> Option<String> {
    let effort = effort.map(str::trim).filter(|e| !e.is_empty())?;
    if let Some(s) = model.and_then(spec)
        && !s.efforts.is_empty()
        && !s.efforts.contains(&effort)
    {
        tracing::warn!(
            model = s.key,
            effort,
            next = "CLI default effort",
            "codex: effort not listed by the model, dropped"
        );
        return None;
    }
    Some(effort.to_owned())
}

/// The `codex` [`crate::model_resolve::ModelStore`]: the `codex_profile` row, the listed models
/// with when they were read, and the effort a model with none stored gets (`CODEX_EFFORT`).
pub struct DbStore {
    db: common::store::Db,
    listed: RwLock<Option<(Instant, Vec<ModelSpec>)>>,
    default_effort: Option<String>,
}

impl DbStore {
    /// `default_effort` = `CODEX_EFFORT` (`""` = none: the CLI decides).
    pub fn new(conn: Connection, default_effort: &str) -> Self {
        Self {
            db: common::store::Db::new(conn),
            listed: RwLock::new(None),
            default_effort: Some(default_effort.trim().to_lowercase()).filter(|e| !e.is_empty()),
        }
    }

    fn load(&self) -> (Option<String>, BTreeMap<String, String>) {
        let body = self
            .db
            .conn()
            .query_row("SELECT body FROM codex_profile WHERE id = 1", [], |r| {
                r.get::<_, String>(0)
            })
            .optional();
        let body = match body {
            Ok(Some(body)) => body,
            Ok(None) => return (None, BTreeMap::new()),
            Err(e) => {
                tracing::warn!(error = %e, outcome = "default", "codex: profile read failed");
                return (None, BTreeMap::new());
            }
        };
        let v: Value = serde_json::from_str(&body).unwrap_or_else(|e| {
            tracing::warn!(error = %e, len = body.len(), outcome = "default", "codex: profile body invalid");
            Value::Null
        });
        let model = v["model"].as_str().map(str::to_owned);
        let efforts = v["efforts"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, e)| Some((k.clone(), e.as_str()?.to_owned())))
            .collect();
        (model, efforts)
    }
}

impl crate::model_resolve::ModelStore for DbStore {
    fn discovered(&self, offered: &[(String, String)]) {
        if offered.is_empty() {
            return;
        }
        // Ids already registered by `listed_specs` keep their ladder; a bare id gets none.
        let listed: Vec<CodexModel> = offered
            .iter()
            .map(|(id, name)| CodexModel {
                id: id.clone(),
                display_name: name.clone(),
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
            })
            .collect();
        let list = listed_specs(&listed);
        tracing::info!(
            models = list.len(),
            first = list[0].key,
            "codex: models discovered"
        );
        *self
            .listed
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((Instant::now(), list));
    }

    fn refresh_due(&self) -> bool {
        self.listed
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= REFRESH)
    }

    fn table(&self) -> Vec<ModelSpec> {
        self.listed
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(|| MODELS.to_vec(), |(_, list)| list.clone())
    }

    fn model(&self) -> Option<String> {
        self.load().0.filter(|m| spec(m).is_some())
    }

    fn effort(&self, model: &str) -> Option<String> {
        let ladder = spec(model)?.efforts;
        if ladder.is_empty() {
            return None;
        }
        let stored = self.load().1.remove(model);
        stored
            .or_else(|| self.default_effort.clone())
            .filter(|e| ladder.contains(&e.as_str()))
    }

    fn set(&self, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
        tracing::info!(
            model = model.unwrap_or(""),
            effort = effort.unwrap_or(""),
            "codex: profile set"
        );
        let refuse = |e: String| {
            tracing::warn!(error = %e, "codex: profile set rejected");
            e
        };
        if let Some(m) = model
            && spec(m).is_none()
        {
            return Err(refuse(format!("unknown ChatGPT model: '{m}'")));
        }
        let (_, mut efforts) = self.load();
        if let (Some(m), Some(e)) = (model, effort.filter(|e| !e.is_empty())) {
            // silent-ok: spec checked above
            let ladder = spec(m).map_or(&[][..], |s| s.efforts);
            if !ladder.contains(&e) {
                return Err(refuse(format!("effort '{e}' is not valid for '{m}'")));
            }
            efforts.insert(m.to_owned(), e.to_owned());
        }
        let body = json!({"model": model, "efforts": efforts}).to_string();
        self.db
            .conn()
            .execute(
                "INSERT INTO codex_profile (id, body) VALUES (1, ?1) \
                 ON CONFLICT(id) DO UPDATE SET body = excluded.body",
                [&body],
            )
            .map(|_| ())
            .map_err(|e| {
                tracing::warn!(error = %e, "codex: profile write failed");
                e.to_string()
            })
    }
}
