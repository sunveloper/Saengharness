#!/usr/bin/env python3
"""Dump the bot's stored llm_feedback rows (what the models said slows them down) for triage.

Usage:
  python scripts/feedback_dump.py                 # every row, newest last, markdown
  python scripts/feedback_dump.py --since 2026-11-24
  python scripts/feedback_dump.py --repo cpp      # repo key substring (path or git:<remote>)
  python scripts/feedback_dump.py --kind tool     # tool | rule | friction | suggestion
  python scripts/feedback_dump.py --role coder    # the asked agent: orchestrator | coder | base3 | ...
  python scripts/feedback_dump.py --json          # one JSON object per line
  python scripts/feedback_dump.py --stats         # counts per repo / kind / model / role / version only
  python scripts/feedback_dump.py --db PATH       # explicit saengharness.db

DB lookup order: --db > $SAENGHARNESS_DATA_DIR/saengharness.db > dir of $SAENGHARNESS_CONFIG >
%LOCALAPPDATA%/Saengharness (Windows) or ~/.local/share/saengharness (else) > ./.dev (test bot).
Read-only (sqlite `mode=ro`), safe while the bot runs. Stdout is UTF-8 on every OS.
Rows stored before 2026-12-03 have no `fix` column (dumped with a blank fix); a non-empty fix prints as a `Fix: ...` line under the text.
Rows stored before 2026-11-27 have no `version` / `role` column (an old db is dumped with both
blank; `--role` on it exits 1). Exit 0 = rows printed (or none matched), 1 = no db found / no llm_feedback table / bad args.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import sqlite3
import sys
from pathlib import Path

KINDS = ("tool", "rule", "friction", "suggestion")


def candidates(explicit: str | None) -> list[Path]:
    """Every place a saengharness.db may sit, most specific first (no filesystem access)."""
    out: list[Path] = []
    if explicit:
        return [Path(explicit)]
    if d := os.environ.get("SAENGHARNESS_DATA_DIR"):
        out.append(Path(d) / "saengharness.db")
    if c := os.environ.get("SAENGHARNESS_CONFIG"):
        out.append(Path(c).parent / "saengharness.db")
    if la := os.environ.get("LOCALAPPDATA"):
        out.append(Path(la) / "Saengharness" / "saengharness.db")
    out.append(Path.home() / ".local" / "share" / "saengharness" / "saengharness.db")
    out.append(Path(__file__).resolve().parent.parent / ".dev" / "saengharness.db")
    return out


def find_db(explicit: str | None) -> Path | None:
    return next((p for p in candidates(explicit) if p.is_file()), None)


def short_repo(repo: str) -> str:
    """`git:github.com/x/cpp` -> `cpp`; `C:\\1\\Foo Bar` -> `Foo Bar`; `` -> `no repo`."""
    if not repo:
        return "no repo"
    return repo.replace("\\", "/").rstrip("/").rsplit("/", 1)[-1]


def has_role_columns(conn: sqlite3.Connection) -> bool:
    """True when llm_feedback has the `version` and `role` columns (added 2026-11-27)."""
    cols = {r[1] for r in conn.execute("PRAGMA table_info(llm_feedback)")}
    return {"version", "role"} <= cols


def has_fix_column(conn: sqlite3.Connection) -> bool:
    """True when llm_feedback has the `fix` column (added 2026-12-03)."""
    return "fix" in {r[1] for r in conn.execute("PRAGMA table_info(llm_feedback)")}


def build_query(
    since: str | None,
    repo: str | None,
    kind: str | None,
    role: str | None = None,
    new_cols: bool = True,
    has_fix: bool = False,
) -> tuple[str, list]:
    where, args = [], []
    if since:
        try:
            ts = int(dt.datetime.fromisoformat(since).timestamp())
        except ValueError as e:
            raise SystemExit(f"--since: not a date ({since}): {e}")
        where.append("ts >= ?")
        args.append(ts)
    if repo:
        where.append("repo LIKE ?")
        args.append(f"%{repo}%")
    if kind:
        if kind not in KINDS:
            raise SystemExit(f"--kind: one of {', '.join(KINDS)}")
        where.append("kind = ?")
        args.append(kind)
    if role is not None:
        if not new_cols:
            raise SystemExit("--role: this db has no role column (rows predate 2026-11-27)")
        where.append("role = ?")
        args.append(role)
    extra = "version, role" if new_cols else "'' AS version, '' AS role"
    fix = "fix" if has_fix else "'' AS fix"
    sql = f"SELECT id, ts, repo, backend, model, kind, text, {extra}, {fix} FROM llm_feedback"
    if where:
        sql += " WHERE " + " AND ".join(where)
    return sql + " ORDER BY id", args


def render_md(rows: list[tuple]) -> str:
    lines = []
    for id_, ts, repo, backend, model, kind, text, version, role, fix in rows:
        when = dt.datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M")
        who = f" {role}" if role else ""
        ver = f" {version}" if version else ""
        lines.append(f"## #{id_} {when} [{kind}] {short_repo(repo)} · {backend}/{model}{who}{ver}")
        lines.append(text.strip())
        if fix.strip():
            lines.append(f"Fix: {fix.strip()}")
        lines.append("")
    return "\n".join(lines).rstrip() + ("\n" if lines else "")


def render_json(rows: list[tuple]) -> str:
    keys = ("id", "ts", "repo", "backend", "model", "kind", "text", "version", "role", "fix")
    return "".join(json.dumps(dict(zip(keys, r)), ensure_ascii=False) + "\n" for r in rows)


def stats(conn: sqlite3.Connection) -> str:
    out = []
    cols = [("repo", "repo"), ("kind", "kind"), ("model", "model")]
    if has_role_columns(conn):
        cols += [("role", "role"), ("version", "version")]
    for label, col in cols:
        out.append(f"## by {label}")
        for v, n in conn.execute(
            f"SELECT {col}, COUNT(*) FROM llm_feedback GROUP BY {col} ORDER BY 2 DESC"
        ):
            out.append(f"- {n:>3}  {short_repo(v) if col == 'repo' else v}")
    total, lo, hi = conn.execute("SELECT COUNT(*), MIN(ts), MAX(ts) FROM llm_feedback").fetchone()
    span = (
        f"{dt.date.fromtimestamp(lo)} → {dt.date.fromtimestamp(hi)}" if total else "no rows"
    )
    out.insert(0, f"# llm_feedback: {total} rows, {span}")
    return "\n".join(out) + "\n"


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--db")
    ap.add_argument("--since", help="ISO date, rows at or after it")
    ap.add_argument("--repo", help="substring of the repo key")
    ap.add_argument("--kind", choices=KINDS)
    ap.add_argument("--role", help="the agent that answered (orchestrator, coder, base3, ...)")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--stats", action="store_true")
    a = ap.parse_args(argv)

    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")

    db = find_db(a.db)
    if db is None:
        tried = "\n  ".join(str(p) for p in candidates(a.db))
        print(f"feedback_dump: no saengharness.db found; tried:\n  {tried}", file=sys.stderr)
        return 1
    try:
        conn = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True)
        if a.stats:
            sys.stdout.write(stats(conn))
            return 0
        sql, args = build_query(a.since, a.repo, a.kind, a.role, has_role_columns(conn), has_fix_column(conn))
        rows = conn.execute(sql, args).fetchall()
    except sqlite3.Error as e:
        print(f"feedback_dump: {db}: {e}", file=sys.stderr)
        return 1
    sys.stdout.write(render_json(rows) if a.json else render_md(rows))
    if not a.json:
        print(f"<!-- {len(rows)} rows from {db} -->")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
