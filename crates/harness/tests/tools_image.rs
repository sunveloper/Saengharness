// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Images in `read_files` (`harness::tools::image`, the former `view_image`): OCR and decode cases plus the arg schema, the size cap, the tool-output
//! split into a tool message + an image message, and the vision switch.

use std::io::Cursor;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::llm::Message;
use harness::tools::image::{MAX_IMAGE_BASE64_SIZE, Ocr, ViewImage, split_output, vision_enabled};
use harness::tools::{Tool, ToolCtx};
use image::{ImageFormat, RgbaImage};
use serde_json::{Value, json};

/// PNG of pseudo-random pixels, so it barely compresses and size tracks dimensions.
fn noise_png(width: u32, height: u32) -> Vec<u8> {
    let mut seed: u32 = 0x9E37_79B9;
    let image = RgbaImage::from_fn(width, height, |_, _| {
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed & 0xFF) as u8
        };
        image::Rgba([next(), next(), next(), 255])
    });
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn tool(ocr: Result<&str, &str>, vision: bool) -> ViewImage {
    ViewImage::with(
        Ocr::Fixed(ocr.map(str::to_owned).map_err(str::to_owned)),
        vision,
    )
}

fn parts(output: &str) -> Vec<Value> {
    serde_json::from_str::<Value>(output)
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

fn error_of(output: &str) -> String {
    let parts = parts(output);
    assert_eq!(parts[0]["type"], "json", "{output}");
    parts[0]["value"]["errorMessage"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn ctx(cwd: &Path) -> ToolCtx {
    ToolCtx {
        cwd: cwd.to_path_buf(),
        session_dir: cwd.to_path_buf(),
        read_allow: vec![],
        read_allow_all: false,
    }
}

#[tokio::test]
async fn small_png_comes_back_as_is_as_a_media_part() {
    let root = tempfile::tempdir().unwrap();
    let png = noise_png(8, 8);
    std::fs::write(root.path().join("small.png"), &png).unwrap();

    let output = tool(Ok("hello"), true).view("small.png", root.path()).await;

    assert_eq!(
        parts(&output),
        vec![
            json!({"type": "json", "value": {"ocrText": "hello"}}),
            json!({"type": "media", "data": STANDARD.encode(&png), "mediaType": "image/png"}),
        ]
    );
}

#[tokio::test]
async fn vision_off_returns_the_ocr_text_only_no_media_part() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("small.png"), noise_png(8, 8)).unwrap();

    let output = tool(Ok("hello"), false)
        .view("small.png", root.path())
        .await;

    assert_eq!(
        parts(&output),
        vec![json!({"type": "json", "value": {"ocrText": "hello"}})]
    );
}

#[tokio::test]
async fn ocr_failure_keeps_the_image() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("small.png"), noise_png(8, 8)).unwrap();

    let output = tool(Err("no engine"), true)
        .view("small.png", root.path())
        .await;

    let parts = parts(&output);
    let kinds: Vec<&str> = parts.iter().map(|p| p["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["json", "media"]);
    assert_eq!(parts[0], json!({"type": "json", "value": {"ocrText": ""}}));
}

/// PNG with `text` drawn in black on white (GDI+ through Windows PowerShell).
#[cfg(windows)]
fn text_png(path: &Path, text: &str) {
    let script = r#"
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap 900, 200
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.Clear([System.Drawing.Color]::White)
$font = New-Object System.Drawing.Font('Arial', 48)
$g.DrawString($env:TEST_TEXT, $font, [System.Drawing.Brushes]::Black, 20, 60)
$bmp.Save($env:TEST_PNG, [System.Drawing.Imaging.ImageFormat]::Png)
"#;
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("TEST_TEXT", text)
        .env("TEST_PNG", path)
        .status()
        .unwrap();
    assert!(status.success() && path.is_file(), "render failed");
}

#[cfg(windows)]
#[tokio::test]
async fn windows_ocr_reads_rendered_text() {
    let root = tempfile::tempdir().unwrap();
    text_png(&root.path().join("text.png"), "INVOICE 4821");

    let output = ViewImage::with(Ocr::WinRt, true)
        .view("text.png", root.path())
        .await;

    let parts = parts(&output);
    assert_eq!(parts[0]["type"], "json");
    assert!(
        parts[0]["value"]["ocrText"]
            .as_str()
            .unwrap()
            .contains("4821"),
        "{}",
        parts[0]
    );
}

#[tokio::test]
async fn absolute_path_is_accepted() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("abs.png");
    std::fs::write(&file, noise_png(4, 4)).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();

    let output = tool(Ok(""), true)
        .view(file.to_str().unwrap(), elsewhere.path())
        .await;

    assert_eq!(parts(&output).last().unwrap()["type"], "media");
}

#[tokio::test]
async fn image_over_the_base64_cap_is_compressed_to_a_jpeg_that_fits() {
    let root = tempfile::tempdir().unwrap();
    let png = noise_png(1000, 1000);
    assert!(STANDARD.encode(&png).len() > MAX_IMAGE_BASE64_SIZE);
    std::fs::write(root.path().join("big.png"), &png).unwrap();

    let output = tool(Ok(""), true).view("big.png", root.path()).await;

    let parts = parts(&output);
    let media = parts.last().unwrap();
    assert_eq!(media["type"], "media");
    assert_eq!(media["mediaType"], "image/jpeg");
    let data = media["data"].as_str().unwrap();
    assert!(data.len() <= MAX_IMAGE_BASE64_SIZE, "{}", data.len());
    let jpeg = image::load_from_memory(&STANDARD.decode(data).unwrap()).unwrap();
    assert!(
        jpeg.width() <= 1200 && jpeg.height() <= 1200,
        "{}x{}",
        jpeg.width(),
        jpeg.height()
    );
}

#[tokio::test]
async fn missing_file_returns_an_error() {
    let root = tempfile::tempdir().unwrap();
    let output = tool(Ok(""), true).view("nope.png", root.path()).await;
    assert!(error_of(&output).contains("File not found: nope.png"));
}

#[tokio::test]
async fn unsupported_extension_returns_an_error() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("notes.txt"), "hello").unwrap();
    let output = tool(Ok(""), true).view("notes.txt", root.path()).await;
    assert_eq!(
        error_of(&output),
        "Unsupported image format: notes.txt. Supported: .jpg, .jpeg, .png, .webp, .gif, .bmp, .tiff, .tif"
    );
}

#[tokio::test]
async fn a_directory_and_a_file_over_10_mb_are_refused() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("dir.png")).unwrap();
    let big = std::fs::File::create(root.path().join("huge.png")).unwrap();
    big.set_len(10 * 1024 * 1024 + 600 * 1024).unwrap();
    drop(big);
    let tool = tool(Ok("never"), true);
    assert_eq!(
        error_of(&tool.view("dir.png", root.path()).await),
        "Path is not a file: dir.png"
    );
    assert_eq!(
        error_of(&tool.view("huge.png", root.path()).await),
        "File too large: 10.6MB (max 10.0MB): huge.png"
    );
}

// A decode failure is the catch-all error even when OCR found text.
#[tokio::test]
async fn an_undecodable_image_reports_the_load_failure() {
    let root = tempfile::tempdir().unwrap();
    // A .bmp is never sent as-is (not provider-safe), so it must decode; garbage cannot.
    std::fs::write(root.path().join("bad.bmp"), b"not an image").unwrap();
    let output = tool(Ok("caption"), true).view("bad.bmp", root.path()).await;
    assert!(
        error_of(&output).starts_with("Could not load image bad.bmp: "),
        "{output}"
    );
}

#[tokio::test]
async fn read_files_returns_an_image_as_the_picture_plus_ocr_text() {
    let root = tempfile::tempdir().unwrap();
    let names: Vec<String> = harness::tools::all(root.path(), None)
        .iter()
        .map(|t| t.def().name)
        .collect();
    assert!(
        !names.iter().any(|n| n == "view_image"),
        "folded into read_files: {names:?}"
    );
    let png = noise_png(2, 2);
    std::fs::write(root.path().join("p.png"), &png).unwrap();
    std::fs::write(
        root.path().join("a.txt"),
        "text
",
    )
    .unwrap();
    let out = harness::tools::files::ReadFiles
        .call(
            json!({"paths": ["a.txt", "p.png", "gone.png"]}),
            &ctx(root.path()),
        )
        .await
        .unwrap();
    let parts = parts(&out);
    assert_eq!(parts.len(), 2, "{out}");
    let files = parts[0]["value"].as_array().unwrap();
    let content = |p: &str| {
        files.iter().find(|f| f["path"] == p).unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        content("a.txt"),
        "text
"
    );
    assert!(content("p.png").starts_with("[IMAGE] "), "{out}");
    assert_eq!(content("gone.png"), "[FILE_DOES_NOT_EXIST]");
    assert_eq!(parts[1]["data"], STANDARD.encode(&png));
    // No image: the plain file list, as before.
    let plain = harness::tools::files::ReadFiles
        .call(json!({"paths": ["a.txt"]}), &ctx(root.path()))
        .await
        .unwrap();
    assert!(plain.starts_with("[{\"path\":\"a.txt\""), "{plain}");
    // The loop splits the parts: the list is the tool message, each picture its own message.
    let (text, pictures) = split_output(&out);
    assert!(
        text.contains("a.txt") && !text.contains(&STANDARD.encode(&png)),
        "{text}"
    );
    assert_eq!(pictures.len(), 1);
}

#[test]
fn split_output_gives_the_tool_text_and_one_image_message() {
    let output = json!([
        {"type": "json", "value": {"ocrText": "hello"}},
        {"type": "media", "data": "QUJD", "mediaType": "image/png"},
    ])
    .to_string();
    assert_eq!(
        split_output(&output),
        (
            r#"{"ocrText":"hello"}"#.to_owned(),
            vec![Message::Image {
                media_type: "image/png".into(),
                data: "QUJD".into(),
            }]
        )
    );
    let error = json!([{"type": "json", "value": {"errorMessage": "File not found: x.png"}}]);
    assert_eq!(
        split_output(&error.to_string()),
        (
            r#"{"errorMessage":"File not found: x.png"}"#.to_owned(),
            vec![]
        )
    );
    assert_eq!(split_output("plain"), ("plain".to_owned(), vec![]));
    // A host tool's string json part (Roblox `screen_capture`, 2026-11-07) is the text itself.
    let host = json!([
        {"type": "json", "value": "[IMAGE] 1 picture(s)"},
        {"type": "media", "data": "QUJD", "mediaType": "image/jpeg"},
    ]);
    assert_eq!(split_output(&host.to_string()).0, "[IMAGE] 1 picture(s)");
}

#[test]
fn vision_is_on_unless_the_env_says_no() {
    for (value, on) in [
        (None, true),
        (Some(""), true),
        (Some("true"), true),
        (Some("1"), true),
        (Some(" OFF "), false),
        (Some("false"), false),
        (Some("0"), false),
        (Some("No"), false),
    ] {
        assert_eq!(vision_enabled(value), on, "{value:?}");
    }
}

#[tokio::test]
async fn the_media_type_comes_from_the_bytes_not_the_extension() {
    let root = tempfile::tempdir().unwrap();
    let png = noise_png(8, 8);
    std::fs::write(root.path().join("shot.jpg"), &png).unwrap();
    std::fs::write(root.path().join("fake.png"), b"not an image at all").unwrap();
    let tool = tool(Ok(""), true);

    let output = tool.view("shot.jpg", root.path()).await;
    assert_eq!(parts(&output)[1]["mediaType"], "image/png", "{output}");

    let output = tool.view("fake.png", root.path()).await;
    assert!(
        error_of(&output).starts_with("Could not load image fake.png: "),
        "{output}"
    );
}

#[tokio::test]
async fn a_large_gif_decodes_and_is_compressed() {
    let root = tempfile::tempdir().unwrap();
    let png = noise_png(1000, 1000);
    let gif = {
        let image = image::load_from_memory(&png).unwrap();
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, ImageFormat::Gif).unwrap();
        out.into_inner()
    };
    assert!(STANDARD.encode(&gif).len() > MAX_IMAGE_BASE64_SIZE);
    std::fs::write(root.path().join("big.gif"), &gif).unwrap();
    let output = tool(Ok(""), true).view("big.gif", root.path()).await;
    assert_eq!(parts(&output)[1]["mediaType"], "image/jpeg", "{output}");
}

/// Smooth RGB gradient encoded as `format`: compresses well, so size tracks only the format.
fn gradient(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 90])
    });
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut out, format)
        .unwrap();
    out.into_inner()
}

#[tokio::test]
async fn default_tool_reads_like_new_and_refuses_a_non_image_path() {
    let root = tempfile::tempdir().unwrap();
    let output = ViewImage::default().view("a.txt", root.path()).await;
    assert!(
        error_of(&output).starts_with("Unsupported image format: a.txt."),
        "{output}"
    );
}

#[tokio::test]
async fn a_small_bmp_is_reencoded_to_a_jpeg_because_providers_reject_it() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("tiny.bmp"),
        gradient(40, 30, ImageFormat::Bmp),
    )
    .unwrap();

    let output = tool(Ok("caption"), true)
        .view("tiny.bmp", root.path())
        .await;

    let parts = parts(&output);
    assert_eq!(
        parts[0],
        json!({"type": "json", "value": {"ocrText": "caption"}})
    );
    assert_eq!(parts[1]["mediaType"], "image/jpeg");
    let jpeg =
        image::load_from_memory(&STANDARD.decode(parts[1]["data"].as_str().unwrap()).unwrap())
            .unwrap();
    assert_eq!(
        (jpeg.width(), jpeg.height()),
        (40, 30),
        "small stays full size"
    );
}

#[tokio::test]
async fn a_tiff_is_reencoded_to_a_jpeg_too() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("scan.TIF"),
        gradient(32, 32, ImageFormat::Tiff),
    )
    .unwrap();
    let output = tool(Ok(""), true).view("scan.TIF", root.path()).await;
    assert_eq!(parts(&output)[1]["mediaType"], "image/jpeg", "{output}");
}

#[tokio::test]
async fn a_bmp_wider_than_1500_is_downscaled_before_the_jpeg_encode() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("wide.bmp"),
        gradient(2000, 1000, ImageFormat::Bmp),
    )
    .unwrap();

    let output = tool(Ok(""), true).view("wide.bmp", root.path()).await;

    let parts = parts(&output);
    assert_eq!(parts[1]["mediaType"], "image/jpeg", "{output}");
    let jpeg =
        image::load_from_memory(&STANDARD.decode(parts[1]["data"].as_str().unwrap()).unwrap())
            .unwrap();
    assert_eq!((jpeg.width(), jpeg.height()), (1500, 750));
}

#[tokio::test]
async fn vision_off_with_real_ocr_off_windows_or_a_failing_engine_gives_empty_ocr_text() {
    let root = tempfile::tempdir().unwrap();
    // Not a decodable image: the real OCR engine fails on it (Windows) or is absent (elsewhere);
    // either way the text is empty and the call still succeeds, vision being off.
    std::fs::write(root.path().join("junk.png"), b"not an image").unwrap();

    let output = ViewImage::with(Ocr::WinRt, false)
        .view("junk.png", root.path())
        .await;

    assert_eq!(
        parts(&output),
        vec![json!({"type": "json", "value": {"ocrText": ""}})]
    );
}

#[cfg(windows)]
#[tokio::test]
async fn a_file_locked_after_the_stat_reports_could_not_load() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("locked.png");
    std::fs::write(&file, noise_png(4, 4)).unwrap();
    // share_mode(0): metadata still works, but no one else can open the file for reading.
    let _lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();

    let output = tool(Ok("ocr"), true).view("locked.png", root.path()).await;

    assert!(
        error_of(&output).starts_with("Could not load image locked.png: "),
        "{output}"
    );
}

#[test]
fn is_image_goes_by_extension_case_insensitively() {
    use harness::tools::image::is_image;
    for name in [
        "a.jpg",
        "a.JPEG",
        "a.png",
        "a.webp",
        "a.gif",
        "a.bmp",
        "a.tif",
        "a.Tiff",
        "dir/x.PNG",
    ] {
        assert!(is_image(Path::new(name)), "{name}");
    }
    for name in ["a.txt", "a", "a.png.bak", ".png", "a.svg"] {
        assert!(!is_image(Path::new(name)), "{name}");
    }
}

#[test]
fn content_and_media_turns_parts_into_the_file_content_and_the_media_part() {
    use harness::tools::image::content_and_media;
    let media = json!({"type": "media", "data": "QUJD", "mediaType": "image/png"});
    let ok = json!([{"type": "json", "value": {"ocrText": "line1\nline2"}}, media]).to_string();
    let (text, found) = content_and_media(&ok);
    assert_eq!(
        text,
        "[IMAGE] The picture follows this result. OCR text:\nline1\nline2"
    );
    assert_eq!(found, Some(media.clone()));

    let err = json!([{"type": "json", "value": {"errorMessage": "File not found: x.png"}}]);
    assert_eq!(
        content_and_media(&err.to_string()),
        ("[IMAGE_ERROR] File not found: x.png".to_owned(), None)
    );

    // No OCR text key: empty text after the header; unknown part types are skipped.
    let bare = json!([{"type": "json", "value": {}}, {"type": "other"}]).to_string();
    assert_eq!(
        content_and_media(&bare),
        (
            "[IMAGE] The picture follows this result. OCR text:\n".to_owned(),
            None
        )
    );

    // Not a parts array: nothing at all.
    assert_eq!(content_and_media("garbage"), (String::new(), None));
    assert_eq!(content_and_media("{\"a\":1}"), (String::new(), None));
}

#[test]
fn split_output_handles_pictures_without_text_and_arrays_without_either() {
    let only_media = json!([
        {"type": "media", "data": "QUJD", "mediaType": "image/png"},
        {"type": "media", "data": "REVG", "mediaType": "image/gif"},
        {"type": "media", "mediaType": "image/png"},
        {"type": "weird"},
    ])
    .to_string();
    assert_eq!(
        split_output(&only_media),
        (
            String::new(),
            vec![
                Message::Image {
                    media_type: "image/png".into(),
                    data: "QUJD".into()
                },
                Message::Image {
                    media_type: "image/gif".into(),
                    data: "REVG".into()
                },
            ]
        )
    );
    // A JSON array with no json/media part is returned unchanged (and an object likewise).
    for plain in [r#"[{"type":"weird"}]"#, "[]", r#"{"type":"json"}"#] {
        assert_eq!(split_output(plain), (plain.to_owned(), vec![]), "{plain}");
    }
}
