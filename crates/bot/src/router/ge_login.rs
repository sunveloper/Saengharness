//! The GE thread-open check's `Logged in` button (docs/ge-web.md#thread-open-check): re-check;
//! signed in = run the held open (the stored message or explorer path) and mark the card done;
//! else the card shows the new state and keeps its button. An unknown flow (restart, newer
//! message) says `login_card::expired_text`.

use super::{Click, Router};
use crate::ge_web::control::{Ready, ready_now, render_ready};
use crate::ge_web::login_card;
use crate::out::{DeleteButton, Edit};

impl Router {
    pub(super) async fn ge_login(&self, mut click: Click) {
        let Some(flow) = login_card::parse_flow(&click.custom_id) else {
            tracing::info!(custom_id = %click.custom_id, reason = "unsupported", "router: ge login click acked only");
            self.ack(&click.interaction).await;
            return;
        };
        let pending = login_card::pending();
        if !pending.contains(flow) {
            tracing::warn!(
                op = "ge_web.open_check",
                flow,
                reason = "no pending open",
                "router: ge login click refused"
            );
            let edit = card_edit(login_card::expired_text(), flow, true);
            self.queue.respond_edit(&mut click.interaction, edit).await;
            return;
        }
        // Ack first: the check can take seconds (Chrome launch, page load).
        self.ack(&click.interaction).await;
        click.interaction.acknowledged = true;
        let ready = ready_now().await;
        tracing::info!(
            op = "ge_web.open_check",
            flow,
            outcome = ready.name(),
            "router: ge login click"
        );
        let Some(target) = click.interaction.message else {
            tracing::warn!(
                op = "ge_web.open_check",
                flow,
                reason = "no message",
                "router: ge login card not edited"
            );
            return;
        };
        if ready != Ready::SignedIn {
            let text = login_card::card_text(&render_ready(&ready));
            self.queue
                .flush_edit(target, card_edit(text, flow, false))
                .await;
            return;
        }
        let Some(open) = pending.take(flow) else {
            // A second press raced this one and took it.
            tracing::info!(
                op = "ge_web.open_check",
                flow,
                reason = "already taken",
                "router: ge login click"
            );
            return;
        };
        self.queue
            .flush_edit(target, card_edit(login_card::done_text(), flow, true))
            .await;
        (open.resume)().await;
    }
}

fn card_edit(text: String, flow: u64, disabled: bool) -> Edit {
    Edit {
        content: Some(text),
        components: Some(login_card::components(flow, disabled)),
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}
