//! Parser of docs/smoke-checks.md, shared by `smoke` and `check-tests`:
//! `- [ ] S<m>.<k> | <smoke ref or todo or owner> | <what it proves>`, a smoke ref being a test ref
//! (`<package>[/<integration target>]::<test path>`) into `tests/smoke_*.rs`; frozen owner rows
//! `L<m>.<k>` only up to M3 (owner, 2026-10-22: smoke tests replace live checks); a ticked row adds
//! `| YYYY-MM-DD`.

use crate::util::{self, DocLine};
use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TestRef {
    pub package: String,
    pub target: Option<String>,
    pub path: String,
}

impl fmt::Display for TestRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.target {
            Some(t) => write!(f, "{}/{t}::{}", self.package, self.path),
            None => write!(f, "{}::{}", self.package, self.path),
        }
    }
}

impl TestRef {
    /// The ref as cargo runs it, given the package's `[[test]]` names: a target that is a module
    /// of the bundled `all` binary (docs/dev-scripts.md#test-layout) becomes `all` +
    /// `<target>::<path>`; a declared target, a unit test or an unbundled package is unchanged.
    pub fn in_targets(&self, targets: &BTreeSet<String>) -> TestRef {
        match &self.target {
            Some(t) if !targets.contains(t) && targets.contains("all") => TestRef {
                package: self.package.clone(),
                target: Some("all".into()),
                path: format!("{t}::{}", self.path),
            },
            _ => self.clone(),
        }
    }
}

/// `[[test]]` names of `package`'s manifest (`saengharness` = root, `xtask`, else `crates/<name>`).
pub fn test_targets(root: &Path, package: &str) -> Result<BTreeSet<String>, String> {
    let manifest = match package {
        "saengharness" => root.join("Cargo.toml"),
        "xtask" => root.join("xtask").join("Cargo.toml"),
        p => root.join("crates").join(p).join("Cargo.toml"),
    };
    test_targets_in(&util::read(&manifest)?)
        .map_err(|e| format!("{}: {e}", util::rel(root, &manifest)))
}

pub fn test_targets_in(manifest: &str) -> Result<BTreeSet<String>, String> {
    let table: toml::Table = manifest
        .parse()
        .map_err(|e: toml::de::Error| e.to_string())?;
    let tests = table.get("test").and_then(toml::Value::as_array);
    Ok(tests
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("name")?.as_str().map(String::from))
        .collect())
}

/// Last milestone with owner-run live rows; later milestones close on smoke rows.
pub const LIVE_LAST: u32 = 3;

/// One `L<m>.<k>` / `S<m>.<k>` row of smoke-checks.md; `smoke` is `None` for live and todo rows.
#[derive(Debug, PartialEq)]
pub struct DocRow {
    pub line: usize,
    pub id: String,
    pub milestone: u32,
    pub ticked: bool,
    pub smoke: Option<TestRef>,
    /// Ref `owner`: a check only the owner can run (soak); `xtask smoke` lists it and never
    /// fails on it.
    pub owner: bool,
}

/// `<package>[/<integration target>]::<test path>`.
pub fn parse_test_ref(r: &str) -> Result<TestRef, String> {
    let bad = || format!("test ref {r:?} is not <package>[/<target>]::<test path>");
    let (left, path) = r.split_once("::").ok_or_else(bad)?;
    let (package, target) = match left.split_once('/') {
        Some((p, t)) => (p, Some(t)),
        None => (left, None),
    };
    let name = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let segment = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    if !name(package) || !target.is_none_or(name) || !path.split("::").all(segment) {
        return Err(bad());
    }
    Ok(TestRef {
        package: package.into(),
        target: target.map(Into::into),
        path: path.into(),
    })
}

/// The milestone of `<prefix><m>.<k>`; `None` = not that shape.
fn check_id(prefix: char, id: &str) -> Option<u32> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (m, k) = id.strip_prefix(prefix)?.split_once('.')?;
    (digits(m) && digits(k)).then(|| m.parse().ok())?
}

fn retired(id: &str) -> String {
    format!("live id {id} retired: M4 on uses smoke rows S<m>.<k>")
}

pub(crate) fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !digits(0..4)
        || !digits(5..7)
        || !digits(8..10)
    {
        return false;
    }
    let (month, day): (u32, u32) = (s[5..7].parse().unwrap_or(0), s[8..10].parse().unwrap_or(0));
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

/// The smoke-row ref of an owner-run check (S9.2: soak).
pub const OWNER_REF: &str = "owner";

/// Every checkbox row of smoke-checks.md, plus failures.
pub fn parse_checks_doc(label: &str, text: &str) -> (Vec<DocRow>, Vec<String>) {
    let (mut rows, mut fails) = (Vec::<DocRow>::new(), Vec::new());
    for DocLine { number, text, .. } in util::doc_lines(text).0 {
        let (ticked, rest) = match util::checkbox(text) {
            None => continue,
            Some(Err(e)) => {
                fails.push(format!("{label}:{number}: {e}"));
                continue;
            }
            Some(Ok(row)) => row,
        };
        let f: Vec<&str> = rest.split('|').map(str::trim).collect();
        let id = f[0];
        let (smoke_row, milestone) = match (check_id('L', id), check_id('S', id)) {
            (Some(m), _) => (false, m),
            (_, Some(m)) => (true, m),
            _ => {
                let want = "is not L<m>.<k> or S<m>.<k>";
                fails.push(format!("{label}:{number}: check id {id:?} {want}"));
                continue;
            }
        };
        if !smoke_row && milestone > LIVE_LAST {
            fails.push(format!("{label}:{number}: {}", retired(id)));
            continue;
        }
        let duplicate = rows.iter().any(|r| r.id == id);
        if duplicate {
            fails.push(format!("{label}:{number}: duplicate check id {id}"));
        }
        if f.len() < 3 {
            let want = "<id> | <action or smoke ref> | <expected result>";
            fails.push(format!("{label}:{number}: {id} needs 3 fields: {want}"));
        } else if ticked && !(f.len() >= 4 && is_date(f[f.len() - 1])) {
            fails.push(format!(
                "{label}:{number}: ticked {id} needs a 4th field YYYY-MM-DD"
            ));
        }
        let smoke = match (smoke_row, f.get(1)) {
            (true, Some(r)) if *r != "todo" && *r != OWNER_REF => match parse_test_ref(r) {
                Ok(t) if t.target.as_deref().is_some_and(|t| t.starts_with("smoke_")) => Some(t),
                Ok(t) => {
                    let why = "is not a tests/smoke_*.rs test";
                    fails.push(format!("{label}:{number}: {id}: {t} {why}"));
                    None
                }
                Err(e) => {
                    fails.push(format!("{label}:{number}: {id}: {e}"));
                    None
                }
            },
            _ => None,
        };
        if !duplicate {
            rows.push(DocRow {
                line: number,
                id: id.into(),
                milestone,
                ticked,
                smoke,
                owner: smoke_row && f.get(1) == Some(&OWNER_REF),
            });
        }
    }
    (rows, fails)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_targets_maps_unbundled_targets_to_all_and_display_keeps_refs() {
        let targets: BTreeSet<String> = ["all".to_string()].into();
        let r = TestRef {
            package: "bot".to_string(),
            target: Some("dashboard".to_string()),
            path: "shows".to_string(),
        };
        assert_eq!(
            r.in_targets(&targets).to_string(),
            "bot/all::dashboard::shows"
        );
        let bare = TestRef {
            package: "bot".to_string(),
            target: None,
            path: "shows".to_string(),
        };
        assert_eq!(bare.in_targets(&targets).to_string(), "bot::shows");
        let declared: BTreeSet<String> = ["rule_hook".to_string()].into();
        assert_eq!(r.in_targets(&declared).target.as_deref(), Some("dashboard"));
    }

    #[test]
    fn test_targets_in_reads_bundled_and_declared_targets() {
        let manifest = "[package]\nname = \"t\"\nautotests = false\n\n[[test]]\nname = \"all\"\npath = \"tests/all.rs\"\n\n[[test]]\nname = \"rule_hook\"\npath = \"tests/rule_hook.rs\"\n";
        let targets = test_targets_in(manifest).unwrap();
        assert!(targets.contains("all") && targets.contains("rule_hook"));
        assert!(test_targets_in("not = = toml").is_err());
    }

    #[test]
    fn test_refs_parse_or_fail() {
        let full = "common/store_migrations::fresh_db_gets_every_step";
        let r = parse_test_ref(full).expect("valid ref");
        assert_eq!(r.target.as_deref(), Some("store_migrations"));
        assert_eq!(r.to_string(), full);
        assert_eq!(
            parse_test_ref("common::config::tests::flatten_sections_and_top_level").map(|r| r.path),
            Ok("config::tests::flatten_sections_and_top_level".to_string())
        );
        for bad in [
            "common",
            "common::",
            "::x",
            "a/::x",
            "a::b c",
            "a::b::",
            "bad pkg::x",
        ] {
            assert!(parse_test_ref(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn checks_doc_rows_need_ids_fields_refs_and_dates() {
        let text = "## M1
- [ ] L1.1 | run !ping | bot replies
- [x] L1.2 | run !help | lists commands | 2026-10-20
- [x] L1.3 | run x | y
- [x] L1.4 | run x | y | 2026-13-01
- [ ] L1.1 | dup | dup
- [ ] L1 | bad | id
- [ ] L1.5 | only two
- [ ] L4.1 | x | y
- [x] S4.1 | saengharness/smoke_memory::a | proves | 2026-10-22
- [ ] S4.2 | todo | later
- [ ] S4.3 | saengharness/config_cli::a | x
- [ ] S4.4 | bad ref | x
";
        let (rows, fails) = parse_checks_doc("lc", text);
        assert_eq!(
            rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            [
                "L1.1", "L1.2", "L1.3", "L1.4", "L1.5", "S4.1", "S4.2", "S4.3", "S4.4"
            ]
        );
        assert_eq!(rows[5].milestone, 4);
        assert!(rows[5].ticked);
        assert_eq!(
            rows[5].smoke.as_ref().map(ToString::to_string).as_deref(),
            Some("saengharness/smoke_memory::a")
        );
        assert!(rows[6].smoke.is_none() && rows[0].smoke.is_none());
        assert_eq!(
            fails,
            [
                "lc:4: ticked L1.3 needs a 4th field YYYY-MM-DD",
                "lc:5: ticked L1.4 needs a 4th field YYYY-MM-DD",
                "lc:6: duplicate check id L1.1",
                "lc:7: check id \"L1\" is not L<m>.<k> or S<m>.<k>",
                "lc:8: L1.5 needs 3 fields: <id> | <action or smoke ref> | <expected result>",
                "lc:9: live id L4.1 retired: M4 on uses smoke rows S<m>.<k>",
                "lc:12: S4.3: saengharness/config_cli::a is not a tests/smoke_*.rs test",
                "lc:13: S4.4: test ref \"bad ref\" is not <package>[/<target>]::<test path>",
            ]
        );
        assert!(is_date("2026-02-30") && is_date("2026-10-20"));
        assert!(!is_date("2026-1-01") && !is_date("2026-00-10") && !is_date("2026-10-32"));
    }

    #[test]
    fn a_bundled_target_runs_as_a_module_of_all() {
        let targets = test_targets_in(
            "[package]\n\n[[test]]\nname = \"all\"\n\n[[test]]\nname = \"rule_hook\"\n",
        )
        .unwrap();
        let r = |t: Option<&str>| TestRef {
            package: "h".into(),
            target: t.map(Into::into),
            path: "a::b".into(),
        };
        assert_eq!(
            r(Some("tools")).in_targets(&targets),
            TestRef {
                target: Some("all".into()),
                path: "tools::a::b".into(),
                ..r(None)
            }
        );
        assert_eq!(
            r(Some("rule_hook")).in_targets(&targets),
            r(Some("rule_hook"))
        );
        assert_eq!(r(None).in_targets(&targets), r(None));
        let unbundled = test_targets_in("[package]\n").unwrap();
        assert_eq!(r(Some("tools")).in_targets(&unbundled), r(Some("tools")));
    }

    #[test]
    fn an_owner_row_needs_no_smoke_ref() {
        let text = "## M9
- [ ] S9.2 | owner | soak
- [x] S9.3 | owner | other | 2026-11-02
";
        let (rows, fails) = parse_checks_doc("lc", text);
        assert!(fails.is_empty(), "{fails:?}");
        assert!(rows.iter().all(|r| r.owner && r.smoke.is_none()));
    }
}
