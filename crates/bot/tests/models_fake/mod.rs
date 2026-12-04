//! In-memory `ThreadStore` / `ModelStore` / `AccountSource` fakes shared by the model_resolve and
//! model_pick tests.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bot::claude::profile::{
    AccountSource, BootDefaults, CapHit, Failover, ModelSpec, ProfileStore, account_key,
};
use bot::model_resolve::{Backend, ModelStore, Models, ThreadStore};

pub const CID: u64 = 77;

#[derive(Default)]
pub struct FakeThreads {
    /// (channel, file stem) -> content.
    pub files: Mutex<HashMap<(u64, String), String>>,
}

impl FakeThreads {
    pub fn wrote(&self, cid: u64) -> bool {
        self.files.lock().unwrap().keys().any(|(c, _)| *c == cid)
    }
    pub fn file(&self, cid: u64, name: &str) -> Option<String> {
        self.files
            .lock()
            .unwrap()
            .get(&(cid, name.to_string()))
            .cloned()
    }
    pub fn raw_write(&self, cid: u64, name: &str, value: &str) {
        self.files
            .lock()
            .unwrap()
            .insert((cid, name.to_string()), value.to_string());
    }
}

impl ThreadStore for FakeThreads {
    fn thread_model(&self, cid: u64) -> Option<String> {
        self.file(cid, "model")
    }
    fn thread_effort(&self, cid: u64) -> Option<String> {
        self.file(cid, "effort")
    }
    fn set_thread_model(&self, cid: u64, model: Option<&str>) {
        let mut files = self.files.lock().unwrap();
        match model.filter(|m| !m.is_empty()) {
            Some(m) => files.insert((cid, "model".into()), m.into()),
            None => files.remove(&(cid, "model".to_string())),
        };
    }
    fn set_thread_effort(&self, cid: u64, effort: Option<&str>) -> bool {
        let mut files = self.files.lock().unwrap();
        match effort.filter(|e| !e.is_empty()) {
            Some(e) => files.insert((cid, "effort".into()), e.into()),
            None => files.remove(&(cid, "effort".to_string())),
        };
        true
    }
    fn read_pin(&self, cid: u64, name: &str) -> Option<String> {
        self.file(cid, name).filter(|v| !v.is_empty())
    }
    fn pin(&self, cid: u64, name: &str, current: &str, valid: Option<&[&str]>) -> String {
        if let Some(v) = self.read_pin(cid, name)
            && valid.is_none_or(|ok| ok.contains(&v.as_str()))
        {
            return v;
        }
        if !current.is_empty() {
            self.raw_write(cid, name, current);
        }
        current.to_string()
    }
    fn set_pin(&self, cid: u64, name: &str, value: Option<&str>) -> bool {
        match value.filter(|v| !v.is_empty()) {
            Some(v) => self.raw_write(cid, name, v),
            None => drop(self.files.lock().unwrap().remove(&(cid, name.to_string()))),
        }
        true
    }
}

pub struct FakeStore {
    pub table: Vec<ModelSpec>,
    pub model: Mutex<Option<String>>,
    pub efforts: Mutex<HashMap<String, String>>,
}

impl FakeStore {
    pub fn new(table: Vec<ModelSpec>) -> Arc<Self> {
        Arc::new(Self {
            table,
            model: Mutex::new(None),
            efforts: Mutex::new(HashMap::new()),
        })
    }
}

impl ModelStore for FakeStore {
    fn table(&self) -> Vec<ModelSpec> {
        self.table.clone()
    }
    fn model(&self) -> Option<String> {
        self.model.lock().unwrap().clone()
    }
    fn effort(&self, model: &str) -> Option<String> {
        let ladder = self.table.iter().find(|s| s.key == model)?.efforts;
        if ladder.is_empty() {
            return None;
        }
        let stored = self.efforts.lock().unwrap().get(model).cloned();
        Some(stored.unwrap_or_else(|| ladder[ladder.len() / 2].to_string()))
    }
    fn set(&self, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
        let Some(model) = model else {
            *self.model.lock().unwrap() = None;
            return Ok(());
        };
        let spec = self
            .table
            .iter()
            .find(|s| s.key == model)
            .ok_or_else(|| format!("unknown model: '{model}'"))?;
        if let Some(e) = effort {
            if !spec.efforts.contains(&e) {
                return Err(format!("effort '{e}' is not valid for {model}"));
            }
            self.efforts.lock().unwrap().insert(model.into(), e.into());
        }
        *self.model.lock().unwrap() = Some(model.into());
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeAccounts {
    pub effective: String,
    pub plans: Mutex<HashMap<String, String>>,
    /// Thread pins (channel to account dir); unpinned threads get `effective`.
    pub pins: Mutex<HashMap<u64, String>>,
    /// Threads whose pinned dir is gone (channel to the stale dir).
    pub lost: Mutex<HashMap<u64, String>>,
    /// The next `failback` answer per thread (taken once); its `to` becomes the pin.
    pub failbacks: Mutex<HashMap<u64, Failover>>,
    /// Every `failback(channel)` call.
    pub failback_calls: Mutex<Vec<u64>>,
    /// Threads whose pin is at its real cap (`cap_hit`).
    pub caps: Mutex<HashMap<u64, CapHit>>,
    /// What `spares` answers for every thread.
    pub spare_dirs: Mutex<Vec<String>>,
}

impl AccountSource for FakeAccounts {
    fn effective_dir(&self) -> String {
        self.effective.clone()
    }
    fn default_dir(&self) -> String {
        self.effective.clone()
    }
    fn plan_of(&self, dir: &str) -> String {
        let plans = self.plans.lock().unwrap();
        plans.get(&account_key(dir)).cloned().unwrap_or_default()
    }
    fn thread_dir(&self, cid: u64) -> String {
        self.thread_pin(cid)
            .unwrap_or_else(|| self.effective.clone())
    }
    fn thread_pin(&self, cid: u64) -> Option<String> {
        self.pins.lock().unwrap().get(&cid).cloned()
    }
    fn lost_pin(&self, cid: u64) -> Option<String> {
        self.lost.lock().unwrap().get(&cid).cloned()
    }
    fn failback(&self, cid: u64) -> Option<Failover> {
        self.failback_calls.lock().unwrap().push(cid);
        let moved = self.failbacks.lock().unwrap().remove(&cid)?;
        self.pins.lock().unwrap().insert(cid, moved.to.clone());
        Some(moved)
    }
    fn cap_hit(&self, cid: u64) -> Option<CapHit> {
        self.caps.lock().unwrap().get(&cid).cloned()
    }
    fn spares(&self, _cid: u64) -> Vec<String> {
        self.spare_dirs.lock().unwrap().clone()
    }
    /// Moves the pin to `to` when it is one of `spare_dirs`.
    fn move_to(&self, cid: u64, to: &str) -> Option<Failover> {
        if !self.spare_dirs.lock().unwrap().iter().any(|d| d == to) {
            return None;
        }
        let from = self.thread_account(cid);
        self.pins.lock().unwrap().insert(cid, to.to_owned());
        Some(Failover {
            from,
            to: to.to_owned(),
            resumed: true,
            back: false,
        })
    }
}

pub const AGY_LADDER: &[&str] = &["low", "medium", "high"];

pub fn spec(key: &'static str, efforts: &'static [&'static str]) -> ModelSpec {
    ModelSpec {
        key,
        api_id: key,
        label: key,
        emoji: "",
        description: "",
        efforts,
        plan: None,
    }
}

pub struct Env {
    pub models: Models,
    pub threads: Arc<FakeThreads>,
    pub accounts: Arc<FakeAccounts>,
    pub agy: Arc<FakeStore>,
    pub d1: String,
    pub tmp: crate::scratch::Scratch,
}

/// Every store empty, the agy env default `agy_env`, one max-plan account, no profile file.
pub fn env(agy_env: &str) -> Env {
    let tmp = crate::scratch::Scratch::new();
    let d1 = tmp
        .path()
        .join("home")
        .join(".claude")
        .display()
        .to_string();
    let accounts = Arc::new(FakeAccounts {
        effective: d1.clone(),
        plans: Mutex::new(HashMap::from([(account_key(&d1), "max".to_string())])),
        pins: Mutex::default(),
        lost: Mutex::default(),
        ..FakeAccounts::default()
    });
    let boot = BootDefaults {
        model: String::new(),
        effort: "medium".into(),
    };
    let claude = Arc::new(ProfileStore::new(
        &tmp.path().join("sessions"),
        boot,
        accounts.clone(),
    ));
    let threads = Arc::new(FakeThreads::default());
    let agy = FakeStore::new(vec![
        spec("gemini-3.8-flash", AGY_LADDER),
        ModelSpec {
            label: "Gemini 4 Argon (Ultra)",
            emoji: "💎",
            ..spec("Gemini 4 Argon", &[])
        },
    ]);
    let backends = vec![Backend {
        key: "agy".into(),
        env_default: agy_env.into(),
        store: agy.clone(),
    }];
    Env {
        models: Models {
            threads: threads.clone(),
            claude,
            backends,
            profiles: None,
        },
        threads,
        accounts,
        agy,
        d1,
        tmp,
    }
}

/// M10.4c: wires a profile file (`provider_p` + `profile_<n>` model `m-<n>` per name, then
/// `extra`) with boot fallback `fallback`; returns the file path.
pub fn with_profiles(
    env: &mut Env,
    names: &[&str],
    extra: &str,
    fallback: &str,
) -> std::path::PathBuf {
    let profiles: String = names
        .iter()
        .map(|n| format!("[profile_{n}]\nprovider = \"p\"\nmodel = \"m-{n}\"\n"))
        .collect();
    with_config(
        env,
        &format!("{extra}\n[provider_p]\nbase_url = \"http://h\"\n{profiles}"),
        fallback,
    )
}

/// Wires `text` as the profile file with boot fallback `fallback`; returns the file path.
pub fn with_config(env: &mut Env, text: &str, fallback: &str) -> std::path::PathBuf {
    let config = env.tmp.path().join("config.toml");
    std::fs::write(&config, text).unwrap();
    env.models.profiles = Some(bot::profiles::Profiles::new(&config, fallback));
    config
}

pub fn blank() -> Env {
    env("")
}
