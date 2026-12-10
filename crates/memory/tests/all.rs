//! One test binary per package (docs/dev-scripts.md#test-layout): every `tests/*.rs` is a
//! module here; `cargo xtask check-tests` fails when one is missing.

mod common_curated;

mod continuity;
mod curated;
mod curated_rows;
mod curated_vectors;
mod experience;
mod experience_consolidate;
mod experience_trace;
mod inject;
mod lookup;
mod mem_search;
mod migrations;
mod obs;
mod observer_chain;
mod observer_classify;
mod observer_claude;
mod observer_claude_link;
mod observer_http;
mod observer_parse;
mod observer_prompts;
mod queue;
mod store_search;
