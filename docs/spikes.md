# Phase 0 spikes

Throwaway code lives in `spikes/` (gitignored); this page keeps the results and the rules the
implementation follows. Recorded CLI output: `tests/fixtures/` (redacted). The P0 spike sources (`s1`-`s7`,
`reqwest_probe`, `toolcheck`) were deleted 2026-10-21: a "Rerun" below
needs its spike rebuilt first.

## Toolchain (P0.1, P0.2)
- rustc/cargo 1.99.1 (58cf8f9c3 2026-10-13), MSVC host, clippy + rustfmt; pinned in
  `rust-toolchain.toml`.
- VS Build Tools 2026 (`...\Microsoft Visual Studio\18\BuildTools`) + VCTools workload; installer
  exit 3010 = success, reboot pending (does not block builds). 2019 BuildTools also has VC.Tools.
- `rusqlite` `bundled` (cc + MSVC) builds: 0.37 gives SQLite 3.50.2, `ENABLE_FTS5`, trigram
  tokenizer ok. Latest on crates.io at the time: 0.40.2.
- `rustup-init.exe` from static.rust-lang.org is not Authenticode-signed ("NotSigned"); expected.
- git: system `core.autocrlf=true`; `.gitattributes` `* text=auto` normalizes to LF in the repo.
- Git Bash `sed -i` on a CRLF working copy (M2.7, seen): file rewritten LF and a `\r$` pattern
  never matched; `grep -c $'\r$'` printed 0 (exit 1 broke the `&&` chain). Cause suspected: msys
  tools read text mode, CR dropped. Edit with the Edit tool or Python (`newline='\r\n'`), never
  sed/grep on CR. `cargo fmt` also leaves LF working copies: harmless, `text=auto` normalizes on add.
  `cargo fmt --all` (2026-10-25, confirmed) reflows ~40 files nobody touched (tree is not
  fmt-clean at HEAD): format only your files (`rustfmt --edition 2024 <files>`) or
  `git checkout --` the rest before staging.
- `.gitignore` pattern `config.toml` also matched `.cargo/config.toml`; fixed with
  `!/.cargo/config.toml`. Check: `git status --short --ignored` lists only `spikes/`, `target/`.

## S1 claude `--resume` across cwd + stream-json fixture
- PASS: claude 2.1.302 (`%USERPROFILE%\.local\bin\claude.exe`), OAuth login (`apiKeySource:
  "none"`), `--model haiku` = `claude-haiku-5-5`. Turn 2 from another cwd with `--resume <id>`
  recalled the turn-1 token; copy-to-new-slug fallback not needed.
- argv: `claude -p --output-format stream-json --verbose --model <m>
  --autocompact 160000 --dangerously-skip-permissions --strict-mcp-config [--allowedTools ...]
  [--resume <session_id>]`; prompt on stdin; cwd = session dir.
- env: parent env minus `DISCORD_BOT_TOKEN`, `AZDO_PAT`, `CLAUDECODE`, `CLAUDE_PID`, every
  `CLAUDE_CODE_*` (covers `ENTRYPOINT`, `MESSAGING_TOKEN`); sets `SHOW_TOOL_CONSOLES=0`.
- Resume from another cwd: same `session_id`, `init.cwd` = new cwd, turn appended to the ORIGINAL
  slug's transcript; no new slug dir. Old threads can resume by id from any cwd.
- Transcript: `~/.claude/projects/<slug>/<session_id>.jsonl`; slug = absolute cwd with every char
  outside `[A-Za-z0-9]` replaced by `-`, no collapsing (`C:\1\_Rust\Saengharness\spikes\s1\a`
  = `C--1--Rust-Saengharness-spikes-s1-a`). Auto-memory keys on the git repo root
  (`init.memory_paths.auto`), not the cwd.
- Cost/usage: `result.usage` and `duration_ms` are per turn; `total_cost_usd`, `duration_api_ms`,
  `modelUsage` are cumulative per session. Turn cost = `total_cost_usd` minus the previous turn's
  value; never sum it.
- stdout events (fixture order): `system/hook_started`, `system/hook_response`, `system/init`,
  `system/thinking_tokens` x2, `assistant`[thinking], `assistant`[tool_use], `rate_limit_event`,
  `user`[tool_result], `assistant`[text], `result/success`.
  - `system/init`: `session_id`, `cwd`, `original_cwd`, `model`, `tools[]`,
    `mcp_servers[]{name,status,source}`, `plugins[]{name,path,source}`, `slash_commands[]`,
    `skills[]`, `agents[]`, `permissionMode`, `apiKeySource`, `claude_code_version`,
    `output_style`, `memory_paths.auto`, `capabilities[]`, `additional_directories`,
    `messaging_socket_path`, `per_turn_effort_active`, `fast_mode_state`, `uuid`.
  - `system/hook_started`: `hook_id`, `hook_name`, `hook_event`; `hook_response` adds `output`,
    `stdout`, `stderr`, `exit_code`, `outcome`. `system/thinking_tokens`: `estimated_tokens`,
    `estimated_tokens_delta`.
  - `assistant`: `message.{id,role,model,content[],stop_reason,usage.{input_tokens,
    output_tokens,cache_creation_input_tokens,cache_read_input_tokens,cache_creation.
    {ephemeral_5m_input_tokens,ephemeral_1h_input_tokens},service_tier}}`; top level
    `parent_tool_use_id`, `session_id`, `request_id`, `timestamp`, `wire_tool_inputs.<id>`.
    Blocks: `thinking{thinking,signature}`, `text{text}`, `tool_use{id,name,input,caller.type}`.
  - `user` tool_result: `message.content[{type:"tool_result",tool_use_id,content}]`,
    `tool_use_result.{type,file.{filePath,content,numLines,startLine,totalLines}}`,
    `tool_result_meta[].permission_decision.{decision,reason_type,source}`.
  - `rate_limit_event`: `rate_limit_info.{status,rateLimitType,resetsAt,isUsingOverage,
    unifiedWindows.{five_hour,seven_day}.{resetsAt,utilization}}`.
  - `result`: `subtype`, `is_error`, `result`, `session_id`, `num_turns`, `total_cost_usd`,
    `duration_ms`, `duration_api_ms`, `usage{...,iterations[],output_tokens_details.
    thinking_tokens}`, `modelUsage.<model>.{inputTokens,outputTokens,cacheReadInputTokens,
    cacheCreationInputTokens,costUSD,contextWindow,maxOutputTokens}`, `permission_denials[]`,
    `stop_reason`, `terminal_reason`, `api_error_status`, `ttft_ms`.
- Parser rules:
  - `init` is not line 1: SessionStart hook events precede it even without
    `--include-hook-events`.
  - tool_result `is_error` absent on success: default false.
  - Auth failure = `subtype:"success"` + `is_error:true`: branch on `is_error`, never `subtype`.
  - thinking, tool_use and text blocks arrive as separate `assistant` events.
- `-p` children do not expand `@AGENTS.md` in the repo `CLAUDE.md` (q3 transcript has only the
  `~/.claude/CLAUDE.md` and repo `CLAUDE.md` blocks; cause suspected: imports need interactive
  approval). Do not rely on the import reaching child sessions; the bot's granted-repo prompt
  ("re-read README.md, AGENTS.md, CLAUDE.md") must keep naming the files.
- Fixture: `tests/fixtures/claude/stream_tool_use.jsonl` (11 lines, one `Read` tool_use +
  tool_result, reply `HERON`); UUIDs are only `session_id`, event `uuid`, `hook_id`; no emails,
  user paths or keys.

## S2 agy two turns with `--conversation` + transcript fields
- PASS: turn 2 ran as a new process with `--conversation <id>` and recalled the turn-1 token.
  agy 1.3.5 (`%LOCALAPPDATA%\agy\bin\agy.exe`), `--model gemini-3.8-flash --effort low`.
- argv: `<AGY_COMMAND> --input-format stream-json
  --output-format stream-json --print-timeout <min(AGY_TIMEOUT_MS,600000)/1000>s
  --dangerously-skip-permissions --model <m> [--effort <e>] [--conversation <id>]`.
  - Binary: `AGY_COMMAND` env, else next to the exe, `~\AppData\Local\agy\bin\agy.exe`,
    `~\.local\bin`, PATH.
  - Process wait `AGY_TIMEOUT_MS/1000+10` s (default 3600000 ms); abort polled every 2 s.
  - `--model` always sent (thread `!model` > dashboard pick > `AGY_MODEL`). `--effort` only for a
    model with an effort ladder (`gemini-3.8-flash`: low/medium/high); suffixed id + `--effort`
    is rejected: "conflicts with --effort".
  - `--conversation` from `sessions/<thread>/agy_conversation_id.txt`; deleted when the error
    text mentions "conversation". Never `--continue` (picks the global most recent).
  - stdin: one line `{"event":"user","message":{"content":<prompt>}}\n`, then EOF; agy runs one
    turn per line (log `Print mode: stream input closed after 1 turn(s)`).
  - env: an allowlist. Adds ctx vars, lounge URL, `PATH=<EXTRA_PATH>;<PATH>` (Git `usr\bin`,
    WindowsPowerShell), `SHOW_TOOL_CONSOLES`. Strip `CLAUDECODE`, `CLAUDE_PID`, `CLAUDE_CODE_*`.
- Conversation id: top-level `conversation_id` of the first stdout line (`event:"init"`), 5–6 s
  after spawn; repeated in every `step_update` and in `result`; same across turns.
- stdout line: `{"event": "init"|"step_update"|"result", "<event>": {...}}`.
  - `init`: `model` (echo of `--model`), `cwd`, `tools` (60 names), `permission_mode`
    (`always-proceed`).
  - `step_update`: `conversation_id`, `step_index` (= transcript), `state` (`ACTIVE`/`DONE`),
    `step_type` (seen `user_input`, `system_message`, `agent_response`;
    `error_message` and tool steps also exist), `text_delta` (agent_response: ACTIVE carries text, DONE
    `"\n"`), `duration_seconds`, `usage{input_tokens,output_tokens,thinking_tokens,
    cache_read_tokens,total_tokens}` per step (agent_response DONE only).
  - `result`: `conversation_id`, `status` (`SUCCESS`), `response` (= concatenated `text_delta`,
    trailing `\n`), `error` (absent on success); `usage`, `duration_seconds`, `num_turns` are
    cumulative per conversation.
- Transcript: `%USERPROFILE%\.gemini\antigravity-cli\brain\<id>\.system_generated\logs\transcript.jsonl`
  (exists 5–6 s after spawn), twin `transcript_full.jsonl` (same lines, untruncated), chunks in
  `chunks\transcript[_full]\NNNNNNNN.jsonl`. One line per completed step, `created_at` = step
  start (UTC `Z`); `PLANNER_RESPONSE` lands in the same 0.2 s poll as stdout `result`.
  - Entry: `step_index`, `source` (`USER_EXPLICIT`/`MODEL`/`SYSTEM`), `type` (`USER_INPUT`,
    `PLANNER_RESPONSE`, `GENERIC`, `SYSTEM_MESSAGE`, `ERROR_MESSAGE`, `CHECKPOINT`), `status`
    (`DONE`; `GENERIC` also `RUNNING`/`ERROR`), `created_at`, `content`, `tool_calls[{name,args}]`,
    `thinking`, `input_tokens`/`cache_read_tokens`/`output_tokens` (rare, `PLANNER_RESPONSE`),
    `error` (`ERROR_MESSAGE`; keep the `error or content` fallback), `truncated_fields`.
  - `USER_INPUT` content: `<USER_REQUEST>\n<prompt>\n</USER_REQUEST>\n<ADDITIONAL_METADATA>…`
    (+ `<USER_SETTINGS_CHANGE>` on model change). `PLANNER_RESPONSE` has no `content` on
    tool-call steps.
  - Resume injects `SYSTEM_MESSAGE` "[Notice] All your subagents and background tasks have been
    stopped due to server restart…" (stdout `system_message/DONE`); harmless.
- Port rules:
  - Per-turn usage = sum of `agent_response` DONE `step_update.usage` (or the delta of
    `result.usage`). Recording cumulative `result.usage` per turn overcounts resumes
    (turn 2: 35152 recorded, 17557 real). Count `cache_read_tokens` and `thinking_tokens` too.
  - Read `transcript_full.jsonl`: `transcript.jsonl` cuts strings over ~4 KiB to head 2048 +
    `\n<truncated N bytes>\n` + tail 2048.
  - `tool_calls[].args`: JSON-encoded strings in `transcript.jsonl`, native JSON in
    `transcript_full.jsonl`; type as `serde_json::Value`.
  - No stdout heartbeat: healthy turns sat silent 235 s and 158 s; idle kill must exceed 240 s.
  - Write agy config files without BOM: a BOM in `~\.gemini\config\skills.json` logs
    `invalid character '﻿'` (writer unknown).
  - Tolerate a transcript holding only `USER_INPUT` (437/500 local ones); skip torn lines.
  - Fixtures use `status:"DONE"` for `ERROR_MESSAGE` (real value).
  - Log noise, not an error: `error getting token source: You are not logged into Antigravity.`
  - `agy models`: stdout `<id>\t<label>`, stderr `Fetching available models...`, 4.2 s. Listed
    `gemini-3.8-flash-{high,medium,low}`, `claude-sonnet-4-6`, `claude-opus-4-6-thinking`,
    `gpt-oss-120b-medium`; base `gemini-3.8-flash` accepted with `--effort`.
- Resolved (L3, 2026-10-22): agy rejects an unknown `--model` label (`invalid model selection ... is not recognized as a known model`, lists available labels) — blank `AGY_MODEL` now sends no `--model`. Was: how agy treats the label `Gemini 3.7 Flash (High)`;
  usage on multi-step turns; `--print-timeout` expiry.
- Fixtures: `tests/fixtures/agy/stream_turn1.txt` (turn-1 stdout, 5 lines),
  `tests/fixtures/agy/transcript.jsonl` (after turn 2, 5 lines); redaction scan 0 hits.

## S3 FTS5 trigram, `LIKE` fallback, WAL concurrent writers
- PASS. rusqlite 0.40.2 `bundled` = SQLite 3.53.2; compile options `ENABLE_FTS5`,
  `DEFAULT_SYNCHRONOUS=2`, `DEFAULT_WAL_SYNCHRONOUS=2` (= FULL), `DEFAULT_WAL_AUTOCHECKPOINT=1000`,
  `THREADSAFE=1`. Spike source `spikes/s3s4/src/s3.rs` (throwaway).
- S3.2 trigram MATCH 16/16 (6 Thai); LIKE for 1–2 char queries 9/10.
  - Threshold = `chars().count() >= 3` (code points, not graphemes or bytes): `น้ำ` (3 code
    points, 1 grapheme) hits; phrase `"ทด"` silently returns `[]`. A trigram may start or end on
    a Thai combining mark (`ันท`, `ระชุ` hit). Phrases across a space work (`on Monday`).
  - Folding: trigram folds simple case (ASCII, Latin-1, Cyrillic); `STRASSE` misses `Straße`.
    `remove_diacritics` strips Latin marks only, never Thai. LIKE and `lower()` fold ASCII only:
    `äö` misses `ÄÖ` (the one expected miss).
  - External-content triggers keep MATCH and LIKE in sync after DELETE and UPDATE;
    `integrity-check` Ok.
- Raw user text in MATCH errors or becomes an operator; quote every term (`fts5_phrase`) and
  skip MATCH when no term is left. Seen: `''` `fts5: syntax error near ""`; `C:\temp`
  `no such column: C`; `say "hi` `unterminated string`; `100%` `fts5: syntax error near "%"`;
  `a-b` `no such column: b`; `NOT` `fts5: syntax error near "NOT"`; `file_1.txt`
  `fts5: syntax error near "."`; `meeting OR flood` runs as OR, `mee*` as a prefix query.
- LIKE form: `body LIKE '%' || ?1 || '%' ESCAPE '\'` with `\ % _` escaped; unescaped `%` or `_`
  match every row.
- S3.3 WAL + busy_timeout 5 s: 2 writer connections x 2,000 rows (10 autocommit INSERTs, then
  one 10-row read-then-write transaction) + 1 reader connection; 7 runs per scenario.
  - BEGIN IMMEDIATE + autocommit: PASS 7/7 for sync NORMAL, FULL and NORMAL + trigram trigger;
    0 errors, `in_db=4000 dupes=0`. Median rows/s: NORMAL 49,057; FULL 3,913 (max commit
    1,408.2 ms); NORMAL + trigram trigger 5,861.
  - DEFERRED read-then-write FAIL 3/7 runs; autocommit INSERT while the same connection's
    SELECT is still stepping FAIL 4/7. Every failure instant (<= 0.4 ms): `database is locked`,
    extended code 5, or 517 (`SQLITE_BUSY_SNAPSHOT`). Failed rows absent, never partial.
  - Cause: the busy handler retries only while no read transaction is held
    (`sqlite3.c:76876`); 517 can never succeed inside the same transaction (`sqlite3.c:71172`).
  - Busy budget = sum of nominal sleeps (1, 2, 5 … 100 ms), not wall time: 5 s gave up at
    5,509.5 ms on Windows. Timing tests need margin.
  - Deterministic cases D1–D11 all as predicted (D8: other holds 8 s, IMMEDIATE fails at
    5,509.5 ms).
  - rusqlite: `Connection::open` already sets busy_timeout 5000, documented "subject to change"
    (`busy.rs:25`); `transaction()` defaults to DEFERRED (`transaction.rs:429`); u64/usize are not
    `ToSql` without feature `fallible_uint` (`error[E0277]: the trait bound u64: ToSql is not
    satisfied`) — bind i64.
- Store rule (M1 `common::store`, every crate):
  1. Open: `busy_timeout(5 s)` set explicitly; `PRAGMA journal_mode=WAL` must return `wal`;
     `synchronous=NORMAL`; `set_transaction_behavior(TransactionBehavior::Immediate)`.
  2. Every transaction that may write is BEGIN IMMEDIATE; never write inside a DEFERRED BEGIN
     or an outermost `savepoint()` (acts as deferred BEGIN [inferred]).
  3. Never write while a SELECT on the same connection is stepping: collect rows first, or do
     both inside one IMMEDIATE transaction.
  4. Single-statement autocommit writes are fine; WAL readers never block and are never blocked.
  5. Keep write transactions well under 5 s; on extended code 5 or 517 roll back and retry the
     whole transaction, never the statement [inferred].

## S4 ICU4X Thai segmentation retrieval
- PASS: fused target in top-3 20/20 (top-1 20/20) for every model and join; brief: >= 19/20.
- Corpus: 20 docs (18 `*.py`, `docs/conventions.md:179`,
  `docs/rule-check.md:12`), 20 queries of 2–4 words (5 verbatim). Extra run with 908 Thai
  distractor literals from `*.py`: AND 19/20@3 every model; OR 18/20 (Auto/Lstm),
  19/20 (Dict).
- Pipeline (M4 implements this):
  - Write: `mem.seg` = ICU4X LSTM `is_word_like()` segments joined by a space, computed once at
    write time. `mem_uni` = unicode61 `categories 'L* N* Co M*'` over `seg`; `mem_tri` = trigram
    over `body`.
  - Query: segment the same way; uni terms = every word, tri terms = words of >= 3 code points;
    each term a phrase, joined AND; each index `ORDER BY rank LIMIT 50` (bm25); RRF k=60.
  - LIKE when the trimmed query is < 3 code points or the fused result is empty (fired 0 times).
- Why fusion: LSTM splits the same word differently by context (doc `ข้อความ` vs query
  `ข้อ|ความ`; `การ์ด` vs `การ์|ด`; `รอผล` vs `รอ|ผล`; `ลงมือ` vs `ลง|มือ`), so uni AND alone
  hits 16/20; trigram alone 19/20 (q07 `skill ล้มเหลวซ้ำ` at rank 2 behind a doc with `SKILL`);
  fused 20/20. With distractors neither index alone reaches 19/20.
- Default unicode61 splits Thai at every mark (`การประชุม` -> `การประช`,`ม`; `ที่` -> `ท`;
  `ข้อความ` -> `ข`,`อความ`); `M*` in categories keeps them whole. Correctness choice, not a
  measured gain (fused results equal).
- Model: `new_lstm` = `new_auto` on Thai/English (0 diffs over 40 strings). Dictionary model emits
  lone marks (`บอ|ทเร|ิ|่|ม`); never for Thai. `new_lstm` has no Chinese/Japanese model
  (`word.rs:386`); trigram still covers CJ [inferred].
- Speed: LSTM 0.53 M chars/s (re-segmenting 1 M chars ~2 s [inferred]); dictionary 20.45 M
  chars/s; segmenter construct 0.004 ms. Segment at write, never per search.
- Size (release, strip, thin LTO) over rusqlite-only 1,810,944 B: `new_lstm` +394,240 B;
  `new_auto` +2,401,280 B (adds the CJ dictionary); `new_dictionary` +3,846,144 B. The
  constructor called decides which data links. Build size bins one cargo invocation each
  (feature unification).
- Deps: `icu_segmenter = { version = "2.3", default-features = false, features =
  ["compiled_data", "lstm"] }` (2.3.0); `rusqlite = { version = "0.40", features = ["bundled"] }`.
- Store the ICU version in the DB; after an `icu_segmenter` upgrade re-segment the rows (UPDATE
  fires `mem_au`), or bulk-update then `INSERT INTO mem_uni(mem_uni) VALUES('rebuild')`
  [inferred].
- External-content `'delete'` must pass the exact old indexed values or the index drifts
  silently [inferred]; only the positive path was tested.
- Watch (distractor run): q15 `ทดสอบ backend รอผล` rank 4 — uni AND empty (split mismatch),
  trigram drops `รอ` and `ผล` (< 3 code points). Untested idea: also add raw whitespace tokens of
  >= 3 code points as trigram terms.
- DDL (ran in the spike; `mem_ad`/`mem_au` on `mem_uni` follow the tested trigram triggers
  [inferred]):

```sql
CREATE TABLE mem(id INTEGER PRIMARY KEY, body TEXT NOT NULL, seg TEXT NOT NULL);
CREATE VIRTUAL TABLE mem_uni USING fts5(seg, content='mem', content_rowid='id',
  tokenize="unicode61 remove_diacritics 2 categories 'L* N* Co M*'");
CREATE VIRTUAL TABLE mem_tri USING fts5(body, content='mem', content_rowid='id', tokenize='trigram');
CREATE TRIGGER mem_ai AFTER INSERT ON mem BEGIN
  INSERT INTO mem_uni(rowid, seg) VALUES (new.id, new.seg);
  INSERT INTO mem_tri(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER mem_ad AFTER DELETE ON mem BEGIN
  INSERT INTO mem_uni(mem_uni, rowid, seg) VALUES ('delete', old.id, old.seg);
  INSERT INTO mem_tri(mem_tri, rowid, body) VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER mem_au AFTER UPDATE ON mem BEGIN
  INSERT INTO mem_uni(mem_uni, rowid, seg) VALUES ('delete', old.id, old.seg);
  INSERT INTO mem_tri(mem_tri, rowid, body) VALUES ('delete', old.id, old.body);
  INSERT INTO mem_uni(rowid, seg) VALUES (new.id, new.seg);
  INSERT INTO mem_tri(rowid, body) VALUES (new.id, new.body);
END;
```

- Rust copy source: `words`, `fts5_phrase`, `fts_query`, `like_escape`, `rrf` verbatim from the
  spike; `ranked`/`like` in the form that compiled; `search` assembled from tested pieces, not
  compiled as a whole. Segmenter: `WordSegmenter::new_lstm(WordBreakInvariantOptions::default())`
  (`'static`, `Copy`). Table names passed to `ranked` are constants only.

```rust
fn words(seg: WordSegmenterBorrowed<'static>, s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut prev = 0;
    for (i, wt) in seg.segment_str(s).iter_with_word_type() {
        if i > prev && wt.is_word_like() {
            out.push(s[prev..i].to_string());
        }
        prev = i;
    }
    out
}

/// Every user term becomes an FTS5 string; never pass raw input to MATCH.
fn fts5_phrase(q: &str) -> String {
    format!("\"{}\"", q.replace('"', "\"\""))
}

/// None = no usable term: skip MATCH (MATCH '' is a syntax error).
fn fts_query<'a>(ws: impl Iterator<Item = &'a String>, min_chars: usize, and: bool) -> Option<String> {
    let t: Vec<String> = ws.filter(|w| w.chars().count() >= min_chars).map(|w| fts5_phrase(w)).collect();
    (!t.is_empty()).then(|| t.join(if and { " AND " } else { " OR " }))
}

fn like_escape(q: &str) -> String {
    let mut o = String::with_capacity(q.len() + 4);
    for ch in q.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            o.push('\\');
        }
        o.push(ch);
    }
    o
}

fn ranked(c: &Connection, table: &str, q: Option<String>) -> rusqlite::Result<Vec<i64>> {
    let Some(q) = q else { return Ok(vec![]) };
    let sql = format!("SELECT rowid FROM {table} WHERE {table} MATCH ?1 ORDER BY rank LIMIT 50");
    c.prepare_cached(&sql).and_then(|mut st| st.query_map([&q], |r| r.get(0))?.collect())
}

fn like(c: &Connection, q: &str) -> rusqlite::Result<Vec<i64>> {
    c.prepare_cached(r"SELECT id FROM mem WHERE body LIKE '%' || ?1 || '%' ESCAPE '\' ORDER BY id LIMIT 50")
        .and_then(|mut st| st.query_map([like_escape(q)], |r| r.get(0))?.collect())
}

/// RRF k=60, ranks start at 1. Ties: higher score, then lower id.
fn rrf(lists: &[&[i64]]) -> Vec<(i64, f64)> {
    let mut s: HashMap<i64, f64> = HashMap::new();
    for l in lists {
        for (i, id) in l.iter().enumerate() {
            *s.entry(*id).or_default() += 1.0 / (60.0 + (i + 1) as f64);
        }
    }
    let mut v: Vec<(i64, f64)> = s.into_iter().collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

fn search(c: &Connection, seg: WordSegmenterBorrowed<'static>, q: &str) -> rusqlite::Result<Vec<i64>> {
    let q = q.trim();
    if q.chars().count() < 3 {
        return like(c, q);
    }
    let ws = words(seg, q);
    let u = ranked(c, "mem_uni", fts_query(ws.iter(), 1, true))?;
    let t = ranked(c, "mem_tri", fts_query(ws.iter(), 3, true))?;
    let f: Vec<i64> = rrf(&[&u, &t]).into_iter().map(|x| x.0).collect();
    if f.is_empty() { like(c, q) } else { Ok(f) }
}
```

- Rerun (while `spikes/s3s4` exists): `cargo build --release --features spike --bin s3 --bin s4`; `target/release/s3.exe tmp`
  (D8 alone takes 8 s); `target/release/s4.exe corpus.json distractors.json`.

## S5 observer lockdown, haiku cost/latency, coexistence
- S5.1 PASS. Observer argv: `claude -p --output-format stream-json --verbose --model haiku
  --effort low --thinking disabled --tools "" --strict-mcp-config --setting-sources ""
  --settings <observer_settings.json> --disable-slash-commands --no-session-persistence
  --permission-mode dontAsk --system-prompt <SYSTEM>`; prompt on stdin.
  - `observer_settings.json`: `{"enabledPlugins":{"cc-plugin-agents-md@builtin":false,
    "cc-plugin-telemetry@builtin":false,"cc-plugin-plugin-authoring@builtin":false}}`;
    `--setting-sources ""` alone still lists those 3 builtin plugins; flag settings still apply.
  - Runtime check: `init.tools`, `mcp_servers`, `plugins`, `slash_commands`, `skills` all `[]`
    (`agents` keeps 5 builtins; harmless without tools). No CLAUDE.md, no hooks, no transcript, no
    `session-env` dir.
  - `--thinking disabled` alone still thought; with `--effort low` 0 thinking blocks in 11/11.
    Decisive flag not isolated: keep both.
  - `--bare` needs an API key: with OAuth it exits 1, `"Not logged in · Please run /login"`,
    and still writes a transcript. Do not use.
  - 10 calls (prompt 1200–1539 chars, system 452 chars): median `duration_ms` 1814, median
    `duration_api_ms` 1764, mean cost $0.0003553, median input 1298.5 / output 189.5 tokens;
    every reply strict JSON. Locked input 623 vs 40,867 tokens for a plain run (65.6x less).
- S5.2 PASS by default; the premise was false. No third-party memory hook or plugin exists:
  `~/.claude/settings.json` has no `hooks`, only plugin `caveman@caveman`. The bot feeds its
  memory itself (parses its own child stream, posts to the worker), and memory search reaches
  a child only via the bot's `--mcp-config`, so a child with `--strict-mcp-config` and its own
  memory server never touches that DB. 0 rows in either memory DB for the 19 spike sessions.
  - Harmless guard for the per-session `--settings` file: `enabledPlugins` entry of the
    third-party memory plugin set to false (unknown id accepted silently; not wired yet:
    `hooks.rs` writes `hooks` only). Never `disableAllHooks`: it kills the owner's caveman
    hooks. Owner plugins and `~/.claude/CLAUDE.md` still load.
  - Risk: the memory tool's transcript watcher is enabled but its watch config file is absent;
    a watch on `~/.claude/projects` would capture every session regardless of `--settings`.

## S6 tree-sitter-python vs `codegraph_parse`
- PASS: 100% symbol match (key = multiset of file, name, kind, lineno) on every real corpus;
  qualname, end_lineno, signature, calls and imports equal too; symbol order identical. Reference:
  CPython 3.12.10 `ast`.
  - `*.py`, 93 files (2,106,658 B): symbols 2193/2193, calls 13,985, imports 2104.
  - `tests/*.py` + `scripts/*.py`, 174 files (1,516,306 B): 3882/3882, calls 15,668, imports 1304.
  - CPython 3.12 stdlib, 10 dirs, 801 files (22,806,564 B): 52,666/52,666, calls 254,112,
    imports 8601; 2 files unparsable on both sides.
  - 134 edge-case fixtures: 75/76, recall 100%; the extra symbol is intended (mismatches below).
- Crates: `tree-sitter = "0.27"` (0.27.1), `tree-sitter-python = "0.25"` (0.25.0),
  `unicode-normalization = "0.1"` (0.1.26). `set_language(&tree_sitter_python::LANGUAGE.into())`
  has no ABI error; cc builds `parser.c` + `scanner.c` with no setup.
- Speed (one thread, one reused `Parser`; rough, other builds ran): `*.py` median 574.0 ms
  py vs 379.9 ms rs (1.51x); stdlib 8146 vs 5633 ms (1.45x); rs 4–6 MB/s.
- Release exe: tree-sitter + grammar + extraction +627,712 B, NFKC tables +125,440 B; total
  +753,152 B (0.72 MiB).
- Spike `spikes/s6/` (throwaway): `src/main.rs` `mod extract`, `dump_py.py`, `compare.py`,
  `gen_fixtures.py` (the 134 fixtures). The rules below are the spec M4 implements in `crates/memory`.
- Record (the reference parser):
  - `parse_source(path, source)` calls `_parse_python` for
    `.py`: `(list[(ParsedSymbol, list[(callee, lineno)])], list[(module, name, lineno)])`, or
    `None` = unparsable. `ParsedSymbol(name, qualname, kind, lineno, end_lineno, signature)`
    kind `function` | `method` | `class`. Lines 1-based, no columns.
  - DB: `files(path PK, mtime_ns, size, lang)`, `symbols(id, path, name, qualname, kind, lineno,
    end_lineno, signature)`, `calls(caller_id, callee_name, lineno)`, `imports(path, module,
    name, lineno)`.
- Pipeline (M4 implements this):
  1. Read bytes as lossy UTF-8, then `\r\n` and a lone `\r` become `\n` (= `encoding="utf-8",
     errors="replace"`). The BOM stays, so a BOM file is unparsable on both
     sides (`invalid non-printable character U+FEFF`); stripping it is an owner call.
  2. Any `\0`: Err `source code string cannot contain null bytes` (tree-sitter reads NUL as EOF).
  3. Parse with the f-string `:=` rewrite.
  4. `has_error`: pad continuations, reparse once; nothing padded or still an error: Err(first
     error: `ERROR at L:C` | `MISSING <kind> at L:C` | `has_error under <kind> at L:C`).
  5. `py3_reject`: trees tree-sitter accepts but CPython 3.12 rejects.
  6. Collect: visit each named child of `module` (= `for node in tree.body`).
- Collector (= `_PyCollector`, :147-211). State: `stack` of scope names, `calls_stack` (one call
  list per open def); named children in document order.
  - `function_definition`: def, kind `function` if `stack` is empty else `method`; a def inside a
    def is a `method` (a reference-parser quirk, keep). `async def` is the same node.
  - `class_definition`: def, kind `class`.
  - `decorated_definition`: visit the `definition` field, then the children of each `decorator`.
    Decorator calls go to the ENCLOSING symbol (ast visits `decorator_list` after the scope pops);
    dropped at module level.
  - `call`: if `calls_stack` is non-empty and callee is Some, push `(callee, start row+1)` onto
    the top list; then visit children (pre-order: outer before inner, `function` before
    `argument_list`).
  - `import_statement`: each `name` field gives `("", dotted(name), stmt row+1)`; no descent.
  - `import_from_statement`: module from the `module_name` field: `relative_import` gives dotted
    of its `dotted_name` child, else `""` (dots dropped; ast keeps them in `level`); any other
    node gives dotted; no field gives `""`. Each `name` field gives dotted, `wildcard_import`
    gives `"*"`; push `(module, name, stmt row+1)`.
  - `future_import_statement`: as `import_from_statement`, module `"__future__"`.
  - `type_alias_statement`: tree-sitter parses `type(x).attr = v` as a PEP 695 alias; if
    `left.named_child(0)` is not `identifier`/`generic_type`, push `("type", stmt row+1)` onto the
    top list (if any); then visit children.
  - Anything else: visit children, so imports are collected at any depth and calls in lambdas,
    comprehensions and f-string `interpolation`/`format_expression` go to the enclosing symbol.
  - def(node, kind): name = NFKC(`name` field text); qualname = `(stack + [name]).join(".")`;
    signature `""` for a class. Push `stack` + `calls_stack`, visit ONLY the `body` field
    (parameters, defaults, annotations, return type, bases, type_parameters are not walked), pop both. lineno = node start row+1 (the node starts at `async`/`def`/`class`,
    never at a decorator = ast). Append the symbol after the body (post-order).
  - end_lineno = end row+1 of the deepest last descendant: repeat `goto_last_child`, stepping back
    over `is_extra()` nodes with `goto_previous_sibling`. The node's own end row is wrong:
    tree-sitter puts trailing comments at block indent INSIDE the block (a real file:
    py=353, naive=354).
  - callee(call): `function` field; unwrap `parenthesized_expression` and `list_splat` via
    `named_child(0)` (`*name(...)` parses as `call(function: list_splat)`); `identifier` gives
    NFKC(text); `attribute` gives NFKC of its `attribute` field (`a.b.c()` gives `c`); anything
    else gives None (no record, children still visited).
  - signature: `"(" + parts.join(", ") + ")"` over the named children of `parameters`:
    `identifier` the name; `typed_parameter` recurse on `named_child(0)`; `default_parameter` /
    `typed_default_parameter` the `name` field; `list_splat_pattern` `*name`;
    `dictionary_splat_pattern` `**name`; `keyword_separator` `*`; `positional_separator` `/`;
    others (comment, py2 `tuple_pattern`) skipped. Annotations and defaults dropped (=
    `_py_signature` :54).
  - dotted: `aliased_import` gives dotted(`name` field), alias dropped; `dotted_name` gives its
    NFKC `identifier` children joined by `.`; else NFKC(text).
  - NFKC: non-ASCII identifier text is NFKC-normalized (PEP 3131: `ﬁx` U+FB01 gives `fix`); ASCII
    fast path.
  - Order. Symbols post-order, observable (a `{qualname: signature}` map keeps the
    last duplicate; `render_available_symbols` sorts stably). Imports in source order,
    observable (`render_outline` `imports[:10]`). Call order unobservable (only reader
    `callers_of`, `SELECT DISTINCT ... ORDER BY s.path, s.lineno`), so
    source order is fine; ast field order differs only in IfExp (test, body, orelse), Dict (keys,
    then values), Call (positional and `*x`, then `k=` and `**kw`), Lambda (`kw_defaults` before
    `defaults`).
- f-string `:=` rewrite. tree-sitter-python 0.25 lexes `:=` in a replacement field as a walrus;
  CPython ends the expression at the first top-level `:` (format spec). `f'{t:=^40}'` gives
  `ERROR at 2:18`; `f'{x:=g()}'` gives a fake call `g`.
  - Only when the source contains `:=`, loop: find each `:=` token whose nearest ancestor in
    {`interpolation`, `format_expression`} comes before any of {`parenthesized_expression`,
    `tuple`, `list`, `set`, `dictionary`, `subscript`, `argument_list`, `generator_expression`,
    `list_comprehension`, `set_comprehension`, `dictionary_comprehension`}; none left: done;
    overwrite each such `=` byte (token start+1) with a space, reparse.
  - Same length, so rows and columns hold; always terminates; `f'{(j := g())}'` stays a walrus.
- Padded retry. The scanner emits a false DEDENT when a line inside brackets, or after
  `\`+newline, starts left of the block indent; CPython ignores indentation there. Valid code then
  errors: a CPython stdlib test file `ERROR at 1:1`, a fixture `ERROR at 2:5`.
  - Per physical line: `ws` = leading spaces, tabs, form feeds; blank = empty, whitespace only or
    starting with `#`. Not in a string, (bracket depth > 0 or previous line ended `\`+`\n`), not
    blank and `width(ws) < width(indent)`: replace its leading whitespace with `indent`.
    Otherwise a non-blank line outside a string sets `indent = ws`. width: tab +8, form feed
    resets to 0, other +1.
  - Scanner: quotes are triple-aware, `\` skips 2 bytes, a newline closes a non-triple string;
    `#` starts a comment; `([{` / `)]}` change depth (saturating at 0); tracks a trailing
    `\`+`\n`. Rows unchanged; runs only on trees that already failed.
- `py3_reject`: one iterative TreeCursor pre-order walk over every node (parameters, decorators,
  string internals included); the first hit is the Err; each message gets ` at L:C`.
  - Node rules, in order:
    - `print_statement` without a `chevron` child: `Missing parentheses in call to 'print'`
    - `exec_statement`: `Missing parentheses in call to 'exec'`
    - `<>`: `invalid syntax (Python 2 <>)`
    - `identifier` `async`, `await` or `nonlocal`: `invalid syntax (keyword as a name)`
    - `integer` ending in `l`/`L`: `invalid decimal literal (Python 2 long)`
    - `integer` with len > 1, leading `0`, no `j`/`J` suffix, all digits ignoring `_`, some digit
      non-zero: `leading zeros in decimal integer literals are not permitted`
    - `string` whose `child(0)` starts with a backtick: `invalid syntax (Python 2 backtick)`
    - `string` whose lowercased prefix is not empty and not one of r, u, b, f, br, rb, fr, rf:
      `invalid syntax (string prefix)`
    - `argument_list`: args rules
    - `parameters` / `lambda_parameters`: params rules; tuple message `Function parameters cannot
      be parenthesized` / `Lambda expression parameters cannot be parenthesized`
    - `except_clause` with a `,` token: `multiple exception types must be parenthesized`; with a
      `*` token and no `value` field (bare `except*:`): `expected one or more exception types`
    - `for_in_clause` with a `,` child:
      ``invalid syntax (bare tuple after `in` in a comprehension)``
    - `raise_statement` with an `expression_list` child: `invalid syntax (Python 2 raise E, V)`
    - `named_expression` not walrus_ok: `invalid syntax (unparenthesized :=)`
    - `format_specifier` with fspec_newline: `f-string: expecting '}', or format specs`
    - `augmented_assignment` whose `left` is not single_target: `illegal expression for augmented
      assignment`
    - `delete_statement` with a non-extra named child that is not del_target: `cannot delete this
      expression`
  - Args rules: `list_splat` after `dictionary_splat`: `iterable argument unpacking follows keyword
    argument unpacking`; another positional after `dictionary_splat`: `positional argument
    follows keyword argument unpacking`; non-splat positional after `keyword_argument`:
    `positional argument follows keyword argument`.
  - Params rules. Classify non-extra named children: `identifier` Plain; `default_parameter`,
    `typed_default_parameter` Default; `list_splat_pattern` Star; `keyword_separator` BareStar;
    `dictionary_splat_pattern` KwSplat; `positional_separator` Slash; `tuple_pattern` Tuple;
    `typed_parameter` by its `named_child(0)`. Checks in order: anything after KwSplat
    `arguments cannot follow var-keyword argument`; Tuple: the tuple message; Slash first `at
    least one argument must precede /`; second Slash `/ may appear only once`; Slash after a star
    `/ must be ahead of *`; second star `* argument may appear only once`; BareStar not followed
    by Plain or Default `named arguments must follow bare *`; Plain after a Default before any
    star `parameter without a default follows parameter with a default`.
  - walrus_ok, by parent kind (a whitelist; a blacklist had 13 false accepts): OK under
    `parenthesized_expression`, `if_statement`, `elif_clause`, `while_statement`,
    `match_statement`, `decorator`, `argument_list`, `subscript`, `list`, `set`, `tuple`,
    `list_comprehension`, `set_comprehension`, `generator_expression`; `if_clause` only under
    `case_clause` (match guard); `with_item` only if the `with_clause` has a direct `(` token and
    no item `value` is an `as_pattern`. Anything else rejects (slices, keyword args, dict keys,
    return, lambda body, comprehension `if`, statement level).
  - fspec_newline: false if the nearest `string`'s `child(0)` ends with `'''` or `"""`; else true
    if the spec literal text contains `\n` (text between the named children, up to `max(spec
    end, parent end - 1)`: the node can end at its last nested `{expr}`).
  - single_target: `identifier`, `attribute`, `subscript`, or a `parenthesized_expression` /
    `tuple_pattern` without `,` wrapping exactly one single_target (`(a) += 1` parses `left` as
    `tuple_pattern`).
  - del_target: `identifier`, `attribute`, `subscript`, or `expression_list`, `tuple`, `list`,
    `parenthesized_expression`, `pattern_list`, `tuple_pattern`, `list_pattern` whose children
    are all del_targets.
  - Token pass, same walk (token = non-root node with start < end that is a leaf or a whole
    `string`). Gaps between tokens may hold only space, `\t`, `\x0c`, `\n`, `\r`, `\`; any other
    char: `invalid non-printable character U+XXXX before L:C` (`at end of file` after the last
    token), because the grammar's extras (`grammar.js:44` `/[\s\f\uFEFF\u2060\u200B]|\r?\n/`)
    skip chars CPython rejects. `\` must pass: `\`+newline before a string start emits no
    `line_continuation` node (else `invalid non-printable character U+005C before 491:9`).
  - `\` in a gap or a `line_continuation` token sets `continued`; comments get no further check.
    The first token of a logical line (depth 0, not continued, on a row after the previous code
    token's end) runs the indent check, errors ending `at line N`; then clear `continued`, track
    the row. `([{` depth +1, over 200: `too many nested parentheses at L:C`; `)]}` -1, saturating.
  - Indent: stack of (col, alt) from `[(0, 0)]`; tab: col to the next multiple of 8, alt +1;
    space: col +1, alt +1; form feed resets both. col > top.col: stack len >= 100 `too many
    levels of indentation`; alt <= top.alt `inconsistent use of tabs and spaces in indentation`;
    else push. Otherwise pop while col < top.col (keep the base); col != top.col `unindent does
    not match any outer indentation level`; alt != top.alt: the tab message.
  - Accepted by both (`ast.parse` runs no compiler; 15/15): return, yield, await, break outside
    their scope; duplicate params; global after use; repeated keyword arg; module-level
    nonlocal; star-target misuse.
- Mismatches left:
  - Real corpora: none.
  - Fixtures, intended: `deep_binop_600` Python `RecursionError` (the visitor sits outside
    the `try`); `deep_unary_7000` `MemoryError: Parser stack overflowed - Python source
    too complex to parse` (not in `except (SyntaxError, ValueError, RecursionError)`). Rust indexes
    both (+1 symbol `deep_binop_600.py:1 f`). The reference `index_repo` and
    `changed_symbol_callers` have no try, so one such file probably aborts its indexing
    [inferred]. M4: index or mark unparsable, never crash.
  - Unparsable on both (stdlib): `bad_coding2.py` (U+FEFF), `badsyntax_3131.py` (`€`; rs `ERROR
    at 2:1`).
  - Untested: unparenthesized lambda in an f-string field; U+FFFD counts (`errors="replace"` vs
    `from_utf8_lossy`, columns only [inferred]); `pad_continuations` on PEP 701 nested
    same-quote f-strings.
- M4 also:
  - Implement `py_param_defaults(source, qualname)` (caller `_append_is_backward_compatible`), not covered by S6: pre-order DFS with the enclosing
    ClassDef/FunctionDef names, FIRST qualname match wins (the symbol map takes the last); positional
    (posonly + args) `i >= len(positional) - len(defaults)`, kwonly `kw_default is not None`,
    vararg/kwarg excluded; `None` only on SyntaxError (NUL included in 3.12, seen). tree-sitter:
    `default_parameter`/`typed_default_parameter` True, `identifier`/`typed_parameter` False,
    splats and separators skipped (same result: CPython forbids a non-default after a default).
  - `parse_for_outline` also uses `_parse_python` and feeds `render_outline`,
    `render_unfold`, `render_available_symbols`: same results, order included.
  - Stack: the recursive collector needs 4–6 MiB (`S6_STACK_MB=4`: `thread '<unknown>' (9536) has
    overflowed its stack`, abort; 6 MiB ok); tokio workers get 2 MiB. Make `Collector::visit`,
    `single_target`, `del_target` iterative, or run them on a >= 64 MiB thread. Already
    iterative: parse, `py3_reject`, the `:=` scan, `end_line`, `first_error`.
  - One `Parser` per thread (`parse` takes `&mut self`); files are independent.
  - Rules pinned to 3.12; 3.14 adds PEP 758 `except A, B:` and t-strings.
- Rerun (Git Bash in `spikes/s6`; `SC` = the corpus root, `PKG` = its package dir name):
  `cargo build --release`; `python -B dump_py.py "$SC" py.json "$PKG" --repeat 10`;
  `./target/release/s6.exe "$SC" rs.json "$PKG" --repeat 10`;
  `python -B compare.py py.json rs.json "$SC"` (exit 0 at >= 99%). Off the corpus root
  `dump_py.py` needs `--pkg "$SC/$PKG"`; a cp874 console needs
  `sys.stdout.reconfigure(encoding="utf-8", errors="replace")`; ast's `SyntaxWarning: invalid
  escape sequence '\P'` is harmless.

## S7 ConPTY terminal
- PASS: `portable-pty = "0.9.0"` + `vt100 = "0.18.1"` (default features) back `!terminal` (M8) under 4 rules. Shell `pwsh.exe` 7.6.4, 30x120, scrollback 400.
  Harness `spikes/s7/src/main.rs` (throwaway); 2 unit tests passed.
- Rules (M8):
  1. `SetConsoleCtrlHandler(None, 0)` once before the first spawn: the process inherits the
     CTRL+C-ignore flag (PEB ConsoleFlags bit 0) from an ancestor, also in a windowless build.
     Without it Ctrl+C fails on both hosts (ping replies still at +6039 ms, no banner).
  2. Answer conpty's startup `ESC[6n` with `ESC[<row>;<col>R` (vt100 never answers DSR). Without
     it no prompt ever appears and `ClosePseudoConsole` blocks (> 4 min seen).
  3. One `KILL_ON_JOB_CLOSE` job holds the shell AND the PTY host (`openpty()` starts
     `conhost.exe`/`OpenConsole.exe` as our direct child). Spawner killed with the shell-only job:
     inbox conhost survives (`survivors=["conhost.exe:38660"]`); shell + host: all gone 65 ms.
     A job covering the whole bot would include the host automatically [inferred, untested].
  4. Bounded close: drop the writer, drop the master on a thread, `TerminateProcess` the host
     after 5 s; the reader keeps draining, join it after `Ok(0)`, drop the job last.
- Ctrl+C = raw `0x03` once rule 1 holds (no `GenerateConsoleCtrlEvent` attach sequence): prompt back in 12–30 ms for `ping -t` (5 repeats, both hosts),
  `Start-Sleep`, a PS loop; 0 replies after the prompt.
- Thai: text exact on both hosts (output, `contents()`, raw UTF-8, typed echo/backspace/insert,
  1-byte replay). Cursor columns diverge: the host counts 1 column per code point, Mn marks
  included (`host_cursor_left=50`, vt100 33), so output placed after Thai lands wrong
  (`first_divergence_cp=52 expected=U+005A got=U+0063`). Fix: `HostWidth` remap below (Thai
  marks become width-1 PUA U+E100+k before vt100, `unmap` on render); every check then passes.
  alacritty_terminal/termwiz not needed.
- Code page: owner's profile gives `cp=65001`; `-NoProfile` gives `cp=874` and raw UTF-8 output
  turns to mojibake (`เธเนเธณ`). Native UTF-8 programs need code page 65001.
- Lifecycle: shell `exit` gives no reader EOF and the host stays alive, so poll
  `child.try_wait()`, then close (4–5 ms). Resize: `parser.set_size` first, then
  `master.resize` (conpty repaints right after). Kill via job: members gone 65–69 ms.
- Host = DLL search order (`portable-pty src/win/psuedocon.rs:45-60`): any `conpty.dll` on PATH
  wins (WezTerm's here, host OpenConsole, startup `ESC[?9001h ESC[?1004h ESC[6n`); else kernel32
  conpty with inbox `conhost.exe` 10.0.22621.1. M8 picks one deliberately (untested): ship
  `conpty.dll` + `OpenConsole.exe` next to the exe, or `SetDefaultDllDirectories(
  LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)`. OpenConsole exits by
  itself when the spawner dies, inbox conhost does not; inbox repaints on every resize. Ignoring
  `?9001h`/`?1004h` and sending plain bytes works.
- Windowless (`windows_subsystem = "windows"`) build spawns fine (no `0xc0000142`, std handles
  0x0); no extra console setup is needed with portable-pty.
- Gotchas:
  - portable-pty 0.9.0 inverts the `TerminateProcess` check (`src/win/mod.rs:45`, `:74`): a
    successful kill returns `Err(Os { code: 6, ..., message: "The handle is invalid." })`. Ignore
    it and confirm with `try_wait`, or kill through the job.
  - No conpty support is a panic, not an `Err`: `"this system does not support conpty.  Windows
    10 October 2018 or newer is required"` (`psuedocon.rs:48-49`). Other strings: `failed to
    create psuedo console: HRESULT {}`, `writer already taken` (second `take_writer`).
  - vt100 0.18.1: sizes are `NonZeroU16`; a width-0 char at column 0 is dropped
    (`screen.rs:875`); cell content capped at 22 bytes (`cell.rs:4,58`). The remap avoids both.
  - Several terminals: find the host pid by diffing direct-child hosts around `openpty`,
    serialized behind a mutex (ponytail: global lock; upgrade: read the host from the `HPCON`,
    undocumented).
  - Remap ceiling: real output with U+E131, U+E134–E13A or U+E147–E14E unmaps to Thai marks
    (upgrade: full host-width table for all Mn scripts, untested).
  - pwsh prints `A new PowerShell stable release is available`; `POWERSHELL_UPDATECHECK=Off` in
    the child env should hide it (untested).
- Settings reference: shell `TERMINAL_SHELL` env, else `pwsh.exe`, else `powershell.exe`;
  `TERMINAL_ROWS` 30 (10-100), `TERMINAL_COLS` 120 (40-300), `TERMINAL_VIEW_LINES` 28,
  `TERMINAL_VIEW_CHARS` 1800, `TERMINAL_SCROLLBACK_LINES` 400, `TERMINAL_UPDATE_INTERVAL_S` 1.0 (min 1.0);
  line send = text, 0.05 s, carriage return; the job holds the shell only (same conhost leak [inferred]).
- Not tested: other Mn scripts, wide CJK, emoji/ZWJ, `powershell.exe` fallback, alternate screen
  (vim, less), mouse modes, vt100 scrollback paging, high throughput, several terminals.
- M8 copy source: `is_thai_mark`, `HostWidth`, `unmap` verbatim and tested
  (`host_width_round_trips_at_every_split` splits at every byte; `non_marks_untouched`; removing
  the mark rewrite fails with `a zero-width char survived, cut=0`) — port both tests. The DSR
  callback and reader loop are condensed from the harness, not compiled as shown.

```rust
fn is_thai_mark(cp: u32) -> bool {
    cp == 0x0E31 || (0x0E34..=0x0E3A).contains(&cp) || (0x0E47..=0x0E4E).contains(&cp)
}

/// Thai Mn marks -> width-1 PUA U+E100+k before vt100 (same 3-byte UTF-8: E0 B8|B9 xx -> EE 84|85 xx).
#[derive(Default)]
struct HostWidth {
    carry: Vec<u8>,
}

impl HostWidth {
    fn feed(&mut self, input: &[u8]) -> Vec<u8> {
        let mut b = std::mem::take(&mut self.carry);
        b.extend_from_slice(input);
        let keep = match b.as_slice() {
            [.., 0xE0] => 1,
            [.., 0xE0, 0xB8 | 0xB9] => 2,
            _ => 0,
        };
        self.carry = b.split_off(b.len() - keep); // a mark split across reads waits for its tail
        let mut i = 0;
        while i + 2 < b.len() {
            if b[i] == 0xE0 && matches!(b[i + 1], 0xB8 | 0xB9) {
                let cp = if b[i + 1] == 0xB8 { 0x0E00 } else { 0x0E40 } + (b[i + 2] & 0x3F) as u32;
                if is_thai_mark(cp) {
                    b[i] = 0xEE;
                    b[i + 1] -= 0x34;
                }
                i += 3;
            } else {
                i += 1;
            }
        }
        b
    }
}

/// Apply to every string leaving the parser: rows, contents(), cells, scrollback.
fn unmap(s: &str) -> String {
    s.chars()
        .map(|c| match (c as u32).checked_sub(0xD300) {
            Some(cp) if (0xE100..0xE180).contains(&(c as u32)) && is_thai_mark(cp) => char::from_u32(cp).unwrap_or(c),
            _ => c,
        })
        .collect()
}

// Rule 2: count DSR requests in a vt100 callback, reply after process() with the parser lock released.
#[derive(Default)]
struct Cb { dsr_requests: usize }
impl vt100::Callbacks for Cb {
    fn unhandled_csi(&mut self, _: &mut vt100::Screen, i1: Option<u8>, _: Option<u8>, params: &[&[u16]], c: char) {
        if c == 'n' && i1.is_none() && params.first().and_then(|p| p.first()) == Some(&6) {
            self.dsr_requests += 1;
        }
    }
}
// reader loop: p.process(&hw.feed(&buf[..n])); while answered < p.callbacks().dsr_requests {
//     let (r, c) = p.screen().cursor_position(); replies += &format!("\x1b[{};{}R", r + 1, c + 1); answered += 1; }
// then write `replies` through the writer; `Ok(0)` from read() comes only after the master drops.
```

- Rerun (while `spikes/s7` exists): `cargo build && cargo test`; `s7 <all|ctrlc|thai|life|dsr>
  [--clear-ctrlc-ignore] [--noprofile] [--no-dsr-reply] [--job|--job-host] [--host-width]
  [--shell <exe>]`; inbox host: drop the WezTerm dir from PATH for the run. Output lines
  `RESULT <check> PASS|FAIL k=v ...`.

## S8 agy → OpenAI-compatible API provider (OmniRoute source study, 2026-10-27)

Finding: no reverse engineering of agy.exe needed. OmniRoute (clone: `spikes/OmniRoute-ci`,
fork `cheaper-inference/OmniRoute` of `diegosouzapw/OmniRoute`) ships the whole protocol in
TS: a Next.js gateway serving OpenAI-compatible `/v1/chat/completions` that dispatches to a
Code Assist executor (`open-sse/executors/antigravity.ts`) — same idea as this repo's cc-api
but server-side. agy = Antigravity CLI, authenticates with the SAME Google consumer-OAuth
client as the Antigravity IDE (client_id byte-identical, per OmniRoute comment).

Protocol:
- Token file `~/.gemini/antigravity-cli/antigravity-oauth-token`:
  `{token:{access_token, token_type:"Bearer", refresh_token, expiry:<ISO8601>}, auth_method:"consumer", id_token}`.
  Parser reference: `src/lib/oauth/utils/agyAuthImport.ts`.
- Refresh: POST `https://oauth2.googleapis.com/token`, form
  `grant_type=refresh_token&refresh_token&client_id&client_secret`
  (`open-sse/services/tokenRefresh/providers/google.ts`).
- OAuth config `src/lib/oauth/constants/oauth.ts` (`AGY_CONFIG`/`ANTIGRAVITY_CONFIG`):
  client id via `resolvePublicCred("antigravity_id"/"antigravity_alt")`, scopes
  cloud-platform, userinfo.email, userinfo.profile, cclog, experimentsandconfigs
  (NO openid — openid+PKCE hangs in `firstparty/nativeapp` consent).
- Bootstrap projectId: POST `https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist`
  then `:onboardUser` when missing (`open-sse/services/antigravityProjectBootstrap.ts`).
  Google no longer auto-creates projects for standard tier → typed 422 GCP_PROJECT_REQUIRED.
- Chat: POST `https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse`
  (fallback `https://cloudcode-pa.googleapis.com`; `open-sse/config/antigravityUpstream.ts`)
  with envelope `{project, model, userAgent:"antigravity", requestType:"agent",
  requestId:<uuid>, request:<Gemini GenerateContentRequest>, enabledCreditTypes?}`
  (`open-sse/executors/antigravity.ts:159`). Headers: Bearer + `User-Agent` per client
  profile (cli vs ide; `open-sse/services/antigravityHeaders.ts`,
  `antigravityClientProfile.ts`), `Accept: text/event-stream`; scrub proxy/fingerprint
  headers. Always the streaming endpoint (non-streaming 400s upstream for some models;
  SSE→JSON conversion for non-streaming clients happens in chatCore).
- Translation: OpenAI chat → Gemini request `open-sse/translator/request/openai-to-gemini/`,
  response SSE → OpenAI chunks `open-sse/translator/antigravity-to-openai.ts` +
  `executors/antigravity/sseCollect.ts` / `streamingPassthrough.ts`.
- Ops extras (optional to port): 429 classify/decide + same-account transport retry
  (`antigravity429Engine.ts`, `sse/services/sameAccountTransportRetry.ts`), account fallback
  (`accountFallback.ts`), GOOGLE_ONE_AI credits retry (`antigravityCredits.ts`), model
  alias/fallback chain (`antigravityModelAliases.ts`, `proFallbackChain.ts`), cloud-code
  thinking strip (`cloudCodeThinking.ts`), output cap (`antigravityOutputCap.ts`).

Machine facts: `agy.exe` = `%LOCALAPPDATA%\agy\bin\agy.exe` (PE32+ ~207 MB console app,
updater keeps a `.old` beside it); data dir `~/.gemini/antigravity-cli/` (token file,
settings.json, conversations/, cli.log). npm `@google/gemini-cli` not installed here; OmniRoute
has no separate gemini-CLI executor — the antigravity Code Assist executor IS the provider
path for this CLI family.

Recommendation: an `agy-api` twin of cc-api is feasible without touching agy.exe: import +
refresh the token, bootstrap the project id once, serve `POST /v1/chat/completions`
translating OpenAI→Gemini and piping SSE back. Port effort concentrates in the translator +
envelope builder; auth/refresh is ~100 lines.

Leftovers: clones kept under `spikes/` (gitignored): `OmniRoute-ci` (the studied fork) and
`OmniRoute` (diegosouzapw upstream, ~990 MB, redundant — safe to delete). During study one
command echoed the token file's values once (node `require()` SyntaxError prints source;
should have used `JSON.parse(readFileSync())`); values were not written anywhere or reused —
`agy` re-login rotates them if the owner wants.

## S9 Antigravity IDE `/goal` RE study (2026-10-27)

Finding: `Antigravity.exe` (`%LOCALAPPDATA%\Programs\antigravity`) is only an Electron
launcher/updater (asar: `ideInstall`, `updater`, `tray`) - no agent logic. The agent lives in
**Antigravity IDE** (`%LOCALAPPDATA%\Programs\Antigravity IDE`, VS Code fork v2.5.5,
`product.json` alias `agy-ide`): workbench bundle `resources/app/out/vs/workbench/workbench.desktop.main.js`
(29 MB) + Go language server `extensions/antigravity/bin/language_server_windows_x64.exe`
(135 MB, internal name `third_party/jetski/cortex`). `rg -a -o` string slices answer everything;
no decompilation needed.

Protocol (all **seen** in the binaries):
- `/goal` = a SYSTEM slash command the LS serves over `getSlashCommands`; the UI renders `/name`
  for `type===SYSTEM` (skills render `@name`) with `modelFacingText:"/goal"`. LS system prompt:
  "Slash commands are user-facing shortcuts in the chat UI (e.g., typing `/goal` or `/schedule`)"
  + a rule to recommend them in replies.
- State: proto `exa.cortex_pb.GoalState { goal_text=1, plan_goal=3, coding_plan_goal=4, state=5
  enum, started_at, start_step_index, continuation_count }`; enum values seen: `GOAL_COMPLETE`,
  `GOAL_CANCELLED` (in-progress implied). No `goal.md`/state file found - persistence sits in the
  LS conversation state (**inferred**).
- Per turn: `cortex/accumulator/goal_accumulator.go` (`processGoalSteps`) re-injects the goal
  under the heading `# Primary Goal`.
- Stop hook: `cortex/executors/stophooks/goal_stop_hook.go` - when the agent tries to stop with
  the goal incomplete it injects the sentinel "You are still working toward the user's goal. Do
  not stop until the task is fully complete." and continues (`continuation_count++`); the
  workbench titles those steps "Goal Verification" (`case"goal_stop"`) and renders a Goal card
  (label `Goal`, body = task text).
- Unknown: the full verification prompt text, the complete state enum, argument parsing details.

`!goal` command (design A, owner gate 2026-10-27) = show/set/clear on the existing
`bot::goal` store ([goal](goal.md)). The `goal_stop` half was **not** built then; it is the loop
below (owner 2026-10-28, option A).

## S9b Antigravity IDE `/goal` loop, second pass (2026-10-28)

Target: `%LOCALAPPDATA%\Programs\Antigravity IDE` (`product.json` `1.1.3`, VS Code
`1.104.0`; the build of 2026-08-13). Agent core:
`resources/app/extensions/antigravity/bin/language_server_windows_x64.exe` (135,647,744 B,
sha256 `2f44b0a25eb4630afc1a2817363ef453d51a72c94bbdaa6aad8ba00e8d7aa0e1`, PE x86_64, Go
buildinfo `go1.28-20260721-RC00 cl/951519500 +3ebc191975 X:boringcrypto,simd,mapsplitgroup`).
UI: `resources/app/out/vs/workbench/workbench.desktop.main.js` and `out/jetskiAgent/main.js`.
Tooling: `rea open_binary` + `rea inspect_go_binary` worked; `rea search_strings` needs a native
provider (Ghidra/IDA/kuna) and none is configured on this machine, so the strings below are
`rg -a -o` byte slices of the same file.

Seen:
- Slash-command description: `Run until the specified goal is completely finished.`
- Injected goal prompt: "The user has marked this task with /goal, indicating that this task is
  intended to run for a long time without user input, e.g. overnight. You should be extra
  thorough and only stop when you are confident the goal has been completely fulfilled. The
  system will force you to continue execution, prompting you to audit your work until completion.
  Once complete, include <marker> in your response. If the user explicitly asked to stop or cancel
  this goal, include <marker> in your response to cancel the goal." with
  `<!-- GOAL_COMPLETE -->` / `<!-- GOAL_CANCELLED -->` for the two placeholders.
- Stop hook `third_party/jetski/cortex/executors/stophooks/goal_stop_hook.go`; log lines
  `Stop hook blocked termination: %s` and `stop hook blocked termination due to reason: %s`;
  the injected sentinel: `You are still working toward the user's goal. Do not stop until the
  task is fully complete.`
- Per-turn re-injection by `third_party/jetski/cortex/accumulator/goal_accumulator.go`, heading
  `# Primary Goal`.
- `GoalState` proto fields: `goal_text`, `plan_goal`, `coding_plan_goal`, `state`, `started_at`,
  `start_step_index`, `continuation_count`; state enum shows `GOAL_COMPLETE` and `GOAL_CANCELLED`
  (in-progress implied).
- Continuation caps exist in the LS config proto: `continuation_call_count`,
  `max_nominal_continuations`, `max_error_continuations`, `max_stop_hook_continuations`. Their
  values are **unknown** (set in code, not strings) - do not copy a number from here.
- Workbench step title: `case"goal_stop": return "Goal Verification"` (also `idle_no_message` →
  `Idle Guard Warning`). Hook kinds seen: `pre_invocation_hook`, `post_invocation_hook`.
- Model guidance: `Recommend this when the user wants to run a long-running task (e.g.,
  overnight) and wants the agent to be extra thorough and not stop until the goal is fully
  achieved.` and the goal-mode rule `4. Before you finish, run any **existing** related tests in
  the repository besides your newly created tests ...`.

Inferred (not seen): the hook fires when the model tries to end its turn, reads the turn text for
the two markers, and blocks termination while the goal is in progress; asking the owner a question
does not release the goal.

Port (owner 2026-10-28, option A): `bot::goal` loop - `loop_on`/`continuations`/`loop_cap` on the
goal row, `GOAL_START_PROMPT` sent on confirm, `GOAL_LOOP_PROMPT` per chained turn, cap from
`SAENGHARNESS_GOAL_CONTINUATIONS` (default 30), pause on a gate/ask. No `<!-- GOAL_COMPLETE -->`
marker: the bot has a stronger signal - every acceptance item met (`Goal::complete`), which the
resolver already settles to `done` ([goal](goal.md)).

## Lightpanda over CDP (2026-11-01, owner request)

Question: can the `browser` tool drive Lightpanda (AGPL-3.0, headless, no rendering) as an opt-in
transport? Setup: WSL2 `Ubuntu-24.04`, nightly `1.1.0-nightly.11471+cebb8d51e` (sha256
`49c84433...e5c76f`, 77 MB) from `releases/download/nightly/lightpanda-x86_64-linux` into
`~/.local/bin/lightpanda`; `LIGHTPANDA_DISABLE_TELEMETRY=true`; `lightpanda serve --host 127.0.0.1
--port 9339` started as a background job; Windows reached it on `127.0.0.1` directly (WSL2
localhost forwarding), Python `websockets` as the client. Server stopped after (`pkill -x lightpanda`).

- Start: `wsl.exe -d Ubuntu-24.04 -e lightpanda` fails (`execvpe(lightpanda) failed`: a non-login
  exec has no `~/.local/bin` in PATH). Working: `wsl.exe -d Ubuntu-24.04 --cd ~ -e
  .local/bin/lightpanda serve ...` (relative to `~`, no shell). Env reaches WSL only through
  `WSLENV` (`LIGHTPANDA_DISABLE_TELEMETRY`). The server stays up after the reply and killing the
  `wsl.exe` child ends it (no process left, checked with `pgrep`).
- Port trap: `127.0.0.1:9222` on this host is the owner's Chrome (`DevToolsActivePort`), so a first
  run read Chrome's 404/403 and looked like a Lightpanda bug. Use another port (default 9339).
- Endpoints: `/json/version` -> `{"Browser": "Lightpanda/1.0", "Protocol-Version": "1.3",
  "webSocketDebuggerUrl": "ws://127.0.0.1:<port>/"}`, keep-alive (a reader must not wait for EOF).
  `/json`, `/json/list` -> 404. The browser websocket is `ws://127.0.0.1:<port>/`; a `--host 0.0.0.0`
  server rejects other Host headers (`--advertise-host`), loopback is fine.
- Works as our tool calls it (real `https://example.com`, `httpbin.org/forms/post`):
  `Target.createTarget` (`FID-0000000001`), `Target.attachToTarget{flatten}` (`SID-1`),
  `Page.enable`, `Page.navigate` (+ `Page.loadEventFired` event, 0.06 s), `Target.getTargetInfo` /
  `getTargets` (url + title), `Accessibility.getFullAXTree` (17 nodes; `RootWebArea "Example Domain"`,
  `link "Learn more"`, `backendDOMNodeId`; ignored nodes flagged), `DOM.enable/getDocument/
  querySelector/resolveNode`, `Runtime.callFunctionOn` (the centre script: x 37.5 y 157.5 w 5, a
  fake layout), `Runtime.evaluate` (+ `awaitPromise`), `Input.dispatchMouseEvent` (press/release
  at a point DID follow the link: `location.href` -> `https://www.iana.org/help/example-domains`),
  `Input.insertText` (field value `Alice`), `Input.dispatchKeyEvent` Enter (submitted the form:
  `https://httpbin.org/post`), `Page.reload`, `Target.closeTarget`, `Browser.setDownloadBehavior` (`{}`).
- Partial: `Page.captureScreenshot` returns a real 1920x1080 PNG (59 KB, text readable by OCR) - not
  a blank, so `screenshot` stays allowed. `Page.handleJavaScriptDialog` -> error `No dialog is
  showing`; `alert()` is not blocking (no dialog events seen), harmless. The `mouseWheel` event returns `{}` (effect on scroll
  position unmeasured).
- Broken: downloads. `Browser.setDownloadBehavior{allowAndName}` is accepted but a
  `Content-Disposition: attachment` response produced no `Browser.downloadWillBegin` event (events
  seen: frame/target only). The file DID land in the folder as `<guid>` (`ls /tmp/dl` showed one
  uuid-named file), but with no `downloadWillBegin` / `downloadProgress` the tool gets neither the
  suggested name nor the completion, so its wait would time out. `download` is refused. `click_at` takes viewport points from real layout; Lightpanda's boxes are synthetic
  (a 5 px wide link), so the tool refuses `click_at` and tells the model to use `click {uid}`.
- Not covered: logins (empty profile, the owner's cookies are in Chrome), heavy SPA pages, `--cookie`.

## Swap a running exe on Windows (2026-11-09, owner gate A: drain-then-swap install)
- Question: can install replace `saengharness.exe` while it runs, without killing it?
- Run (`spikes/exe-swap`, a copy of `PING.EXE` running 15-20 s, Git Bash + pwsh 7):
  - overwrite the running image: `cp: cannot create regular file 'p.exe': Device or resource busy`
    (= `os error 32`, what `replace_exe` retries today).
  - rename the running image `p.exe` -> `p.old.exe`: ok; process keeps running.
  - copy a new exe to `p.exe` and run it while the old one runs: ok.
  - delete `p.old.exe` while its process runs: refused (file stays); after exit: deleted.
  - `Get-Process` `.Path` of the running process after the rename still reads the OLD path
    (`...\p.exe`): a path match (install `stop`) finds a renamed bot by its old name.
- Result: swap by rename works; only the delete of the old image waits for its exit.
  Recommendation: install writes `saengharness.exe.new`; the bot at drain time renames
  `saengharness.exe` -> `saengharness.exe.old`, `.new` -> `saengharness.exe`, spawns the successor;
  the successor deletes `.old` at boot (best effort, after `--wait-pid`).

## Moli over CDP (2026-11-14, owner gate A)

Question: can the `browser` tool drive Moli (github.com/lexmount/moli, Rust headless browser, Apache-2.0/MIT, own kernel: V8 + Stylo + Taffy, not Chromium) as a lighter transport than Lightpanda? Setup: release `v1.1.24`, `moli-x86_64-pc-windows-msvc.zip` (45 MB, sha256 `e57f7605...94b4f3b0` = the release asset digest), native Windows `moli.exe`, no WSL; `moli.exe serve --layout --host 127.0.0.1 --port 9340`; Python `websockets` 13.1 sending the exact CDP calls of `crates/harness/src/tools/browser.rs` against a local test page + 4 real sites. Scripts were throwaway (`spikes/moli/probe*.py`).

- Start: `serve` ready in 41 ms (port answers `/json/version`); RSS 149 MB after the run. Default port is 9222 = the owner's Chrome: always pass `--port` (spike used 9340; Lightpanda owns 9339).
- Endpoints: `/json/version` -> `{"Browser": "Chrome/156.0.8078.74", "Moli-Version": "1.1.24", "webSocketDebuggerUrl": "ws://127.0.0.1:<port>/devtools/browser/<uuid>"}`; `/json/list` works (one `about:blank` page). It claims to be Chrome: tell it apart by the `Moli-Version` key (the Lightpanda probe matches the `Lightpanda` name).
- All 17 actions work on the tool's CDP path (`Target.*`, `Page.enable/navigate/reload/loadEventFired`, `Accessibility.getFullAXTree`, `DOM.resolveNode`, `Runtime.callFunctionOn/evaluate{awaitPromise}`, `Input.dispatchMouseEvent/insertText/dispatchKeyEvent`, `Page.captureScreenshot`, `Browser.setDownloadBehavior`):
  - pages, open (0.02 s local), navigate, refresh, close, eval (awaited promise 42), select_option (value `b`).
  - snapshot: 24 AX nodes, roles/names right (`link "Go two"`, `textbox "Name"`, `combobox "Fruit"`), `backendDOMNodeId` resolves.
  - click/hover/type through `CENTRE_JS` + real mouse events: real layout boxes (button 73.8x21), link click navigated to `/two`, `onmouseover` fired, `insertText` set `Alice`.
  - click_at: viewport point (460,320) hit the absolutely placed button, `event.isTrusted` = true (Lightpanda refuses `click_at`).
  - press: Enter in the field submitted the form (`/sent?name=Bob`).
  - scroll: `mouseWheel` deltaY 600 -> `scrollY` 0 -> 600.
  - screenshot: real 1920x1080 PNG (19 KB).
  - download: `downloadWillBegin` (`suggestedFilename` `spike.txt`) + `downloadProgress completed`; the file lands as `<guid>` like Chrome `allowAndName` (Lightpanda: no events, refused).
  - dialog: `confirm()` from a real click and `alert()` from `eval` raise `Page.javascriptDialogOpening` while the call is pending; `handleJavaScriptDialog{accept}` (as `State` does in its reply loop) -> `window.r` true, the eval returns.
- Gotcha: `document.body.innerText` is stale: a node appended after load (sync or by timer) shows in `textContent` but not in `innerText`. The tool's text `wait_for` (`browser.rs` ~703) and the bsk text poll (~1800) read `innerText`, so a **text** `wait_for` would time out on Moli for late content; selector waits work. Fix if adopted: the text check also reads `textContent`.
- Real web (AX nodes / body text / load): example.com 22 / 917 chars / 0.21 s; news.ycombinator.com 1220 / 4269 / 1.21 s; github.com/lexmount/moli 3470 / 16178 / 2.41 s; wikipedia.org 1554 / 2017 / 0.44 s.
- `moli fetch --dump markdown https://example.com` prints the page as Markdown (one-shot, no server).
- Telemetry: none found (no `telemetry` string, no lexmount URL in the binary); the network itself was not watched.
- Not covered: logins (empty profile; the owner's cookies stay in Chrome), anti-bot/challenge pages, long sessions, memory over many pages, iframes, file upload.
- Result: Moli passes every action the tool has (Lightpanda: 15 of 17), runs natively on Windows, and its release assets carry sha256 digests, so the pinned `!browser install` flow fits. Recommendation: replace Lightpanda as the `--lite` engine (`transport = "moli"`, opt-in, never in `auto`), with the `innerText` fallback above; keep Chrome (bsk/cdp) for logged-in work.
- Decision (owner gate B, 2026-11-14): implemented as opt-in `transport = "moli"`, `--lite` = Moli, Lightpanda kept selectable; textContent fix shipped; owner 2026-11-14: `headless_first` makes Moli the default start of `auto`, `switch` moves to Chrome: [browser](browser.md#moli-headless-first---lite-2026-11-14).

## agent-desktop on cua-driver (2026-11-15, owner request; result: gate A)

Question: which logic of `vercel-labs/agent-desktop` (Rust desktop automation for agents, @ `8ffecc1`, ~379k lines; clone in `spikes/agent-desktop`) is worth porting into `computer_use` ([computer](computer.md)), which wraps cua-driver 0.21.0.

- agent-desktop works on the accessibility tree (`snapshot` refs `@e1`, re-resolved per action); its coordinate input needs `--headed` (real cursor + focus). cua delivers input in the background, so the wrapper stays on cua.
- Probes (`spikes/cua/ad_measure.py`, `ad_settle.py`, `ad_verify.py`; counts/timings/field names only, never UI text): Taskmgr 47 elements, LINE 164 (19.7k chars rendered), Explorer 375-504, Chrome 45 + `capture_coverage.browser_chrome = not_observable_in_window_scope`, Discord 0-1763 (0 + `degraded: ax_tree_empty` + `escalation.recommended = px` while not settled), Bitwarden 6, wezterm 5. `elements_complete` is false on every app.
- Bugs found in our wrapper: frontmost = LOWEST `z_index` (cua: higher = front; wrapper picked `TextInputHost.exe` z=1 while Discord z=10 was in front); no hidden-window filter (`TextInputHost.exe` DWM cloaked=2 full screen, Program Manager `WS_EX_TOOLWINDOW`, both in cua's `on_screen_only` list); cua's degraded/coverage fields dropped (the model saw `elements=0`).
- `get_window_state query=`: case-insensitive label/value match + ancestors, indices preserved, 0.25-0.67 s, makes a new full snapshot (a click by an index outside the projection works with its id).
- `verify_state`: `label_contains` case-insensitive; found 0.47-1.95 s; not found = waits the whole `timeout_ms`, then `unknown` / `observation_unavailable` (absence is never proven; `exists: false` rejected); `timeout_ms` > 10000 = `isError`.
- `launch_app`: `SW_SHOWNOACTIVATE`; reply `{pid, running, windows[]}` (charmap 1.5 s, Store Notepad 5 s, window listed both times); `whoami.exe` (exits at once) still `running: true`, `windows: []`.
- Done (owner gate A): CU1-CU7 in [computer](computer.md#agent-desktop-ideas-owner-2026-11-15-gate-a). Not done: per-action ref re-resolution, menu/dialog surfaces, skeleton/drill, interactive-only filter (cua sends no action list), cursor overlay, sessions/trace, sandbox, headed mode.

## Relax instead of cargo/rustc (2026-11-17, owner request; result: gate C, not used)

Question: can `relax` (makepad/relax 0.1.0, experimental Rust JIT; source was dropped in `vendors/relax`, moved out to `C:\1\_Rust\relax`, not committed) replace `cargo`/`rustc` here, or front them with cargo as fallback.

- Prebuilt `target/release/relax.exe` (54 MB); upstream README: Windows untested, release builds must use `cargo build --release`, no rustc safety guarantee, `relax check` not faster than `cargo check`.
- `relax check common` (workspace root, 16 s): fails in `libsqlite3_sys`, `aws_lc_rs` (425 errors), `rusqlite`; relax labels each "most likely a Relax divergence".
- `relax check common --allow-c` (6 s): `E0463 can't find crate for core` in `foldhash`, `itoa`; `tree-sitter` needs cargo + the C compiler.
- `relax test xtask`: returns in 0.1 s, runs no test. `--manifest-path`: "not supported by Relax's resolver".
- Works: `relax test t.rs` on a standalone file (2 `#[test]`, one failing on purpose): 0.33 s total, correct `left: 2 right: 3`, `t.rs:3:22`, JSON backtrace.
- Gate and install need cargo regardless: `cargo llvm-cov` (80 % coverage), rustfmt, `cargo test`, release build embedding config.
- Result (owner gate C): not used anywhere (no wrapper, no xtask, no gate/backend hook). A fronting wrapper would fail on every workspace crate and fall back, adding >= 16 s per call. Revisit only when relax builds sqlite/aws-lc on Windows.

## ChatGPT (Subscription) prompt cache (2026-11-20, owner request; result: inconclusive, no code change)

Question: the Anvil provider `ChatGPT (Subscription)` bills far more fresh input than the same
harness bills on other backends (`gpt-6.2-sol` 35k fresh tokens per model call vs 2-3k) - is a cache
write missing, as it once was for `Claude (Subscription)`?

- Prod numbers (`bot.db` `turn_usage`, 2026-11-19 15:09 - 2026-11-20 11:29): `gpt-6.2-sol` 43 turns,
  35,229,285 prompt tokens, **55 % cached**, 15,838,821 fresh, 456 calls = **34.7k fresh/call**;
  `deepseek-v4.1-flash` 97 % (3.2k/call), `claude-opus-5-5` over cc 100 % (2/call). Hits arrive in
  4096/8192-token blocks (8192, 16384, 24576, 49664 ...).
- The route already does the client-side part: `prompt_cache_key = saengharness-thread-<channel>`
  (`request.rs`), `store:false`, and upstream `input_tokens_details.cached_tokens` forwarded into
  `prompt_tokens_details.cached_tokens` (`stream.rs:30`).
- No server-side knobs: `store:true` -> 400 `Store must be set to false`; `prompt_cache_retention`
  and `cache_control` -> 400 `Unsupported parameter`. So there is no `previous_response_id` path.
- Reasoning items exist and replay is legal: with `include:["reasoning.encrypted_content"]` the
  endpoint returns a reasoning item (2.8-5.6 kB `encrypted_content`) only when the model actually
  reasons (effort `high` + a task that needs thinking); a trivial tool call returns `[function_call]`
  only. Replaying `{type:reasoning,id,summary,encrypted_content}` before the `function_call` is
  accepted (200), but probe 7 measured 0 cached with and without it - no cache benefit.
- Transport matters for the instrument: over HTTP/1.1 (node `fetch`, python `urllib`) an identical
  body 20 s - 5 min apart never reported a hit (5k-43k prompts, thread/uuid/no key, 40 tools, and
  through the bot's own `/chatgpt/v1` route: `prompt_tokens_details` absent). Over one kept-alive
  HTTP/2 session (`node:http2`, the bot's headers) three identical 7k bodies gave 0, 0, **96.6 %**,
  and a rerun of the same trio gave 0, 0, 0; a prefix plus one extra user message or a replayed
  `function_call` round gave 0. Population is warm-up/lazy and flaky, so one seed+replay pair proves
  nothing.
- Probes (throwaway, `spikes/codex_cache_probe{,2..8}.mjs`): `--sleep`, `--effort`, `--include`,
  `--verbatim`, `--rounds`, `--steps`; each prints `input`/`cached`/`kinds` per call.
- Conclusion: no missing write is provable from the client side; 55 % is what the backend gives this
  shape. To settle it, record `input_tokens_details.cache_write_tokens` (plus
  `cache_write_tokens_details.ttl_30m_tokens`/`ttl_12h_tokens`, which the route drops today) on real
  turns - synthetic probes cannot.
- Owner gate A (2026-11-20): the instrument is in. `stream::usage_of` now forwards upstream
  `cache_write_tokens` as `prompt_tokens_details.cache_creation_tokens` (the key `CallUsage::read`
  already bills) plus `cache_write_ttl_{30m,12h}_tokens`, logging INFO `op=chatgpt_api.cache_write`
  when non-zero; a write would show up in `turn_usage.cache_write_5m` and the bot log. Smoke S11.198
  (two `Ping` turns, one thread key, 14.8k input each): `cache_hit 0 / 0`, `cache_write 0 / 0` - the
  backend writes nothing for a short turn, so the question moves to real bot jobs.
- **Update 2026-12-09 (root cause confirmed & fixed, [chatgpt](chatgpt.md)):** live `saengharness.db`
  showed `gpt-6.2-sol` at **15.9 %** cache hit (35/49 calls = `0`, 70.7k fresh/call) with
  `prefix_break = None` and oscillating hits (`82k -> 0 -> 48k -> 0 -> 86k -> 0`), proving replica
  bounce rather than prefix mutation. Two missing sticky-routing pieces caused the bounce:
  (1) `chatgpt_api` sent non-UUID `prompt_cache_key` in body only, omitting the `session_id` header
  and never capturing/echoing server-issued first-write-only `x-codex-turn-state`;
  (2) contrary to the 2026-11-20 note above, WebSocket `wss://chatgpt.com/backend-api/codex/responses`
  (`OpenAI-Beta: responses_websockets=2026-02-06`) **does** accept `previous_response_id` with
  `store: false` and delivers `x-codex-turn-state` inside `codex.response.metadata.headers`.
  Fixed with owner gate approval (A+B: WS primary + HTTP/2 sticky fallback + UUIDv5 per-agent
  `session_id` + `x-codex-turn-state` + `reasoning.encrypted_content` replay); live 4-step smoke
  (`smoke_chatgpt::multi_step_tool_loop_hits_prompt_cache_over_ws_and_http_fallback`, ~20k input)
  hit **91.3% / 91.0% / 92.2%** on steps 2-4 over both WS and HTTP/2 (6/6 hits, 0 drops).

## Deleting a thread's starter message (2026-11-20, owner request: the path message clutters the main channel)
- Question: the main channel opens a thread from the owner's folder-path message
  (`create_thread_from_message`); can that message be deleted without losing the thread?
- Spike: a throwaway `#[ignore]` test in the real test channel posted a message, opened a thread from
  it, deleted the message, waited 1 s and looked the thread up: `GET /channels/{thread}` answers 200
  with `archived=false`.
- Result (confirmed, live): a message-started thread survives deleting its starter message; the
  thread's starter message becomes the usual "original message was deleted" placeholder and the
  thread keeps working (the bot posts into it normally).
- Used by: `dispatch.rs` folder bind deletes the owner's path message after the thread opens
  ([dispatch](dispatch.md)); smoke S11.200.

## Orchestrator M0 (2026-11-25, ROADMAP M0, [orchestrator](orchestrator.md#design-record); result: D8 falls back to the turn-end mode for the full snapshot)
- (a) Snapshot cost, `spikes/snapshot_cost.py <repo> 50` (gitignored; rebuild from this entry:
  50 runs per method, sorted, p95 = item 47). This repo, 4,429 tracked files, Windows, warm OS
  cache, 5 untracked + 1 modified file:
  - A `lead/audit.rs` method (temp index copy, `git add -A`, `git write-tree`): p50 346-354 ms,
    p95 372-394 ms, max 1.4-2.0 s; with one file changing between runs p95 386-932 ms.
  - B `git status --porcelain=v2 -z --untracked-files=all`: p50 118-123 ms, p95 135-156 ms.
  - C = B + `git hash-object -w --stdin-paths` of the dirty set (blobs stored for a restore):
    p50 227 ms, p95 261 ms, max 314 ms.
  - Result (confirmed): A misses the D8 bar (p95 ≤ 300 ms). C meets it and still restores (the
    dirty files' blobs are in the object db; clean tracked files restore from `HEAD`). The plan
    for M3: C before and after each `run_terminal_command` (D8 per-command, method C), A only at
    turn end and background exit as the full cross-check.
- (b) Does `--force-new` or a rollover keep `<session>/agents/`? Read from code (confirmed):
  yes. `cli.rs` `--force-new` only skips loading `<session>/main.json` (`session::file_path`)
  and never deletes; `harness_turn` removes the session dir only for a ping run
  (`fs::remove_dir_all` when `ping`); rollover writes `harness_rollover.json` and starts a fresh
  `main.json`. `!clear` (`clear::remove_session_dir`) deletes the whole dir, agents included, by
  design. No live sessions on this machine held an `agents/` dir to check against.
- (c) Can a child read the parent's `main.json` today? Yes (confirmed by test, unchanged code):
  `tools_files::read_files_statuses` reads a file in another temp dir by absolute path and gets
  its content; `paths::resolve` marks it `within: false` and `read_one` applies only the `.env`,
  ignore (skipped under `--read-allow-all`, on every Anvil turn and inherited by children) and
  10 MB checks. A child's session dir is `<parent session>/agents/<name>/`, so
  `../../main.json` is the owner conversation. M2's `agent_state` class closes it.
- (d) Token cost orchestrator + coder + reviewer vs direct: not measured. No orchestrator role
  exists before M1-M6, and a proxy run of the current `agent` tool would measure a different
  prompt. Moved to the M7 smoke (the 14-step scenario on cheap real profiles logs
  `SAENGHARNESS_USAGE` per child); unblocks when M7 lands.

## agy ACP (2026-12-04)
Design: [agy-acp-backend](designs/agy-acp-backend.md) step 1. Throwaway Python driver (stdin/stdout pipes to `agy acp`, one JSON line per message).
- CLI: `agy --version` = `1.5.24`; `agentInfo` = `{name: "Antigravity ACP Server", version: "1.5.24"}`.
- `initialize` advertises both: `agentCapabilities.loadSession: true` (also a snake-case duplicate `load_session`) and `sessionCapabilities: {resume, close, load, list, additionalDirectories, fork}` (duplicated as `session_capabilities`); `auth: {logout: {}}`; `_meta.antigravity: {tier, systemPrompt: {append}}`; `promptCapabilities: {image: true, audio: false, embeddedContext: true}`. `authMethods` ids: `oauth-personal`, `oauth-business`, `gemini-api-key`, `agent-platform`.
- `session/new {cwd, mcpServers: []}` answered `{"code":-32000,"message":"Authentication required"}`: the CLI on this machine was not signed in. `agy -p "..."` confirmed it: `Waiting for authentication (timeout 60s)...` then `error: authentication failed or timed out`. So no `session/prompt`, no `session/load|resume`, no model list and no update kinds were recorded.
- Recorded: `tests/fixtures/agy_acp/init_auth_required.jsonl` (no personal data in it; the `cwd` was replaced by `C:\work\session`).
- Superseded by the signed-in run below (the unconfirmed list it carried is now confirmed).

### Signed in (2026-12-05, `agy` 1.5.24, after `!agy login`)
Throwaway Node driver (`node -`, scratch dir as cwd, default model, one prompt `Reply with exactly the word PONG and nothing else.`). No token file read, no Google endpoint called. Replayed by `crates/bot/tests/agy_acp.rs` `recorded_signed_in_*`; `agy/acp.rs` needed no change.
- `session/new` answer keys: `sessionId`, `models`, `modes`, `configOptions`, `_meta` (`_meta.antigravity.tier` = plan name/id + upgrade link; redacted to `https://example.com/upgrade`).
- Two model lists. `models.availableModels[{modelId,name}]` + `currentModelId` = one entry per model x effort (20 entries, e.g. `gemini-4-neon-high`, `claude-opus-5-5-low`; current `gemini-4-neon-high`). `configOptions` = selects `model` (category `model`, 8 base ids: `gemini-4-neon|carbon|hydrogen`, `gemini-pro-orchestrator[-neon|-argon]`, `claude-opus-5-5`, `claude-sonnet-5-5`; current `gemini-4-neon`), `thought_level` (category `thought_level`: `low`, `medium`, `high`, `xhigh` named `Extra`; current `high`), `mode` (`default`, `accept-edits`, `plan`). The client takes the `configOptions` pair (model + effort separate).
- Model/effort set: `session/set_config_option {sessionId, configId, value}` answers `{configOptions:[...]}` with the new `currentValue`, plus a `config_option_update` notification. Unknown value: `{"code":-32602,"message":"Unknown model ID: no-such-model"}`. `session/set_model {sessionId, modelId}` also works with a combined id (`gemini-4-neon-medium` answered `{}` and a `config_option_update` with model `gemini-4-neon`, thought_level `medium`).
- Prompt updates seen: `available_commands_update` (13 slash commands), `usage_update {used, size}` (size 1048576; `used` 0 then 9257; no `cost`), `session_info_update {title}`, `agent_message_chunk {content:{type:text,text}}`. No `agent_thought_chunk`/`tool_call` on this prompt.
- `session/prompt` result: `{stopReason: "end_turn", usage: {inputTokens: 9228, outputTokens: 29, cachedReadTokens: 0, cachedWriteTokens: 0, thoughtTokens: 26, totalTokens: 9257}}`: the field names `acp.rs` reads. `outputTokens` seems to include `thoughtTokens` (inferred: `PONG` is ~3 tokens, 29 - 26) and `totalTokens` = input + output.
- Reopen in a second process: `session/resume {sessionId, cwd, mcpServers}` answers the same shape as `session/new` with no history replay; `session/load` sends `user_message_chunk` + `agent_message_chunk` of the old turn before its answer. Both work; the client's resume-first choice holds.
- Recorded (ids replaced by `00000000-0000-4000-8000-000000000001`, cwd by `C:/example/work`): `tests/fixtures/agy_acp/signed_in_new_prompt.jsonl`, `signed_in_reopen.jsonl` (resume), `signed_in_load.jsonl`, `signed_in_set_option.jsonl` (model + effort set).
- Open for `agy/profile.rs`/`docs/agy.md` (not this spike): the static `MODELS` ids (`gemini-3.8-flash`, `Gemini 4 Argon`) are not in the ACP list; `apply_pick` logs `agy: acp model not offered` and keeps the CLI default for them.

## grok ACP (2026-12-05)
Design: [grok-cli-backend](designs/grok-cli-backend.md) step 1. Throwaway Python driver (`spikes/`-style, run from the session scratch dir), `grok --no-auto-update --permission-mode default agent stdio`, scratch dir as cwd. `~/.grok/auth.json` never opened; no `cli-chat-proxy.grok.com` call.
- CLI: `grok 1.0.97 (945b2101f8a1) [stable]`. `initialize`: no `agentInfo`; `_meta.agentVersion` = `1.0.97`; `_meta` also carries `hostname`, `agentId`, `agentInstanceId`, `currentWorkingDirectory`, `defaultAuthMethodId`, `modelState` (redacted in recordings). `authMethods` signed in = `cached_token` (description names `~/.grok/auth.json`), `grok.com`; with `GROK_HOME` = empty dir only `grok.com`.
- `authenticate {methodId: "cached_token"}` answers `{_meta: {email, auth_mode: "Oidc", team_id, subscription_tier, ...}}` (email/team id redacted). `authenticate` with an unadvertised `cached_token` (empty `GROK_HOME`) was never answered (driver waited 180 s): the client must skip it. Then `session/new` = `{"code":-32000,"message":"Authentication required","data":"no auth method id provided"}`.
- `session/new`: `{sessionId, models{currentModelId, availableModels[{modelId,name,_meta.reasoningEfforts[]}]}, configOptions[model (category model), reasoning_effort (category thought_level: xhigh, high, medium, low; current xhigh)], _meta}`. Many `_x.ai/*` notifications before the answer (`session/setup` phases, `mcp/servers_updated`, `models/update`, `settings/update`, `announcements/update`, `mcp_initialized`).
- `session/set_config_option {configId: "model", value: "grok-4.7-build-fast"}` = `{configOptions}` + `_x.ai/session_notification model_changed` + `config_option_update`.
- `session/prompt` (PONG): updates `session_info_update`, `agent_message_chunk` (`P`, `ONG`); `_x.ai/session_notification` kinds `session_summary_generated`, `response_completed {usage: snake_case per model call}`, `turn_completed {usage}`; `_x.ai/session/prompt_complete`. Result `{stopReason: "end_turn", _meta: {modelId, inputTokens, ..., usage: {inputTokens 18541, outputTokens 32, cachedReadTokens 1664, cacheCreationTokens 0, reasoningTokens 30, modelCalls 1, costUsdTicks 695560000, modelUsage, numTurns}}}`. `inputTokens` includes the cached reads (`response_completed` `input_tokens` 16877 + 1664 = 18541).
- `costUsdTicks` unit confirmed: 1 tick = 1e-10 USD. Grok 4.7 Fast (Grok Build) price = 2x grok-4.7 = $4 input / $1 cached / $12 output per 1M (docs.grok.com/developers/pricing, read 2026-12-05). PONG: 16877 x 4e-6 + 1664 x 1e-6 + 32 x 12e-6 = 0.069556 USD = 695560000 / 1e10 exactly. Tool turn: 17289 x 4e-6 + 20096 x 1e-6 + 112 x 12e-6 = 0.090596 = 905960000 / 1e10 exactly (reasoning tokens are inside `outputTokens`).
- Resume + tool (second process, `session/resume` of the saved id, prompt: write `hello.txt`): `tool_call {title: "write"}`, `_x.ai/session_notification pending_interaction`, `tool_call_update {kind: edit}`, then agent request `session/request_permission` (id `0`, options `allow-edits-session` (allow_always), `allow-once` (allow_once), `reject-once`); answered `allow-once`, `interaction_resolved`, `tool_call_update {status: completed}`, text `DONE`. Two model calls: `_meta.usage.modelCalls = 2`, `costUsdTicks 905960000`.
- `session/resume` of an unknown id: `{"code":-32603,"message":"Path not found.","data":{"detail":"... (os error 3)","code":"FS_NOT_FOUND"}}`.
- Recordings (uuids mapped to `00000000-0000-4000-8000-0000000000NN`, cwd `C:/example/work`, email `user@example.com`, hostname `example-host`, signatures and noise notifications dropped): inline in `crates/bot/tests/grok_acp.rs` (`rec_new_prompt`, `rec_resume_tool`, `rec_resume_gone`, `REC_AUTH_REQUIRED`), `{dir, msg}` lines as `tests/fixtures/agy_acp/`. Not under `tests/fixtures/grok_acp/`: the GK1 coder's write guard refused that path (strike), moving them is open.

## codex app-server (2026-12-05)
Design: [codex-cli-backend](designs/codex-cli-backend.md) step 1 (CX1). Throwaway Python driver piped to `python -` from the session scratch dir (the coder's write guard refused a script file there: outside its scope), `codex app-server` (stdio), scratch `work/` dir as cwd, model `gpt-6-luna`, effort `low`. `$CODEX_HOME/auth.json` never opened; `account/login/start` not run (owner: may disturb the signed-in account), so no login recording.
- CLI: `codex-cli 0.173.0`, ChatGPT Plus. `initialize` answer `{userAgent, codexHome, platformFamily, platformOs}`. Extra notifications not in the design: `remoteControl/status/changed` (carries hostname + `installationId`), `account/updated`, `thread/settings/updated`, `thread/status/changed`, `thread/readState/changed`, `turn/moderationMetadata`, `deprecationNotice` (resume: full-history hydration deprecated, use `excludeTurns: true`), `thread/goal/cleared`, `serverRequest/resolved`, `skills/changed`. Every notification carries `emittedAtMs`.
- `model/list {}`: 8 models this time (design measured 10), default `gpt-6.2-sol`, `nextCursor: null`; `{limit: 3}` answers 3 + `nextCursor: "3"`. Each entry has `defaultReasoningEffort`.
- Reply turn: `item/agentMessage/delta {threadId, turnId, itemId, delta}` (`P`, `ONG`), `item/completed agentMessage {phase: "final_answer", text}`. No `commentary` phase seen in these turns. `thread/tokenUsage/updated.tokenUsage.last.inputTokens` includes `cachedInputTokens` (11302 with 11008 cached): the client stores input minus cached. A resumed turn sends one `thread/tokenUsage/updated` (the restored total) before the `turn/start` answer.
- Command turn (`sandbox: workspace-write`, `approvalPolicy: untrusted`): `item/started commandExecution {command: "\"...pwsh.exe\" -Command 'Set-Content -Path hello.txt -Value hi'"}`, then server request `item/commandExecution/requestApproval` (id `0`, `{kind: "command", threadId, turnId, itemId, command, ...}`); answered `{decision: "accept"}`, then `serverRequest/resolved {requestId: 0}`. Two model calls, two `tokenUsage` updates.
- `thread/resume` of a made-up id: `{"code":-32600,"message":"no rollout found for thread id <id>"}`. After `thread/archive`: code `-32600`, message `session <id> is archived. Run 'codex unarchive <id>' to unarchive it first.` (the CLI quotes the command in backticks); `thread/unarchive {threadId}` answers `{thread}` + `thread/unarchived`, then resume works.
- `turn/interrupt {threadId, turnId}` answers `{}` then `turn/completed` with `turn.status: "interrupted"`, `error: null`, `items: []`.
- `generate-json-schema --experimental --out <dir>`: 45 files + `v1/`, `v2/` (6 MB). Server requests: `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`, `item/tool/requestUserInput`, `mcpServer/elicitation/request`, `item/permissions/requestApproval`, `item/tool/call`, `account/chatgptAuthTokens/refresh`, `attestation/generate`, `applyPatchApproval`, `execCommandApproval`. `ErrorNotification` = `{error: {message, codexErrorInfo?, additionalDetails?}, threadId, turnId, willRetry}`; `TurnStatus` = `completed|interrupted|failed|inProgress`; `PermissionGrantScope` = `turn|session`.
- Recorded (uuids mapped per file to `00000000-0000-4000-8000-0000000000NN`, cwd `C:/example/work`, codex home `C:/example/.codex`, email `user@example.com`, `userId` `user-example`, account/installation ids made up, hostname `example-host`, `emittedAtMs` and noise notifications (`turn/moderationMetadata`, `remoteControl/status/changed`, `thread/settings/updated`, `thread/readState/changed`, `skills/changed`) dropped): `tests/fixtures/codex_app_server/{handshake_account_models,new_thread_reply,command_approval,resume_saved,resume_unknown,resume_archived,interrupt}.jsonl` (lines `{dir, msg}`), `schema.json` (the used methods' schemas, descriptions dropped). Replayed by `crates/bot/tests/codex_app_server.rs` `recorded_*`.
- Not recorded: a real `error` notification / `usageLimitExceeded` (plan not spent; tests script it from the schema), `account/login/start`.

## claude Agent SDK protocol (2026-12-05)
Design: [claude-sdk-protocol](designs/claude-sdk-protocol.md) step 1 (CS.1). Throwaway Python driver in the session scratch dir (not in `spikes/`: outside the coder's write scope), default model, scratch dir as cwd. No credential file read. The default config dir's account hit its weekly cap (`result.is_error: true`, `api_error_status: 429`, `terminal_reason: "api_error"`, text `You've hit your weekly limit ...`), so the recorded runs used the second account dir (`CLAUDE_CONFIG_DIR` = `~/.claude-2`).
- CLI: `claude --version` = `2.1.334 (Claude Code)`. `@anthropic-ai/claude-agent-sdk` is not installed in the OpenBot clone; flags come from `claude --help` and the run.
- argv: `-p --input-format stream-json --output-format stream-json --verbose --permission-prompt-tool stdio --permission-mode default --setting-sources "" --strict-mcp-config` (+ `--resume <id>`). All accepted. Also in `--help`: `--include-partial-messages`, `--replay-user-messages`, `--disallowedTools`, `--permission-prompts host|none`, `--restricted`.
- stdin lines: `{"type":"control_request","request_id","request":{"subtype":"initialize","hooks":null}}`; prompt `{"type":"user","session_id":"","parent_tool_use_id":null,"message":{"role":"user","content":[{"type":"text","text":...}]}}`.
- `initialize` is answered at once (before any prompt): `control_response.response = {subtype:"success", request_id, response:{commands[{name,description,argumentHint}], agents, models[{value,resolvedModel,displayName,description}], account (email, org: personal, redacted out), pid, claude_code_version, current_permission_mode, capabilities, ...}}`. 14 models (`default`, `opus`, `sonnet`, `haiku`, full ids ...).
- `system`/`init` (session_id, tools (33, incl. `Task`, `CronCreate`, `ScheduleWakeup`, `Workflow`, `ReportFindings`, `DesignSync`, `PushNotification`, `ListAgents`), model, permissionMode, mcp_servers, agents (incl. `statusline-setup`)) comes only after the first `user` line.
- `can_use_tool`: CLI -> `{"type":"control_request","request_id":<uuid>,"request":{"subtype":"can_use_tool","tool_name","display_name","input","description","permission_suggestions","tool_use_id"}}`; answer `{"type":"control_response","response":{"subtype":"success","request_id","response":{"behavior":"allow","updatedInput":<input>}}}` or `{"behavior":"deny","message"}`. Deny: tool_result `is_error: true` with the message as content, `result.permission_denials[{tool_name,tool_use_id,tool_input}]`. `Bash echo hi` was NOT asked (read-only command auto-allowed by the CLI); `Write` was.
- Unknown subtype from the client: `{"subtype":"error","request_id","error":"Unsupported control request subtype: no_such_subtype","error_code":"unsupported_request"}`.
- `interrupt` (`request:{subtype:"interrupt"}`): answered `success` `{still_queued: []}`, then a `user` line `[Request interrupted by user]` and `result {subtype:"error_during_execution", is_error:true, terminal_reason:"aborted_streaming"}`; process exit 1 after stdin close.
- `--resume <id>` in a new process: same id in `system`/`init` and `result`, history kept (answered the earlier file name). Normal end: stdin close, exit 0.
- Recorded (uuids mapped to `00000000-0000-4000-8000-0000000000NN` per run set, paths `C:\example\...`, `account`, org uuid, socket/memory paths, thinking signatures dropped, init `commands`/`agents` cut to 2): `tests/fixtures/claude_sdk/{init_tool_allow,tool_deny,interrupt,unknown_subtype,resume}.jsonl`, lines `{"dir":"in"|"out","msg"}`. Replayed by `crates/bot/tests/claude_sdk.rs` `recorded_*`.
- `--tools` allow-list (TT1, 2026-12-05, design [cli-tool-trimming](designs/cli-tool-trimming.md)): `SDK_ARGS` + `--model haiku --tools <16 candidates> --mcp-config <one dummy stdio server, tool ping> --strict-mcp-config --allowedTools mcp__dummy__ping`, second account dir, one `Reply with the single word OK.` turn. Init `tools` = `Task, AskUserQuestion, Bash, Edit, Glob, Grep, Monitor, Read, SendMessage, Skill, TaskStop, ToolSearch, WebSearch, Write, mcp__dummy__ping`: `TodoWrite` and `WebFetch` named but not listed; MCP tool kept. Unknown name: `--tools Bash,NoSuchTool,Read` = init `tools` `[Bash, Read]`, exit 0, no stderr (silent skip). Recorded (same redaction; init `memory_paths`/`messaging_socket_path`/`powershell_path` and initialize `account`/`user_output_styles_dir`/`stored_login_organization_uuid` dropped, `pid` 1234): `tests/fixtures/claude_sdk/init_tools_trimmed.jsonl`. Read by `claude_sdk::default_tools_reach_the_argv_and_match_the_recorded_init`.

## CLI tool trimming live checks (2026-12-05)
Design [cli-tool-trimming](designs/cli-tool-trimming.md) round 2. Raw: `spikes/grok_tools/`, `spikes/agy_tools/` (gitignored, not redacted).
- grok 1.0.97: `--tools` is a top-level flag only (`grok agent [stdio] --tools` = `error: unexpected argument '--tools' found`); top-level `--tools`, `--disallowed-tools`, `--deny` leave `tool_definitions_tokens=9662` (`--debug-file`, `session_context_snapshot`) and turn `inputTokens=18514` unchanged; `--disable-web-search` drops it to 9534 / 17898. Built-in tool list and ACP `_meta."x.ai/tool".name`: see the design.
- agy 1.5.24: `session/new` `_meta.antigravity.disabledTools` naming `read_file`, `search_web`, `schedule`, `swarm` changed nothing (model listed them, `read_file` ran). ACP `tool_call` has top-level `name`. agy reports no usage in `session/prompt` `_meta`.

## ACP `mcpServers` with agy-fast (2026-12-06)
- agy CLI on this machine, agy-fast v0.3.4. `initialize` returns no `mcpCapabilities`, yet `session/new` with `mcpServers: [{name: "fast", command: <node>, args: ["<dir>/dist/mcp-server.mjs"], env: [{name, value}]}]` is accepted.
- One `session/prompt` on `gemini-4-neon-low`: the model called `mcp_fast_batch_search` (title `Run mcp_fast_batch_search`, kind `other`). `session/request_permission` came first; the bot's `permission_answer` answers `allow`. The tool completed and the model listed all 5 tools. Turn: 19,382 input tokens, 14,461 cached.
- `_meta.antigravity.systemPrompt.append` is advertised, untested; the rules go in the prompt instead. Design: [agy-fast](designs/agy-fast.md).
- Live check in the running bot (2026-12-06, build `c0c8eef`, embedded copy, `AGY_FAST_DIR` empty): PASS.
  - Update loop: boot 12:44:33, first check 12:49:34 (300 s): `op=agy_fast.update tag=v0.3.4 installed=0.3.4` "agy-fast: up to date".
  - Mount: agy thread TH.., job driven through `POST /api/tasks` (interval 60, deleted after one fire): `op=agy_fast.mount tools=all`; the model called `mcp_fast_batch_search` once (TODO + FIXME over the repo); `agy: card feed done events=8 thoughts=3 tools=1 failed=false`; turn 36 s, `outcome=ok`.
  - Not checked: the Discord card rendering itself (the log shows the tool event fed to the card, not the posted embed); `<data>/agy-fast/` is under the data dir, not `%LOCALAPPDATA%\Saengharness`.
  - Gotcha: `DELETE /api/tasks/{id}` without `content-type: application/json` returns 415 and leaves the task live; an interval-60 task then fires every minute.

## Backend CLI auto-update live check (2026-12-06)
- PASS (build from main `e36c188`, boot 14:18:41, first check 14:28:42 = `CLI_UPDATE_FIRST_DELAY_S` 600):
  - agy: `op=cli_update.skip reason=busy` (an `agy.exe` was running; an agy job also started at 14:30). Retry comes after `CLI_UPDATE_RETRY_MIN` = 30 min.
  - claude: `op=cli_update.done from=2.1.334 to=2.1.337 exit=0 ms=12575`
  - codex: `op=cli_update.done from=0.173.0 to=0.174.0 exit=0 ms=18461`
  - grok: `op=cli_update.done from=1.0.97 to=1.0.104 exit=0 ms=12274`
- Not seen yet: an agy update (busy at the first check), and the `op=cli_update.wait` path (a job waiting on a running update).

## agy ACP permission and disabledTools (2026-12-06)
agy 1.5.25 (`agy --version`), `agy acp` over stdio, model default, cwd `C:\example\spikes\agy-perm\work`, `initialize` `clientCapabilities` as the bot (`fs` false, `terminal` false). Raw: `spikes/agy-perm/{disabled,perm}.log` (gitignored, not redacted), driver `drive.py`. Auth fine (no `authRequired`).
- disabledTools: NOT honored (same as 1.5.24). `session/new` `_meta: {antigravity: {disabledTools: ["read_file","search_web","run_command"]}}`, with `mcpServers: []` and with the key absent (both the same). Asked "list your tools": `read_file, write_file, edit_file, run_command, manage_task, search_web, ask_question, update_steps, define_subagent, invoke_subagent, manage_subagents, send_message, schedule, run_workflow, swarm` (all three disabled names still listed, also `schedule`/`run_workflow`/`swarm`). Then "read hello.txt": `read_file` ran (`tool_call` `completed`, returned the content). No error from `session/new`.
- Permission: fresh session, no `_meta`, one prompt per tool, answer policy = first option with `kind` starting `reject` (never needed). `session/request_permission` was NEVER sent for any of the four; every tool ran unprompted, so the reject path is untested and nothing could be "kept un-run".
  - read: `tool_call` title `File hello.txt` (update title `File /C:/.../hello.txt`), name `read_file`, kind `read`, rawInput `{Path}`; no permission; ran.
  - write: title `File new_spike.txt`, name `write_file`, kind `edit`, rawInput `{Content, Overwrite: true, Path}`; no permission; file was created in the scratch dir.
  - command: title `echo hi`, name `run_command`, kind `execute`, rawInput `{CommandLine, WaitMsBeforeAsync: 5000, toolSummary}`; no permission; ran (`hi`).
  - web search: title `"what is the capital of France" on Web`, name `search_web`, kind `search`, rawInput `{query}`; no permission; ran.
  - Offered options: none seen (no request). Contrast: `mcp_fast_batch_search` (section above) did get a `request_permission`; so far only MCP tools prompt, built-ins run under agy's default policy.
- Conclusion: the bot cannot gate or trim agy built-ins through ACP (no permission hook, `disabledTools` ignored). `permission_answer` only matters for MCP tools.
- Open follow-ups (after Round 2): (a) fs/terminal capabilities and `--settings` ask/deny rules did NOT make built-ins ask; untried: `session/set_mode`, `session/new` `_meta`/`configOptions`, a `hooks.json` `PreToolUse` hook, `--dangerously-skip-permissions` inverse (none exists), per-workspace settings with the user's global allow list removed (needs an alternate home; `agy acp` has `--gemini-dir`/`--app-data-dir` flags, untested); (b) `AGY_DISABLED_TOOLS` is dead weight on 1.5.25, keep or drop by owner decision.

### Round 2 (2026-12-06, agy 1.5.25, same method)
Driver rewritten: `spikes/agy-perm/drive.py <tag> [--caps] [--agy-arg X]...` (gitignored; logs `<tag>.log`; one prompt per tool: read, write, command, search; rejects any `session/request_permission`; serves `fs/*` and `terminal/*` inside `work/`).
- Run A (`clientCapabilities` `{fs:{readTextFile:true,writeTextFile:true}, terminal:true}`, log `runA.log`): `session/request_permission` count 0; client requests `fs/*` and `terminal/*` count 0 for all four tools. Tools ran on agy's own filesystem/shell exactly as with caps false: `read_file` (kind `read`), `write_file` (kind `edit`, file created), `run_command` (kind `execute`, `hi`), `search_web` (kind `search`). Options offered: none. Conclusion: ACP client capabilities have no effect on built-ins; agy ignores them (it does not delegate I/O to the client).
- `initialize` result: `agentCapabilities._meta.antigravity` = `{tier, systemPrompt:{append}, autoReview}`; `session/new` result has `modes` (`currentModeId: "default"`, available `default` "Ask before edits and commands, per your permission settings", `accept-edits`, `plan`) and `configOptions`. Yet in `default` mode no prompt came. Changelog (`agy changelog`): "Agent Mode" default is Auto; `autoReview` metadata is attached to `tool_call`/`request_permission` in `auto` and `accept-edits` modes.
- Run B: agy policy/settings mechanism exists. Found (read-only look): `C:\\example\\.gemini\\settings.json` (only `security.auth.selectedType`), `...\\.gemini\\antigravity-cli\\settings.json` (`colorScheme`, `model`, `trustedWorkspaces`), `...\\.gemini\\config\\config.json` (`userSettings.{autoExecutionPolicy, nonWorkspaceFileAccessPolicy: AGENT_SETTING_POLICY_ALLOW, globalPermissionGrants.allow[], enableTerminalSandbox, artifactReviewMode, browserJsExecutionPolicy}`), `config/mcp_config.json`, `hooks.json` (user/workspace `PreToolUse`: `{"decision":"deny"}`, `force_ask`). Changelog names: `settings.json` keys `permissions` (rule lists allow/ask/deny, rules like `read_file(path)`, `write_file(path)`, `command(*)`, `mcp(server/tool)`, `execute_url(host)`), `agentMode` (`""` = Default), `Tool Permission` = `strict` (takes precedence over auto/accept-edits), `--mode accept-edits|auto|plan`, `--sandbox`, `--dangerously-skip-permissions` (acp flag too).
- Safe way: CLI flag `agy --settings <json|file>` ("this session only, never saved"; unknown key = `Error: --settings: unknown setting "permission"`, so keys are validated). Used with an absolute path to a file under `spikes/agy-perm/` (a relative path failed: `open ask.json: The system cannot find the file`, since cwd is `work/`). User config untouched. `--gemini-dir` is NOT a top-level flag (`flags provided but not defined: -gemini-dir`; it is an `agy acp` flag, so it goes after `acp`; not tried).
- Settings runs, all with caps false, all four prompts, `session/request_permission` count 0 and every tool `completed`, write file created:
  - B1 `{"permissions":{"ask":["run_command","read_file","write_file","search_web"]},"toolPermission":"strict","agentMode":""}` (bare tool names, accepted by validator).
  - B2 `{"permissions":{"ask":["run_command(*)","read_file(*)","write_file(*)","search_web(*)","execute_url(*)","read_url(*)"]},"toolPermission":"strict","agentMode":""}`.
  - B3 `{"permissions":{"deny":["run_command(*)","write_file(*)"],"ask":["read_file(*)","search_web(*)","run_command(echo*)"]},"toolPermission":"strict"}`: even deny rules did not block `run_command` or `write_file` (both ran).
  - B5 `ask` with `command(*)`, `read_file(**)`, `write_file(**)`: same, no prompt.
- Conclusion: neither client capabilities nor `--settings` ask/deny rules made `agy acp` built-ins prompt or stop. Likely cause (unconfirmed): `--settings` `permissions` merges with the user's `globalPermissionGrants.allow` and the rule syntax/target forms differ from what I guessed (changelog gives no schema), or ACP ignores `settings.json` permissions for built-ins. The reject path stays untested. Bot stance unchanged: built-ins cannot be gated through ACP in 1.5.25.

## agy ACP `/compact` (2026-12-08, agy 1.5.26)
Throwaway Node driver (`spikes/agy-compact/`, gitignored; same shape as [agy ACP](#agy-acp-2026-12-04)), scratch dir as cwd, default model. Prompts: `PONG`, then `/compact` as plain prompt text, then `PING`. No token file read, no Google endpoint called.
- `available_commands_update` (first update of the first prompt) = 14 commands: `goal`, `compact`, `schedule`, `browser`, `plan`, `grill-me`, `teamwork`, `learn`, `boost`, `agy-customizations`, `antigravity-guide`, `reverse-engineer-anything`, `run-workflow`, `swarm`. Some are user skills from the agy profile, so the list varies by machine.
- `compact` exists: description `Compact the conversation now (summarize history to free up the context window).` Invoked as `session/prompt {prompt: [{type: "text", text: "/compact"}]}`; no special ACP method.
- `/compact` answer: `{stopReason: "end_turn", usage: {inputTokens: 3203, outputTokens: 852, cachedReadTokens: 15242, thoughtTokens: 171, totalTokens: 19297}}`. Updates during it: one `usage_update {used: 19297, size: 1048576}` only: no `agent_message_chunk` (empty reply text), no update whose kind contains `compact`. So `acp.rs` `kind.contains("compact")` never fires for it, and Grok-style `EmptyAnswer` logic must not treat a `/compact` turn's blank text as a failure.
- Effect on a 1-turn session: `used` 17535 after `PONG`, 18292 after `PING` post-compact (input 18242). Floor ~17.4k tokens = the CLI's own system prompt + tools, which compact cannot remove; a tiny history gives no saving. Shrink on a long session not measured.
- `usage_update.used` = previous turn's `totalTokens` (input incl. cached + output); `size` 1048576 every time. Reset signal after compact = a drop of `used`; on a long session expect `used` to fall to ~floor + summary.
- Open: shrink size on a long session; whether `/compact` billed tokens count against the 5h quota like a normal turn (inferred yes: it is a model call, 852 output tokens).

## claude-mem 17.3.2 worker, token-free save (2026-12-10, design claude-mem-mcp step 0)
- Install: `npm i -g bun@1.4.5 claude-mem@17.3.2`; bun needs `--allow-scripts=bun` (postinstall) or `bun` is a stub. `claude-mem start` refuses (`claude-mem is not installed. Run: npx claude-mem install`): `install` registers hooks/plugin in Claude Code. Not run. Worker started directly instead: `bun install --production` in `<npm root -g>/claude-mem/plugin`, then `CLAUDE_MEM_DATA_DIR=<dir> bun <plugin>/scripts/worker-service.cjs`.
- Token hazard (confirmed): a fresh data dir writes `settings.json` with `CLAUDE_MEM_OBSERVER_ENABLED=true`, `CLAUDE_MEM_WORK_VIEW_AUTO_REFRESH=true`, `CLAUDE_MEM_PROVIDER=claude`, `CLAUDE_MEM_AUTO_UPDATE=true`, `CLAUDE_MEM_CHROMA_ENABLED=true`, telemetry on. First boot logged `Agent run (scheduled) starting on claude-code` + `Injected fresh CLAUDE_CODE_OAUTH_TOKEN at spawn-time` 1 s after start (work-view refresh): an LLM call on the owner's Claude login. Env vars set at launch did not override the file. Fix used: stop worker, set in `settings.json` `false` for `OBSERVER_ENABLED`, `WORK_VIEW_AUTO_REFRESH`, `TIER_ROUTING_ENABLED`, `FIELD_CONDENSE_ENABLED`, `CHROMA_ENABLED`, `TRANSCRIPTS_ENABLED`, `TELEGRAM_ENABLED`, `TELEGRAM_WRAPUPS_ENABLED`, `AUTO_UPDATE`, `MEDIA_CAPTURE_ENABLED`, `CCS_ALIGN_ENABLED`, `DELIVERABLES_ENABLED`, `WORK_STATE_ENABLED`, `GROK_BOT_INJECT_ENABLED`, `CLOUD_SYNC_WS`, `MEMORY_SEARCH_HOOK_ENABLED`, `FILE_READ_GATE_ENABLED`, `WORKER_AUTOSTART`, `TELEMETRY` (all `CLAUDE_MEM_` prefixed). Second boot (2 min, 12 saves, 25 searches): 0 `Agent run`/`OAUTH` lines, `/api/processing-status` `queueDepth: 0`.
- Port: default on this machine was 37745 (`CLAUDE_MEM_WORKER_PORT` in the generated settings), not 37777; set to 37777 in `settings.json`, worker bound it.
- `POST /api/memory/save`: zod `.strict()` body `{text (min 1), title?, project?, metadata?: object, cwd?}`; an unknown key or empty text = 400 `ValidationError`. Answer `{success, id, title, project, message}`. Stores `type: discovery`, `narrative = text`, `facts/concepts/files_* = []`, `metadata` JSON string, session `manual-<project>-<platformSource>`; `metadata.obs_type`/`files` are kept only inside `metadata`, not mapped to columns. Code path (`z4n`): DB insert, cloud-sync notify, Grok index notify, Chroma sync, Notion queue; no observer queue. Body must be UTF-8 (Windows curl sent cp874: mojibake in #1).
- `GET /api/search?query=&project=&limit=`: MCP-shaped `{content:[{type:text,text:<markdown table>}]}`. Thai with no segmentation: 20/20 hit@5 on a 10-record Thai/English set (`สิทธิ์`, `หมดอายุ`, `ลบเธรด`, `คอมไพเลอร์`, ...); substrings match too (`ทเค`, `oken`), multi-word Thai queries work. The ICU segmented copy in the design is not needed.
- `GET /api/context/inject?project=` (and `projects=`, `cwd=`, `full=true`): `No previous sessions found.` for a project holding only manual saves. The index lists sessions/observer output, not `manual-*` sessions. `GET /api/observations?project=&limit=` returns them as JSON `{items:[{id,title,type,created_at,...}]}`.
- MCP: `node <plugin>/scripts/mcp-server.cjs` with the same `CLAUDE_MEM_DATA_DIR`; `serverInfo {name: claude-mem, version: 17.3.2}`; 19 tools: `dumb_search, save_memory, important_workflow, search, timeline, get_observations, get_tool_uses, get_review_stack, import_review_cards, session_start_context, smart_search, smart_unfold, smart_outline, build_corpus, list_corpora, prime_corpus, query_corpus, rebuild_corpus, reprime_corpus`. `search` with a Thai query returned the saved record.
- Recordings in `spikes/claude-mem/rec/` (gitignored): `health.json`, `save.json`, `save_empty_400.json`, `search.json`, `observations.json`, `processing.json`, `context_inject.txt`, `mcp_initialize.json`, `mcp_tools_list.json`, `mcp_search.json`, `thai_recall_raw.json`. Not yet copied to `tests/fixtures/claude_mem/` (CM.1 coder, redact the data-dir path).
- `~/.claude.json` holds a `claude-mem@inline` entry; not written by this spike (no `install` run), origin unknown.

## Gemini Enterprise streamAssist as an Anvil transport (2026-12-10, closed: API dead for the aipass seat, browser path built as [ge-web](ge-web.md))
Goal: drive the owner's Gemini Enterprise app (web UI `vertexaisearch.cloud.google/us/home/cid/<config-id>`, model picked in the UI: `Gemini 4 Neon`, default `Auto`) through the official API instead of the browser, so Anvil's tool loop can edit local files. Browser driving rejected: AGENTS.md Gemini terms (no scraping/undocumented endpoints).
- Endpoint (GA in v1, extra fields in v1alpha): `POST https://{loc}-discoveryengine.googleapis.com/v1/projects/{project}/locations/{loc}/collections/default_collection/engines/{engine}/assistants/default_assistant:streamAssist`. `{loc}` = `us` for this app (URL path `/us/`); regional host needed for non-global.
- Auth: OAuth scope `cloud-platform` or `discoveryengine.assist.readwrite`; IAM `discoveryengine.assistants.assist` on the assistant. Token from `gcloud auth print-access-token` or ADC; no consumer cookie.
- Model: `generationSpec.modelId` = "The Vertex AI model_id used for the generative model. If not set, the default Assistant model will be used" (.NET `StreamAssistRequest.Types.GenerationSpec`). Omit = Auto. The Vertex id behind the UI label `Gemini 4 Neon` is unknown.
- Body: `query.text`, `session` (`-` = new; reuse the returned `sessionInfo.session` for multi-turn), `isSessionLess` (v1alpha). Response = streamed JSON array of `StreamAssistResponse`; append `answer.replies[]` while `answer.state = IN_PROGRESS`, last chunk has `SUCCEEDED|FAILED|SKIPPED` and `sessionInfo`.
- No client-side function calling: the API has no `tools`/function-declaration field for caller tools (`toolsSpec` = server tools: search, grounding, image/video). Anvil tool calls must ride in text (system prompt asks for a fenced JSON tool call; adapter parses it into an OpenAI `tool_calls` entry). `assistSkippingMode: REQUEST_ASSIST` so a tool-result turn is not skipped as "not seeking assistance".
- Shape planned: OpenAI-compatible shim inside the bot (`/v1/chat/completions` to streamAssist, text tool-call codec) so Anvil uses it as a profile; one GE session per Anvil thread.
- Not run live: `gcloud` not installed on this machine; project id and engine id unknown (the URL `cid` is a config id, not the engine id). Reference client: github.com/abdulzedan/ge-streamassist-guide (`scripts/discover.sh` lists engines).
- Result (2026-12-10): blocked. The owner's seat comes through a third-party provisioning portal (SSO into a shared Gemini Enterprise tenant); the owner holds no GCP project, project id or IAM role, only a web UI seat. The value the owner had (`<37-digit number>`) is not a GCP project id. No API path without the tenant admin granting `discoveryengine.assistants.assist` plus the project/engine ids. Fallback options: Vertex AI on the owner's own GCP project (OpenAI-compatible endpoint, Anvil profile, pay per use), or browser driving (rejected under the Gemini terms rule).
- Update (2026-12-10): sign-in is Google Cloud Workforce Identity Federation (callback `auth.cloud.google/signin-callback/locations/global/workforcePools/aip-prd-citizens/providers/aipass`, IdP issuer `api-connect.aipass.net/api/v1/auth/ge`). So the seat is a federated Google Cloud principal, and gcloud supports it officially: `gcloud iam workforce-pools create-login-config locations/global/workforcePools/aip-prd-citizens/providers/aipass --output-file=<file>` then `gcloud auth login --login-config=<file>` (browser SSO via the same IdP). Still needed: the project number + engine id of the tenant (visible in the GE web app's own `discoveryengine` request URLs in the owner's DevTools), and a live check that the tenant's IAM grant (to the pool principalSet) covers API calls, not only the web app. Never record the callback `code`/`state` values.
- Live (2026-12-10, gcloud 595.0.0): workforce login works (`gcloud auth login --login-config=<file>`; first try fell back to `--no-browser` because WinNAT reserved TCP 8081-8380, which covers gcloud's 8085-8184 callback range: `netsh interface ipv4 show excludedportrange protocol=tcp`). `gcloud projects list` shows one project `aip-prd-ge`. `GET https://us-discoveryengine.googleapis.com/v1alpha/projects/aip-prd-ge/locations/us/collections/default_collection/engines`: without `x-goog-user-project` = 403 `SERVICE_DISABLED` (quota project required); with `x-goog-user-project: aip-prd-ge` = 403 `USER_PROJECT_DENIED` (`serviceusage.services.use` missing). Same on `global`. So the pool principal can read the project but cannot bill API calls to it; the web app works because it runs on the tenant's own quota. Unblock only by the tenant admin granting `roles/serviceusage.serviceUsageConsumer` + `discoveryengine.assistants.assist` to the principal; a quota project of the owner's own would need cross-org IAM on the engine anyway. Verdict: no API path for this seat.
- Browser path chosen (owner gate 2026-12-10, [ge-browser-transport](designs/ge-browser-transport.md)).
- Login in the bot's own Chrome (2026-12-10): Google sign-in inside a `--remote-debugging-port` Chrome says `This browser or app may not be secure`. A login made without CDP does NOT survive a relaunch with CDP, even with `Continue where you left off` (tabs restore, aipass + Google auth gone; cause suspected DBSC / cookie handling, unverified). Working path: log in INSIDE the CDP-launched Chrome with the aipass `LINE` (or Microsoft) button, not Google, and keep that Chrome running (`keep start ge-chrome`). Any Chrome restart = owner logs in again.
- UI recon (browser agent, 2026-12-10), all in OPEN shadow roots (Lit/Material; deep query or CDP `pierce:true`; Chrome AX tree role+name works):
  - Root `ucs-standalone-app`. Composer: `ucs-search-bar` > `form[role=search]` > `ucs-prosemirror-editor` > `div[role=textbox][contenteditable=true].ProseMirror`, name `Ask Gemini Enterprise` (new chat) / `Ask a follow-up`. Insert: focus + CDP `Input.insertText`.
  - Send: host `md-filled-tonal-icon-button.send-button.submit[data-aria-label=Submit]` (only with text); empty = `md-icon-button.send-button.microphone[data-aria-label="Use microphone"]`. JS `.click()` on host sends.
  - Done: `.send-button` back to `microphone`, `Copy response` button present, no `[aria-busy=true]`. Stop button not observed (answer < 2 s): guess `.send-button` `data-aria-busy=true`.
  - Answer (corrected 2026-12-11; the earlier note took the last `ucs-fast-markdown`, which returned the prompt echo): two `ucs-fast-markdown` per turn. Prompt echo: chain `ucs-fast-markdown < ucs-conversation < ucs-results`, `data-turn-index="0"`. Answer: chain `ucs-fast-markdown < ucs-response-markdown < ucs-text-streamer < ucs-summary < ucs-conversation`, no `data-turn-index`. Take only nodes under `ucs-response-markdown`; text of its shadow `.markdown-document`, strip the hidden `opens in a new tab` span. Code blocks: `<pre><code class="language-tool_call">` inside `ucs-code-block language="tool_call"`; `innerText` gives the body only, no fence.
  - Model: host `md-text-button#model-selector-menu-anchor.action-model-selector` (`button "Choose model"`), label `.model-selector-label`; persists across chats. Items (`md-menu-item`): `Auto`, `Gemini 4 Neon`, `Gemini 4 Hydrogen`, `Gemini 4 Carbon`, `Gemini 4 Argon`, `Gemini 3.8 Flash`, `Gemini 3.5 Flash`, `Gemini 3.1 Pro · Preview`.
  - New chat: nav `link "New chat"` (Ctrl+Shift+O). URLs: home `.../us/home/cid/<cid>?csesidx=<n>`, chat `.../cid/<cid>/r/session/<id>?csesidx=<n>` (id after first send).
  - Logged out: host `auth.cloud.google` (`/select-session`, `/submit`) or `de.aipass.net/sign-in`; signed in = `vertexaisearch.cloud.google`.
- Closed (owner 2026-12-10): no admin IAM request, no pay-per-use Vertex; goal is the aipass seat only. API-side questions (`modelId` of `Gemini 4 Neon`, quota) dropped. Live-path open items live in [ge-web](ge-web.md#open-items).
