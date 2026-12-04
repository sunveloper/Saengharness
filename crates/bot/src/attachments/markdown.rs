//! Office/PDF uploads to Markdown in-process:
//! text, headings and tables; pictures, charts and styling are dropped.

use std::io::{Cursor, Read};
use std::ptr;

use calamine::{Data, Reader as _};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use zip::ZipArchive;

// ponytail: caps one zip part at 50 MB (a zip bomb's XML then fails to parse and the upload is
// passed on raw); calamine reads spreadsheet parts itself, uncapped.
const PART_MAX: u64 = 50_000_000;
/// Element nesting a part may have; deeper is refused, so a hostile file cannot overflow the
/// stack in the recursive walks below.
const DEPTH_MAX: usize = 256;
/// Shape elements of a slide or group (the pptx object model).
const SHAPES: &[&str] = &["sp", "grpSp", "graphicFrame", "cxnSp", "pic", "contentPart"];

/// Markdown of an upload by its extension; `None` when the type has no converter or the file
/// does not parse.
pub(super) fn convert(data: &[u8], filename: &str) -> Option<String> {
    let lower = filename.to_lowercase();
    let markdown = if lower.ends_with(".pdf") {
        pdf_extract::extract_text_from_mem(data)
            .map_err(|error| tracing::warn!(%error, "attachments: pdf conversion failed"))
            .ok()?
    } else if [".xls", ".xlsx", ".xlsm"]
        .iter()
        .any(|extension| lower.ends_with(extension))
    {
        sheets(data)?
    } else if lower.ends_with(".docx") {
        docx(&mut Zip::open(data)?)?
    } else if lower.ends_with(".pptx") {
        pptx(&mut Zip::open(data)?)?
    } else {
        return None;
    };
    Some(markdown.trim().to_owned())
}

/// Each sheet as `## name` and a table, its first row the header.
fn sheets(data: &[u8]) -> Option<String> {
    let mut workbook = calamine::open_workbook_auto_from_rs(Cursor::new(data))
        .map_err(|error| tracing::warn!(%error, "attachments: spreadsheet conversion failed"))
        .ok()?;
    let mut parts = Vec::new();
    for name in workbook.sheet_names() {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|error| tracing::warn!(%error, sheet = %name, "attachments: sheet skipped"))
            .ok()?;
        let rows: Vec<Vec<String>> = range
            .rows()
            .map(|row| row.iter().map(cell).collect())
            .collect();
        parts.push(format!("## {name}\n{}", table(&rows)));
    }
    Some(parts.join("\n\n"))
}

fn cell(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::Bool(true) => "True".to_owned(),
        Data::Bool(false) => "False".to_owned(),
        Data::DateTime(date) => {
            let (year, month, day, hour, minute, second, _) = date.to_ymd_hms_milli();
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
        }
        other => other.to_string(),
    }
}

/// Body paragraphs (headings as `#`) and tables, blank-line separated.
fn docx(zip: &mut Zip<'_>) -> Option<String> {
    let document = zip.part("word/document.xml")?;
    let mut blocks = Vec::new();
    word_blocks(document.child("body")?, &mut blocks);
    Some(blocks.join("\n\n"))
}

fn word_blocks(node: &Node, blocks: &mut Vec<String>) {
    for child in node.elements() {
        match child.name.as_str() {
            "p" => blocks.extend(word_paragraph(child)),
            "tbl" => {
                let grid = word_table(child);
                if !grid.is_empty() {
                    blocks.push(grid);
                }
            }
            "sectPr" => {}
            _ => word_blocks(child, blocks),
        }
    }
}

fn word_paragraph(paragraph: &Node) -> Option<String> {
    let text = word_text(paragraph)?;
    let level = paragraph
        .child("pPr")
        .and_then(|props| props.child("pStyle"))
        .and_then(|style| style.attr("val"))
        .and_then(|style| style.strip_prefix("Heading"))
        .and_then(|level| level.parse::<usize>().ok())
        .filter(|level| (1..=6).contains(level));
    Some(match level {
        Some(level) => format!("{} {text}", "#".repeat(level)),
        None => text,
    })
}

/// A paragraph's text, trimmed; `None` when it has none.
fn word_text(paragraph: &Node) -> Option<String> {
    let mut text = String::new();
    word_runs(paragraph, &mut text);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn word_runs(node: &Node, text: &mut String) {
    for child in node.elements() {
        match child.name.as_str() {
            "t" => text.push_str(&child.text()),
            "tab" => text.push('\t'),
            "br" | "cr" => text.push('\n'),
            // Properties hold tab stops, not tabs; a Fallback repeats its Choice.
            "pPr" | "rPr" | "Fallback" => {}
            _ => word_runs(child, text),
        }
    }
}

fn word_table(grid: &Node) -> String {
    let rows: Vec<Vec<String>> = grid
        .named("tr")
        .map(|row| {
            row.named("tc")
                .map(|cell| {
                    let mut texts = Vec::new();
                    word_cell(cell, &mut texts);
                    texts.join(" ")
                })
                .collect()
        })
        .collect();
    table(&rows)
}

fn word_cell(node: &Node, texts: &mut Vec<String>) {
    for child in node.elements() {
        if child.name == "p" {
            texts.extend(word_text(child));
        } else {
            word_cell(child, texts);
        }
    }
}

/// markitdown's slide layout: `<!-- Slide number: N -->`, shapes in reading order (top, then
/// left), the title placeholder as `# `, tables, then `### Notes:`.
fn pptx(zip: &mut Zip<'_>) -> Option<String> {
    const PRESENTATION: &str = "ppt/presentation.xml";
    let presentation = zip.part(PRESENTATION)?;
    let slides = rels(zip, PRESENTATION);
    let ids: Vec<&str> = presentation
        .child("sldIdLst")
        .map(|list| {
            list.named("sldId")
                .filter_map(|slide| {
                    slide
                        .attrs
                        .iter()
                        .find(|(key, _)| key.ends_with(":id"))
                        .map(|(_, id)| id.as_str())
                })
                .collect()
        })
        // silent-ok: no slide list is an Option miss; no slides to render
        .unwrap_or_default();
    let mut markdown = String::new();
    for (index, id) in ids.into_iter().enumerate() {
        let path = &slides.iter().find(|rel| rel.id == id)?.path;
        let slide = zip.part(path)?;
        let tree = slide.child("cSld")?.child("spTree")?;
        // The slide title: the first placeholder with idx 0 (the default).
        let title = tree.elements().filter(|node| is_shape(node)).find(|shape| {
            placeholder(shape).is_some_and(|ph| ph.attr("idx").is_none_or(|idx| idx == "0"))
        });
        markdown.push_str(&format!("\n\n<!-- Slide number: {} -->\n", index + 1));
        for shape in sorted(tree) {
            shape_markdown(shape, title, &mut markdown);
        }
        markdown = markdown.trim().to_owned();
        let notes = rels(zip, path)
            .into_iter()
            .find(|rel| rel.kind.ends_with("/notesSlide"))
            .and_then(|rel| zip.part(&rel.path));
        if let Some(notes) = notes {
            markdown.push_str("\n\n### Notes:\n");
            markdown.push_str(&notes_text(&notes));
            markdown = markdown.trim().to_owned();
        }
    }
    Some(markdown)
}

fn shape_markdown(shape: &Node, title: Option<&Node>, markdown: &mut String) {
    match shape.name.as_str() {
        // Every autoshape has a text frame, so even an empty one adds a line.
        "sp" => {
            let text = frame_text(shape);
            if title.is_some_and(|title| ptr::eq(title, shape)) {
                markdown.push_str("# ");
                markdown.push_str(text.trim_start());
            } else {
                markdown.push_str(&text);
            }
            markdown.push('\n');
        }
        "graphicFrame" => {
            if let Some(grid) = shape.find("tbl") {
                let rows: Vec<Vec<String>> = grid
                    .named("tr")
                    .map(|row| row.named("tc").map(frame_text).collect())
                    .collect();
                markdown.push_str(&table(&rows));
                markdown.push('\n');
            }
        }
        "grpSp" => {
            for child in sorted(shape) {
                shape_markdown(child, title, markdown);
            }
        }
        _ => {}
    }
}

fn is_shape(node: &Node) -> bool {
    SHAPES.contains(&node.name.as_str())
}

/// Shapes of a tree or group by (top, left); stable.
fn sorted(tree: &Node) -> Vec<&Node> {
    let mut shapes: Vec<&Node> = tree.elements().filter(|node| is_shape(node)).collect();
    shapes.sort_by_key(|shape| position(shape));
    shapes
}

/// A missing or zero offset sorts first (markitdown's `-inf` for a falsy `top`/`left`).
/// Placeholder positions inherited from the layout are not looked up.
fn position(shape: &Node) -> (i64, i64) {
    let offset = shape
        .elements()
        .find(|child| child.name == "spPr" || child.name == "grpSpPr")
        .and_then(|props| props.child("xfrm"))
        .or_else(|| shape.child("xfrm"))
        .and_then(|xfrm| xfrm.child("off"));
    let coordinate = |axis: &str| {
        offset
            .and_then(|off| off.attr(axis))
            .and_then(|value| value.parse::<i64>().ok())
            .filter(|value| *value != 0)
            .unwrap_or(i64::MIN)
    };
    (coordinate("y"), coordinate("x"))
}

fn placeholder(shape: &Node) -> Option<&Node> {
    shape
        .elements()
        .find(|child| child.name.starts_with("nv"))?
        .child("nvPr")?
        .child("ph")
}

/// The notes text frame: the first body placeholder of the notes slide.
fn notes_text(notes: &Node) -> String {
    notes
        .child("cSld")
        .and_then(|slide| slide.child("spTree"))
        .and_then(|tree| {
            tree.elements()
                .find(|shape| placeholder(shape).is_some_and(|ph| ph.attr("type") == Some("body")))
        })
        .map(frame_text)
        // silent-ok: slide without a body placeholder is an Option miss; empty text
        .unwrap_or_default()
}

/// A text frame's text: paragraphs joined by "\n"; a line break is "\n" too
/// (the pptx object model writes "\v").
fn frame_text(shape: &Node) -> String {
    let Some(body) = shape.child("txBody") else {
        return String::new();
    };
    body.named("p")
        .map(|paragraph| {
            let mut text = String::new();
            for run in paragraph.elements() {
                match run.name.as_str() {
                    "r" | "fld" => {
                        // silent-ok: run without a text child is an Option miss; empty text
                        text.push_str(&run.child("t").map(Node::text).unwrap_or_default())
                    }
                    "br" => text.push('\n'),
                    _ => {}
                }
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct Rel {
    id: String,
    kind: String,
    /// Zip part name the target resolves to.
    path: String,
}

/// The relationships of `part` (`dir/_rels/file.rels`); none when that file is missing.
fn rels(zip: &mut Zip<'_>, part: &str) -> Vec<Rel> {
    let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
    let Some(list) = zip.part(&format!("{dir}/_rels/{file}.rels")) else {
        return Vec::new();
    };
    list.named("Relationship")
        .filter(|rel| rel.attr("TargetMode") != Some("External"))
        .filter_map(|rel| {
            Some(Rel {
                id: rel.attr("Id")?.to_owned(),
                kind: rel.attr("Type")?.to_owned(),
                path: resolve(dir, rel.attr("Target")?),
            })
        })
        .collect()
}

/// A relationship target relative to its part's dir; `/` starts from the package root.
fn resolve(dir: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/').filter(|part| !part.is_empty()).collect()
    };
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// A Markdown table, the first row as header; `|` escaped, line breaks flattened.
fn table(rows: &[Vec<String>]) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let Some((header, body)) = rows.split_first().filter(|_| width > 0) else {
        return String::new();
    };
    let line = |row: &[String]| {
        let cells: Vec<String> = (0..width)
            .map(|index| {
                row.get(index)
                    .map(String::as_str)
                    .map(escape_cell)
                    // silent-ok: ragged row: missing cell is an Option miss; empty cell text is the layout
                    .unwrap_or_default()
            })
            .collect();
        format!("| {} |", cells.join(" | "))
    };
    let mut lines = vec![
        line(header),
        format!("|{}|", vec![" --- "; width].join("|")),
    ];
    lines.extend(body.iter().map(|row| line(row)));
    lines.join("\n")
}

fn escape_cell(text: &str) -> String {
    text.trim().replace('|', "\\|").replace(['\r', '\n'], " ")
}

struct Zip<'a>(ZipArchive<Cursor<&'a [u8]>>);

impl<'a> Zip<'a> {
    fn open(data: &'a [u8]) -> Option<Self> {
        ZipArchive::new(Cursor::new(data))
            .map(Self)
            .map_err(|error| tracing::warn!(%error, "attachments: office file not a zip"))
            .ok()
    }

    /// One XML part, parsed; `None` when missing or malformed.
    fn part(&mut self, name: &str) -> Option<Node> {
        let mut xml = Vec::new();
        self.0
            .by_name(name)
            // silent-ok: a missing optional part (notes slide, sheet) is a normal case; None is the answer
            .ok()?
            .take(PART_MAX)
            .read_to_end(&mut xml)
            .map_err(
                |error| tracing::warn!(%error, part = name, "attachments: office part unreadable"),
            )
            .ok()?;
        parse(&xml)
    }
}

/// An XML element with its text, as far as the converters need one.
#[derive(Default)]
struct Node {
    /// Local name: `w:p` is `p`.
    name: String,
    /// Qualified key, normalized value.
    attrs: Vec<(String, String)>,
    children: Vec<Child>,
}

enum Child {
    Element(Node),
    Text(String),
}

impl Node {
    fn elements(&self) -> impl Iterator<Item = &Node> {
        self.children.iter().filter_map(|child| match child {
            Child::Element(node) => Some(node),
            Child::Text(_) => None,
        })
    }

    fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.elements().filter(move |node| node.name == name)
    }

    fn child(&self, name: &str) -> Option<&Node> {
        self.elements().find(|node| node.name == name)
    }

    /// First descendant called `name`, depth first.
    fn find(&self, name: &str) -> Option<&Node> {
        self.elements().find_map(|node| {
            if node.name == name {
                Some(node)
            } else {
                node.find(name)
            }
        })
    }

    /// Attribute by local name, any prefix.
    fn attr(&self, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key.rsplit(':').next() == Some(local))
            .map(|(_, value)| value.as_str())
    }

    /// All text below this element, concatenated.
    fn text(&self) -> String {
        let mut text = String::new();
        self.collect_text(&mut text);
        text
    }

    fn collect_text(&self, text: &mut String) {
        for child in &self.children {
            match child {
                Child::Text(part) => text.push_str(part),
                Child::Element(node) => node.collect_text(text),
            }
        }
    }
}

/// The document element of `xml`; `None` when malformed or nested deeper than [`DEPTH_MAX`].
fn parse(xml: &[u8]) -> Option<Node> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    // stack[0] collects the top-level nodes.
    let mut stack = vec![Node::default()];
    loop {
        match reader
            .read_event_into(&mut buf)
            .map_err(|error| tracing::warn!(%error, "attachments: xml part malformed"))
            .ok()?
        {
            Event::Start(start) => {
                if stack.len() > DEPTH_MAX {
                    return None;
                }
                stack.push(open(&start)?);
            }
            Event::Empty(start) => {
                let node = open(&start)?;
                stack.last_mut()?.children.push(Child::Element(node));
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return None;
                }
                let node = stack.pop()?;
                stack.last_mut()?.children.push(Child::Element(node));
            }
            Event::Text(text) => push_text(&mut stack, &text.xml10_content()),
            Event::CData(data) => push_text(&mut stack, &data.xml10_content()),
            Event::GeneralRef(reference) => {
                if let Some(ch) = reference
                    .resolve_char_ref()
                    .map_err(|error| tracing::warn!(%error, "attachments: xml char ref malformed"))
                    .ok()?
                {
                    push_text(&mut stack, ch.encode_utf8(&mut [0; 4]));
                } else if let Some(entity) = resolve_predefined_entity(&reference.xml10_content()) {
                    push_text(&mut stack, entity);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if stack.len() != 1 {
        return None;
    }
    stack
        .pop()?
        .children
        .into_iter()
        .find_map(|child| match child {
            Child::Element(node) => Some(node),
            Child::Text(_) => None,
        })
}

fn open(start: &BytesStart<'_>) -> Option<Node> {
    let mut attrs = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute
            .map_err(|error| tracing::warn!(%error, "attachments: xml attribute malformed"))
            .ok()?;
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|error| tracing::warn!(%error, "attachments: xml attribute value malformed"))
            .ok()?
            .into_owned();
        attrs.push((attribute.key.0.to_owned(), value));
    }
    Some(Node {
        name: start.local_name().as_ref().to_owned(),
        attrs,
        children: Vec::new(),
    })
}

/// Appends to the open element's last text node (entity references split text events).
fn push_text(stack: &mut [Node], text: &str) {
    let Some(node) = stack.last_mut() else {
        return;
    };
    match node.children.last_mut() {
        Some(Child::Text(last)) => last.push_str(text),
        _ => node.children.push(Child::Text(text.to_owned())),
    }
}
