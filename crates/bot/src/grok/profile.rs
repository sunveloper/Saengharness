//! Grok (`grok` backend) model/effort pick on the main dashboard: one SQLite row (`SCHEMA`), body
//! `{"model": .., "efforts": {model: effort}}`. The select table is the CLI's last offered list
//! (`session/new` models, cached per process), else [`MODELS`]. Precedence for a run is
//! `model_resolve::Models::resolve`: thread `!model` > pin > this pick > `GROK_MODEL`.
//! Doc: `docs/grok-cli.md#models`.

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::RwLock;

use crate::claude::profile::ModelSpec;

/// Table holding the single pick row (`id = 1`); a `MIGRATIONS` step.
pub const SCHEMA: &str =
    "CREATE TABLE grok_profile (id INTEGER PRIMARY KEY CHECK (id = 1), body TEXT NOT NULL);";
/// Effort ladder of every known model (`reasoning_effort` select, grok 1.0.97).
pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];

const fn m(id: &'static str, label: &'static str) -> ModelSpec {
    ModelSpec {
        key: id,
        api_id: id,
        label,
        emoji: "🅧",
        description: "",
        efforts: EFFORTS,
        plan: None,
    }
}

/// Offline fallback: the models grok 1.0.97 offers over ACP (spike 2026-12-05, CLI order).
pub const MODELS: &[ModelSpec] = &[
    m("grok-4.7", "Grok 4.7"),
    m("grok-4.7-build-fast", "Grok 4.7 Fast"),
    m("grok-4.6", "Grok 4.6"),
    m("grok-4.5", "Grok 4.5"),
];

/// Ids the CLI offered that [`MODELS`] lacks (append-only, leaked once per id).
static EXTRA: RwLock<Vec<&'static ModelSpec>> = RwLock::new(Vec::new());

/// The spec of `id`: [`MODELS`], else one the CLI offered.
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

/// The specs of a CLI model list (`(id, name)`, CLI order): a [`MODELS`] id keeps its row; any
/// other id is registered under the CLI's name with no ladder.
// ponytail: an unknown model gets no ladder; read `models.availableModels[]._meta.reasoningEfforts`
// when the ACP client exposes it.
pub fn discovered_specs(offered: &[(String, String)]) -> Vec<ModelSpec> {
    let leak = |s: &str| -> &'static str { Box::leak(s.to_owned().into_boxed_str()) };
    offered
        .iter()
        .map(|(id, name)| {
            if let Some(m) = spec(id) {
                return m;
            }
            let mut extra = EXTRA
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = leak(id);
            let m: &'static ModelSpec = Box::leak(Box::new(ModelSpec {
                key: id,
                api_id: id,
                label: leak(name),
                emoji: "🅧",
                description: "",
                efforts: &[],
                plan: None,
            }));
            extra.push(m);
            *m
        })
        .collect()
}

/// The display name of `model` (the badge, the job summary): the spec label, else the id.
pub fn model_label(model: &str) -> String {
    spec(model).map_or_else(|| model.to_owned(), |s| s.label.to_owned())
}

/// The `grok` [`crate::model_resolve::ModelStore`]: the `grok_profile` row behind a lock, the
/// discovered list, and the effort a model with none stored gets (`GROK_EFFORT`; `None` = the
/// CLI's own).
pub struct DbStore(
    common::store::Db,
    RwLock<Option<Vec<ModelSpec>>>,
    Option<String>,
);

impl DbStore {
    /// `default_effort` = `GROK_EFFORT` (`""` = none: the CLI decides).
    pub fn new(conn: Connection, default_effort: &str) -> Self {
        let effort = Some(default_effort.trim().to_lowercase()).filter(|e| !e.is_empty());
        Self(common::store::Db::new(conn), RwLock::new(None), effort)
    }

    fn load(&self) -> (Option<String>, BTreeMap<String, String>) {
        let body = self
            .0
            .conn()
            .query_row("SELECT body FROM grok_profile WHERE id = 1", [], |r| {
                r.get::<_, String>(0)
            })
            .optional();
        let body = match body {
            Ok(Some(body)) => body,
            Ok(None) => return (None, BTreeMap::new()),
            Err(e) => {
                tracing::warn!(error = %e, outcome = "default", "grok: profile read failed");
                return (None, BTreeMap::new());
            }
        };
        let v: Value = serde_json::from_str(&body).unwrap_or_else(|e| {
            tracing::warn!(error = %e, len = body.len(), outcome = "default", "grok: profile body invalid");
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
        let list = discovered_specs(offered);
        let mut slot = self
            .1
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref() != Some(&list) {
            tracing::info!(
                models = list.len(),
                first = list[0].key,
                "grok: models discovered"
            );
            *slot = Some(list);
        }
    }

    fn table(&self) -> Vec<ModelSpec> {
        self.1
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| MODELS.to_vec())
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
            .or_else(|| self.2.clone())
            .filter(|e| ladder.contains(&e.as_str()))
    }

    fn set(&self, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
        tracing::info!(
            model = model.unwrap_or(""),
            effort = effort.unwrap_or(""),
            "grok: profile set"
        );
        let refuse = |e: String| {
            tracing::warn!(error = %e, "grok: profile set rejected");
            e
        };
        if let Some(m) = model
            && spec(m).is_none()
        {
            return Err(refuse(format!("unknown Grok model: '{m}'")));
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
        self.0
            .conn()
            .execute(
                "INSERT INTO grok_profile (id, body) VALUES (1, ?1) \
                 ON CONFLICT(id) DO UPDATE SET body = excluded.body",
                [&body],
            )
            .map(|_| ())
            .map_err(|e| {
                tracing::warn!(error = %e, "grok: profile write failed");
                e.to_string()
            })
    }
}
