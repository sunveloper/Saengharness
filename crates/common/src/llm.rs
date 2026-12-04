//! OpenAI-compatible streaming chat client with runaway guards.
mod client;
mod error;
mod guards;
mod recovery;
mod response;
mod think;
mod wire;

pub use client::{CallOptions, ClientConfig, EventStream, GuardLimits, LlmClient};
pub use error::{ApiCallError, GuardTrip, IDLE_TIMEOUT_PREFIX, LlmError, RetryReason, TimeoutKind};
pub use guards::{
    ReasoningGuard, ReasoningTrip, RepetitionConfig, RepetitionGuard, RepetitionTrip, TripReason,
};
pub use recovery::{
    Recovery, RecoverySource, StreamEnd, StreamFinishInfo, classify_provider_error,
    classify_stream_end, classify_thrown,
};
pub use response::{CallUsage, Finish, FinishReason, Generation, LiveUsage, StreamEvent, Usage};
pub use think::{Segment, ThinkTagStream, history_leaks_think_tags, strip_think_scaffolding};
pub use wire::{ChatRequest, Message, ToolCall, ToolChoice, ToolDef};
