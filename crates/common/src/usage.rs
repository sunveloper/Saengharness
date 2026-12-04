//! LLM token pricing and cost, derived from ccusage `b40f511` (MIT, Copyright (c) 2025
//! ryoppippi; see `docs/third-party-notices.md`). Pure: no IO beyond the embedded snapshot.

pub mod cost;
pub mod pricing;
