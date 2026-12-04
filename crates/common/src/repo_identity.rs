//! Repo identity from the git remote, stable across clones (M4.7). The `repos` upsert (`record_repo`) lives in `memory::continuity`.
//! Host-agnostic: parses URL *forms*, never vendors; only Azure DevOps (`_git/`, `v3/`) is folded.
//! No remote / unparseable remote: `path:<normcase>` key, never a guess. Doc:
//! `docs/continuity.md`.

use crate::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long one folder's identity is cached (`CACHE_TTL_S`).
pub const CACHE_TTL: Duration = Duration::from_secs(300);
/// Per git command (`GIT_TIMEOUT_S`); read-only metadata must not hold up a turn.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Network remote schemes; `file` is absent on purpose (a path gets a path key).
const REMOTE_SCHEMES: [&str; 5] = ["https", "http", "ssh", "git", "git+ssh"];

/// Which project a folder is. `repo_key` is `git:<host>/<path>` or `path:<normcase>`; empty only
/// for an empty folder argument.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RepoIdentity {
    pub repo_key: String,
    pub git_url: Option<String>,
    pub repo_path: String,
    pub repo_name: String,
    pub default_branch: Option<String>,
    pub is_git: bool,
}

/// One read-only git command in `repo`: trimmed stdout, `None` on any failure or empty output.
pub trait Git: Send + Sync {
    fn run(&self, repo: &str, args: &[&str]) -> Option<String>;
}

impl<F> Git for F
where
    F: Fn(&str, &[&str]) -> Option<String> + Send + Sync,
{
    fn run(&self, repo: &str, args: &[&str]) -> Option<String> {
        self(repo, args)
    }
}

/// The real git: `git -C <repo> <args>`, hidden window, killed after [`GIT_TIMEOUT`].
#[derive(Debug, Clone)]
pub struct SystemGit {
    program: String,
}

impl Default for SystemGit {
    fn default() -> Self {
        Self::with_program("git")
    }
}

impl SystemGit {
    pub fn with_program(program: &str) -> Self {
        Self {
            program: program.to_owned(),
        }
    }
}

impl Git for SystemGit {
    fn run(&self, repo: &str, args: &[&str]) -> Option<String> {
        let inputs = ProgramInputs {
            git_command: Some(self.program.clone()),
            ..ProgramInputs::default()
        };
        let spec = SpawnSpec {
            program: &Program::Git,
            inputs: &inputs,
            args: Vec::new(),
            cwd: None,
            console: ConsoleMode::NoWindow,
            show_tool_consoles: false,
        };
        // A missing git, a non-repo, no remote: all normal, all None (logged nothing).
        let mut cmd = std_command(&spec).ok()?; // silent-ok: a missing git is normal and returns None, see the comment above
        cmd.arg("-C")
            .arg(repo)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().ok()?; // silent-ok: a missing git is normal and returns None, see the comment above
        let mut stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            stdout.read_to_end(&mut out).map(|_| out)
        });
        let deadline = Instant::now() + GIT_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    tracing::warn!(
                        path = repo,
                        reason = "git timed out",
                        "repo-identity: git skipped"
                    );
                    return None;
                }
            }
        };
        let out = reader
            .join()
            .map_err(|_| {
                tracing::warn!(
                    path = repo,
                    reason = "reader thread panicked",
                    "repo-identity: git skipped"
                );
            })
            .ok()?
            .map_err(|e| {
                tracing::warn!(
                    path = repo,
                    error = %e,
                    reason = "git output unreadable",
                    "repo-identity: git skipped"
                );
            })
            .ok()?; // silent-ok: error logged by the map_err warn above
        if !status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

/// Drops `user:token@` from a URL authority (an Azure clone URL carries a PAT).
fn strip_credentials(authority: &str) -> &str {
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
}

/// Folds Azure DevOps' three layouts onto `dev.azure.com/org/project/repo`.
fn canonical_azure(host: String, path: String) -> (String, String) {
    let (host, path) = if host == "ssh.dev.azure.com" {
        let path = path.strip_prefix("v3/").map_or(path.clone(), str::to_owned);
        ("dev.azure.com".to_owned(), path)
    } else if let Some(org) = host.strip_suffix(".visualstudio.com") {
        let path = if path.is_empty() {
            org.to_owned()
        } else {
            format!("{org}/{path}")
        };
        ("dev.azure.com".to_owned(), path)
    } else if host != "dev.azure.com" {
        return (host, path);
    } else {
        (host, path)
    };
    // `_git` is a route marker, not part of the identity.
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != "_git")
        .collect();
    (host, parts.join("/"))
}

/// `host/path` for a network remote URL; `None` = use the path key (local remote, UNC share,
/// `file://`, drive path, junk). Lower-cased, port and credentials dropped, `.git` stripped.
pub fn normalize_git_url(url: &str) -> Option<String> {
    let raw = url.trim().trim_matches(|c| c == '\'' || c == '"');
    if raw.is_empty() {
        return None;
    }
    let (authority, path) = if let Some((scheme, rest)) = raw.split_once("://") {
        if !REMOTE_SCHEMES.contains(&scheme.to_lowercase().as_str()) {
            return None;
        }
        rest.split_once('/').unwrap_or((rest, ""))
    } else if raw.contains('@') && raw.contains(':') {
        // scp-like `git@host:org/repo.git`.
        let (authority, path) = raw.split_once(':').unwrap_or((raw, ""));
        let drive = authority.chars().count() == 1 && authority.chars().all(char::is_alphabetic);
        if path.contains('\\') || drive {
            return None;
        }
        (authority, path)
    } else {
        return None;
    };

    let host = strip_credentials(authority);
    let host = host.split_once(':').map_or(host, |(h, _)| h).to_lowercase();
    if host.is_empty() {
        return None;
    }
    let mut path = path.trim_matches('/').to_lowercase();
    if let Some(stripped) = path.strip_suffix(".git") {
        path = stripped.to_owned();
    }
    let path = path
        .split('/')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let (host, path) = canonical_azure(host, path);
    (!path.is_empty()).then(|| format!("{host}/{path}"))
}

/// Case-normalised path: Windows lower-cases and turns `/` into `\`; elsewhere unchanged.
pub fn normcase(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_owned()
    }
}

/// Normalised path: collapses separators and `.`, resolves `..` lexically.
pub fn normpath(path: &str) -> String {
    let mut out = PathBuf::new();
    let mut normals = 0usize;
    let mut rooted = false;
    for comp in Path::new(path).components() {
        match comp {
            Component::Prefix(_) => out.push(comp.as_os_str()),
            Component::RootDir => {
                rooted = true;
                out.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir if normals > 0 => {
                out.pop();
                normals -= 1;
            }
            Component::ParentDir if !rooted => out.push(".."),
            Component::ParentDir => {}
            Component::Normal(part) => {
                out.push(part);
                normals += 1;
            }
        }
    }
    let text = out.to_string_lossy().into_owned();
    if text.is_empty() {
        ".".to_owned()
    } else {
        text
    }
}

/// Real path: the canonical path when the folder exists (verbatim `\\?\`
/// prefix dropped), else the absolute normalized path.
fn realpath(path: &str) -> String {
    // silent-ok: a missing folder falls back to the normalized absolute path, the documented behavior
    if let Ok(canon) = std::fs::canonicalize(path) {
        let text = canon.to_string_lossy().into_owned();
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        return text
            .strip_prefix(r"\\?\")
            .map_or(text.clone(), str::to_owned);
    }
    let norm = normpath(path);
    std::path::absolute(&norm).map_or(norm, |p| normpath(&p.to_string_lossy()))
}

/// The fallback identity: `path:` + the folder, resolved, trailing separator dropped, normcased.
pub fn path_key(repo_path: &str) -> String {
    let resolved = realpath(repo_path);
    format!("path:{}", normcase(resolved.trim_end_matches(['\\', '/'])))
}

fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default() // silent-ok: Option::file_name of a root path; empty basename is the fallback
}

/// The first entry of `[orchestrator] main_only_repos` that marks `repo` main-only (design
/// main-only-repos D1): the entry as a root path of `repo` (canonical, case-blind on Windows), else
/// the entry as a case-blind substring of `git remote get-url origin`. Empty entries never match;
/// `None` = not main-only. ONE rule: the bot resolver (`bot::orchestrator::phase::main_only`) and
/// `add_repo` (`harness::tools::merge`) both read it.
pub fn main_only_entry(repo: &Path, entries: &[String], git: &dyn Git) -> Option<String> {
    let entries: Vec<&str> = entries
        .iter()
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty())
        .collect();
    if entries.is_empty() {
        return None;
    }
    let dir = repo.to_string_lossy().into_owned();
    let root = normcase(&realpath(&dir));
    let root = root.trim_end_matches(['\\', '/']);
    // Asked at most once: a path-only entry list never spawns git.
    let mut origin: Option<String> = None;
    for entry in entries {
        if normcase(&realpath(entry)).trim_end_matches(['\\', '/']) == root {
            return Some(entry.to_owned());
        }
        let url = origin.get_or_insert_with(|| {
            let found = git.run(&dir, &["remote", "get-url", "origin"]);
            // silent-ok: a repo with no origin is normal, and a path entry still matches
            found.unwrap_or_default().to_lowercase()
        });
        if !url.is_empty() && url.contains(&entry.to_lowercase()) {
            return Some(entry.to_owned());
        }
    }
    None
}

/// Identity resolver with a per-folder TTL cache (key: normcase(normpath(folder))).
pub struct Resolver<G = SystemGit> {
    git: G,
    ttl: Duration,
    cache: Mutex<HashMap<String, (Instant, RepoIdentity)>>,
}

impl<G: Git> Resolver<G> {
    pub fn new(git: G) -> Self {
        Self::with_ttl(git, CACHE_TTL)
    }

    pub fn with_ttl(git: G, ttl: Duration) -> Self {
        Self {
            git,
            ttl,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Cached identity for `repo_path`; never fails (no git, no folder, no remote: path key).
    pub fn resolve(&self, repo_path: &str) -> RepoIdentity {
        self.resolve_with(repo_path, true)
    }

    /// `use_cache = false` skips the cache read (the result is still stored).
    pub fn resolve_with(&self, repo_path: &str, use_cache: bool) -> RepoIdentity {
        if repo_path.is_empty() {
            return RepoIdentity::default();
        }
        let key = normcase(&normpath(repo_path));
        let now = Instant::now();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, hit)) = cache
            .get(&key)
            .filter(|(expires, _)| use_cache && *expires > now)
        {
            return hit.clone();
        }
        drop(cache);
        let identity = self.resolve_uncached(repo_path);
        cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(key, (now + self.ttl, identity.clone()));
        identity
    }

    pub fn clear_cache(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn resolve_uncached(&self, repo_path: &str) -> RepoIdentity {
        let remote = self.git.run(repo_path, &["remote", "get-url", "origin"]);
        let normalized = remote.as_deref().and_then(normalize_git_url);
        if remote.is_some() && normalized.is_none() {
            tracing::info!(
                path = repo_path,
                reason = "unparsed remote",
                "repo-identity: path key used"
            );
        }
        let default_branch = self
            .git
            .run(
                repo_path,
                &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
            )
            .and_then(|head| {
                let tail = head.rsplit('/').next().unwrap_or_default(); // silent-ok: Option from rsplit; empty tail is filtered right below
                (!tail.is_empty()).then(|| tail.to_owned())
            });
        let norm = normpath(repo_path);
        let repo_name = normalized
            .as_deref()
            .and_then(|n| n.rsplit('/').next())
            .filter(|n| !n.is_empty())
            .map_or_else(|| basename(&norm), str::to_owned);
        let is_git = remote.is_some()
            || self
                .git
                .run(repo_path, &["rev-parse", "--git-dir"])
                .is_some();
        RepoIdentity {
            repo_key: normalized
                .as_ref()
                .map_or_else(|| path_key(repo_path), |n| format!("git:{n}")),
            git_url: normalized,
            repo_path: norm,
            repo_name,
            default_branch,
            is_git,
        }
    }
}

/// The process-wide resolver (real git, [`CACHE_TTL`]).
pub fn global() -> &'static Resolver<SystemGit> {
    static GLOBAL: OnceLock<Resolver<SystemGit>> = OnceLock::new();
    GLOBAL.get_or_init(|| Resolver::new(SystemGit::default()))
}
