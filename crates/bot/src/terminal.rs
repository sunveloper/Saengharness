//! `!terminal`: one ConPTY shell per thread behind a persistent pager card (docs/terminal.md).
//!
//! Flow: [`Terminal::handle`] opens a session (a thread first when the message is outside one),
//! posts one V2 card, then a reader thread feeds the shell output into a vt100 screen and a
//! render loop repaints the card through the [`EditQueue`] every `TERMINAL_UPDATE_INTERVAL_S`.
//! Thread messages are shell input while the session lives. No idle auto-kill: a session ends on
//! ✖, `!kill`, `!terminal kill`, the shell's own exit, a write failure, or the thread dying.

use common::config::keys;
use std::collections::HashMap;
use std::io::{self, Read};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use common::process::program::{Program, ProgramInputs};
use common::process::pty::{self, Pty};
use regex::Regex;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ActionRow, ButtonStyle, Container, Separator};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, UserMarker};

pub use common::process::pty::PtySpec;

use crate::cards::{PREFIX, text_display};
use crate::dispatch::{Incoming, bare_path, leaf};
use crate::out::edit_queue::EditQueue;
use crate::out::{DeleteButton, Edit, Message, MessageRef};
use crate::router::Click;
use crate::t;

/// The card's custom-id kind: `saengharness:terminal:<older|newer|live|close>`.
pub const KIND: &str = "terminal";

/// vt100 scrollback rows kept per session.
const SCROLLBACK: usize = 400;
/// Body bytes inside the code fence; the rest of the 2000-byte text display is the fence.
const BODY_BUDGET: usize = 1990;
/// Wait between the pasted text and its Enter, so the shell's line editor takes the paste first.
const ENTER_DELAY: Duration = Duration::from_millis(50);

fn off() -> &'static str {
    t!(
        th: "⛔ `!terminal` ถูกปิดอยู่ (ตั้ง `TERMINAL_ENABLED=1` เพื่อเปิด)",
        en: "⛔ `!terminal` is disabled (set `TERMINAL_ENABLED=1` to enable it)"
    )
}
fn no_owner() -> &'static str {
    t!(
        th: "⛔ `!terminal` ต้องตั้ง `DISCORD_OWNER_ID` ใน .env ก่อน เพราะคำสั่งนี้เท่ากับให้สิทธิ์รันคำสั่งบนเครื่องนี้",
        en: "⛔ `!terminal` needs `DISCORD_OWNER_ID` set in .env first, because this command grants permission to run commands on this machine"
    )
}
fn no_session() -> &'static str {
    t!(
        th: "ℹ️ ไม่มี terminal เปิดอยู่ใน thread นี้",
        en: "ℹ️ No terminal is open in this thread"
    )
}
fn killed() -> &'static str {
    t!(th: "🛑 ปิด terminal แล้ว", en: "🛑 Terminal closed")
}
fn by_user() -> &'static str {
    t!(th: "ปิดโดยผู้ใช้", en: "closed by the user")
}
fn shell_exited() -> &'static str {
    t!(th: "shell ปิดตัวเอง (exit)", en: "the shell exited by itself (exit)")
}
fn write_failed() -> &'static str {
    t!(th: "เขียนเข้า shell ไม่ได้", en: "could not write to the shell")
}
fn open_failed(error: &dyn std::fmt::Display) -> String {
    t!(
        th: format!("❌ เปิด terminal ไม่สำเร็จ: `{error}`"),
        en: format!("❌ Could not open the terminal: `{error}`")
    )
}
fn footer() -> &'static str {
    t!(
        th: "-# พิมพ์ข้อความใน thread นี้เพื่อส่งเข้า terminal · `!ctrl-c` · `!kill`",
        en: "-# Type in this thread to send it to the terminal · `!ctrl-c` · `!kill`"
    )
}
fn help() -> &'static str {
    t!(
        th: "🖥️ **!terminal** — เปิด shell บนเครื่องนี้ใน thread\n\
    `!terminal [path]` เปิด (ค่าเริ่มต้น `TERMINAL_DEFAULT_CWD` หรือ `C:\\`)\n\
    `!terminal kill` / `!kill` ปิด\n\
    `!terminal status` ดูสถานะ\n\
    `!terminal raw <text>` ส่งข้อความโดยไม่กด Enter\n\
    `!terminal <key>` ส่งปุ่ม: ctrl-c ctrl-d ctrl-z ctrl-l esc tab enter up down left right\n\
    ทางลัดใน thread: `!ctrl-c` `!up` `!down` `!left` `!right` `!enter`\n\
    ข้อความอื่นใน thread = พิมพ์เข้า shell แล้วกด Enter",
        en: "🖥️ **!terminal** — open a shell on this machine in a thread\n\
    `!terminal [path]` open (default `TERMINAL_DEFAULT_CWD` or `C:\\`)\n\
    `!terminal kill` / `!kill` close\n\
    `!terminal status` show the status\n\
    `!terminal raw <text>` send text without pressing Enter\n\
    `!terminal <key>` send a key: ctrl-c ctrl-d ctrl-z ctrl-l esc tab enter up down left right\n\
    Shortcuts in the thread: `!ctrl-c` `!up` `!down` `!left` `!right` `!enter`\n\
    Any other message in the thread is typed into the shell followed by Enter"
    )
}

/// `TERMINAL_*` settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    /// The folder a bare `!terminal` opens; empty = `C:\`.
    pub default_cwd: String,
    /// The shell exe; empty = pwsh, else Windows PowerShell.
    pub shell: String,
    pub update_interval: Duration,
    pub max_sessions: usize,
    pub rows: u16,
    pub cols: u16,
    /// Lines one older/newer press moves.
    pub view_lines: usize,
    /// Lines one card shows at most.
    pub view_max_lines: usize,
    pub paste_chunk_chars: usize,
    pub paste_chunk_delay: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            default_cwd: String::new(),
            shell: String::new(),
            update_interval: Duration::from_secs(1),
            max_sessions: 3,
            rows: 30,
            cols: 120,
            view_lines: 28,
            view_max_lines: 60,
            paste_chunk_chars: 512,
            paste_chunk_delay: Duration::from_millis(30),
        }
    }
}

impl Settings {
    pub fn from_settings(settings: &common::config::Settings) -> Self {
        let view_lines = settings.int(keys::TERMINAL_VIEW_LINES, 5, 60) as usize;
        Self {
            enabled: settings.bool(keys::TERMINAL_ENABLED),
            default_cwd: settings.str(keys::TERMINAL_DEFAULT_CWD),
            shell: settings.str(keys::TERMINAL_SHELL),
            update_interval: Duration::from_secs_f64(
                settings.float(keys::TERMINAL_UPDATE_INTERVAL_S, 1.0),
            ),
            max_sessions: settings.int(keys::TERMINAL_MAX_SESSIONS, 1, 20) as usize,
            rows: settings.int(keys::TERMINAL_ROWS, 10, 100) as u16,
            cols: settings.int(keys::TERMINAL_COLS, 40, 300) as u16,
            view_lines,
            view_max_lines: (settings.int(keys::TERMINAL_VIEW_MAX_LINES, 10, 200) as usize)
                .max(view_lines),
            paste_chunk_chars: settings.int(keys::TERMINAL_PASTE_CHUNK_CHARS, 64, 8192) as usize,
            paste_chunk_delay: Duration::from_secs_f64(
                settings.float(keys::TERMINAL_PASTE_CHUNK_DELAY_S, 0.0),
            ),
        }
    }
}

// ---- host width (spike S7) ----

/// A Thai combining mark: zero width in the terminal, one column in the ConPTY host.
pub fn is_thai_mark(cp: u32) -> bool {
    cp == 0x0E31 || (0x0E34..=0x0E3A).contains(&cp) || (0x0E47..=0x0E4E).contains(&cp)
}

/// Remaps each Thai mark in a UTF-8 stream to a one-column private-use char (U+E1xx), so the
/// vt100 grid counts columns like the ConPTY host; carries a split char to the next chunk.
#[derive(Debug, Default)]
pub struct HostWidth {
    carry: Vec<u8>,
}

impl HostWidth {
    pub fn feed(&mut self, input: &[u8]) -> Vec<u8> {
        let mut b = std::mem::take(&mut self.carry);
        b.extend_from_slice(input);
        let keep = match b.as_slice() {
            [.., 0xE0] => 1,
            [.., 0xE0, 0xB8 | 0xB9] => 2,
            _ => 0,
        };
        self.carry = b.split_off(b.len() - keep);
        let mut i = 0;
        while i + 2 < b.len() {
            if b[i] == 0xE0 && matches!(b[i + 1], 0xB8 | 0xB9) {
                let base = if b[i + 1] == 0xB8 { 0x0E00 } else { 0x0E40 };
                let cp = base + (b[i + 2] & 0x3F) as u32;
                if is_thai_mark(cp) {
                    b[i] = 0xEE;
                    b[i + 1] -= 0x34;
                }
                i += 3;
            } else {
                i += 1;
            }
        }
        b
    }
}

/// Undoes [`HostWidth`] on rendered text.
pub fn unmap(text: &str) -> String {
    text.chars()
        .map(|c| {
            let cp = c as u32;
            if (0xE100..0xE180).contains(&cp) && is_thai_mark(cp - 0xD300) {
                char::from_u32(cp - 0xD300).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

// ---- card render ----

/// Joins whole lines from the tail (or the head) while they fit `budget` bytes (a line costs
/// its length + 1) and `max_lines`; a first line too long alone is cut to `budget - 1`.
pub fn pack_lines(lines: &[String], budget: usize, keep_tail: bool, max_lines: usize) -> String {
    let ordered: Box<dyn Iterator<Item = &String>> = if keep_tail {
        Box::new(lines.iter().rev())
    } else {
        Box::new(lines.iter())
    };
    let mut picked: Vec<&str> = Vec::new();
    let mut used = 0;
    for line in ordered {
        if picked.len() >= max_lines {
            break;
        }
        let cost = line.len() + 1;
        if used + cost > budget {
            if picked.is_empty() {
                picked.push(cut(line, budget.saturating_sub(1)));
            }
            break;
        }
        used += cost;
        picked.push(line);
    }
    if keep_tail {
        picked.reverse();
    }
    picked.join("\n")
}

fn cut(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// One card's texts and colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardParts {
    pub header: String,
    pub body: String,
    pub footer: String,
    pub accent: u32,
}

/// The card for `lines` (right-trimmed here): live shows the tail, `top` shows from that line
/// down, `closed` is the reason the session ended.
pub fn card_parts(
    shell: &str,
    cwd: &str,
    lines: &[String],
    top: Option<usize>,
    closed: Option<&str>,
    max_lines: usize,
) -> CardParts {
    let mut lines: Vec<String> = lines.iter().map(|l| l.trim_end().to_owned()).collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let mut header = format!("🖥️ `{shell}` @ `{cwd}` — ");
    let accent = match closed {
        Some(reason) => {
            header.push_str(&t!(
                th: format!("🔴 ปิดแล้ว — {reason}"),
                en: format!("🔴 Closed — {reason}")
            ));
            0xE74C3C
        }
        None => {
            header.push_str(t!(th: "🟢 กำลังทำงาน", en: "🟢 Running"));
            if top.is_some() {
                header.push_str(t!(th: " · 📜 ดูย้อนหลัง", en: " · 📜 Scrollback"));
                0xF0B232
            } else {
                0x2ECC71
            }
        }
    };
    let body = match top {
        Some(top) if closed.is_none() => pack_lines(
            &lines[top.min(lines.len())..],
            BODY_BUDGET,
            false,
            max_lines,
        ),
        _ => pack_lines(&lines, BODY_BUDGET, true, max_lines),
    };
    let body = if body.is_empty() {
        "(no output yet)".to_owned()
    } else {
        body
    };
    CardParts {
        header,
        body: format!("```\n{body}\n```"),
        footer: footer().to_owned(),
        accent,
    }
}

/// The scroll position after `action`; `None` = live (the tail).
pub fn scroll(action: &str, top: Option<usize>, total: usize, page: usize) -> Option<usize> {
    let live_top = total.saturating_sub(page);
    match action {
        "older" => Some(top.unwrap_or(live_top).saturating_sub(page)),
        "newer" => top.and_then(|top| (top + page < live_top).then_some(top + page)),
        _ => None,
    }
}

fn button(
    action: &str,
    label: &str,
    emoji: Option<&str>,
    style: ButtonStyle,
    off: bool,
) -> Component {
    crate::components::button(format!("{PREFIX}{KIND}:{action}"), label, emoji, style, off)
}

fn components(parts: &CardParts, closed: bool) -> Vec<Component> {
    let row = vec![
        button(
            "older",
            t!(th: "ก่อนหน้า", en: "Previous"),
            Some("⬆️"),
            ButtonStyle::Secondary,
            closed,
        ),
        button(
            "newer",
            t!(th: "ถัดไป", en: "Next"),
            Some("⬇️"),
            ButtonStyle::Secondary,
            closed,
        ),
        button(
            "live",
            t!(th: "ล่าสุด", en: "Latest"),
            Some("⏬"),
            ButtonStyle::Primary,
            closed,
        ),
        button("close", "✖", None, ButtonStyle::Danger, closed),
    ];
    vec![Component::Container(Container {
        id: None,
        accent_color: Some(Some(parts.accent)),
        spoiler: None,
        components: vec![
            text_display(&parts.header),
            text_display(&parts.body),
            Component::ActionRow(ActionRow {
                id: None,
                components: row,
            }),
            Component::Separator(Separator {
                id: None,
                divider: Some(true),
                spacing: None,
            }),
            text_display(&parts.footer),
        ],
    })]
}

fn card_edit(parts: &CardParts, closed: bool) -> Edit {
    Edit {
        components: Some(components(parts, closed)),
        v2: true,
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}

// ---- input helpers ----

/// Pasted text as typed keys: line breaks become CR, trailing ones dropped (Enter is separate).
pub fn paste_payload(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim_end_matches('\n')
        .replace('\n', "\r")
}

static FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^```[a-zA-Z0-9_+-]*\n?|\n?```$").expect("fence regex"));

/// A message's text without its surrounding code fence.
pub fn strip_fences(text: &str) -> String {
    FENCE.replace_all(text.trim(), "").into_owned()
}

/// `[Terminal] <folder leaf>`, whitespace collapsed, at most 100 chars.
pub fn thread_title(path: &str) -> String {
    let name = leaf(path).split_whitespace().collect::<Vec<_>>().join(" ");
    let title = format!("[Terminal] {name}");
    if title.chars().count() > 100 {
        format!("{}...", title.chars().take(97).collect::<String>())
    } else {
        title
    }
}

/// The bytes a key name sends.
fn key(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "ctrl-c" => b"\x03",
        "ctrl-d" => b"\x04",
        "ctrl-z" => b"\x1a",
        "ctrl-l" => b"\x0c",
        "esc" => b"\x1b",
        "tab" => b"\t",
        "enter" => b"\r",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "left" => b"\x1b[D",
        "right" => b"\x1b[C",
        _ => return None,
    })
}

/// In-session shortcuts: `!ctrl-c`, `!up`, ... (the message is deleted after).
const ALIASES: [&str; 6] = ["ctrl-c", "up", "down", "left", "right", "enter"];

// ---- shells ----

/// A running shell, as the session sees it.
pub trait Shell: Send {
    /// The shell exited by itself.
    fn exited(&mut self) -> bool;
    /// Bounded teardown; runs on a blocking thread.
    fn close(self: Box<Self>);
}

/// What a [`Spawner`] hands back.
pub struct Spawned {
    pub control: Box<dyn Shell>,
    pub writer: Writer,
    pub reader: Box<dyn Read + Send>,
}

/// Starts one shell; tests swap in a fake.
pub type Spawner = Arc<dyn Fn(&PtySpec) -> io::Result<Spawned> + Send + Sync>;

struct PtyShell(Pty);

impl Shell for PtyShell {
    fn exited(&mut self) -> bool {
        self.0.exited()
    }
    fn close(self: Box<Self>) {
        self.0.close();
    }
}

/// The real ConPTY spawner ([`pty::spawn`]).
pub fn real_spawner() -> Spawner {
    Arc::new(|spec: &PtySpec| {
        let (pty, reader) = pty::spawn(spec)?;
        let writer = pty.writer();
        Ok(Spawned {
            control: Box::new(PtyShell(pty)),
            writer,
            reader,
        })
    })
}

// ---- sessions ----

/// Collects the DSR (`ESC[6n`) replies the screen owes the shell.
#[derive(Default)]
struct Dsr {
    replies: Vec<Vec<u8>>,
}

impl vt100::Callbacks for Dsr {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if c == 'n' && i1.is_none() && params.first().is_some_and(|p| p.first() == Some(&6)) {
            let (row, col) = screen.cursor_position();
            self.replies
                .push(format!("\x1b[{};{}R", row + 1, col + 1).into_bytes());
        }
    }
}

/// One ordered write to the shell, done by the session's writer thread.
enum Op {
    Bytes(Vec<u8>),
    Sleep(Duration),
}

pub type Writer = Arc<dyn Fn(&[u8]) -> io::Result<()> + Send + Sync>;

struct Session {
    parser: vt100::Parser<Dsr>,
    width: HostWidth,
    writer: Writer,
    ops: mpsc::Sender<Op>,
    broken: Arc<AtomicBool>,
    shell: Option<Box<dyn Shell>>,
    card: MessageRef,
    top: Option<usize>,
    /// The last painted header + body; an equal render queues no edit.
    last: String,
    cwd: String,
    name: String,
}

/// Every line the screen holds, oldest first: scrollback then the visible rows.
fn history(parser: &mut vt100::Parser<Dsr>) -> Vec<String> {
    let screen = parser.screen_mut();
    let (rows, cols) = screen.size();
    let (rows, cols) = (rows.get() as usize, cols.get());

    let len = screen.scrollback_len();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < len {
        screen.set_scrollback(len - pos);
        let take = rows.min(len - pos);
        out.extend(screen.rows(0, cols).take(take));
        pos += take;
    }
    screen.set_scrollback(0);
    out.extend(screen.rows(0, cols));
    let mut out: Vec<String> = out.iter().map(|l| unmap(l.trim_end())).collect();
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

fn writer_thread(writer: Writer, broken: Arc<AtomicBool>) -> mpsc::Sender<Op> {
    let (tx, rx) = mpsc::channel::<Op>();
    std::thread::spawn(move || {
        for op in rx {
            match op {
                Op::Sleep(wait) => std::thread::sleep(wait),
                Op::Bytes(bytes) => {
                    if let Err(error) = writer(&bytes) {
                        tracing::warn!(%error, "terminal: shell write failed");
                        broken.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }
        }
    });
    tx
}

struct Inner {
    queue: EditQueue,
    owner: Option<Id<UserMarker>>,
    settings: Settings,
    spawner: Mutex<Spawner>,
    sessions: Mutex<HashMap<u64, Session>>,
}

/// Every `!terminal` session; cheap to clone.
#[derive(Clone)]
pub struct Terminal(Arc<Inner>);

impl Terminal {
    pub fn new(
        queue: EditQueue,
        owner: Option<Id<UserMarker>>,
        settings: Settings,
        spawner: Spawner,
    ) -> Self {
        Self(Arc::new(Inner {
            queue,
            owner,
            settings,
            spawner: Mutex::new(spawner),
            sessions: Mutex::new(HashMap::new()),
        }))
    }

    pub fn set_spawner(&self, spawner: Spawner) {
        *self
            .0
            .spawner
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = spawner;
    }

    pub fn queue(&self) -> &EditQueue {
        &self.0.queue
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<u64, Session>> {
        self.0
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Open sessions (idle restart waits on none).
    pub fn count(&self) -> usize {
        self.sessions().len()
    }

    pub fn has(&self, channel: u64) -> bool {
        self.sessions().contains_key(&channel)
    }

    async fn say(&self, channel: Id<ChannelMarker>, text: &str) {
        let message = Message {
            content: text.to_owned(),
            ..Message::default()
        };
        if let Err(error) = self.0.queue.out().send(channel, &message).await {
            tracing::warn!(%error, channel = channel.get(), "terminal: reply failed");
        }
    }

    /// `!terminal ...` anywhere, and any message in a session's thread. False = not ours.
    pub async fn handle(&self, message: &Incoming) -> bool {
        let text = message.content.trim();
        let low = text.to_lowercase();
        let channel = message.channel.get();
        if low.starts_with("!terminal") {
            // silent-ok: bare !terminal has no argument; Option miss gives empty arg
            self.command(message, text.get(9..).unwrap_or_default().trim())
                .await;
            return true;
        }
        if !self.has(channel) {
            return false;
        }
        if ["!ls", "!explorer"]
            .iter()
            .any(|name| low == *name || low.starts_with(&format!("{name} ")))
        {
            return false;
        }
        if low == "!kill" {
            tracing::info!(channel, "terminal: kill");
            self.close(channel, by_user()).await;
            self.say(message.channel, killed()).await;
            return true;
        }
        if let Some(name) = low.strip_prefix('!')
            && ALIASES.contains(&name)
        {
            tracing::info!(channel, key = name, "terminal: key alias");
            self.write(message.channel, key(name).unwrap_or_default().to_vec())
                .await;
            let target = MessageRef {
                channel: message.channel,
                message: message.id,
            };
            if let Err(error) = self.0.queue.out().delete(target).await {
                tracing::debug!(%error, "terminal: alias delete failed");
            }
            return true;
        }
        let payload = paste_payload(&strip_fences(&message.content));
        tracing::info!(channel, len = payload.len(), "terminal: input");
        let chars: Vec<char> = payload.chars().collect();
        let mut ops = Vec::new();
        for (i, chunk) in chars
            .chunks(self.0.settings.paste_chunk_chars.max(1))
            .enumerate()
        {
            if i > 0 {
                ops.push(Op::Sleep(self.0.settings.paste_chunk_delay));
            }
            ops.push(Op::Bytes(chunk.iter().collect::<String>().into_bytes()));
        }
        ops.push(Op::Sleep(ENTER_DELAY));
        ops.push(Op::Bytes(b"\r".to_vec()));
        self.send_ops(message.channel, ops).await;
        true
    }

    async fn write(&self, channel: Id<ChannelMarker>, bytes: Vec<u8>) {
        self.send_ops(channel, vec![Op::Bytes(bytes)]).await;
    }

    /// Queues `ops` on the session's writer thread; a dead one closes the session.
    async fn send_ops(&self, channel: Id<ChannelMarker>, ops: Vec<Op>) {
        let sent = {
            let sessions = self.sessions();
            let Some(session) = sessions.get(&channel.get()) else {
                return;
            };
            !session.broken.load(Ordering::SeqCst)
                && ops.into_iter().all(|op| session.ops.send(op).is_ok())
        };
        if !sent {
            tracing::warn!(channel = channel.get(), "terminal: writer gone; closing");
            self.close(channel.get(), write_failed()).await;
            self.say(
                channel,
                t!(th: "❌ terminal ปิดไปแล้ว", en: "❌ The terminal has already closed"),
            )
            .await;
        }
    }

    async fn command(&self, message: &Incoming, arg: &str) {
        let channel = message.channel;
        let id = channel.get();
        let low = arg.to_lowercase();
        if !self.0.settings.enabled {
            tracing::info!(channel = id, outcome = "disabled", "cmd: terminal");
            return self.say(channel, off()).await;
        }
        if self.0.owner.is_none() {
            tracing::warn!(channel = id, outcome = "no owner", "cmd: terminal");
            return self.say(channel, no_owner()).await;
        }
        if matches!(low.as_str(), "kill" | "exit" | "stop" | "off" | "close") {
            let closed = self.close(id, by_user()).await;
            tracing::info!(channel = id, closed, "cmd: terminal kill");
            return self
                .say(channel, if closed { killed() } else { no_session() })
                .await;
        }
        if matches!(low.as_str(), "help" | "?") {
            return self.say(channel, help()).await;
        }
        let keyed = key(&low);
        let raw = low.starts_with("raw ");
        let cwd = self.sessions().get(&id).map(|s| s.cwd.clone());
        if let Some(cwd) = cwd {
            if let Some(bytes) = keyed {
                tracing::info!(channel = id, key = %low, "cmd: terminal key");
                return self.write(channel, bytes.to_vec()).await;
            }
            if raw {
                tracing::info!(channel = id, "cmd: terminal raw");
                return self
                    .write(
                        channel,
                        // silent-ok: arg shorter than 4 bytes is an Option miss; empty bytes are written
                        arg.get(4..).unwrap_or_default().as_bytes().to_vec(),
                    )
                    .await;
            }
            return self
                .say(
                    channel,
                    &t!(
                        th: format!("ℹ️ terminal เปิดอยู่แล้วใน thread นี้ (`{cwd}`)"),
                        en: format!("ℹ️ A terminal is already open in this thread (`{cwd}`)")
                    ),
                )
                .await;
        }
        if keyed.is_some() || raw || low == "status" {
            return self.say(channel, no_session()).await;
        }
        let max = self.0.settings.max_sessions;
        if self.count() >= max {
            tracing::warn!(channel = id, max, outcome = "max sessions", "cmd: terminal");
            return self
                .say(
                    channel,
                    &t!(
                        th: format!(
                            "⛔ เปิด terminal ได้สูงสุด {max} session พร้อมกัน (ปิดอันเก่าด้วย `!terminal kill`)"
                        ),
                        en: format!(
                            "⛔ At most {max} terminal session(s) can be open at once (close an old one with `!terminal kill`)"
                        )
                    ),
                )
                .await;
        }
        match resolve_cwd(arg, &self.0.settings.default_cwd) {
            Ok(cwd) => self.open(message, cwd).await,
            Err(candidate) => {
                tracing::info!(channel = id, outcome = "no folder", "cmd: terminal");
                self.say(
                    channel,
                    &t!(
                        th: format!("❌ ไม่พบโฟลเดอร์: `{candidate}`"),
                        en: format!("❌ Folder not found: `{candidate}`")
                    ),
                )
                .await
            }
        }
    }

    fn shell_exe(&self) -> PathBuf {
        if !self.0.settings.shell.is_empty() {
            return PathBuf::from(&self.0.settings.shell);
        }
        Program::TerminalShell
            .resolve(&ProgramInputs::default())
            .map(|resolved| resolved.exe)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "terminal: shell lookup failed; using powershell.exe");
                PathBuf::from("powershell.exe")
            })
    }

    async fn open(&self, message: &Incoming, cwd: PathBuf) {
        let out = self.0.queue.out();
        let cwd_text = cwd.display().to_string();
        let thread = if message.parent.is_some() {
            message.channel
        } else {
            let target = MessageRef {
                channel: message.channel,
                message: message.id,
            };
            match out
                .create_thread_from_message(target, &thread_title(&cwd_text))
                .await
            {
                Ok(thread) => thread,
                Err(error) => {
                    tracing::error!(%error, "terminal: thread create failed");
                    return self
                        .say(
                            message.channel,
                            &t!(
                                th: format!("❌ สร้าง thread ไม่สำเร็จ: `{error}`"),
                                en: format!("❌ Could not create the thread: `{error}`")
                            ),
                        )
                        .await;
                }
            }
        };
        let settings = &self.0.settings;
        let exe = self.shell_exe();
        let name = exe
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| exe.display().to_string());
        let spec = PtySpec {
            exe,
            args: Vec::new(),
            cwd: cwd.clone(),
            rows: settings.rows,
            cols: settings.cols,
            env: vec![("POWERSHELL_UPDATECHECK".to_owned(), "Off".to_owned())],
        };
        let spawner = self
            .0
            .spawner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let spawned = tokio::task::spawn_blocking(move || spawner(&spec))
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error.to_string())));
        let spawned = match spawned {
            Ok(spawned) => spawned,
            Err(error) => {
                tracing::error!(%error, "terminal: shell spawn failed");
                return self.say(thread, &open_failed(&error)).await;
            }
        };
        let parts = card_parts(&name, &cwd_text, &[], None, None, settings.view_max_lines);
        let card = Message {
            components: components(&parts, false),
            v2: true,
            delete_button: DeleteButton::Never,
            ..Message::default()
        };
        let card = match out.send(thread, &card).await {
            Ok(id) => MessageRef {
                channel: thread,
                message: id,
            },
            Err(error) => {
                tracing::error!(%error, "terminal: card send failed; closing the shell");
                let control = spawned.control;
                tokio::task::spawn_blocking(move || control.close());
                return self.say(thread, &open_failed(&error)).await;
            }
        };
        let rows = NonZeroU16::new(settings.rows).unwrap_or(NonZeroU16::MIN);
        let cols = NonZeroU16::new(settings.cols).unwrap_or(NonZeroU16::MIN);
        let broken = Arc::new(AtomicBool::new(false));
        let session = Session {
            parser: vt100::Parser::new_with_callbacks(rows, cols, SCROLLBACK, Dsr::default()),
            width: HostWidth::default(),
            ops: writer_thread(spawned.writer.clone(), broken.clone()),
            writer: spawned.writer,
            broken,
            shell: Some(spawned.control),
            card,
            top: None,
            last: format!("{}\n{}", parts.header, parts.body),
            cwd: cwd_text.clone(),
            name: name.clone(),
        };
        let id = thread.get();
        self.sessions().insert(id, session);
        tracing::info!(channel = id, cwd = %cwd_text, shell = %name, "terminal: session opened");
        let reader_term = self.clone();
        let mut reader = spawned.reader;
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if !reader_term.feed(thread, &buf[..n]) {
                            break;
                        }
                    }
                    Err(error) => {
                        tracing::debug!(%error, "terminal: reader stopped");
                        break;
                    }
                }
            }
        });
        let loop_term = self.clone();
        let interval = settings.update_interval;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                if !loop_term.has(id) {
                    break;
                }
                loop_term.refresh(thread);
                loop_term.tick(id).await;
            }
        });
    }

    /// Shell output into the session's screen; answers a DSR query. False = no session.
    pub fn feed(&self, channel: Id<ChannelMarker>, bytes: &[u8]) -> bool {
        let (writer, replies) = {
            let mut sessions = self.sessions();
            let Some(session) = sessions.get_mut(&channel.get()) else {
                return false;
            };
            let mapped = session.width.feed(bytes);
            session.parser.process(&mapped);
            let replies = std::mem::take(&mut session.parser.callbacks_mut().replies);
            (session.writer.clone(), replies)
        };
        for reply in replies {
            if let Err(error) = writer(&reply) {
                tracing::warn!(%error, "terminal: DSR reply failed");
            }
        }
        true
    }

    /// Queues a repaint when the card changed; false when it did not (or no session).
    pub fn refresh(&self, channel: Id<ChannelMarker>) -> bool {
        let max_lines = self.0.settings.view_max_lines;
        let (card, parts) = {
            let mut sessions = self.sessions();
            let Some(session) = sessions.get_mut(&channel.get()) else {
                return false;
            };
            let lines = history(&mut session.parser);
            let parts = card_parts(
                &session.name,
                &session.cwd,
                &lines,
                session.top,
                None,
                max_lines,
            );
            let signature = format!("{}\n{}", parts.header, parts.body);
            if signature == session.last {
                return false;
            }
            session.last = signature;
            (session.card, parts)
        };
        self.0.queue.queue_edit(card, card_edit(&parts, false));
        true
    }

    /// Closes the session if the shell exited or a write failed; true when it did.
    pub async fn tick(&self, channel: u64) -> bool {
        let (exited, broken) = {
            let mut sessions = self.sessions();
            let Some(session) = sessions.get_mut(&channel) else {
                return false;
            };
            let exited = session.shell.as_mut().is_some_and(|shell| shell.exited());
            (exited, session.broken.load(Ordering::SeqCst))
        };
        if exited {
            tracing::info!(channel, "terminal: shell exited");
            return self.close(channel, shell_exited()).await;
        }
        if broken {
            return self.close(channel, write_failed()).await;
        }
        false
    }

    /// Ends the session: one final red card, buttons off, the shell torn down off-thread.
    pub async fn close(&self, channel: u64, reason: &str) -> bool {
        let Some(mut session) = self.sessions().remove(&channel) else {
            return false;
        };
        let lines = history(&mut session.parser);
        let parts = card_parts(
            &session.name,
            &session.cwd,
            &lines,
            None,
            Some(reason),
            self.0.settings.view_max_lines,
        );
        let card = session.card;
        self.0.queue.close(card.message);
        if let Some(shell) = session.shell.take() {
            tokio::task::spawn_blocking(move || shell.close());
        }
        drop(session);
        tracing::info!(channel, reason, "terminal: session closed");
        self.0.queue.flush_edit(card, card_edit(&parts, true)).await;
        true
    }

    /// A pager button: older / newer / live repaint, ✖ closes.
    pub async fn click(&self, mut click: Click) {
        let action = click
            .custom_id
            .strip_prefix(&format!("{PREFIX}{KIND}:"))
            // silent-ok: click id of another prefix is a normal non-match; empty action is ignored
            .unwrap_or_default()
            .to_owned();
        let channel = click
            .channel
            .or(click.interaction.message.map(|m| m.channel))
            .map(Id::get)
            .unwrap_or_default();
        tracing::info!(channel, action = %action, "terminal: click");
        let out = self.0.queue.out().clone();
        if action == "close" {
            if let Err(error) = out.defer_update(&click.interaction).await {
                tracing::warn!(%error, "terminal: defer failed");
            }
            if !self.close(channel, by_user()).await {
                tracing::warn!(
                    channel,
                    reason = "no session",
                    "terminal: close click ignored"
                );
            }
            return;
        }
        let page = self.0.settings.view_lines;
        let max_lines = self.0.settings.view_max_lines;
        let edit = {
            let mut sessions = self.sessions();
            sessions.get_mut(&channel).map(|session| {
                let lines = history(&mut session.parser);
                session.top = scroll(&action, session.top, lines.len(), page);
                let parts = card_parts(
                    &session.name,
                    &session.cwd,
                    &lines,
                    session.top,
                    None,
                    max_lines,
                );
                session.last = format!("{}\n{}", parts.header, parts.body);
                card_edit(&parts, false)
            })
        };
        match edit {
            Some(edit) => {
                self.0
                    .queue
                    .respond_edit(&mut click.interaction, edit)
                    .await
            }
            None => {
                tracing::warn!(channel, reason = "no session", "terminal: click acked only");
                if let Err(error) = out.defer_update(&click.interaction).await {
                    tracing::warn!(%error, "terminal: defer failed");
                }
            }
        }
    }
}

/// The folder `arg` names (else the default, else `C:\`); `Err` = the candidate is no folder.
fn resolve_cwd(arg: &str, default: &str) -> Result<PathBuf, String> {
    let candidate = if arg.is_empty() {
        if default.is_empty() { r"C:\" } else { default }.to_owned()
    } else {
        bare_path(arg)
            .unwrap_or_else(|| arg.trim_matches(['"', '\'', '`']))
            .to_owned()
    };
    let path = Path::new(&candidate);
    if !path.is_dir() {
        return Err(candidate);
    }
    Ok(std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()))
}
