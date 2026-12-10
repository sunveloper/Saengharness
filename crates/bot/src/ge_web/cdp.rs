//! Minimal CDP client for one page target: id-matched request/reply over the target's
//! `webSocketDebuggerUrl`, events skipped. The bot crate does not depend on `harness`, so this is
//! a small own copy of the idea in `harness::tools::browser::Cdp` (no sessions, no dialogs).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

/// One open page websocket.
pub struct Cdp {
    ws: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    next_id: u64,
}

impl Cdp {
    /// Connects to a page target's websocket within `handshake`.
    pub async fn connect(url: &str, handshake: Duration) -> Result<Self, String> {
        let (ws, _) = tokio::time::timeout(handshake, connect_async(url))
            .await
            .map_err(|_| format!("connect {url}: no handshake after {}s", handshake.as_secs()))?
            .map_err(|e| format!("connect {url}: {e}"))?;
        Ok(Self { ws, next_id: 1 })
    }

    /// One command round-trip: the reply's `result`, or its `error` as text. Frames with another
    /// id (events, late replies) are skipped.
    pub async fn call(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({"id": id, "method": method, "params": params});
        self.ws
            .send(Message::text(msg.to_string()))
            .await
            .map_err(|e| format!("{method}: cannot send: {e}"))?;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let frame = tokio::time::timeout_at(deadline, self.ws.next())
                .await
                .map_err(|_| format!("{method}: no reply after {}s", timeout.as_secs()))?
                .ok_or_else(|| format!("{method}: Chrome closed the DevTools connection"))?
                .map_err(|e| format!("{method}: {e}"))?;
            let Ok(text) = frame.into_text() else {
                continue; // ping/pong/binary: not a CDP message
            };
            let Ok(v) = serde_json::from_str::<Value>(&text) else {
                continue; // silent-ok: a non-JSON frame is not a CDP message
            };
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = v.get("error") {
                    return Err(format!("{method}: {err}"));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}
