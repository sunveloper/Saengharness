//! The `!agy login` link reply's 📋 button: `paste` opens the code modal, its `code` submit hands
//! the code to the running sign-in (same path as `!agy login <code>`) and posts the verdict. A
//! click with no sign-in waiting (expired, used up, restart) says `login::expired_text`. Neither
//! the link nor the code is logged. Doc: `docs/agy.md#sign-in`.

use super::clicks::channel_of;
use super::{Click, Router};
use crate::agy::login;
use crate::dispatch::commands::agy_login_submit;

impl Router {
    pub(super) async fn agy_login(&self, click: Click) {
        let action = click
            .custom_id
            .strip_prefix(&login::custom_id(""))
            // silent-ok: a foreign suffix falls to the unsupported arm below
            .unwrap_or_default();
        let flow = self.agy_login.clone().or_else(login::installed);
        let waiting = flow.as_ref().is_some_and(|f| f.waiting());
        tracing::info!(action, waiting, "router: agy login click");
        match action {
            "paste" if waiting => {
                // silent-ok: logged by Out::modal
                let _ = self
                    .queue
                    .out()
                    .modal(&click.interaction, &login::code_modal())
                    .await;
            }
            "code" if waiting => {
                self.ack(&click.interaction).await;
                let (Some(flow), Some(channel)) = (flow, channel_of(&click)) else {
                    tracing::warn!(reason = "no channel", "router: agy login click skipped");
                    return;
                };
                self.say(channel, login::checking_text()).await;
                // silent-ok: an empty modal value is refused by `clean_code` with its own reply
                let code = click.values.first().cloned().unwrap_or_default();
                let verdict = agy_login_submit(flow, code).await;
                self.say(channel, &verdict).await;
            }
            "paste" | "code" => {
                self.ack(&click.interaction).await;
                tracing::warn!(
                    action,
                    reason = "no flow",
                    "router: agy login click refused"
                );
                if let Some(channel) = channel_of(&click) {
                    self.say(channel, &login::expired_text()).await;
                }
            }
            _ => {
                tracing::info!(custom_id = %click.custom_id, reason = "unsupported", "router: agy login click acked only");
                self.ack(&click.interaction).await;
            }
        }
    }
}
