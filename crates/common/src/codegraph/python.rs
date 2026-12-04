//! Python parsing with tree-sitter-python, held to what CPython 3.12 `ast.parse`
//! accepts (`docs/spikes.md` S6). Pure and silent: anything CPython would reject is `None`.

use std::collections::HashMap;

use tree_sitter::{Node, Parser, Tree};
use unicode_normalization::UnicodeNormalization;

use super::parse::{Parsed, ParsedSymbol, named_children, text};

/// Parse one Python file into symbols (post-order) and imports (source order).
pub(crate) fn parse(src: &str) -> Option<Parsed> {
    let (tree, text) = pipeline(src)?;
    let mut collector = Collector {
        src: &text,
        out: Parsed::default(),
        stack: Vec::new(),
        calls: Vec::new(),
    };
    for child in named_children(tree.root_node()) {
        collector.visit(child);
    }
    Some(collector.out)
}

/// `{param: has_default}` of the first function whose qualname is `qual`; `None` when the
/// source does not parse or no function matches. Splats and separators are left out.
pub fn py_param_defaults(src: &str, qual: &str) -> Option<HashMap<String, bool>> {
    super::parse::deep(|| {
        let (tree, text) = pipeline(src)?;
        let func = find_function(tree.root_node(), &text, qual, &mut Vec::new())?;
        let params = func.child_by_field_name("parameters")?;
        let mut out = HashMap::new();
        for p in named_children(params) {
            match p.kind() {
                "identifier" => {
                    out.insert(nfkc(text_of(p, &text)), false);
                }
                "typed_parameter" => {
                    if let Some(id) = p.named_child(0).filter(|c| c.kind() == "identifier") {
                        out.insert(nfkc(text_of(id, &text)), false);
                    }
                }
                "default_parameter" | "typed_default_parameter" => {
                    if let Some(name) = p.child_by_field_name("name") {
                        out.insert(nfkc(text_of(name, &text)), true);
                    }
                }
                _ => {}
            }
        }
        Some(out)
    })
}

fn find_function<'t>(
    node: Node<'t>,
    src: &str,
    qual: &str,
    stack: &mut Vec<String>,
) -> Option<Node<'t>> {
    for child in named_children(node) {
        let kind = child.kind();
        if matches!(kind, "function_definition" | "class_definition") {
            let name = child
                .child_by_field_name("name")
                .map(|n| nfkc(text_of(n, src)))
                .unwrap_or_default(); // silent-ok: Option::map on an absent name field; empty name never matches qual
            stack.push(name);
            if kind == "function_definition" && stack.join(".") == qual {
                return Some(child);
            }
            let found = find_function(child, src, qual, stack);
            stack.pop();
            if found.is_some() {
                return found;
            }
        } else if let Some(found) = find_function(child, src, qual, stack) {
            return Some(found);
        }
    }
    None
}

fn text_of<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    text(node, src)
}

fn nfkc(s: &str) -> String {
    if s.is_ascii() {
        s.to_string()
    } else {
        s.nfkc().collect()
    }
}

// ── pipeline ────────────────────────────────────────────────────────

/// Normalise, parse (with the f-string `:=` rewrite), retry once with padded continuations,
/// then apply the CPython-only rejections. Returns the tree and the text it was parsed from.
fn pipeline(src: &str) -> Option<(Tree, String)> {
    let normalized = src.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.contains('\0') {
        return None;
    }
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .map_err(|e| {
            tracing::warn!(
                error = %e,
                reason = "grammar version mismatch",
                "codegraph: set_language failed"
            );
        })
        .ok()?; // silent-ok: error logged by the map_err warn above
    let (mut tree, mut text) = parse_rewriting(&mut parser, normalized)?;
    if tree.root_node().has_error() {
        let padded = pad_continuations(&text)?;
        (tree, text) = parse_rewriting(&mut parser, padded)?;
        if tree.root_node().has_error() {
            return None;
        }
    }
    if py3_reject(tree.root_node(), &text) || token_reject(tree.root_node(), &text) {
        return None;
    }
    Some((tree, text))
}

const FSTRING_FIELDS: &[&str] = &["interpolation", "format_expression"];
const FSTRING_STOPS: &[&str] = &[
    "parenthesized_expression",
    "tuple",
    "list",
    "set",
    "dictionary",
    "subscript",
    "argument_list",
    "generator_expression",
    "list_comprehension",
    "set_comprehension",
    "dictionary_comprehension",
];

/// tree-sitter lexes `:=` in an f-string field as a walrus; CPython ends the expression at the
/// first top-level `:`. Blank each such `=` and reparse until none is left.
fn parse_rewriting(parser: &mut Parser, text: String) -> Option<(Tree, String)> {
    let mut bytes = text.into_bytes();
    let has_walrus = bytes.windows(2).any(|w| w == b":=");
    loop {
        let tree = parser.parse(&bytes, None)?;
        if !has_walrus {
            return Some((tree, String::from_utf8(bytes).ok()?)); // silent-ok: bytes came from a String and only ASCII bytes were replaced by spaces, so from_utf8 cannot fail
        }
        let mut targets = Vec::new();
        preorder(tree.root_node(), |node| {
            if node.kind() == ":=" && in_fstring_field(node) {
                targets.push(node.start_byte() + 1);
            }
            Flow::Descend
        });
        if targets.is_empty() {
            return Some((tree, String::from_utf8(bytes).ok()?)); // silent-ok: bytes came from a String and only ASCII bytes were replaced by spaces, so from_utf8 cannot fail
        }
        for at in targets {
            bytes[at] = b' ';
        }
    }
}

fn in_fstring_field(node: Node<'_>) -> bool {
    let mut cur = node.parent();
    while let Some(n) = cur {
        if FSTRING_FIELDS.contains(&n.kind()) {
            return true;
        }
        if FSTRING_STOPS.contains(&n.kind()) {
            return false;
        }
        cur = n.parent();
    }
    false
}

fn ws_width(ws: &str) -> usize {
    ws.chars().fold(0, |w, c| match c {
        '\t' => w + 8,
        '\x0c' => 0,
        _ => w + 1,
    })
}

/// A line inside brackets or after `\`+newline that starts left of the block indent makes the
/// scanner emit a false DEDENT; CPython ignores indentation there. Re-indent such lines.
/// `None` when nothing was padded.
fn pad_continuations(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 64);
    let mut padded = false;
    let mut quote: Option<(u8, bool)> = None;
    let mut depth = 0usize;
    let mut continued = false;
    let mut indent = String::new();
    for line in text.split_inclusive('\n') {
        let ws_len = line
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t' | b'\x0c'))
            .count();
        let (ws, rest) = line.split_at(ws_len);
        let blank = rest.trim().is_empty() || rest.starts_with('#');
        if quote.is_none() && (depth > 0 || continued) && !blank && ws_width(ws) < ws_width(&indent)
        {
            out.push_str(&indent);
            out.push_str(rest);
            padded = true;
        } else {
            if quote.is_none() && !blank {
                indent = ws.to_string();
            }
            out.push_str(line);
        }
        continued = false;
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if let Some((q, triple)) = quote {
                if c == b'\\' {
                    i += 2;
                    continue;
                }
                if triple && b[i..].starts_with(&[q, q, q]) {
                    quote = None;
                    i += 3;
                    continue;
                }
                if (!triple && c == q) || (!triple && c == b'\n') {
                    quote = None;
                }
                i += 1;
                continue;
            }
            match c {
                b'#' => {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                }
                b'"' | b'\'' => {
                    if b[i..].starts_with(&[c, c, c]) {
                        quote = Some((c, true));
                        i += 3;
                        continue;
                    }
                    quote = Some((c, false));
                }
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b'\\' if b.get(i + 1) == Some(&b'\n') => continued = true,
                _ => {}
            }
            i += 1;
        }
    }
    padded.then_some(out)
}

#[derive(PartialEq, Eq)]
enum Flow {
    Descend,
    Skip,
    Stop,
}

/// Iterative pre-order walk over every node (named and anonymous).
fn preorder<'t>(root: Node<'t>, mut f: impl FnMut(Node<'t>) -> Flow) {
    let mut cursor = root.walk();
    loop {
        match f(cursor.node()) {
            Flow::Stop => return,
            Flow::Descend if cursor.goto_first_child() => continue,
            _ => {}
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

// ── py3_reject ──────────────────────────────────────────────────────

/// Trees tree-sitter accepts but CPython 3.12 rejects.
fn py3_reject(root: Node<'_>, src: &str) -> bool {
    let mut rejected = false;
    preorder(root, |node| {
        if rejects(node, src) {
            rejected = true;
            Flow::Stop
        } else {
            Flow::Descend
        }
    });
    rejected
}

fn has_token(node: Node<'_>, kind: &str) -> bool {
    (0..node.child_count()).any(|i| node.child(i).is_some_and(|c| c.kind() == kind))
}

fn real_children(node: Node<'_>) -> Vec<Node<'_>> {
    named_children(node)
        .into_iter()
        .filter(|c| !c.is_extra())
        .collect()
}

fn rejects(node: Node<'_>, src: &str) -> bool {
    let t = || text(node, src);
    match node.kind() {
        "print_statement" => !named_children(node).iter().any(|c| c.kind() == "chevron"),
        "exec_statement" | "<>" => true,
        "identifier" => matches!(t(), "async" | "await" | "nonlocal"),
        "integer" => {
            let s = t();
            if s.ends_with(['l', 'L']) {
                return true;
            }
            s.len() > 1
                && s.starts_with('0')
                && !s.ends_with(['j', 'J'])
                && s.chars().all(|c| c.is_ascii_digit() || c == '_')
                && s.chars().any(|c| c.is_ascii_digit() && c != '0')
        }
        "string" => {
            let Some(start) = node.child(0) else {
                return false;
            };
            let open = text(start, src);
            if open.starts_with('`') {
                return true;
            }
            let prefix: String = open
                .chars()
                .take_while(|c| c.is_ascii_alphabetic())
                .collect::<String>()
                .to_lowercase();
            !prefix.is_empty()
                && !matches!(
                    prefix.as_str(),
                    "r" | "u" | "b" | "f" | "br" | "rb" | "fr" | "rf"
                )
        }
        "argument_list" => args_reject(node),
        "parameters" | "lambda_parameters" => params_reject(node),
        "except_clause" => {
            has_token(node, ",")
                || (has_token(node, "*") && node.child_by_field_name("value").is_none())
        }
        "for_in_clause" => has_token(node, ","),
        "raise_statement" => named_children(node)
            .iter()
            .any(|c| c.kind() == "expression_list"),
        "named_expression" => !walrus_ok(node),
        "format_specifier" => fspec_newline(node, src),
        "augmented_assignment" => !node.child_by_field_name("left").is_some_and(single_target),
        "delete_statement" => real_children(node).into_iter().any(|c| !del_target(c)),
        _ => false,
    }
}

fn args_reject(node: Node<'_>) -> bool {
    let mut kw_splat = false;
    let mut keyword = false;
    for c in real_children(node) {
        match c.kind() {
            "dictionary_splat" => kw_splat = true,
            "list_splat" => {
                if kw_splat {
                    return true;
                }
            }
            "keyword_argument" => keyword = true,
            _ => {
                if kw_splat || keyword {
                    return true;
                }
            }
        }
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Param {
    Plain,
    Default,
    Star,
    BareStar,
    KwSplat,
    Slash,
    Tuple,
    Other,
}

fn classify(node: Node<'_>) -> Param {
    match node.kind() {
        "identifier" => Param::Plain,
        "default_parameter" | "typed_default_parameter" => Param::Default,
        "list_splat_pattern" => Param::Star,
        "keyword_separator" => Param::BareStar,
        "dictionary_splat_pattern" => Param::KwSplat,
        "positional_separator" => Param::Slash,
        "tuple_pattern" => Param::Tuple,
        "typed_parameter" => node.named_child(0).map_or(Param::Other, classify),
        _ => Param::Other,
    }
}

fn params_reject(node: Node<'_>) -> bool {
    let params: Vec<Param> = real_children(node).into_iter().map(classify).collect();
    let (mut kw_splat, mut slash, mut star, mut default) = (false, false, false, false);
    for (i, &p) in params.iter().enumerate() {
        if kw_splat || p == Param::Tuple {
            return true;
        }
        match p {
            Param::KwSplat => kw_splat = true,
            Param::Slash => {
                if i == 0 || slash || star {
                    return true;
                }
                slash = true;
            }
            Param::Star | Param::BareStar => {
                if star {
                    return true;
                }
                star = true;
                if p == Param::BareStar
                    && !matches!(params.get(i + 1), Some(Param::Plain | Param::Default))
                {
                    return true;
                }
            }
            Param::Plain => {
                if default && !star {
                    return true;
                }
            }
            Param::Default => default = true,
            _ => {}
        }
    }
    false
}

const WALRUS_PARENTS: &[&str] = &[
    "parenthesized_expression",
    "if_statement",
    "elif_clause",
    "while_statement",
    "match_statement",
    "decorator",
    "argument_list",
    "subscript",
    "list",
    "set",
    "tuple",
    "list_comprehension",
    "set_comprehension",
    "generator_expression",
];

fn walrus_ok(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        k if WALRUS_PARENTS.contains(&k) => true,
        "if_clause" => parent.parent().is_some_and(|g| g.kind() == "case_clause"),
        "with_item" => parent.parent().is_some_and(|clause| {
            clause.kind() == "with_clause"
                && has_token(clause, "(")
                && !named_children(clause).iter().any(|item| {
                    item.kind() == "with_item"
                        && item
                            .child_by_field_name("value")
                            .is_some_and(|v| v.kind() == "as_pattern")
                })
        }),
        _ => false,
    }
}

fn fspec_newline(node: Node<'_>, src: &str) -> bool {
    let mut cur = node.parent();
    while let Some(n) = cur {
        if n.kind() == "string" {
            let open = n.child(0).map(|c| text(c, src)).unwrap_or("");
            if open.ends_with("'''") || open.ends_with("\"\"\"") {
                return false;
            }
            break;
        }
        cur = n.parent();
    }
    let end = node.parent().map_or(node.end_byte(), |p| {
        node.end_byte().max(p.end_byte().saturating_sub(1))
    });
    let mut at = node.start_byte();
    for child in named_children(node) {
        if src[at..child.start_byte().max(at)].contains('\n') {
            return true;
        }
        at = at.max(child.end_byte());
    }
    end > at && src[at..end].contains('\n')
}

fn single_target(node: Node<'_>) -> bool {
    match node.kind() {
        "identifier" | "attribute" | "subscript" => true,
        "parenthesized_expression" | "tuple_pattern" => {
            let inner = real_children(node);
            !has_token(node, ",") && inner.len() == 1 && single_target(inner[0])
        }
        _ => false,
    }
}

fn del_target(node: Node<'_>) -> bool {
    match node.kind() {
        "identifier" | "attribute" | "subscript" => true,
        "expression_list"
        | "tuple"
        | "list"
        | "parenthesized_expression"
        | "pattern_list"
        | "tuple_pattern"
        | "list_pattern" => real_children(node).into_iter().all(del_target),
        _ => false,
    }
}

// ── token pass ──────────────────────────────────────────────────────

/// Checks the CPython tokenizer makes and the grammar's extras skip: stray characters between
/// tokens, bracket depth, and the indentation stack.
fn token_reject(root: Node<'_>, src: &str) -> bool {
    let mut tokens = Vec::new();
    preorder(root, |node| {
        if node == root {
            return Flow::Descend;
        }
        let is_string = node.kind() == "string";
        if (is_string || node.child_count() == 0) && node.start_byte() < node.end_byte() {
            tokens.push(node);
        }
        if is_string { Flow::Skip } else { Flow::Descend }
    });
    let mut prev_end = 0usize;
    let mut prev_row: Option<usize> = None;
    let mut depth = 0usize;
    let mut continued = false;
    let mut indents: Vec<(usize, usize)> = vec![(0, 0)];
    let mut opens_block = false;
    let bad_gap = |gap: &str, continued: &mut bool| {
        for c in gap.chars() {
            match c {
                ' ' | '\t' | '\x0c' | '\n' | '\r' => {}
                '\\' => *continued = true,
                _ => return true,
            }
        }
        false
    };
    for tok in tokens {
        let start = tok.start_byte();
        if start < prev_end {
            continue;
        }
        if bad_gap(&src[prev_end..start], &mut continued) {
            return true;
        }
        prev_end = tok.end_byte();
        match tok.kind() {
            "comment" => continue,
            "line_continuation" => {
                continued = true;
                continue;
            }
            _ => {}
        }
        let row = tok.start_position().row;
        if depth == 0 && !continued && prev_row.is_none_or(|r| row > r) {
            let line_start = src[..start].rfind('\n').map_or(0, |i| i + 1);
            if indent_reject(&src[line_start..start], opens_block, &mut indents) {
                return true;
            }
        }
        continued = false;
        prev_row = Some(tok.end_position().row);
        opens_block = tok.kind() == ":";
        match tok.kind() {
            "(" | "[" | "{" => {
                depth += 1;
                if depth > 200 {
                    return true;
                }
            }
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    bad_gap(&src[prev_end..], &mut continued)
}

/// CPython's tokenizer: an indent only after a block-opening `:`, a dedent only back to an
/// enclosing level, tabs and spaces consistent both ways.
fn indent_reject(ws: &str, opens_block: bool, stack: &mut Vec<(usize, usize)>) -> bool {
    let (mut col, mut alt) = (0usize, 0usize);
    for c in ws.chars() {
        match c {
            '\t' => {
                col = (col / 8 + 1) * 8;
                alt += 1;
            }
            '\x0c' => (col, alt) = (0, 0),
            _ => {
                col += 1;
                alt += 1;
            }
        }
    }
    let top = *stack.last().expect("base indent");
    if col > top.0 {
        if !opens_block || stack.len() >= 100 || alt <= top.1 {
            return true;
        }
        stack.push((col, alt));
        return false;
    }
    while stack.len() > 1 && col < stack.last().expect("base indent").0 {
        stack.pop();
    }
    let top = *stack.last().expect("base indent");
    col != top.0 || alt != top.1
}

// ── collector ───────────────────────────────────────────────────────

struct Collector<'s> {
    src: &'s str,
    out: Parsed,
    stack: Vec<String>,
    calls: Vec<Vec<(String, usize)>>,
}

impl Collector<'_> {
    fn visit_children(&mut self, node: Node<'_>) {
        for child in named_children(node) {
            self.visit(child);
        }
    }

    fn visit(&mut self, node: Node<'_>) {
        let line = node.start_position().row + 1;
        match node.kind() {
            "function_definition" => {
                let kind = if self.stack.is_empty() {
                    "function"
                } else {
                    "method"
                };
                self.def(node, kind);
            }
            "class_definition" => self.def(node, "class"),
            "decorated_definition" => {
                if let Some(def) = node.child_by_field_name("definition") {
                    self.visit(def);
                }
                for dec in named_children(node) {
                    if dec.kind() == "decorator" {
                        self.visit_children(dec);
                    }
                }
            }
            "call" => {
                if let (Some(callee), Some(top)) = (self.callee(node), self.calls.last_mut()) {
                    top.push((callee, line));
                }
                self.visit_children(node);
            }
            "import_statement" => {
                let mut cursor = node.walk();
                let names: Vec<String> = node
                    .children_by_field_name("name", &mut cursor)
                    .map(|n| self.dotted(n))
                    .collect();
                for name in names {
                    self.out.imports.push((String::new(), name, line));
                }
            }
            "import_from_statement" | "future_import_statement" => {
                let module = if node.kind() == "future_import_statement" {
                    "__future__".to_string()
                } else {
                    match node.child_by_field_name("module_name") {
                        Some(m) if m.kind() == "relative_import" => named_children(m)
                            .into_iter()
                            .find(|c| c.kind() == "dotted_name")
                            .map(|d| self.dotted(d))
                            .unwrap_or_default(), // silent-ok: Option::find on a relative import without a dotted_name; empty module is the fallback
                        Some(m) => self.dotted(m),
                        None => String::new(),
                    }
                };
                let mut cursor = node.walk();
                let mut names: Vec<String> = node
                    .children_by_field_name("name", &mut cursor)
                    .map(|n| self.dotted(n))
                    .collect();
                if named_children(node)
                    .iter()
                    .any(|c| c.kind() == "wildcard_import")
                {
                    names.push("*".into());
                }
                for name in names {
                    self.out.imports.push((module.clone(), name, line));
                }
            }
            "type_alias_statement" => {
                let fake = node
                    .child_by_field_name("left")
                    .and_then(|l| l.named_child(0))
                    .is_some_and(|n| !matches!(n.kind(), "identifier" | "generic_type"));
                if fake && let Some(top) = self.calls.last_mut() {
                    top.push(("type".into(), line));
                }
                self.visit_children(node);
            }
            _ => self.visit_children(node),
        }
    }

    fn def(&mut self, node: Node<'_>, kind: &str) {
        let name = node
            .child_by_field_name("name")
            .map(|n| nfkc(text(n, self.src)))
            .unwrap_or_default(); // silent-ok: Option::map on an absent name field; empty name is the fallback
        let mut qual = self.stack.clone();
        qual.push(name.clone());
        let signature = if kind == "class" {
            String::new()
        } else {
            self.signature(node)
        };
        self.stack.push(name.clone());
        self.calls.push(Vec::new());
        if let Some(body) = node.child_by_field_name("body") {
            self.visit(body);
        }
        let calls = self.calls.pop().unwrap_or_default(); // silent-ok: Vec::pop on the frame pushed just above; cannot be None
        self.stack.pop();
        self.out.symbols.push((
            ParsedSymbol {
                name,
                qualname: qual.join("."),
                kind: kind.to_string(),
                lineno: node.start_position().row + 1,
                end_lineno: end_line(node),
                signature,
            },
            calls,
        ));
    }

    fn signature(&self, node: Node<'_>) -> String {
        let parts: Vec<String> = node
            .child_by_field_name("parameters")
            .map(named_children)
            .unwrap_or_default() // silent-ok: Option::map on a def without parameters; empty list is the normal case
            .into_iter()
            .filter_map(|p| self.param(p))
            .collect();
        format!("({})", parts.join(", "))
    }

    fn param(&self, node: Node<'_>) -> Option<String> {
        let name_of = |n: Option<Node<'_>>| n.map(|n| nfkc(text(n, self.src)));
        match node.kind() {
            "identifier" => name_of(Some(node)),
            "typed_parameter" => node.named_child(0).and_then(|c| self.param(c)),
            "default_parameter" | "typed_default_parameter" => {
                name_of(node.child_by_field_name("name"))
            }
            "list_splat_pattern" => name_of(node.named_child(0)).map(|n| format!("*{n}")),
            "dictionary_splat_pattern" => name_of(node.named_child(0)).map(|n| format!("**{n}")),
            "keyword_separator" => Some("*".into()),
            "positional_separator" => Some("/".into()),
            _ => None,
        }
    }

    fn callee(&self, call: Node<'_>) -> Option<String> {
        let mut func = call.child_by_field_name("function")?;
        while matches!(func.kind(), "parenthesized_expression" | "list_splat") {
            func = func.named_child(0)?;
        }
        match func.kind() {
            "identifier" => Some(nfkc(text(func, self.src))),
            "attribute" => func
                .child_by_field_name("attribute")
                .map(|a| nfkc(text(a, self.src))),
            _ => None,
        }
    }

    fn dotted(&self, node: Node<'_>) -> String {
        match node.kind() {
            "aliased_import" => node
                .child_by_field_name("name")
                .map(|n| self.dotted(n))
                .unwrap_or_default(), // silent-ok: Option::map on an absent name field; empty string is the fallback
            "dotted_name" => named_children(node)
                .into_iter()
                .filter(|c| c.kind() == "identifier")
                .map(|c| nfkc(text(c, self.src)))
                .collect::<Vec<_>>()
                .join("."),
            _ => nfkc(text(node, self.src)),
        }
    }
}

/// End row (1-based) of the deepest last non-extra descendant: tree-sitter keeps a trailing
/// comment at block indent inside the block, `ast` does not.
fn end_line(node: Node<'_>) -> usize {
    let mut cursor = node.walk();
    'down: while cursor.goto_last_child() {
        while cursor.node().is_extra() {
            if !cursor.goto_previous_sibling() {
                cursor.goto_parent();
                break 'down;
            }
        }
    }
    cursor.node().end_position().row + 1
}
