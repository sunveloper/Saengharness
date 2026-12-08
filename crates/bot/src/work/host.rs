//! The live [`WorkHost`]: real backend turns, session dirs, thread binding and the job tree kill.

use std::path::PathBuf;
use std::sync::Arc;

use super::WorkHost;
use crate::card_job::{self, ThreadPin};
use crate::dispatch::commands::JobControl;
use crate::jobs::RunBackend;
use crate::kill_job::JobProcs;
use crate::session::SessionStore;

pub struct LiveHost {
    pub backend: Arc<dyn RunBackend>,
    pub sessions: Arc<SessionStore>,
    pub procs: Arc<JobProcs>,
    /// The job runner: a work turn is a normal job (live progress card, phases, usage).
    /// `None` = no runner wired, so a turn falls back to [`WorkHost::run`].
    pub jobs: Option<Arc<dyn JobControl>>,
}

impl WorkHost for LiveHost {
    fn run(&self, backend: &str, prompt: &str, channel: u64, job: &str) -> String {
        tracing::info!(channel, backend, job, "work-host: turn start");
        self.backend.run(backend, prompt, channel, job)
    }

    fn start_job(
        &self,
        channel: u64,
        prompt: &str,
    ) -> Option<(String, tokio::sync::oneshot::Receiver<(bool, String)>)> {
        card_job::start_watched(self.jobs.as_deref()?, channel, prompt, false)
    }

    fn ping_new_thread(&self, backend: &str, channel: u64) -> String {
        match self.jobs.as_deref() {
            Some(jobs) => jobs.ping_new_thread(backend, channel),
            None => String::new(), // silent-ok: no runner wired = no ping, like the default
        }
    }

    fn prepare_session(&self, channel: u64) -> Result<PathBuf, String> {
        self.sessions.prepare(channel)
    }

    fn bind_thread(&self, thread: u64, backend: &str, repo: &str) {
        let pin = ThreadPin {
            backend,
            repo,
            ..ThreadPin::default()
        };
        card_job::bind(&self.sessions, thread, &pin);
    }

    fn ensure_settings_row(
        &self,
        thread: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            if let Some(jobs) = self.jobs.as_deref() {
                jobs.ensure_thread_row(thread).await;
            }
        })
    }

    fn kill_job(&self, job: &str) {
        card_job::kill(&self.procs, job);
    }
}
