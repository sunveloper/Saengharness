//! Language registry and the generic tree-sitter collector (every language except Python).
//! Pure and silent: a file that does not parse cleanly is `None`, never an error.

use tree_sitter::{Language, Node, Parser};

use super::python;

/// One definition found in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSymbol {
    pub name: String,
    pub qualname: String,
    pub kind: String,
    pub lineno: usize,
    pub end_lineno: usize,
    /// Parameter names only (`(a, b)`); empty for non-callables.
    pub signature: String,
}

/// A parsed file: symbols with their own calls `(callee, line)`, and imports
/// `(module, name, line)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    pub symbols: Vec<(ParsedSymbol, Vec<(String, usize)>)>,
    pub imports: Vec<(String, String, usize)>,
}

pub(crate) struct Spec {
    pub name: &'static str,
    pub suffixes: &'static [&'static str],
    language: fn() -> Language,
    defs: &'static [(&'static str, &'static str)],
    containers: &'static [&'static str],
    calls: &'static [&'static str],
    imports: &'static [&'static str],
    declarators: &'static [&'static str],
    value_is_function: &'static [&'static str],
}

const JS_TS_DEFS: &[(&str, &str)] = &[
    ("function_declaration", "function"),
    ("generator_function_declaration", "function"),
    ("function_expression", "function"),
    ("class_declaration", "class"),
    ("abstract_class_declaration", "class"),
    ("method_definition", "method"),
    ("method_signature", "method"),
    ("interface_declaration", "interface"),
    ("type_alias_declaration", "type"),
    ("enum_declaration", "enum"),
];
const TS_CONTAINERS: &[&str] = &[
    "class_declaration",
    "abstract_class_declaration",
    "interface_declaration",
    "enum_declaration",
];
const JS_CALLS: &[&str] = &[
    "call_expression",
    "new_expression",
    "jsx_opening_element",
    "jsx_self_closing_element",
];
const JS_IMPORTS: &[&str] = &["import_statement"];
const JS_FN_VALUES: &[&str] = &["arrow_function", "function_expression", "function"];
const TS_DECLARATORS: &[&str] = &["variable_declarator", "public_field_definition"];

const TS: Spec = Spec {
    name: "typescript",
    suffixes: &[".ts", ".mts", ".cts"],
    language: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
    defs: JS_TS_DEFS,
    containers: TS_CONTAINERS,
    calls: JS_CALLS,
    imports: JS_IMPORTS,
    declarators: TS_DECLARATORS,
    value_is_function: JS_FN_VALUES,
};
const TSX: Spec = Spec {
    name: "tsx",
    suffixes: &[".tsx"],
    language: || tree_sitter_typescript::LANGUAGE_TSX.into(),
    ..TS
};
const JS: Spec = Spec {
    name: "javascript",
    suffixes: &[".js", ".jsx", ".mjs", ".cjs"],
    language: || tree_sitter_javascript::LANGUAGE.into(),
    containers: &["class_declaration"],
    declarators: &["variable_declarator", "field_definition"],
    ..TS
};
const RUST: Spec = Spec {
    name: "rust",
    suffixes: &[".rs"],
    language: || tree_sitter_rust::LANGUAGE.into(),
    defs: &[
        ("function_item", "function"),
        ("function_signature_item", "function"),
        ("struct_item", "class"),
        ("enum_item", "enum"),
        ("trait_item", "interface"),
        ("type_item", "type"),
    ],
    containers: &["impl_item", "trait_item", "mod_item"],
    calls: &["call_expression", "macro_invocation"],
    imports: &["use_declaration"],
    declarators: &[],
    value_is_function: &[],
};
const GO: Spec = Spec {
    name: "go",
    suffixes: &[".go"],
    language: || tree_sitter_go::LANGUAGE.into(),
    defs: &[
        ("function_declaration", "function"),
        ("method_declaration", "method"),
        ("type_spec", "type"),
    ],
    containers: &[],
    calls: &["call_expression"],
    imports: &[],
    declarators: &[],
    value_is_function: &[],
};
const JAVA: Spec = Spec {
    name: "java",
    suffixes: &[".java"],
    language: || tree_sitter_java::LANGUAGE.into(),
    defs: &[
        ("class_declaration", "class"),
        ("record_declaration", "class"),
        ("interface_declaration", "interface"),
        ("annotation_type_declaration", "interface"),
        ("enum_declaration", "enum"),
        ("method_declaration", "method"),
        ("constructor_declaration", "method"),
    ],
    containers: &[
        "class_declaration",
        "record_declaration",
        "interface_declaration",
        "annotation_type_declaration",
        "enum_declaration",
    ],
    calls: &["method_invocation", "object_creation_expression"],
    ..GO
};
const C: Spec = Spec {
    name: "c",
    suffixes: &[".c", ".h"],
    language: || tree_sitter_c::LANGUAGE.into(),
    defs: &[
        ("function_definition", "function"),
        ("struct_specifier", "class"),
        ("union_specifier", "class"),
        ("enum_specifier", "enum"),
        ("type_definition", "type"),
    ],
    containers: &["struct_specifier", "union_specifier"],
    ..GO
};
const CPP: Spec = Spec {
    name: "cpp",
    suffixes: &[".cc", ".cpp", ".cxx", ".cppm", ".hpp", ".hh", ".hxx"],
    language: || tree_sitter_cpp::LANGUAGE.into(),
    defs: &[
        ("function_definition", "function"),
        ("class_specifier", "class"),
        ("struct_specifier", "class"),
        ("union_specifier", "class"),
        ("enum_specifier", "enum"),
        ("type_definition", "type"),
        ("namespace_definition", "namespace"),
    ],
    containers: &[
        "class_specifier",
        "struct_specifier",
        "union_specifier",
        "namespace_definition",
    ],
    ..GO
};
const CSHARP: Spec = Spec {
    name: "c_sharp",
    suffixes: &[".cs"],
    language: || tree_sitter_c_sharp::LANGUAGE.into(),
    defs: &[
        ("class_declaration", "class"),
        ("struct_declaration", "class"),
        ("record_declaration", "class"),
        ("interface_declaration", "interface"),
        ("enum_declaration", "enum"),
        ("method_declaration", "method"),
        ("constructor_declaration", "method"),
        ("local_function_statement", "function"),
        ("delegate_declaration", "type"),
        ("namespace_declaration", "namespace"),
    ],
    containers: &[
        "class_declaration",
        "struct_declaration",
        "record_declaration",
        "interface_declaration",
        "enum_declaration",
        "namespace_declaration",
    ],
    calls: &["invocation_expression", "object_creation_expression"],
    ..GO
};
const RUBY: Spec = Spec {
    name: "ruby",
    suffixes: &[".rb", ".rake", ".gemspec"],
    language: || tree_sitter_ruby::LANGUAGE.into(),
    defs: &[
        ("method", "method"),
        ("singleton_method", "method"),
        ("class", "class"),
        ("module", "namespace"),
    ],
    containers: &["class", "module", "singleton_class"],
    calls: &["call", "method_call"],
    ..GO
};

/// Languages whose symbols enter the index (Python is handled separately).
const INDEX_SPECS: &[&Spec] = &[&TS, &TSX, &JS, &RUST];
/// Outline/unfold-only languages, on top of [`INDEX_SPECS`].
const READ_ONLY_SPECS: &[&Spec] = &[&GO, &JAVA, &C, &CPP, &CSHARP, &RUBY];

fn all_specs() -> impl Iterator<Item = &'static Spec> {
    INDEX_SPECS.iter().chain(READ_ONLY_SPECS).copied()
}

fn suffix_list(specs: impl Iterator<Item = &'static Spec>) -> Vec<&'static str> {
    let mut rest: Vec<&'static str> = specs.flat_map(|s| s.suffixes.iter().copied()).collect();
    rest.sort_unstable();
    let mut out = vec![".py"];
    out.extend(rest);
    out
}

/// Suffixes whose files are indexed: `.py` first, then the rest sorted.
pub fn indexable_suffixes() -> Vec<&'static str> {
    suffix_list(INDEX_SPECS.iter().copied())
}

/// Suffixes the outline/unfold views can read (a superset of [`indexable_suffixes`]).
pub fn read_suffixes() -> Vec<&'static str> {
    suffix_list(all_specs())
}

/// Language name for a suffix (`.py` is `python`); `""` when unknown. Case-insensitive.
pub fn language_for(suffix: &str) -> &'static str {
    let suffix = suffix.to_lowercase();
    if suffix == ".py" {
        return "python";
    }
    all_specs()
        .find(|s| s.suffixes.contains(&suffix.as_str()))
        .map_or("", |s| s.name)
}

pub(crate) fn spec_for(path: &str, specs: &[&'static Spec]) -> Option<&'static Spec> {
    let lower = path.to_lowercase();
    specs
        .iter()
        .copied()
        .find(|s| s.suffixes.iter().any(|x| lower.ends_with(x)))
}

/// Language name of a path for the outline header; `""` when unknown.
pub(crate) fn language_name(path: &str) -> &'static str {
    if path.to_lowercase().ends_with(".py") {
        return "python";
    }
    let all: Vec<&'static Spec> = all_specs().collect();
    spec_for(path, &all).map_or("", |s| s.name)
}

/// Parse an indexable file; `None` for an unknown suffix or a file that does not parse cleanly.
pub fn parse_source(path: &str, src: &str) -> Option<Parsed> {
    parse_with(path, src, INDEX_SPECS)
}

/// Like [`parse_source`] but also covers the outline-only languages.
pub fn parse_for_outline(path: &str, src: &str) -> Option<Parsed> {
    let all: Vec<&'static Spec> = all_specs().collect();
    parse_with(path, src, &all)
}

fn parse_with(path: &str, src: &str, specs: &[&'static Spec]) -> Option<Parsed> {
    if path.to_lowercase().ends_with(".py") {
        return deep(|| python::parse(src));
    }
    let spec = spec_for(path, specs)?;
    deep(|| generic_parse(spec, src))
}

/// Run `f` on a 64 MiB stack: tree walks recurse once per nesting level, and a pathological
/// file must end as "unparsable", never as a stack overflow.
pub(crate) fn deep<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(scope, f)
            .expect("spawn parse thread")
            .join()
            .expect("parse thread panicked")
    })
}

fn generic_parse(spec: &Spec, src: &str) -> Option<Parsed> {
    let mut parser = Parser::new();
    parser
        .set_language(&(spec.language)())
        .map_err(|e| {
            tracing::warn!(
                error = %e,
                reason = "grammar version mismatch",
                "codegraph: set_language failed"
            );
        })
        .ok()?; // silent-ok: error logged by the map_err warn above
    let tree = parser.parse(src, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let mut walker = Walker {
        spec,
        src,
        out: Parsed::default(),
    };
    let mut stack = Vec::new();
    for child in named_children(root) {
        walker.walk(child, &mut stack, None);
    }
    Some(walker.out)
}

pub(crate) fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

pub(crate) fn text<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}

struct Walker<'s> {
    spec: &'s Spec,
    src: &'s str,
    out: Parsed,
}

impl Walker<'_> {
    /// `calls` is the index in `out.symbols` of the symbol that owns calls found here.
    fn walk(&mut self, node: Node<'_>, stack: &mut Vec<String>, calls: Option<usize>) {
        let spec = self.spec;
        let kind = node.kind();
        let line = node.start_position().row + 1;
        if spec.imports.contains(&kind) {
            let module = match node.child_by_field_name("source") {
                Some(source) => text(source, self.src)
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_string(),
                None => text(node, self.src).chars().take(120).collect(),
            };
            self.out.imports.push((String::new(), module, line));
        }
        if let Some(owner) = calls
            && spec.calls.contains(&kind)
            && let Some(name) = callee_name(node, self.src).filter(|n| !n.is_empty())
        {
            self.out.symbols[owner].1.push((name, line));
        }
        let fn_node = if spec.declarators.contains(&kind) {
            node.child_by_field_name("value")
                .filter(|v| spec.value_is_function.contains(&v.kind()))
        } else {
            None
        };
        let def_kind = spec.defs.iter().find(|(k, _)| *k == kind).map(|(_, v)| *v);
        let is_container = spec.containers.contains(&kind);
        if (fn_node.is_some() || def_kind.is_some())
            && let Some(name) = node_name(node, self.src).filter(|n| !n.is_empty())
        {
            let mut sym_kind = def_kind.unwrap_or("function");
            if sym_kind == "function" && !stack.is_empty() {
                sym_kind = "method";
            }
            let mut qual = stack.clone();
            qual.push(name.clone());
            let signature = if matches!(sym_kind, "function" | "method") {
                params_signature(fn_node.unwrap_or(node), self.src)
            } else {
                String::new()
            };
            self.out.symbols.push((
                ParsedSymbol {
                    name: name.clone(),
                    qualname: qual.join("."),
                    kind: sym_kind.to_string(),
                    lineno: line,
                    end_lineno: node.end_position().row + 1,
                    signature,
                },
                Vec::new(),
            ));
            let own = self.out.symbols.len() - 1;
            let scoped = is_container || fn_node.is_none();
            if scoped {
                stack.push(name);
            }
            let inner_calls = if is_container { calls } else { Some(own) };
            for child in named_children(node) {
                self.walk(child, stack, inner_calls);
            }
            if scoped {
                stack.pop();
            }
            return;
        }
        if is_container {
            let name = node_name(node, self.src);
            let pushed = name.is_some();
            if let Some(name) = name {
                stack.push(name);
            }
            for child in named_children(node) {
                self.walk(child, stack, calls);
            }
            if pushed {
                stack.pop();
            }
            return;
        }
        for child in named_children(node) {
            self.walk(child, stack, calls);
        }
    }
}

fn callee_name(node: Node<'_>, src: &str) -> Option<String> {
    match node.kind() {
        "jsx_opening_element" | "jsx_self_closing_element" => {
            let name = node.child_by_field_name("name")?;
            let last = text(name, src).rsplit('.').next().unwrap_or("");
            last.chars()
                .next()
                .filter(|c| c.is_uppercase())
                .map(|_| last.to_string())
        }
        "macro_invocation" => {
            let mac = node.child_by_field_name("macro")?;
            let last = text(mac, src).split("::").last().unwrap_or("");
            Some(format!("{last}!"))
        }
        _ => {
            let func = node
                .child_by_field_name("function")
                .or_else(|| node.child_by_field_name("constructor"))?;
            let picked = match func.kind() {
                "identifier" | "type_identifier" => func,
                "member_expression" | "field_expression" => func
                    .child_by_field_name("property")
                    .or_else(|| func.child_by_field_name("field"))?,
                "scoped_identifier" => func.child_by_field_name("name")?,
                _ => return None,
            };
            Some(text(picked, src).to_string())
        }
    }
}

const NAME_NODES: &[&str] = &[
    "identifier",
    "type_identifier",
    "field_identifier",
    "property_identifier",
    "qualified_identifier",
    "scoped_identifier",
    "destructor_name",
    "operator_name",
];

fn base_name(t: &str) -> Option<String> {
    let head = t.split('<').next().unwrap_or("");
    let last = head.split("::").last().unwrap_or("").trim();
    (!last.is_empty()).then(|| last.to_string())
}

fn declarator_chain(node: Node<'_>) -> Vec<Node<'_>> {
    let mut chain = vec![node];
    let mut cur = node;
    while let Some(next) = cur.child_by_field_name("declarator") {
        chain.push(next);
        cur = next;
    }
    chain
}

fn leaf_name(node: Node<'_>, src: &str) -> Option<String> {
    if let Some(name) = node.child_by_field_name("name").filter(|n| *n != node) {
        return base_name(text(name, src).trim());
    }
    if NAME_NODES.contains(&node.kind()) {
        return base_name(text(node, src));
    }
    None
}

fn node_name(node: Node<'_>, src: &str) -> Option<String> {
    if let Some(name) = node
        .child_by_field_name("name")
        .and_then(|n| base_name(text(n, src)))
    {
        return Some(name);
    }
    let chain = declarator_chain(node);
    if chain.len() > 1
        && let Some(name) = leaf_name(*chain.last().expect("non-empty"), src)
    {
        return Some(name);
    }
    node.child_by_field_name("type")
        .and_then(|t| base_name(text(t, src)))
}

const PARAM_LISTS: &[&str] = &["formal_parameters", "parameters", "parameter_list"];
const COMMENTS: &[&str] = &["comment", "line_comment", "block_comment"];

fn params_signature(node: Node<'_>, src: &str) -> String {
    let params = node
        .child_by_field_name("parameters")
        .or_else(|| {
            named_children(node)
                .into_iter()
                .find(|c| PARAM_LISTS.contains(&c.kind()))
        })
        .or_else(|| {
            declarator_chain(node)
                .into_iter()
                .skip(1)
                .find_map(|n| n.child_by_field_name("parameters"))
        });
    let Some(params) = params else {
        return "()".into();
    };
    let names: Vec<String> = named_children(params)
        .into_iter()
        .filter(|c| !COMMENTS.contains(&c.kind()))
        .map(|c| param_name(c, src))
        .filter(|n| !n.is_empty())
        .collect();
    format!("({})", names.join(", "))
}

fn param_name(node: Node<'_>, src: &str) -> String {
    let kind = node.kind();
    match kind {
        "identifier" | "shorthand_property_identifier_pattern" | "type_identifier" => {
            return text(node, src).to_string();
        }
        "rest_pattern" | "rest_parameter" | "variadic_parameter" => {
            let inner = node
                .named_child(0)
                .map(|c| param_name(c, src))
                .unwrap_or_default(); // silent-ok: Option::map on an absent child; empty name is the fallback
            return format!("...{inner}");
        }
        "object_pattern" => return "{...}".into(),
        "array_pattern" => return "[...]".into(),
        _ => {}
    }
    let trimmed = text(node, src).trim();
    if kind == "self_parameter" || matches!(trimmed, "self" | "&self" | "&mut self") {
        return "self".into();
    }
    let chain = declarator_chain(node);
    if chain.len() > 1 {
        let last = *chain.last().expect("non-empty");
        if matches!(last.kind(), "identifier" | "field_identifier") {
            return text(last, src).trim().to_string();
        }
    }
    if let Some(inner) = node
        .child_by_field_name("pattern")
        .or_else(|| node.child_by_field_name("name"))
    {
        return param_name(inner, src);
    }
    node.named_child(0)
        .map(|c| param_name(c, src))
        .unwrap_or_default() // silent-ok: Option::map on an absent child; empty name is the fallback
}
