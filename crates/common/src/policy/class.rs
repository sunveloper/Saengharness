//! File classes (ROADMAP §Guard engine "File classes", M2): what kind of file a path is, the
//! key of the role × class write matrix. Pure: no git, no disk; the caller hands in the gitignore
//! answer and the first line of an extensionless file through [`ClassCtx`].
//! docs/orchestrator.md#guard-engine.

use std::fmt;
use std::path::{Path, PathBuf};

/// One row of the ROADMAP class table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    Secret,
    AgentState,
    Vcs,
    Ci,
    Test,
    Script,
    Build,
    Schema,
    Source,
    FrontendAsset,
    Config,
    Docs,
    PlainText,
    Generated,
    Unknown,
}

/// What [`Class::of`] may ask beyond the path. Every field is optional so tests stay pure.
pub struct ClassCtx<'a> {
    /// Thread session dirs (`<data>/sessions/<cid>`): their state files are `agent_state`.
    pub state_dirs: &'a [PathBuf],
    /// Is this root-relative posix path gitignored? `None` = never.
    pub ignored: Option<&'a dyn Fn(&str) -> bool>,
    /// First line of the file at this absolute path, for the shebang sniff of an extensionless
    /// file; `None` (or a `None` answer) = no sniff.
    pub first_line: Option<&'a FirstLine>,
}

/// Reads the first line of the file at an absolute path.
pub type FirstLine = dyn Fn(&Path) -> Option<String>;

const SECRET_EXT: &[&str] = &["pem", "key", "pfx", "p12", "keystore"];
const SCRIPT_EXT: &[&str] = &["sh", "bash", "zsh", "fish", "ps1", "psm1", "bat", "cmd"];
const SCHEMA_EXT: &[&str] = &["proto", "graphql", "gql", "prisma", "avsc", "thrift", "sql"];
/// Superset of `lead/audit.rs` `CODE_EXTENSIONS`; `css`/`scss`/`html` are `frontend_asset`.
/// One space-separated list, not a slice: a bare `"py"` literal trips `check-runtime`.
const SOURCE_EXT: &str = "rs py pyi ts tsx js jsx mjs cjs java kt kts go c h cc cpp hpp cs fs rb php swift scala dart lua vue svelte astro ex exs erl zig nim m mm r jl pl pm hs ml clj groovy wasm wat ipynb";
const FRONTEND_EXT: &[&str] = &[
    "css", "scss", "sass", "less", "styl", "html", "htm", "svg", "png", "jpg", "jpeg", "gif",
    "webp", "ico", "woff", "woff2", "ttf", "otf",
];
const CONFIG_EXT: &[&str] = &[
    "toml",
    "yaml",
    "yml",
    "json",
    "jsonc",
    "json5",
    "ini",
    "cfg",
    "conf",
    "properties",
    "xml",
    "plist",
];
const DOCS_EXT: &[&str] = &["md", "mdx", "rst", "adoc", "org"];
const TEXT_EXT: &[&str] = &["txt", "csv", "tsv", "log", "jsonl"];
/// Binaries and archives.
const GENERATED_EXT: &[&str] = &[
    "exe", "dll", "so", "dylib", "o", "obj", "a", "lib", "pdb", "class", "jar", "pyc", "whl",
    "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar",
];
const BUILD_NAMES: &[&str] = &[
    "build.rs",
    "makefile",
    "cmakelists.txt",
    "justfile",
    "cargo.toml",
    "cargo.lock",
    "package.json",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "pyproject.toml",
    "poetry.lock",
    "go.mod",
    "go.sum",
    "rust-toolchain.toml",
];
const CONFIG_NAMES: &[&str] = &[
    ".editorconfig",
    ".gitignore",
    ".gitattributes",
    ".saengharnessignore",
    "rustfmt.toml",
    "clippy.toml",
];
const DOCS_NAMES: &[&str] = &["agents.md", "claude.md", "todo.md"];
const DOCS_PREFIXES: &[&str] = &["readme", "changelog", "license", "notice"];
/// Dir names that mark tests (`crates/x/tests/` too), schema migrations and generated output at
/// any depth below the root.
const TEST_DIRS: &[&str] = &["tests", "test", "__tests__", "fixtures", "testdata"];
const GENERATED_ANY_DIRS: &[&str] = &["node_modules", ".venv", "__pycache__"];
/// First segment only: `crates/x/src/bin/main.rs` is source, `crates/x/src/build/` is not output.
const GENERATED_ROOT_DIRS: &[&str] = &["target", "dist", "build"];
const SCRIPT_ROOT_DIRS: &[&str] = &["scripts", "bin"];
const FRONTEND_ROOT_DIRS: &[&str] = &["public", "static"];

impl Class {
    /// Table order (docs/orchestrator.md#guard-engine, the `Ids` line).
    pub const ALL: [Class; 15] = [
        Class::Secret,
        Class::AgentState,
        Class::Vcs,
        Class::Ci,
        Class::Test,
        Class::Script,
        Class::Build,
        Class::Schema,
        Class::Source,
        Class::FrontendAsset,
        Class::Config,
        Class::Docs,
        Class::PlainText,
        Class::Generated,
        Class::Unknown,
    ];

    /// The snake_case id (logs, `violations.jsonl`, the warning note).
    pub fn id(self) -> &'static str {
        match self {
            Class::Secret => "secret",
            Class::AgentState => "agent_state",
            Class::Vcs => "vcs",
            Class::Ci => "ci",
            Class::Test => "test",
            Class::Script => "script",
            Class::Build => "build",
            Class::Schema => "schema",
            Class::Source => "source",
            Class::FrontendAsset => "frontend_asset",
            Class::Config => "config",
            Class::Docs => "docs",
            Class::PlainText => "plain_text",
            Class::Generated => "generated",
            Class::Unknown => "unknown",
        }
    }

    /// The class of `path` (relative to `root` or absolute). Order: secret → agent_state → vcs →
    /// path rules → extension → shebang sniff → gitignored (`generated`) → unknown; first hit
    /// wins. A gitignore comes last on purpose: ignoring `src/` must not unlock a source write.
    pub fn of(root: &Path, path: &Path, ctx: &ClassCtx) -> Class {
        let full = absolute(root, path);
        let rel = relative(&fold(&absolute(Path::new(""), root)), &fold(&full));
        let name = full.rsplit('/').next().unwrap_or("").to_lowercase(); // silent-ok: rsplit always yields one item
        let ext = extension(&name);
        if is_sensitive_env(&name)
            || name.starts_with("id_rsa")
            || (name.starts_with("credentials") && name.ends_with(".json"))
            || ext.is_some_and(|e| SECRET_EXT.contains(&e))
        {
            return Class::Secret;
        }
        if ctx
            .state_dirs
            .iter()
            .any(|dir| is_state(&fold(&absolute(Path::new(""), dir)), &fold(&full)))
        {
            return Class::AgentState;
        }
        // Inside the root: root-relative segments; outside: the absolute path's (name rules only).
        let segments: Vec<&str> = match &rel {
            Some(rel) => rel.split('/').filter(|s| !s.is_empty()).collect(),
            None => Vec::new(),
        };
        let dirs = &segments[..segments.len().saturating_sub(1)];
        // `.githooks` is the repo's own hooks dir only as the first root-relative segment; a nested
        // one (a vendored repo's) is a normal path. `.git` is Vcs anywhere.
        let any_vcs =
            |s: &str| s.eq_ignore_ascii_case(".git") || s.eq_ignore_ascii_case(".githooks");
        let vcs = match &rel {
            Some(_) => {
                segments.iter().any(|s| s.eq_ignore_ascii_case(".git"))
                    || segments
                        .first()
                        .is_some_and(|s| s.eq_ignore_ascii_case(".githooks"))
            }
            None => full.split('/').any(any_vcs),
        };
        if vcs {
            return Class::Vcs;
        }
        if let Some(class) = path_rule(&segments, dirs, &name, ext) {
            return class;
        }
        if let Some(class) = ext.and_then(by_extension) {
            return class;
        }
        if ext.is_none()
            && ctx
                .first_line
                .and_then(|read| read(Path::new(&full)))
                .is_some_and(|l| l.starts_with("#!"))
        {
            return Class::Script;
        }
        if let (Some(rel), Some(ignored)) = (&rel, ctx.ignored)
            && ignored(rel)
        {
            return Class::Generated;
        }
        Class::Unknown
    }
}

impl fmt::Display for Class {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// The table's path rules (they beat the extension), in table order after vcs; generated output
/// dirs first so a manifest under `node_modules/` is output, not a build file.
fn path_rule(segments: &[&str], dirs: &[&str], name: &str, ext: Option<&str>) -> Option<Class> {
    let first = segments.first().copied().unwrap_or(""); // silent-ok: no segment = no root-anchored rule
    let dir_is = |set: &[&str]| {
        dirs.iter()
            .any(|d| set.iter().any(|s| d.eq_ignore_ascii_case(s)))
    };
    let first_is =
        |set: &[&str]| segments.len() > 1 && set.iter().any(|s| first.eq_ignore_ascii_case(s));
    if dir_is(GENERATED_ANY_DIRS) || first_is(GENERATED_ROOT_DIRS) {
        return Some(Class::Generated);
    }
    let rel_lower = segments.join("/").to_lowercase();
    if rel_lower.starts_with(".github/workflows/")
        || rel_lower.starts_with(".circleci/")
        || name == ".gitlab-ci.yml"
        || name == "azure-pipelines.yml"
    {
        return Some(Class::Ci);
    }
    if dir_is(TEST_DIRS)
        || name.ends_with("_test.go")
        || (name.starts_with("test_") && name.ends_with(".py"))
        || name.ends_with("_test.py")
        || inner_part(name, "test")
        || inner_part(name, "spec")
        || ext == Some("snap")
    {
        return Some(Class::Test);
    }
    if first_is(SCRIPT_ROOT_DIRS) {
        return Some(Class::Script);
    }
    if BUILD_NAMES.contains(&name)
        || name.starts_with("dockerfile")
        || name.contains(".gradle")
        || (name.starts_with("requirements") && ext == Some("txt"))
        || matches!(ext, Some("csproj" | "sln"))
    {
        return Some(Class::Build);
    }
    if dir_is(&["migrations"])
        || name.ends_with(".schema.json")
        || name.starts_with("openapi.")
        || name.starts_with("swagger.")
    {
        return Some(Class::Schema);
    }
    if first_is(FRONTEND_ROOT_DIRS) {
        return Some(Class::FrontendAsset);
    }
    if CONFIG_NAMES.contains(&name)
        || name.starts_with(".prettierrc")
        || name.starts_with(".eslintrc")
        || inner_part(name, "example")
        || is_env_template(name)
    {
        return Some(Class::Config);
    }
    let code_ext =
        ext.is_some_and(|e| is_source_ext(e) || SCRIPT_EXT.contains(&e) || SCHEMA_EXT.contains(&e));
    if (first_is(&["docs"]) && !code_ext)
        || DOCS_NAMES.contains(&name)
        || DOCS_PREFIXES.iter().any(|p| name.starts_with(p))
        || (name.starts_with("roadmap") && ext == Some("md"))
    {
        return Some(Class::Docs);
    }
    None
}

fn by_extension(ext: &str) -> Option<Class> {
    if is_source_ext(ext) {
        return Some(Class::Source);
    }
    let table: [(&[&str], Class); 7] = [
        (SCRIPT_EXT, Class::Script),
        (SCHEMA_EXT, Class::Schema),
        (FRONTEND_EXT, Class::FrontendAsset),
        (CONFIG_EXT, Class::Config),
        (DOCS_EXT, Class::Docs),
        (TEXT_EXT, Class::PlainText),
        (GENERATED_EXT, Class::Generated),
    ];
    table
        .into_iter()
        .find(|(exts, _)| exts.contains(&ext))
        .map(|(_, class)| class)
}

fn is_source_ext(ext: &str) -> bool {
    SOURCE_EXT.split(' ').any(|e| e == ext)
}

/// `*.<part>.*`: `part` is a middle dot-segment of `name` (`a.test.ts`, `config.example.toml`).
fn inner_part(name: &str, part: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    parts.len() >= 3 && parts[1..parts.len() - 1].contains(&part)
}

/// The text after the last dot of a file name; `None` for no dot or a leading-dot-only name.
fn extension(name: &str) -> Option<&str> {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => Some(ext),
        _ => None,
    }
}

/// A thread session dir's state: the dir itself, its top-level `*.json` / `*.jsonl`
/// (`main.json`, `rule_hook.json`, `harness_rollover.json`, ...), `orchestrator/**`, `agents/**`.
/// A plain file the model keeps there (a thread with no repo works in it) stays its own class.
fn is_state(dir: &str, full: &str) -> bool {
    let Some(rest) = relative(dir, full) else {
        return false;
    };
    let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [] => true,
        [one] => {
            let one = one.to_lowercase();
            one.ends_with(".json") || one.ends_with(".jsonl")
        }
        [first, ..] => {
            first.eq_ignore_ascii_case("orchestrator") || first.eq_ignore_ascii_case("agents")
        }
    }
}

/// Posix form with `\` → `/`.
fn posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn is_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// `path` joined onto `root` unless absolute, `.`/`..` folded lexically, posix separators.
fn absolute(root: &Path, path: &Path) -> String {
    let path = posix(path);
    let joined = if is_absolute(&path) || root.as_os_str().is_empty() {
        path
    } else {
        format!("{}/{path}", posix(root).trim_end_matches('/'))
    };
    let lead = if joined.starts_with('/') { "/" } else { "" };
    let mut out: Vec<&str> = Vec::new();
    for s in joined.split('/') {
        match s {
            "" | "." => {}
            ".." if out.last().is_some_and(|l| *l != ".." && !l.ends_with(':')) => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    format!("{lead}{}", out.join("/"))
}

/// Case-folded on Windows only (NTFS is case-insensitive, Linux is not).
fn fold(path: &str) -> String {
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

/// `full` below `base` (both folded, posix): the rest (`""` = `base` itself), else `None`.
pub(crate) fn relative(base: &str, full: &str) -> Option<String> {
    let base = base.trim_end_matches('/');
    // A relative root folded to nothing (`.`): every relative path is below it.
    if base.is_empty() && !is_absolute(full) {
        return Some(full.to_owned());
    }
    let rest = full.strip_prefix(base)?;
    if rest.is_empty() {
        return Some(String::new());
    }
    rest.strip_prefix('/').map(str::to_owned)
}

/// `full` relative to `root`, folded, or `None` outside it (the scope check).
pub(crate) fn root_relative(root: &Path, path: &Path) -> Option<String> {
    relative(
        &fold(&absolute(Path::new(""), root)),
        &fold(&absolute(root, path)),
    )
}

/// Lowercased last segment, `..` folded, a `C:` drive prefix stripped. A copy of
/// `harness::tools::ignore` (common cannot depend on harness); a harness test keeps them equal.
fn basename(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for s in path.split(['/', '\\']) {
        match s {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    let name = segments
        .last()
        .map(|s| s.to_lowercase())
        .unwrap_or_default(); // silent-ok: empty path has no segments, empty basename is the right value
    let b = name.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_lowercase() && b[1] == b':' {
        name[2..].to_string()
    } else {
        name
    }
}

/// `.env.example` / `.env.sample` / `.env.template`: a template, not a secret.
pub fn is_env_template(path: &str) -> bool {
    matches!(
        basename(path).as_str(),
        ".env.example" | ".env.sample" | ".env.template"
    )
}

/// `.env` / `.env.*`, including Win32 aliases (trailing dots/spaces, `:stream` suffixes).
pub fn is_env_file(path: &str) -> bool {
    let name = basename(path);
    let base = name
        .split(':')
        .next()
        .unwrap_or("") // silent-ok: split always yields one item
        .trim_end_matches([' ', '.']);
    base == ".env" || base.starts_with(".env.")
}

/// The `.env` secret rule (`harness::tools::ignore::is_sensitive_env` semantics).
pub fn is_sensitive_env(path: &str) -> bool {
    is_env_file(path) && !is_env_template(path)
}
