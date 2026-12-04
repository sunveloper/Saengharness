//! The run driver: one progress card edited in place, ended by the scored result.

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use twilight_model::channel::message::Embed;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use super::{EvalUi, card_edit, text};
use crate::out::{DeleteButton, Edit, Message, MessageRef};
use crate::prompt_eval::embeds;
use crate::prompt_eval::run::{self, Ctx};
use crate::prompt_eval::{MODE_CALIBRATION, suite};
use crate::t;

impl EvalUi {
    // ── The run driver ────────────────────────────────────────────

    /// One run (suite, multi-arm or calibration) for `channel`: post the start card, edit it with
    /// progress, end it with the scored result; then repaint `card` (the `!eval` card).
    pub async fn drive(
        self: Arc<Self>,
        channel: Id<ChannelMarker>,
        mode: &'static str,
        card: Option<MessageRef>,
    ) {
        let ch = channel.get();
        if run::is_running(ch) {
            tracing::info!(channel = ch, "eval-ui: start refused, run active");
            self.send(channel, &text(run::busy())).await;
            return;
        }
        if let Some(problem) = suite::suite_problem(&self.cfg.suite_dir) {
            tracing::warn!(channel = ch, "eval-ui: start refused, suite unusable");
            self.send(channel, &text(problem)).await;
            return;
        }
        let start = Message {
            embeds: vec![embeds::start_embed(mode, &self.cfg.suite_dir)],
            delete_button: DeleteButton::Never,
            ..Message::default()
        };
        let progress = match self.queue.out().send(channel, &start).await {
            Ok(id) => MessageRef {
                channel,
                message: id,
            },
            Err(error) => {
                tracing::error!(channel = ch, %error, "eval-ui: progress card not sent; run skipped");
                return;
            }
        };
        let base = self.store.get_state(ch);
        tracing::info!(channel = ch, mode, arms = base.arms.len(), target = %base.target, judge = %base.judge, "eval-ui: run start");
        let shown = Arc::new(Mutex::new((Value::Null, base.clone())));

        let render = {
            let shown = shown.clone();
            move |activity: bool| -> Option<Embed> {
                let (payload, state) = shown
                    .lock()
                    .inspect_err(|_| {
                        tracing::warn!(
                            channel = ch,
                            reason = "poisoned lock, card not rendered",
                            "eval-ui: card state lock failed"
                        )
                    })
                    // silent-ok: the poisoned lock is logged above; no card this tick
                    .ok()?
                    .clone();
                if payload.is_null() {
                    return None;
                }
                let run = run::active_run(ch);
                let elapsed = run
                    .as_ref()
                    .and_then(|r| r.started)
                    .map(|s| s.elapsed().as_secs_f64());
                let act = activity.then_some(run.as_ref()).flatten().and_then(|r| {
                    let (job, dir, backend) = (
                        r.job_id.as_ref()?,
                        r.session_dir.as_ref()?,
                        r.backend.as_ref()?,
                    );
                    let path = crate::session::job_io_paths(Path::new(dir), job).0;
                    crate::live_progress::activity(embeds::parser(backend), Some(&path))
                });
                Some(embeds::progress_embed(
                    &payload,
                    &state,
                    mode,
                    run.as_ref(),
                    elapsed,
                    act.as_ref(),
                ))
            }
        };

        let ticker = {
            let ui = self.clone();
            let render = render.clone();
            tokio::spawn(async move {
                let mut card_repainted = false;
                loop {
                    tokio::time::sleep(ui.tick).await;
                    if let Some(embed) = render(true) {
                        ui.queue.queue_edit(
                            progress,
                            Edit {
                                embeds: Some(vec![embed]),
                                ..Edit::default()
                            },
                        );
                    }
                    if let Some(card) = card.filter(|_| !card_repainted && run::is_running(ch)) {
                        card_repainted = true;
                        ui.queue.queue_edit(card, card_edit(ui.card(ch)));
                    }
                }
            })
        };

        let ctx = Ctx {
            host: self.host.clone(),
            cfg: self.cfg.clone(),
            owner: ch,
        };
        let queue = self.queue.clone();
        let state = base.clone();
        let joined = tokio::task::spawn_blocking(move || {
            let mut on_event = |payload: &Value| {
                if let Ok(mut s) = shown.lock().inspect_err(|_| {
                    tracing::warn!(
                        reason = "poisoned lock, event not applied",
                        "eval-ui: card state lock failed"
                    )
                }) {
                    if payload["event"] == "arm" {
                        let name = payload["arm"].as_str().unwrap_or("");
                        if let Some(arm) = base.arms.iter().find(|a| a.name == name) {
                            s.1 = base.with_arm(arm);
                        }
                    }
                    s.0 = payload.clone();
                }
                if let Some(embed) = render(false) {
                    queue.queue_edit(
                        progress,
                        Edit {
                            embeds: Some(vec![embed]),
                            ..Edit::default()
                        },
                    );
                }
            };
            if mode == MODE_CALIBRATION {
                Done::Calibration(run::run_calibration(&ctx, &state, &mut on_event))
            } else {
                Done::Suite(run::run_multi_arm(&ctx, &state, &mut on_event))
            }
        })
        .await;
        ticker.abort();

        let (edit, flat) = match joined {
            Err(error) => {
                run::release(ch);
                tracing::error!(channel = ch, %error, "eval-ui: run task died");
                (
                    error_edit(
                        t!(th: format!("❌ eval หยุดกลางทาง: {error}"), en: format!("❌ eval stopped midway: {error}")),
                    ),
                    Vec::new(),
                )
            }
            Ok(Done::Suite(out)) => match out.error.clone() {
                Some(e) => (error_edit(e), Vec::new()),
                None => {
                    let flat = out.flat_results();
                    let embed = if self.store.get_state(ch).arms.is_empty() && out.arms.len() <= 1 {
                        embeds::summary_embed(&flat)
                    } else {
                        embeds::comparison_embed(&out.arms)
                    };
                    tracing::info!(
                        channel = ch,
                        results = flat.len(),
                        stopped = out.stopped,
                        "eval-ui: run done"
                    );
                    (
                        Edit {
                            content: Some(String::new()),
                            embeds: Some(vec![embed]),
                            ..Edit::default()
                        },
                        flat,
                    )
                }
            },
            Ok(Done::Calibration(out)) => match out.error {
                Some(e) => (error_edit(e), Vec::new()),
                None => {
                    tracing::info!(
                        channel = ch,
                        results = out.results.len(),
                        skipped = out.skipped.len(),
                        "eval-ui: calibration done"
                    );
                    let embed = embeds::calibration_embed(
                        &out.results,
                        &out.skipped,
                        self.cfg.calibration_min,
                    );
                    (
                        Edit {
                            content: Some(String::new()),
                            embeds: Some(vec![embed]),
                            ..Edit::default()
                        },
                        Vec::new(),
                    )
                }
            },
        };
        self.queue.flush_edit(progress, edit).await;
        self.zero_packet(channel, &flat).await;
        if let Some(card) = card {
            self.queue.flush_edit(card, card_edit(self.card(ch))).await;
        }
    }

    /// A run where every prompt scored nothing gets a self-repair card.
    async fn zero_packet(&self, channel: Id<ChannelMarker>, flat: &[Value]) {
        let (Some(cards), Some(packet)) = (
            &self.cards,
            crate::self_repair::eval_zero_packet(channel.get(), flat),
        ) else {
            return;
        };
        if let Err(error) = cards.with_conn(|c| crate::self_repair::save(c, &packet)) {
            tracing::warn!(%channel, %error, "eval-ui: self-repair card skipped");
            return;
        }
        tracing::info!(%channel, packet = %packet.id, "eval-ui: zero-output self-repair card");
        self.send(channel, &crate::self_repair::repair_message(&packet))
            .await;
    }
}

enum Done {
    Suite(run::MultiOutcome),
    Calibration(run::CalibrationOutcome),
}

fn error_edit(content: String) -> Edit {
    Edit {
        content: Some(content),
        embeds: Some(Vec::new()),
        ..Edit::default()
    }
}
