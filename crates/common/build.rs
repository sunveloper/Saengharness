//! Embeds the repo-root `config.example.toml` (required) and `config.toml` (when present) for
//! the startup repair: `common::config::repair::embedded()`. Generates `config::keys` (one typed
//! const per example entry, its value the default) so a key missing from the example, or read
//! with the wrong getter, does not compile.

use std::fmt::Write as _;
use std::path::Path;
use std::{env, fs, process};

fn main() {
    let manifest = env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let (root, out) = (Path::new(&manifest).join("..").join(".."), Path::new(&out));

    let example = root.join("config.example.toml");
    println!("cargo:rerun-if-changed={}", example.display());
    copy(&example, &out.join("config.example.toml"));
    let text = fs::read_to_string(&example)
        .unwrap_or_else(|err| fail(&format!("cannot read {}: {err}", example.display())));
    match keys(&text) {
        Ok(code) => {
            if let Err(err) = fs::write(out.join("config_keys.rs"), code) {
                fail(&format!("cannot write config_keys.rs: {err}"));
            }
        }
        Err(err) => fail(&format!("{}: {err}", example.display())),
    }

    let code = format!(
        "const EMBEDDED_CONFIG: Option<&str> = {};\n",
        embed(&root, out, "config.toml"),
    );
    if let Err(err) = fs::write(out.join("embedded_config.rs"), code) {
        fail(&format!("cannot write embedded_config.rs: {err}"));
    }
}

/// `Some(include_str!(..))` when `<root>/<name>` exists (copied into `OUT_DIR`), else `None`.
/// Watched only when present: cargo treats a watched missing file as always dirty (`the file ...
/// is missing`), so adding it later needs a touch of this file (`cargo xtask install` does).
fn embed(root: &Path, out: &Path, name: &str) -> String {
    let file = root.join(name);
    if !file.is_file() {
        return "None".into();
    }
    println!("cargo:rerun-if-changed={}", file.display());
    copy(&file, &out.join(name));
    format!(r#"Some(include_str!(concat!(env!("OUT_DIR"), "/{name}")))"#)
}

/// One `pub const NAME: XKey = XKey::new("NAME", default);` per example entry, named as
/// `config::file::flatten` names it; the TOML type picks the key type. Owner-managed sections
/// (`provider_*` / `profile_*` / `pricing_*`) are read by `config::profiles` / `config::pricing`,
/// not by key.
fn keys(text: &str) -> Result<String, String> {
    let table: toml::Table =
        toml::from_str(text).map_err(|err: toml::de::Error| err.to_string())?;
    let mut code = String::new();
    let mut seen = std::collections::HashSet::new();
    let mut entry = |name: String, value: &toml::Value| -> Result<(), String> {
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("{name:?} is not a valid key name"));
        }
        if !seen.insert(name.clone()) {
            return Err(format!("{name} is defined twice"));
        }
        let (kind, default) = match value {
            toml::Value::String(s) => ("StrKey", format!("{s:?}")),
            toml::Value::Boolean(b) => ("BoolKey", b.to_string()),
            toml::Value::Integer(i) => ("IntKey", i.to_string()),
            toml::Value::Float(f) => ("FloatKey", format!("{f:?}")),
            toml::Value::Array(items) => {
                let items: Option<Vec<String>> = items
                    .iter()
                    .map(|item| item.as_str().map(|s| format!("{s:?}")))
                    .collect();
                let items = items.ok_or_else(|| format!("{name}: a list holds strings only"))?;
                ("ListKey", format!("&[{}]", items.join(", ")))
            }
            other => {
                return Err(format!(
                    "{name}: {} values are not settings",
                    other.type_str()
                ));
            }
        };
        let _ = writeln!(
            code,
            "pub const {name}: {kind} = {kind}::new({name:?}, {default});"
        );
        Ok(())
    };
    for (key, value) in &table {
        match value {
            toml::Value::Table(section) => {
                if key.starts_with("provider_")
                    || key.starts_with("profile_")
                    || key.starts_with("pricing_")
                {
                    continue;
                }
                for (sub_key, sub_value) in section {
                    entry(format!("{key}_{sub_key}").to_uppercase(), sub_value)?;
                }
            }
            value => entry(key.to_uppercase(), value)?,
        }
    }
    Ok(code)
}

fn copy(from: &Path, to: &Path) {
    if let Err(err) = fs::copy(from, to) {
        fail(&format!("cannot embed {}: {err}", from.display()));
    }
}

fn fail(reason: &str) -> ! {
    eprintln!("error: {reason}");
    process::exit(1);
}
