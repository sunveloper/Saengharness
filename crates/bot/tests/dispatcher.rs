//! The dispatch entry point on the fake Discord: who is heard, the command and shorthand
//! replies, the bare folder bind, the new thread and the job each message becomes (`dispatch._handle_incoming_message`;
//! card turns).

use crate::fake;

use std::path::PathBuf;
use std::sync::Arc;

use bot::dispatch::{Dispatcher, Incoming, Input, Job, help_text, repo_instruction_prompt};
use bot::out::{DISCORD_CHUNK_SIZE, MessageRef, chunk_text};
use bot::retired::{self, research};
use bot::router::Turn;
use fake::*;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use twilight_model::id::Id;

const MAIN: u64 = CHANNEL;
const OWNER: u64 = 42;
/// A thread under [`MAIN`].
const THREAD: u64 = 70;
/// The first thread the fake opens.
const NEW_THREAD: u64 = 5001;

struct Rig {
    fake: Arc<Fake>,
    dispatcher: Dispatcher,
    jobs: UnboundedReceiver<Job>,
}

fn rig(main: Option<u64>) -> Rig {
    let fake = Fake::new();
    let (sender, jobs) = mpsc::unbounded_channel();
    let dispatcher = Dispatcher::new(
        out(&fake),
        main.map(Id::new),
        Some(Id::new(OWNER)),
        Box::new(|_, title: &str| format!("🤖 {title}")),
        sender,
    );
    Rig {
        fake,
        dispatcher,
        jobs,
    }
}

impl Rig {
    async fn send(&self, message: Incoming) {
        self.dispatcher.handle(Input::Message(message)).await;
    }

    fn jobs(&mut self) -> Vec<Job> {
        std::iter::from_fn(|| self.jobs.try_recv().ok()).collect()
    }

    fn sent(&self) -> Vec<(u64, String)> {
        let state = self.fake.lock();
        let sent = state.sent.iter();
        sent.map(|(channel, message)| (*channel, message.content.clone()))
            .collect()
    }

    fn threads(&self) -> Vec<(MessageRef, String)> {
        self.fake.lock().opened_threads.clone()
    }

    /// Nothing sent, opened or started.
    fn silent(&mut self) -> bool {
        self.sent().is_empty() && self.threads().is_empty() && self.jobs().is_empty()
    }
}

/// An owner message in the main channel.
fn incoming(id: u64, content: &str) -> Incoming {
    Incoming {
        id: Id::new(id),
        channel: Id::new(MAIN),
        parent: None,
        author: Id::new(OWNER),
        own: false,
        content: content.to_owned(),
        material: false,
        title: None,
    }
}

fn in_thread(id: u64, content: &str) -> Incoming {
    Incoming {
        channel: Id::new(THREAD),
        parent: Some(Id::new(MAIN)),
        ..incoming(id, content)
    }
}

fn at(channel: u64, id: u64) -> MessageRef {
    MessageRef {
        channel: Id::new(channel),
        message: Id::new(id),
    }
}

fn job(channel: u64, prompt: &str, message: MessageRef, new_thread: bool) -> Job {
    Job {
        channel: Id::new(channel),
        prompt: prompt.to_owned(),
        message: Some(message),
        new_thread,
        repo: None,
        backend: None,
        kind: bot::dispatch::TurnKind::Owner,
    }
}

/// ROADMAP §5.2: `Job::synthetic` is the bot-typed turn — no message asked, no new thread, the
/// thread's own repo and backend.
#[test]
fn a_synthetic_job_is_a_bot_typed_turn_in_an_existing_thread() {
    assert_eq!(
        Job::synthetic(Id::new(7), "go", bot::dispatch::TurnKind::GoalLoop),
        Job {
            channel: Id::new(7),
            prompt: "go".to_owned(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::GoalLoop,
        }
    );
}

/// Owner 2026-11-11 (gate C): the main channel opens threads from a folder path or a dropped
/// file only, so plain chat there is ignored — no thread, no reply, no job.
#[tokio::test]
async fn plain_text_in_the_main_channel_is_ignored() {
    let mut rig = rig(Some(MAIN));
    rig.send(incoming(1, "  hello  ")).await;
    assert!(rig.silent());
}

#[tokio::test]
async fn a_message_in_a_thread_runs_there() {
    let mut rig = rig(Some(MAIN));
    rig.send(in_thread(1, "hi")).await;
    assert!(rig.threads().is_empty());
    assert_eq!(rig.jobs(), [job(THREAD, "hi", at(THREAD, 1), false)]);
}

/// `_channel_matches`: the main channel or a thread under it.
#[tokio::test]
async fn only_the_main_channel_and_its_threads_are_heard() {
    let mut rig = rig(Some(MAIN));
    let elsewhere = Incoming {
        channel: Id::new(8),
        ..incoming(1, "hello")
    };
    let foreign_thread = Incoming {
        channel: Id::new(80),
        parent: Some(Id::new(8)),
        ..incoming(2, "hello")
    };
    rig.send(elsewhere).await;
    rig.send(foreign_thread).await;
    assert!(rig.silent());
}

#[tokio::test]
async fn only_the_owner_is_heard() {
    let mut rig = rig(Some(MAIN));
    for content in ["hello", "!help", "!research"] {
        let stranger = Incoming {
            author: Id::new(43),
            ..incoming(1, content)
        };
        rig.send(stranger).await;
    }
    assert!(rig.silent());
}

#[tokio::test]
async fn the_bot_ignores_its_own_messages() {
    let mut rig = rig(None);
    let own = Incoming {
        own: true,
        ..incoming(1, "/agy hello")
    };
    rig.send(own).await;
    assert!(rig.silent());
}

/// `_processed_message_ids`: a replay is dropped before the commands too.
#[tokio::test]
async fn a_replayed_message_is_handled_once() {
    let mut rig = rig(Some(MAIN));
    for _ in 0..2 {
        rig.send(in_thread(1, "hi")).await;
        rig.send(incoming(2, "!research")).await;
    }
    assert!(rig.threads().is_empty());
    assert_eq!(rig.jobs(), [job(THREAD, "hi", at(THREAD, 1), false)]);
    assert_eq!(rig.sent().len(), 1);
}

/// With no main channel, only `/agy` or attached material starts a job,
/// in any channel.
#[tokio::test]
async fn without_a_main_channel_the_trigger_or_material_starts_a_job() {
    let mut rig = rig(None);
    rig.send(incoming(1, "hello")).await;
    assert!(rig.silent());
    let trigger = Incoming {
        channel: Id::new(9),
        ..incoming(2, "/agy  hello ")
    };
    rig.send(trigger).await;
    let material = Incoming {
        material: true,
        title: Some("notes.txt".to_owned()),
        ..incoming(3, "")
    };
    rig.send(material).await;
    let threads = [
        (at(9, 2), "🤖 hello".to_owned()),
        (at(MAIN, 3), "🤖 notes.txt".to_owned()),
    ];
    assert_eq!(rig.threads(), threads);
    let jobs = [
        job(NEW_THREAD, "hello", at(9, 2), true),
        job(NEW_THREAD + 1, "", at(MAIN, 3), true),
    ];
    assert_eq!(rig.jobs(), jobs);
}

/// The trigger is matched on the raw text and needs no space after it.
#[tokio::test]
async fn the_trigger_is_cut_from_the_raw_text() {
    let mut rig = rig(None);
    rig.send(incoming(1, "/agyhello")).await;
    rig.send(incoming(2, " /agy hello")).await;
    assert_eq!(rig.jobs(), [job(NEW_THREAD, "hello", at(MAIN, 1), true)]);
}

/// The thread opens before the prompt is found empty.
#[tokio::test]
async fn an_empty_trigger_opens_its_thread_then_asks_for_text() {
    let mut rig = rig(Some(MAIN));
    rig.send(incoming(1, "/agy  ")).await;
    assert_eq!(rig.threads(), [(at(MAIN, 1), "🤖 agy session".to_owned())]);
    let hint = "พิมพ์ `/agy <ข้อความ>` เพื่อเริ่มงานครับ";
    assert_eq!(rig.sent(), [(MAIN, hint.to_owned())]);
    assert!(rig.jobs().is_empty());
}

#[tokio::test]
async fn an_empty_message_without_the_trigger_starts_nothing() {
    let mut rig = rig(Some(MAIN));
    rig.send(in_thread(1, "")).await;
    assert!(rig.silent());
}

/// `_thread_title_fallback`: the caption, else the material's title,
/// else "agy session"; material alone starts a job.
#[tokio::test]
async fn a_thread_is_named_after_the_caption_else_the_material() {
    let mut rig = rig(Some(MAIN));
    let report = |id, caption| Incoming {
        material: true,
        title: Some("report.pdf".to_owned()),
        ..incoming(id, caption)
    };
    let unnamed = Incoming {
        material: true,
        ..incoming(3, "")
    };
    rig.send(report(1, "summarize")).await;
    rig.send(report(2, "")).await;
    rig.send(unnamed).await;
    let names: Vec<String> = rig.threads().into_iter().map(|(_, name)| name).collect();
    assert_eq!(names, ["🤖 summarize", "🤖 report.pdf", "🤖 agy session"]);
    assert_eq!(rig.jobs().len(), 3);
}

/// The path becomes the repo turn and the new thread takes the folder's
/// last part; owner 2026-11-11, the same text inside a thread is a plain prompt. Drive paths
/// exist only on Windows.
#[cfg(windows)]
#[tokio::test]
async fn a_bare_folder_path_binds_the_folder_in_the_main_channel_only() {
    let root = tempfile::tempdir().expect("temp dir");
    let folder = root.path().join("app");
    std::fs::create_dir(&folder).expect("folder");
    let path = folder.to_str().expect("utf-8 path");
    let mut rig = rig(Some(MAIN));
    rig.send(incoming(1, &format!("\"{path}\""))).await;
    rig.send(in_thread(2, path)).await;
    assert_eq!(rig.threads(), [(at(MAIN, 1), "🤖 app".to_owned())]);
    let bound = |channel, message, new_thread| Job {
        repo: Some(PathBuf::from(path)),
        ..job(channel, &repo_instruction_prompt(path), message, new_thread)
    };
    let jobs = [
        bound(NEW_THREAD, at(MAIN, 1), true),
        job(THREAD, path, at(THREAD, 2), false),
    ];
    assert_eq!(rig.jobs(), jobs);
    assert!(rig.sent().is_empty());
    // Owner 2026-11-20: the path message only opened the thread, so it leaves the main channel;
    // the path typed inside a thread is an ordinary prompt and stays.
    assert_eq!(
        rig.fake.lock().deletes,
        [1],
        "the folder-path message is deleted; thread chat is not"
    );
}

/// Refused before a thread is named after a typo, in the main channel only;/// inside a thread the same text is a plain prompt.
#[tokio::test]
async fn a_missing_folder_is_refused_before_any_thread() {
    let mut rig = rig(Some(MAIN));
    let path = r"C:\saengharness-test\no\such\folder";
    rig.send(incoming(1, path)).await;
    rig.send(in_thread(2, path)).await;
    let refusal = format!(
        "❌ ไม่มีโฟลเดอร์นี้อยู่จริง: `{path}`\nส่ง path ใหม่มาบรรทัดเดียว หรือกด `💻 My Computer` บน dashboard เพื่อเลือกจากรายการ"
    );
    assert_eq!(rig.sent(), [(MAIN, refusal)]);
    assert!(rig.threads().is_empty());
    assert_eq!(rig.jobs(), [job(THREAD, path, at(THREAD, 2), false)]);
}

/// A Discord error while opening the thread keeps the job in the channel.
#[tokio::test]
async fn a_failed_thread_open_keeps_the_job_in_the_channel() {
    let mut rig = rig(Some(MAIN));
    rig.fake.lock().thread_fail = Some(http(403));
    let report = Incoming {
        material: true,
        ..incoming(1, "hello")
    };
    rig.send(report).await;
    assert_eq!(rig.jobs(), [job(MAIN, "hello", at(MAIN, 1), false)]);
}

#[tokio::test]
async fn a_secret_never_reaches_a_thread_name() {
    let rig = rig(Some(MAIN));
    let report = Incoming {
        material: true,
        ..incoming(1, &format!("use {SECRET} here"))
    };
    rig.send(report).await;
    let names: Vec<String> = rig.threads().into_iter().map(|(_, name)| name).collect();
    assert_eq!(names.len(), 1);
    assert!(!names[0].contains(SECRET), "{}", names[0]);
}

#[tokio::test]
async fn research_is_answered_as_retired() {
    let mut rig = rig(Some(MAIN));
    rig.send(in_thread(1, "!research my-skill")).await;
    assert_eq!(rig.sent(), [(THREAD, research().to_owned())]);
    assert!(rig.threads().is_empty() && rig.jobs().is_empty());
}

/// A retired backend's shorthand, through the whole message path.
#[tokio::test]
async fn a_retired_shorthand_replies_in_its_channel() {
    let mut rig = rig(Some(MAIN));
    rig.send(in_thread(1, "!copilot")).await;
    rig.send(in_thread(2, "!cursor")).await;
    let replies = ["copilot", "cursor"].map(|key| (THREAD, retired::reply(key).expect(key)));
    assert_eq!(rig.sent(), replies);
    assert!(replies[0].1.contains("copilot") && replies[0].1.contains("ถอดออก"));
    assert!(rig.threads().is_empty() && rig.jobs().is_empty());
}

/// `_handle_help_shorthand`: chunked, in the message's channel; a typo or
/// no main channel still gets it.
#[tokio::test]
async fn help_is_sent_in_chunks() {
    let expected = |main, channel| {
        chunk_text(&help_text(main), DISCORD_CHUNK_SIZE)
            .into_iter()
            .map(move |chunk| (channel, chunk))
    };
    let mut rig = rig(Some(MAIN));
    rig.send(in_thread(1, "!pleh")).await;
    assert_eq!(rig.sent(), expected(true, THREAD).collect::<Vec<_>>());
    assert!(rig.threads().is_empty() && rig.jobs().is_empty());

    let mut rig = self::rig(None);
    rig.send(incoming(1, "!help")).await;
    assert_eq!(rig.sent(), expected(false, MAIN).collect::<Vec<_>>());
    assert!(rig.jobs().is_empty());
}

/// Unsupported commands are consumed: no reply, no thread, no job.
#[tokio::test]
async fn an_unsupported_command_starts_nothing() {
    let mut rig = rig(Some(MAIN));
    let commands = [
        "!backend claude",
        "!kill",
        "!ls",
        "!terminal C:/x",
        "!claude",
        "!usage",
        "!harnessnew",
        "!model",
    ];
    for (id, content) in (1..).zip(commands) {
        rig.send(incoming(id, content)).await;
    }
    assert!(rig.silent());
}

/// A `!word` that matches no shorthand, or has a space, is a prompt.
#[tokio::test]
async fn a_bang_word_that_matches_nothing_is_a_prompt() {
    let mut rig = rig(Some(MAIN));
    rig.send(in_thread(1, "!xyzzy")).await;
    rig.send(in_thread(2, "!help me")).await;
    let jobs = [
        job(THREAD, "!xyzzy", at(THREAD, 1), false),
        job(THREAD, "!help me", at(THREAD, 2), false),
    ];
    assert_eq!(rig.jobs(), jobs);
}

/// A card turn is the owner's words already, so it skips every check.
#[tokio::test]
async fn a_card_turn_starts_its_job_unparsed() {
    let mut rig = rig(Some(MAIN));
    let turn = Turn {
        channel: Id::new(THREAD),
        text: "!help".to_owned(),
        kind: bot::dispatch::TurnKind::Owner,
    };
    rig.dispatcher.handle(Input::Turn(turn)).await;
    let started = Job {
        message: None,
        ..job(THREAD, "!help", at(THREAD, 1), false)
    };
    assert_eq!(rig.jobs(), [started]);
    assert!(rig.sent().is_empty() && rig.threads().is_empty());
}
