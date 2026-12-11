//! CDP driver for the Gemini Enterprise web chat on one already-open, already-logged-in tab of
//! the bot's own Chrome (design: docs/designs/ge-browser-transport.md D2). Never launches, closes
//! or navigates Chrome. Selectors and JS live in [`super::selectors`]. Logs carry lengths only,
//! never prompt or answer text.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tracing::{error, info};

use super::cdp::Cdp;
use super::selectors;

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(500);
/// The answer text must stay unchanged this long before it counts as done.
pub const STABLE_FOR: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PageError {
    #[error("not logged in: log in by hand in the bot's Chrome (`!ge login`)")]
    NotLoggedIn,
    #[error("no Gemini Enterprise tab open in the bot's Chrome")]
    NoTab,
    #[error("model {wanted:?} not in the model menu (seen: {seen:?})")]
    ModelMissing { wanted: String, seen: Vec<String> },
    #[error("no finished answer within {0} s")]
    Timeout(u64),
    #[error("cdp: {0}")]
    Cdp(String),
    #[error("page script: {0}")]
    Script(String),
}

/// A page target chosen from `/json/list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub url: String,
    pub ws_url: String,
}

/// What the page script `selectors::STATE` returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiState {
    pub count: usize,
    pub busy: bool,
    pub mic: bool,
    pub text: String,
}

/// One piece of the answer as the page script returns it.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Part {
    /// `text` or `code`.
    pub kind: String,
    #[serde(default)]
    pub lang: String,
    #[serde(default)]
    pub text: String,
}

/// Joins answer parts into markdown: a `code` part becomes a fenced block with its language as
/// info string (the page's `innerText` drops fences, so ```tool_call would never parse).
pub fn join_parts(parts: &[Part]) -> String {
    let mut raw = String::new();
    for p in parts {
        if p.kind == "code" {
            raw.push_str(&format!(
                "\n```{}\n{}\n```\n",
                p.lang,
                p.text.trim_end_matches('\n')
            ));
        } else {
            raw.push_str(&p.text);
        }
    }
    // Template indentation pollutes text parts: trim every line, at most one blank line.
    // ponytail: code lines lose indentation too (JSON stays valid), upgrade: skip fenced lines.
    let mut out = String::new();
    let mut blanks = 0;
    for line in raw.lines().map(str::trim) {
        blanks = if line.is_empty() { blanks + 1 } else { 0 };
        if blanks <= 1 {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[derive(Deserialize)]
struct RawState {
    count: usize,
    busy: bool,
    mic: bool,
    parts: Vec<Part>,
}

/// First line of `DevToolsActivePort` = the debugging port.
pub fn parse_active_port(text: &str) -> Option<u16> {
    text.lines()
        .next()?
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
}

pub fn host_of(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
}

/// Picks the signed-in app tab from a `/json/list` reply. Only login-host tabs: `NotLoggedIn`;
/// no matching tab at all: `NoTab`.
pub fn pick_target(list: &Value) -> Result<Target, PageError> {
    let mut login_seen = false;
    for t in list.as_array().into_iter().flatten() {
        if t.get("type").and_then(Value::as_str) != Some("page") {
            continue;
        }
        // silent-ok: Option lookup, a missing field is an empty string
        let str_of = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or_default();
        let url = str_of("url");
        let Some(host) = host_of(url) else { continue };
        if host == selectors::APP_HOST {
            let ws_url = str_of("webSocketDebuggerUrl");
            if ws_url.is_empty() {
                continue; // another debugger holds the tab
            }
            return Ok(Target {
                id: str_of("id").to_string(),
                url: url.to_string(),
                ws_url: ws_url.to_string(),
            });
        }
        if selectors::LOGIN_HOSTS.contains(&host.as_str()) {
            login_seen = true;
        }
    }
    Err(if login_seen {
        PageError::NotLoggedIn
    } else {
        PageError::NoTab
    })
}

/// Answer text without the hidden `opens in a new tab` notes; trimmed.
pub fn clean_answer(raw: &str) -> String {
    raw.replace(selectors::NEW_TAB_NOTE, "").trim().to_string()
}

/// Whether the answer is finished: a new answer node exists, nothing busy, mic is back, and the
/// text stayed unchanged for [`STABLE_FOR`].
pub fn is_done(before: usize, s: &UiState, stable_for: Duration) -> bool {
    s.count > before && !s.busy && s.mic && !s.text.is_empty() && stable_for >= STABLE_FOR
}

pub struct Page {
    cdp: Cdp,
}

impl Page {
    /// Finds the signed-in tab through `<profile_dir>/DevToolsActivePort` and connects to it.
    pub async fn attach(profile_dir: &Path) -> Result<Page, PageError> {
        let file = profile_dir.join("DevToolsActivePort");
        let text = std::fs::read_to_string(&file).map_err(|e| {
            error!(op = "ge_web.page.attach", step = "port_file", path = %file.display(), cause = %e);
            PageError::Cdp(format!("cannot read {}: {e}", file.display()))
        })?;
        let port = parse_active_port(&text).ok_or_else(|| {
            error!(op = "ge_web.page.attach", step = "port_parse", path = %file.display());
            PageError::Cdp(format!("bad DevToolsActivePort in {}", file.display()))
        })?;
        let list = fetch_list(port).await.inspect_err(|e| {
            error!(op = "ge_web.page.attach", step = "json_list", port, cause = %e);
        })?;
        let target = pick_target(&list).inspect_err(|e| {
            error!(op = "ge_web.page.attach", step = "pick_target", port, cause = %e);
        })?;
        let cdp = Cdp::connect(&target.ws_url, CALL_TIMEOUT)
            .await
            .map_err(|e| {
                error!(op = "ge_web.page.attach", step = "connect", port, target = %target.id, cause = %e);
                PageError::Cdp(e)
            })?;
        info!(op = "ge_web.page.attach", port, target = %target.id);
        Ok(Page { cdp })
    }

    /// `Runtime.evaluate` of a selectors script, value by JSON.
    async fn eval(&mut self, body: &str, arg: &str) -> Result<Value, PageError> {
        let expression = selectors::script(body, arg);
        let r = self
            .cdp
            .call(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true}),
                CALL_TIMEOUT,
            )
            .await
            .map_err(PageError::Cdp)?;
        if let Some(ex) = r.get("exceptionDetails") {
            return Err(PageError::Script(ex.to_string()));
        }
        Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    async fn state(&mut self) -> Result<UiState, PageError> {
        let v = self.eval(selectors::STATE, "").await?;
        let r: RawState =
            serde_json::from_value(v).map_err(|e| PageError::Script(format!("bad state: {e}")))?;
        Ok(UiState {
            count: r.count,
            busy: r.busy,
            mic: r.mic,
            text: join_parts(&r.parts),
        })
    }

    async fn click(&mut self, body: &str, arg: &str, what: &str) -> Result<(), PageError> {
        match self.eval(body, arg).await? {
            Value::Bool(true) => Ok(()),
            _ => Err(PageError::Script(format!("{what} not found"))),
        }
    }

    /// Makes `label` the chosen model: no-op when the chip already shows it.
    pub async fn ensure_model(&mut self, label: &str) -> Result<(), PageError> {
        self.ensure_model_inner(label).await.inspect_err(|e| {
            error!(op = "ge_web.page.model", step = "ensure", to = label, cause = %e);
        })
    }

    async fn ensure_model_inner(&mut self, label: &str) -> Result<(), PageError> {
        let from = self.read_model().await?;
        if from == label {
            return Ok(());
        }
        self.click(selectors::CLICK_ANCHOR, "", "model anchor")
            .await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let items: Vec<String> =
            serde_json::from_value(self.eval(selectors::LIST_ITEMS, "").await?)
                .map_err(|e| PageError::Script(format!("bad item list: {e}")))?;
        if !items.iter().any(|t| t.starts_with(label)) {
            self.press_escape().await?;
            return Err(PageError::ModelMissing {
                wanted: label.to_string(),
                seen: items,
            });
        }
        self.click(selectors::CLICK_ITEM, label, "model item")
            .await?;
        tokio::time::sleep(Duration::from_millis(800)).await;
        let to = self.read_model().await?;
        if to != label {
            return Err(PageError::Script(format!(
                "model chip shows {to:?} after picking {label:?}"
            )));
        }
        info!(op = "ge_web.page.model", from = %from, to = %to);
        Ok(())
    }

    async fn read_model(&mut self) -> Result<String, PageError> {
        match self.eval(selectors::READ_MODEL, "").await? {
            Value::String(s) => Ok(s),
            _ => Err(PageError::Script("model label not found".into())),
        }
    }

    async fn press_escape(&mut self) -> Result<(), PageError> {
        for kind in ["keyDown", "keyUp"] {
            self.cdp
                .call(
                    "Input.dispatchKeyEvent",
                    json!({"type": kind, "key": "Escape", "code": "Escape", "windowsVirtualKeyCode": 27}),
                    CALL_TIMEOUT,
                )
                .await
                .map_err(PageError::Cdp)?;
        }
        Ok(())
    }

    /// Opens a fresh chat through the `New chat` nav link.
    pub async fn new_chat(&mut self) -> Result<(), PageError> {
        self.click(
            selectors::CLICK_NEW_CHAT,
            selectors::NEW_CHAT_TEXT,
            "New chat link",
        )
        .await
        .inspect_err(|e| error!(op = "ge_web.page.new_chat", step = "click", cause = %e))?;
        tokio::time::sleep(Duration::from_secs(1)).await;
        info!(op = "ge_web.page.new_chat");
        Ok(())
    }

    /// Sends `text`, waits for the finished answer (at most `timeout`) and returns its text.
    pub async fn send(&mut self, text: &str, timeout: Duration) -> Result<String, PageError> {
        let started = Instant::now();
        let answer = self.send_inner(text, timeout).await.inspect_err(|e| {
            error!(op = "ge_web.page.send", step = "send", chars = text.chars().count(),
                ms = started.elapsed().as_millis() as u64, cause = %e);
        })?;
        info!(
            op = "ge_web.page.send",
            chars = text.chars().count(),
            ms = started.elapsed().as_millis() as u64,
            answer_chars = answer.chars().count()
        );
        Ok(answer)
    }

    async fn send_inner(&mut self, text: &str, timeout: Duration) -> Result<String, PageError> {
        let before = self.state().await?.count;
        self.click(selectors::FOCUS_COMPOSER, "", "composer")
            .await?;
        self.cdp
            .call("Input.insertText", json!({"text": text}), CALL_TIMEOUT)
            .await
            .map_err(PageError::Cdp)?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.click(selectors::CLICK_SEND, "", "send button").await?;
        let deadline = Instant::now() + timeout;
        let mut last = String::new();
        let mut since = Instant::now();
        loop {
            tokio::time::sleep(POLL).await;
            let s = self.state().await?;
            if s.text != last {
                last.clone_from(&s.text);
                since = Instant::now();
            }
            if is_done(before, &s, since.elapsed()) {
                return Ok(clean_answer(&s.text));
            }
            if Instant::now() >= deadline {
                return Err(PageError::Timeout(timeout.as_secs()));
            }
        }
    }
}

pub async fn fetch_list(port: u16) -> Result<Value, PageError> {
    let url = format!("http://127.0.0.1:{port}/json/list");
    let resp = reqwest::get(&url)
        .await
        .map_err(|e| PageError::Cdp(format!("GET {url}: {e}")))?;
    resp.json::<Value>()
        .await
        .map_err(|e| PageError::Cdp(format!("GET {url}: bad JSON: {e}")))
}
