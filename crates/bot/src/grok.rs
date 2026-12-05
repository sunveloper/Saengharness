//! `grok` backend: the unmodified Grok Build CLI over ACP (`grok agent stdio`), driven by the
//! shared client `agy::acp` with `Flavor::Grok`. Design `docs/designs/grok-cli-backend.md`. Not the
//! Anvil provider `grok` (`grok_api`).

pub mod features;
