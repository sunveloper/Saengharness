# Web routes and LAN access

Every HTTP route of the bot's web server, and who may reach it. Live table: `GET /docs`; machine
spec for an LLM or Swagger UI: `GET /openapi.yaml` ([OpenAPI](#openapi)).

## Where
- One socket: `memory_api::start_with` binds `0.0.0.0:<SAENGHARNESS_LOUNGE_PORT>` (8766 during
  coexistence; `lounge_port = 0` = OS-picked), mounts the routes below from `lifecycle/wiring.rs`.
  Unrelated: the one-shot key-entry link server on `[anvil] key_link_port` ([harness](harness.md)).
- Route table in code: `crates/bot/src/web_docs.rs` `ROUTES` (feeds `/docs`); LAN gate:
  `crates/bot/src/lan.rs`. `tests/web_docs.rs` fails when a mounted `.route(..)` is missing from
  `ROUTES`, from this page or from [`openapi.yaml`](openapi.yaml), when a route's LAN flag drifts,
  or when a `src/` file mounts routes but is not in the test's `SOURCES` (`OTHER_SERVERS` =
  `key_entry.rs`, its own socket). A `{BASE}` route literal resolves to the module's own `BASE`
  (`kanban_api::BASE`, `keeper::api::BASE`).

## Routes
Guard names: **Host** = `kanban_api::local_check` Host/Origin check only; **Secret** = the same plus
`SAENGHARNESS_API_SECRET` (when set, `X-Api-Secret` or `Authorization: Bearer`) and `application/json`
on writes (415); **Keep** = Host/Origin check + per-thread `Authorization: Bearer <SAENGHARNESS_KEEP_TOKEN>`
(401) + `application/json` on writes ([keeper](keeper.md#http-api)); **Link** = `lan::layer` only, the
expiring random token in the path is the credential ([out](out.md#file-uploads)); **Bearer** = memory API per-launch bearer + loopback Host; **Loopback** = cc-api
loopback Host; **Proxy** = `lan::loopback_guard` with `lan: true` (loopback, or a LAN peer's IP
literal Host). Provider rows exist only while their `[saengharness]` switch is on (`grok_api`,
`chatgpt_api`, `opencode_api`, `claude_code_api`, `claude_api`); the `/agy/v1` set is retired
(2026-12-02, [agy-api](agy-api.md#agy-api--retired-record)). Details:
[kanban](kanban.md#http-kanban_apirs), [lounge](lounge.md#routes-loungeroutes), [work-board](work-board.md#http),
[cc-api](cc-api.md), [memory-api](memory-api.md), [api-proxy](api-proxy.md).

| Method | Path | Kind | LAN | Guard | What |
|---|---|---|---|---|---|
| GET | `/docs` | page | yes | Host | This table. |
| GET | `/openapi.yaml` | file | yes | Host | OpenAPI 3.1 spec of every route ([OpenAPI](#openapi)). |
| GET | `/kanban` | page | yes | Host | Kanban board. |
| GET | `/api/kanban/fs` | api | yes | Secret | Folder picker `{path, parent, dirs}`. |
| GET | `/api/kanban/meta` | api | yes | Secret | Statuses, backends, models. |
| GET POST | `/api/kanban/boards` | api | yes | Secret | List / create boards. |
| PATCH | `/api/kanban/boards/{id}` | api | yes | Secret | Edit board. |
| GET POST | `/api/kanban/cards` | api | yes | Secret | List / create cards. |
| PATCH DELETE | `/api/kanban/cards/{id}` | api | yes | Secret | Edit / delete card (kills an In Progress job). |
| POST | `/api/kanban/cards/{id}/status` | api | yes | Secret | Move card; Done runs the Done prompt. |
| POST | `/api/kanban/cards/{id}/start` | api | yes | Secret | Start card run now. |
| GET | `/api/kanban/cards/{id}/events` | api | yes | Secret | Card event log. |
| GET PUT | `/api/kanban/prompts/{status}` | api | yes | Secret | Read / replace status prompt. |
| GET POST | `/api/lounge` | api | yes | Secret | Lounge notes. |
| GET POST | `/api/tasks` | api | yes | Secret | Scheduled tasks. |
| DELETE | `/api/tasks/{id}` | api | yes | Secret | Stop scheduled task. |
| GET | `/work` | page | yes | Host | Azure Boards Taskboard mirror (CSP `script-src 'self'`); [work-board](work-board.md#http). |
| GET | `/work.js` | file | yes | Host | The `/work` page script. |
| GET | `/api/work/tree` | api | yes | Secret | Team > Project > sprints, `synced_at`, `last_error`. |
| GET | `/api/work/board` | api | yes | Secret | One sprint's swimlanes `?scope=&sprint=`. |
| GET | `/api/work/items/{id}` | api | yes | Secret | Work item detail, HTML sanitized (ammonia). |
| POST | `/api/work/sync` | api | yes | Secret | Start `!work sync` (202; 409 busy). |
| GET | `/api/work/attachments/{guid}` | api | yes | Secret | AzDO attachment via the PAT, cached; UUID only, no URL param. |
| POST | `/v1/chat/completions` | api | no | Loopback | cc-api chat (only when `SAENGHARNESS_CLAUDE_CODE_API`). |
| GET | `/v1/models` | api | no | Loopback | cc-api model list (same switch). |
| POST | `/v1/web_search` | api | no | Loopback | cc-api Anthropic web search for the harness `web_search` tool (same switch); [cc-api](cc-api.md#routes). |
| POST | `/api/memory/mem-search` | api | no | Bearer | Memory search (memory MCP). |
| GET | `/api/memory/observations/by-file` | api | no | Bearer | Observations by file (read gate). |
| POST | `/api/keep/start` | api | no | Keep | Start a kept process (only while `[keep] enabled`). |
| GET | `/api/keep/list` | api | no | Keep | The thread's kept processes. |
| POST | `/api/keep/stop` | api | no | Keep | Stop a kept process. |
| GET | `/api/keep/log` | api | no | Keep | Log tail `?name=&lines=` (default 50, max 1000). |
| GET | `/files/{token}` | file | yes | Link | Download of a file over Discord's cap (`send_file`; TTL `SEND_FILE_LINK_TTL_MIN`). |
| POST | `/grok/v1/chat/completions` | api | yes | Proxy | Grok chat on the Grok CLI login ([grok](grok.md#routes)). |
| GET | `/grok/v1/models` | api | yes | Proxy | Grok chat models. |
| GET | `/grok/v1/usage` | api | yes | Proxy | Grok plan billing/credits. |
| POST | `/grok/v1/images/generations` | api | yes | Proxy | Text to image ([media](grok.md#media-routes)). |
| POST | `/grok/v1/images/edits` | api | yes | Proxy | Image(s) + prompt to image. |
| POST | `/grok/v1/videos/generations` | api | yes | Proxy | Start a video job (`request_id`). |
| GET | `/grok/v1/videos/{id}` | api | yes | Proxy | Poll a video job. |
| POST | `/chatgpt/v1/chat/completions` | api | yes | Proxy | ChatGPT on the Codex CLI login ([chatgpt](chatgpt.md#routes)). |
| GET | `/chatgpt/v1/models` | api | yes | Proxy | ChatGPT models. |
| GET | `/chatgpt/v1/usage` | api | yes | Proxy | ChatGPT 5h/7d windows. |
| POST | `/opencode/v1/chat/completions` | api | yes | Proxy | OpenCode Go gateway ([opencode-api](opencode-api.md)). |
| GET | `/opencode/v1/models` | api | yes | Proxy | OpenCode Go models. |
| POST | `/claude_api/v1/chat/completions` | api | yes | Proxy | Claude on the caller's API key ([claude-api](claude-api.md)). |

## LAN
- `lan::layer` wraps the whole server (`memory_api::serve_with`, served with
  `into_make_service_with_connect_info::<SocketAddr>`); peer = TCP peer IP, never a header.
- Loopback peer (127.0.0.0/8, ::1): passes untouched; route guards still demand Host
  `127.0.0.1:<port>` / `localhost:<port>`.
- Other peer (no ConnectInfo counts as other: fail closed):
  1. Path `/v1`, `/v1/*`, `/api/memory`, `/api/memory/*`, `/api/keep`, `/api/keep/*` (`lan::LOOPBACK_ONLY`): 403, WARN `lan: rejected` reason `loopback only`.
  2. A credential is required when `[saengharness] lan_password` (`SAENGHARNESS_LAN_PASSWORD`) or
     `[saengharness] api_secret` (`SAENGHARNESS_API_SECRET`) is non-empty; either one passes, constant-time
     compared: `Authorization: Basic base64(<any user>:<password>)`, or — for an OpenAI-compatible
     client that cannot send Basic — `Authorization: Bearer <api_secret>`. Else 401 +
     `WWW-Authenticate: Basic realm="Saengharness"` (browser prompts), WARN reason `password` or
     `bearer`. Both empty = no prompt (trust the machine's network).
  3. Request marked `lan::LanPeer`; `lan::host_ok` (used by `local_check`) then also accepts an
     IP-literal Host/Origin on the port (`192.168.1.10:8766`). A DNS-name Host stays 403 (DNS rebinding).
- Boot log: INFO `lan: open on 0.0.0.0` with `password = true|false` and `bearer = true|false`.
- Security: Basic over plain HTTP; anyone sniffing the LAN reads the password. Empty password =
  anyone on the network can create kanban cards / scheduled tasks, i.e. run agents on this machine.
  It also spends the owner's Grok plan: `/grok/v1/*` (chat, images, videos; [grok](grok.md#media-routes))
  is open to a LAN peer that passes this gate (owner 2026-11-25 gate A).
- Kanban page sends the secret as `X-Api-Secret`, not `Authorization`: a page-set `Authorization`
  replaces the browser's Basic credentials and every LAN call would 401.
- Windows Firewall may prompt on the first `0.0.0.0` bind; LAN access needs it allowed (Private).

## OpenAPI
- File: [`docs/openapi.yaml`](openapi.yaml) (OpenAPI 3.1, English, written for an LLM: the
  `info.description` holds the auth rules and an image/video quick start). Embedded by
  `web_docs::OPENAPI` (`include_str!`) and served as `GET /openapi.yaml`
  (`application/yaml; charset=utf-8`), so a doc edit needs a rebuild + deploy to reach the bot.
- Owner 2026-11-25 (gate A): every mounted route, including loopback-only ones (`x-lan: false`).
  Grok media schemas follow docs.x.ai; fields not verified on the subscription login say so.
- Editing rules (the drift test reads lines, not YAML: no YAML crate in the workspace): block
  style, 2-space indent, path keys at 2 spaces, `x-lan: true|false` + method keys at 4 spaces
  under each path, `$ref` only to `#/components/<kind>/<Name>`. Quote any plain scalar holding
  `: ` (a `Content-Type: ...` description broke the YAML load once).
- Full check after an edit (not in CI; pyyaml is on the owner's machine, the validator is not):
  `python -m pip install --target %TEMP%\oasv openapi-spec-validator` once, then
  `PYTHONPATH=%TEMP%\oasv python -c "from openapi_spec_validator import validate; from openapi_spec_validator.readers import read_from_filename as r; validate(r('docs/openapi.yaml')[0])"`
  (2026-11-25: valid, 36 paths).
- Swagger UI: none bundled (YAGNI); paste the URL into any Swagger/Redoc viewer.

## Tests
- `crates/bot/tests/lan.rs` (5): password asked / wrong / right, empty password, `/v1` + memory 403 from LAN, DNS-name Host 403, loopback unchanged. Peers faked with `MockConnectInfo`.
- `crates/bot/tests/web_docs.rs` (8): every route-mounting source scanned, table vs sources, LAN
  flags, doc + page list every path, the OpenAPI spec names every route with its methods and
  `x-lan`, every `$ref` resolves, `GET /openapi.yaml` and `GET /docs` serve and refuse a foreign Host.
- Live: S10.22 `tests/smoke_web_lan.rs`, S11.273 `tests/smoke_openapi.rs` ([smoke-checks](smoke-checks.md)).
