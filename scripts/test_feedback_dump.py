"""python scripts/test_feedback_dump.py — exit 0 = pass."""
import os
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import feedback_dump as fd  # noqa: E402

SCHEMA = (
    "CREATE TABLE llm_feedback (id INTEGER PRIMARY KEY, ts INTEGER, job_id TEXT, "
    "channel_id INTEGER, repo TEXT, backend TEXT, model TEXT, kind TEXT, text TEXT)"
)
ROWS = [
    (1, 1795000000, "j", 1, "C:\\1\\Foo Bar", "anvil", "m1", "tool", "crlf · bites"),
    (2, 1795500000, "j", 1, "git:github.com/x/cpp", "anvil", "m2", "rule", "serial items"),
    (3, 1795600000, "j", 1, "", "anvil", "m2", "friction", "lock"),
]


class T(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.db = Path(self.tmp.name) / "saengharness.db"
        c = sqlite3.connect(self.db)
        c.execute(SCHEMA)
        c.executemany("INSERT INTO llm_feedback VALUES (?,?,?,?,?,?,?,?,?)", ROWS)
        c.commit()
        c.close()

    def tearDown(self):
        self.tmp.cleanup()

    def test_short_repo(self):
        self.assertEqual(fd.short_repo("git:github.com/x/cpp"), "cpp")
        self.assertEqual(fd.short_repo("C:\\1\\Foo Bar"), "Foo Bar")
        self.assertEqual(fd.short_repo(""), "no repo")

    def test_query_filters(self):
        sql, args = fd.build_query("2026-11-23", "cpp", "rule")
        self.assertIn("ts >= ?", sql)
        self.assertEqual(args[1:], ["%cpp%", "rule"])
        with self.assertRaises(SystemExit):
            fd.build_query("not-a-date", None, None)
        with self.assertRaises(SystemExit):
            fd.build_query(None, None, "bogus")

    def test_renders_and_finds_db(self):
        self.assertEqual(fd.find_db(str(self.db)), self.db)
        self.assertIsNone(fd.find_db(str(self.db.with_name("missing.db"))))
        conn = sqlite3.connect(f"file:{self.db.as_posix()}?mode=ro", uri=True)
        # this db predates the version/role columns: it still dumps, both blank
        self.assertFalse(fd.has_role_columns(conn))
        rows = conn.execute(*fd.build_query(None, "cpp", None, None, False)).fetchall()
        md = fd.render_md(rows)
        self.assertIn("## #2 ", md)
        self.assertIn("[rule] cpp · anvil/m2", md)
        self.assertNotIn("#1 ", md)
        js = fd.render_json(rows)
        self.assertEqual(js.count("\n"), 1)
        self.assertIn('"kind": "rule"', js)
        self.assertIn('"fix": ""', js)
        self.assertFalse(fd.has_fix_column(conn))
        self.assertNotIn("Fix:", md)
        st = fd.stats(conn)
        conn.close()
        self.assertIn("3 rows", st)
        self.assertIn("no repo", st)

    def test_role_and_version_columns(self):
        c = sqlite3.connect(self.db)
        c.execute("ALTER TABLE llm_feedback ADD COLUMN version TEXT NOT NULL DEFAULT ''")
        c.execute("ALTER TABLE llm_feedback ADD COLUMN role TEXT NOT NULL DEFAULT ''")
        c.execute("UPDATE llm_feedback SET role = 'orchestrator', version = 'v1' WHERE id = 1")
        c.execute("UPDATE llm_feedback SET role = 'coder', version = 'v1' WHERE id = 2")
        c.commit()
        c.close()
        conn = sqlite3.connect(f"file:{self.db.as_posix()}?mode=ro", uri=True)
        self.assertTrue(fd.has_role_columns(conn))
        both = conn.execute(*fd.build_query(None, None, None)).fetchall()
        md = fd.render_md(both)
        self.assertIn("anvil/m1 orchestrator v1", md)
        self.assertIn("anvil/m2 coder v1", md)
        coder = conn.execute(*fd.build_query(None, None, None, "coder")).fetchall()
        self.assertEqual([r[0] for r in coder], [2])
        self.assertIn('"role": "coder"', fd.render_json(coder))
        self.assertIn("## by role", fd.stats(conn))
        conn.close()

    def test_fix_column_prints_a_fix_line_and_json_key(self):
        c = sqlite3.connect(self.db)
        c.execute("ALTER TABLE llm_feedback ADD COLUMN fix TEXT NOT NULL DEFAULT ''")
        c.execute("UPDATE llm_feedback SET fix = 'retry in the tool' WHERE id = 2")
        c.commit()
        c.close()
        conn = sqlite3.connect(f"file:{self.db.as_posix()}?mode=ro", uri=True)
        self.assertTrue(fd.has_fix_column(conn))
        rows = conn.execute(*fd.build_query(None, None, None, None, False, True)).fetchall()
        conn.close()
        md = fd.render_md(rows)
        self.assertEqual(md.count("Fix: "), 1)
        self.assertIn("\nFix: retry in the tool\n", md)
        self.assertIn('"fix": "retry in the tool"', fd.render_json(rows))

    def test_role_filter_on_an_old_db_is_refused(self):
        with self.assertRaises(SystemExit):
            fd.build_query(None, None, None, "coder", False)

    def test_env_candidates_order(self):
        old = dict(os.environ)
        try:
            os.environ["SAENGHARNESS_DATA_DIR"] = "/d"
            os.environ["SAENGHARNESS_CONFIG"] = "/c/config.toml"
            c = fd.candidates(None)
            self.assertEqual(c[0], Path("/d") / "saengharness.db")
            self.assertEqual(c[1], Path("/c") / "saengharness.db")
            self.assertEqual(c[-1].name, "saengharness.db")
            self.assertEqual(c[-1].parent.name, ".dev")
        finally:
            os.environ.clear()
            os.environ.update(old)


if __name__ == "__main__":
    unittest.main()
