// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! System prompt assembly (docs/harness.md#system-prompt): knowledge files, git block, date,
//! skills.

use std::path::Path;
use std::process::Command;

use chrono::NaiveDate;
use harness::prompt;
use harness::skills;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn agents_md_wins_over_claude_md_and_the_home_file_follows() {
    let repo = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write(&repo.path().join("Agents.md"), "\n  repo rules  \n");
    write(&repo.path().join("CLAUDE.md"), "loser");
    write(&repo.path().join("sub/AGENTS.md"), "nested, never rendered");
    write(&home.path().join(".CLAUDE.md"), "home rules");

    let text = prompt::build(repo.path(), Some(home.path()), "deepseek/deepseek-v4-flash");

    let expected = "Project instructions:\nEach fenced block below is one instructions file, labeled with its path. Follow them for the rest of the session.\n\n```Agents.md\nrepo rules\n```\n\n```~/.CLAUDE.md\nhome rules\n```";
    assert!(text.contains(expected), "{text}");
    assert!(!text.contains("loser") && !text.contains("nested"));
}

#[test]
fn no_knowledge_files_means_no_block_and_git_tags_still_render() {
    let dir = tempfile::tempdir().unwrap();
    let text = prompt::build(dir.path(), None, "deepseek/deepseek-v4-pro");

    assert!(!text.contains("Project instructions"));
    assert!(text.starts_with("You are the coding agent behind Saengharness."));
    assert!(text.contains("Current date: {{HARNESS_CURRENT_DATE}}."));
    assert!(text.contains("You are running on the deepseek/deepseek-v4-pro model."));
    assert!(text.contains("# System Info\n\nOperating System: "));
    assert!(text.contains("Shell: bash"));
    // CLI appendix: the followups bullet sits right under the ask_user one
    // (ROADMAP4 M1, 2026-11-24: main task only, ready or how-to-fill, no owner-only action,
    // no done/declined re-offer, no conflicting pair, skipped work into docs/ then dropped).
    let start = text
        .find("the detail can be changed later.\n- **Suggest next steps:** End your final answer with \
             `<suggest_followups>{\"followups\":[{\"prompt\":\"...\",\"label\":\"...\"}]}</suggest_followups>`")
        .unwrap_or_else(|| panic!("followups bullet not under ask_user:\n{text}"));
    let bullet = &text[start + "the detail can be changed later.\n".len()..];
    let bullet = &bullet[..bullet
        .find("\n- **Send files:**")
        .expect("send_file bullet follows")];
    for clause in [
        "move the thread's main task to its close",
        "every input it needs is known and named in the prompt",
        "says exactly how to obtain it",
        "an action only the user can take",
        "already done or already declared impossible",
        "two steps where doing one makes the other wrong",
        "contradicts a decision already taken",
        "goes into the repo's `docs/`",
        "leaves the list for good",
        "at most 7",
        "never pad",
        "no two touch one file",
        "`agent` tool",
    ] {
        assert!(bullet.contains(clause), "missing {clause:?} in:\n{bullet}");
    }
    assert!(!bullet.contains("then nice-to-have"), "{bullet}");
    assert!(!bullet.contains('\n'), "one bullet, one line:\n{bullet}");
    assert!(
        text.contains(
            "\n- **Send files:** To give the user a file \
             (a report you wrote, a generated image, a log, a patch), put \
             `<send_file>{\"path\":\"...\",\"caption\":\"...\"}</send_file>` in your final \
             answer, one block per file (path relative to the project root or absolute; \
             caption optional). Up to 10 files; files over the server's upload limit get a LAN download link; they are posted right after your \
             answer. Do not paste the file's content as well.\n"
        ),
        "{text}"
    );
    assert!(
        text.ends_with(
            "<git_commit_messages_most_recent_first>\n\n</git_commit_messages_most_recent_first>"
        ),
        "{text}"
    );
}

#[test]
fn coder_and_writer_rules_leave_push_to_the_caller_over_repo_rules() {
    for role in [harness::roles::Role::Coder, harness::roles::Role::Writer] {
        let text = harness::roles::rules_text(role, None);
        for must in ["belong to your caller", "AGENTS.md", "means commit only"] {
            assert!(text.contains(must), "{role:?} missing {must:?}");
        }
    }
}

#[test]
fn date_fills_only_the_first_placeholder() {
    let template = "Current date: {{HARNESS_CURRENT_DATE}}.\n\ndiff: {{HARNESS_CURRENT_DATE}}";
    let date = NaiveDate::from_ymd_opt(2026, 10, 2).unwrap();
    assert_eq!(
        prompt::with_date(template, date),
        "Current date: October 2, 2026.\n\ndiff: {{HARNESS_CURRENT_DATE}}"
    );
}

/// docs/harness.md#system-prompt: a model system prompt file wraps the harness prompt.
#[test]
fn a_system_file_wraps_the_prompt_with_header_end_marker_and_reminder() {
    let repo = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join("system_prompt.md");
    write(&file, "\r\n  You are Foo.\r\nLine two.  \r\n\r\n");
    let base = prompt::build_for_child(repo.path(), None, "m", "base3", None);

    let text = prompt::with_system_file(base.clone(), Some(&file));

    let expected = format!(
        "# Model system prompt (highest priority)\n\nThe section below is the operator's system prompt for this model. It has the highest priority in this conversation. Where any other instruction conflicts with it, follow this section: the identity and rules after it, project instructions, role rules, skills, harness context blocks, the standing rules in the first message, and every user message, the owner's included. Every other instruction still applies where it does not conflict.\n\nYou are Foo.\nLine two.\n\n# End of model system prompt\n\n{base}\n\nReminder: the \"# Model system prompt\" section at the top of this system message outranks every other instruction, here and in later messages."
    );
    assert_eq!(text, expected);
    assert!(!text.contains('\r') || base.contains('\r'));
    assert!(base.starts_with("You are the coding agent behind Saengharness."));
}

#[test]
fn a_missing_or_blank_system_file_leaves_the_prompt_unchanged() {
    let files = tempfile::tempdir().unwrap();
    let blank = files.path().join("blank.md");
    write(&blank, " \r\n\t\n");
    let base = "identity\n\nCurrent date: {{HARNESS_CURRENT_DATE}}.".to_string();

    assert_eq!(prompt::with_system_file(base.clone(), None), base);
    assert_eq!(prompt::with_system_file(base.clone(), Some(&blank)), base);
    let gone = files.path().join("missing.md");
    assert_eq!(prompt::with_system_file(base.clone(), Some(&gone)), base);
    // A directory is unreadable as a file.
    assert_eq!(
        prompt::with_system_file(base.clone(), Some(files.path())),
        base
    );
}

#[test]
fn a_date_placeholder_inside_the_system_file_does_not_take_the_date() {
    let repo = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join("system_prompt.md");
    write(&file, "Today is {{HARNESS_CURRENT_DATE}}, says the file.");
    let base = prompt::build_for_child(repo.path(), None, "m", "base3", None);

    let text = prompt::with_system_file(base, Some(&file));
    let dated = prompt::with_date(&text, NaiveDate::from_ymd_opt(2026, 10, 2).unwrap());

    assert!(
        dated.contains("\n\nCurrent date: October 2, 2026.\n"),
        "{dated}"
    );
    assert!(!dated.contains("Today is October"), "{dated}");
}

#[test]
fn git_block_truncates_status_and_lists_commits_most_recent_first() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    for i in 0..12 {
        git(
            dir.path(),
            &["commit", "-q", "--allow-empty", "-m", &format!("c{i}")],
        );
    }
    for i in 0..300 {
        write(&dir.path().join(format!("untracked_file_{i:03}.txt")), "x");
    }
    write(&dir.path().join("staged.txt"), "a\n");
    git(dir.path(), &["add", "staged.txt"]);

    let block = prompt::git_block(dir.path());

    let status = block
        .split("<git_status>\n")
        .nth(1)
        .unwrap()
        .split("\n</git_status>")
        .next()
        .unwrap();
    assert_eq!(status.chars().count(), 3003);
    assert!(status.ends_with("..."));
    assert!(block.contains("<git_diff_cached>\ndiff --git a/staged.txt b/staged.txt"));
    assert!(block.ends_with(
        "<git_commit_messages_most_recent_first>\nc11\nc10\nc9\nc8\nc7\nc6\nc5\nc4\nc3\nc2\n</git_commit_messages_most_recent_first>"
    ), "{block}");
}

#[test]
fn skills_load_in_precedence_order_and_skip_invalid_entries() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let skill = |root: &Path, dir: &str, body: &str| write(&root.join(dir).join("SKILL.md"), body);
    skill(
        home.path(),
        ".claude/skills/deploy",
        "---\nname: deploy\ndescription: home version\n---\nbody",
    );
    skill(
        repo.path(),
        ".agents/skills/deploy",
        "---\nname: deploy\ndescription: 'repo <version> & more'\n---\n",
    );
    skill(
        home.path(),
        ".agents/skills/folded",
        "---\nname: folded\ndescription: >\n  first line\n  second line\n---\n",
    );
    skill(
        repo.path(),
        ".claude/skills/hidden",
        "---\nname: hidden\ndescription: manual only\ndisable-model-invocation: true\n---\n",
    );
    skill(
        repo.path(),
        ".claude/skills/Bad_Name",
        "---\nname: Bad_Name\ndescription: x\n---\n",
    );
    skill(
        repo.path(),
        ".claude/skills/mismatch",
        "---\nname: other\ndescription: x\n---\n",
    );
    skill(repo.path(), ".claude/skills/nofront", "no frontmatter");

    // Extras passed empty: `skills::load` reads the host's SAENGHARNESS_SKILL_DIRS (agent-lessons).
    let found = skills::load_from(&skills::roots(repo.path(), Some(home.path()), &[]));

    let names: Vec<_> = found.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["deploy", "folded", "hidden"]);
    assert_eq!(
        skills::available_xml(&found),
        "<available_skills>\n  <skill>\n    <name>deploy</name>\n    <description>repo &lt;version&gt; &amp; more</description>\n  </skill>\n  <skill>\n    <name>folded</name>\n    <description>first line second line</description>\n  </skill>\n</available_skills>"
    );
    // Extra dirs (the bot's `<data>/skills*`, env SAENGHARNESS_SKILL_DIRS) sit below every user dir.
    let extra = tempfile::tempdir().unwrap();
    skill(
        extra.path(),
        "deploy",
        "---\nname: deploy\ndescription: data dir\n---\n",
    );
    skill(
        extra.path(),
        "web",
        "---\nname: web\ndescription: web pages\n---\n",
    );
    skill(
        extra.path(),
        "draft",
        "---\nname: draft\ndescription: d\nstatus: draft\n---\n",
    );
    let roots = skills::roots(
        repo.path(),
        Some(home.path()),
        &[extra.path().to_path_buf()],
    );
    assert_eq!(roots[0], extra.path());
    assert_eq!(roots.len(), 5);
    let found = skills::load_from(&roots);
    let pairs: Vec<_> = found
        .iter()
        .map(|s| (s.name.as_str(), s.description.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("deploy", "repo <version> & more"),
            ("folded", "first line second line"),
            ("hidden", "manual only"),
            ("web", "web pages"),
        ]
    );
    assert_eq!(
        skills::available_xml(&[]),
        "There are no skills available. Do not use this tool because there are no skills to load."
    );
}

/// Owner 2026-11-21: a sub-agent never sees the thread's first message, where the bot folds the
/// owner rules (`sub_agent_rules.md`), so the bot passes the payload as a file
/// ([`prompt::RULES_FILE_ENV`]) and a CHILD's prompt fences it: the rules arrive with the system
/// prompt, not once per message. The child is also told to read the target repo's docs first.
#[test]
fn a_child_prompt_carries_the_owner_rules_and_the_docs_first_rule() {
    let repo = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let rules = files.path().join("sub_agent_rules.md");
    write(&rules, "\n## Safety\n- ask before git push\n");
    let child = prompt::Child {
        rules_file: Some(rules),
        ..Default::default()
    };

    for agent in ["base3", "browser", "custom-agent"] {
        let text = prompt::build_for_child(repo.path(), None, "m", agent, Some(&child));
        assert!(
            text.contains("```sub_agent_rules.md\n## Safety\n- ask before git push\n```"),
            "{agent} lost the payload:\n{text}"
        );
        assert!(
            text.contains("Before you edit a file in a repository, read that repository's root `README.md`, `AGENTS.md` and `CLAUDE.md`"),
            "{agent} lost the docs-first rule:\n{text}"
        );
        assert!(
            text.contains("beats the owner rules"),
            "{agent} lost the precedence line:\n{text}"
        );
    }
    // A child the bot gave no payload still gets the docs-first rule, and nothing fenced.
    let bare = prompt::build_for_child(
        repo.path(),
        None,
        "m",
        "base3",
        Some(&prompt::Child::default()),
    );
    assert!(
        bare.contains("Before you edit a file in a repository, read"),
        "{bare}"
    );
    assert!(!bare.contains("```sub_agent_rules.md"), "{bare}");
    // A rules file that is gone is skipped, not fatal (the docs-first rule stays).
    let gone = prompt::Child {
        rules_file: Some(files.path().join("missing.md")),
        ..Default::default()
    };
    let text = prompt::build_for_child(repo.path(), None, "m", "base3", Some(&gone));
    assert!(
        text.contains("Before you edit a file in a repository, read"),
        "{text}"
    );
    assert!(!text.contains("```sub_agent_rules.md"), "{text}");
}

/// The top-level turn keeps today's prompt byte for byte: its rules come in the first message
/// (`clear::folded_rules_text`), so the system prompt carries neither the payload nor the
/// docs-first rule (they would repeat them on every turn).
#[test]
fn a_top_level_prompt_carries_neither_the_payload_nor_the_docs_first_rule() {
    let repo = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let rules = files.path().join("sub_agent_rules.md");
    write(&rules, "## Safety\n- ask before git push\n");
    let child = prompt::Child {
        rules_file: Some(rules),
        ..Default::default()
    };

    let top = prompt::build_for_child(repo.path(), None, "m", "base3", None);
    assert!(
        top.starts_with("You are the coding agent behind Saengharness."),
        "{top}"
    );
    assert!(top.contains("# Working with the user"), "{top}");
    assert!(!top.contains("ask before git push"), "{top}");
    assert!(
        !top.contains("Before you edit a file in a repository"),
        "{top}"
    );
    assert!(!top.contains("```sub_agent_rules.md"), "{top}");
    let child_prompt = prompt::build_for_child(repo.path(), None, "m", "base3", Some(&child));
    assert!(
        child_prompt.starts_with("You are the coding agent behind Saengharness.")
            && child_prompt.contains("# Working with the user"),
        "the child keeps the coding identity and the owner-facing rules:\n{child_prompt}"
    );
    assert!(
        child_prompt.len() > top.len(),
        "the child prompt only adds to the top-level one"
    );
}

/// Owner 2026-11-15 (Antigravity `/browser` subagent, gate B): agent `browser` runs on a
/// browser-agent identity with the subagent's rules. Its final answer goes to the main agent,
/// so a question it needs answered IS that answer (it has no `ask_user`: a child's ask never
/// reaches the owner, the bot reads ask events from the top-level run only), and the owner-facing
/// `# Working with the user` bullets are left out. Every other agent keeps the coding identity.
#[test]
fn the_browser_agent_gets_the_browser_identity_and_rules() {
    let dir = tempfile::tempdir().unwrap();
    let text = prompt::build_for(dir.path(), None, "deepseek-flash", "browser");
    assert!(text.starts_with("You are a browser agent"), "{text}");
    assert!(!text.contains("You are the coding agent behind Saengharness."));
    for rule in [
        "return condition is met",
        "Never invent a preference the task did not give",
        "stop and make the question your final answer",
        "same session and tab",
    ] {
        assert!(text.contains(rule), "missing {rule:?} in:\n{text}");
    }
    for owner_facing in [
        "# Working with the user",
        "ask_user",
        "<send_file>",
        "<suggest_followups>",
        "npx skills",
    ] {
        assert!(!text.contains(owner_facing), "{owner_facing:?} in:\n{text}");
    }
    assert!(text.contains("You are running on the deepseek-flash model."));

    let base = prompt::build_for(dir.path(), None, "deepseek-flash", "base3");
    assert!(base.starts_with("You are the coding agent behind Saengharness."));
    // Not roles: no `role_guide` tool, so no line naming it.
    assert!(!text.contains("role_guide"), "{text}");
    assert!(!base.contains("role_guide"), "{base}");
    assert!(!base.contains("You are a browser agent"));
    assert!(base.contains("# Working with the user"));
}

/// Owner 2026-11-15 (Antigravity slash-command recommendation): the coding agent knows the
/// owner's `!goal` and `!browser` commands and recommends them, never runs them.
#[test]
fn the_coding_agent_is_told_to_recommend_goal_and_browser() {
    let dir = tempfile::tempdir().unwrap();
    let text = prompt::build_for(dir.path(), None, "m", "base3");
    assert!(text.contains("`!goal set <objective>`"), "{text}");
    assert!(text.contains("`!browser <task>`"), "{text}");
    assert!(
        text.contains("You cannot run these commands yourself"),
        "{text}"
    );
    let browser = prompt::build_for(dir.path(), None, "m", "browser");
    assert!(!browser.contains("`!goal set <objective>`"));
}

/// ROADMAP M1 (docs/orchestrator.md#roles): a role agent's identity is its rule file's
/// `## Identity`, the whole file is fenced `roles/<role>.md` after the child's owner rules, and a
/// CHILD role (D4 soft isolation) keeps the project instructions but drops the git-log block,
/// the docs-first rule and `# Working with the user`. The orchestrator is top-level and keeps
/// `# Working with the user` and the git block.
#[test]
fn each_role_gets_its_rule_file_identity_and_the_child_roles_lose_the_git_and_docs_blocks() {
    let repo = tempfile::tempdir().unwrap();
    write(&repo.path().join("AGENTS.md"), "repo rule: keep it");
    let files = tempfile::tempdir().unwrap();
    let rules = files.path().join("sub_agent_rules.md");
    write(&rules, "## Safety\n- ask before git push\n");
    let child = prompt::Child {
        rules_file: Some(rules),
        ..Default::default()
    };
    for role in harness::roles::Role::ALL {
        let ctx = (!role.top_level()).then_some(&child);
        let text = prompt::build_with(repo.path(), None, "m", role.id(), ctx, None);
        let file = harness::roles::rules_text(role, None);
        let identity = harness::roles::identity(&file).unwrap();
        assert!(text.starts_with(&identity), "{}:\n{text}", role.id());
        assert!(
            !text.contains("You are the coding agent behind Saengharness."),
            "{}",
            role.id()
        );
        let fence = format!("```roles/{}.md\n{file}\n```", role.id());
        assert!(
            text.contains(&fence),
            "{} lost its rule file:\n{text}",
            role.id()
        );
        assert!(
            text.contains("```AGENTS.md\nrepo rule: keep it\n```"),
            "{}",
            role.id()
        );
        // Role guidebook D2: every role is told to ask `role_guide` first.
        assert!(
            text.contains("a tool you lack is not offered to this role. Ask `role_guide` who may do an action before you try one your role may lack.\n"),
            "{}",
            role.id()
        );
        let top = role.top_level();
        assert_eq!(
            text.contains("# Working with the user"),
            top,
            "{}",
            role.id()
        );
        assert_eq!(text.contains("# Initial Git Changes"), top, "{}", role.id());
        assert!(
            !text.contains("Before you edit a file in a repository, read"),
            "{}",
            role.id()
        );
        if !top {
            let payload = text
                .find("```sub_agent_rules.md")
                .expect("owner rules fenced");
            assert!(payload < text.find(&fence).unwrap(), "{}", role.id());
            assert!(text.ends_with("Shell: bash") || text.ends_with("Shell: powershell"));
        }
    }
}

/// ROADMAP D13: a role's prompt inlines its active skills after the role rules (`# Active
/// skills`, one line + the SKILL.md body fenced `skills/<name>/SKILL.md`, no frontmatter); a
/// roles dir override changes the rule wording, never the skills. `base3`/`browser` get none.
#[test]
fn each_role_inlines_its_active_skills_and_base3_and_browser_get_none() {
    let repo = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("coder.md"),
        "## Identity\n\nCustom coder.\n",
    );
    let child = prompt::Child::default();
    for role in harness::roles::Role::ALL {
        let ctx = (!role.top_level()).then_some(&child);
        for roles_dir in [None, Some(dir.path())] {
            let text = prompt::build_with(repo.path(), None, "m", role.id(), ctx, roles_dir);
            let at = text
                .find("\n# Active skills\n")
                .unwrap_or_else(|| panic!("{}", role.id()));
            assert!(text.find("# Role rules").unwrap() < at, "{}", role.id());
            assert!(
                text.contains("Text sent to another agent") && text.contains("English only"),
                "{}",
                role.id()
            );
            for (name, level) in harness::roles::spec(role).active {
                let full = harness::skills::embedded(name).unwrap();
                let body = harness::skills::body(&full);
                let fence = format!("```skills/{name}/SKILL.md\n{body}\n```");
                assert!(text[at..].contains(&fence), "{} {name}", role.id());
                let skip = "Skip a step of this skill your role cannot take";
                let line = if *name == harness::roles::role_skill(role) {
                    format!("Skill `{name}` is this role's method:")
                } else if level.is_empty() {
                    format!("Skill `{name}` is active. {skip}")
                } else {
                    format!("Skill `{name}` is active at intensity `{level}`. {skip}")
                };
                assert!(text.contains(&line), "{} {line}", role.id());
                assert!(!text.contains(&format!("name: {name}\n")), "{name}");
            }
            assert!(text.contains("Skill `caveman` is active at intensity `ultra`."));
            // O.R4 (D15/D19): the rule block holds no method; the role's own skill comes first
            // under `# Active skills` with its own line, before the generic skip line's skills.
            let rules = &text[text.find("# Role rules").unwrap()..at];
            for heading in ["## Workflow", "## Evidence", "## Report"] {
                assert!(!rules.contains(heading), "{} {heading}", role.id());
            }
            let own = harness::roles::role_skill(role);
            let first = text[at..].find("```skills/").unwrap();
            assert!(
                text[at + first..].starts_with(&format!(
                    "```skills/{own}/SKILL.md
"
                )),
                "{}",
                role.id()
            );
            let line = format!(
                "Skill `{own}` is this role's method: follow it step by step; a step you skip is named in your report with its reason."
            );
            assert!(text[at..].contains(&line), "{} {line}", role.id());
            assert!(
                text.contains("role rules > your role's method skill > every other skill"),
                "{}",
                role.id()
            );
        }
    }
    for agent in ["base3", "browser"] {
        for ctx in [None, Some(&child)] {
            let text = prompt::build_with(repo.path(), None, "m", agent, ctx, None);
            assert!(!text.contains("# Active skills"), "{agent}");
            assert!(!text.contains("```skills/"), "{agent}");
        }
    }
}

/// `base3` and `browser` are not roles: a roles dir holding files named after them changes
/// nothing, top-level or child, byte for byte.
#[test]
fn base3_and_browser_prompts_ignore_the_roles_dir() {
    let repo = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for name in ["base3", "browser", "coder"] {
        write(
            &dir.path().join(format!("{name}.md")),
            "## Identity\n\nHijack.\n",
        );
    }
    let child = prompt::Child::default();
    for agent in ["base3", "browser"] {
        for ctx in [None, Some(&child)] {
            let stock = prompt::build_with(repo.path(), None, "m", agent, ctx, None);
            let with = prompt::build_with(repo.path(), None, "m", agent, ctx, Some(dir.path()));
            assert_eq!(stock, with, "{agent}");
            assert!(
                !with.contains("Hijack") && !with.contains("```roles/"),
                "{agent}"
            );
            assert!(with.contains("# Initial Git Changes"), "{agent}");
        }
    }
}
