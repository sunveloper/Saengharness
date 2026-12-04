//! Live smoke S11.105 (docs/smoke-checks.md, docs/skills.md#multi-file-embedded-skills; owner
//! request 2026-11-01): the real embedded `logo-design` bundle extracted into a temp data dir
//! through `Skills::with_embedded_dir` (the wiring path), the loaded body names the extracted
//! script, and real `python` runs `svg_audit.py` + `search_library.py` from that dir (the
//! library catalog/stats + SVGs ship in the zip). A second load leaves the dir untouched.
//!
//! Unverified: a backend actually following the skill in a Discord thread.
//! Needs `python` (3.8+) on PATH.
//! Run: `cargo test --test all smoke_skills_multifile:: -- --ignored --nocapture`.

use std::process::Command;
use std::time::Instant;

use bot::skills::Skills;

#[test]
#[ignore = "live: real python on the extracted logo-design bundle; run with --ignored"]
fn logo_design_bundle_extracts_and_its_scripts_run() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let conn = common::store::open(&data.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let skills = Skills::new(Some(data.join("skills")), conn)
        .with_embedded_dir(data.join("skills-embedded"));
    let body = skills.library.load("logo-design").unwrap().body;
    let dir = data.join("skills-embedded").join("logo-design");
    let script = dir.join("scripts").join("svg_audit.py");
    let shown = script.display().to_string().replace('\\', "/");
    assert!(body.contains(&shown), "{shown} not in body");
    let files = walk(&dir);
    println!(
        "extracted {files} files to {} in {} ms",
        dir.display(),
        started.elapsed().as_millis()
    );
    assert!(files > 1400, "{files}");
    assert!(!data.join("skills").exists(), "owner dir untouched");

    let svg = data.join("t.svg");
    std::fs::write(
        &svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><title>t</title><circle cx="128" cy="128" r="96" fill="#111"/></svg>"##,
    )
    .unwrap();
    let audit = run(&[script.to_str().unwrap(), svg.to_str().unwrap()]);
    assert!(audit.contains("production-readiness score"), "{audit}");
    let search = dir.join("scripts").join("search_library.py");
    let found = run(&[
        search.to_str().unwrap(),
        "--subject",
        "bird",
        "--format",
        "paths",
        "--limit",
        "2",
    ]);
    let first = found.lines().next().unwrap_or_default().trim().to_owned();
    assert!(
        first.ends_with(".svg") && std::path::Path::new(&first).is_file(),
        "{found}"
    );
    println!("audit: {}", audit.lines().last().unwrap_or_default());
    println!("search: {first}");

    let stamp = std::fs::metadata(&script).unwrap().modified().unwrap();
    skills.library.load("logo-design").unwrap();
    assert_eq!(
        std::fs::metadata(&script).unwrap().modified().unwrap(),
        stamp
    );
    println!("total {} ms", started.elapsed().as_millis());
}

fn run(args: &[&str]) -> String {
    let out = Command::new("python")
        .args(args)
        .output()
        .expect("python on PATH");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{args:?}: {text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    text
}

fn walk(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| {
            if e.path().is_dir() {
                walk(&e.path())
            } else {
                1
            }
        })
        .sum()
}
