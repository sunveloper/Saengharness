//! `!terminal`: host-width remap, card render, scroll, the edit-queue burst, close, commands,
//! dead threads (docs/terminal.md).

use crate::fake;

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bot::dispatch::Incoming;
use bot::lifecycle::{BootSettings, Bot, Spawn};
use bot::terminal::{
    self, HostWidth, Settings, Shell, Spawned, Spawner, Terminal, card_parts, pack_lines,
    paste_payload, scroll, strip_fences, thread_title, unmap,
};
use common::config;
use fake::Fake;
use serde_json::json;
use twilight_gateway::Event;
use twilight_model::channel::message::Component;
use twilight_model::gateway::payload::incoming::{ThreadDelete, ThreadUpdate};
use twilight_model::id::Id;

const OWNER: u64 = 42;
const THREAD: u64 = 700;

// ---- host-width remap (spike S7) ----

#[test]
fn host_width_round_trips_at_every_split() {
    let text = "สวัสดี ที่นี่ กี่ปี ผู้ใหญ่ น้ำ";
    let bytes = text.as_bytes();
    for split in 0..=bytes.len() {
        let mut width = HostWidth::default();
        let mut out = width.feed(&bytes[..split]);
        out.extend(width.feed(&bytes[split..]));
        let mapped = String::from_utf8(out).expect("valid UTF-8 at split {split}");
        assert!(
            !mapped.chars().any(|c| terminal::is_thai_mark(c as u32)),
            "a zero-width mark survived at split {split}: {mapped:?}"
        );
        assert_eq!(unmap(&mapped), text, "split {split}");
    }
}

#[test]
fn non_marks_untouched() {
    let text = "ping -t 127.0.0.1 กขค abc \u{E161}";
    let mut width = HostWidth::default();
    let out = String::from_utf8(width.feed(text.as_bytes())).unwrap();
    assert_eq!(out, text);
    assert_eq!(unmap("abc กขค"), "abc กขค");
}

// ---- card render ----

fn lines(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|t| t.to_string()).collect()
}

#[test]
fn pack_lines_keeps_the_tail_within_budget() {
    let all = lines(&["aaaa", "bbbb", "cccc"]);
    assert_eq!(pack_lines(&all, 10, true, 60), "bbbb\ncccc");
    assert_eq!(pack_lines(&all, 10, false, 60), "aaaa\nbbbb");
    assert_eq!(pack_lines(&all, 100, true, 2), "bbbb\ncccc");
    assert_eq!(pack_lines(&lines(&["abcdefghij"]), 5, true, 60), "abcd");
}

#[test]
fn card_parts_live_scrolled_and_closed() {
    let all: Vec<String> = (0..100).map(|i| format!("line {i}  ")).collect();
    let live = card_parts("pwsh.exe", r"C:\x", &all, None, None, 60);
    assert!(live.header.contains("🟢 กำลังทำงาน"), "{}", live.header);
    assert!(live.header.starts_with("🖥️ `pwsh.exe` @ `C:\\x`"));
    assert!(
        live.body.contains("line 99\n```"),
        "tail shown: {}",
        live.body
    );
    assert!(!live.body.contains("line 99  "), "lines are right-trimmed");
    assert_eq!(live.accent, 0x2ECC71);
    let scrolled = card_parts("pwsh.exe", r"C:\x", &all, Some(0), None, 60);
    assert!(scrolled.header.contains("📜 ดูย้อนหลัง"));
    assert!(
        scrolled.body.starts_with("```\nline 0\n"),
        "{}",
        scrolled.body
    );
    assert_eq!(scrolled.accent, 0xF0B232);
    let empty = card_parts("pwsh.exe", r"C:\x", &[], None, None, 60);
    assert!(empty.body.contains("(no output yet)"));
    assert!(empty.footer.contains("`!ctrl-c`"));
}

#[test]
fn scroll_pages_older_newer_and_back_to_live() {
    // 100 lines, page 28: older from live starts at 72 and steps up one page.
    assert_eq!(scroll("older", None, 100, 28), Some(44));
    assert_eq!(scroll("older", Some(10), 100, 28), Some(0));
    assert_eq!(scroll("newer", Some(0), 100, 28), Some(28));
    assert_eq!(
        scroll("newer", Some(44), 100, 28),
        None,
        "reaching the live page goes live"
    );
    assert_eq!(scroll("newer", None, 100, 28), None);
    assert_eq!(scroll("live", Some(3), 100, 28), None);
}

#[test]
fn input_helpers() {
    assert_eq!(paste_payload("a\r\nb\rc\n\n"), "a\rb\rc");
    assert_eq!(strip_fences("```bash\nls -la\n```"), "ls -la");
    assert_eq!(strip_fences("plain"), "plain");
    assert_eq!(thread_title(r"C:\work\my   repo\"), "[Terminal] my repo");
    assert_eq!(thread_title(r"C:\"), "[Terminal] C:");
    let long = format!(r"C:\{}", "x".repeat(150));
    assert_eq!(
        thread_title(&long),
        format!("[Terminal] {}...", "x".repeat(86))
    );
}

// ---- sessions behind a fake shell ----

#[derive(Clone, Default)]
struct Rig {
    written: Arc<Mutex<Vec<u8>>>,
    closed: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
}

struct FakeShell(Rig);

impl Shell for FakeShell {
    fn exited(&mut self) -> bool {
        self.0.exited.load(Ordering::SeqCst)
    }
    fn close(self: Box<Self>) {
        self.0.closed.store(true, Ordering::SeqCst);
    }
}

impl Rig {
    fn spawner(&self) -> Spawner {
        let rig = self.clone();
        Arc::new(move |_spec| {
            let written = rig.written.clone();
            Ok(Spawned {
                control: Box::new(FakeShell(rig.clone())),
                writer: Arc::new(move |bytes: &[u8]| {
                    written.lock().unwrap().extend_from_slice(bytes);
                    Ok(())
                }),
                reader: Box::new(io::empty()),
            })
        })
    }

    fn written(&self) -> String {
        String::from_utf8_lossy(&self.written.lock().unwrap()).into_owned()
    }
}

fn incoming(channel: u64, parent: Option<u64>, content: &str) -> Incoming {
    Incoming {
        id: Id::new(900),
        channel: Id::new(channel),
        parent: parent.map(Id::new),
        author: Id::new(OWNER),
        own: false,
        content: content.to_owned(),
        material: false,
        title: None,
    }
}

fn terminal(fake: &Arc<Fake>, settings: Settings, rig: &Rig) -> Terminal {
    Terminal::new(
        fake::new_queue(fake),
        Some(Id::new(OWNER)),
        settings,
        rig.spawner(),
    )
}

/// Every text display in V2 components, joined.
fn texts(components: &[Component]) -> String {
    let mut out = Vec::new();
    for component in components {
        match component {
            Component::Container(c) => out.push(texts(&c.components)),
            Component::TextDisplay(t) => out.push(t.content.clone()),
            _ => {}
        }
    }
    out.join("\n")
}

/// (custom id, disabled) of every button in V2 components.
fn buttons(components: &[Component]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for component in components {
        match component {
            Component::Container(c) => out.extend(buttons(&c.components)),
            Component::ActionRow(row) => out.extend(buttons(&row.components)),
            Component::Button(b) => out.push((b.custom_id.clone().unwrap_or_default(), b.disabled)),
            _ => {}
        }
    }
    out
}

async fn opened(fake: &Arc<Fake>, rig: &Rig) -> (tempfile::TempDir, Terminal) {
    let dir = tempfile::tempdir().unwrap();
    let term = terminal(fake, Settings::default(), rig);
    let command = format!("!terminal {}", dir.path().display());
    assert!(term.handle(&incoming(THREAD, Some(7), &command)).await);
    assert_eq!(term.count(), 1, "sent: {:?}", fake.lock().sent_contents());
    (dir, term)
}

#[tokio::test]
async fn open_posts_one_card_with_the_pager_and_no_global_delete() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let (_dir, _term) = opened(&fake, &rig).await;
    let state = fake.lock();
    assert_eq!(state.sent.len(), 1);
    let (channel, card) = &state.sent[0];
    assert_eq!(*channel, THREAD);
    assert!(card.v2);
    let ids: Vec<String> = buttons(&card.components).into_iter().map(|b| b.0).collect();
    assert_eq!(
        ids,
        [
            "saengharness:terminal:older",
            "saengharness:terminal:newer",
            "saengharness:terminal:live",
            "saengharness:terminal:close"
        ]
    );
    assert!(texts(&card.components).contains("(no output yet)"));
}

#[tokio::test]
async fn burst_of_dirty_refreshes_lands_one_edit() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let (_dir, term) = opened(&fake, &rig).await;
    let thread = Id::new(THREAD);
    for i in 0..3 {
        term.feed(thread, format!("line {i}\r\n").as_bytes());
        assert!(term.refresh(thread), "refresh {i} queues an edit");
    }
    assert!(!term.refresh(thread), "nothing changed: no edit");
    term.queue().drain(None).await;
    let state = fake.lock();
    assert_eq!(state.edits.len(), 1, "one coalesced edit");
    let body = texts(state.edits[0].1.components.as_ref().unwrap());
    assert!(body.contains("line 2"), "{body}");
}

#[tokio::test]
async fn close_flushes_one_red_card_with_disabled_buttons() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let (_dir, term) = opened(&fake, &rig).await;
    let thread = Id::new(THREAD);
    term.feed(thread, b"pending\r\n");
    assert!(term.refresh(thread));
    assert!(term.close(THREAD, "test").await);
    assert!(
        !term.close(THREAD, "again").await,
        "second close finds nothing"
    );
    assert_eq!(term.count(), 0);
    term.queue().drain(None).await;
    {
        let state = fake.lock();
        assert_eq!(
            state.edits.len(),
            1,
            "the pending edit is dropped for the final one"
        );
        let components = state.edits[0].1.components.as_ref().unwrap();
        assert!(
            texts(components).contains("ปิดแล้ว — test"),
            "{}",
            texts(components)
        );
        assert!(buttons(components).iter().all(|(_, disabled)| *disabled));
    }
    for _ in 0..50 {
        if rig.closed.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(rig.closed.load(Ordering::SeqCst), "the shell is closed");
}

fn click(action: &str) -> bot::router::Click {
    bot::router::Click {
        custom_id: format!("saengharness:terminal:{action}"),
        user: Some(Id::new(OWNER)),
        channel: Some(Id::new(THREAD)),
        parent: Some(Id::new(7)),
        interaction: fake::interaction(Some(bot::out::MessageRef {
            channel: Id::new(THREAD),
            message: Id::new(1001),
        })),
        components: Vec::new(),
        v2: true,
        values: Vec::new(),
    }
}

#[tokio::test]
async fn close_click_ends_the_session_and_an_older_click_repaints() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let (_dir, term) = opened(&fake, &rig).await;
    term.click(click("older")).await;
    assert_eq!(term.count(), 1, "paging keeps the session");
    assert!(!fake.lock().edits.is_empty(), "older repaints the card");
    term.click(click("close")).await;
    assert_eq!(term.count(), 0, "✖ closes the session");
    term.queue().drain(None).await;
    let state = fake.lock();
    assert!(state.defers >= 1, "the ✖ press is acked");
    let last = state.edits.last().unwrap().1.components.clone().unwrap();
    assert!(texts(&last).contains("ปิดโดยผู้ใช้"), "{}", texts(&last));
    assert!(buttons(&last).iter().all(|(_, disabled)| *disabled));
}

#[tokio::test]
async fn gates_and_texts() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let off = Terminal::new(
        fake::new_queue(&fake),
        Some(Id::new(OWNER)),
        Settings {
            enabled: false,
            ..Settings::default()
        },
        rig.spawner(),
    );
    assert!(off.handle(&incoming(THREAD, Some(7), "!terminal")).await);
    let no_owner = Terminal::new(
        fake::new_queue(&fake),
        None,
        Settings::default(),
        rig.spawner(),
    );
    assert!(
        no_owner
            .handle(&incoming(THREAD, Some(7), "!terminal"))
            .await
    );
    let term = terminal(&fake, Settings::default(), &rig);
    assert!(
        term.handle(&incoming(THREAD, Some(7), "!terminal kill"))
            .await
    );
    assert!(
        term.handle(&incoming(THREAD, Some(7), r"!terminal Z:\nope\none"))
            .await
    );
    assert!(
        !term.handle(&incoming(THREAD, Some(7), "hello")).await,
        "no session: plain text is not terminal input"
    );
    assert!(!term.handle(&incoming(THREAD, Some(7), "!ls")).await);
    let sent = fake.lock().sent_contents();
    assert!(sent[0].contains("TERMINAL_ENABLED=1"), "{sent:?}");
    assert!(sent[1].contains("DISCORD_OWNER_ID"), "{sent:?}");
    assert_eq!(sent[2], "ℹ️ ไม่มี terminal เปิดอยู่ใน thread นี้");
    assert_eq!(sent[3], "❌ ไม่พบโฟลเดอร์: `Z:\\nope\\none`");
    assert_eq!(term.count(), 0);
}

#[tokio::test]
async fn outside_a_thread_opens_one_named_thread() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let dir = tempfile::tempdir().unwrap();
    let term = terminal(&fake, Settings::default(), &rig);
    let command = format!("!terminal \"{}\"", dir.path().display());
    assert!(term.handle(&incoming(7, None, &command)).await);
    let state = fake.lock();
    assert_eq!(state.opened_threads.len(), 1);
    let leaf = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(state.opened_threads[0].1, format!("[Terminal] {leaf}"));
    assert_eq!(state.sent[0].0, 5001, "the card goes into the new thread");
    drop(state);
    assert!(term.has(5001));
}

#[tokio::test]
async fn session_input_aliases_kill_and_max() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let (_dir, term) = opened(&fake, &rig).await;
    assert!(term.handle(&incoming(THREAD, Some(7), "!ctrl-c")).await);
    assert!(
        term.handle(&incoming(THREAD, Some(7), "!terminal up"))
            .await
    );
    assert!(
        term.handle(&incoming(THREAD, Some(7), "!terminal raw abc"))
            .await
    );
    assert!(
        term.handle(&incoming(THREAD, Some(7), "```\necho สวัสดี\n```"))
            .await
    );
    assert!(
        !term.handle(&incoming(THREAD, Some(7), "!explorer")).await,
        "explorer passes"
    );
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    assert_eq!(rig.written(), "\x03\x1b[Aabcecho สวัสดี\r");
    assert!(
        fake.lock().deletes.contains(&900),
        "an alias deletes its message"
    );
    assert!(term.handle(&incoming(THREAD, Some(7), "!terminal")).await);
    assert!(term.handle(&incoming(THREAD, Some(7), "!kill")).await);
    assert_eq!(term.count(), 0);
    let sent = fake.lock().sent_contents();
    assert!(
        sent.iter()
            .any(|s| s.starts_with("ℹ️ terminal เปิดอยู่แล้วใน thread นี้")),
        "{sent:?}"
    );
    assert!(sent.iter().any(|s| s == "🛑 ปิด terminal แล้ว"), "{sent:?}");

    let one = Terminal::new(
        fake::new_queue(&fake),
        Some(Id::new(OWNER)),
        Settings {
            max_sessions: 1,
            ..Settings::default()
        },
        rig.spawner(),
    );
    let dir = tempfile::tempdir().unwrap();
    let command = format!("!terminal {}", dir.path().display());
    assert!(one.handle(&incoming(701, Some(7), &command)).await);
    assert!(one.handle(&incoming(702, Some(7), &command)).await);
    assert_eq!(one.count(), 1);
    let sent = fake.lock().sent_contents();
    assert!(
        sent.last()
            .unwrap()
            .starts_with("⛔ เปิด terminal ได้สูงสุด 1 session"),
        "{sent:?}"
    );
}

#[tokio::test]
async fn dsr_query_is_answered_with_the_cursor() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let (_dir, term) = opened(&fake, &rig).await;
    term.feed(Id::new(THREAD), b"ab\x1b[6n");
    assert_eq!(rig.written(), "\x1b[1;3R");
}

#[tokio::test]
async fn shell_exit_closes_the_card() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let term = Terminal::new(
        fake::new_queue(&fake),
        Some(Id::new(OWNER)),
        Settings::default(),
        rig.spawner(),
    );
    let term = Arc::new(term);
    let dir = tempfile::tempdir().unwrap();
    let command = format!("!terminal {}", dir.path().display());
    assert!(term.handle(&incoming(THREAD, Some(7), &command)).await);
    rig.exited.store(true, Ordering::SeqCst);
    assert!(term.tick(THREAD).await, "the tick sees the exit");
    assert_eq!(term.count(), 0);
    let state = fake.lock();
    let last = state.edits.last().expect("final card");
    assert!(texts(last.1.components.as_ref().unwrap()).contains("shell ปิดตัวเอง (exit)"));
}

// ---- dead threads close the session ----

fn bot_settings() -> config::Settings {
    let dir = tempfile::tempdir().unwrap();
    config::load(&dir.path().join("config.toml"), |key: &str| match key {
        "DISCORD_CHANNEL_ID" => Some("7".to_owned()),
        "DISCORD_OWNER_ID" => Some(OWNER.to_string()),
        _ => None,
    })
    .unwrap()
}

async fn bot_with_session(fake: &Arc<Fake>, rig: &Rig) -> (tempfile::TempDir, Arc<Bot>) {
    let dir = tempfile::tempdir().unwrap();
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("no successor")));
    let (bot, _jobs) = Bot::assemble(
        BootSettings::from_settings(&bot_settings()),
        &dir.path().join("bot.db"),
        fake.clone(),
        fake::redactor(),
        refuse,
    )
    .unwrap();
    let term = bot.terminal.clone().expect("terminal wired");
    term.set_spawner(rig.spawner());
    let command = format!("!terminal {}", dir.path().display());
    assert!(term.handle(&incoming(THREAD, Some(7), &command)).await);
    assert_eq!(term.count(), 1);
    (dir, bot)
}

async fn until_closed(bot: &Bot) {
    for _ in 0..100 {
        if bot.terminal.as_ref().unwrap().count() == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the session stayed open");
}

fn thread_update(archived: bool, locked: bool) -> Event {
    let raw = json!({
        "id": THREAD.to_string(), "type": 11, "parent_id": "7",
        "thread_metadata": {
            "archived": archived, "auto_archive_duration": 1440,
            "archive_timestamp": "2026-10-23T00:00:00+00:00", "locked": locked
        }
    });
    Event::ThreadUpdate(Box::new(ThreadUpdate(serde_json::from_value(raw).unwrap())))
}

#[tokio::test]
async fn thread_delete_closes_the_session() {
    let (fake, rig) = (Fake::new(), Rig::default());
    let (_dir, bot) = bot_with_session(&fake, &rig).await;
    let raw = json!({"id": THREAD.to_string(), "guild_id": "1", "parent_id": "7", "type": 11});
    let delete: ThreadDelete = serde_json::from_value(raw).unwrap();
    bot.handle(Event::ThreadDelete(delete));
    until_closed(&bot).await;
}

#[tokio::test]
async fn archive_or_lock_closes_the_session_and_a_plain_update_does_not() {
    for (archived, locked) in [(true, false), (false, true)] {
        let (fake, rig) = (Fake::new(), Rig::default());
        let (_dir, bot) = bot_with_session(&fake, &rig).await;
        bot.handle(thread_update(false, false));
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert_eq!(
            bot.terminal.as_ref().unwrap().count(),
            1,
            "a rename keeps it"
        );
        bot.handle(thread_update(archived, locked));
        until_closed(&bot).await;
    }
}

/// Golden pin of the terminal card before and after the `crate::components` swap (ROADMAP §5.8).
#[tokio::test]
async fn pin_the_terminal_card_components() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let (fake, rig) = (Fake::new(), Rig::default());
    let (dir, _term) = opened(&fake, &rig).await;
    let card = fake.lock().sent[0].1.components.clone();
    crate::components::pin("terminal", &card, &[&dir.path().display().to_string()]);
}
