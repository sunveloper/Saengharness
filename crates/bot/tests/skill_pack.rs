//! `skill_pack.rs`: the build-time packer of multi-file embedded skills (deterministic zip,
//! sha256, generated `BUNDLED` code, harness-only `role-*` / `specialty-*` skipped, error paths). Doc:
//! `docs/skills.md#multi-file-embedded-skills`.

use std::io::Read;
use std::path::Path;

use bot::skill_pack::{
    CODE_FILE, ZIP_DIR, build, bundles_code, is_packed, pack_all, sha256_hex, zip_files,
};

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn skills_tree() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path().join("skills");
    write(&s, "alone/SKILL.md", "only the skill");
    write(&s, "role-coder/SKILL.md", "harness only");
    write(&s, "specialty-data/SKILL.md", "harness only");
    write(&s, "multi/SKILL.md", "body");
    write(&s, "multi/scripts/a.py", "print(1)");
    write(&s, "multi/references/b.md", "ref");
    tmp
}

#[test]
fn pack_all_zips_every_skill_but_role_and_specialty_and_writes_the_code() {
    let tmp = skills_tree();
    let out = tmp.path().join("out");
    let packed = pack_all(&tmp.path().join("skills"), &out).unwrap();
    let names: Vec<&str> = packed.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["alone", "multi"], "role-/specialty- skipped");
    assert_eq!(
        packed[0].files,
        ["SKILL.md"],
        "single-file skill packed too"
    );
    assert!(out.join(ZIP_DIR).join("alone.zip").is_file());
    let p = &packed[1];
    assert_eq!(p.name, "multi");
    assert_eq!(p.files, ["SKILL.md", "references/b.md", "scripts/a.py"]);
    let zip = std::fs::read(out.join(ZIP_DIR).join("multi.zip")).unwrap();
    assert_eq!(p.sha256, sha256_hex(&zip));
    assert_eq!(p.sha256.len(), 64);
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&zip)).unwrap();
    let mut text = String::new();
    archive
        .by_name("scripts/a.py")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "print(1)");
    let code = std::fs::read_to_string(out.join(CODE_FILE)).unwrap();
    assert_eq!(code, bundles_code(&packed));
    assert!(!out.join(ZIP_DIR).join("role-coder.zip").exists());
    assert!(!out.join(ZIP_DIR).join("specialty-data.zip").exists());
}

#[test]
fn is_packed_skips_only_harness_only_dirs() {
    assert!(is_packed("oil-ui"));
    assert!(is_packed("roles"), "prefix needs the dash");
    assert!(!is_packed("role-coder"));
    assert!(!is_packed("specialty-frontend"));
}

#[test]
fn the_zip_is_deterministic_and_the_hash_follows_content() {
    let tmp = skills_tree();
    let skills = tmp.path().join("skills");
    let first = pack_all(&skills, &tmp.path().join("o1")).unwrap();
    let again = pack_all(&skills, &tmp.path().join("o2")).unwrap();
    assert_eq!(first, again, "same files, same bytes");
    write(&skills, "multi/scripts/a.py", "print(2)");
    let changed = pack_all(&skills, &tmp.path().join("o3")).unwrap();
    assert_ne!(first[1].sha256, changed[1].sha256);
    assert_eq!(first[0].sha256, changed[0].sha256, "other bundle untouched");
}

#[test]
fn bundles_code_lists_each_bundle_with_its_include() {
    assert_eq!(bundles_code(&[]), "&[\n]\n");
    let tmp = skills_tree();
    let packed = pack_all(&tmp.path().join("skills"), &tmp.path().join("out")).unwrap();
    let code = bundles_code(&packed[1..]);
    let sha = &packed[1].sha256;
    assert_eq!(
        code,
        format!(
            "&[\n    Bundle {{ name: \"multi\", sha256: \"{sha}\", zip: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/skill_bundles/multi.zip\")) }},\n]\n"
        )
    );
}

#[test]
fn build_packs_the_assets_dir_two_levels_up_and_names_the_rerun_line() {
    let tmp = skills_tree();
    let assets = tmp.path().join("r/assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::rename(tmp.path().join("skills"), assets.join("skills")).unwrap();
    let manifest = tmp.path().join("r/crates/bot");
    let out = tmp.path().join("out");
    let line = build(
        Some(manifest.display().to_string()),
        Some(out.display().to_string()),
    )
    .unwrap();
    assert!(line.starts_with("cargo:rerun-if-changed="), "{line}");
    assert!(line.ends_with("skills"), "{line}");
    assert!(out.join(ZIP_DIR).join("multi.zip").is_file());
    let unset = build(None, Some(out.display().to_string())).unwrap_err();
    assert_eq!(unset, "CARGO_MANIFEST_DIR and OUT_DIR must be set");
}

#[test]
fn missing_inputs_and_unwritable_outputs_are_errors() {
    let tmp = skills_tree();
    let error = pack_all(&tmp.path().join("nope"), &tmp.path().join("out")).unwrap_err();
    assert!(error.starts_with("cannot read "), "{error}");
    let error = zip_files(&tmp.path().join("skills/multi"), &["gone.txt".into()]).unwrap_err();
    assert!(error.contains("gone.txt"), "{error}");
    // The out dir is a file: its zip dir cannot be created.
    std::fs::write(tmp.path().join("file"), "x").unwrap();
    let error = pack_all(&tmp.path().join("skills"), &tmp.path().join("file")).unwrap_err();
    assert!(error.starts_with("cannot create "), "{error}");
    // The zip target is a dir: the zip write fails.
    let out = tmp.path().join("out2");
    std::fs::create_dir_all(out.join(ZIP_DIR).join("multi.zip")).unwrap();
    let error = pack_all(&tmp.path().join("skills"), &out).unwrap_err();
    assert!(error.contains("multi.zip"), "{error}");
    // The code file is a dir: the code write fails.
    let out = tmp.path().join("out3");
    std::fs::create_dir_all(out.join(CODE_FILE)).unwrap();
    let error = pack_all(&tmp.path().join("skills"), &out).unwrap_err();
    assert!(error.contains(CODE_FILE), "{error}");
}
