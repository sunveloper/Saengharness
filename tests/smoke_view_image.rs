//! Live smoke S5.21 (docs/smoke-checks.md): images through `read_files` (docs/harness.md#images).
//! Renders a PNG holding `INVOICE <n>` (random n) through Windows PowerShell GDI+. Part 1: the
//! image reader alone reads it with real WinRT OCR and returns the PNG as a media part. Part 2: a
//! real DeepSeek turn through `saengharness harness run --json` calls `read_files` on the file and
//! replies the number.
//! Windows only (WinRT OCR). Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`).
//! Run: `cargo test --test all smoke_view_image:: -- --ignored --nocapture`.
#![cfg(windows)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use harness::tools::image::{Ocr, ViewImage};
use serde_json::Value;

fn text_png(path: &Path, text: &str) {
    render(path, text, "Png");
}

/// `format` = a `System.Drawing.Imaging.ImageFormat` property name (`Png`, `Gif`, ...).
fn render(path: &Path, text: &str, format: &str) {
    let script = r#"
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap 900, 200
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.Clear([System.Drawing.Color]::White)
$font = New-Object System.Drawing.Font('Arial', 48)
$g.DrawString($env:TEST_TEXT, $font, [System.Drawing.Brushes]::Black, 20, 60)
$bmp.Save($env:TEST_PNG, [System.Drawing.Imaging.ImageFormat]::($env:TEST_FMT))
"#;
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("TEST_TEXT", text)
        .env("TEST_PNG", path)
        .env("TEST_FMT", format)
        .status()
        .unwrap();
    assert!(status.success() && path.is_file(), "render failed");
}

#[test]
#[ignore = "live: WinRT OCR + z.ai GLM API"]
fn view_image_ocrs_a_real_png_and_the_model_reads_it() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let number = (1000 + nanos % 9000).to_string();
    let tmp = tempfile::tempdir().unwrap();
    text_png(
        &tmp.path().join("invoice.png"),
        &format!("INVOICE {number}"),
    );

    let started = Instant::now();
    let output = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(ViewImage::with(Ocr::WinRt, true).view("invoice.png", tmp.path()));
    let parts: Value = serde_json::from_str(&output).unwrap();
    println!(
        "--- direct {:.1}s ocr={}",
        started.elapsed().as_secs_f64(),
        parts[0]
    );
    let ocr = parts[0]["value"]["ocrText"].as_str().unwrap();
    assert!(ocr.contains(&number), "{ocr}");
    assert_eq!(parts[1]["type"], "media");
    assert_eq!(parts[1]["mediaType"], "image/png");

    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let prompt = "Your first action must be a call to the read_files tool, once, with paths \
                  [\"invoice.png\"]. Call no other tool. Then reply with one line: the invoice \
                  number shown in the image, digits only.\n";
    let started = Instant::now();
    let session_arg = session.to_string_lossy().into_owned();
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--session-dir",
            &session_arg,
        ])
        .args(["--session-id", "s1", "--force-new", "--json"])
        .current_dir(tmp.path())
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .env("HARNESS_LOG_LEVEL", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!(
        "--- harness {:.1}s {}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stdout.contains("\"read_files\""),
        "no read_files call:\n{stdout}"
    );
    assert!(
        stderr.contains("read_files: image done"),
        "no done log:\n{stderr}"
    );
    assert!(stdout.contains(&number), "{stdout}");
}

/// S5.34: the media type comes from the bytes. A real GDI+ PNG saved as `shot.jpg` goes out as
/// `image/png`; a real GDI+ GIF goes out as `image/gif`; OCR still reads both.
#[test]
#[ignore = "live: GDI+ render + WinRT OCR"]
fn view_image_sniffs_the_real_format_not_the_extension() {
    let tmp = tempfile::tempdir().unwrap();
    render(&tmp.path().join("shot.jpg"), "HELLO 4242", "Png");
    render(&tmp.path().join("anim.gif"), "HELLO 4343", "Gif");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let tool = ViewImage::with(Ocr::WinRt, true);
    for (file, media, number) in [
        ("shot.jpg", "image/png", "4242"),
        ("anim.gif", "image/gif", "4343"),
    ] {
        let started = Instant::now();
        let output = runtime.block_on(tool.view(file, tmp.path()));
        let parts: Value = serde_json::from_str(&output).unwrap();
        println!("--- {file} {} ms", started.elapsed().as_millis());
        assert_eq!(parts[1]["mediaType"], media, "{file}");
        let ocr = parts[0]["value"]["ocrText"].as_str().unwrap();
        assert!(ocr.contains(number), "{file}: {ocr}");
    }
}

/// S11.52: a real GDI+ BMP and TIFF are not provider-safe, so they go out re-encoded as JPEG
/// (decodable, same size) while real WinRT OCR still reads the text; `read_files` content wraps it.
#[test]
#[ignore = "live: GDI+ render + WinRT OCR"]
fn view_image_reencodes_real_bmp_and_tiff_to_jpeg() {
    use base64::Engine;
    let tmp = tempfile::tempdir().unwrap();
    render(&tmp.path().join("scan.bmp"), "SCAN 5151", "Bmp");
    render(&tmp.path().join("scan.tif"), "SCAN 5252", "Tiff");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let tool = ViewImage::with(Ocr::WinRt, true);
    for (file, number) in [("scan.bmp", "5151"), ("scan.tif", "5252")] {
        let started = Instant::now();
        let output = runtime.block_on(tool.view(file, tmp.path()));
        let parts: Value = serde_json::from_str(&output).unwrap();
        println!("--- {file} {} ms", started.elapsed().as_millis());
        assert_eq!(parts[1]["mediaType"], "image/jpeg", "{file}: {output:.200}");
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(parts[1]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF], "{file}: not a JPEG");
        // The baseline SOF0 frame header holds height then width (big endian).
        let sof = jpeg.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        let height = u16::from_be_bytes([jpeg[sof + 5], jpeg[sof + 6]]);
        let width = u16::from_be_bytes([jpeg[sof + 7], jpeg[sof + 8]]);
        assert_eq!((width, height), (900, 200), "{file}");
        let ocr = parts[0]["value"]["ocrText"].as_str().unwrap();
        assert!(ocr.contains(number), "{file}: {ocr}");
        let (content, media) = harness::tools::image::content_and_media(&output);
        assert!(
            content.starts_with("[IMAGE] ") && content.contains(number),
            "{content}"
        );
        assert_eq!(media.unwrap()["mediaType"], "image/jpeg");
    }
}
