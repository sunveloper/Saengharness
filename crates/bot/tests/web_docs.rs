//! `web_docs`: the `/docs` route table matches every mounted `.route(..)`, the page lists it,
//! `docs/web-routes.md` names every path and `docs/openapi.yaml` (served as `/openapi.yaml`)
//! describes every path with the same methods and LAN flag.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bot::web_docs::ROUTES;

/// Every file whose non-test code mounts a route on the web socket (path from `src/`).
const SOURCES: [(&str, &str); 12] = [
    ("kanban_api.rs", include_str!("../src/kanban_api.rs")),
    ("lounge.rs", include_str!("../src/lounge.rs")),
    ("cc_api/mod.rs", include_str!("../src/cc_api/mod.rs")),
    ("memory_api.rs", include_str!("../src/memory_api.rs")),
    ("web_docs.rs", include_str!("../src/web_docs.rs")),
    ("grok_api/mod.rs", include_str!("../src/grok_api/mod.rs")),
    (
        "chatgpt_api/mod.rs",
        include_str!("../src/chatgpt_api/mod.rs"),
    ),
    (
        "opencode_api/mod.rs",
        include_str!("../src/opencode_api/mod.rs"),
    ),
    (
        "claude_api/mod.rs",
        include_str!("../src/claude_api/mod.rs"),
    ),
    (
        "work_board_api.rs",
        include_str!("../src/work_board_api.rs"),
    ),
    ("keeper/api.rs", include_str!("../src/keeper/api.rs")),
    ("send_file.rs", include_str!("../src/send_file.rs")),
];
/// Route files of another server (the one-shot key link on `[anvil] key_link_port`).
const OTHER_SERVERS: [&str; 1] = ["key_entry.rs"];
const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

/// The code above the top-level test module (a column-0 `#[cfg(test)]`; an indented one on a
/// helper fn, as in `opencode_api`, is not the module).
fn non_test(source: &str) -> &str {
    source.split("\n#[cfg(test)]").next().unwrap()
}

/// `(path, "GET POST")` for every `.route(..)` outside `#[cfg(test)]`.
fn mounted() -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for (name, source) in SOURCES {
        let code = non_test(source);
        // `{BASE}` is each module's own `BASE` const.
        let base = match name {
            "keeper/api.rs" => bot::keeper::api::BASE,
            _ => bot::kanban_api::BASE,
        };
        for chunk in code.split(".route(").skip(1) {
            let literal = chunk.split('"').nth(1).unwrap_or_else(|| panic!("{name}"));
            let path = literal
                .replace("{BASE}", base)
                .replace("{{", "{")
                .replace("}}", "}");
            let call = chunk.split(".route(").next().unwrap();
            // The chain ends at `.layer(` or at the `;` closing `let router = ..;`.
            let call = call.split(".layer(").next().unwrap();
            let call = call.split(';').next().unwrap();
            let methods: Vec<String> = METHODS
                .iter()
                .filter(|m| {
                    call.match_indices(&format!("{m}(")).any(|(at, _)| {
                        at == 0
                            || !call.as_bytes()[at - 1].is_ascii_alphanumeric()
                                && call.as_bytes()[at - 1] != b'_'
                    })
                })
                .map(|m| m.to_ascii_uppercase())
                .collect();
            out.insert((path, methods.join(" ")));
        }
    }
    out
}

/// Every `.rs` under `dir`, as `/`-separated paths relative to `root`.
fn rust_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let relative = path.strip_prefix(root).unwrap().to_string_lossy();
            out.push(relative.replace('\\', "/"));
        }
    }
}

#[test]
fn every_source_that_mounts_a_route_is_scanned() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &root, &mut files);
    let mounting: BTreeSet<String> = files
        .into_iter()
        .filter(|file| {
            let source = std::fs::read_to_string(root.join(file)).unwrap();
            non_test(&source).contains(".route(")
        })
        .collect();
    let scanned: BTreeSet<String> = SOURCES
        .iter()
        .map(|(name, _)| *name)
        .chain(OTHER_SERVERS)
        .map(str::to_owned)
        .collect();
    assert_eq!(mounting, scanned);
}

#[test]
fn the_route_table_matches_every_mounted_route() {
    let listed: BTreeSet<(String, String)> = ROUTES
        .iter()
        .map(|r| (r.path.to_owned(), r.methods.to_owned()))
        .collect();
    assert_eq!(listed, mounted());
}

#[test]
fn only_the_pages_and_the_owner_apis_are_open_to_the_lan() {
    for r in ROUTES {
        let loopback_only = bot::lan::LOOPBACK_ONLY
            .iter()
            .any(|p| r.path.starts_with(&format!("{p}/")));
        assert_eq!(r.lan, !loopback_only, "{}", r.path);
    }
}

#[test]
fn the_doc_and_the_page_name_every_path() {
    let doc = include_str!("../../../docs/web-routes.md");
    let page = bot::web_docs::page();
    for r in ROUTES {
        assert!(doc.contains(&format!("`{}`", r.path)), "doc: {}", r.path);
        assert!(
            page.contains(&format!("<code>{}</code>", r.path)),
            "page: {}",
            r.path
        );
    }
}

const OPENAPI: &str = include_str!("../../../docs/openapi.yaml");

/// `path -> (methods as mounted() spells them, x-lan)` from `docs/openapi.yaml`.
/// ponytail: a line scanner, not a YAML parser (no YAML crate in the workspace): it relies on
/// block style with 2-space path keys and 4-space `x-lan` / method keys under `paths:`; a full
/// YAML load is the pyyaml check in docs/web-routes.md#openapi.
fn spec_paths() -> BTreeMap<String, (String, Option<bool>)> {
    let mut out: BTreeMap<String, (Vec<String>, Option<bool>)> = BTreeMap::new();
    let mut current: Option<String> = None;
    let mut in_paths = false;
    for line in OPENAPI.lines().map(|l| l.trim_end_matches('\r')) {
        if !line.starts_with(' ') && !line.is_empty() && !line.starts_with('#') {
            in_paths = line == "paths:";
            continue;
        }
        if !in_paths {
            continue;
        }
        if let Some(key) = line.strip_prefix("  ").filter(|k| k.starts_with('/')) {
            let path = key.trim_end_matches(':').trim_matches('"').to_owned();
            out.entry(path.clone()).or_default();
            current = Some(path);
        } else if let (Some(key), Some(path)) = (line.strip_prefix("    "), &current)
            && !key.starts_with(' ')
        {
            let entry = out.get_mut(path).unwrap();
            match key.trim() {
                "x-lan: true" => entry.1 = Some(true),
                "x-lan: false" => entry.1 = Some(false),
                method => {
                    if let Some(m) = METHODS.iter().find(|m| method == format!("{m}:")) {
                        entry.0.push(m.to_ascii_uppercase());
                    }
                }
            }
        }
    }
    out.into_iter()
        .map(|(path, (mut methods, lan))| {
            methods.sort_by_key(|m| METHODS.iter().position(|x| x.eq_ignore_ascii_case(m)));
            (path, (methods.join(" "), lan))
        })
        .collect()
}

#[test]
fn the_openapi_spec_describes_every_mounted_route_with_its_lan_flag() {
    let spec = spec_paths();
    let described: BTreeSet<(String, String)> = spec
        .iter()
        .map(|(path, (methods, _))| (path.clone(), methods.clone()))
        .collect();
    assert_eq!(described, mounted());
    for r in ROUTES {
        assert_eq!(spec[r.path].1, Some(r.lan), "x-lan of {}", r.path);
    }
}

#[test]
fn every_ref_in_the_openapi_spec_resolves() {
    // `components:` -> `  <kind>:` -> `    <Name>:`.
    let mut defined = BTreeSet::new();
    let (mut in_components, mut kind) = (false, String::new());
    for line in OPENAPI.lines().map(|l| l.trim_end_matches('\r')) {
        if !line.starts_with(' ') && !line.is_empty() && !line.starts_with('#') {
            in_components = line == "components:";
        } else if !in_components {
        } else if let Some(k) = line.strip_prefix("  ").filter(|k| !k.starts_with(' ')) {
            kind = k.trim_end_matches(':').to_owned();
        } else if let Some(name) = line.strip_prefix("    ").filter(|n| !n.starts_with(' '))
            && let Some((name, _)) = name.split_once(':')
        {
            defined.insert(format!("#/components/{kind}/{name}"));
        }
    }
    let refs: Vec<&str> = OPENAPI
        .split("$ref: ")
        .skip(1)
        .map(|rest| {
            rest.split(['\r', '\n'])
                .next()
                .unwrap()
                .trim_matches(['"', '\''])
        })
        .collect();
    assert!(refs.len() > 10, "refs found: {}", refs.len());
    for r in refs {
        assert!(defined.contains(r), "dangling $ref {r}");
    }
}

#[tokio::test]
async fn get_openapi_yaml_serves_the_spec_file_and_refuses_a_foreign_host() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, bot::web_docs::routes(port)).await });
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/openapi.yaml");
    let ok = client.get(&url).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(
        ok.headers()["content-type"],
        "application/yaml; charset=utf-8"
    );
    assert_eq!(ok.text().await.unwrap(), OPENAPI);
    let foreign = client
        .get(&url)
        .header("host", format!("evil.example:{port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
}

#[tokio::test]
async fn get_docs_serves_the_table_on_loopback_and_refuses_a_foreign_host() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, bot::web_docs::routes(port)).await });
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/docs");
    let ok = client.get(&url).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    assert!(ok.text().await.unwrap().contains("<code>/kanban</code>"));
    let foreign = client
        .get(&url)
        .header("host", format!("evil.example:{port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
}
