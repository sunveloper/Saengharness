//! Message attachments: every upload yields exactly one prompt
//! block. Text is inlined within a per-file and a per-message budget; every upload is saved
//! under the session's [`SUBDIR`] (never overwriting another); office/PDF files get a Markdown
//! copy beside the original; big images are shrunk. Nothing is dropped without saying so.

mod markdown;

use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{Cursor, ErrorKind, Write};
use std::panic;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, SystemTime};

use image::ImageFormat;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::codecs::webp::WebPEncoder;
use image::imageops::FilterType;
use twilight_model::channel::message::MessageSnapshot;

/// Uploads over this many bytes are named, never downloaded.
pub const BINARY_MAX: u64 = 25_000_000;
/// Characters of one text upload inlined into the prompt (`ATTACHMENT_INLINE_MAX_CHARS`).
pub const INLINE_MAX: usize = 4000;
/// Characters inlined per message, all text uploads together (`ATTACHMENT_INLINE_TOTAL_CHARS`).
pub const INLINE_TOTAL: usize = 12_000;
/// Upload folder inside the session dir (`ATTACHMENT_SUBDIR`).
pub const SUBDIR: &str = "_attachments";
/// Saved uploads older than this are deleted at the next intake (`ATTACHMENT_STALE_SECONDS`).
pub const STALE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const TEXT_EXTS: &[&str] = &[
    ".txt", ".md", ".log", ".csv", ".json", ".yaml", ".yml", ".py", ".js", ".ts",
];
const BINARY_EXTS: &[&str] = &[
    ".pdf", ".xls", ".xlsx", ".xlsm", ".doc", ".docx", ".ppt", ".pptx", ".png", ".jpg", ".jpeg",
    ".gif", ".webp", ".bmp", ".tiff", ".svg", ".zip",
];
const CONVERTIBLE_EXTS: &[&str] = &[
    ".pdf", ".xls", ".xlsx", ".xlsm", ".doc", ".docx", ".ppt", ".pptx",
];
const IMAGE_EXTS: &[&str] = &[".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff"];
/// Images under this many bytes are saved as uploaded (`IMAGE_COMPRESS_MIN_BYTES`).
const COMPRESS_MIN: usize = 1_000_000;
const MAX_WIDTH: u32 = 1920;
const MAX_HEIGHT: u32 = 1080;
const QUALITY: u8 = 80;
/// Saved name of an upload whose name is nothing but dots and spaces (`_SAFE_NAME_FALLBACK`).
const FALLBACK_NAME: &str = "attachment.bin";
/// `-2`, `-3`, … suffixes tried before a save gives up.
const COLLISIONS_MAX: u32 = 10_000;

/// One upload, as Discord describes it.
#[derive(Clone, Debug)]
pub struct Attachment {
    pub filename: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub url: String,
}

impl From<&twilight_model::channel::Attachment> for Attachment {
    fn from(attachment: &twilight_model::channel::Attachment) -> Self {
        Self {
            filename: attachment.filename.clone(),
            size: attachment.size,
            content_type: attachment.content_type.clone(),
            url: attachment.url.clone(),
        }
    }
}

/// A forwarded message's own text and uploads (Discord message snapshots).
#[derive(Clone, Debug)]
pub struct Forwarded {
    pub content: String,
    pub attachments: Vec<Attachment>,
}

impl From<&MessageSnapshot> for Forwarded {
    fn from(snapshot: &MessageSnapshot) -> Self {
        Self {
            content: snapshot.message.content.clone(),
            attachments: snapshot
                .message
                .attachments
                .iter()
                .map(Attachment::from)
                .collect(),
        }
    }
}

/// An upload's bytes, or the reason it could not be read.
pub type Fetch<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>>;

/// Where upload bytes come from: [`Http`] live, canned bytes in tests.
pub trait Download: Send + Sync {
    fn fetch<'a>(&'a self, attachment: &'a Attachment) -> Fetch<'a>;
}

/// Downloads uploads from Discord's CDN.
pub struct Http(pub reqwest::Client);

impl Download for Http {
    fn fetch<'a>(&'a self, attachment: &'a Attachment) -> Fetch<'a> {
        Box::pin(async move {
            let response = self
                .0
                .get(&attachment.url)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|error| error.to_string())?;
            let body = response.bytes().await.map_err(|error| error.to_string())?;
            Ok(body.to_vec())
        })
    }
}

/// The forwarded messages a Discord "Forward" carries: its
/// content and uploads live there, not in the message's own fields.
pub fn forwarded(message: &twilight_model::channel::Message) -> Vec<Forwarded> {
    message
        .message_snapshots
        .iter()
        .map(Forwarded::from)
        .collect()
}

/// The message's own uploads, then each forwarded message's, in order.
pub fn combined(own: &[Attachment], forwarded: &[Forwarded]) -> Vec<Attachment> {
    own.iter()
        .chain(forwarded.iter().flat_map(|message| &message.attachments))
        .cloned()
        .collect()
}

/// One block per forwarded message that has text.
pub fn forwarded_text(forwarded: &[Forwarded]) -> String {
    forwarded
        .iter()
        .filter(|message| !message.content.is_empty())
        .map(|message| format!("## Forwarded message\n{}", message.content))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// A new thread's title when the owner typed none: the
/// caption, else the first own upload's name, else the first forwarded text or upload name.
pub fn title_fallback(caption: &str, own: &[Attachment], forwarded: &[Forwarded]) -> String {
    if !caption.is_empty() {
        return caption.to_owned();
    }
    if let Some(first) = own.first() {
        return first.filename.clone();
    }
    for message in forwarded {
        let content = message.content.trim();
        if !content.is_empty() {
            return content.to_owned();
        }
        if let Some(first) = message.attachments.first() {
            return first.filename.clone();
        }
    }
    "agy session".to_owned()
}

/// The backend prompt: the owner's own words lead, forwarded text and file content follow.
pub fn prompt(caption: &str, forwarded_text: &str, attachment_text: &str) -> String {
    [caption, forwarded_text, attachment_text]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_owned()
}

/// The "go read this file" line; names no tool, since each backend calls its own differently.
pub fn read_instruction(path: &Path) -> String {
    format!(
        "Read that entire file at the absolute path `{}` with your file-reading tool to process \
         the request. It is an uploaded attachment, not source code - do not edit or commit it.",
        path.display()
    )
}

/// The attachment half of the prompt: one block per upload, joined by blank lines. Uploads are
/// saved under `<session>/_attachments/` (stale ones swept first); with no session dir, or
/// when saving fails, text is still inlined.
pub async fn read_attachments(
    attachments: &[Attachment],
    session: Option<&Path>,
    download: &dyn Download,
) -> String {
    let dir = match session {
        Some(session) => {
            let dir = session.join(SUBDIR);
            blocking(move || prepare(dir)).await.flatten()
        }
        None => None,
    };
    tracing::info!(
        count = attachments.len(),
        saved = dir.is_some(),
        "attachments: read"
    );
    let mut budget = INLINE_TOTAL;
    let mut blocks = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        blocks.push(read_one(attachment, dir.as_deref(), download, &mut budget).await);
    }
    blocks.join("\n\n")
}

async fn read_one(
    attachment: &Attachment,
    dir: Option<&Path>,
    download: &dyn Download,
    budget: &mut usize,
) -> String {
    let name = attachment.filename.as_str();
    if attachment.size > BINARY_MAX {
        tracing::warn!(
            name,
            len = attachment.size,
            reason = "over size ceiling",
            "attachments: skipped"
        );
        return format!(
            "## Attachment: {name}\n(skipped — {} bytes exceeds the {BINARY_MAX}-byte ceiling)",
            attachment.size
        );
    }
    let data = match download.fetch(attachment).await {
        Ok(data) => data,
        Err(error) => {
            tracing::warn!(name, %error, "attachments: download failed");
            return format!("## Attachment: {name}\n(failed to read file: {error})");
        }
    };
    // An unknown type is decided by content: a clean UTF-8 decode is text after all.
    if is_binary(attachment) || (!is_text(attachment) && std::str::from_utf8(&data).is_err()) {
        let (dir, owned) = (dir.map(Path::to_path_buf), name.to_owned());
        return blocking(move || save_binary(dir.as_deref(), &owned, data))
            .await
            .unwrap_or_else(|| unsaved(name));
    }
    let text = String::from_utf8(data)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    let path = match dir {
        Some(dir) => {
            let (dir, owned, bytes) = (dir.to_path_buf(), name.to_owned(), text.clone());
            blocking(move || write_unique(&dir, &owned, bytes.as_bytes()))
                .await
                .flatten()
        }
        None => None,
    };
    text_block(name, &text, path.as_deref(), budget)
}

/// Runs file and CPU work (saves, image shrink, conversion) off the async workers.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    match tokio::task::spawn_blocking(work).await {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::error!(%error, "attachments: file work failed");
            None
        }
    }
}

fn is_text(attachment: &Attachment) -> bool {
    attachment
        .content_type
        .as_deref()
        .is_some_and(|kind| kind.starts_with("text/"))
        || ends_with_any(&attachment.filename, TEXT_EXTS)
}

fn is_binary(attachment: &Attachment) -> bool {
    attachment
        .content_type
        .as_deref()
        .is_some_and(|kind| kind.starts_with("image/"))
        || ends_with_any(&attachment.filename, BINARY_EXTS)
}

fn ends_with_any(filename: &str, extensions: &[&str]) -> bool {
    let lower = filename.to_lowercase();
    extensions
        .iter()
        .any(|extension| lower.ends_with(extension))
}

/// Inlined when it fits this file's ceiling and the message's remaining budget; otherwise
/// referenced by its saved path. Unsaved text is inlined up to the ceiling, the loss stated.
fn text_block(name: &str, text: &str, path: Option<&Path>, budget: &mut usize) -> String {
    let size = text.chars().count();
    let Some(path) = path else {
        let shown = size.min(INLINE_MAX);
        *budget = budget.saturating_sub(shown);
        let head: String = text.chars().take(shown).collect();
        let note = if shown == size {
            String::new()
        } else {
            format!(
                "\n[truncated: {} more characters could not be saved to disk]",
                size - shown
            )
        };
        return format!("## Attachment: {name}\n{head}{note}");
    };
    let shown = path.display();
    if size <= INLINE_MAX && size <= *budget {
        *budget -= size;
        return format!("## Attachment: {name} (saved to `{shown}`)\n{text}");
    }
    let reason = if size > INLINE_MAX {
        format!("is large ({size} characters)")
    } else {
        format!("would exceed this message's {INLINE_TOTAL}-character inline budget")
    };
    format!(
        "## Attachment: {name} (saved the full {size}-character text to `{shown}`)\n\
         This attachment's text {reason} and has been saved to file `{shown}`. {}",
        read_instruction(path)
    )
}

fn unsaved(name: &str) -> String {
    format!("## Attachment: {name}\n(failed to save file — could not pass it to the model)")
}

/// Shrinks, saves and (office/PDF) converts one non-text upload; the block names its path.
fn save_binary(dir: Option<&Path>, name: &str, data: Vec<u8>) -> String {
    let (data, note) = compress(data, name);
    let Some(path) = dir.and_then(|dir| write_unique(dir, name, &data)) else {
        tracing::warn!(
            name,
            reason = if dir.is_some() {
                "write failed"
            } else {
                "no session dir"
            },
            "attachments: binary not saved"
        );
        return unsaved(name);
    };
    if ends_with_any(name, CONVERTIBLE_EXTS)
        && let Some(converted) = convert(&data, name)
    {
        let mut markdown = path.clone().into_os_string();
        markdown.push(".md");
        let markdown = PathBuf::from(markdown);
        match fs::write(&markdown, converted) {
            Ok(()) => {
                return format!(
                    "## Attachment: {name}\nConverted to markdown and saved to `{}` (absolute \
                     path). {} (cheaper in tokens than the original file; the original is kept \
                     at `{}` in case the markdown conversion dropped some images/tables)",
                    markdown.display(),
                    read_instruction(&markdown),
                    path.display()
                );
            }
            Err(error) => {
                tracing::warn!(
                    name,
                    %error,
                    path = %markdown.display(),
                    "attachments: markdown not saved; passing original"
                );
            }
        }
    }
    let mut block = format!(
        "## Attachment: {name}\nSaved to `{}` (absolute path). {} (supports images/PDF/Excel/Word etc.)",
        path.display(),
        read_instruction(&path)
    );
    if let Some(note) = note {
        block.push_str("\n(");
        block.push_str(&note);
        block.push(')');
    }
    block
}

/// A converter panic (hostile file) passes the upload on raw instead of failing the message.
fn convert(data: &[u8], name: &str) -> Option<String> {
    panic::catch_unwind(|| markdown::convert(data, name)).unwrap_or_else(|_| {
        tracing::warn!(
            name,
            reason = "converter panicked",
            "attachments: markdown skipped"
        );
        None
    })
}

/// Re-encodes an image of at least [`COMPRESS_MIN`] bytes, scaled into
/// [`MAX_WIDTH`]x[`MAX_HEIGHT`]; keeps the upload when that is not smaller.
fn compress(data: Vec<u8>, name: &str) -> (Vec<u8>, Option<String>) {
    if data.len() < COMPRESS_MIN || !ends_with_any(name, IMAGE_EXTS) {
        return (data, None);
    }
    match panic::catch_unwind(|| reencode(&data)) {
        Ok(Ok(smaller)) if smaller.len() < data.len() => {
            let note = format!(
                "Reduced image from {} to {} bytes (quality {QUALITY}, resized to max \
                 {MAX_WIDTH}x{MAX_HEIGHT})",
                thousands(data.len()),
                thousands(smaller.len())
            );
            (smaller, Some(note))
        }
        Ok(Ok(_)) => (data, None),
        Ok(Err(error)) => {
            tracing::warn!(name, %error, "attachments: image compression skipped");
            (data, None)
        }
        Err(_) => {
            tracing::warn!(
                name,
                reason = "decoder panicked",
                "attachments: image compression skipped"
            );
            (data, None)
        }
    }
}

/// Same format as uploaded; JPEG at [`QUALITY`], PNG at best compression, WebP lossless (the
/// encoder has no lossy mode).
fn reencode(data: &[u8]) -> image::ImageResult<Vec<u8>> {
    let format = image::guess_format(data)?;
    let mut picture = image::load_from_memory_with_format(data, format)?;
    if picture.width() > MAX_WIDTH || picture.height() > MAX_HEIGHT {
        picture = picture.resize(MAX_WIDTH, MAX_HEIGHT, FilterType::Lanczos3);
    }
    let mut out = Cursor::new(Vec::new());
    match format {
        ImageFormat::Jpeg => {
            picture.write_with_encoder(JpegEncoder::new_with_quality(&mut out, QUALITY))?;
        }
        ImageFormat::Png => picture.write_with_encoder(PngEncoder::new_with_quality(
            &mut out,
            CompressionType::Best,
            PngFilter::Adaptive,
        ))?,
        ImageFormat::WebP => picture.write_with_encoder(WebPEncoder::new_lossless(&mut out))?,
        other => picture.write_to(&mut out, other)?,
    }
    Ok(out.into_inner())
}

/// `1152854` as `1,152,854`.
fn thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Creates the upload folder and sweeps it; `None` when it cannot be created (text is then
/// inlined, binaries reported unsaved).
fn prepare(dir: PathBuf) -> Option<PathBuf> {
    if let Err(error) = fs::create_dir_all(&dir) {
        tracing::warn!(%error, path = %dir.display(), "attachments: dir not created; inlining");
        return None;
    }
    sweep(&dir);
    Some(dir)
}

/// Deletes saved uploads older than [`STALE`]; best effort, a held file is left alone.
fn sweep(dir: &Path) {
    let Some(cutoff) = SystemTime::now().checked_sub(STALE) else {
        return;
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(%error, path = %dir.display(), "attachments: sweep skipped");
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let stale =
            fs::metadata(&path).and_then(|meta| Ok(meta.is_file() && meta.modified()? < cutoff));
        let removed = match stale {
            Ok(true) => fs::remove_file(&path),
            Ok(false) => continue,
            Err(error) => Err(error),
        };
        if let Err(error) = removed {
            tracing::debug!(%error, path = %path.display(), "attachments: stale file not swept");
        }
    }
}

/// Saves under the upload's safe name, `-2`, `-3`, … before the extension when taken; never
/// overwrites. The absolute path, or `None` when nothing could be written.
fn write_unique(dir: &Path, filename: &str, data: &[u8]) -> Option<PathBuf> {
    let name = safe_name(filename);
    let (stem, ext) = split_ext(&name);
    // ponytail: probes one name per open, O(collisions) per save; fine for a folder swept weekly.
    for counter in 1..=COLLISIONS_MAX {
        let candidate = if counter == 1 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem}-{counter}{ext}"))
        };
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists || candidate.is_dir() => {
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, name = filename, "attachments: save failed");
                return None;
            }
        };
        if let Err(error) = file.write_all(data) {
            tracing::warn!(%error, name = filename, "attachments: save failed");
            drop(file);
            if let Err(error) = fs::remove_file(&candidate) {
                tracing::warn!(
                    %error,
                    path = %candidate.display(),
                    "attachments: partial file left"
                );
            }
            return None;
        }
        return Some(std::path::absolute(&candidate).unwrap_or(candidate));
    }
    tracing::warn!(
        name = filename,
        reason = "no free name",
        "attachments: save failed"
    );
    None
}

/// One path-free component: the last segment after either separator, a drive prefix and
/// trailing dots/spaces dropped (Windows ignores them), characters Windows cannot store
/// replaced. A leading dot stays (`.gitignore` is a real name).
fn safe_name(filename: &str) -> String {
    // silent-ok: rsplit always yields one item; Option only by type
    let last = filename.rsplit(['\\', '/']).next().unwrap_or_default();
    let mut chars = last.chars();
    let last = match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => chars.as_str(),
        _ => last,
    };
    let name: String = last
        .trim()
        .trim_end_matches(['.', ' '])
        .chars()
        .map(|ch| {
            if ch.is_control() || "<>:\"|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    if name.is_empty() {
        FALLBACK_NAME.to_owned()
    } else {
        name
    }
}

/// The extension starts at the last dot, leading dots excluded.
fn split_ext(name: &str) -> (&str, &str) {
    let body = name.trim_start_matches('.');
    match body.rfind('.') {
        Some(dot) => name.split_at(name.len() - body.len() + dot),
        None => (name, ""),
    }
}
