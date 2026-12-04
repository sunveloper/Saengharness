//! Images for `read_files`: the picture for the model plus its Windows OCR text. (The `view_image` tool
//! was folded into `read_files`, owner 2026-10-27.) Rules: docs/harness.md#images.
//! [`ViewImage::view`] gives the parts array (`[{type:json,value:{ocrText}}, {type:media,..}]`);
//! `read_files` returns parts and the loop splits them into a tool message + [`Message::Image`]s
//! via [`split_output`].

use std::io::Cursor;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::llm::Message;
use image::DynamicImage;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use serde_json::{Value, json};

use super::log;
use crate::log::Level;

/// Env switch: `0`/`false`/`off`/`no` = the endpoint takes no image parts (OCR text only).
pub const VISION_ENV: &str = "HARNESS_VISION";
/// Env the OCR script reads the image path from (never the command line).
pub const OCR_PATH_ENV: &str = "HARNESS_OCR_PATH";
/// Largest base64 payload sent to the model (1 MiB).
pub const MAX_IMAGE_BASE64_SIZE: usize = 1024 * 1024;
/// Largest file the tool opens (10 MiB).
pub const MAX_IMAGE_FILE_SIZE: u64 = 10 * 1024 * 1024;
const OCR_TIMEOUT: Duration = Duration::from_secs(20);
const COMPRESSION_QUALITIES: [u8; 4] = [85, 70, 50, 30];
const DIMENSION_LIMITS: [u32; 4] = [1500, 1200, 800, 600];
const SUPPORTED: &str = ".jpg, .jpeg, .png, .webp, .gif, .bmp, .tiff, .tif";

/// Windows.Media.Ocr via WinRT (Windows PowerShell 5.1); the path comes in through [`OCR_PATH_ENV`].
const OCR_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType = WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Foundation, ContentType = WindowsRuntime]
$null = [Windows.Storage.StorageFile, Windows.Foundation, ContentType = WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
  $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and
  $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($op, [Type]$type) {
  $task = $asTaskGeneric.MakeGenericMethod($type).Invoke($null, @($op))
  $task.Wait(-1) | Out-Null
  $task.Result
}
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:HARNESS_OCR_PATH)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if (-not $engine) { $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage('en-US') }
if (-not $engine) { exit 1 }
$result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
($result.Lines | ForEach-Object { $_.Text }) -join [Environment]::NewLine
"#;

/// Where OCR text comes from.
#[derive(Debug, Clone)]
pub enum Ocr {
    /// WinRT OCR through Windows PowerShell; `''` off Windows.
    WinRt,
    /// Tests: this result for every image.
    Fixed(Result<String, String>),
}

impl Ocr {
    async fn read(&self, file: &Path) -> Result<String, String> {
        match self {
            Self::Fixed(result) => result.clone(),
            Self::WinRt => winrt_ocr(file).await,
        }
    }
}

#[cfg(windows)]
async fn winrt_ocr(file: &Path) -> Result<String, String> {
    use common::process::{Builtin, ConsoleMode, Program, ProgramInputs, SpawnSpec, tokio_command};
    let program = Program::WinBuiltin(Builtin::PowerShell);
    let spec = SpawnSpec {
        program: &program,
        inputs: &ProgramInputs::default(),
        args: [
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            OCR_SCRIPT,
        ]
        .into_iter()
        .map(Into::into)
        .collect(),
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut cmd = tokio_command(&spec).map_err(|e| e.to_string())?;
    cmd.env(OCR_PATH_ENV, file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let out = tokio::time::timeout(OCR_TIMEOUT, cmd.output())
        .await
        .map_err(|_| format!("timed out after {}s", OCR_TIMEOUT.as_secs()))?
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{} {}", out.status, stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// No OCR engine off Windows, so the text is empty (not an error).
#[cfg(not(windows))]
async fn winrt_ocr(_file: &Path) -> Result<String, String> {
    Ok(String::new())
}

/// [`ViewImage::new`] = WinRT OCR + the [`VISION_ENV`] switch.
/// The image reader `read_files` uses for image paths ([`is_image`]).
pub struct ViewImage {
    ocr: Ocr,
    vision: bool,
}

impl Default for ViewImage {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewImage {
    pub fn new() -> Self {
        Self::with(
            Ocr::WinRt,
            vision_enabled(std::env::var(VISION_ENV).ok().as_deref()),
        )
    }

    pub fn with(ocr: Ocr, vision: bool) -> Self {
        Self { ocr, vision }
    }

    /// Parts-array JSON; a failure is `[{type:json,value:{errorMessage}}]`.
    pub async fn view(&self, path: &str, cwd: &Path) -> String {
        let started = Instant::now();
        log(
            Level::Info,
            "read_files: image start",
            json!({ "path": path }),
        );
        let fail = |message: String| {
            log(
                Level::Warn,
                "read_files: image failed",
                json!({ "path": path, "error": message }),
            );
            json!([{ "type": "json", "value": { "errorMessage": message } }]).to_string()
        };
        let resolved = cwd.join(path);
        if media_type_of(&resolved).is_none() {
            return fail(format!(
                "Unsupported image format: {path}. Supported: {SUPPORTED}"
            ));
        }
        let Ok(meta) = std::fs::metadata(&resolved) else {
            return fail(format!("File not found: {path}"));
        };
        if !meta.is_file() {
            return fail(format!("Path is not a file: {path}"));
        }
        if meta.len() > MAX_IMAGE_FILE_SIZE {
            return fail(format!(
                "File too large: {:.1}MB (max {:.1}MB): {path}",
                meta.len() as f64 / (1024.0 * 1024.0),
                MAX_IMAGE_FILE_SIZE as f64 / (1024.0 * 1024.0)
            ));
        }

        let ocr_text = self.ocr.read(&resolved).await.unwrap_or_else(|error| {
            log(
                Level::Warn,
                "read_files: image ocr failed, ocrText empty",
                json!({ "path": path, "error": error }),
            );
            String::new()
        });
        let text = json!({ "type": "json", "value": { "ocrText": ocr_text } });
        let done = |media: &str| {
            log(
                Level::Info,
                "read_files: image done",
                json!({
                    "path": path,
                    "bytes": meta.len(),
                    "ocr_chars": ocr_text.chars().count(),
                    "media": media,
                    "ms": started.elapsed().as_millis() as u64,
                }),
            );
        };
        if !self.vision {
            done("none (vision off)");
            return json!([text]).to_string();
        }

        let bytes = match std::fs::read(&resolved) {
            Ok(bytes) => bytes,
            Err(e) => return fail(format!("Could not load image {path}: {e}")),
        };
        // The bytes decide the media type; an unknown one goes through decode (and fails there).
        let media_type = image::guess_format(&bytes).map_or("", |f| f.to_mime_type());
        let base64 = STANDARD.encode(&bytes);
        if base64.len() <= MAX_IMAGE_BASE64_SIZE && provider_safe(media_type) {
            done(media_type);
            return json!([text, media(&base64, media_type)]).to_string();
        }
        let original = base64.len();
        let compressed = tokio::task::spawn_blocking(move || compress(&bytes, original))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        match compressed {
            Ok(Ok(jpeg)) => {
                done("image/jpeg (compressed)");
                json!([text, media(&jpeg, "image/jpeg")]).to_string()
            }
            Ok(Err(too_large)) if !ocr_text.is_empty() => {
                log(
                    Level::Warn,
                    "read_files: image too large, ocrText only",
                    json!({ "path": path, "error": too_large }),
                );
                done("none (too large)");
                json!([text]).to_string()
            }
            Ok(Err(too_large)) => fail(too_large),
            Err(e) => fail(format!("Could not load image {path}: {e}")),
        }
    }
}

fn media(data: &str, media_type: &str) -> Value {
    json!({ "type": "media", "data": data, "mediaType": media_type })
}

/// An image path by extension: `read_files` reads it as a picture.
pub fn is_image(path: &Path) -> bool {
    media_type_of(path).is_some()
}

/// [`ViewImage::view`] as `read_files` needs it: the file's content text (OCR text or the error)
/// and the media part, if any.
pub fn content_and_media(parts: &str) -> (String, Option<Value>) {
    let parts: Vec<Value> = serde_json::from_str(parts).unwrap_or_default(); // silent-ok: view always returns a parts array
    let mut text = String::new();
    let mut media = None;
    for part in parts {
        match part["type"].as_str() {
            Some("json") => {
                text = match part["value"]["errorMessage"].as_str() {
                    Some(e) => format!("[IMAGE_ERROR] {e}"),
                    None => format!(
                        "[IMAGE] The picture follows this result. OCR text:
{}",
                        part["value"]["ocrText"].as_str().unwrap_or_default() // silent-ok: no OCR text = empty
                    ),
                }
            }
            Some("media") => media = Some(part),
            _ => {}
        }
    }
    (text, media)
}

fn media_type_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        _ => return None,
    })
}

/// Formats every vision provider accepts as-is; anything else is re-encoded to JPEG.
fn provider_safe(media_type: &str) -> bool {
    matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

/// Compress an image to fit the size cap: outer `Err` = undecodable, inner `Err` = nothing fit.
fn compress(bytes: &[u8], original_base64: usize) -> Result<Result<String, String>, String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let (width, height) = (image.width(), image.height());
    let mut best = usize::MAX;
    let mut attempts = 0;
    for max in DIMENSION_LIMITS {
        let sized: DynamicImage = if width > max || height > max {
            image.resize(max, max, FilterType::Triangle)
        } else {
            image.clone()
        };
        let rgb = sized.to_rgb8();
        for quality in COMPRESSION_QUALITIES {
            attempts += 1;
            let mut out = Cursor::new(Vec::new());
            JpegEncoder::new_with_quality(&mut out, quality)
                .encode_image(&rgb)
                .map_err(|e| e.to_string())?;
            let encoded = STANDARD.encode(out.get_ref());
            best = best.min(encoded.len());
            if encoded.len() <= MAX_IMAGE_BASE64_SIZE {
                return Ok(Ok(encoded));
            }
        }
    }
    let kb = |n: usize| n as f64 / 1024.0;
    Ok(Err(format!(
        "Image too large even after {attempts} compression attempts. Original: {:.1}KB, best compressed: {:.1}KB (max {:.1}KB). Try using a smaller image.",
        kb(original_base64),
        kb(best),
        kb(MAX_IMAGE_BASE64_SIZE)
    )))
}

/// Vision switch: on unless the value is `0`/`false`/`off`/`no` (trimmed, any case).
pub fn vision_enabled(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "false" | "off" | "no")
    )
}

/// A parts output (`read_files` with images) as the history needs it: the tool message text (the
/// json part's value, `JSON.stringify`-ed) and each picture as its own message. Not a parts array
/// = unchanged, no image.
pub fn split_output(output: &str) -> (String, Vec<Message>) {
    let Ok(Value::Array(parts)) = serde_json::from_str::<Value>(output) else {
        return (output.to_owned(), Vec::new());
    };
    let mut text = None;
    let mut pictures = Vec::new();
    for part in &parts {
        match part["type"].as_str() {
            // A string value is the text itself (host tools); anything else goes as JSON.
            Some("json") => {
                text = Some(
                    part["value"]
                        .as_str()
                        .map_or_else(|| part["value"].to_string(), str::to_owned),
                )
            }
            Some("media") => {
                if let (Some(data), Some(media_type)) =
                    (part["data"].as_str(), part["mediaType"].as_str())
                {
                    pictures.push(Message::Image {
                        media_type: media_type.to_owned(),
                        data: data.to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    match text {
        Some(text) => (text, pictures),
        None if !pictures.is_empty() => (String::new(), pictures),
        None => (output.to_owned(), Vec::new()),
    }
}
