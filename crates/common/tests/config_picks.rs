//! `config::picks`: the runtime picks the bot writes into `config.toml` (dashboard) and the
//! reinstall carry that keeps them when install seeds the installed file from the repo copy
//! (owner 2026-11-01: "after restart everything starts over" = every install replaced them).

use common::config::picks::{self, Mode, RUNTIME_PICKS};
use common::config::profiles;

/// The installed file the bot wrote picks into (CRLF, like the owner's).
const OLD: &str = "[harness]\r\n\
default_profile = \"cc\"\r\n\
sub_agent_profile = \"cc_sonnet\"\r\n\
sub_agent_effort = \"low\"\r\n\
\r\n\
[provider_cc]\r\n\
base_url = \"http://c\"\r\n\
api_key = \"sk-old\"\r\n\
last_profile = \"cc\"\r\n\
\r\n\
[provider_gone]\r\n\
base_url = \"http://g\"\r\n\
last_profile = \"g1\"\r\n\
\r\n\
[profile_cc]\r\n\
provider = \"cc\"\r\n\
model = \"opus\"\r\n\
effort = \"medium\"\r\n\
\r\n\
[profile_cc_sonnet]\r\n\
provider = \"cc\"\r\n\
model = \"sonnet\"\r\n\
effort = \"high\"\r\n\
\r\n\
[profile_g1]\r\n\
provider = \"gone\"\r\n\
model = \"g\"\r\n\
effort = \"low\"\r\n";

/// The repo copy install seeds from: empty picks, `gone` + `g1` removed, a comment to keep.
const NEW: &str = "[anvil]\r\n\
default_profile = \"\" # thread default\r\n\
\r\n\
[provider_cc]\r\n\
base_url = \"http://c\"\r\n\
api_key = \"\"\r\n\
\r\n\
[profile_cc]\r\n\
provider = \"cc\"\r\n\
model = \"opus\"\r\n\
\r\n\
[profile_cc_sonnet]\r\n\
provider = \"cc\"\r\n\
model = \"sonnet\"\r\n";

#[test]
fn a_reinstall_keeps_every_pick_whose_target_still_exists() {
    let (text, report) = picks::carry(OLD, NEW).unwrap();
    let catalog = profiles::parse(std::path::Path::new("new.toml"), &text).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("cc"));
    assert!(
        !text.contains("sub_agent_"),
        "the retired 🧩 picks (owner 2026-11-28) are never carried: {text}"
    );
    let cc = catalog.providers.iter().find(|p| p.name == "cc").unwrap();
    assert_eq!(cc.last_profile.as_deref(), Some("cc"));
    assert_eq!(
        cc.api_key, "sk-old",
        "a blank repo key takes the runtime one"
    );
    let effort = |n: &str| {
        catalog
            .profiles
            .iter()
            .find(|p| p.name == n)
            .and_then(|p| p.effort.clone())
    };
    assert_eq!(effort("cc").as_deref(), Some("medium"));
    assert_eq!(effort("cc_sonnet").as_deref(), Some("high"));
    assert_eq!(
        report.carried,
        [
            "[anvil] default_profile",
            "[provider_cc] last_profile",
            "[provider_cc] api_key",
            "[profile_cc] effort",
            "[profile_cc_sonnet] effort",
        ]
    );
    assert!(
        text.contains("default_profile = \"cc\" # thread default\r\n"),
        "comment kept"
    );
    assert!(!text.replace("\r\n", "").contains('\n'), "CRLF kept");
}

/// Anvil rename (owner 2026-11-05): an installed file still on the old `[harness]` header carries
/// its picks into the new `[anvil]` one; one already on `[anvil]` carries as before.
#[test]
fn the_picks_cross_the_harness_to_anvil_rename() {
    let (text, report) = picks::carry(OLD, NEW).unwrap();
    assert!(!text.contains("[harness]"), "{text}");
    let catalog = profiles::parse(std::path::Path::new("new.toml"), &text).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("cc"));
    let renamed = OLD.replace("[harness]", "[anvil]");
    let (same, again) = picks::carry(&renamed, NEW).unwrap();
    assert_eq!(same, text);
    assert_eq!(again, report);
    // Both spellings in the installed file: `[anvil]` wins, as the loader reads it, whatever
    // the order; a seed still on the old header takes the pick there.
    let both = format!("[anvil]\r\ndefault_profile = \"cc_sonnet\"\r\n\r\n{OLD}");
    let (text, report) = picks::carry(&both, NEW).unwrap();
    let catalog = profiles::parse(std::path::Path::new("new.toml"), &text).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("cc_sonnet"));
    assert_eq!(
        report
            .carried
            .iter()
            .filter(|c| c.ends_with("default_profile"))
            .count(),
        1
    );
    let old_seed = NEW.replace("[anvil]", "[harness]");
    let (text, _) = picks::carry(&renamed, &old_seed).unwrap();
    assert!(
        text.starts_with("[harness]\r\ndefault_profile = \"cc\""),
        "{text}"
    );
}

#[test]
fn a_removed_profile_or_provider_is_never_resurrected() {
    let (text, report) = picks::carry(OLD, NEW).unwrap();
    assert!(!text.contains("provider_gone") && !text.contains("profile_g1"));
    assert_eq!(
        report.skipped,
        [
            ("[provider_gone] last_profile".to_string(), "section gone"),
            ("[profile_g1] effort".to_string(), "section gone"),
        ]
    );
    // A pick naming a profile the new file lacks is skipped, not written.
    let old = OLD.replace("default_profile = \"cc\"", "default_profile = \"g1\"");
    let (text, report) = picks::carry(&old, NEW).unwrap();
    let catalog = profiles::parse(std::path::Path::new("new.toml"), &text).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some(""));
    assert!(
        report
            .skipped
            .contains(&("[anvil] default_profile".to_string(), "profile gone")),
        "{:?}",
        report.skipped
    );
}

#[test]
fn an_empty_old_value_carries_nothing_and_a_repo_key_wins_over_the_old_key() {
    let old = OLD.replace("default_profile = \"cc\"", "default_profile = \"\"");
    let new = NEW.replace("api_key = \"\"", "api_key = \"sk-repo\"");
    let (text, report) = picks::carry(&old, &new).unwrap();
    let catalog = profiles::parse(std::path::Path::new("new.toml"), &text).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some(""));
    let cc = catalog.providers.iter().find(|p| p.name == "cc").unwrap();
    assert_eq!(cc.api_key, "sk-repo", "fill-blank only: the repo key stays");
    assert!(!report.carried.iter().any(|c| c.contains("api_key")));
    // Same text twice: nothing to carry, the new text comes back byte-identical.
    let (same, report) = picks::carry(NEW, NEW).unwrap();
    assert_eq!(same, NEW);
    assert!(report.carried.is_empty());
}

#[test]
fn a_broken_file_is_an_error_naming_which_side() {
    let err = picks::carry("[harness\n", NEW).unwrap_err().to_string();
    assert!(err.contains("installed config.toml"), "{err}");
    let err = picks::carry(OLD, "[harness\n").unwrap_err().to_string();
    assert!(err.contains("new config.toml"), "{err}");
}

/// 2026-11-04 (`craft: server failed error=program not found on PATH: craft-anything-cli`): boot
/// points `[craft]` / `[rea] command` at the copies it extracted, a reinstall seeded the repo's
/// PATH form back and the current VERSION marker never wrote them again.
#[test]
fn a_reinstall_keeps_the_vendored_tool_commands() {
    let old = "[craft]\r\ncommand = \"C:/data/vendor/craft-anything/craft-anything-cli.exe mcp\"\r\n\
               \r\n[rea]\r\ncommand = \"node C:/data/vendor/rea/rea.mjs mcp\"\r\n\
               \r\n[computer]\r\ncommand = \"C:/data/vendor/cua-driver/cua-driver.exe mcp\"\r\n";
    let new = "[craft]\r\ncommand = \"craft-anything-cli mcp\"\r\nprovider = \"craft\"\r\n\
               \r\n[rea]\r\ncommand = \"\"\r\n\
               \r\n[computer]\r\ncommand = \"cua-driver mcp\"\r\n";
    let (text, report) = picks::carry(old, new).unwrap();
    assert_eq!(
        report.carried,
        ["[craft] command", "[rea] command", "[computer] command"]
    );
    assert!(
        text.contains("command = \"C:/data/vendor/craft-anything/craft-anything-cli.exe mcp\"")
            && text.contains("command = \"node C:/data/vendor/rea/rea.mjs mcp\"")
            && text.contains("command = \"C:/data/vendor/cua-driver/cua-driver.exe mcp\"")
            && text.contains("provider = \"craft\""),
        "{text}"
    );
}

#[test]
fn the_list_holds_the_dashboard_picks_and_the_key_card() {
    let names: Vec<String> = RUNTIME_PICKS.iter().map(|p| p.to_string()).collect();
    assert_eq!(
        names,
        [
            "[anvil] default_profile",
            "[anvil] system_prompt",
            "[provider_*] last_profile",
            "[provider_*] api_key",
            "[profile_*] effort",
            "[craft] command",
            "[rea] command",
            "[computer] command",
            "[rust_anything] command",
        ]
    );
    assert!(
        RUNTIME_PICKS
            .iter()
            .all(|p| (p.key == "api_key") == (p.mode == Mode::FillBlank))
    );
    assert!(picks::covers("anvil", "default_profile"));
    assert!(
        !picks::covers("anvil", "sub_agent_effort"),
        "retired 2026-11-28"
    );
    assert!(
        !picks::covers("anvil", "sub_agent_profile"),
        "retired 2026-11-28"
    );
    assert!(picks::covers("profile_x", "effort"));
    assert!(picks::covers("provider_x", "last_profile"));
    assert!(!picks::covers("profile_x", "model"));
    assert!(!picks::covers("anvil", "model"));
    // The old header still holds the same picks.
    assert!(picks::covers("harness", "default_profile"));
    assert!(!picks::covers("harness", "model"));
}
