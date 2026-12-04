//! Attachment intake: every upload yields one block,
//! nothing is dropped or overwritten silently, the inline budget holds per file and per
//! message. Plus the Rust-side converters (docx/pptx/xlsx/pdf to Markdown) and image shrink.

use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use bot::attachments::{
    self, Attachment, BINARY_MAX, Download, Fetch, Forwarded, INLINE_MAX, INLINE_TOTAL, STALE,
    SUBDIR,
};
use image::{DynamicImage, ImageFormat, RgbImage};
use tempfile::TempDir;

/// Uploads with canned bytes; counts downloads.
#[derive(Default)]
struct Uploads {
    list: Vec<Attachment>,
    data: HashMap<String, Result<Vec<u8>, String>>,
    fetches: AtomicUsize,
}

impl Uploads {
    fn add(self, name: &str, data: &[u8]) -> Self {
        self.push(name, Ok(data.to_vec()), None, None)
    }

    fn add_typed(self, name: &str, data: &[u8], content_type: &str) -> Self {
        self.push(name, Ok(data.to_vec()), Some(content_type), None)
    }

    fn add_sized(self, name: &str, data: &[u8], size: u64) -> Self {
        self.push(name, Ok(data.to_vec()), None, Some(size))
    }

    fn add_err(self, name: &str, error: &str) -> Self {
        self.push(name, Err(error.to_owned()), None, Some(0))
    }

    fn push(
        mut self,
        name: &str,
        data: Result<Vec<u8>, String>,
        content_type: Option<&str>,
        size: Option<u64>,
    ) -> Self {
        let url = format!("mem:{}", self.list.len());
        let size = size.unwrap_or_else(|| {
            data.as_ref()
                .map_or(0, |data| u64::try_from(data.len()).unwrap())
        });
        self.list.push(Attachment {
            filename: name.to_owned(),
            size,
            content_type: content_type.map(str::to_owned),
            url: url.clone(),
        });
        self.data.insert(url, data);
        self
    }

    async fn run(&self, session: Option<&Path>) -> String {
        attachments::read_attachments(&self.list, session, self).await
    }

    fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }
}

impl Download for Uploads {
    fn fetch<'a>(&'a self, attachment: &'a Attachment) -> Fetch<'a> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        let data = self
            .data
            .get(&attachment.url)
            .cloned()
            .unwrap_or_else(|| Err("unknown upload".to_owned()));
        Box::pin(async move { data })
    }
}

fn session() -> TempDir {
    tempfile::tempdir().unwrap()
}

fn attach_dir(session: &Path) -> PathBuf {
    session.join(SUBDIR)
}

/// The absolute path an upload is saved at, as the blocks print it.
fn saved(session: &Path, name: &str) -> PathBuf {
    std::path::absolute(attach_dir(session).join(name)).unwrap()
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn zip_of(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn encode(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn bmp(width: u32, height: u32) -> Vec<u8> {
    encode(
        &DynamicImage::ImageRgb8(RgbImage::new(width, height)),
        ImageFormat::Bmp,
    )
}

/// One page, one Helvetica line of `text`.
fn minimal_pdf(text: &str) -> Vec<u8> {
    let stream = format!("BT /F1 18 Tf 20 100 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 144] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
    }
    let xref = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    pdf.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    pdf
}

fn upload(name: &str) -> Attachment {
    Attachment {
        filename: name.to_owned(),
        size: 1,
        content_type: None,
        url: format!("https://cdn/{name}"),
    }
}

fn forward(content: &str, names: &[&str]) -> Forwarded {
    Forwarded {
        content: content.to_owned(),
        attachments: names.iter().map(|name| upload(name)).collect(),
    }
}

// ── nothing is dropped silently ───────────────────────────────────

#[tokio::test]
async fn unknown_extension_is_kept_not_dropped() {
    let dir = session();
    let out = Uploads::default()
        .add("Widget.tsx", b"export const Widget = () => null\n")
        .run(Some(dir.path()))
        .await;
    assert!(out.contains("Widget.tsx"), "{out}");
    assert!(out.contains("export const Widget"), "{out}");
}

#[tokio::test]
async fn common_source_extensions_outside_the_list_still_arrive() {
    for name in ["query.sql", "main.go", "index.html", "App.java", "run.sh"] {
        let dir = session();
        let out = Uploads::default()
            .add(name, b"CONTENT-MARKER\n")
            .run(Some(dir.path()))
            .await;
        assert!(out.contains("CONTENT-MARKER"), "{name}: {out}");
    }
}

#[tokio::test]
async fn unknown_extension_that_is_not_utf8_is_saved_as_binary() {
    let dir = session();
    let data = b"\xff\xfe\x00\x01binary";
    let out = Uploads::default()
        .add("blob.dat", data)
        .run(Some(dir.path()))
        .await;
    let path = saved(dir.path(), "blob.dat");
    assert_eq!(fs::read(&path).unwrap(), data);
    assert_eq!(
        out,
        format!(
            "## Attachment: blob.dat\nSaved to `{}` (absolute path). {} (supports images/PDF/Excel/Word etc.)",
            path.display(),
            attachments::read_instruction(&path)
        )
    );
}

#[tokio::test]
async fn a_large_text_file_is_saved_and_referenced_not_skipped() {
    let dir = session();
    let data = "x".repeat(80).repeat(4000);
    let out = Uploads::default()
        .add("dump.txt", data.as_bytes())
        .run(Some(dir.path()))
        .await;
    assert!(!out.contains("skipped"));
    let path = saved(dir.path(), "dump.txt");
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    assert!(out.contains(&path.display().to_string()));
    assert!(out.contains("file-reading tool"));
}

#[tokio::test]
async fn beyond_the_hard_ceiling_says_so_explicitly() {
    let dir = session();
    let uploads = Uploads::default()
        .add_sized("giant.txt", b"x", BINARY_MAX + 1)
        .add_sized("huge.pdf", b"x", BINARY_MAX + 1)
        .add_sized("edge.txt", b"edge", BINARY_MAX);
    let out = uploads.run(Some(dir.path())).await;
    let edge = saved(dir.path(), "edge.txt");
    assert_eq!(
        out,
        format!(
            "## Attachment: giant.txt\n(skipped — 25000001 bytes exceeds the 25000000-byte ceiling)\n\n\
             ## Attachment: huge.pdf\n(skipped — 25000001 bytes exceeds the 25000000-byte ceiling)\n\n\
             ## Attachment: edge.txt (saved to `{}`)\nedge",
            edge.display()
        )
    );
    assert_eq!(uploads.fetches(), 1, "a too-big upload is never downloaded");
}

#[tokio::test]
async fn a_failed_download_is_reported_per_file() {
    let dir = session();
    let out = Uploads::default()
        .add("good.txt", b"fine")
        .add_err("bad.txt", "boom")
        .run(Some(dir.path()))
        .await;
    assert!(out.contains("fine"), "{out}");
    assert!(
        out.ends_with("\n\n## Attachment: bad.txt\n(failed to read file: boom)"),
        "{out}"
    );
}

// ── collisions ────────────────────────────────────────────────────

#[tokio::test]
async fn two_uploads_with_the_same_name_do_not_overwrite() {
    let dir = session();
    let out = Uploads::default()
        .add("data.txt", b"FIRST\n")
        .add("data.txt", b"SECOND\n")
        .run(Some(dir.path()))
        .await;
    let attach = attach_dir(dir.path());
    assert_eq!(listing(&attach), ["data-2.txt", "data.txt"]);
    assert_eq!(
        fs::read_to_string(attach.join("data.txt")).unwrap(),
        "FIRST\n"
    );
    assert_eq!(
        fs::read_to_string(attach.join("data-2.txt")).unwrap(),
        "SECOND\n"
    );
    assert!(out.contains("FIRST") && out.contains("SECOND"), "{out}");
}

#[tokio::test]
async fn collisions_across_two_messages_also_get_distinct_files() {
    let dir = session();
    Uploads::default()
        .add("notes.md", b"turn one\n")
        .run(Some(dir.path()))
        .await;
    Uploads::default()
        .add("notes.md", b"turn two\n")
        .run(Some(dir.path()))
        .await;
    assert_eq!(listing(&attach_dir(dir.path())), ["notes-2.md", "notes.md"]);
}

#[tokio::test]
async fn unique_path_keeps_the_extension_on_the_end() {
    let dir = session();
    let attach = attach_dir(dir.path());
    fs::create_dir(&attach).unwrap();
    fs::write(attach.join("a.tar.gz"), b"").unwrap();
    Uploads::default()
        .add("a.tar.gz", b"\x1f\x8b\x08\x00\xff")
        .run(Some(dir.path()))
        .await;
    assert_eq!(listing(&attach), ["a.tar-2.gz", "a.tar.gz"]);
}

// ── inline budget ─────────────────────────────────────────────────

#[tokio::test]
async fn a_small_file_is_inlined_whole() {
    let dir = session();
    let out = Uploads::default()
        .add("small.md", b"# Title\nbody\n")
        .run(Some(dir.path()))
        .await;
    let path = saved(dir.path(), "small.md");
    assert_eq!(
        out,
        format!(
            "## Attachment: small.md (saved to `{}`)\n# Title\nbody\n",
            path.display()
        )
    );
}

#[tokio::test]
async fn a_file_over_the_per_file_ceiling_is_referenced_by_path() {
    let dir = session();
    let out = Uploads::default()
        .add("big.txt", "y".repeat(INLINE_MAX + 1).as_bytes())
        .run(Some(dir.path()))
        .await;
    let path = saved(dir.path(), "big.txt");
    assert!(!out.contains(&"y".repeat(100)));
    assert_eq!(
        out,
        format!(
            "## Attachment: big.txt (saved the full 4001-character text to `{shown}`)\n\
             This attachment's text is large (4001 characters) and has been saved to file `{shown}`. {}",
            attachments::read_instruction(&path),
            shown = path.display()
        )
    );
}

#[tokio::test]
async fn the_message_wide_budget_stops_runaway_inlining() {
    let dir = session();
    let each = INLINE_MAX - 1;
    let body = "z".repeat(each);
    let mut uploads = Uploads::default();
    for index in 0..10 {
        uploads = uploads.add(&format!("f{index}.txt"), body.as_bytes());
    }
    let out = uploads.run(Some(dir.path())).await;
    let blocks: Vec<&str> = out.split("## Attachment: ").skip(1).collect();
    // Every file still produces a block, budget or not.
    assert_eq!(blocks.len(), 10);
    let inlined = blocks.iter().filter(|block| block.contains(&body)).count();
    assert_eq!(inlined, INLINE_TOTAL / each);
    assert!(blocks[..inlined].iter().all(|block| block.contains(&body)));
    assert!(blocks[inlined..].iter().all(|block| {
        block.contains("would exceed this message's 12000-character inline budget")
    }));
}

#[tokio::test]
async fn a_budget_rejected_file_is_still_reachable_on_disk() {
    let dir = session();
    let body = "z".repeat(INLINE_MAX - 1);
    let mut uploads = Uploads::default();
    for index in 0..10 {
        uploads = uploads.add(&format!("f{index}.txt"), body.as_bytes());
    }
    uploads.run(Some(dir.path())).await;
    let saved = listing(&attach_dir(dir.path()));
    for index in 0..10 {
        assert!(saved.contains(&format!("f{index}.txt")), "{saved:?}");
    }
}

#[tokio::test]
async fn a_file_that_exactly_fills_the_budget_is_inlined() {
    let dir = session();
    let full = "q".repeat(INLINE_MAX);
    let out = Uploads::default()
        .add("a.txt", full.as_bytes())
        .add("b.txt", full.as_bytes())
        .add("c.txt", full.as_bytes())
        .add("d.txt", b"tail")
        .run(Some(dir.path()))
        .await;
    let blocks: Vec<&str> = out.split("## Attachment: ").skip(1).collect();
    let inlined: Vec<bool> = blocks.iter().map(|block| block.contains(&full)).collect();
    assert_eq!(inlined, [true, true, true, false]);
    assert!(
        blocks[3].starts_with("d.txt (saved the full 4-character text to `"),
        "{}",
        blocks[3]
    );
    assert!(blocks[3].contains("would exceed this message's 12000-character inline budget"));
}

#[tokio::test]
async fn a_ceiling_sized_file_past_the_budget_names_the_budget() {
    let dir = session();
    let full = "q".repeat(INLINE_MAX);
    let out = Uploads::default()
        .add("a.txt", full.as_bytes())
        .add("b.txt", full.as_bytes())
        .add("c.txt", full.as_bytes())
        .add("d.txt", full.as_bytes())
        .run(Some(dir.path()))
        .await;
    let last = out.split("## Attachment: ").last().unwrap();
    assert!(
        last.contains("would exceed this message's 12000-character inline budget"),
        "{last}"
    );
    assert!(!last.contains("is large"), "{last}");
}

#[tokio::test]
async fn an_unsaveable_file_is_inlined_and_the_loss_is_stated() {
    let dir = session();
    // A file where the upload folder should be: nothing can be saved.
    fs::write(attach_dir(dir.path()), b"").unwrap();
    let out = Uploads::default()
        .add("orphan.txt", "w".repeat(INLINE_MAX + 500).as_bytes())
        .run(Some(dir.path()))
        .await;
    // No path is named, because there is no file to name.
    assert_eq!(
        out,
        format!(
            "## Attachment: orphan.txt\n{}\n[truncated: 500 more characters could not be saved to disk]",
            "w".repeat(INLINE_MAX)
        )
    );
}

#[tokio::test]
async fn an_unsaveable_binary_says_it_was_not_passed_on() {
    let dir = session();
    fs::write(attach_dir(dir.path()), b"").unwrap();
    let out = Uploads::default()
        .add("x.png", b"png")
        .run(Some(dir.path()))
        .await;
    assert_eq!(
        out,
        "## Attachment: x.png\n(failed to save file — could not pass it to the model)"
    );
}

// ── housekeeping ──────────────────────────────────────────────────

#[tokio::test]
async fn stale_uploads_are_swept() {
    let dir = session();
    let attach = attach_dir(dir.path());
    fs::create_dir(&attach).unwrap();
    let now = SystemTime::now();
    for (name, age) in [
        ("old.txt", STALE + Duration::from_secs(60)),
        ("recent.txt", STALE - Duration::from_secs(60)),
        ("new.txt", Duration::ZERO),
    ] {
        let path = attach.join(name);
        fs::write(&path, b"").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(now - age)
            .unwrap();
    }
    Uploads::default().run(Some(dir.path())).await;
    assert_eq!(listing(&attach), ["new.txt", "recent.txt"]);
}

#[tokio::test]
async fn uploads_land_in_their_own_subfolder_not_the_session_root() {
    let dir = session();
    Uploads::default()
        .add("notes.md", b"hello\n")
        .run(Some(dir.path()))
        .await;
    assert!(attach_dir(dir.path()).join("notes.md").is_file());
    assert!(!dir.path().join("notes.md").exists());
}

#[tokio::test]
async fn no_session_dir_still_delivers_the_text() {
    // No place to save, so inline anyway: losing the upload would be worse.
    let out = Uploads::default()
        .add("x.txt", b"inline me")
        .run(None)
        .await;
    assert_eq!(out, "## Attachment: x.txt\ninline me");
}

#[tokio::test]
async fn hostile_names_stay_inside_the_upload_folder() {
    let dir = session();
    let root = dir.path().join("session");
    fs::create_dir(&root).unwrap();
    Uploads::default()
        .add(r"..\..\up.txt", b"1")
        .add("C:drive.txt", b"2")
        .add("dots.txt. ", b"3")
        .add("...", b"4")
        .add("a/../../slash.txt", b"5")
        .run(Some(&root))
        .await;
    assert_eq!(
        listing(&attach_dir(&root)),
        [
            "attachment.bin",
            "dots.txt",
            "drive.txt",
            "slash.txt",
            "up.txt"
        ]
    );
    assert_eq!(listing(&root), [SUBDIR]);
    assert_eq!(listing(dir.path()), ["session"]);
}

#[tokio::test]
async fn characters_windows_cannot_store_are_replaced() {
    let dir = session();
    Uploads::default()
        .add("a<b>?.txt", b"1")
        .add("pipe|star*.txt", b"2")
        .add("tab\there.txt", b"3")
        .run(Some(dir.path()))
        .await;
    assert_eq!(
        listing(&attach_dir(dir.path())),
        ["a_b__.txt", "pipe_star_.txt", "tab_here.txt"]
    );
}

#[tokio::test]
async fn a_dotfile_collision_numbers_the_whole_name() {
    let dir = session();
    Uploads::default()
        .add(".env", b"A=1")
        .add(".env", b"A=2")
        .run(Some(dir.path()))
        .await;
    assert_eq!(listing(&attach_dir(dir.path())), [".env", ".env-2"]);
}

#[tokio::test]
async fn content_type_decides_when_the_extension_does_not() {
    let dir = session();
    let out = Uploads::default()
        .add_typed("notes.bin", b"ok\xffok", "text/plain")
        .add_typed("photo", b"plain words", "image/png")
        .run(Some(dir.path()))
        .await;
    assert!(out.contains("\nok\u{FFFD}ok"), "{out}");
    assert!(out.contains("## Attachment: photo\nSaved to `"), "{out}");
    assert!(!out.contains("plain words"), "{out}");
}

#[test]
fn the_read_instruction_names_no_specific_tool() {
    let line = attachments::read_instruction(Path::new(r"C:\x\y.txt"));
    assert!(!line.contains("view_file"));
    assert_eq!(
        line,
        "Read that entire file at the absolute path `C:\\x\\y.txt` with your file-reading tool to process the request. It is an uploaded attachment, not source code - do not edit or commit it."
    );
}

// ── conversions ───────────────────────────────────────────────────

const DOCUMENT_XML: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Report</w:t></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">R&amp;D said: </w:t></w:r><w:hyperlink><w:r><w:t>hello</w:t></w:r></w:hyperlink><w:r><w:t xml:space="preserve"> world</w:t><w:tab/><w:t>tabbed</w:t><w:br/><w:t>next line</w:t></w:r></w:p>
<w:p/>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>k</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>v</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>a|b</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:sectPr/></w:body></w:document>"#;

#[tokio::test]
async fn a_docx_is_converted_to_markdown_beside_the_original() {
    let dir = session();
    let docx = zip_of(&[("word/document.xml", DOCUMENT_XML)]);
    let out = Uploads::default()
        .add("Report.DOCX", &docx)
        .run(Some(dir.path()))
        .await;
    let original = saved(dir.path(), "Report.DOCX");
    let markdown = saved(dir.path(), "Report.DOCX.md");
    assert_eq!(fs::read(&original).unwrap(), docx);
    assert_eq!(
        fs::read_to_string(&markdown).unwrap(),
        "# Report\n\nR&D said: hello world\ttabbed\nnext line\n\n| k | v |\n| --- | --- |\n| a\\|b | 1 |"
    );
    assert_eq!(
        out,
        format!(
            "## Attachment: Report.DOCX\nConverted to markdown and saved to `{}` (absolute path). {} \
             (cheaper in tokens than the original file; the original is kept at `{}` in case the \
             markdown conversion dropped some images/tables)",
            markdown.display(),
            attachments::read_instruction(&markdown),
            original.display()
        )
    );
}

const PRESENTATION_XML: &str = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#;

const PRESENTATION_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/></Relationships>"#;

/// Shown first: body, table and title in no reading order (neither sorted nor reversed; the
/// body placeholder, idx 1, before the title), plus speaker notes.
const SLIDE2_XML: &str = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree>
<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>
<p:sp><p:nvSpPr><p:cNvPr id="3" name="Body"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="100" y="2000"/><a:ext cx="10" cy="10"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>Body line</a:t></a:r><a:br/><a:r><a:t>after break</a:t></a:r></a:p><a:p><a:r><a:t>Second para</a:t></a:r></a:p></p:txBody></p:sp>
<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="4" name="Table"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="100" y="5000"/><a:ext cx="10" cy="10"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tr h="1"><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>h1</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>h2</a:t></a:r></a:p></a:txBody></a:tc></a:tr><a:tr h="1"><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>c1</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>c2</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>  Deck Title</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:sld>"#;

const SLIDE2_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#;

const NOTES_XML: &str = r#"<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree>
<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Slide Image"/><p:cNvSpPr/><p:nvPr><p:ph type="sldImg"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="3" name="Notes"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>Speaker note</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:notes>"#;

/// Shown second: a group above a text box, its two children out of order.
const SLIDE1_XML: &str = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree>
<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Closing"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="100" y="500"/><a:ext cx="1" cy="1"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>Closing words</a:t></a:r></a:p></p:txBody></p:sp>
<p:grpSp><p:nvGrpSpPr><p:cNvPr id="3" name="Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="100" y="100"/><a:ext cx="1" cy="1"/><a:chOff x="0" y="0"/><a:chExt cx="1" cy="1"/></a:xfrm></p:grpSpPr>
<p:sp><p:nvSpPr><p:cNvPr id="4" name="B"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="100" y="900"/><a:ext cx="1" cy="1"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>inner B</a:t></a:r></a:p></p:txBody></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="5" name="A"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="100" y="200"/><a:ext cx="1" cy="1"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>inner A</a:t></a:r></a:p></p:txBody></p:sp>
</p:grpSp>
</p:spTree></p:cSld></p:sld>"#;

#[tokio::test]
async fn a_pptx_is_converted_slide_by_slide_in_reading_order() {
    let dir = session();
    let pptx = zip_of(&[
        ("ppt/presentation.xml", PRESENTATION_XML),
        ("ppt/_rels/presentation.xml.rels", PRESENTATION_RELS),
        ("ppt/slides/slide1.xml", SLIDE1_XML),
        ("ppt/slides/slide2.xml", SLIDE2_XML),
        ("ppt/slides/_rels/slide2.xml.rels", SLIDE2_RELS),
        ("ppt/notesSlides/notesSlide1.xml", NOTES_XML),
    ]);
    let out = Uploads::default()
        .add("deck.pptx", &pptx)
        .run(Some(dir.path()))
        .await;
    assert!(out.contains("Converted to markdown"), "{out}");
    assert_eq!(
        fs::read_to_string(saved(dir.path(), "deck.pptx.md")).unwrap(),
        "<!-- Slide number: 1 -->\n# Deck Title\nBody line\nafter break\nSecond para\n\
         | h1 | h2 |\n| --- | --- |\n| c1 | c2 |\n\n### Notes:\nSpeaker note\n\n\
         <!-- Slide number: 2 -->\ninner A\ninner B\nClosing words"
    );
}

const ROOT_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;

const WORKBOOK_XML: &str = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#;

const WORKBOOK_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;

const SHEET_XML: &str = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>name</t></is></c><c r="B1" t="inlineStr"><is><t>n</t></is></c></row>
<row r="2"><c r="A2" t="inlineStr"><is><t>a</t></is></c><c r="B2"><v>2</v></c></row>
<row r="3"><c r="A3" t="inlineStr"><is><t>b|c</t></is></c><c r="B3"><v>2.5</v></c></row>
<row r="4"><c r="A4" t="inlineStr"><is><t>yes</t></is></c><c r="B4" t="b"><v>1</v></c></row>
</sheetData></worksheet>"#;

#[tokio::test]
async fn an_xlsx_is_converted_sheet_by_sheet() {
    let dir = session();
    let xlsx = zip_of(&[
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK_XML),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/worksheets/sheet1.xml", SHEET_XML),
    ]);
    let out = Uploads::default()
        .add("book.xlsx", &xlsx)
        .run(Some(dir.path()))
        .await;
    assert!(out.contains("Converted to markdown"), "{out}");
    assert_eq!(
        fs::read_to_string(saved(dir.path(), "book.xlsx.md")).unwrap(),
        "## Data\n| name | n |\n| --- | --- |\n| a | 2 |\n| b\\|c | 2.5 |\n| yes | True |"
    );
}

#[tokio::test]
async fn a_pdf_is_converted_to_its_text() {
    let dir = session();
    let out = Uploads::default()
        .add("doc.pdf", &minimal_pdf("Hello PDF"))
        .run(Some(dir.path()))
        .await;
    assert!(out.contains("Converted to markdown"), "{out}");
    let markdown = fs::read_to_string(saved(dir.path(), "doc.pdf.md")).unwrap();
    assert!(markdown.contains("Hello PDF"), "{markdown:?}");
}

#[tokio::test]
async fn office_files_that_cannot_convert_are_saved_raw() {
    let dir = session();
    let out = Uploads::default()
        .add("old.doc", b"\xd0\xcf\x11\xe0 legacy")
        .add("broken.xlsx", b"not a zip")
        .run(Some(dir.path()))
        .await;
    assert!(!out.contains("Converted"), "{out}");
    assert_eq!(out.matches("Saved to `").count(), 2, "{out}");
    assert_eq!(listing(&attach_dir(dir.path())), ["broken.xlsx", "old.doc"]);
}

// ── images ────────────────────────────────────────────────────────

#[tokio::test]
async fn a_big_image_is_shrunk_to_the_size_cap() {
    let dir = session();
    let wide = bmp(1921, 200);
    assert_eq!(wide.len(), 1_152_854);
    let out = Uploads::default()
        .add("wide.bmp", &wide)
        .run(Some(dir.path()))
        .await;
    let shrunk =
        image::load_from_memory(&fs::read(saved(dir.path(), "wide.bmp")).unwrap()).unwrap();
    assert_eq!((shrunk.width(), shrunk.height()), (1920, 200));
    assert!(
        out.ends_with(
            "\n(Reduced image from 1,152,854 to 1,152,054 bytes (quality 80, resized to max 1920x1080))"
        ),
        "{out}"
    );
}

#[tokio::test]
async fn images_that_cannot_shrink_are_saved_untouched() {
    let tiny = encode(
        &DynamicImage::ImageRgb8(RgbImage::new(4, 4)),
        ImageFormat::Png,
    );
    for (name, data) in [
        // Under the 1 MB floor, though wider than the cap.
        ("tall.bmp", bmp(2000, 100)),
        // Within the cap: the re-encode is no smaller.
        ("same.bmp", bmp(1000, 400)),
        ("tiny.png", tiny),
        // Not an image at all.
        ("x.png", vec![0; 1_000_000]),
    ] {
        let dir = session();
        let out = Uploads::default()
            .add(name, &data)
            .run(Some(dir.path()))
            .await;
        assert_eq!(fs::read(saved(dir.path(), name)).unwrap(), data, "{name}");
        assert!(out.contains("\nSaved to `"), "{name}: {out}");
        assert!(!out.contains("Reduced"), "{name}: {out}");
    }
}

// ── prompt assembly ───────────────────────────────────────────────

#[test]
fn the_caption_leads_and_file_content_follows() {
    assert_eq!(
        attachments::prompt("ask", "fwd", "files"),
        "ask\n\nfwd\n\nfiles"
    );
    assert_eq!(attachments::prompt("", "", "files"), "files");
    assert_eq!(attachments::prompt(" ask ", "", "files "), "ask \n\nfiles");
}

#[test]
fn forwarded_messages_add_their_text_and_files() {
    let forwarded = [
        forward("one", &[]),
        forward("", &["pic.png"]),
        forward("two", &["d.txt", "e.txt"]),
    ];
    assert_eq!(
        attachments::forwarded_text(&forwarded),
        "## Forwarded message\none\n\n## Forwarded message\ntwo"
    );
    let names: Vec<String> = attachments::combined(&[upload("a"), upload("b")], &forwarded)
        .into_iter()
        .map(|attachment| attachment.filename)
        .collect();
    assert_eq!(names, ["a", "b", "pic.png", "d.txt", "e.txt"]);
}

#[test]
fn the_thread_title_falls_back_through_caption_files_and_forwards() {
    let fallback = attachments::title_fallback;
    let own = [upload("own.txt")];
    assert_eq!(fallback("cap", &own, &[forward("fwd", &[])]), "cap");
    assert_eq!(fallback("", &own, &[forward("fwd", &[])]), "own.txt");
    assert_eq!(
        fallback(
            "",
            &[],
            &[forward("", &["f.png"]), forward("  later  ", &[])]
        ),
        "f.png"
    );
    assert_eq!(
        fallback("", &[], &[forward("  text  ", &["f.png"])]),
        "text"
    );
    assert_eq!(fallback("", &[], &[]), "agy session");
}

#[test]
fn discord_attachments_and_forwards_convert() {
    let json = r#"{"id":"1","filename":"a.txt","size":3,"url":"https://cdn/a.txt","proxy_url":"https://media/a.txt","content_type":"text/plain"}"#;
    let discord: twilight_model::channel::Attachment = serde_json::from_str(json).unwrap();
    let attachment = Attachment::from(&discord);
    assert_eq!(
        (
            attachment.filename.as_str(),
            attachment.size,
            attachment.content_type.as_deref(),
            attachment.url.as_str()
        ),
        ("a.txt", 3, Some("text/plain"), "https://cdn/a.txt")
    );
    let snapshot: twilight_model::channel::message::MessageSnapshot = serde_json::from_str(
        &format!(
            r#"{{"message":{{"attachments":[{json}],"content":"x","embeds":[],"type":0,"timestamp":"2026-10-21T00:00:00.000000+00:00"}}}}"#
        ),
    )
    .unwrap();
    let forwarded = Forwarded::from(&snapshot);
    assert_eq!(forwarded.content, "x");
    assert_eq!(forwarded.attachments[0].filename, "a.txt");
}
