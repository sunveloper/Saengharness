//! Gemini Enterprise web-chat transport (design:
//! [ge-browser-transport](../../../docs/designs/ge-browser-transport.md)). Today only the pure
//! prompt codec lives here: OpenAI chat-completions request to pasted chat text, and the model's
//! text answer back to OpenAI `tool_calls`.

pub mod codec;
