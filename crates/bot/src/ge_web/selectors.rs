//! One table of Gemini Enterprise web-UI selectors plus the shadow-piercing JS snippets built on
//! them: a UI change is a fix in this file only. Values come from the 2026-12-10 recon
//! (docs/spikes.md, "UI recon"). Everything lives in OPEN shadow roots under `ucs-standalone-app`.

pub const COMPOSER: &str = "div[role=textbox][contenteditable=true].ProseMirror";
pub const SEND: &str = "md-filled-tonal-icon-button.send-button.submit";
pub const SEND_ALT: &str = "[data-aria-label=Submit]";
pub const MIC: &str = "md-icon-button.send-button.microphone";
pub const BUSY: &str = "[aria-busy=true], .send-button[data-aria-busy=true]";
pub const ANSWER: &str = "ucs-fast-markdown";
/// Ancestor (across shadow roots) that marks an answer node; the prompt echo sits under
/// `ucs-conversation` / `ucs-results` instead (2026-12-11 probe).
pub const ANSWER_HOST: &str = "UCS-RESPONSE-MARKDOWN";
pub const ANSWER_BODY: &str = ".markdown-document";
pub const MODEL_ANCHOR: &str = "#model-selector-menu-anchor";
pub const MODEL_LABEL: &str = ".model-selector-label";
pub const MODEL_ITEM: &str = "md-menu-item";
pub const NEW_CHAT_TEXT: &str = "New chat";
/// Hidden accessibility text appended to links inside an answer.
pub const NEW_TAB_NOTE: &str = "opens in a new tab";
/// Host of the signed-in app.
pub const APP_HOST: &str = "vertexaisearch.cloud.google";
/// Hosts a logged-out tab sits on.
pub const LOGIN_HOSTS: &[&str] = &["auth.cloud.google", "de.aipass.net"];
/// Host of Google Cloud's `Provider Sign in` page (workforce provider name form; light DOM).
pub const PROVIDER_HOST: &str = "auth.cloud.google";
pub const PROVIDER_INPUT: &str = "input[name=providerName]";
pub const PROVIDER_NEXT: &str = "form button[type=submit]";
/// Title of the page a wrong provider name lands on (`auth.cloud.google/signin/<name>`).
pub const PROVIDER_ERROR_TITLE: &str = "Error 400";

/// Light-DOM script on the provider page: `body` sees `input` / `next` (the elements or null).
fn provider_script(body: &str) -> String {
    let q = |s: &str| serde_json::Value::from(s).to_string();
    format!(
        "(()=>{{const input=document.querySelector({});const next=document.querySelector({});{body}}})()",
        q(PROVIDER_INPUT),
        q(PROVIDER_NEXT)
    )
}

/// Focuses and clears the provider name input; true when found.
pub fn provider_focus() -> String {
    provider_script("if(!input)return false;input.focus();input.value='';return true;")
}

/// Clicks the provider form's `Next`; true when found.
pub fn provider_next() -> String {
    provider_script("if(!next)return false;next.click();return true;")
}

/// `{href, title, form, ready}` of the page (`form` = the provider name input is there, `ready`
/// = `document.readyState`).
pub fn provider_state() -> String {
    provider_script(
        "return {href:location.href,title:document.title,form:!!input,ready:document.readyState};",
    )
}

/// Walks `document` and every open shadow root in DOM order; `deep(sel)` = matching elements.
const DEEP_JS: &str = "const deep=(sel)=>{const out=[];const walk=(n)=>{for(const e of n.children||[]){if(e.matches(sel))out.push(e);if(e.shadowRoot)walk(e.shadowRoot);walk(e);}};walk(document);return out;};\
const isAnswer=(e)=>{let x=e;while(x){if(x.tagName===$ANSWER_HOST)return true;x=x.parentElement||x.getRootNode().host||null;}return false;};\
const answers=()=>deep($ANSWER).filter(isAnswer);\
const BLOCK=new Set(['P','DIV','LI','UL','OL','H1','H2','H3','H4','H5','H6','TR','BR','BLOCKQUOTE','TABLE']);\
const partsOf=(n)=>{const b=n.shadowRoot&&n.shadowRoot.querySelector($ANSWER_BODY);const parts=[];let buf='';const flush=()=>{if(buf){parts.push({kind:'text',lang:'',text:buf});buf='';}};const walk=(r)=>{for(const c of r.childNodes){if(c.nodeType===3){buf+=c.textContent.replace(/\\s+/g,' ');}else if(c.nodeType===1){const t=c.tagName;if(t==='STYLE'||t==='SCRIPT')continue;if(t==='UCS-CODE-BLOCK'){flush();parts.push({kind:'code',lang:c.getAttribute('language')||'',text:c.getAttribute('code')||''});}else if(t==='PRE'){flush();const code=c.querySelector('code')||c;const m=(code.className||'').match(/language-(\\S+)/);parts.push({kind:'code',lang:m?m[1]:'',text:code.textContent||''});}else{walk(c.childNodes.length||!c.shadowRoot?c:c.shadowRoot);if(BLOCK.has(t))buf+='\\n';}}}};walk(b||n);flush();return parts;};\
const click=(e)=>{if(!e)return false;e.click();return true;};";

/// Placeholder to value; longer names first so `$SEND_ALT` is not eaten by `$SEND`.
fn tokens() -> [(&'static str, &'static str); 11] {
    [
        ("$ANSWER_BODY", ANSWER_BODY),
        ("$ANSWER_HOST", ANSWER_HOST),
        ("$ANSWER", ANSWER),
        ("$COMPOSER", COMPOSER),
        ("$SEND_ALT", SEND_ALT),
        ("$SEND", SEND),
        ("$MIC", MIC),
        ("$BUSY", BUSY),
        ("$ANCHOR", MODEL_ANCHOR),
        ("$LABEL", MODEL_LABEL),
        ("$ITEM", MODEL_ITEM),
    ]
}

/// Wraps `body` (uses `deep`, `textOf`, `click`, `$TOKEN`s and `$ARG`) in an IIFE; every token
/// becomes a JSON string literal, `$ARG` the JSON literal of `arg`.
pub fn script(body: &str, arg: &str) -> String {
    let mut s = format!("(()=>{{{DEEP_JS}\n{body}\n}})()");
    for (k, v) in tokens() {
        s = s.replace(k, &serde_json::Value::from(v).to_string());
    }
    s.replace("$ARG", &serde_json::Value::from(arg).to_string())
}

/// `{count, busy, mic, parts}`: answer node count (prompt echoes excluded), busy marker, mic back,
/// last answer as `[{kind:'text'|'code', lang, text}]` (Rust joins it, code parts become fences).
pub const STATE: &str = "const n=answers();const last=n[n.length-1];return {count:n.length,busy:deep($BUSY).length>0,mic:deep($MIC).length>0,parts:last?partsOf(last):[]};";
/// Focuses the composer; true when found.
pub const FOCUS_COMPOSER: &str =
    "const e=deep($COMPOSER)[0];if(!e)return false;e.focus();return true;";
/// `{composer, ready}` of an app-host tab: the composer is in the (shadow) DOM, `ready` =
/// `document.readyState`. The readiness check's signed-in evidence.
pub const APP_STATE: &str = "return {composer:deep($COMPOSER).length>0,ready:document.readyState};";
/// Clicks the send host (fallback selector); true when found.
pub const CLICK_SEND: &str = "return click(deep($SEND)[0]||deep($SEND_ALT)[0]);";
/// Current model chip text, or null.
pub const READ_MODEL: &str = "const e=deep($LABEL)[0];return e?e.innerText.trim():null;";
pub const CLICK_ANCHOR: &str = "return click(deep($ANCHOR)[0]);";
/// Texts of the open model menu items.
pub const LIST_ITEMS: &str = "return deep($ITEM).map(e=>(e.innerText||'').trim()).filter(t=>t);";
/// Clicks the first menu item whose text starts with `$ARG`.
pub const CLICK_ITEM: &str =
    "return click(deep($ITEM).find(e=>(e.innerText||'').trim().startsWith($ARG)));";
/// Clicks the nav link whose accessible text is `$ARG` (`New chat`).
pub const CLICK_NEW_CHAT: &str = "const t=(e)=>((e.getAttribute('aria-label')||e.innerText||'').trim());return click(deep('a,button,[role=link],[role=button]').find(e=>t(e)===$ARG));";
