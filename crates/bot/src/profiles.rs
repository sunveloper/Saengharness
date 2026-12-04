//! The profile a harness thread runs: the one resolver ([`profile_for`]) every renderer and the
//! turn read, the boot [`seed`] of `[provider_*]` / `[profile_*]` from the old harness keys, and
//! the boot [`migrate_flat`] of the retired `[harness] openai_*` keys.
//! See docs/harness.md "Profiles".

use std::fs;
use std::path::{Path, PathBuf};

use common::config::Settings;
use common::config::keys::{self, StrKey};
use common::config::profiles::{self, Catalog, PROFILE_PREFIX, PROVIDER_PREFIX, Profile, Provider};
use common::config::write::{self, Change, Value};
use common::config::{file, legacy};

use crate::cc_api::request::EFFORTS;
use crate::t;

pub use crate::harness::DEEPSEEK_BASE_URL;

/// `<session dir>/profile.txt`: the thread's picked profile name.
pub const PROFILE_FILE: &str = "profile.txt";
/// [`PROFILE_FILE`] as a [`crate::model_resolve::ThreadStore`] pin name.
pub const PROFILE_PIN: &str = "profile";
/// `<session dir>/harness_effort.txt`: the thread's pinned effort as `<profile>:<level>`.
pub const EFFORT_FILE: &str = "harness_effort.txt";
/// [`EFFORT_FILE`] as a [`crate::model_resolve::ThreadStore`] pin name.
pub const EFFORT_PIN: &str = "harness_effort";
/// Default pair names ([`profiles::defaults`]) [`seed`] fills from the old backend keys.
pub const DEEPSEEK: &str = "deepseek";
pub const LLAMACPP: &str = "llamacpp";
/// The legacy name for `[llamacpp] base_url`; read only when that is unset.
pub const LLAMA_URL_OLD_KEY: StrKey = StrKey::new("LLAMACPP_URL", "");

/// Where the picked profile came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The thread's `profile.txt`.
    Pinned,
    /// `[anvil] default_profile`.
    Default,
    /// The first `[profile_*]` in the file.
    First,
}

/// A profile and the provider it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub profile: Profile,
    pub provider: Provider,
    pub source: Source,
}

/// `pinned` while the catalog still has it, else `default`, else the first profile. `Err` is the
/// owner-facing reply when the file has no profile.
pub fn resolve(catalog: &Catalog, pinned: Option<&str>, default: &str) -> Result<Resolved, String> {
    let find = |name: &str| catalog.profiles.iter().find(|p| p.name == name);
    let (profile, source) = pinned
        .and_then(|n| find(n).map(|p| (p, Source::Pinned)))
        .or_else(|| find(default).map(|p| (p, Source::Default)))
        .or_else(|| catalog.profiles.first().map(|p| (p, Source::First)))
        .ok_or_else(|| {
            t!(
                th: format!(
                    "❌ ยังไม่มี profile ใน `config.toml` — เพิ่ม `[{PROVIDER_PREFIX}<name>]` (base_url, api_key) และ `[{PROFILE_PREFIX}<name>]` (provider, model)"
                ),
                en: format!(
                    "❌ No profile in `config.toml` yet — add `[{PROVIDER_PREFIX}<name>]` (base_url, api_key) and `[{PROFILE_PREFIX}<name>]` (provider, model)"
                )
            )
        })?;
    if source != Source::Pinned
        && let Some(gone) = pinned
    {
        tracing::warn!(
            pinned = gone,
            profile = %profile.name,
            reason = "pinned profile not in config.toml",
            "profiles: pin fell back"
        );
    }
    // A profile always names a provider: `profiles::parse` rejects one that does not.
    let provider = catalog
        .providers
        .iter()
        .find(|p| p.name == profile.provider)
        .cloned()
        .ok_or_else(|| {
            t!(
                th: format!("❌ `[{PROFILE_PREFIX}{}]` ไม่มี provider", profile.name),
                en: format!("❌ `[{PROFILE_PREFIX}{}]` has no provider", profile.name)
            )
        })?;
    Ok(Resolved {
        profile: profile.clone(),
        provider,
        source,
    })
}

/// The efforts `provider` offers for `model` on the ⚡ selects (empty when `provider.efforts` is
/// empty: no ⚡ select).
pub fn offered_efforts<'a>(provider: &'a Provider, _model: &str) -> Vec<&'a str> {
    provider.efforts.iter().map(String::as_str).collect()
}

/// The provider's `efforts` for `model` ([`offered_efforts`]), else the full [`EFFORTS`] ladder.
fn effort_ladder<'a>(provider: &'a Provider, model: &str) -> Vec<&'a str> {
    if provider.efforts.is_empty() {
        EFFORTS.to_vec()
    } else {
        offered_efforts(provider, model)
    }
}

/// The effort a pin (`<profile>:<level>`) sets for `r`: `Some(None)` = the profile sent no
/// effort, `Some(Some(level))` = a level on the provider's ladder, `None` = no usable pin (none,
/// no colon, another profile's, or a level off the ladder).
pub fn pinned_effort(r: &Resolved, pin: Option<&str>) -> Option<Option<String>> {
    let (name, level) = pin?.trim().rsplit_once(':')?;
    let (name, level) = (name.trim(), level.trim());
    if name != r.profile.name {
        return None;
    }
    if level.is_empty() {
        return Some(None);
    }
    effort_ladder(&r.provider, &r.profile.model)
        .contains(&level)
        .then(|| Some(level.to_string()))
}

/// `r` with the pinned effort ([`pinned_effort`]) in place of the profile's own; unchanged when
/// the pin does not apply.
pub fn apply_effort_pin(mut r: Resolved, pin: Option<&str>) -> Resolved {
    if let Some(effort) = pinned_effort(&r, pin) {
        r.profile.effort = effort;
    }
    r
}

/// The [`EFFORT_FILE`] content that pins `r`'s current effort: `<profile>:<level>`, empty level =
/// none.
pub fn effort_pin_value(r: &Resolved) -> String {
    format!(
        "{}:{}",
        r.profile.name,
        r.profile.effort.as_deref().unwrap_or("")
    )
}

/// [`resolve`] of `config_file` (read on every call: panels change it at runtime) with
/// `explicit` (an `anvil:<name>` backend value) else the pin in `session_dir`'s
/// [`PROFILE_FILE`], and `default` = `[anvil] default_profile`. With no `explicit` profile it
/// also applies the thread's effort pin ([`EFFORT_FILE`]).
pub fn profile_for(
    config_file: &Path,
    session_dir: &Path,
    explicit: Option<&str>,
    default: &str,
) -> Result<Resolved, String> {
    let read = |file: &str| {
        fs::read_to_string(session_dir.join(file))
            .ok() // silent-ok: no pin file = the thread never pinned that
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    };
    let pinned = explicit.map(str::to_string).or_else(|| read(PROFILE_FILE));
    let effort_pin = if explicit.is_none() {
        read(EFFORT_FILE)
    } else {
        None
    };
    Profiles::new(config_file, default)
        .for_thread(pinned.as_deref())
        .map(|(_, r)| apply_effort_pin(r, effort_pin.as_deref()))
}

/// The sub-agent profiles the harness `agent` tool offers: every `[profile_*]` that resolves,
/// file order, as `(name, model)` — the rows a turn sends in `SAENGHARNESS_AGENT_PROFILES` and the
/// models card offers the owner.
pub fn sub_agent_rows(catalog: &Catalog) -> Vec<(String, String)> {
    catalog
        .profiles
        .iter()
        .filter_map(|p| resolve(catalog, Some(&p.name), "").ok()) // silent-ok: a profile naming no provider is refused on its own turn
        .filter(|r| r.source == Source::Pinned)
        .map(|r| (r.profile.name.clone(), r.profile.model.clone()))
        .collect()
}

/// The profile a sub agent on `name` runs (its `agent.json` `profile`): `name`'s `[profile_*]`
/// when it resolves, at the profile's own effort; the caller applies the child's `agent.json`
/// `effort` ([`with_effort`]). `None` = the file has no such profile. One resolver: the turn's
/// agent env ([`Backends::agent_env`](crate::backends::Backends)), the sub agent's ⏳ card and the
/// models card read it.
pub fn sub_agent_profile(catalog: &Catalog, name: &str) -> Option<Resolved> {
    resolve(catalog, Some(name), "")
        .ok() // silent-ok: a profile naming no provider is refused on its own turn
        .filter(|r| r.source == Source::Pinned)
}

/// `r` at `effort` (a child's `agent.json` `effort`, contract f of
/// docs/designs/sub-agent-model-selection.md): `Some` replaces the profile's own level; `None`
/// keeps it (an older `agent.json` or a child at its profile's effort).
pub fn with_effort(mut r: Resolved, effort: Option<&str>) -> Resolved {
    if let Some(level) = effort.map(str::trim).filter(|l| !l.is_empty()) {
        r.profile.effort = Some(level.to_string());
    }
    r
}

/// `provider`'s pick: its `last_profile` while the file still has it under that provider, else
/// its first profile. `Err` = the owner-facing refusal of a provider the file lacks or has no
/// profile for. One resolver: the backend's 🏢 select, the models card's and the eval
/// picker's read it.
pub fn provider_pick(catalog: &Catalog, provider: &str) -> Result<String, String> {
    let Some(found) = catalog.providers.iter().find(|p| p.name == provider) else {
        let names: Vec<&str> = catalog.providers.iter().map(|p| p.name.as_str()).collect();
        return Err(t!(
            th: format!("❌ ไม่มี provider `{provider}` ใน `config.toml` — มี: {}", names.join(", ")),
            en: format!("❌ No provider `{provider}` in `config.toml` — have: {}", names.join(", ")),
        ));
    };
    let mut own = catalog.profiles.iter().filter(|p| p.provider == provider);
    found
        .last_profile
        .as_deref()
        .filter(|last| own.clone().any(|p| p.name == *last))
        .map(str::to_string)
        .or_else(|| own.next().map(|p| p.name.clone()))
        .ok_or_else(|| {
            t!(
                th: format!("❌ provider `{provider}` ยังไม่มี profile"),
                en: format!("❌ Provider `{provider}` has no profile"),
            )
        })
}

/// A provider on this machine or the LAN (`base_url` host loopback, `localhost` or a private
/// address): the eval treats its profiles as the local server.
pub fn is_local(provider: &Provider) -> bool {
    use std::net::IpAddr;
    let Ok(url) = reqwest::Url::parse(provider.base_url.trim()) else {
        return false; // silent-ok: a blank or bad base_url is no local server
    };
    let host = url.host_str().unwrap_or_default(); // silent-ok: no host = not local
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local(),
        Err(_) => false, // silent-ok: a domain other than localhost is not local
    }
}

/// Splits [`label`]'s parts; no model id has it, so the badge passes a label through unchanged.
pub const LABEL_SEP: &str = " · ";

/// `Claude · Opus 5.5`: the provider and model display names ([`crate::backend_taxonomy`]), as the
/// badge, the thread name, the dashboard and `!model` show it.
pub fn label(r: &Resolved) -> String {
    crate::backend_taxonomy::resolved_label(&r.provider, &r.profile)
}

/// The renderers' handle on the profile file: `fallback` = the boot `[anvil] default_profile`,
/// used only when the file has no such key.
#[derive(Debug, Clone)]
pub struct Profiles {
    config_file: PathBuf,
    fallback: String,
}

impl Profiles {
    pub fn new(config_file: &Path, fallback: &str) -> Self {
        Self {
            config_file: config_file.to_path_buf(),
            fallback: fallback.trim().to_string(),
        }
    }

    /// The `config.toml` the catalog is read from (the ⚙️ profile panel writes it).
    pub fn config_file(&self) -> &Path {
        &self.config_file
    }

    /// The file's catalog and what a thread with `pinned` runs ([`resolve`]); `None` = a new
    /// thread.
    pub fn for_thread(&self, pinned: Option<&str>) -> Result<(Catalog, Resolved), String> {
        let catalog = profiles::read(&self.config_file).map_err(|e| {
            t!(
                th: format!("❌ อ่าน profile ไม่ได้: {e}"),
                en: format!("❌ Cannot read the profile: {e}")
            )
        })?;
        let default = catalog.default_profile.as_deref().unwrap_or(&self.fallback);
        let resolved = resolve(&catalog, pinned, default)?;
        Ok((catalog, resolved))
    }

    /// Writes `[anvil] default_profile` (`None` = empty: the first profile) and, for a name,
    /// its provider's `last_profile`, in one write; a name the file has no `[profile_*]` for is
    /// refused with the names it has.
    pub fn set_default(&self, name: Option<&str>) -> Result<(), String> {
        let name = name.map(str::trim).unwrap_or_default(); // silent-ok: None = clear the default
        let mut changes = vec![Change::Set(
            profiles::ANVIL_SECTION.into(),
            profiles::DEFAULT_PROFILE.into(),
            name.into(),
        )];
        if !name.is_empty() {
            let (catalog, _) = self.for_thread(None)?;
            known(&catalog, name)?;
            if let Some(profile) = catalog.profiles.iter().find(|p| p.name == name) {
                changes.push(Change::Set(
                    format!("{PROVIDER_PREFIX}{}", profile.provider),
                    profiles::LAST_PROFILE_KEY.into(),
                    name.into(),
                ));
            }
        }
        write::apply(&self.config_file, &changes)
            .map(drop)
            .map_err(|e| {
                t!(
                    th: format!("❌ บันทึก default profile ไม่ได้: {e}"),
                    en: format!("❌ Cannot save the default profile: {e}")
                )
            })
    }

    /// [`Self::set_default`] of `provider`'s `last_profile` while the file still has it under that
    /// provider, else its first profile; returns the picked name. A provider the file lacks, or one
    /// without a profile, is refused before any write.
    pub fn set_provider(&self, provider: &str) -> Result<String, String> {
        let (catalog, _) = self.for_thread(None)?;
        let picked = provider_pick(&catalog, provider)?;
        self.set_default(Some(&picked))?;
        Ok(picked)
    }

    /// Writes `[profile_<name>] effort` (`None` = remove the key: the provider default); a profile
    /// the file lacks or a level outside its provider's `efforts` ([`EFFORTS`] when that is
    /// empty) is refused before any write.
    pub fn set_effort(&self, name: &str, effort: Option<&str>) -> Result<(), String> {
        let (catalog, _) = self.for_thread(None)?;
        known(&catalog, name)?;
        let allowed: Vec<&str> = catalog
            .profiles
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| {
                catalog
                    .providers
                    .iter()
                    .find(|v| v.name == p.provider)
                    .map(|v| effort_ladder(v, &p.model))
            })
            .unwrap_or_else(|| EFFORTS.to_vec()); // silent-ok: no efforts key = the full ladder
        if let Some(level) = effort.filter(|level| !allowed.contains(level)) {
            let allowed = allowed.join(", ");
            return Err(t!(
                th: format!("❌ effort `{level}` ไม่รู้จัก — ใช้ได้: {allowed}"),
                en: format!("❌ Unknown effort `{level}` — allowed: {allowed}"),
            ));
        }
        let section = format!("{PROFILE_PREFIX}{name}");
        let change = match effort {
            Some(level) => Change::Set(section, "effort".into(), level.into()),
            None => Change::Unset(section, "effort".into()),
        };
        write::apply(&self.config_file, &[change])
            .map(drop)
            .map_err(|e| {
                t!(
                    th: format!("❌ บันทึก effort ไม่ได้: {e}"),
                    en: format!("❌ Could not save effort: {e}"),
                )
            })
    }
}

/// `Err` = the owner-facing refusal of a profile name `catalog` lacks.
pub fn known(catalog: &Catalog, name: &str) -> Result<(), String> {
    if catalog.profiles.iter().any(|p| p.name == name) {
        return Ok(());
    }
    let names: Vec<&str> = catalog.profiles.iter().map(|p| p.name.as_str()).collect();
    Err(t!(
        th: format!(
            "❌ ไม่มี profile `{name}` ใน `config.toml` — มี: {}",
            names.join(", ")
        ),
        en: format!(
            "❌ No profile `{name}` in `config.toml` — available: {}",
            names.join(", ")
        )
    ))
}

/// Boot, after startup repair added the default pairs ([`profiles::defaults`]): fills the old
/// backend keys into them, in one write. The retired top-level [`legacy::RETIRED_DEEPSEEK`]
/// line of `config_file` (owner, 2026-10-26): a non-blank value always replaces pair
/// `deepseek`'s `api_key` (+ `[anvil] model` when set), then the line goes; a blank one only
/// goes. `[llamacpp] base_url` fills pair `llamacpp` while its `base_url` is still the default.
/// Returns the filled names; values are never logged (keys). The retired z.ai keys move in
/// [`migrate_flat`].
pub fn seed(config_file: &Path, settings: &Settings) -> Result<Vec<String>, String> {
    let catalog = profiles::read(config_file).map_err(|e| e.to_string())?;
    let defaults = profiles::defaults().map_err(|e| e.to_string())?;
    let get = |key: StrKey| Some(settings.str(key).trim().to_string()).filter(|v| !v.is_empty());
    let mut changes = Vec::new();
    let mut names = Vec::new();
    if let Some((line, value)) = flat_deepseek(config_file)? {
        if !value.is_empty() {
            let model = get(keys::ANVIL_MODEL);
            changes.extend(fill(
                &catalog,
                &defaults,
                DEEPSEEK,
                DEEPSEEK,
                [None, Some(value), model],
            )?);
            names.push(DEEPSEEK.to_string());
        }
        changes.push(Change::Drop(line));
    }
    let default_url = provider(&defaults, LLAMACPP).map(|p| p.base_url.as_str());
    if let Some(url) = get(keys::LLAMACPP_BASE_URL).or_else(|| get(LLAMA_URL_OLD_KEY))
        && Some(url.as_str()) != default_url
        && provider(&catalog, LLAMACPP).is_none_or(|p| Some(p.base_url.as_str()) == default_url)
    {
        changes.extend(fill(
            &catalog,
            &defaults,
            LLAMACPP,
            LLAMACPP,
            [Some(url), None, None],
        )?);
        names.push(LLAMACPP.to_string());
    }
    if changes.is_empty() {
        tracing::info!(
            reason = "no old harness key to fill",
            "profiles: nothing to seed"
        );
        return Ok(names);
    }
    write::apply(config_file, &changes).map_err(|e| e.to_string())?;
    tracing::info!(profiles = ?names, "profiles: seeded from old harness keys");
    Ok(names)
}

/// The retired top-level DeepSeek line of `path`: its TOML key as written (any case) and its
/// trimmed value; None when the file has none.
fn flat_deepseek(path: &Path) -> Result<Option<(String, String)>, String> {
    let entries = file::load(path).map_err(|e| e.to_string())?;
    Ok(entries
        .into_iter()
        .find(|e| e.name.eq_ignore_ascii_case(legacy::RETIRED_DEEPSEEK))
        .and_then(|e| {
            // `file::flatten` names a top-level key's location `top-level key '<key>'`.
            let key = e
                .location
                .strip_prefix("top-level key '")?
                .strip_suffix('\'')?;
            Some((key.to_owned(), e.value.trim().to_owned()))
        }))
}

/// The DeepSeek API key `!balance` and the smokes use: the first `[provider_*]` with a non-blank
/// `api_key` on [`profiles::DEEPSEEK_HOST`]; empty when none or the file is unreadable.
pub fn deepseek_key(config_file: &Path) -> String {
    match profiles::read(config_file) {
        Ok(catalog) => catalog
            .keyed(|_, host| host == profiles::DEEPSEEK_HOST)
            .map(|p| p.api_key.trim().to_owned())
            // silent-ok: no keyed DeepSeek provider is the normal no-key case
            .unwrap_or_default(),
        Err(error) => {
            tracing::warn!(%error, "profiles: DeepSeek key unreadable");
            String::new()
        }
    }
}

fn provider<'a>(catalog: &'a Catalog, name: &str) -> Option<&'a Provider> {
    catalog.providers.iter().find(|p| p.name == name)
}

/// The writes that make provider `name` + profile `profile` hold `[base_url, api_key, model]` where given; a provider or
/// profile `catalog` lacks is first written whole from `defaults` (a test or smoke temp config
/// skips startup repair).
fn fill(
    catalog: &Catalog,
    defaults: &Catalog,
    name: &str,
    profile: &str,
    values: [Option<String>; 3],
) -> Result<Vec<Change>, String> {
    let provider_section = format!("{PROVIDER_PREFIX}{name}");
    let profile_section = format!("{PROFILE_PREFIX}{profile}");
    let set = |section: &str, key: &str, value: Value| {
        Change::Set(section.to_string(), key.to_string(), value)
    };
    let missing = || format!("config.example.toml has no default pair `{name}` / `{profile}`");
    let mut changes = Vec::new();
    if provider(catalog, name).is_none() {
        let p = provider(defaults, name).ok_or_else(missing)?;
        changes.push(set(
            &provider_section,
            "base_url",
            p.base_url.as_str().into(),
        ));
        changes.push(set(&provider_section, "api_key", p.api_key.as_str().into()));
    }
    if !catalog.profiles.iter().any(|p| p.name == profile) {
        let p = defaults
            .profiles
            .iter()
            .find(|p| p.name == profile)
            .ok_or_else(missing)?;
        changes.push(set(&profile_section, "provider", name.into()));
        changes.push(set(&profile_section, "model", p.model.as_str().into()));
        let context = p.context_tokens.map(|n| n as i64);
        changes.extend(context.map(|n| set(&profile_section, "context_tokens", n.into())));
        let output = p.max_output_tokens.map(|n| n as i64);
        changes.extend(output.map(|n| set(&profile_section, "max_output_tokens", n.into())));
    }
    let [url, key, model] = values;
    changes.extend(url.map(|v| set(&provider_section, "base_url", v.into())));
    changes.extend(key.map(|v| set(&provider_section, "api_key", v.into())));
    changes.extend(model.map(|v| set(&profile_section, "model", v.into())));
    Ok(changes)
}

/// The writes for provider + profile `name` (`api_key` only when non-empty, `context_tokens`
/// only when set).
fn pair(name: &str, url: &str, key: &str, model: &str, context: Option<i64>) -> Vec<Change> {
    let provider = format!("{PROVIDER_PREFIX}{name}");
    let profile = format!("{PROFILE_PREFIX}{name}");
    let set = |section: &str, key: &str, value: Value| {
        Change::Set(section.to_string(), key.to_string(), value)
    };
    let mut changes = vec![set(&provider, "base_url", url.into())];
    if !key.is_empty() {
        changes.push(set(&provider, "api_key", key.into()));
    }
    changes.push(set(&profile, "provider", name.into()));
    changes.push(set(&profile, "model", model.into()));
    changes.extend(context.map(|n| set(&profile, "context_tokens", n.into())));
    changes
}

/// Writes provider + profile `name` into `config_file` in one write (smokes and tests build
/// their temp configs with it).
pub fn add(
    config_file: &Path,
    name: &str,
    url: &str,
    key: &str,
    model: &str,
    context: Option<i64>,
) -> Result<(), String> {
    write::apply(config_file, &pair(name, url, key, model, context))
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Boot, after [`seed`]: the retired `[anvil]` z.ai keys ([`legacy::RETIRED`]: base url, api
/// key, model; the old `[harness]` spelling too). When all three are non-empty and provider
/// [`ZAI`] has no `api_key` yet (the default repair adds, or no pair), they replace its url, key
/// and model ([`fill`]); every retired key present is then removed where it is written, all in
/// one write. Returns the removed names (current spelling); values are never logged (keys).
pub fn migrate_flat(config_file: &Path) -> Result<Vec<String>, String> {
    let entries = file::load(config_file).map_err(|e| e.to_string())?;
    // The name the loader reads an entry as (`HARNESS_OPENAI_API_KEY` = `ANVIL_OPENAI_API_KEY`).
    let reads_as = |e: &file::Entry, name: &str| {
        legacy::new_name(&e.name)
            .unwrap_or_else(|| e.name.clone())
            .eq_ignore_ascii_case(name)
    };
    // The loader's pick: the current spelling before an old one.
    let old = legacy::RETIRED.map(|name| {
        entries
            .iter()
            .filter(|e| reads_as(e, name))
            .min_by_key(|e| !e.name.eq_ignore_ascii_case(name))
            .map(|e| e.value.trim().to_string())
    });
    let found: Vec<String> = legacy::RETIRED
        .iter()
        .zip(&old)
        .filter(|(_, v)| v.is_some())
        .map(|(n, _)| n.to_string())
        .collect();
    if found.is_empty() {
        return Ok(found);
    }
    let catalog = profiles::read(config_file).map_err(|e| e.to_string())?;
    let keyless = provider(&catalog, ZAI).is_none_or(|p| p.api_key.is_empty());
    let values = old.map(|v| v.filter(|v| !v.is_empty()));
    let moved = keyless && values.iter().all(Option::is_some);
    let mut changes = Vec::new();
    if moved {
        let defaults = profiles::defaults().map_err(|e| e.to_string())?;
        changes = fill(&catalog, &defaults, ZAI, GLM53FLASH, values)?;
    }
    let written = entries
        .iter()
        .filter(|e| legacy::RETIRED.iter().any(|name| reads_as(e, name)));
    for entry in written {
        // `ANVIL_OPENAI_API_KEY` -> `[anvil] openai_api_key` (`[harness]` when written so).
        let (section, sub) = entry.name.split_once('_').unwrap_or_default();
        changes.push(Change::Unset(section.to_lowercase(), sub.to_lowercase()));
    }
    write::apply(config_file, &changes).map_err(|e| e.to_string())?;
    tracing::info!(removed = ?found, moved, "profiles: retired harness keys migrated");
    Ok(found)
}

/// `[orchestrator]` keys removed 2026-11-27 (docs/designs/orchestrator-no-merge-config.md): the
/// merge flow is fixed and the worktree root derived from the repo.
pub const RETIRED_ORCHESTRATOR: [&str; 2] = ["merge_command", "worktree_root"];

/// Boot: removes the [`RETIRED_ORCHESTRATOR`] keys from `[orchestrator]` of `config_file`, in one
/// write; the other keys stay. Returns the removed key names. INFO per key, value never logged
/// (a path or command).
pub fn migrate_orchestrator_keys(config_file: &Path) -> Result<Vec<String>, String> {
    let entries = file::load(config_file).map_err(|e| e.to_string())?;
    let mut changes = Vec::new();
    let mut removed = Vec::new();
    for key in RETIRED_ORCHESTRATOR {
        let flat = format!("ORCHESTRATOR_{}", key.to_uppercase());
        let Some(entry) = entries.iter().find(|e| e.name.eq_ignore_ascii_case(&flat)) else {
            continue;
        };
        tracing::info!(op = "config.retire", key = %format!("orchestrator.{key}"), had_value = !entry.value.trim().is_empty(), "config: retired key removed");
        changes.push(Change::Unset("orchestrator".into(), key.into()));
        removed.push(key.to_owned());
    }
    if !changes.is_empty() {
        write::apply(config_file, &changes).map_err(|e| {
            tracing::error!(op = "config.retire", keys = ?removed, error = %e, next = "keys stay in config.toml, unread", "config: retired keys not removed");
            e.to_string()
        })?;
    }
    Ok(removed)
}

/// Provider [`migrate_flat`] writes the z.ai url + key to; the model goes to profile
/// [`GLM53FLASH`] (defaults: `glm53`, `glm53flash`, `glm53flashx` all on `zai`).
pub const ZAI: &str = "zai";
pub const GLM53FLASH: &str = "glm53flash";

/// DeepSeek's legacy Flash id and the docs' recommended one (Anvil spec §3.1, owner gate
/// 2026-11-05); the API still serves the old id at the Flash price.
pub const FLASH_OLD_ID: &str = "deepseek-v4-flash";
pub const FLASH_ID: &str = "deepseek-flash";

/// Boot, after [`seed`] (which can still copy an old `[anvil] model` in): every `[profile_*]` on
/// a [`profiles::DEEPSEEK_HOST`] provider with model [`FLASH_OLD_ID`], and every `[pricing_*]`
/// with that model, become [`FLASH_ID`] in one write. Another host keeps its id (its API names
/// models its own way). Returns the rewritten sections; empty = nothing written.
pub fn migrate_flash_id(config_file: &Path) -> Result<Vec<String>, String> {
    let catalog = profiles::read(config_file).map_err(|e| e.to_string())?;
    let on_deepseek = |p: &Profile| {
        provider(&catalog, &p.provider)
            .is_some_and(|v| profiles::host(&v.base_url) == profiles::DEEPSEEK_HOST)
    };
    let mut sections: Vec<String> = catalog
        .profiles
        .iter()
        .filter(|p| p.model.trim().eq_ignore_ascii_case(FLASH_OLD_ID) && on_deepseek(p))
        .map(|p| format!("{PROFILE_PREFIX}{}", p.name))
        .collect();
    // `file::flatten` names a section key's location `[<section>] '<key>'`.
    sections.extend(
        file::load(config_file)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|e| e.value.trim().eq_ignore_ascii_case(FLASH_OLD_ID))
            .filter_map(|e| {
                let section = e.location.strip_prefix('[')?.strip_suffix("] 'model'")?;
                section
                    .starts_with(common::config::pricing::PRICING_PREFIX)
                    .then(|| section.to_owned())
            }),
    );
    if !sections.is_empty() {
        let entries: Vec<(&str, &str, Value)> = sections
            .iter()
            .map(|s| (s.as_str(), "model", FLASH_ID.into()))
            .collect();
        write::set_all(config_file, &entries).map_err(|e| e.to_string())?;
        tracing::info!(sections = ?sections, to = FLASH_ID, "profiles: deepseek flash id migrated");
    }
    sections.extend(migrate_agy(config_file)?);
    Ok(sections)
}

/// The weekday windows [`seed_peak`] writes: the old DeepSeek-only gate's hours.
pub const DEEPSEEK_PEAK: &str = "08:00-11:00,13:00-17:00";

/// Boot (M10.7): every provider whose `base_url` (trailing `/` trimmed) is
/// [`DEEPSEEK_BASE_URL`] and that has no peak key at all gets `peak_mon`..`peak_fri` =
/// [`DEEPSEEK_PEAK`], in one write. `peak = ""` is an owner opt-out and is kept. Returns the
/// filled provider names.
pub fn seed_peak(config_file: &Path) -> Result<Vec<String>, String> {
    let catalog = profiles::read(config_file).map_err(|e| e.to_string())?;
    let names: Vec<String> = catalog
        .providers
        .iter()
        .filter(|p| p.peak.is_none() && p.base_url.trim_end_matches('/') == DEEPSEEK_BASE_URL)
        .map(|p| p.name.clone())
        .collect();
    if names.is_empty() {
        return Ok(names);
    }
    let sections: Vec<String> = names
        .iter()
        .map(|n| format!("{PROVIDER_PREFIX}{n}"))
        .collect();
    let entries: Vec<(&str, &str, Value)> = sections
        .iter()
        .flat_map(|s| {
            profiles::PEAK_DAY_KEYS[..5]
                .iter()
                .map(move |k| (s.as_str(), *k, DEEPSEEK_PEAK.into()))
        })
        .collect();
    write::set_all(config_file, &entries).map_err(|e| e.to_string())?;
    tracing::info!(providers = ?names, "profiles: deepseek peak hours filled");
    Ok(names)
}

/// Boot (owner 2026-11-19, gate B): widens `[provider_agy] efforts` from the old 3-step
/// `"low,medium,high"` to `"low,medium,high,xhigh"` and renames `[profile_agy] name` from
/// `"Gemini-3.8-Flash"` to `"Gemini 3.8 Flash"`, once, in one write. Returns the updated
/// `<section>.<key>` entries; empty = nothing written.
pub fn migrate_agy(config_file: &Path) -> Result<Vec<String>, String> {
    let catalog = profiles::read(config_file).map_err(|e| e.to_string())?;
    let mut entries: Vec<(&str, &str, Value)> = Vec::new();
    let mut updated = Vec::new();
    if provider(&catalog, "agy").is_some_and(|p| p.efforts == ["low", "medium", "high"]) {
        entries.push(("provider_agy", "efforts", "low,medium,high,xhigh".into()));
        updated.push("provider_agy.efforts".to_owned());
    }
    if catalog
        .profiles
        .iter()
        .any(|p| p.name == "agy" && p.display.as_deref() == Some("Gemini-3.8-Flash"))
    {
        entries.push(("profile_agy", "name", "Gemini 3.8 Flash".into()));
        updated.push("profile_agy.name".to_owned());
    }
    if entries.is_empty() {
        return Ok(updated);
    }
    write::set_all(config_file, &entries).map_err(|e| e.to_string())?;
    tracing::info!(updated = ?updated, "profiles: agy provider and flash display name migrated");
    Ok(updated)
}
