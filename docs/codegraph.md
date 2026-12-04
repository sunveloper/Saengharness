# Codegraph

Code: `crates/common/src/codegraph.rs` (index, queries, repo map, findings),
`codegraph/parse.rs` (tree-sitter specs, non-Python walker), `codegraph/python.rs` (Python
pipeline, CPython-matching rejects, `py_param_defaults`), `codegraph/folded.rs` (outline,
unfold, available symbols), `crates/common/src/ngram.rs`.
Tests: `crates/common/tests/{codegraph_index,codegraph_parse,codegraph_folded,ngram}.rs`.

## Storage
- DB `<repo>/.git/saengharness-codegraph.db` via `store::open` (WAL, migration crate `codegraph`).
  `db_path_for` = `None` when the path is not a dir or `.git` is a file (worktree/submodule).
- Tables: `files(path, mtime_ns, size, lang)`, `symbols(id, path, name, qualname, kind, lineno,
  end_lineno, signature)`, `calls(caller_id, callee_name, lineno)`, `imports(path, module, name,
  lineno)`. Paths repo-relative, `/`-separated.

## Languages
- Indexed: `.py`, `.ts`/`.mts`/`.cts`, `.tsx`, `.js`/`.jsx`/`.mjs`/`.cjs`, `.rs` (`indexable_suffixes()`).
- Outline/unfold only: Go, Java, C, C++, C#, Ruby (`read_suffixes()`); never in `files`.
- Python goes through `python::pipeline`: CRLF/CR normalised, NUL rejected, f-string `:=` blanked,
  continuation lines left of the block indent re-padded, then CPython-rejected code (py2 syntax,
  bad indent incl. an indent not after a block `:`, arg order, BOM, ...) returns `None`
  (counted `unparsable`). Names NFKC-normalised.
- Parsing runs on a 64 MiB scoped thread (`parse::deep`): deep nesting never overflows the stack.

## Index (`index_repo(repo, timeout_s, max_files)`)
- Sorted walk, no symlinked dirs, skips `.git` and `is_ignored_path` (node_modules, vendor, dist,
  build, out, target, venvs, `__pycache__`, site-packages, migrations, .next, coverage, minified,
  maps, lockfiles).
- Incremental: reparses only files whose (mtime_ns, size) changed; all parsing first, then one
  `store::write` transaction (the closure may rerun on busy).
- Incomplete (`complete=false`, nothing pruned) on: no `.git` dir, `timeout_s == 0` or elapsed >
  timeout (`index budget of {N}s exhausted`), more than `max_files` files (`file cap of {N}
  reached`; exactly N is complete), sqlite error (`sqlite error: ...`).
- Complete runs delete rows of files no longer seen (`removed`).

## Queries
- `symbols_for(repo, &[names])`, `callers_of(repo, name)` (bare callee name match). Any error: empty.
- `repo_map(repo, prompt, max_chars, n)`: header `[Repo map — auto-generated, deterministic, may be
  incomplete]`, one block per file `path\n  name(sig) L<n>  ...` (top-level, no methods, max 40),
  whole blocks only. Ranking: char n-gram overlap of prompt vs `path + names`; test paths x0.5
  unless the prompt mentions tests (`test|spec|pytest|jest|vitest|suite|เทส`); unranked files by
  symbol count.
- `build_repo_map(repo, prompt, &Settings)`: index then map; `""` when disabled, not a dir, or
  the index is incomplete.
- `changed_symbol_callers(repo, by_file, before)`: for each added line, the innermost enclosing
  symbol; reports when its parameter list differs from `before`'s, callers exist outside the
  changed files, and the change is not an append of defaulted/`*`/`/` params (Python only, via
  `py_param_defaults`). `__init__` looks up its class name. No `before`: nothing.
  Line: ``{path}:{line} signature of `{qual}` changed {old} -> {new}; callers not updated: a:1, ... (+N more)``
  plus ` — name is defined more than once, so some may be unrelated` when ambiguous.

## Folded views (pure)
- `render_outline(path, src, max_chars)`, `render_unfold(path, src, name)` (qualname first, then
  bare name; carries the comment block above; `#`-comments only for Python/Ruby so C `#include`
  is not swallowed), `render_available_symbols(path, src, missed, max_bytes)` (ranked by
  `sequence_ratio` = difflib `SequenceMatcher.ratio`, ends with `AVAILABLE_MARKER` when cut).

## Settings (`codegraph::Settings::from_settings`)
| Key | Default | Range |
|---|---|---|
| `SAENGHARNESS_CODEGRAPH` | true | bool |
| `SAENGHARNESS_CODEGRAPH_TIMEOUT_S` | 20 | 1..600 |
| `SAENGHARNESS_CODEGRAPH_MAX_FILES` | 3000 | 10..100000 |
| `SAENGHARNESS_CODEGRAPH_MAX_CHARS` | 2000 | 200..20000 |
| `SAENGHARNESS_NGRAM_N` | 3 | 2..6 |

## Notes
- tree-sitter parses Python (CPython-compatible rejects in `python.rs`).
- File cap marks the index incomplete instead of silently truncating; no prune.
- `caller_findings` (git diff wrapper) lives in `crates/common/src/codegraph/diff.rs`
  (`capture_baseline`, `added_lines_since`, `caller_findings`, `scan_job_diff`; tests
  `crates/common/tests/codegraph_diff.rs`). Tracked files only (untracked skipped). Not called at
  job end yet: the job loop must take a `Baseline` before the run and pass findings on after.

## Log lines
| Level | Message | Fields | When |
|---|---|---|---|
| INFO | `codegraph: index started` | `path` | `index_repo` entry |
| INFO | `codegraph: indexed` | `path`, `count` (parsed), `ms`, `outcome` | `index_repo` end |
| WARN | `codegraph: index incomplete` | `path`, `reason` | budget, cap, no `.git`, sqlite |
| WARN | `codegraph: sqlite error` | `path`, `error` | open/query/write failure |
| WARN | `codegraph: set_language failed` | `error`, `reason` | grammar load failed (`parse.rs`, `python.rs`); file yields no parse |
| INFO | `codegraph: map skipped` | `path`, `reason=disabled` | `SAENGHARNESS_CODEGRAPH=false` |
| WARN | `codegraph: map skipped` | `path`, `reason` | not a dir, index incomplete |
| INFO | `codegraph: diff scanned` | `path`, `findings` | `scan_job_diff` with the graph on |

Parsers and renders log nothing.
