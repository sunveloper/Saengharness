//! `common::repo_identity`: identity forms (the `record_repo`
//! cases live in `crates/memory/tests/continuity.rs`). Every case is a URL *form*: one code path
//! serves every host.

use std::sync::Mutex;
use std::time::Duration;

use common::repo_identity::{Resolver, SystemGit, main_only_entry, normalize_git_url, path_key};

const FAMILIES: &[(&[&str], &str)] = &[
    (
        &[
            "https://github.com/sunveloper/Repo.git",
            "https://github.com/sunveloper/Repo",
            "http://github.com/sunveloper/repo.git",
            "git@github.com:sunveloper/Repo.git",
            "ssh://git@github.com/sunveloper/Repo.git",
            "git://github.com/sunveloper/Repo.git",
            "https://github.com/sunveloper/Repo/",
        ],
        "github.com/sunveloper/repo",
    ),
    (
        &[
            "https://gitlab.com/acme/platform/team/service.git",
            "git@gitlab.com:acme/platform/team/service.git",
            "ssh://git@gitlab.com:2222/acme/platform/team/service.git",
        ],
        "gitlab.com/acme/platform/team/service",
    ),
    (
        &[
            "https://bitbucket.org/acme/service.git",
            "git@bitbucket.org:acme/service.git",
        ],
        "bitbucket.org/acme/service",
    ),
    (
        &[
            "https://dev.azure.com/acme/Platform/_git/service",
            "https://acme@dev.azure.com/acme/Platform/_git/service",
            "https://acme.visualstudio.com/Platform/_git/service",
            "git@ssh.dev.azure.com:v3/acme/Platform/service",
            "ssh://git@ssh.dev.azure.com:22/v3/acme/Platform/service",
        ],
        "dev.azure.com/acme/platform/service",
    ),
    (
        &[
            "https://git.example.com:3000/ops/tools.git",
            "ssh://git@git.example.com:2222/ops/tools.git",
            "git@git.example.com:ops/tools.git",
        ],
        "git.example.com/ops/tools",
    ),
    (
        &[
            "https://code.internal.lan/infra/deploy.git",
            "git@code.internal.lan:infra/deploy.git",
        ],
        "code.internal.lan/infra/deploy",
    ),
];

#[test]
fn every_url_form_normalizes_to_one_key() {
    for (urls, expected) in FAMILIES {
        for url in *urls {
            assert_eq!(normalize_git_url(url).as_deref(), Some(*expected), "{url}");
        }
    }
}

#[test]
fn credentials_never_survive_normalization() {
    let token = "ghp_SUPERSECRETTOKEN";
    let key = normalize_git_url(&format!("https://user:{token}@github.com/acme/repo.git")).unwrap();
    assert_eq!(key, "github.com/acme/repo");
    assert!(!key.contains(&token.to_lowercase()));
    assert!(!key.contains("user"));
}

#[test]
fn azure_pat_url_is_stripped() {
    let pat = "abc123patvalue";
    let key = normalize_git_url(&format!(
        "https://{pat}@dev.azure.com/acme/Platform/_git/service"
    ))
    .unwrap();
    assert_eq!(key, "dev.azure.com/acme/platform/service");
    assert!(!key.contains(pat));
}

#[test]
fn local_and_unparseable_remotes_get_no_git_key() {
    for url in [
        "",
        "   ",
        "C:\\src\\repo",
        "C:/src/repo",
        "\\\\nas\\git\\repo.git",
        "/srv/git/repo.git",
        "file:///srv/git/repo.git",
        "file://C:/src/repo",
        "not a url at all",
    ] {
        assert_eq!(normalize_git_url(url), None, "{url:?}");
    }
}

fn no_git(_: &str, _: &[&str]) -> Option<String> {
    None
}

fn remote(url: &'static str) -> impl Fn(&str, &[&str]) -> Option<String> + Send + Sync {
    move |_: &str, args: &[&str]| (args[0] == "remote").then(|| url.to_owned())
}

#[test]
fn non_git_folder_falls_back_to_path_key() {
    let dir = tempfile::tempdir().unwrap();
    let identity = Resolver::new(no_git).resolve(dir.path().to_str().unwrap());
    assert!(
        identity.repo_key.starts_with("path:"),
        "{}",
        identity.repo_key
    );
    assert_eq!(identity.git_url, None);
    assert!(!identity.is_git);
    assert_eq!(
        identity.repo_name,
        dir.path().file_name().unwrap().to_str().unwrap()
    );
}

#[test]
fn path_key_ignores_case_and_separator() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().to_str().unwrap();
    let a = path_key(&format!("{raw}{}", std::path::MAIN_SEPARATOR));
    let b = if cfg!(windows) {
        path_key(&swapcase(raw))
    } else {
        path_key(raw)
    };
    assert_eq!(a, b);
}

fn swapcase(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_uppercase() {
                c.to_lowercase().next().unwrap()
            } else {
                c.to_uppercase().next().unwrap()
            }
        })
        .collect()
}

#[test]
fn missing_git_binary_does_not_raise() {
    let dir = tempfile::tempdir().unwrap();
    let resolver = Resolver::new(SystemGit::with_program("no-such-git-binary-xyz"));
    let identity = resolver.resolve(dir.path().to_str().unwrap());
    assert!(!identity.is_git);
    assert!(identity.repo_key.starts_with("path:"));
}

#[test]
fn remote_drives_the_key_not_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let git = |_: &str, args: &[&str]| match args {
        ["remote", "get-url", ..] => Some("git@github.com:acme/service.git".to_owned()),
        ["symbolic-ref", ..] => Some("origin/main".to_owned()),
        _ => None,
    };
    let identity = Resolver::new(git).resolve(dir.path().to_str().unwrap());
    assert_eq!(identity.repo_key, "git:github.com/acme/service");
    assert_eq!(identity.git_url.as_deref(), Some("github.com/acme/service"));
    assert_eq!(identity.repo_name, "service");
    assert_eq!(identity.default_branch.as_deref(), Some("main"));
    assert!(identity.is_git);
}

#[test]
fn two_clones_of_one_repo_share_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let resolver = Resolver::new(remote("https://gitlab.com/acme/app.git"));
    let first = resolver.resolve(dir.path().join("clone-a").to_str().unwrap());
    let second = resolver.resolve(dir.path().join("clone-b").to_str().unwrap());
    assert_eq!(first.repo_key, "git:gitlab.com/acme/app");
    assert_eq!(first.repo_key, second.repo_key);
    assert_ne!(first.repo_path, second.repo_path);
}

#[test]
fn unparseable_remote_falls_back_to_path_not_a_guess() {
    let dir = tempfile::tempdir().unwrap();
    let identity = Resolver::new(remote("totally-not-a-url")).resolve(dir.path().to_str().unwrap());
    assert!(identity.repo_key.starts_with("path:"));
    assert_eq!(identity.git_url, None);
}

#[test]
fn empty_path_gives_an_empty_identity() {
    let identity = Resolver::new(no_git).resolve("");
    assert_eq!(identity.repo_key, "");
    assert!(!identity.is_git);
}

fn counting(calls: &Mutex<usize>) -> impl Fn(&str, &[&str]) -> Option<String> + Send + Sync + '_ {
    move |_: &str, args: &[&str]| {
        *calls.lock().unwrap() += 1;
        (args[0] == "remote").then(|| "https://github.com/acme/app.git".to_owned())
    }
}

/// D1 (docs/designs/main-only-repos.md): the ONE matching rule the bot resolver and `add_repo`
/// read — a canonical root path (case-blind on Windows), else a case-blind substring of
/// `git remote get-url origin`; empty entries ignored.
#[test]
fn main_only_entries_match_a_root_path_or_an_origin_substring() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let root_text = root.to_string_lossy().into_owned();
    let entries = |list: &[&str]| list.iter().map(|e| (*e).to_owned()).collect::<Vec<_>>();
    let hit = |list: &[&str]| main_only_entry(root, &entries(list), &counting_origin());
    // The canonical root, with or without a trailing separator.
    assert_eq!(hit(&[&root_text]).as_deref(), Some(root_text.as_str()));
    assert_eq!(
        hit(&[&format!("{root_text}/")]),
        Some(format!("{root_text}/")),
        "an entry's trailing separator is normalized away"
    );
    assert_eq!(
        hit(&[&root_text, "github.com/acme/app"]).as_deref(),
        Some(root_text.as_str())
    );
    // Case-blind on Windows only (`normcase`).
    let upper = root_text.to_uppercase();
    assert_eq!(hit(&[&upper]).is_some(), cfg!(windows), "{upper}");
    // The origin substring, case-blind, and a miss.
    assert_eq!(hit(&["ACME/APP"]).as_deref(), Some("ACME/APP"));
    assert_eq!(hit(&["github.com/other/repo"]), None);
    // Empty entries are ignored, never a match of everything.
    assert_eq!(hit(&[]), None);
    assert_eq!(hit(&["", "  "]), None);
    // No origin: only a path entry can match.
    let no_git = |_: &str, _: &[&str]| None;
    assert_eq!(
        main_only_entry(root, &entries(&["acme/app"]), &no_git),
        None
    );
    assert_eq!(
        main_only_entry(root, &entries(&[&root_text]), &no_git).as_deref(),
        Some(root_text.as_str())
    );
}

/// A fake git whose `remote get-url origin` is `counting`'s URL.
fn counting_origin() -> impl Fn(&str, &[&str]) -> Option<String> + Send + Sync {
    |_: &str, args: &[&str]| {
        (args == ["remote", "get-url", "origin"])
            .then(|| "https://github.com/acme/app.git".to_owned())
    }
}

#[test]
fn cache_prevents_a_second_git_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Mutex::new(0);
    let resolver = Resolver::new(counting(&calls));
    resolver.resolve(dir.path().to_str().unwrap());
    let first = *calls.lock().unwrap();
    resolver.resolve(dir.path().to_str().unwrap());
    assert!(first > 0);
    assert_eq!(*calls.lock().unwrap(), first);
}

#[test]
fn expired_cache_resolves_again() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Mutex::new(0);
    let resolver = Resolver::with_ttl(counting(&calls), Duration::ZERO);
    resolver.resolve(dir.path().to_str().unwrap());
    let before = *calls.lock().unwrap();
    resolver.resolve(dir.path().to_str().unwrap());
    assert!(*calls.lock().unwrap() > before);
}

#[test]
fn use_cache_false_bypasses_the_cache() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Mutex::new(0);
    let resolver = Resolver::new(counting(&calls));
    resolver.resolve(dir.path().to_str().unwrap());
    let before = *calls.lock().unwrap();
    resolver.resolve_with(dir.path().to_str().unwrap(), false);
    assert!(*calls.lock().unwrap() > before);
}

#[test]
fn clear_cache_forces_a_new_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Mutex::new(0);
    let resolver = Resolver::new(counting(&calls));
    resolver.resolve(dir.path().to_str().unwrap());
    let before = *calls.lock().unwrap();
    resolver.clear_cache();
    resolver.resolve(dir.path().to_str().unwrap());
    assert!(*calls.lock().unwrap() > before);
}
