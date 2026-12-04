//! Data dir path parts plus the `--config` precedence.
//! Pure functions: no file is touched except in `data_dir_comes_from_any_layer`.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use common::config;
use common::paths::{self, Paths};

/// An absolute dir on any OS; never created.
fn base() -> PathBuf {
    std::env::temp_dir().join("saengharness-paths")
}

fn state(paths: &Paths) -> [(&'static str, &Path); 8] {
    [
        ("logs_dir", &paths.logs_dir),
        ("db", &paths.db),
        ("ctx_db", &paths.ctx_db),
        ("lock", &paths.lock),
        ("traces_dir", &paths.traces_dir),
        ("inbox_dir", &paths.inbox_dir),
        ("attachments_dir", &paths.attachments_dir),
        ("data_dir", &paths.data_dir),
    ]
}

#[test]
fn unset_changes_nothing() {
    let app = base().join("app");
    let cfg = app.join("config.toml");
    for unset in [None, Some("")] {
        let p = Paths::new(&cfg, unset);
        assert_eq!(p.config_file, cfg);
        assert_eq!(p.config_dir, app);
        assert_eq!(p.data_dir, app);
        assert_eq!(p.logs_dir, app.join("logs"));
        assert_eq!(p.db, app.join("saengharness.db"));
        assert_eq!(p.ctx_db, app.join("ctx.db"));
        assert_eq!(p.lock, app.join("saengharness.lock"));
        assert_eq!(p.traces_dir, app.join("traces"));
        assert_eq!(p.inbox_dir, app.join("inbox"));
        assert_eq!(p.attachments_dir, app.join("attachments"));
    }
}

#[test]
fn state_follows_the_override() {
    let cfg = base().join("app").join("config.toml");
    let other = base().join("other");
    let p = Paths::new(&cfg, Some(other.to_str().unwrap()));
    assert_eq!(p.data_dir, other);
    for (name, path) in state(&p) {
        assert!(path.starts_with(&other), "{name}: {}", path.display());
    }
}

/// Saengharness keeps the config where it was found; the lock and the logs follow the data dir
/// (one bot per data dir).
#[test]
fn build_resources_and_singletons_stay_put() {
    let app = base().join("app");
    let cfg = app.join("config.toml");
    let other = base().join("other");
    let p = Paths::new(&cfg, Some(other.to_str().unwrap()));
    assert_eq!(p.config_file, cfg);
    assert_eq!(p.config_dir, app);
    assert_eq!(p.lock, other.join("saengharness.lock"));
    assert_eq!(p.logs_dir, other.join("logs"));
}

#[test]
fn relative_data_dir_resolves_against_the_config_dir() {
    let app = base().join("app");
    let p = Paths::new(&app.join("config.toml"), Some("state"));
    assert_eq!(p.data_dir, app.join("state"));
    assert_eq!(p.db, app.join("state").join("saengharness.db"));
}

#[test]
fn config_path_precedence() {
    let (exe, cwd) = (base().join("exe"), base().join("cwd"));
    let flag = base().join("flag.toml");
    let env = base().join("env.toml");
    let resolve = |flag: Option<&Path>, env: Option<&OsStr>| {
        paths::resolve_config_file(flag, env, &exe, &cwd)
    };
    assert_eq!(resolve(Some(&flag), Some(env.as_os_str())), flag);
    assert_eq!(resolve(None, Some(env.as_os_str())), env);
    assert_eq!(resolve(None, None), exe.join("config.toml"));
    assert_eq!(resolve(None, Some(OsStr::new(""))), exe.join("config.toml"));
    assert_eq!(resolve(Some(Path::new("")), None), exe.join("config.toml"));
    assert_eq!(
        resolve(Some(Path::new("rel.toml")), None),
        cwd.join("rel.toml")
    );
    assert_eq!(
        resolve(None, Some(OsStr::new("rel.toml"))),
        cwd.join("rel.toml")
    );
}

#[test]
fn data_dir_comes_from_any_layer() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "[saengharness]\ndata_dir = \"from-file\"\n").unwrap();
    let file = config::load(&cfg, |_| None).unwrap();
    assert_eq!(
        Paths::from_settings(&cfg, &file).data_dir,
        dir.path().join("from-file")
    );
    let env = config::load(&cfg, |key| {
        (key == paths::DATA_DIR_KEY.name).then(|| "from-env".to_string())
    })
    .unwrap();
    assert_eq!(
        Paths::from_settings(&cfg, &env).data_dir,
        dir.path().join("from-env")
    );
}
