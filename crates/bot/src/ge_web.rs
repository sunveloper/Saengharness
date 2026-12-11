//! Gemini Enterprise web-chat transport (design:
//! [ge-browser-transport](../../../docs/designs/ge-browser-transport.md)). The prompt codec
//! (OpenAI chat-completions request to pasted chat text, and the model's text answer back to
//! OpenAI `tool_calls`) and the CDP page driver (`page`, selectors in `selectors`).

pub mod cdp;
pub mod codec;
pub mod control;
pub mod login_card;
pub mod page;
pub mod route;
pub mod selectors;
