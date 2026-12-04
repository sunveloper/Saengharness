//! Concrete names of the tools no role row lists: the unlockable/requestable bundles and the host
//! tool families (MCP gateways). One list for `harness::roles::universe`, the completeness half of
//! the `Tools you lack` pairing. A tool added to a bundle or family goes here.

/// Tools only a bundle, `request_tool` or a host family carries (no role row names them all).
pub const BUNDLE_AND_HOST_TOOLS: &[&str] = &[
    // `!tool on browser` bundle + the ask-tier unlock tool.
    "browser",
    "browser_setup",
    "request_tool",
    // Reviewer's desktop tool and its `computer__*` gateway.
    "computer_use",
    "computer__find",
    "computer__schema",
    "computer__call",
    // Host MCP families: gemini sub-agent, craft (scout), rust-anything (coder), roblox bundle.
    "gemini-subagent__gemini_subagent",
    "craft__craft_find",
    "craft__craft_schema",
    "craft__craft_call",
    "rust__find",
    "rust__schema",
    "rust__call",
    "roblox__find",
    "roblox__schema",
    "roblox__call",
];
