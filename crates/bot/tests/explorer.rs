//! `!ls` / `!explorer`: listing, the card, its clicks and the 🚀 new-thread press
//! (docs/terminal.md).

use crate::fake;

use std::collections::HashMap;
use std::fs;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use bot::cards::Cards;
use bot::dispatch::commands::JobControl;
use bot::dispatch::{Incoming, Job};
use bot::explorer::{self, Explorer};
use bot::out::{DELETE_CUSTOM_ID, DeleteButton};
use bot::router::Click;
use fake::*;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const OWNER: u64 = 42;
const CARD: u64 = 1001;

#[derive(Default)]
struct FakeJobs {
    ping: Mutex<String>,
    pings: Mutex<Vec<(String, u64)>>,
    /// Some = each ping waits for one release.
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl JobControl for FakeJobs {
    fn running(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn cancel_pending(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn owner_spoke(&self, _: u64) -> bool {
        false
    }
    fn continue_on(&self, _: u64, _: u32) {}
    fn continue_take(&self, _: u64) -> bool {
        false
    }
    fn backend(&self, channel: u64) -> String {
        if channel == CHANNEL { "claude" } else { "agy" }.to_owned()
    }
    fn set_backend(&self, _: u64, _: &str) -> bool {
        true
    }
    fn display_name(&self, backend: &str) -> String {
        format!("{backend}-name")
    }
    fn clear_reset(&self, _: u64) {}
    fn repo(&self, _: u64) -> Option<String> {
        None
    }
    fn mute_carryover(&self, _: &str) -> bool {
        true
    }
    fn ping_new_thread(&self, backend: &str, channel: u64) -> String {
        self.pings
            .lock()
            .unwrap()
            .push((backend.to_owned(), channel));
        if let Some(release) = self.release.lock().unwrap().as_ref() {
            let _ = release.recv_timeout(Duration::from_secs(5));
        }
        self.ping.lock().unwrap().clone()
    }
}

struct Rig {
    fake: Arc<Fake>,
    jobs: Arc<FakeJobs>,
    explorer: Arc<Explorer>,
    queued: UnboundedReceiver<Job>,
    _db: tempfile::TempDir,
}

fn rig_with(owner: Option<u64>) -> Rig {
    let fake = Fake::new();
    let db = tempfile::tempdir().unwrap();
    let conn = common::store::open(&db.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let jobs = Arc::new(FakeJobs::default());
    let (tx, queued) = unbounded_channel();
    let explorer = Arc::new(Explorer::new(
        new_queue(&fake),
        Arc::new(Cards::new(conn)),
        owner.map(Id::new),
        Some(jobs.clone() as Arc<dyn JobControl>),
        tx,
        Box::new(|_, title| format!("🧠 {title}")),
    ));
    Rig {
        fake,
        jobs,
        explorer,
        queued,
        _db: db,
    }
}

fn rig() -> Rig {
    rig_with(Some(OWNER))
}

fn incoming(content: &str) -> Incoming {
    Incoming {
        id: Id::new(900),
        channel: Id::new(CHANNEL),
        parent: None,
        author: Id::new(OWNER),
        own: false,
        content: content.to_owned(),
        material: false,
        title: None,
    }
}

fn click(id: &str, user: u64) -> Click {
    Click {
        custom_id: format!("saengharness:explorer:{id}"),
        user: Some(Id::new(user)),
        channel: Some(channel()),
        parent: None,
        interaction: interaction(Some(msg(CARD))),
        components: Vec::new(),
        v2: true,
        values: Vec::new(),
    }
}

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

/// (custom id, label, disabled) of every button.
fn buttons(components: &[Component]) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    for component in components {
        match component {
            Component::Container(c) => out.extend(buttons(&c.components)),
            Component::ActionRow(row) => out.extend(buttons(&row.components)),
            Component::Button(b) => out.push((
                b.custom_id.clone().unwrap_or_default(),
                b.label.clone().unwrap_or_default(),
                b.disabled,
            )),
            _ => {}
        }
    }
    out
}

fn button(components: &[Component], id: &str) -> (String, bool) {
    let id = format!("saengharness:explorer:{id}");
    buttons(components)
        .into_iter()
        .find(|b| b.0 == id)
        .map(|b| (b.1, b.2))
        .unwrap_or_else(|| panic!("no {id}"))
}

fn last_card(fake: &Fake) -> Vec<Component> {
    let state = fake.lock();
    match state.edits.last() {
        Some((_, edit)) => edit.components.clone().unwrap(),
        None => state.sent[0].1.components.clone(),
    }
}

/// A folder with `n` subfolders `d00..` and one file.
fn tree(n: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..n {
        fs::create_dir(dir.path().join(format!("d{i:02}"))).unwrap();
    }
    fs::write(dir.path().join("note.txt"), "x").unwrap();
    dir
}

fn path_of(dir: &tempfile::TempDir) -> String {
    dir.path().display().to_string()
}

// ---- listing ----

#[test]
fn list_is_newest_first_name_tiebreak() {
    let dir = tempfile::tempdir().unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    let new = SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000);
    for (name, at) in [("b.txt", old), ("A.txt", old), ("c.txt", new)] {
        let file = fs::File::create(dir.path().join(name)).unwrap();
        file.set_modified(at).unwrap();
    }
    let (resolved, entries) = explorer::list(&path_of(&dir)).unwrap();
    assert_eq!(resolved, path_of(&dir));
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["c.txt", "A.txt", "b.txt"]);
    assert!(entries.iter().all(|e| !e.is_dir));
    let (drives, entries) = explorer::list("").unwrap();
    assert_eq!(drives, "");
    if cfg!(windows) {
        assert!(entries.iter().all(|e| e.is_dir && e.name.ends_with(":\\")));
    } else {
        assert_eq!(entries.first().map(|e| e.name.as_str()), Some("/"));
        assert!(entries.iter().all(|e| e.is_dir && e.name.starts_with('/')));
    }
}

/// Off Windows the root view is `/`, `/home` and the extra disks, not the system subvolumes.
#[test]
fn mount_roots_lists_root_home_and_extra_disks() {
    let table = "\
/dev/sda2 / btrfs rw,subvol=/@ 0 0
proc /proc proc rw 0 0
/dev/sda2 /home btrfs rw,subvol=/@home 0 0
/dev/sda2 /var/log btrfs rw,subvol=/@log 0 0
/dev/sda1 /boot vfat rw 0 0
/dev/loop0 /mnt/iso iso9660 ro 0 0
/dev/nvme0n1p1 /run/media/sun/New\\040Volume1 ntfs3 rw 0 0
/dev/sdb1 /mnt/back\\134up ext4 rw 0 0
/dev/sdc1 /media/usb vfat rw 0 0
/dev/nvme0n1p1 /run/media/sun/New\\040Volume1 ntfs3 rw 0 0
tmpfs /run/media/tmp tmpfs rw 0 0
";
    assert_eq!(
        explorer::mount_roots(table),
        [
            "/",
            "/home",
            "/run/media/sun/New Volume1",
            "/mnt/back\\up",
            "/media/usb"
        ]
    );
    assert_eq!(explorer::mount_roots(""), ["/"]);
}

#[test]
fn labels_and_args() {
    assert_eq!(explorer::entry_label(&"a".repeat(74)), "a".repeat(74));
    assert_eq!(
        explorer::entry_label(&"a".repeat(80)),
        format!("{}...", "a".repeat(71))
    );
    assert_eq!(explorer::arg("!ls"), "");
    assert_eq!(explorer::arg(r#"!ls "D:\My Folder\""#), r"D:\My Folder\");
    assert_eq!(explorer::arg(r"!explorer  C:\x "), r"C:\x");
    assert_eq!(explorer::arg(r#"!ls "C:\open"#), r"C:\open");
}

// ---- the command ----

#[tokio::test]
async fn ls_posts_a_paged_v2_card_without_a_global_delete() {
    let r = rig();
    let dir = tree(12);
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", path_of(&dir))))
            .await
    );
    let state = r.fake.lock();
    assert_eq!(state.sent.len(), 1);
    let card = &state.sent[0].1;
    assert!(card.v2);
    assert_eq!(card.delete_button, DeleteButton::Never);
    let all = buttons(&card.components);
    assert!(all.iter().all(|b| b.0 != DELETE_CUSTOM_ID), "no global ✖");
    let entries: Vec<&str> = all
        .iter()
        .filter(|b| b.0.starts_with("saengharness:explorer:entry:"))
        .map(|b| b.1.as_str())
        .collect();
    assert_eq!(entries.len(), 10, "folders only, one page");
    assert!(!entries.contains(&"note.txt"));
    assert_eq!(button(&card.components, "prev"), ("◀".to_owned(), true));
    assert_eq!(button(&card.components, "next"), ("▶".to_owned(), false));
    assert_eq!(button(&card.components, "files").0, "📄 แสดงไฟล์");
    assert_eq!(
        button(&card.components, "open"),
        ("🚀 เปิด Thread ที่นี่".to_owned(), false)
    );
    assert_eq!(button(&card.components, "close").0, "✖");
    let text = texts(&card.components);
    assert!(
        text.contains(&format!("**โฟลเดอร์:** `{}`", path_of(&dir))),
        "{text}"
    );
    assert!(text.contains("หน้า 1/2 — ทั้งหมด 12 รายการ"), "{text}");
    drop(state);
    assert!(r.explorer.has_card(CARD), "state lives in the cards table");
}

#[tokio::test]
async fn explorer_alias_bare_drive_list_and_refusals() {
    let r = rig();
    assert!(r.explorer.command(&incoming("!explorer")).await);
    let drives = r.fake.lock().sent[0].1.components.clone();
    assert!(
        texts(&drives).contains("`เลือก drive`"),
        "{}",
        texts(&drives)
    );
    assert!(texts(&drives).contains("📂 Explorer — "));
    assert!(button(&drives, "up").1 && button(&drives, "open").1 && button(&drives, "copy").1);
    let dir = tree(0);
    let file = dir.path().join("note.txt").display().to_string();
    assert!(r.explorer.command(&incoming(&format!("!ls {file}"))).await);
    let missing = dir.path().join("gone").display().to_string();
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {missing}")))
            .await
    );
    assert!(!r.explorer.command(&incoming("!lsx")).await);
    assert!(!r.explorer.command(&incoming("hello")).await);
    let sent = r.fake.lock().sent_contents();
    assert_eq!(sent[1], format!("📄 ไฟล์:\n```{file}```"));
    assert_eq!(sent[2], format!("❌ ไม่เจอ path นี้:\n```{missing}```"));

    let open = rig_with(None);
    assert!(open.explorer.command(&incoming("!ls")).await);
    let sent = open.fake.lock().sent_contents();
    assert!(
        sent[0].starts_with("⛔ `!ls` ต้องตั้ง `DISCORD_OWNER_ID`"),
        "{sent:?}"
    );
}

// ---- clicks ----

#[tokio::test]
async fn clicks_navigate_page_toggle_copy_and_close() {
    let r = rig();
    let dir = tree(12);
    // Every folder gets `deep`: the newest-first order rests on directory mtimes, which NTFS
    // updates lazily, so the test enters whichever folder page 1 shows first.
    for i in 0..12 {
        fs::create_dir(dir.path().join(format!("d{i:02}")).join("deep")).unwrap();
    }
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", path_of(&dir))))
            .await
    );

    r.explorer.click(click("next", OWNER)).await;
    let card = last_card(&r.fake);
    assert!(texts(&card).contains("หน้า 2/2"), "{}", texts(&card));
    assert!(button(&card, "next").1);
    r.explorer.click(click("prev", OWNER)).await;

    let first = buttons(&last_card(&r.fake))
        .into_iter()
        .find(|b| b.0.starts_with("saengharness:explorer:entry:"))
        .expect("a folder listed");
    let index = first.0.rsplit(':').next().unwrap().to_owned();
    r.explorer
        .click(click(&format!("entry:{index}"), OWNER))
        .await;
    let inner = dir.path().join(&first.1).display().to_string();
    let card = last_card(&r.fake);
    assert!(
        texts(&card).contains(&format!("`{inner}`")),
        "{}",
        texts(&card)
    );
    assert!(buttons(&card).iter().any(|b| b.1 == "deep"));

    r.explorer.click(click("up", OWNER)).await;
    assert!(texts(&last_card(&r.fake)).contains(&format!("`{}`", path_of(&dir))));

    r.explorer.click(click("files", OWNER)).await;
    let card = last_card(&r.fake);
    assert_eq!(button(&card, "files").0, "📁 ซ่อนไฟล์");
    assert!(texts(&card).contains("ทั้งหมด 13 รายการ"), "{}", texts(&card));
    let note = buttons(&card).into_iter().find(|b| b.1 == "note.txt");
    if note.is_none() {
        r.explorer.click(click("next", OWNER)).await;
    }
    let note = buttons(&last_card(&r.fake))
        .into_iter()
        .find(|b| b.1 == "note.txt")
        .expect("the file is listed");
    let index = note.0.rsplit(':').next().unwrap().to_owned();
    r.explorer
        .click(click(&format!("entry:{index}"), OWNER))
        .await;
    r.explorer.click(click("copy", OWNER)).await;
    let sent = r.fake.lock().sent_contents();
    let file = dir.path().join("note.txt").display().to_string();
    assert!(sent.contains(&format!("📄 ไฟล์:\n```{file}```")), "{sent:?}");
    assert!(
        sent.contains(&format!("```{}```", path_of(&dir))),
        "{sent:?}"
    );

    r.explorer.click(click("close", OWNER)).await;
    assert!(r.fake.lock().deletes.contains(&CARD));
    assert!(!r.explorer.has_card(CARD), "closing forgets the card");
    r.explorer.click(click("next", OWNER)).await;
    assert!(r.fake.lock().defers >= 1, "a forgotten card is only acked");
}

// ---- last path (`_explorer_resume_path`) ----

#[tokio::test]
async fn resume_walks_up_from_the_last_browsed_folder_to_the_drive_list() {
    let r = rig();
    assert_eq!(r.explorer.resume_path(), "", "nothing browsed yet");

    let dir = tree(1);
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", path_of(&dir))))
            .await
    );
    r.explorer.click(click("entry:0", OWNER)).await;
    let inner = dir.path().join("d00");
    assert!(texts(&last_card(&r.fake)).contains(&format!("`{}`", inner.display())));

    // Each reopen is one level above the last; the drive root's reopen is the drive list.
    let mut expected = inner.parent();
    while let Some(want) = expected {
        assert_eq!(r.explorer.resume_path(), want.display().to_string());
        expected = want.parent();
    }
    assert_eq!(r.explorer.resume_path(), "");
    assert_eq!(r.explorer.resume_path(), "", "the drive list stays");
}

#[tokio::test]
async fn resume_forgets_a_folder_that_is_gone() {
    let r = rig();
    let dir = tree(1);
    let gone = dir.path().join("d00");
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", gone.display())))
            .await
    );
    fs::remove_dir(&gone).unwrap();
    assert_eq!(r.explorer.resume_path(), "");
    fs::create_dir(&gone).unwrap();
    assert_eq!(r.explorer.resume_path(), "", "cleared, not kept for later");
}

#[tokio::test]
async fn a_stranger_cannot_open_a_thread() {
    let r = rig();
    let dir = tree(1);
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", path_of(&dir))))
            .await
    );
    r.explorer.click(click("open", 77)).await;
    let sent = r.fake.lock().sent_contents();
    assert!(
        sent.contains(&"⛔ คุณไม่มีสิทธิ์เปิดเธรดจากโฟลเดอร์นี้".to_owned()),
        "{sent:?}"
    );
    assert!(r.jobs.pings.lock().unwrap().is_empty());
}

// ---- the 🚀 press ----

async fn until_pinged(jobs: &FakeJobs, n: usize) {
    for _ in 0..200 {
        if jobs.pings.lock().unwrap().len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no ping");
}

fn hold_pings(jobs: &FakeJobs) -> mpsc::Sender<()> {
    let (tx, rx) = mpsc::channel();
    *jobs.release.lock().unwrap() = Some(rx);
    tx
}

#[tokio::test]
async fn press_disables_button_and_posts_card_before_ping_then_deletes_card() {
    let mut r = rig();
    let dir = tree(1);
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", path_of(&dir))))
            .await
    );
    let release = hold_pings(&r.jobs);
    let task = tokio::spawn({
        let explorer = r.explorer.clone();
        async move { explorer.click(click("open", OWNER)).await }
    });
    until_pinged(&r.jobs, 1).await;
    {
        let state = r.fake.lock();
        let disabled = state.edits.last().expect("the press repaints").1.clone();
        assert_eq!(
            button(disabled.components.as_ref().unwrap(), "open"),
            ("⏳ กำลังเปิด Thread…".to_owned(), true)
        );
        assert_eq!(
            state.sent.len(),
            2,
            "the ⏳ card is up before the ping ends"
        );
        let wait = &state.sent[1].1.embeds[0];
        let leaf = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            wait.title.as_deref(),
            Some(format!("⏳ กำลังเปิด thread: {leaf}").as_str())
        );
        assert_eq!(state.order[..3], ["send", "edit", "send"]);
    }
    assert!(r.explorer.opening(CARD));
    release.send(()).unwrap();
    task.await.unwrap();

    let state = r.fake.lock();
    assert!(state.deletes.contains(&1002), "the ⏳ card is deleted");
    assert_eq!(state.opened_threads.len(), 1);
    let leaf = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(state.opened_threads[0].1, format!("🧠 {leaf}"));
    assert_eq!(state.sent.len(), 2, "no success reply");
    let enabled = state.edits.last().unwrap().1.components.clone().unwrap();
    assert_eq!(
        button(&enabled, "open"),
        ("🚀 เปิด Thread ที่นี่".to_owned(), false)
    );
    drop(state);
    assert!(!r.explorer.opening(CARD));
    let job = r.queued.try_recv().expect("the first job is queued");
    assert_eq!(job.channel.get(), 5001);
    assert!(job.new_thread);
    assert_eq!(job.repo.as_deref(), Some(dir.path()));
    assert_eq!(
        job.prompt,
        bot::dispatch::repo_instruction_prompt(&path_of(&dir))
    );
}

#[tokio::test]
async fn failed_ping_deletes_card_and_creates_no_thread() {
    let mut r = rig();
    let dir = tree(1);
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", path_of(&dir))))
            .await
    );
    *r.jobs.ping.lock().unwrap() = "❌ boom".to_owned();
    r.explorer.click(click("open", OWNER)).await;
    let state = r.fake.lock();
    assert!(state.deletes.contains(&1002));
    assert!(state.opened_threads.is_empty());
    let reply = state.sent_contents().last().unwrap().clone();
    assert!(reply.starts_with("❌ ไม่สามารถสร้าง thread ได้"), "{reply}");
    assert!(reply.contains("❌ boom"), "{reply}");
    drop(state);
    assert!(r.queued.try_recv().is_err());
    assert!(!r.explorer.opening(CARD));
}

#[tokio::test]
async fn second_press_while_opening_never_pings_again() {
    let r = rig();
    let dir = tree(1);
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", path_of(&dir))))
            .await
    );
    let release = hold_pings(&r.jobs);
    let task = tokio::spawn({
        let explorer = r.explorer.clone();
        async move { explorer.click(click("open", OWNER)).await }
    });
    until_pinged(&r.jobs, 1).await;
    r.explorer.click(click("open", OWNER)).await;
    release.send(()).unwrap();
    task.await.unwrap();
    let state = r.fake.lock();
    assert_eq!(r.jobs.pings.lock().unwrap().len(), 1);
    let waits = state
        .sent
        .iter()
        .filter(|(_, m)| !m.embeds.is_empty())
        .count();
    assert_eq!(waits, 1, "one ⏳ card");
    assert_eq!(state.opened_threads.len(), 1);
    assert!(
        state
            .sent_contents()
            .contains(&"⏳ กำลังเปิด thread จากการ์ดนี้อยู่".to_owned()),
        "{:?}",
        state.sent_contents()
    );
}

#[tokio::test]
async fn ping_uses_the_backend_the_new_thread_gets() {
    let r = rig();
    let dir = tree(1);
    assert!(
        r.explorer
            .command(&incoming(&format!("!ls {}", path_of(&dir))))
            .await
    );
    let mut press = click("open", OWNER);
    press.channel = Some(Id::new(5555));
    press.parent = Some(channel());
    r.explorer.click(press).await;
    let pings: HashMap<String, u64> = r.jobs.pings.lock().unwrap().iter().cloned().collect();
    assert_eq!(
        pings.get("claude"),
        Some(&CHANNEL),
        "the parent channel's backend: {pings:?}"
    );
}

/// The dashboard 🖥️ My Computer card (the drive list), the folder card, the `!ls` replies and
/// the click replies render English with no Thai char once pinned En (docs/i18n.md batch 2).
#[tokio::test]
async fn the_explorer_card_and_replies_render_in_english() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let has_thai = |s: &str| s.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c));
    let r = rig();
    r.explorer.open_card(channel(), "").await;
    let dir = tree(12);
    let file = dir.path().join("note.txt").display().to_string();
    let missing = dir.path().join("nope").display().to_string();
    r.explorer.open_card(channel(), &path_of(&dir)).await;
    r.explorer.open_card(channel(), &file).await;
    r.explorer.open_card(channel(), &missing).await;
    let none = rig_with(None);
    none.explorer.open_card(channel(), "").await;
    let (drives, folder, replies) = {
        let state = r.fake.lock();
        (
            state.sent[0].1.components.clone(),
            state.sent[1].1.components.clone(),
            state.sent_contents(),
        )
    };
    let card = |c: &[Component]| {
        let labels: Vec<String> = buttons(c).into_iter().map(|b| b.1).collect();
        format!("{}\n{}", texts(c), labels.join("|"))
    };
    let drives_text = card(&drives);
    assert!(
        drives_text.contains("**Folder:** `Pick a drive`"),
        "{drives_text}"
    );
    assert!(drives_text.contains("Open thread here") && drives_text.contains("Up"));
    assert!(drives_text.contains("Show files"), "{drives_text}");
    let folder_text = card(&folder);
    assert!(folder_text.contains("Page 1/2"), "{folder_text}");
    for text in [&drives_text, &folder_text] {
        assert!(!has_thai(text), "Thai left on the card: {text}");
    }
    for line in replies
        .iter()
        .chain(none.fake.lock().sent_contents().iter())
    {
        assert!(!has_thai(line), "Thai left in a reply: {line}");
    }
    assert!(replies[2].starts_with("📄 File:"), "{replies:?}");
    assert!(replies[3].starts_with("❌ Path not found:"), "{replies:?}");
    let _ = none;
    drop(_en);
}

/// Golden pin of the folder card before and after the `crate::components` swap (ROADMAP §5.8).
#[tokio::test]
async fn pin_the_folder_card_components() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let r = rig();
    // One folder: `tree(12)` creates its folders within one mtime tick, so their order varies.
    let dir = tree(1);
    r.explorer.open_card(channel(), &path_of(&dir)).await;
    let card = r.fake.lock().sent[0].1.components.clone();
    crate::components::pin("explorer", &card, &[&path_of(&dir)]);
}
