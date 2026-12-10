//! Memory: store, search, curated memory, experience, carry-over, MCP server.

pub mod continuity;
pub mod curated;
pub mod dedup;
pub mod doctor;
pub mod experience;
pub mod inject;
pub mod job_memory;
pub mod lookup;
pub mod maint;
pub mod mem_search;
pub mod obs;
pub mod search;
pub mod store;

/// The memory crate's SQLite schema ([`store::MIGRATIONS`]).
pub use store::MIGRATIONS;
