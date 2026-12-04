// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! The observer mode: observation types plus the prompt strings, embedded from
//! `assets/memory/observer_mode.json`.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

const BUILTIN_JSON: &str = include_str!("../../../../assets/memory/observer_mode.json");

/// Prompt keys every mode must carry non-empty (`format_examples` and `xml_file_placeholder`
/// may be empty).
const REQUIRED: [&str; 32] = [
    "system_identity",
    "spatial_awareness",
    "observer_role",
    "recording_focus",
    "skip_guidance",
    "type_guidance",
    "concept_guidance",
    "field_guidance",
    "output_format_header",
    "format_examples",
    "footer",
    "xml_title_placeholder",
    "xml_subtitle_placeholder",
    "xml_fact_placeholder",
    "xml_narrative_placeholder",
    "xml_concept_placeholder",
    "xml_file_placeholder",
    "xml_summary_request_placeholder",
    "xml_summary_investigated_placeholder",
    "xml_summary_learned_placeholder",
    "xml_summary_completed_placeholder",
    "xml_summary_next_steps_placeholder",
    "xml_summary_notes_placeholder",
    "header_memory_start",
    "header_memory_continued",
    "header_summary_checkpoint",
    "continuation_greeting",
    "continuation_instruction",
    "summary_instruction",
    "summary_context_label",
    "summary_format_instruction",
    "summary_footer",
];

#[derive(Deserialize)]
struct RawType {
    id: String,
}

#[derive(Deserialize)]
struct RawMode {
    observation_types: Vec<RawType>,
    prompts: HashMap<String, String>,
}

/// One observer mode: the type ids (first = fallback type) and the prompt strings.
#[derive(Debug)]
pub struct Mode {
    types: Vec<String>,
    prompts: HashMap<String, String>,
}

impl Mode {
    /// The embedded mode. Panics at first use if the asset is broken (covered by tests).
    pub fn builtin() -> &'static Mode {
        static MODE: OnceLock<Mode> = OnceLock::new();
        MODE.get_or_init(|| Mode::from_json(BUILTIN_JSON).expect("embedded observer mode"))
    }

    /// Parse a mode JSON; `Err` names the first missing or empty prompt.
    pub fn from_json(json: &str) -> Result<Mode, String> {
        let raw: RawMode = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if raw.observation_types.is_empty() {
            return Err("mode has no observation types".to_string());
        }
        for key in REQUIRED {
            let allow_empty = key == "format_examples" || key == "xml_file_placeholder";
            match raw.prompts.get(key) {
                Some(p) if allow_empty || !p.trim().is_empty() => {}
                _ => return Err(format!("mode is missing prompt {key:?}")),
            }
        }
        Ok(Mode {
            types: raw.observation_types.into_iter().map(|t| t.id).collect(),
            prompts: raw.prompts,
        })
    }

    /// Observation type ids in declared order.
    pub fn types(&self) -> &[String] {
        &self.types
    }

    /// The prompt string for `key`; `""` for an unknown key.
    pub fn prompt(&self, key: &str) -> &str {
        self.prompts.get(key).map_or("", String::as_str)
    }
}
