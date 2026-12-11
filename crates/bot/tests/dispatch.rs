//! Dispatch: the `!command` chain, the fuzzy shorthand table, the bare folder path and its
//! repo prompt.

use bot::dispatch::{
    BACKENDS, SHORTHANDS, bare_path, leaf, match_shorthand, parse, pending_repo_path,
    repo_instruction_prompt, shorthand,
};
use bot::retired::KEYS;

#[test]
fn typos_of_a_backend_match_it() {
    for (typo, backend) in [
        ("cladue", "claude"),
        ("alceud", "claude"),
        ("gemni", "agy"),
        ("harnes", "anvil"),
        ("harnss", "anvil"),
    ] {
        assert_eq!(match_shorthand(typo), Some(backend), "{typo}");
    }
}

/// Every key matches itself, widened to the whole table.
#[test]
fn every_key_matches_itself() {
    for key in SHORTHANDS.into_iter().chain(BACKENDS).chain(KEYS) {
        assert_eq!(match_shorthand(key), Some(key));
    }
}

/// `eval` and its alias match.
#[test]
fn eval_and_its_alias_match() {
    assert_eq!(match_shorthand("eva"), Some("eval"));
    assert_eq!(match_shorthand("evaluate"), Some("evaluate"));
}

/// A retired backend is matched, so it gets its reply, not a job.
#[test]
fn a_retired_backend_matches_itself_not_a_live_one() {
    assert_eq!(match_shorthand("copilot"), Some("copilot"));
    assert_eq!(match_shorthand("openai"), Some("openai"));
}

/// `codex` is a live backend again; `!chatgpt` (its label) is an alias of it.
#[test]
fn codex_and_its_chatgpt_alias_match_the_codex_backend() {
    assert_eq!(match_shorthand("codex"), Some("codex"));
    assert_eq!(match_shorthand("chatgpt"), Some("codex"));
    assert_eq!(match_shorthand("ChatGPT"), Some("codex"));
    assert_eq!(match_shorthand("chatgtp"), Some("codex"), "typo");
}

#[test]
fn case_and_surrounding_whitespace_are_ignored() {
    assert_eq!(match_shorthand("HELP"), Some("help"));
    assert_eq!(match_shorthand("\tClaude\n"), Some("claude"));
}

#[test]
fn empty_or_far_off_matches_nothing() {
    for candidate in ["", "  ", "xyz", "cla", "hello"] {
        assert_eq!(match_shorthand(candidate), None, "{candidate}");
    }
}

/// `clau` scores exactly 0.8 against `claude` and less against every other key.
#[test]
fn a_score_of_exactly_the_threshold_matches() {
    assert_eq!(match_shorthand("clau"), Some("claude"));
}

/// `eal` scores 0.857 against `eval`, over the threshold.
#[test]
fn a_typo_of_a_shorthand_matches_it() {
    assert_eq!(match_shorthand("eal"), Some("eval"));
}

#[test]
fn shorthand_needs_a_bang_and_no_space() {
    assert_eq!(shorthand("!cladue"), Some("claude"));
    assert_eq!(shorthand("!help"), Some("help"));
    // Both would score 0.8+ without the space rule.
    assert_eq!(shorthand("!help x"), None);
    assert_eq!(shorthand("!harness x"), None);
    assert_eq!(shorthand("cladue"), None);
    assert_eq!(shorthand("!"), None);
}

#[test]
fn prefix_commands_match_any_continuation() {
    for (text, command) in [
        ("!backend", "!backend"),
        ("!backendx", "!backend"),
        ("!BACKEND claude", "!backend"),
        ("!model off", "!model"),
        ("!accounts", "!account"),
        ("!learn rust", "!learn"),
        ("!researchfoo", "!research"),
        ("!progress on", "!progress"),
        ("!terminal C:/x", "!terminal"),
    ] {
        assert_eq!(parse(text), Some(command), "{text}");
    }
}

#[test]
fn word_commands_need_the_whole_first_word() {
    for (text, command) in [
        ("!kill", Some("!kill")),
        ("!kill\nnow", Some("!kill")),
        ("!killx", None),
        ("!memory pending", Some("!memory")),
        ("!memoryx", None),
        ("!skill on x", Some("!skill")),
        ("!skills", Some("!skills")),
        ("!skillx", None),
        ("!continue 3", Some("!continue")),
        ("!Clear", Some("!clear")),
        ("!work", Some("!work")),
        ("!kanban", Some("!kanban")),
        ("!usagedash", Some("!usagedash")),
        ("!ge status", Some("!ge")),
        ("!ge login", Some("!ge")),
        ("!gex", None),
    ] {
        assert_eq!(parse(text), command, "{text:?}");
    }
}

#[test]
fn eval_and_its_alias_are_word_commands_with_args() {
    for (text, command) in [
        ("!eval", Some("!eval")),
        ("!eval arm fast target=claude", Some("!eval")),
        ("!Evaluate start", Some("!evaluate")),
        ("!evalx", None),
    ] {
        assert_eq!(parse(text), command, "{text:?}");
    }
}

#[test]
fn ls_takes_a_space_or_nothing() {
    assert_eq!(parse("!ls"), Some("!ls"));
    assert_eq!(parse("!ls C:/x"), Some("!ls"));
    assert_eq!(parse("!lsx"), None);
    assert_eq!(parse("!explorer D:/x"), Some("!explorer"));
    assert_eq!(parse("!explorerx"), None);
    assert_eq!(parse("!ls\tx"), None);
    assert_eq!(parse("!key deepseek"), Some("!key"));
    assert_eq!(parse("!keys"), None);
}

/// `!worktree` (the removed handoff command, owner 2026-11-23) is no chain command any more.
#[test]
fn worktree_is_not_a_command() {
    assert_eq!(parse("!worktree"), None);
    assert_eq!(parse("!worktree handoff fix"), None);
}

#[test]
fn plain_text_and_shorthands_are_not_chain_commands() {
    for text in ["", "hello", "!help", "!usage", "!cladue"] {
        assert_eq!(parse(text), None, "{text}");
    }
}

#[test]
fn a_drive_or_unc_path_is_a_bare_path() {
    for path in [
        r"C:\repos\app",
        "C:/repos/app",
        r"c:\x",
        r"D:\a b\c-d_e",
        r"\\server\share",
    ] {
        assert_eq!(bare_path(path), Some(path));
    }
}

#[test]
fn a_bare_path_may_be_trimmed_and_quoted() {
    for (caption, path) in [
        ("  C:\\x \n", r"C:\x"),
        (r#""C:\x""#, r"C:\x"),
        (r"'C:\x'", r"C:\x"),
        (r"`C:\x`", r"C:\x"),
        (r#"""C:\x"""#, r"C:\x"),
        (r#""`C:\x`""#, r"C:\x"),
    ] {
        assert_eq!(bare_path(caption), Some(path), "{caption:?}");
    }
}

/// The bare path strips `"`, then `'`, then the backtick, so a quote inside another stays on.
#[test]
fn quotes_come_off_in_a_fixed_order() {
    for caption in [r#"`"C:\x"`"#, r#"'"C:\x"'"#, r"`'C:\x'`"] {
        assert_eq!(bare_path(caption), None, "{caption}");
    }
}

#[test]
fn anything_else_is_not_a_bare_path() {
    for caption in [
        "",
        "C:",
        "C:x",
        r"1:\x",
        r"ก:\x",
        "/home/x",
        r"\x",
        r"hello C:\x",
        r#"" C:\x""#,
        "C:\\x\nmore",
        "C:\\x\rmore",
    ] {
        assert_eq!(bare_path(caption), None, "{caption:?}");
    }
}

/// The new thread's title for a bound folder.
#[test]
fn a_folder_names_its_thread_by_its_last_part() {
    for (path, name) in [
        (r"C:\repos\app", "app"),
        (r"C:\repos\app\", "app"),
        ("C:/repos/app//", "app"),
        (r"C:\", "C:"),
        (r"\\server\share", "share"),
        (r"\\", r"\\"),
    ] {
        assert_eq!(leaf(path), name, "{path}");
    }
}

/// The repo prompt still forbids acting.
#[test]
fn the_repo_prompt_still_forbids_acting() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let prompt = repo_instruction_prompt(r"C:\repos\app");
    for rule in [
        "Do not edit or create files",
        "do not run commands",
        "do not start any work",
    ] {
        assert!(prompt.contains(rule), "{rule}");
    }
}

/// Until a task comes, only the root rule files are read.
#[test]
fn the_repo_prompt_reads_only_the_rule_files_until_the_next_command() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let prompt = repo_instruction_prompt(r"C:\repos\app");
    for part in [
        "Read only README.md, AGENTS.md and CLAUDE.md",
        "keep the repo rules",
        "Read no other file",
        "docs/",
    ] {
        assert!(prompt.contains(part), "{part}");
    }
    assert!(prompt.ends_with("Once it arrives, read files as usual."));
}

/// Owner 2026-10-31: the one backend prompt that follows the UI language (the model answers in
/// the language of the thread's first message); its folder reads back in either.
#[test]
fn the_repo_prompt_follows_the_ui_language() {
    let th = {
        let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
        repo_instruction_prompt(r"C:\repos\app")
    };
    assert!(
        th.starts_with(r"เข้าไปที่โฟลเดอร์ C:\repos\app แล้วรอคำสั่ง"),
        "{th}"
    );
    assert!(th.contains("ห้ามแก้ไขหรือสร้างไฟล์"), "{th}");
    let en = {
        let _en = bot::i18n::scoped(bot::i18n::Lang::En);
        repo_instruction_prompt(r"C:\repos\app")
    };
    assert!(
        en.starts_with(r"Go into repo C:\repos\app and wait for instructions."),
        "{en}"
    );
    assert!(
        !en.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)),
        "{en}"
    );
    for prompt in [&th, &en] {
        assert_eq!(pending_repo_path(prompt), Some(r"C:\repos\app"));
    }
}

/// The Thai wording's head line alone still reads back.
#[test]
fn the_thai_wording_is_accepted() {
    let legacy = r"เข้าไปที่โฟลเดอร์ C:\old\path แล้วรอคำสั่ง อ่านเฉพาะ README.md";
    assert_eq!(pending_repo_path(legacy), Some(r"C:\old\path"));
}

/// The folder is read back out of the prompt.
#[test]
fn the_repo_prompt_names_its_folder_on_the_way_back_in() {
    for repo in [
        r"C:\repos\app",
        r"C:\1\_Work\App",
        r"D:\a b\c-d_e",
        "/home/user/proj",
    ] {
        assert_eq!(
            pending_repo_path(&repo_instruction_prompt(repo)),
            Some(repo)
        );
    }
}

/// The bare English head line still reads back.
#[test]
fn the_bare_english_wording_is_accepted() {
    let bare = r"Go into repo C:\old\path and wait for instructions.";
    assert_eq!(pending_repo_path(bare), Some(r"C:\old\path"));
}

#[test]
fn a_pending_folder_is_read_from_the_first_line_of_the_trimmed_prompt() {
    let prompt = format!("\n  {}\nmore", repo_instruction_prompt(r"C:\x"));
    assert_eq!(pending_repo_path(&prompt), Some(r"C:\x"));
    assert_eq!(pending_repo_path("เข้าไปที่โฟลเดอร์ C:\\x\n แล้วรอคำสั่ง"), None);
    let late = format!("please {}", repo_instruction_prompt(r"C:\x"));
    assert_eq!(pending_repo_path(&late), None);
}

/// The regex's `.+?`: at least one char, up to the earliest suffix, then trimmed.
#[test]
fn a_pending_folder_runs_to_the_earliest_suffix() {
    let twice = "เข้าไปที่โฟลเดอร์ A แล้วรอคำสั่ง B แล้วรอคำสั่ง";
    assert_eq!(pending_repo_path(twice), Some("A"));
    let padded = "เข้าไปที่โฟลเดอร์  C:\\x  แล้วรอคำสั่ง";
    assert_eq!(pending_repo_path(padded), Some(r"C:\x"));
    // An empty folder is no match, so the folder runs on to the next suffix.
    let empty = "เข้าไปที่โฟลเดอร์  แล้วรอคำสั่ง B แล้วรอคำสั่ง";
    assert_eq!(pending_repo_path(empty), Some("แล้วรอคำสั่ง B"));
}

#[test]
fn a_blank_or_unfinished_pending_folder_is_none() {
    for prompt in [
        "",
        "hello",
        "เข้าไปที่โฟลเดอร์ ",
        "เข้าไปที่โฟลเดอร์    แล้วรอคำสั่ง",
        "Go into repo  and wait for instructions.",
        r"Go into repo C:\x and wait for instructions",
    ] {
        assert_eq!(pending_repo_path(prompt), None, "{prompt:?}");
    }
}
