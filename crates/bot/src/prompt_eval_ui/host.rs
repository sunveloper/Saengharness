//! The live [`EvalHost`]: real backend turns, session dirs, thread picks and the job tree kill.
//! Hooks: run backend, prepare session dir, apply pick, store eval run, llamacpp models snapshot.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::jobs::RunBackend;
use crate::kill_job::{JobProcs, kill_jobs};
use crate::model_resolve::Models;
use crate::prompt_eval::{self, Eval, EvalHost};
use crate::session::SessionStore;
use crate::session::rules::Rules;

/// How long the `/v1/models` side-channel snapshot may take before it reads as `None`.
const LLAMA_TIMEOUT: Duration = Duration::from_secs(5);

pub struct LiveHost {
    pub backend: Arc<dyn RunBackend>,
    pub sessions: Arc<SessionStore>,
    pub models: Arc<Models>,
    pub rules: Arc<Rules>,
    pub procs: Arc<JobProcs>,
    pub store: Arc<Eval>,
    pub http: reqwest::Client,
}

impl EvalHost for LiveHost {
    fn run(&self, backend: &str, prompt: &str, channel: u64, job: &str) -> Result<String, String> {
        tracing::info!(channel, backend, job, "eval-host: turn start");
        Ok(self.backend.run(backend, prompt, channel, job))
    }

    fn prepare_session(&self, channel: u64) -> Result<PathBuf, String> {
        self.sessions.prepare(channel)
    }

    fn session_dir(&self, channel: u64) -> PathBuf {
        self.sessions.dir(channel)
    }

    fn apply_pick(
        &self,
        channel: u64,
        backend: &str,
        model: Option<&str>,
        effort: Option<&str>,
        local_ctx: Option<&str>,
    ) {
        prompt_eval::apply_pick(&self.models, channel, backend, model, effort);
        let ctx = local_ctx;
        if !self.sessions.set_local_ctx(channel, ctx) {
            tracing::warn!(
                channel,
                backend,
                local_ctx = ctx.unwrap_or(""),
                "eval-host: local ctx not pinned"
            );
        }
    }

    fn set_repo(&self, channel: u64, dir: &Path) {
        self.sessions
            .save_pending_repo(channel, &dir.display().to_string());
    }

    fn rules_section(&self, backend: &str) -> (String, Option<String>, Option<String>) {
        self.rules.eval_rules_section(backend)
    }

    fn kill_job(&self, job: &str) {
        let report = kill_jobs(
            &self.procs,
            &[job.to_owned()],
            Vec::new(),
            common::process::kill_process_tree,
        );
        tracing::info!(job, killed = ?report.killed, "eval-host: job kill");
    }

    fn take_job_logs(&self, job: &str) -> Option<(String, String)> {
        self.backend.take_job_logs(job)
    }

    fn local_url(&self, backend: &str) -> Option<String> {
        self.models.local_url(backend, None)
    }

    fn llamacpp_models(&self, base_url: &str) -> Option<Value> {
        // A profile's base_url carries the `/v1` the OpenAI API needs; LLAMACPP_BASE_URL did not.
        let base = base_url
            .trim()
            .trim_end_matches('/')
            .trim_end_matches("/v1");
        if base.is_empty() {
            return None;
        }
        let url = format!("{base}/v1/models");
        let http = self.http.clone();
        let fetch = async move {
            let reply = http
                .get(&url)
                .timeout(LLAMA_TIMEOUT)
                .send()
                .await
                .inspect_err(|e| tracing::warn!(error = %e, reason = "models request failed", "eval-host: llama.cpp models fetch failed"))
                .ok()?;
            if reply.status() != reqwest::StatusCode::OK {
                return None;
            }
            let body = reply
                .bytes()
                .await
                .inspect_err(|e| tracing::warn!(error = %e, reason = "models body unreadable", "eval-host: llama.cpp models fetch failed"))
                .ok()?;
            serde_json::from_slice::<Value>(&body)
                .ok()
                .filter(Value::is_object)
        };
        // Called from the run's blocking thread: borrow the bot runtime, else a throwaway one.
        let snapshot = match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle.block_on(fetch),
            // silent-ok: try_current Err means no ambient runtime; the next arm builds a throwaway one
            Err(_) => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?
                .block_on(fetch),
        };
        if snapshot.is_none() {
            tracing::warn!(base, "eval-host: llama.cpp models snapshot unavailable");
        }
        snapshot
    }

    fn store_run(&self, record: &Value) -> Result<(), String> {
        self.store.store_run(record)
    }
}
