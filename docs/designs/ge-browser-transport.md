# ge-browser-transport: Anvil over the Gemini Enterprise web UI (aipass seat)

Status: approved 2026-12-10; steps 0-4 done (`ge_web` codec, page, route, provider). D5 `!ge login|status` done 2026-12-11; step 5 live check done 2026-12-11 (GW5). Spike record: [spikes](../spikes.md#gemini-enterprise-streamassist-as-an-anvil-transport-2026-12-10-closed-api-dead-for-the-aipass-seat-browser-path-built-as-ge-web). Feature doc: [ge-web](../ge-web.md).
Owner approval for browser driving: gate 2026-12-10 (see AGENTS.md, Gemini Enterprise exception).

## Why browser
- Owner's seat = Gemini Enterprise via aipass SSO (GCP workforce pool `aip-prd-citizens`, provider `aipass`, project `aip-prd-ge`).
- API path dead: `discoveryengine` answers 403 `USER_PROJECT_DENIED` (no `serviceusage.services.use`). Owner rules out asking the tenant admin and pay-per-use Vertex. Goal = use this seat only.
- The web UI is the only surface this seat can use.

## Placement: Anvil provider, not a new backend
- Not a 6th backend (`BACKENDS` stays anvil/claude/agy/grok/codex). Those wrap a vendor CLI that runs its own agent loop and tools; GE web has no agent loop and no local tools, only text in/out.
- It is a new Anvil provider `ge_web`, display `Gemini Enterprise (aipass)`, same pattern as `grok` `Grok (Subscription)` and `chatgpt` `ChatGPT (Subscription)`: a bot-hosted OpenAI-compatible route that Anvil calls; Anvil runs the tool loop and the local tools.
- Owner flow: dashboard backend `Anvil`, then provider `Gemini Enterprise (aipass)`, then model `Gemini 4 Neon`. No new backend select entry.
- Added to `crates/bot/src/backend_taxonomy.rs` `ANVIL_PROVIDERS` (model `gemini-4-neon` -> `Gemini 4 Neon`) and `[provider_ge_web]` + profile in `config.example.toml`.

## Goals
- G1: Anvil (the built-in harness) runs a normal tool loop (read/write files, terminal, ...) on the local machine with the model answering from the GE web UI, model `Gemini 4 Neon` picked in the UI's model menu (default there is `Auto`).
- G2: Reached as an ordinary Anvil profile: `base_url = "http://127.0.0.1:8766/ge/v1"`; no harness change outside the new route.
- G3: One GE chat per Anvil session; a new Anvil session opens a new GE chat.
- G4: Every failure (logged out, model menu missing, answer timeout, parse failure) is a typed error with an `op=ge_web.*` log line and a clear owner-facing message (`!ge login` hint when logged out).

## Non-Goals
- No calls to GE's internal endpoints, no request interception, no cookie or token extraction: DOM only through CDP (Input/Runtime on the visible page).
- No parallel chats, no multi-seat pooling, no quota evasion. One request at a time per seat (global mutex); pace at human speed.
- No streaming of partial tokens in v1 (answer returned whole once the UI marks it done). No images/files upload in v1.
- No login automation: the owner logs in by hand in the bot's own Chrome window.

## Design

### D1 Route `bot::ge_web` (new module, pattern of `grok_api`)
- `POST /ge/v1/chat/completions` (stream and non-stream; stream = one content chunk + finish + `[DONE]` through `api_proxy::openai::chunk`), `GET /ge/v1/models` (one entry: `gemini-4-neon`).
- Guard: `api_proxy::guarded(router, ProxyGuard{lan: false, op: "ge_web"})`, loopback only.
- Config: `[saengharness] ge_web = false` (off by default), `[ge_web] url` (the owner's `.../home/cid/<id>` URL), `model_label = "Gemini 4 Neon"`, `answer_timeout_s = 600`, `min_gap_ms = 1500`. Keys via `keys::`, defaults in `config.example.toml`.

### D2 Browser driver `ge_web::page`
- Uses the bot's own Chrome (`[browser] own_chrome`, profile `<data>/browser-profile`) through the existing CDP client in the harness browser crate; one dedicated tab pinned to `[ge_web] url`.
- Steps per request: ensure tab, then if logged out (redirect to `aipass` / `auth.cloud.google`) fail `NotLoggedIn`; new chat when the session key changed; ensure model = `model_label` (open model menu, click item by visible text, verify chip text); insert the prompt text (CDP `Input.insertText` into the composer, not per-key typing); click send; wait until the stop button disappears and the last answer node is stable for 1 s; read the last answer's text (`innerText` of the answer container, code blocks kept as fenced text).
- Login constraint (recon 2026-12-10, [spikes](../spikes.md)): the session lives only in the running CDP Chrome (owner logs in there with the aipass LINE/Microsoft button; Google sign-in is refused under CDP; a relaunch loses it). The driver never restarts or kills that Chrome; logged out = `NotLoggedIn` + `!ge login` hint.
- All UI is in open shadow roots: queries go through a deep (shadow-piercing) JS helper evaluated with `Runtime.evaluate`; selectors from the recon in [spikes](../spikes.md).
- Selectors live in one table `ge_web::selectors` (accessible role/name first, CSS fallback) so a UI change is a one-file fix. Exact values come from step 0 recon; none are guessed in code.

### D3 Prompt codec `ge_web::codec`
- GE has no client tool declarations, so tools ride in text.
- First turn of a GE chat: system message + tool list rendered as a compact text spec (name, one-line purpose, JSON parameter schema), plus the rule: to call tools answer ONLY with one or more fenced blocks ```` ```tool_call {"name":...,"arguments":{...}} ``` ````; otherwise answer normally.
- Later turns: only the new messages since the last sent one (tool results as `<tool_result name=... id=...>...</tool_result>`, user text as-is). The GE chat keeps the history; the route keeps `(session key -> sent message count)` in memory.
- Session key = hash of the first user message + system prompt (Anvil sends the whole history each call); a history that no longer extends the sent prefix (compaction, edit) opens a new GE chat and resends the full history, flattened.
- Answer parse: every `tool_call` block becomes an OpenAI `tool_calls` entry (id `call_<n>`), finish `tool_calls`; none = text answer, finish `stop`. A malformed block = one retry turn telling the model the parse error; second failure = the text returned as-is.
- Long tool results: cut to `[ge_web] max_result_chars = 30000` with a marker (the composer and context have limits).

### D4 Concurrency and pacing
- One global `tokio::sync::Mutex` around the page: requests queue; `min_gap_ms` between sends.
- `!ge status` (owner command): tab open, logged in, model chip text, queue length.

### D5 Owner commands
- `!ge login`: opens the bot's Chrome on `[ge_web] url` for a manual login; `!ge status` as above. Bot text via `t!(th:, en:)`.

## Implementation plan
0. Recon (browser sub-agent, owner logged in first in the bot's Chrome): open the GE app, every top-level item and its detail screens (owner preference), record: composer, send, stop button, answer container, model menu and its items (`Gemini 4 Neon` present?), new-chat control, logged-out redirect. Output: `docs/spikes.md` section + redacted DOM snippets in `tests/fixtures/ge_web/` (no names, no ids).
1. `ge_web::codec` + unit tests (`crates/bot/tests/ge_web_codec.rs`): tool spec render, incremental send, prefix break, `tool_call` parse (one, many, malformed, none).
2. `ge_web::page` against a fake page (local HTML fixture from step 0 served on loopback, driven by the real CDP client) + tests: model pick, send, wait-for-done, logged-out detection.
3. Route + config keys + `config.example.toml` + `!ge login|status` + tests (`ge_web_route.rs`: OpenAI shapes, mutex queue, errors).
4. `ANVIL_PROVIDERS` entry in `backend_taxonomy.rs` (+ its renderer-agreement test), Anvil profile example in `config.example.toml` (`base_url = "http://127.0.0.1:8766/ge/v1"`, `model = "gemini-4-neon"`), docs `docs/ge-web.md`, README row, AGENTS.md exception (done with this design).
5. Live check by the owner: one Anvil thread on the profile edits a scratch file.

## Verification
- `cargo test -p bot --test all ge_web` (modules `ge_web_codec`, `ge_web_page`, `ge_web_route` in the aggregated `all` target).
- `cargo xtask check-config` (new keys).
- Live: step 5, report the turn and the edited file.

## Risks
- UI change breaks selectors: one-file table, `!ge status` shows which step failed.
- Seat suspension for automation: owner accepted (gate 2026-12-10); pacing and single-chat limit reduce load.
- Context: GE chat history may be trimmed by the app on long sessions; prefix-break path resends.
- Model id `Gemini 4 Neon` may be absent or renamed: step 0 confirms; `model_label` config.
