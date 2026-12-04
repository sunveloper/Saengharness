//! Main-content extraction for `surf` passages: drop page chrome (nav, cookie banners, footers,
//! link lists), pick the content root, render text the way a browser lays it out, split it into
//! `(nearest heading, text)` blocks. Follows the mcpsurfr extractor (lxml), built on `scraper`.

use std::collections::HashSet;
use std::sync::LazyLock;

use ego_tree::NodeId;
use regex::Regex;
use scraper::{ElementRef, Html, Node};

/// A page as `(nearest heading, text)` blocks in page order.
pub type Blocks = Vec<(String, String)>;

const DROP_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "canvas", "iframe", "form", "button",
    "select", "nav", "header", "footer", "aside", "dialog",
];
const DROP_ROLES: &[&str] = &["navigation", "banner", "contentinfo", "search"];
/// class/id words that mark page chrome rather than content.
static CHROME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(^|[\s_-])(nav|navbar|navigation|menu|masthead|footer|sidebar|breadcrumbs?|cookie|consent|banner|social|share|sharing|related|comments?|advert|ads|promo|newsletter|subscribe|skip|toolbar|popup|modal|toc|spinner|loader|skeleton)([\s_-]|$)",
    )
    .unwrap()
});
/// Below this a `<main>`/`<article>` is a teaser, not the page's content.
const MIN_CONTENT: usize = 500;
/// Tags a browser breaks lines around; inline tags join without a space.
const LINE_TAGS: &[&str] = &[
    "address",
    "article",
    "blockquote",
    "dd",
    "details",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "main",
    "ol",
    "p",
    "section",
    "summary",
    "table",
    "tbody",
    "thead",
    "tfoot",
    "ul",
    "caption",
];
/// Leaf blocks for passages; a table row is one block so its cells stay together.
const BLOCKS: &[&str] = &[
    "p",
    "li",
    "pre",
    "blockquote",
    "tr",
    "dd",
    "dt",
    "figcaption",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
];
const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const LINKY: &[&str] = &["div", "ul", "ol", "section", "table", "dl"];
/// Wraps preformatted runs so whitespace cleanup leaves them alone.
const PRE: char = '\u{0}';
/// A real line break; newlines in the HTML source are only spaces.
const BR: char = '\u{1}';
/// Deeper than this, render falls back to flat text (mcpsurfr catches RecursionError).
const MAX_DEPTH: usize = 400;

fn name<'a>(el: &ElementRef<'a>) -> &'a str {
    el.value().name()
}

/// Flat text for sizing and link density: text nodes joined by a space, whitespace collapsed.
fn flat(el: &ElementRef) -> String {
    el.text()
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

/// Some sites style `<code>` as a block instead of using `<pre>`.
fn is_pre(el: &ElementRef) -> bool {
    name(el) == "pre" || (name(el) == "code" && el.text().collect::<String>().trim().contains('\n'))
}

fn walk(el: &ElementRef, parts: &mut String, depth: usize) {
    let tag = name(el);
    if depth > MAX_DEPTH {
        parts.push_str(&flat(el));
        return;
    }
    if tag == "br" {
        parts.push(BR);
    } else if is_pre(el) {
        let code: String = el.text().collect();
        let code = code.trim_matches('\n');
        if code.trim().is_empty() {
            parts.push(BR);
        } else {
            parts.extend([BR, PRE]);
            parts.push_str(code);
            parts.extend([PRE, BR]);
        }
    } else if tag == "tr" {
        let cells: Vec<String> = el
            .child_elements()
            .filter(|c| matches!(name(c), "td" | "th"))
            .map(|c| render(&c).split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|c| !c.is_empty())
            .collect();
        parts.push(BR);
        parts.push_str(&cells.join(" | "));
        parts.push(BR);
    } else {
        let line = LINE_TAGS.contains(&tag);
        if line {
            parts.push(BR);
        } else if tag == "a" {
            // Tag clouds put <a>s back to back: "guide" "security", not "guidesecurity".
            let first = el.children().next().and_then(|c| match c.value() {
                Node::Text(t) => t.chars().next(),
                _ => None,
            });
            if parts.chars().last().is_some_and(char::is_alphanumeric)
                && first.is_some_and(char::is_alphanumeric)
            {
                parts.push(' ');
            }
        }
        for child in el.children() {
            match child.value() {
                Node::Text(t) => parts.push_str(t),
                Node::Element(_) => {
                    if let Some(c) = ElementRef::wrap(child) {
                        walk(&c, parts, depth + 1);
                    }
                }
                _ => {}
            }
        }
        if line {
            parts.push(BR);
        }
    }
}

/// Text the way a browser lays it out: one line per block, code verbatim, one line per table
/// row with cells split by `" | "`.
pub fn render(el: &ElementRef) -> String {
    let mut parts = String::new();
    walk(el, &mut parts, 0);
    let mut out: Vec<String> = Vec::new();
    for (i, chunk) in parts.split(PRE).enumerate() {
        if i % 2 == 1 {
            let code = chunk.replace(BR, "\n").replace('\u{a0}', " ");
            out.push(
                code.split('\n')
                    .map(str::trim_end)
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        } else {
            out.extend(
                chunk
                    .split(BR)
                    .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")),
            );
        }
    }
    out.retain(|l| !l.trim().is_empty());
    out.join("\n")
}

/// Main content as `(nearest heading, text)` blocks. Only leaf blocks count, so an `<li>`
/// holding a `<p>` is not emitted twice; few blocks (text straight in `<div>`s) = flat lines.
pub fn blocks(page: &str) -> Blocks {
    let mut doc = Html::parse_document(page);
    clean(&mut doc);
    let Some(root) = main_root(&doc) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut heading = String::new();
    for el in root.descendent_elements() {
        let tag = name(&el);
        if !BLOCKS.contains(&tag)
            || el
                .descendent_elements()
                .skip(1)
                .any(|d| BLOCKS.contains(&name(&d)))
        {
            continue;
        }
        let text = if matches!(tag, "pre" | "tr") {
            render(&el)
        } else {
            render(&el).split_whitespace().collect::<Vec<_>>().join(" ")
        };
        if text.is_empty() {
            continue;
        }
        if HEADINGS.contains(&tag) {
            heading = text;
        } else {
            out.push((heading.clone(), text));
        }
    }
    let all = render(&root);
    let kept: usize = out.iter().map(|(_, t)| chars(t)).sum();
    if (kept as f64) < 0.3 * chars(&all) as f64 {
        return all
            .split('\n')
            .map(|l| (String::new(), l.to_string()))
            .collect();
    }
    out
}

fn detach(doc: &mut Html, ids: Vec<NodeId>) {
    for id in ids {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
}

fn reachable(doc: &Html) -> Vec<ElementRef<'_>> {
    doc.root_element().descendent_elements().collect()
}

/// Drop chrome in mcpsurfr order: tags/roles/hidden, chrome class/id, skip links, link lists.
fn clean(doc: &mut Html) {
    let ids = reachable(doc)
        .into_iter()
        .filter(|el| {
            let v = el.value();
            DROP_TAGS.contains(&v.name())
                || v.attr("role").is_some_and(|r| DROP_ROLES.contains(&r))
                || v.attr("aria-hidden") == Some("true")
                || v.attr("hidden").is_some()
        })
        .map(|el| el.id())
        .collect();
    detach(doc, ids);

    let containers: HashSet<_> = containers(doc);
    let ids = reachable(doc)
        .into_iter()
        .filter(|el| {
            let v = el.value();
            if matches!(v.name(), "html" | "body") || containers.contains(&el.id()) {
                return false;
            }
            let (class, id) = (v.attr("class"), v.id());
            (class.is_some() || id.is_some())
                && CHROME.is_match(&format!("{} {}", class.unwrap_or(""), id.unwrap_or("")))
        })
        .map(|el| el.id())
        .collect();
    detach(doc, ids);

    let ids = reachable(doc)
        .into_iter()
        .filter(|el| {
            name(el) == "a"
                && el.value().attr("href").is_some_and(|h| h.starts_with('#'))
                && flat(el).to_lowercase().starts_with("skip")
        })
        .map(|el| el.id())
        .collect();
    detach(doc, ids);
    drop_link_lists(doc, &containers);
}

fn is_container(el: &ElementRef) -> bool {
    matches!(name(el), "main" | "article") || el.value().attr("role") == Some("main")
}

/// `main`, `article`, `[role=main]`: never dropped as chrome or link lists.
fn containers(doc: &Html) -> HashSet<NodeId> {
    reachable(doc)
        .into_iter()
        .filter(is_container)
        .map(|el| el.id())
        .collect()
}

/// Drop blocks that are mostly short links: breadcrumbs, menus, version pickers, terse tables of
/// contents. Lists of descriptive links carry content and stay. Outer blocks first, as lxml.
fn drop_link_lists(doc: &mut Html, keep: &HashSet<NodeId>) {
    let candidates: Vec<NodeId> = reachable(doc)
        .into_iter()
        .filter(|el| LINKY.contains(&name(el)))
        .map(|el| el.id())
        .collect();
    for id in candidates {
        let Some(el) = doc.tree.get(id).and_then(ElementRef::wrap) else {
            continue;
        };
        // detached = its ancestor chain no longer reaches the document root
        let attached = el.ancestors().any(|a| a.id() == doc.tree.root().id());
        if keep.contains(&id)
            || !attached
            || el
                .descendent_elements()
                .skip(1)
                .any(|d| matches!(name(&d), "main" | "article"))
        {
            continue;
        }
        let total = chars(&flat(&el));
        if total < 20 {
            continue;
        }
        let links: Vec<String> = el
            .descendent_elements()
            .filter(|d| name(d) == "a")
            .map(|a| flat(&a))
            .collect();
        let linked: usize = links.iter().map(|t| chars(t)).sum();
        if links.len() < 2
            || linked as f64 <= 0.5 * total as f64
            || total - linked.min(total) >= 200
        {
            continue;
        }
        // Judge lists by their items: one descriptive item may hold several short links.
        let items: Vec<String> = el
            .descendent_elements()
            .filter(|d| name(d) == "li")
            .map(|li| flat(&li))
            .collect();
        let units = if items.is_empty() { links } else { items };
        let words: usize = units.iter().map(|t| t.split_whitespace().count()).sum();
        if (words as f64) / (units.len() as f64) < 4.0 {
            detach(doc, vec![id]);
        }
    }
}

/// A single real `<article>` >= 500 chars is the content; else the largest `main`/`[role=main]`/
/// `article` >= 500 chars; else `<body>`; else the document.
fn main_root(doc: &Html) -> Option<ElementRef<'_>> {
    let all = reachable(doc);
    let articles: Vec<_> = all
        .iter()
        .filter(|el| name(el) == "article" && chars(&flat(el)) >= MIN_CONTENT)
        .collect();
    if articles.len() == 1 {
        return Some(*articles[0]);
    }
    let best = all
        .iter()
        .filter(|el| is_container(el))
        .map(|el| (chars(&flat(el)), *el))
        .filter(|(n, _)| *n >= MIN_CONTENT)
        .max_by_key(|(n, _)| *n)
        .map(|(_, el)| el);
    best.or_else(|| all.iter().find(|el| name(el) == "body").copied())
        .or(Some(doc.root_element()))
}
