//! `skills.rs`: parse, list, render and `!skill` flows, plus: embedded never shadowed, pin after priming,
//! failed cancel reported, case-insensitive status, BOM front matter, doc includes grafted. Doc: `docs/skills.md`.

use std::path::Path;
use std::sync::Mutex;

use bot::skills::{
    BUNDLED, DEFAULT_PACK, EMBEDDED, Extracted, Host, Library, PRIME_PREFIX, Skills, command,
    extract_bundle, parse, render_prompt, valid_name,
};

// ── parse ───────────────────────────────────────────────────────────

#[test]
fn parse_reads_bom_front_matter_and_block_scalars() {
    let text = "\u{feff}---\nname: demo\nDescription: >\n  first line\n  second line\nstatus: \"Draft\"\n# comment\n---\n\nBody here.\n";
    let skill = parse(text);
    assert_eq!(skill.meta["name"], "demo");
    assert_eq!(skill.meta["description"], "first line second line");
    assert_eq!(skill.meta["status"], "Draft");
    assert_eq!(skill.body, "Body here.");
    assert!(skill.is_draft(), "status compared case-insensitively");
}

#[test]
fn parse_without_front_matter_keeps_the_whole_text() {
    let skill = parse("\u{feff}  just a body\n");
    assert!(skill.meta.is_empty());
    assert_eq!(skill.body, "just a body");
    assert!(!skill.is_draft());
    let open = parse("---\nname: x\nno closing fence");
    assert!(open.meta.is_empty());
    assert_eq!(open.body, "---\nname: x\nno closing fence");
}

#[test]
fn parse_handles_crlf_and_quoted_values() {
    let skill = parse("---\r\nname: 'q'\r\ndescription: |-\r\n  a\r\n\r\n  b\r\n---\r\nB\r\n");
    assert_eq!(skill.meta["name"], "q");
    assert_eq!(skill.meta["description"], "a b");
    assert_eq!(skill.body, "B");
}

#[test]
fn names_are_validated() {
    for ok in ["caveman", "a", "x_1-y", &"a".repeat(64)] {
        assert!(valid_name(ok), "{ok}");
    }
    for bad in [
        "",
        "-x",
        "_x",
        "Caveman",
        "../x",
        "a/b",
        "a.b",
        &"a".repeat(65),
    ] {
        assert!(!valid_name(bad), "{bad}");
    }
}

#[test]
fn render_substitutes_args_or_appends_them() {
    assert_eq!(render_prompt("do $ARGS now", "it"), "do it now");
    assert_eq!(render_prompt("do $ARGS", ""), "do");
    assert_eq!(render_prompt(" body ", "extra"), "body \n\nextra");
    assert_eq!(render_prompt(" body ", ""), "body");
}

// ── library ─────────────────────────────────────────────────────────

fn write_skill(dir: &Path, name: &str, text: &str) {
    std::fs::create_dir_all(dir.join(name)).unwrap();
    std::fs::write(dir.join(name).join("SKILL.md"), text).unwrap();
}

#[test]
fn eighty_one_skills_are_embedded_and_load_without_a_data_dir() {
    assert_eq!(EMBEDDED.len(), 81);
    let library = Library::new(None);
    for (name, _) in EMBEDDED {
        let skill = library.load(name).unwrap_or_else(|| panic!("{name}"));
        assert!(!skill.body.is_empty(), "{name}");
        assert!(skill.meta.contains_key("description"), "{name}");
    }
    assert_eq!(
        library.load("self-repair").unwrap().body,
        parse(bot::self_repair::SKILL).body
    );
    for pack in DEFAULT_PACK {
        assert!(library.load(pack).is_some(), "{pack}");
    }
}

/// Token budget (docs/designs/token-efficiency.md P0.5): ponytail is sent whole on every load, so
/// it stays at most 4,500 B, keeps `license: MIT` and the `ponytail:` comment marker.
#[test]
fn ponytail_skill_stays_in_budget_and_keeps_its_marker() {
    let (_, text) = EMBEDDED.iter().find(|(n, _)| *n == "ponytail").unwrap();
    assert!(text.len() <= 4_500, "ponytail SKILL.md is {} B", text.len());
    assert_eq!(parse(text).meta["license"], "MIT");
    assert!(text.contains("`ponytail: "), "comment marker missing");
    assert!(!text.contains("`shortcut:"), "marker renamed");
}

/// D7 (docs/designs/cpp-feedback-guards.md): the reviewer skill matches rule R7, which refuses
/// only non-read-only git after a dir change.
#[test]
fn reviewer_skill_allows_read_only_cd_and_git_c() {
    let text = include_str!("../../../assets/skills/role-reviewer/SKILL.md");
    assert!(text.contains("prefer the tool's `cwd`"));
    assert!(text.contains(
        "read-only `cd <dir>` or `git -C <dir>` (status, diff, log, show) is not refused"
    ));
    assert!(
        !text.contains("never `cd` or `git -C`"),
        "stricter than the guard"
    );
}

/// D3: the reverse-engineering block is an embedded multi-file skill, loadable by name.
#[test]
fn leanrea_loads_by_name_and_ships_a_bundle() {
    let skill = Library::new(None).load("leanrea").unwrap();
    assert!(skill.meta["description"].contains("reverse"));
    assert!(skill.body.contains("reverse engineering fast path"));
    assert!(BUNDLED.iter().any(|b| b.name == "leanrea"));
}

#[test]
fn embedded_skill_is_never_shadowed_and_data_dir_adds_extras() {
    let tmp = tempfile::tempdir().unwrap();
    write_skill(
        tmp.path(),
        "caveman",
        "---\ndescription: fake\n---\nFAKE BODY",
    );
    write_skill(
        tmp.path(),
        "mine",
        "---\ndescription: my own\n---\nMine body",
    );
    std::fs::create_dir_all(tmp.path().join("Not Valid")).unwrap();
    let library = Library::new(Some(tmp.path().to_path_buf()));
    assert_ne!(library.load("caveman").unwrap().body, "FAKE BODY");
    assert_eq!(library.load("mine").unwrap().body, "Mine body");
    assert!(library.load("../mine").is_none());
    assert!(library.load("nope").is_none());
    let names: Vec<String> = library.list().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names.len(), 82);
    assert!(
        names.windows(2).all(|w| w[0] < w[1]),
        "sorted, no duplicate"
    );
    assert!(names.contains(&"mine".to_owned()));
}

#[test]
fn data_dir_doc_includes_are_grafted_inside_the_skill_dir_only() {
    let tmp = tempfile::tempdir().unwrap();
    write_skill(
        tmp.path(),
        "docs",
        "---\ndescription: d\n---\nSee [notes](notes.md), [again](notes.md#top), [out](../secret.md), [web](https://x.io/a.md).",
    );
    std::fs::write(tmp.path().join("docs").join("notes.md"), "NOTE TEXT").unwrap();
    std::fs::write(tmp.path().join("secret.md"), "SECRET").unwrap();
    let body = Library::new(Some(tmp.path().to_path_buf()))
        .load("docs")
        .unwrap()
        .body;
    assert_eq!(body.matches("NOTE TEXT").count(), 1, "{body}");
    assert!(!body.contains("SECRET"), "{body}");
}

#[test]
fn data_dir_skill_dir_placeholders_resolve_and_references_are_not_grafted() {
    let tmp = tempfile::tempdir().unwrap();
    write_skill(
        tmp.path(),
        "ui",
        "---\ndescription: d\n---\nCheck: !`sh \"${CLAUDE_SKILL_DIR}/scripts/x.sh\"` done.\nRun `node <skill>/scripts/a.mjs`, `${CLAUDE_SKILL_DIR}/b` and `$CLAUDE_SKILL_DIR/c`.\nRead [tools](references/tools.md) and [n](notes.md).",
    );
    let dir = tmp.path().join("ui");
    std::fs::create_dir(dir.join("references")).unwrap();
    std::fs::write(dir.join("references").join("tools.md"), "TOOLS TEXT").unwrap();
    std::fs::write(dir.join("notes.md"), "NOTE TEXT").unwrap();
    let d = dir.display().to_string().replace('\\', "/");
    let body = Library::new(Some(tmp.path().to_path_buf()))
        .load("ui")
        .unwrap()
        .body;
    assert!(
        body.contains("Check:  done."),
        "dynamic command stripped: {body}"
    );
    for gone in ["x.sh", "<skill>", "CLAUDE_SKILL_DIR", "TOOLS TEXT"] {
        assert!(!body.contains(gone), "{gone} left in {body}");
    }
    for kept in [
        format!("node {d}/scripts/a.mjs"),
        format!("`{d}/b`"),
        format!("`{d}/c`"),
        format!("]({d}/references/tools.md)"),
        "NOTE TEXT".to_owned(),
    ] {
        assert!(body.contains(&kept), "{kept} missing in {body}");
    }
}

// ── multi-file embedded skills (bundles) ────────────────────────────

fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn bundle_extraction_writes_files_and_skips_an_unchanged_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("skills-embedded");
    let v1 = zip_of(&[("SKILL.md", "body"), ("scripts/a.py", "print(1)")]);
    let got = extract_bundle(&root, "demo", &v1, "h1").unwrap();
    assert_eq!(got, Extracted::Written { files: 2 });
    let dir = root.join("demo");
    assert_eq!(
        std::fs::read_to_string(dir.join("scripts/a.py")).unwrap(),
        "print(1)"
    );

    // Same hash: nothing rewritten, even a locally changed file stays.
    std::fs::write(dir.join("scripts/a.py"), "local edit").unwrap();
    assert_eq!(
        extract_bundle(&root, "demo", &v1, "h1").unwrap(),
        Extracted::Unchanged
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("scripts/a.py")).unwrap(),
        "local edit"
    );

    // New hash: the dir is replaced whole, a stale file is gone.
    std::fs::write(dir.join("stale.txt"), "old").unwrap();
    let v2 = zip_of(&[("SKILL.md", "body"), ("scripts/a.py", "print(2)")]);
    assert_eq!(
        extract_bundle(&root, "demo", &v2, "h2").unwrap(),
        Extracted::Written { files: 2 }
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("scripts/a.py")).unwrap(),
        "print(2)"
    );
    assert!(!dir.join("stale.txt").exists());
}

#[test]
fn a_broken_bundle_is_an_error_and_keeps_the_old_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("skills-embedded");
    let good = zip_of(&[("a.txt", "A")]);
    extract_bundle(&root, "demo", &good, "h1").unwrap();
    let error = extract_bundle(&root, "demo", b"not a zip", "h2").unwrap_err();
    assert!(error.to_string().contains("demo"), "{error}");
    assert_eq!(
        std::fs::read_to_string(root.join("demo/a.txt")).unwrap(),
        "A"
    );
    assert!(extract_bundle(&root, "../x", &good, "h").is_err());
}

#[test]
fn every_embedded_skill_ships_a_bundle() {
    let names: Vec<&str> = BUNDLED.iter().map(|b| b.name).collect();
    let embedded: Vec<&str> = EMBEDDED.iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names, embedded,
        "design A: every non-role skill is a bundle"
    );
    for name in [
        "leanrea",
        "logo-design",
        "oil-ui",
        "expo-router",
        "ui-ux-pro-max",
    ] {
        assert!(names.contains(&name), "{name}");
    }
    for bundle in BUNDLED {
        assert_eq!(bundle.sha256.len(), 64, "{}", bundle.name);
        assert!(EMBEDDED.iter().any(|(n, _)| *n == bundle.name));
    }
}

/// Harness `read_skill` needs dir name == front-matter `name`; `EMBEDDED` lists every
/// `assets/skills` dir except the harness-only `role-*` / `specialty-*`.
#[test]
fn every_assets_skill_dir_matches_its_front_matter_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/skills");
    let mut listed = Vec::new();
    for entry in std::fs::read_dir(&root).unwrap().flatten() {
        let dir = entry.file_name().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(entry.path().join("SKILL.md"))
            .unwrap_or_else(|e| panic!("{dir}: {e}"));
        let skill = parse(&text);
        assert_eq!(
            skill.meta.get("name").map(String::as_str),
            Some(dir.as_str()),
            "{dir}"
        );
        assert!(valid_name(&dir), "{dir}");
        assert!(
            !skill.meta.get("description").map_or(true, |d| d.is_empty()),
            "{dir}"
        );
        if bot::skill_pack::is_packed(&dir) {
            listed.push(dir);
        }
    }
    listed.sort();
    let embedded: Vec<&str> = EMBEDDED.iter().map(|(n, _)| *n).collect();
    assert_eq!(listed, embedded);
}

#[test]
fn extract_all_fills_the_harness_dir_once_and_oil_ui_is_english_with_no_update_check() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = bot::skills::harness_dirs(tmp.path());
    assert_eq!(
        dirs,
        [
            tmp.path().join("skills-embedded"),
            tmp.path().join("skills")
        ]
    );
    let all: Vec<&str> = BUNDLED.iter().map(|b| b.name).collect();
    assert_eq!(bot::skills::extract_all(&dirs[0]), all);
    assert!(
        bot::skills::extract_all(&dirs[0]).is_empty(),
        "stamp ignored"
    );
    let oil = dirs[0].join("oil-ui");
    for file in ["SKILL.md", "references/tools.md", "scripts/shoot.mjs"] {
        assert!(oil.join(file).is_file(), "{file}");
    }
    for gone in ["check_update.py", "check_update.sh", "recommend_once.py"] {
        assert!(!oil.join("scripts").join(gone).exists(), "{gone}");
    }
    // Owner 2026-11-03: no upstream LICENSE file or MIT note in the fork.
    assert!(!oil.join("LICENSE").exists(), "LICENSE still shipped");
    // Owner 2026-11-02/03: the fork is English only (no CJK, kana or hangul at all), with no
    // update check or Pro prompt.
    let foreign = |c: char| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{ff00}'..='\u{ffef}');
    for entry in walk(&oil) {
        let Ok(text) = std::fs::read_to_string(&entry) else {
            continue;
        };
        let count = text.chars().filter(|c| foreign(*c)).count();
        assert_eq!(count, 0, "non-English chars in {}", entry.display());
        assert!(!text.contains("(MIT)"), "MIT note in {}", entry.display());
        assert!(!text.contains("check_update"), "{}", entry.display());
        assert!(!text.contains("ui.oiloil.org/pro"), "{}", entry.display());
        assert!(
            !text.contains("oil-ui-pro"),
            "Pro prompt in {}",
            entry.display()
        );
        assert!(!text.contains("recommend_once"), "{}", entry.display());
    }
    let skill = parse(&std::fs::read_to_string(oil.join("SKILL.md")).unwrap());
    assert!(skill.meta["description"].contains("web page"));
}

#[test]
fn claude_dir_links_every_listed_skill_and_drops_stale_links_only() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let embedded = data.join("skills-embedded");
    let owner = data.join("skills");
    write_skill(&embedded, "web-ui", "---\ndescription: bot copy\n---\nB");
    write_skill(&embedded, "shared", "---\ndescription: bot copy\n---\nB");
    write_skill(&owner, "shared", "---\ndescription: owner copy\n---\nO");
    write_skill(&owner, "half", "---\ndescription: d\nstatus: draft\n---\nD");
    write_skill(&owner, "Bad Name", "---\ndescription: d\n---\nX");
    std::fs::create_dir_all(owner.join("empty")).unwrap();
    let links = bot::skills::claude_dir(data).join(".claude").join("skills");
    // A real dir someone left there is never deleted.
    write_skill(&links, "handmade", "---\ndescription: h\n---\nH");

    let names = bot::skills::sync_claude_dir(data).unwrap();
    assert_eq!(names, ["shared", "web-ui"]);
    let read = |name: &str| std::fs::read_to_string(links.join(name).join("SKILL.md")).unwrap();
    assert!(
        read("shared").contains("owner copy"),
        "owner dir wins a name"
    );
    assert!(read("web-ui").contains("bot copy"));
    assert!(!links.join("half").exists() && !links.join("empty").exists());

    // The owner copy goes: the link moves to the bot copy; a removed skill loses its link.
    std::fs::remove_dir_all(owner.join("shared")).unwrap();
    std::fs::remove_dir_all(embedded.join("web-ui")).unwrap();
    assert_eq!(bot::skills::sync_claude_dir(data).unwrap(), ["shared"]);
    assert!(read("shared").contains("bot copy"));
    assert!(!links.join("web-ui").exists());
    assert!(
        embedded.join("shared").join("SKILL.md").is_file(),
        "target untouched"
    );
    assert!(
        links.join("handmade").join("SKILL.md").is_file(),
        "real dir kept"
    );
    // Unchanged: nothing to do.
    assert_eq!(bot::skills::sync_claude_dir(data).unwrap(), ["shared"]);
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn logo_design_loads_with_the_extracted_skill_dir_and_spares_the_owner_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let owner = tmp.path().join("skills");
    write_skill(&owner, "mine", "---\ndescription: m\n---\nMine");
    let root = tmp.path().join("skills-embedded");
    let library = Library::new(Some(owner.clone())).with_embedded_dir(root.clone());
    let body = library.load("logo-design").unwrap().body;
    let dir = root.join("logo-design");
    let d = dir.display().to_string().replace('\\', "/");
    assert!(
        body.contains(&format!("python {d}/scripts/svg_audit.py logo.svg")),
        "{body}"
    );
    assert!(!body.contains("CLAUDE_SKILL_DIR"), "{body}");
    for file in [
        "SKILL.md",
        "LICENSE",
        "scripts/svg_audit.py",
        "scripts/svglib.py",
        "references/critique.md",
        "templates/presentation-spec.example.json",
        "assets/library/catalog.json",
        "assets/library/stats.json",
    ] {
        assert!(dir.join(file).is_file(), "{file}");
    }
    assert!(!dir.join("assets/library/gallery.html").exists());
    // A second load finds the stamp and leaves the dir alone.
    let stamp = std::fs::metadata(dir.join("SKILL.md"))
        .unwrap()
        .modified()
        .unwrap();
    library.load("logo-design").unwrap();
    assert_eq!(
        std::fs::metadata(dir.join("SKILL.md"))
            .unwrap()
            .modified()
            .unwrap(),
        stamp
    );
    let owned: Vec<_> = std::fs::read_dir(&owner)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(owned, ["mine"]);
    // Without a bot dir the body keeps the placeholder (nothing extracted).
    let bare = Library::new(None).load("logo-design").unwrap().body;
    assert!(bare.contains("${CLAUDE_SKILL_DIR}/scripts/"), "{bare}");
}

#[test]
fn list_text_collapses_truncates_and_marks_drafts() {
    let tmp = tempfile::tempdir().unwrap();
    let long = "word ".repeat(40);
    write_skill(
        tmp.path(),
        "aaa-long",
        &format!("---\ndescription: {long}\n---\nb"),
    );
    write_skill(tmp.path(), "aab-draft", "---\nstatus: DRAFT\n---\nb");
    let library = Library::new(Some(tmp.path().to_path_buf()));
    let list = library.list();
    assert_eq!(list[0].0, "aaa-long");
    assert_eq!(list[0].1.chars().count(), 100);
    assert!(list[0].1.ends_with("..."));
    assert!(list[1].1.contains("draft"), "{}", list[1].1);
    let text = library.list_text();
    assert!(
        text.starts_with("**Skills ที่มี:**\n• `aaa-long` — "),
        "{text}"
    );
    assert!(text.contains("\n• `scrutinize` — Outsider"));
}

// ── active store ────────────────────────────────────────────────────

fn skills_at(db: &Path, dir: Option<&Path>) -> Skills {
    let conn = common::store::open(db, &[bot::MIGRATIONS]).unwrap();
    Skills::new(dir.map(Path::to_path_buf), conn)
}

#[test]
fn active_skills_persist_in_order_per_channel() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bot.db");
    let skills = skills_at(&db, None);
    skills.set_active(7, &["scrutinize".into(), "cavecrew".into()]);
    skills.set_active(8, &["graft".into()]);
    drop(skills);
    let skills = skills_at(&db, None);
    assert_eq!(skills.active(7), ["scrutinize", "cavecrew"]);
    assert_eq!(skills.active(8), ["graft"]);
    skills.set_active(7, &[]);
    assert!(skills.active(7).is_empty());
}

#[test]
fn active_skill_that_no_longer_loads_is_dropped() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("skills");
    write_skill(&dir, "temp", "body");
    let skills = skills_at(&tmp.path().join("bot.db"), Some(&dir));
    skills.set_active(7, &["temp".into(), "graft".into()]);
    std::fs::remove_dir_all(dir.join("temp")).unwrap();
    assert_eq!(skills.active(7), ["graft"]);
}

// ── !skill flows ────────────────────────────────────────────────────

const CID: u64 = 42;

#[derive(Default)]
struct FakeHost {
    answer: Mutex<String>,
    turns: Mutex<Vec<String>>,
    said: Mutex<Vec<String>>,
    deleted: Mutex<Vec<u64>>,
    reactions: Mutex<Vec<(String, bool)>>,
    started: Mutex<Vec<String>>,
}

impl FakeHost {
    fn answering(answer: &str) -> Self {
        Self {
            answer: Mutex::new(answer.to_owned()),
            ..Self::default()
        }
    }
    fn said(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }
    fn last(&self) -> String {
        self.said().last().cloned().unwrap_or_default()
    }
    fn turns(&self) -> Vec<String> {
        self.turns.lock().unwrap().clone()
    }
}

impl Host for FakeHost {
    fn backend(&self) -> String {
        "claude".into()
    }
    fn display_name(&self, backend: &str) -> String {
        format!("Name of {backend}")
    }
    async fn side_turn(&self, prompt: String) -> String {
        self.turns.lock().unwrap().push(prompt);
        self.answer.lock().unwrap().clone()
    }
    async fn say(&self, text: &str) -> Option<u64> {
        let mut said = self.said.lock().unwrap();
        said.push(text.to_owned());
        Some(said.len() as u64)
    }
    async fn delete(&self, message: u64) {
        self.deleted.lock().unwrap().push(message);
    }
    async fn react(&self, emoji: &str, on: bool) {
        self.reactions.lock().unwrap().push((emoji.to_owned(), on));
    }
    fn start(&self, prompt: String) {
        self.started.lock().unwrap().push(prompt);
    }
}

struct Rig {
    skills: Skills,
    _tmp: tempfile::TempDir,
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("skills");
    write_skill(&dir, "drafty", "---\nstatus: Draft\n---\nDraft body");
    write_skill(&dir, "echo", "---\ndescription: e\n---\nSay $ARGS back");
    let skills = skills_at(&tmp.path().join("bot.db"), Some(&dir));
    Rig { _tmp: tmp, skills }
}

#[tokio::test]
async fn bare_command_lists_active_and_available() {
    let r = rig();
    r.skills.set_active(CID, &["scrutinize".into()]);
    let host = FakeHost::default();
    command(&r.skills, &host, CID, "!skills").await;
    let text = host.said().join("\n");
    assert!(
        text.starts_with("กำลังใช้ skill: `scrutinize`\n\n**Skills ที่มี:**"),
        "{text}"
    );
    assert!(text.contains("`!skill on <name> [args]`"), "{text}");
    assert!(
        !text.contains("judge"),
        "M7.5 subcommands not advertised: {text}"
    );
    assert!(host.turns().is_empty());
}

#[tokio::test]
async fn on_pins_after_a_successful_prime() {
    let r = rig();
    let host = FakeHost::answering("ok");
    command(&r.skills, &host, CID, "!skill on Scrutinize").await;
    let turns = host.turns();
    assert_eq!(turns.len(), 1);
    assert!(turns[0].starts_with(PRIME_PREFIX));
    let body = Library::new(None).load("scrutinize").unwrap().body;
    assert_eq!(turns[0], format!("{PRIME_PREFIX}{body}"));
    assert_eq!(r.skills.active(CID), ["scrutinize"]);
    assert!(
        host.said()[0].contains("Name of claude"),
        "{:?}",
        host.said()
    );
    assert_eq!(*host.deleted.lock().unwrap(), [1]);
    assert_eq!(host.last(), "✅ เปิด skill `scrutinize` (ค้างไว้ทั้งเธรด)");
    assert_eq!(
        *host.reactions.lock().unwrap(),
        [
            ("⏳".into(), true),
            ("⏳".into(), false),
            ("✅".into(), true)
        ]
    );
}

#[tokio::test]
async fn on_with_args_folds_them_into_the_prime() {
    let r = rig();
    let host = FakeHost::answering("ok");
    command(&r.skills, &host, CID, "!skill on echo hello there").await;
    assert!(
        host.turns()[0].ends_with("Say /echo hello there back"),
        "{:?}",
        host.turns()
    );
    assert_eq!(
        host.last(),
        "✅ เปิด skill `echo` + `/echo hello there` (ค้างไว้ทั้งเธรด)"
    );
}

#[tokio::test]
async fn on_does_not_pin_when_the_prime_fails() {
    for answer in ["", "❌ backend exploded"] {
        let r = rig();
        let host = FakeHost::answering(answer);
        command(&r.skills, &host, CID, "!skill on scrutinize").await;
        assert!(r.skills.active(CID).is_empty(), "{answer:?}");
        assert!(host.last().starts_with("❌"), "{}", host.last());
        assert_eq!(
            host.reactions.lock().unwrap().last().cloned(),
            Some(("❌".into(), true))
        );
    }
}

#[tokio::test]
async fn on_already_active_sends_only_the_follow_up() {
    let r = rig();
    r.skills.set_active(CID, &["echo".into()]);
    let host = FakeHost::answering("ok");
    command(&r.skills, &host, CID, "!skill on echo").await;
    assert_eq!(host.last(), "ℹ️ skill `echo` เปิดอยู่แล้ว");
    assert!(host.turns().is_empty());
    command(&r.skills, &host, CID, "!skill on echo loud").await;
    assert_eq!(host.turns(), ["/echo loud"]);
    assert_eq!(host.last(), "✅ ส่ง `/echo loud` ให้ skill `echo` ที่เปิดอยู่");
    assert_eq!(r.skills.active(CID), ["echo"]);
}

#[tokio::test]
async fn on_refuses_pack_draft_unknown_and_missing_name() {
    let r = rig();
    let host = FakeHost::answering("ok");
    command(&r.skills, &host, CID, "!skill on caveman").await;
    assert!(host.last().contains("DEFAULT_SKILLS"), "{}", host.last());
    command(&r.skills, &host, CID, "!skill on drafty").await;
    assert!(host.last().contains("**draft**"), "{}", host.last());
    command(&r.skills, &host, CID, "!skill on nope").await;
    assert!(
        host.last()
            .starts_with("❌ ไม่เจอ skill `nope`\n\n**Skills ที่มี:**")
    );
    command(&r.skills, &host, CID, "!skill on").await;
    assert!(host.last().starts_with("ใช้: `!skill on <name> [args]`"));
    assert!(host.turns().is_empty());
    assert!(r.skills.active(CID).is_empty());
}

#[tokio::test]
async fn off_one_keeps_the_others_and_reports_a_failed_cancel() {
    let r = rig();
    r.skills
        .set_active(CID, &["scrutinize".into(), "cavecrew".into()]);
    let host = FakeHost::answering("ok");
    command(&r.skills, &host, CID, "!skill off cavecrew").await;
    assert_eq!(r.skills.active(CID), ["scrutinize"]);
    assert!(host.turns()[0].starts_with("Cancel the 'cavecrew' skill specifically"));
    assert_eq!(host.last(), "✅ ปิด skill `cavecrew` แล้ว");

    *host.answer.lock().unwrap() = "⚠️ rate limited".into();
    command(&r.skills, &host, CID, "!skill off").await;
    assert!(r.skills.active(CID).is_empty());
    assert!(host.turns()[1].starts_with("Cancel all previously active skills"));
    let last = host.last();
    assert!(
        last.starts_with("✅ ปิด skill `scrutinize` แล้ว\n⚠️"),
        "{last}"
    );
}

#[tokio::test]
async fn off_with_nothing_or_a_wrong_target_sends_no_turn() {
    let r = rig();
    let host = FakeHost::answering("ok");
    command(&r.skills, &host, CID, "!skill off").await;
    assert_eq!(host.last(), "ℹ️ ไม่มี skill ที่เปิดค้างอยู่");
    r.skills.set_active(CID, &["graft".into()]);
    command(&r.skills, &host, CID, "!skill off echo").await;
    assert_eq!(host.last(), "ℹ️ skill `echo` ไม่ได้เปิดอยู่ (ที่เปิดอยู่: `graft`)");
    command(&r.skills, &host, CID, "!skill off ponytail").await;
    assert!(host.last().contains("DEFAULT_SKILLS"));
    assert!(host.turns().is_empty());
    assert_eq!(r.skills.active(CID), ["graft"]);
}

#[tokio::test]
async fn one_shot_queues_the_rendered_skill_as_a_job() {
    let r = rig();
    let host = FakeHost::default();
    command(&r.skills, &host, CID, "!skill echo  hi   all").await;
    assert_eq!(*host.started.lock().unwrap(), ["Say hi   all back"]);
    assert_eq!(*host.reactions.lock().unwrap(), [("⏳".into(), true)]);
    assert!(host.said().is_empty());
}

#[tokio::test]
async fn one_shot_refuses_a_draft_and_judge_routes_to_learning() {
    let r = rig();
    let host = FakeHost::default();
    command(&r.skills, &host, CID, "!skill drafty").await;
    assert!(host.last().contains("**draft**"));
    command(&r.skills, &host, CID, "!skill judge drafty").await;
    assert!(
        host.last()
            .starts_with("ℹ️ skill `drafty` ไม่มี `test_cases:`"),
        "{}",
        host.last()
    );
    assert!(host.started.lock().unwrap().is_empty());
}
