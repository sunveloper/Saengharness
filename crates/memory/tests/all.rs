//! One test binary per package (docs/dev-scripts.md#test-layout): every `tests/*.rs` is a
//! module here; `cargo xtask check-tests` fails when one is missing.

mod common_curated;

mod continuity;
mod curated;
mod curated_rows;
mod curated_vectors;
mod dedup;
mod doctor;
mod experience;
mod experience_consolidate;
mod experience_trace;
mod inject;
mod lookup;
mod maint;
mod mem_search;
mod migrations;
mod obs;
mod store_search;
