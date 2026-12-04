//! Observer: prompts, XML parse, haiku -> DeepSeek -> z.ai chain (M4.3). See `docs/observer.md`.

mod chain;
mod classify;
mod claude;
mod http;
mod mode;
mod parse;
mod prompts;

pub use chain::{
    ChainSpec, Clock, Link, LinkFailure, LinkId, ObserveRequest, Observer, ObserverConfig,
    ObserverError, Outcome, SummaryRequest, SystemClock, chain_specs,
};
pub use classify::{
    FailureKind, OutputClass, classify, failure_kind, is_auth_failure, is_context_overflow,
    is_org_disabled, is_quota, is_transport_failure,
};
pub use claude::{
    AccountEnv, ClaudeLink, OBSERVER_SETTINGS_JSON, child_env, claude_args, parse_result,
    write_observer_settings,
};
pub use http::{HttpLink, build_links};
pub use mode::Mode;
pub use parse::{ParseResult, Parsed, ParsedObservation, ParsedSummary, parse_agent_xml};
pub use prompts::{
    FramingSplit, OBS_PROMPT_FIELD_MAX_CHARS, OBSERVATION_SCHEMA_REMINDER, ToolEvent,
    build_continuation_prompt, build_init_prompt, build_observation_prompt, build_summary_prompt,
    split_framing_prompt, strip_image_payloads_from_field, wrap_prior_context,
};
