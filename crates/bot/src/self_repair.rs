//! Self-repair: the bot's evidence packet for a failure it detected itself and the 🛠 card that
//! hands it to the embedded `self-repair` skill. Doc:
//! docs/self-repair.md.
//!
//! Triggers: a watchdog trip on silence or a stuck tool (P1), a loop trip (P11), an eval that
//! scored a real 0 (P2). The packet is built with no model involved: decisive line, scrubbed
//! stdout/stderr tails, `git status --short`. Pressing "รัน self-repair" starts one owner turn
//! with the skill body plus the packet; not pressing costs nothing.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};
use twilight_model::channel::message::embed::{EmbedField, EmbedFooter};
use twilight_model::channel::message::{Component, Embed, EmojiReactionType};

use crate::cards::PREFIX;
use crate::out::Message;
use crate::t;
use crate::watch::{self, Condition, Trip};

/// The skill the 🛠 button runs; its catalog headings are checked against [`AUTO_PATTERNS`].
pub const SKILL: &str = include_str!("../../../assets/skills/self-repair/SKILL.md");
/// The layer a repair lands on; every catalog pattern names one or more.
pub const LAYERS: [&str; 5] = ["behavior", "state", "docs", "harness", "build"];
/// `(pattern, title, packet kind)` of the patterns the bot detects itself.
pub const AUTO_PATTERNS: &[(&str, &str, &str)] = &[
    ("P1", "Job went silent mid-run", "idle_kill"),
    ("P2", "Eval scored 0", "eval_zero"),
    ("P11", "Output looped", "repetition"),
];
/// Chars kept of each tail (stdout, stderr, git status), the newest.
pub const TAIL_MAX_CHARS: usize = 1_500;
/// The card's custom id kind: `saengharness:repair:run:<packet id>`.
pub const KIND: &str = "repair";
/// The click reply when the packet is gone (pruned, or never saved).
pub fn gone() -> &'static str {
    t!(th: "ไม่พบ evidence packet แล้ว", en: "Evidence packet not found anymore")
}
/// Packets older than this are dropped on the next save.
pub const RETENTION_S: i64 = 14 * 24 * 3600;

const ERROR_LINE_MAX: usize = 300;
const GIT_STATUS_MAX: usize = 800;
const ARGS_TOKEN: &str = "$ARGS";
/// `discord.Color.orange()`.
const ORANGE: u32 = 0xE67E22;
fn footer() -> &'static str {
    t!(
        th: "กด 'รัน self-repair' เพื่อให้ backend วิเคราะห์ต่อ (ใช้ token) · ไม่กด = ไม่เสียอะไร",
        en: "Press 'Run self-repair' to let the backend analyze further (uses tokens) · do nothing = costs nothing"
    )
}

/// The bot database's `repair_packets` table ([`crate::MIGRATIONS`]).
pub const SCHEMA: &str = "CREATE TABLE repair_packets (
    id TEXT PRIMARY KEY,
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL
);";

/// The evidence packet: small, scrubbed, no model involved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Packet {
    pub id: String,
    pub kind: String,
    pub job_id: Option<String>,
    pub backend: Option<String>,
    pub channel_id: Option<u64>,
    pub error_line: String,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub git_status: String,
    pub extra: Value,
    pub created_at: i64,
}

/// What [`build_packet`] gets; unset fields stay empty.
#[derive(Debug, Clone, Default)]
pub struct Evidence {
    pub job_id: Option<String>,
    pub backend: Option<String>,
    pub channel_id: Option<u64>,
    pub error_line: String,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub git_status: String,
    pub extra: Option<Value>,
}

/// A run the watchdog killed, stashed by the backend runner until the job consumer posts its
/// notice and card.
#[derive(Debug, Clone, PartialEq)]
pub struct Tripped {
    /// Backend display name.
    pub backend: String,
    pub trip: Trip,
    /// [`clean`]ed tails of the killed run.
    pub stdout_tail: String,
    pub stderr_tail: String,
}

/// Trips by job id.
#[derive(Debug, Default)]
pub struct Trips(Mutex<HashMap<String, Tripped>>);

impl Trips {
    pub fn mark(&self, job_id: &str, tripped: Tripped) {
        self.lock().insert(job_id.to_owned(), tripped);
    }

    /// The trip of `job_id`, once.
    pub fn pop(&self, job_id: &str) -> Option<Tripped> {
        self.lock().remove(job_id)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Tripped>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The newest [`TAIL_MAX_CHARS`] of `text` ("…" marks a cut), secrets scrubbed.
pub fn clean(text: &str) -> String {
    let count = text.chars().count();
    let text = if count > TAIL_MAX_CHARS {
        let cut: String = text.chars().skip(count - (TAIL_MAX_CHARS - 1)).collect();
        format!("…{cut}")
    } else {
        text.to_owned()
    };
    common::redact::scrub(&text).0
}

fn head(text: String, max: usize) -> String {
    common::text::clip_chars(&text, max).to_owned()
}

pub fn build_packet(kind: &str, evidence: Evidence) -> Packet {
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes).expect("OS random source");
    Packet {
        id: bytes.iter().map(|b| format!("{b:02x}")).collect(),
        kind: kind.to_owned(),
        job_id: evidence.job_id,
        backend: evidence.backend,
        channel_id: evidence.channel_id,
        error_line: head(clean(&evidence.error_line), ERROR_LINE_MAX),
        stdout_tail: clean(&evidence.stdout_tail),
        stderr_tail: clean(&evidence.stderr_tail),
        git_status: head(clean(&evidence.git_status), GIT_STATUS_MAX),
        extra: evidence
            .extra
            .filter(|extra| !extra.is_null())
            .unwrap_or_else(|| json!({})),
        created_at: chrono::Utc::now().timestamp(),
    }
}

/// Stores `packet` and drops packets older than [`RETENTION_S`].
pub fn save(conn: &Connection, packet: &Packet) -> rusqlite::Result<()> {
    let body = serde_json::to_string(packet).expect("packet serializes");
    conn.execute(
        "INSERT OR REPLACE INTO repair_packets (id, body, created_at) VALUES (?1, ?2, ?3)",
        params![packet.id, body, packet.created_at],
    )?;
    conn.execute(
        "DELETE FROM repair_packets WHERE created_at < ?1",
        params![packet.created_at - RETENTION_S],
    )?;
    Ok(())
}

/// The packet `id`; None for a malformed id (ids come from a custom id), a missing row or an
/// unreadable one (logged).
pub fn load(conn: &Connection, id: &str) -> Option<Packet> {
    if id.len() != 12
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        tracing::warn!(
            id,
            reason = "malformed id",
            "self_repair: packet not loaded"
        );
        return None;
    }
    let body: Option<String> = conn
        .query_row(
            "SELECT body FROM repair_packets WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or_else(|error| {
            tracing::warn!(id, %error, "self_repair: packet not loaded");
            None
        });
    serde_json::from_str(&body?)
        .map_err(|error| tracing::warn!(id, %error, "self_repair: packet not loaded"))
        .ok()
}

/// `(pattern, layer)` by fixed rules; `("new", "?")` when nothing fits.
pub fn classify(packet: &Packet) -> (&'static str, &'static str) {
    match packet.kind.as_str() {
        "idle_kill" => ("P1", "harness"),
        "repetition" => ("P11", "behavior"),
        // Artifacts missing = the target run or capture failed; present but judged 0 = the work.
        "eval_zero" if packet.extra["artifacts_missing"].as_bool() == Some(true) => {
            ("P2", "harness")
        }
        "eval_zero" => ("P2", "behavior"),
        _ => ("new", "?"),
    }
}

/// `(kind, error line, extra)` of a trip's card: silent or stuck on a tool is P1, a loop P11;
/// the total cap gets none (a run that kept making progress is no failure the catalog knows).
pub fn trip_card(backend: &str, trip: &Trip) -> Option<(&'static str, String, Option<Value>)> {
    if matches!(trip.condition, Condition::Silent | Condition::Tool) {
        return Some(("idle_kill", watch::trip_reason(backend, trip), None));
    }
    let found = trip.finding.as_ref()?;
    let extra = json!({"loop": found.kind.as_str(), "count": found.count, "sample": found.sample});
    Some(("repetition", watch::trip_reason(backend, trip), Some(extra)))
}

/// The packet of a stashed trip in `channel`; None when the trip gets no card.
pub fn trip_packet(
    tripped: &Tripped,
    job_id: &str,
    channel: u64,
    git_status: &str,
) -> Option<Packet> {
    let (kind, error_line, extra) = trip_card(&tripped.backend, &tripped.trip)?;
    Some(build_packet(
        kind,
        Evidence {
            job_id: Some(job_id.to_owned()),
            backend: Some(tripped.backend.clone()),
            channel_id: Some(channel),
            error_line,
            stdout_tail: tripped.stdout_tail.clone(),
            stderr_tail: tripped.stderr_tail.clone(),
            git_status: git_status.to_owned(),
            extra,
        },
    ))
}

/// Text of a JSON value: strings bare, null as `None`.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_owned(),
        other => other.to_string(),
    }
}

/// One packet for every eval result that scored a REAL 0 (`null` = unscored).
// M7 `!eval` wires this after the suite summary.
pub fn eval_zero_packet(channel: u64, results: &[Value]) -> Option<Packet> {
    let zeros: Vec<&Value> = results
        .iter()
        .filter(|r| r["score"].as_f64() == Some(0.0))
        .collect();
    if zeros.is_empty() {
        return None;
    }
    // A run record keeps them under `stats`; the top-level keys stay as a fallback.
    let missing = zeros.iter().all(|r| {
        let stats = if r["stats"].is_object() {
            &r["stats"]
        } else {
            *r
        };
        stats["artifact_count"].as_f64() == Some(0.0)
            || stats["artifacts"].as_array().is_some_and(Vec::is_empty)
    });
    let lines: Vec<String> = zeros
        .iter()
        .map(|r| {
            let issues: Vec<String> = r["issues"]
                .as_array()
                .map(|all| all.iter().map(py_str).collect())
                .unwrap_or_default(); // silent-ok: Option, a row without an issues array has none
            let verdict = r["verdict"].as_str().unwrap_or_default(); // silent-ok: Option, a row without a verdict renders empty
            format!("{}: {verdict} {}", py_str(&r["prompt"]), issues.join("; "))
                .trim()
                .to_owned()
        })
        .collect();
    let prompts: Vec<String> = zeros.iter().map(|r| py_str(&r["prompt"])).collect();
    let run_dirs: Vec<Value> = zeros.iter().map(|r| r["run_dir"].clone()).collect();
    Some(build_packet(
        "eval_zero",
        Evidence {
            channel_id: Some(channel),
            error_line: format!("scored 0: {}", prompts.join(", ")),
            stdout_tail: lines.join("\n"),
            extra: Some(json!({"artifacts_missing": missing, "run_dirs": run_dirs})),
            ..Evidence::default()
        },
    ))
}

/// The packet as the skill reads it (English).
pub fn packet_markdown(packet: &Packet) -> String {
    let (pattern, layer) = classify(packet);
    let or_dash = |value: &Option<String>| value.clone().unwrap_or_else(|| "-".to_owned());
    let mut lines = vec![
        "## Evidence packet (built by the bot, no model involved)".to_owned(),
        format!(
            "- kind: {} · pre-classified: {pattern} (layer {layer})",
            packet.kind
        ),
        format!(
            "- job: {} · backend: {}",
            or_dash(&packet.job_id),
            or_dash(&packet.backend)
        ),
        format!(
            "- decisive line: {}",
            if packet.error_line.is_empty() {
                "-"
            } else {
                &packet.error_line
            }
        ),
    ];
    for (text, title) in [
        (&packet.stdout_tail, "stdout tail"),
        (&packet.stderr_tail, "stderr tail"),
        (&packet.git_status, "git status --short"),
    ] {
        if !text.is_empty() {
            lines.extend([
                String::new(),
                format!("### {title}"),
                "```".to_owned(),
                text.clone(),
                "```".to_owned(),
            ]);
        }
    }
    if packet
        .extra
        .as_object()
        .is_some_and(|extra| !extra.is_empty())
    {
        lines.extend([String::new(), format!("extra: {}", packet.extra)]);
    }
    lines.join("\n")
}

/// A self-repair turn: its prompt is [`repair_prompt`] (the skill body first). Memory and
/// marker steps that must not run on it skip these.
pub fn is_repair_turn(prompt: &str) -> bool {
    let head: String = skill_body().chars().take(200).collect();
    !head.is_empty() && prompt.trim_start().starts_with(&head)
}

/// The skill body without its `---` frontmatter.
fn skill_body() -> &'static str {
    let text = SKILL.trim_start_matches('\u{feff}').trim_start();
    let Some(rest) = text.strip_prefix("---") else {
        return text.trim();
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line.trim() == "---" {
            return rest[offset..].trim();
        }
    }
    text.trim()
}

/// The one-shot turn the 🛠 button starts: the skill body with the packet as its input.
pub fn repair_prompt(packet: &Packet) -> String {
    let body = skill_body();
    let args = packet_markdown(packet);
    if body.contains(ARGS_TOKEN) {
        body.replace(ARGS_TOKEN, &args).trim().to_owned()
    } else {
        format!("{body}\n\n{args}").trim().to_owned()
    }
}

pub fn custom_id(packet_id: &str) -> String {
    format!("{PREFIX}{KIND}:run:{packet_id}")
}

/// The packet id of a 🛠 button's custom id.
pub fn packet_id(custom_id: &str) -> Option<&str> {
    custom_id
        .strip_prefix(PREFIX)?
        .strip_prefix(KIND)?
        .strip_prefix(":run:")
}

pub fn repair_embed(packet: &Packet) -> Embed {
    let (pattern, layer) = classify(packet);
    let title = AUTO_PATTERNS.iter().find(|p| p.0 == pattern).map_or(
        t!(th: "ไม่ตรง pattern ที่รู้จัก", en: "No known pattern matches"),
        |p| p.1,
    );
    let field = |name: &str, value: &str| EmbedField {
        inline: true,
        name: name.to_owned(),
        value: format!("`{value}`"),
    };
    let mut fields = vec![field("layer", layer)];
    if let Some(job) = packet.job_id.as_deref().filter(|job| !job.is_empty()) {
        fields.push(field("job", job));
    }
    Embed {
        author: None,
        color: Some(ORANGE),
        description: Some(if packet.error_line.is_empty() {
            t!(th: "(ไม่มีบรรทัด error)", en: "(no error line)").to_owned()
        } else {
            packet.error_line.clone()
        }),
        fields,
        footer: Some(EmbedFooter {
            icon_url: None,
            proxy_icon_url: None,
            text: footer().to_owned(),
        }),
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(t!(
            th: format!("🛠 วินิจฉัย: {pattern} — {title}"),
            en: format!("🛠 Diagnosis: {pattern} — {title}")
        )),
        url: None,
        video: None,
    }
}

/// The 🛠 card: the embed plus one "รัน self-repair" button. Never ephemeral.
pub fn repair_message(packet: &Packet) -> Message {
    let run = Component::Button(Button {
        id: None,
        custom_id: Some(custom_id(&packet.id)),
        disabled: false,
        emoji: Some(EmojiReactionType::Unicode {
            name: "🛠".to_owned(),
        }),
        label: Some(t!(th: "รัน self-repair", en: "Run self-repair").to_owned()),
        style: ButtonStyle::Primary,
        url: None,
        sku_id: None,
    });
    Message {
        embeds: vec![repair_embed(packet)],
        components: vec![Component::ActionRow(ActionRow {
            id: None,
            components: vec![run],
        })],
        ..Message::default()
    }
}
