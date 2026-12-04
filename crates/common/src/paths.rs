//! Paths: which config file, the data dir and the runtime files under it.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::Settings;
use crate::config::keys::{self, StrKey};

pub const CONFIG_FILE: &str = "config.toml";
/// Env var naming the config file when `--config` is absent.
pub const CONFIG_ENV: &str = "SAENGHARNESS_CONFIG";
/// Setting (any layer, `[saengharness] data_dir` in a file) that moves runtime state.
pub const DATA_DIR_KEY: StrKey = keys::SAENGHARNESS_DATA_DIR;

/// `flag` (`--config`) > `env_value` (`SAENGHARNESS_CONFIG`) > `<exe_dir>/config.toml`; an empty
/// flag or env value counts as unset, a relative path resolves against `cwd`.
pub fn resolve_config_file(
    flag: Option<&Path>,
    env_value: Option<&OsStr>,
    exe_dir: &Path,
    cwd: &Path,
) -> PathBuf {
    let chosen = flag
        .map(Path::as_os_str)
        .filter(|path| !path.is_empty())
        .or(env_value.filter(|path| !path.is_empty()))
        .map_or_else(|| exe_dir.join(CONFIG_FILE), PathBuf::from);
    cwd.join(chosen)
}

/// [`resolve_config_file`] with this process's env, exe dir and cwd.
pub fn config_file(flag: Option<&Path>) -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let exe_dir = exe.parent().unwrap_or(Path::new("."));
    let env_value = std::env::var_os(CONFIG_ENV);
    Ok(resolve_config_file(
        flag,
        env_value.as_deref(),
        exe_dir,
        &std::env::current_dir()?,
    ))
}

/// Every runtime path. State, the lock and the logs live in the data dir: one bot per data dir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_file: PathBuf,
    /// Holds `config.toml` and its backups.
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub db: PathBuf,
    pub ctx_db: PathBuf,
    pub lock: PathBuf,
    pub traces_dir: PathBuf,
    pub inbox_dir: PathBuf,
    pub attachments_dir: PathBuf,
}

impl Paths {
    /// `data_dir` is the [`DATA_DIR_KEY`] value: empty or unset means the config dir, a
    /// relative path resolves against it.
    pub fn new(config_file: &Path, data_dir: Option<&str>) -> Paths {
        let config_dir = match config_file.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let data_dir = match data_dir {
            Some(dir) if !dir.is_empty() => config_dir.join(dir),
            _ => config_dir.clone(),
        };
        Paths {
            config_file: config_file.to_path_buf(),
            logs_dir: data_dir.join("logs"),
            db: data_dir.join("saengharness.db"),
            ctx_db: data_dir.join("ctx.db"),
            lock: data_dir.join("saengharness.lock"),
            traces_dir: data_dir.join("traces"),
            inbox_dir: data_dir.join("inbox"),
            attachments_dir: data_dir.join("attachments"),
            config_dir,
            data_dir,
        }
    }

    /// [`Paths::new`] with [`DATA_DIR_KEY`] read from `settings` (env, then files).
    pub fn from_settings(config_file: &Path, settings: &Settings) -> Paths {
        let setting = settings.get(DATA_DIR_KEY);
        let paths = Paths::new(config_file, setting.as_deref());
        tracing::info!(
            path = %paths.data_dir.display(),
            source = %settings.source(DATA_DIR_KEY),
            "config: data dir"
        );
        paths
    }
}

/// Bytes free for the current user on the volume holding `path` (which must exist).
#[cfg(windows)]
pub fn free_bytes(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call; the out pointer is a valid u64.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

/// Not implemented off Windows: the bot ships for Windows only.
#[cfg(not(windows))]
pub fn free_bytes(_path: &Path) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "free space probe is Windows-only",
    ))
}
