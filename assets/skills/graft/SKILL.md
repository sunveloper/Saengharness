---
name: graft
description: 'Use the graft knowledge-graph context layer to navigate the codebase instead of blind file exploration. Consult graft/ first, then use `graft ask/grep/map/callers/skeleton` for lookups and blast-radius checks. Source: github.com/NanoNets/Graft. Invoke with /graft; stays on until "stop graft".'
disable-model-invocation: true
license: MIT
metadata:
  hermes:
    tags: [Graft, Knowledge Graph, Code Navigation, Context Layer, Tokens]
    category: engineering
    related_skills: []
---

# graft

This repo may carry a **graft knowledge graph** — a `graft/` folder of linked
markdown nodes (one per subsystem/concept) plus a CLI that maps symbols, callers,
and blast radius deterministically. Use it as the primary map instead of
re-reading the tree from scratch. Source: `github.com/NanoNets/Graft`.

## Persistence

These rules apply to every response for the rest of the session. They do not
expire after a few turns and they do not lapse when the topic changes. If unsure
whether they still apply, they do.

Turn them off only when the user says "stop graft" or "normal mode". Confirm in
one line, then return to default navigation.

## Preconditions — check once, cheaply

Before relying on graft, confirm it exists in THIS repo:

1. Is there a `graft/` folder at repo root? If yes, the graph is built.
2. Is `graft` on PATH (`graft version`) or usable via `npx @nanonets/graft`?

If neither is present, **do not fabricate graph answers and do not auto-run
`graft init`** (it writes `.claude/` config and may cost LLM calls with
`--deep`). State in one line that graft is not set up here, and fall back to
normal file tools. Offer setup only if the user asks:

```bash
npm install -g @nanonets/graft   # or: npx @nanonets/graft init
graft init                       # detects agents, builds graft/, wires .claude/
graft build --deep               # optional LLM concept nodes + summaries (needs API key)
```

## Rules

### 1. Read the graph before reading files

When a task needs codebase understanding, consult `graft/` nodes first (summary +
"crux" excerpts + wiki-links). Reach for raw file reads only after the graph
points you at the right `file:line`.

### 2. Locate with `graft ask`

For "where does X happen / what handles Y", run:

```bash
graft ask "<task>"            # ranked nodes + exact file:line references
graft ask "<task>" --json     # machine-readable
graft ask "<task>" --in <scope>/   # narrow to one sub-project
```

Use the returned `file:line` targets directly instead of grepping blind.

### 3. Check blast radius before edits

Before changing a shared symbol, know who breaks:

```bash
graft callers <symbol>               # who references this symbol
graft callers <symbol> --direction out   # what it references
graft callers <symbol> -d N          # transitive impact to depth N
```

State the blast radius in one line before a cross-file change.

### 4. Prefer graft search/nav over ad-hoc scanning

```bash
graft grep "<regex>"          # exhaustive regex over indexed files (add -i --fixed for literal)
graft map                     # repo overview: directory clusters, hubs
graft skeleton <file>         # API surface (signatures only) of one file
```

These reuse the index (fewer tokens/tool calls than re-walking the tree).

### 5. Trust but verify freshness

Query commands auto-refresh via file hash/mtime, so answers reflect uncommitted
edits. If output looks stale, run `graft check` (fails if the graph drifted) or
`graft build --no-reuse` to re-parse. Never present a stale node as current.

### 6. Do not invent graph facts

If graft returns nothing for a query, say so and fall back to normal tools. Never
paraphrase a node that does not exist or a `file:line` graft did not return.

## When to skip graft

- Repo has no `graft/` folder and user has not asked to set it up.
- Task touches only one already-open file with no cross-file reach.
- User explicitly asks for a raw grep/read.

Skipping is a one-line note, not a silent choice.
