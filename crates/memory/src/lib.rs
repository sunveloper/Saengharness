//! Memory: store, search, observer, curated memory, experience, carry-over, MCP server.

pub mod continuity;
pub mod curated;
pub mod experience;
pub mod inject;
pub mod job_memory;
pub mod lookup;
pub mod mem_search;
pub mod obs;
pub mod observer;
pub mod queue;
pub mod search;
pub mod store;

/// The memory crate's SQLite schema ([`store::MIGRATIONS`]).
pub use store::MIGRATIONS;
