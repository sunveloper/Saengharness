//! Post-turn background check: after a done turn in a repo, the sloppy-guard scan (log only: its
//! findings post no notice, owner 2026-11-21), then the verify gate when `SAENGHARNESS_VERIFY=on`.
//! A verify notice is a folded `held_notice`: the repair prompt is the owner's to send, never an
//! auto fix job. The verdict settles the turn's experience and continuity rows. A turn that did
//! real work — the gate settled green, or the tree moved since the baseline — ends with the
//! `llm_feedback` card: one button, no model call until the owner presses it; a turn that changed
//! the tree adds the sync-docs button to it (docs/sync-docs.md).
//! Doc: docs/verify-gate.md (post-turn flow), docs/llm-feedback.md.

use std::path::PathBuf;
use std::sync::Arc;

use common::config::Settings;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::bg_check::BgCheck;
use crate::cards::Cards;
use crate::held_notice::{self, Notice};
use crate::llm_feedback;
use crate::out::{self, Message, Out};
use crate::sloppy_guard::{self, Baseline};
use crate::verify_gate::{self, SystemDeps, VerifySettings, not_verified_note};

/// The `RunBackend::post_check` seam: the check registry, the verify settings, the db that holds
/// `verify_green`.
pub struct PostTurn {
    pub checks: Arc<BgCheck>,
    pub verify: VerifySettings,
    pub db: PathBuf,
}

impl PostTurn {
    pub fn new(settings: &Settings, db: PathBuf) -> Self {
        Self {
            checks: BgCheck::new(BgCheck::concurrency(settings)),
            verify: VerifySettings::from_settings(settings),
            db,
        }
    }

    /// No seam wired (tests, a backend without one): the sloppy scan only, verify off.
    pub fn scan_only() -> Self {
        Self {
            checks: BgCheck::new(1),
            verify: VerifySettings {
                enabled: false,
                command: None,
                timeout_s: 600,
            },
            db: PathBuf::new(),
        }
    }
}

/// One done turn in a repo.
pub struct Turn {
    pub job: String,
    pub channel: Id<ChannelMarker>,
    pub repo: PathBuf,
    /// The repo at the turn start.
    pub baseline: Baseline,
    /// The backend waits on the owner (ask, gate, question); read again at post time.
    pub held: Box<dyn Fn() -> bool + Send + Sync>,
    /// Real work may offer the `llm_feedback` card (false: a goal loop turn, ROADMAP §4 P3).
    pub offer_feedback: bool,
}

/// The turn's verdict sink: `Some(true)` green, `Some(false)` red, `None` unverified. Blocking.
pub type Settle = Box<dyn FnOnce(Option<bool>) + Send>;

/// Starts the check as `turn.job`'s [`BgCheck`] entry and returns at once. `settle` fires once:
/// the verdict, or `None` when the check is cancelled (a newer job in the repo, a kill; the
/// channel then gets [`NOT_VERIFIED_NOTE`]) or crashes.
pub fn start(post: Arc<PostTurn>, out: Out, cards: Arc<Cards>, turn: Turn, settle: Settle) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let (job, channel) = (turn.job.clone(), turn.channel);
    let repo = turn.repo.to_string_lossy().into_owned();
    let task = {
        let (post, out) = (post.clone(), out.clone());
        post.checks.clone().start(&job, channel, &repo, async move {
            let _ = tx.send(check(&post, &out, &cards, turn).await); // silent-ok: check receiver dropped means the turn no longer waits for a verdict
        })
    };
    tokio::spawn(async move {
        let verdict = match task.await {
            Ok(()) => rx.await.ok().flatten(),
            Err(error) if error.is_cancelled() => {
                tracing::info!(job = %job, channel = channel.get(), "post-turn: check cancelled, unverified");
                say(&out, channel, not_verified_note()).await;
                None
            }
            Err(error) => {
                tracing::warn!(job = %job, %error, "post-turn: check crashed, unverified");
                None
            }
        };
        if let Err(error) = tokio::task::spawn_blocking(move || settle(verdict)).await {
            tracing::warn!(job = %job, %error, "post-turn: settle failed");
        }
    });
}

async fn check(post: &PostTurn, out: &Out, cards: &Cards, turn: Turn) -> Option<bool> {
    let Turn {
        job,
        channel,
        repo,
        baseline,
        held,
        offer_feedback,
    } = turn;
    let start = Arc::new(baseline);
    // The scan runs for its log line only (owner 2026-11-21: its findings post no notice); the
    // same pass reads whether the turn touched the tree at all (`llm_feedback`'s "real work").
    let changed = {
        let (repo, start) = (repo.clone(), start.clone());
        match tokio::task::spawn_blocking(move || {
            sloppy_guard::scan(&repo, &start);
            sloppy_guard::repo_changed_since(&repo, Some(start.as_ref()))
        })
        .await
        {
            Ok(changed) => changed,
            Err(error) => {
                tracing::warn!(job = %job, channel = channel.get(), %error, reason = "blocking task failed", "post-turn: sloppy scan lost");
                false
            }
        }
    };
    let verdict = {
        if !post.verify.enabled {
            None
        } else {
            let deps = {
                let (settings, db, repo) = (post.verify.clone(), post.db.clone(), repo.clone());
                tokio::task::spawn_blocking(move || {
                    SystemDeps::for_turn(settings, &db, &repo, start)
                })
                .await
            };
            match deps {
                Ok(Ok(deps)) => {
                    let repo = repo.to_string_lossy();
                    let result =
                        verify_gate::check(&post.checks, &job, &repo, Arc::new(deps), held()).await;
                    match result.notice {
                        Some(verify_gate::Notice::Red { headline, prompt }) => {
                            notice(out, cards, channel, &Notice::prompt(&headline, &prompt)).await;
                        }
                        Some(verify_gate::Notice::Inconclusive(note)) => {
                            say(out, channel, &note).await
                        }
                        None => {}
                    }
                    result.verdict
                }
                Ok(Err(error)) => {
                    tracing::warn!(job = %job, %error, "verify gate: db not opened, unverified");
                    None
                }
                Err(error) => {
                    tracing::warn!(job = %job, %error, "verify gate: deps failed, unverified");
                    None
                }
            }
        }
    };
    // Owner 2026-11-21: a turn that did real work offers the feedback card; pressing its one
    // button is the only way the model is asked.
    let qualifies = llm_feedback::qualifies(verdict, changed);
    if qualifies && !offer_feedback {
        tracing::info!(job = %job, channel = channel.get(), reason = "goal loop turn", "post-turn: feedback card skipped");
    }
    // Owner 2026-12-07 (docs/sync-docs.md): a turn that changed the repo also gets the sync-docs
    // button in the same row (`changed` implies `qualifies`, so no card of its own is needed).
    let card = if changed {
        llm_feedback::card_with_sync_docs()
    } else {
        llm_feedback::card()
    };
    if qualifies
        && offer_feedback
        && let Err(error) = out.send(channel, &card).await
    {
        tracing::warn!(job = %job, channel = channel.get(), %error, "post-turn: feedback card not sent");
    }
    verdict
}

async fn notice(out: &Out, cards: &Cards, channel: Id<ChannelMarker>, notice: &Notice) {
    if let Err(error) = held_notice::post(out, cards, channel, notice).await {
        tracing::warn!(channel = channel.get(), %error, "post-turn: notice not sent");
    }
}

/// A plain note, split, never truncated.
async fn say(out: &Out, channel: Id<ChannelMarker>, text: &str) {
    for chunk in out::chunk_text(text, out::DISCORD_CHUNK_SIZE) {
        let message = Message {
            content: chunk,
            ..Message::default()
        };
        if let Err(error) = out.send(channel, &message).await {
            tracing::warn!(channel = channel.get(), %error, "post-turn: note not sent");
        }
    }
}
