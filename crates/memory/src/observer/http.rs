//! The DeepSeek and z.ai links: one non-stream OpenAI-compatible call via `common::llm`.

use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::Pin;

use common::config::Settings;
use common::llm::{CallOptions, ChatRequest, ClientConfig, LlmClient, LlmError, Message};
use common::process::ProgramInputs;

use super::chain::{ChainSpec, Link, LinkFailure, LinkId, ObserverConfig, chain_specs};
use super::classify::{FailureKind, failure_kind};
use super::claude::ClaudeLink;

/// One HTTP link.
pub struct HttpLink {
    id: LinkId,
    client: LlmClient,
    max_tokens: u32,
}

impl HttpLink {
    pub fn new(spec: &ChainSpec, max_tokens: u32) -> Result<Self, LlmError> {
        let config = ClientConfig::openai_compatible(
            &spec.base_url,
            Some(spec.api_key.clone()),
            spec.model.clone(),
        )?;
        Ok(Self {
            id: spec.link,
            client: LlmClient::new(config)?,
            max_tokens,
        })
    }
}

/// HTTP status first (401/403 auth, 429 quota), then transient network, then the text.
fn failure_of(error: &LlmError) -> LinkFailure {
    let message = error.to_string();
    let status = match error {
        LlmError::Api(api) => api.status_code,
        _ => None,
    };
    let kind = match status {
        Some(401 | 403) => FailureKind::Auth,
        Some(429) => FailureKind::Quota,
        _ if error.is_transient_network() => FailureKind::Transport,
        _ => failure_kind(&message).unwrap_or(FailureKind::Other),
    };
    LinkFailure { kind, message }
}

impl Link for HttpLink {
    fn id(&self) -> LinkId {
        self.id
    }

    fn call<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, LinkFailure>> + Send + 'a>> {
        Box::pin(async move {
            let request = ChatRequest {
                messages: vec![
                    Message::System(system.to_string()),
                    Message::User(user.to_string()),
                ],
                tools: Vec::new(),
                tool_choice: None,
            };
            // Retries live in the chain (transport only), so the client makes one attempt.
            let options = CallOptions {
                max_tokens: Some(self.max_tokens),
                max_retries: 0,
            };
            match self.client.generate(&request, options).await {
                Ok(generation) => Ok(common::llm::strip_think_scaffolding(&generation.text)),
                Err(e) => Err(failure_of(&e)),
            }
        })
    }
}

/// The full chain from settings: claude haiku (settings file written under `work_dir`),
/// then each HTTP tier that has a key. A tier whose client cannot be built is left out.
/// `account` = the claude link's account env ([`super::claude::AccountEnv`]).
pub fn build_links(
    settings: &Settings,
    inputs: &ProgramInputs,
    work_dir: &Path,
    account: super::claude::AccountEnv,
) -> io::Result<Vec<Box<dyn Link>>> {
    let config = ObserverConfig::from_settings(settings);
    let mut links: Vec<Box<dyn Link>> = vec![Box::new(ClaudeLink::new(
        inputs.clone(),
        work_dir,
        config.llm_timeout,
        account,
    )?)];
    for spec in chain_specs(settings) {
        match HttpLink::new(&spec, config.max_output_tokens) {
            Ok(link) => links.push(Box::new(link)),
            Err(e) => tracing::warn!(
                link = spec.link.name(),
                error = %e,
                reason = "client config",
                "observer: link left out"
            ),
        }
    }
    tracing::info!(
        count = links.len(),
        links = %links.iter().map(|l| l.id().name()).collect::<Vec<_>>().join(","),
        "observer: chain built"
    );
    Ok(links)
}
