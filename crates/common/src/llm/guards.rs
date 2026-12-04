// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Runaway-generation guards fed by the stream loop.
//! Two guards: repetition and reasoning.

use std::collections::{HashMap, VecDeque};

/// Repetition detector thresholds (`[harness] repeat_guard_*`, `low_diversity_guard_enabled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepetitionConfig {
    pub identical_run_enabled: bool,
    pub run_length: usize,
    pub low_diversity_enabled: bool,
    pub window: usize,
    pub min_distinct: usize,
}

impl Default for RepetitionConfig {
    fn default() -> Self {
        Self {
            identical_run_enabled: true,
            run_length: 50,
            low_diversity_enabled: false,
            window: 200,
            min_distinct: 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TripReason {
    IdenticalRun,
    LowDiversity,
}

impl TripReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IdenticalRun => "identical-run",
            Self::LowDiversity => "low-diversity",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepetitionTrip {
    pub reason: TripReason,
    /// Offending chunk, cut to 100 chars + `…`.
    pub sample: String,
    pub chunk_count: usize,
}

const TRIP_SAMPLE_MAX_CHARS: usize = 100;

/// Last `capacity` chunks plus a count per distinct value.
struct ChunkRing {
    capacity: usize,
    chunks: VecDeque<String>,
    counts: HashMap<String, usize>,
}

impl ChunkRing {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            chunks: VecDeque::with_capacity(capacity),
            counts: HashMap::new(),
        }
    }

    fn push(&mut self, value: &str) {
        if self.chunks.len() == self.capacity
            && let Some(evicted) = self.chunks.pop_front()
        {
            match self.counts.get_mut(&evicted) {
                Some(count) if *count > 1 => *count -= 1,
                _ => {
                    self.counts.remove(&evicted);
                }
            }
        }
        *self.counts.entry(value.to_owned()).or_default() += 1;
        self.chunks.push_back(value.to_owned());
    }

    fn filled(&self) -> bool {
        self.chunks.len() == self.capacity
    }
}

/// Flags a stream that repeats one chunk `run_length` times in a row, or (when enabled) whose
/// last `window` chunks hold fewer than `min_distinct` distinct values.
pub struct RepetitionGuard {
    config: RepetitionConfig,
    last_value: Option<String>,
    run_count: usize,
    ring: ChunkRing,
}

impl RepetitionGuard {
    pub fn new(config: RepetitionConfig) -> Self {
        Self {
            config,
            last_value: None,
            run_count: 0,
            ring: ChunkRing::new(config.window.max(1)),
        }
    }

    pub fn feed(&mut self, chunk: &str) -> Option<RepetitionTrip> {
        if self.config.identical_run_enabled {
            if self.last_value.as_deref() == Some(chunk) {
                self.run_count += 1;
            } else {
                self.last_value = Some(chunk.to_owned());
                self.run_count = 1;
            }
            if self.run_count >= self.config.run_length {
                return Some(trip(TripReason::IdenticalRun, chunk, self.run_count));
            }
        }
        if self.config.low_diversity_enabled {
            self.ring.push(chunk);
            if self.ring.filled() && self.ring.counts.len() < self.config.min_distinct {
                return Some(trip(TripReason::LowDiversity, chunk, self.config.window));
            }
        }
        None
    }

    /// Turn boundary (a tool call): both detectors start over.
    pub fn reset(&mut self) {
        self.last_value = None;
        self.run_count = 0;
        self.ring = ChunkRing::new(self.config.window.max(1));
    }
}

fn trip(reason: TripReason, chunk: &str, chunk_count: usize) -> RepetitionTrip {
    let sample = crate::text::clip_with(chunk, TRIP_SAMPLE_MAX_CHARS, "…");
    RepetitionTrip {
        reason,
        sample,
        chunk_count,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasoningTrip {
    pub reasoning_chunk_count: u64,
    pub limit: u64,
}

/// Counts reasoning chunks since the last content or tool call; trips at `limit`.
pub struct ReasoningGuard {
    limit: u64,
    count: u64,
}

impl ReasoningGuard {
    pub fn new(limit: u64) -> Self {
        Self { limit, count: 0 }
    }

    pub fn add_reasoning_chunk(&mut self) {
        self.count += 1;
    }

    pub fn mark_content_or_tool_call(&mut self) {
        self.count = 0;
    }

    pub fn check(&self) -> Option<ReasoningTrip> {
        (self.count >= self.limit).then_some(ReasoningTrip {
            reasoning_chunk_count: self.count,
            limit: self.limit,
        })
    }

    pub fn reasoning_chunk_count(&self) -> u64 {
        self.count
    }
}

#[cfg(test)]
mod repetition_tests {
    use super::*;

    const BASE: RepetitionConfig = RepetitionConfig {
        identical_run_enabled: true,
        run_length: 50,
        low_diversity_enabled: true,
        window: 200,
        min_distinct: 5,
    };

    /// Feeds every chunk and returns the last non-null trip.
    fn any_trip<'a>(
        guard: &mut RepetitionGuard,
        chunks: impl IntoIterator<Item = &'a str>,
    ) -> Option<RepetitionTrip> {
        chunks
            .into_iter()
            .fold(None, |trip, c| guard.feed(c).or(trip))
    }

    /// Feeds every chunk and returns the result of the final feed.
    fn last_result<'a>(
        guard: &mut RepetitionGuard,
        chunks: impl IntoIterator<Item = &'a str>,
    ) -> Option<RepetitionTrip> {
        chunks.into_iter().fold(None, |_, c| guard.feed(c))
    }

    fn alternating(n: usize) -> impl Iterator<Item = &'static str> {
        (0..n).map(|i| if i % 2 == 0 { "a" } else { "b" })
    }

    #[test]
    fn does_not_trip_at_run_length_minus_1_repeats() {
        let mut guard = RepetitionGuard::new(BASE);
        let trip = last_result(&mut guard, std::iter::repeat_n("!", BASE.run_length - 1));
        assert_eq!(trip, None);
    }

    #[test]
    fn trips_at_run_length_repeats_with_the_correct_reason_and_count() {
        let mut guard = RepetitionGuard::new(BASE);
        let trip = last_result(&mut guard, std::iter::repeat_n("!", BASE.run_length));
        assert_eq!(
            trip,
            Some(RepetitionTrip {
                reason: TripReason::IdenticalRun,
                sample: "!".into(),
                chunk_count: BASE.run_length,
            })
        );
    }

    #[test]
    fn trips_even_earlier_past_the_threshold_at_run_length_plus_1() {
        let mut guard = RepetitionGuard::new(BASE);
        let trip = any_trip(&mut guard, std::iter::repeat_n("!", BASE.run_length + 1));
        assert_eq!(trip.map(|t| t.reason), Some(TripReason::IdenticalRun));
    }

    #[test]
    fn a_value_change_resets_the_run() {
        let mut guard = RepetitionGuard::new(BASE);
        last_result(&mut guard, std::iter::repeat_n("!", BASE.run_length - 1));
        // Break the run one short of the threshold: '?' starts a new run at count 1.
        assert_eq!(guard.feed("?"), None);
        let trip = last_result(&mut guard, std::iter::repeat_n("?", BASE.run_length - 2));
        assert_eq!(trip, None);
    }

    #[test]
    fn truncates_a_long_offending_value_in_the_sample_to_100_chars() {
        let mut guard = RepetitionGuard::new(BASE);
        let long_chunk = "x".repeat(150);
        let trip = last_result(
            &mut guard,
            std::iter::repeat_n(long_chunk.as_str(), BASE.run_length),
        )
        .expect("trip");
        assert!(trip.sample.chars().count() <= 101, "{}", trip.sample);
        assert!(trip.sample.ends_with('…'), "{}", trip.sample);
    }

    #[test]
    fn stays_disabled_and_never_trips_when_identical_run_enabled_is_false() {
        let mut guard = RepetitionGuard::new(RepetitionConfig {
            identical_run_enabled: false,
            low_diversity_enabled: false,
            ..BASE
        });
        assert_eq!(any_trip(&mut guard, std::iter::repeat_n("!", 500)), None);
    }

    #[test]
    fn trips_on_a_short_cycling_pattern_a_b_a_b_across_the_window() {
        let mut guard = RepetitionGuard::new(RepetitionConfig {
            min_distinct: 5,
            window: 200,
            ..BASE
        });
        let trip = any_trip(&mut guard, alternating(200));
        assert_eq!(trip.map(|t| t.reason), Some(TripReason::LowDiversity));
    }

    #[test]
    fn does_not_trip_on_normal_varied_prose_across_a_long_stream() {
        let words: Vec<&str> = "the quick brown fox jumps over the lazy dog while a curious cat \
            watches from the fence and considers whether to follow or nap instead in the warm \
            afternoon sun"
            .split(' ')
            .collect();
        let chunks: Vec<String> = (0..5000)
            .map(|i| {
                format!(
                    "{}{}",
                    words[i % words.len()],
                    if i % 7 == 0 { '\n' } else { ' ' }
                )
            })
            .collect();
        let mut guard = RepetitionGuard::new(BASE);
        assert_eq!(
            any_trip(&mut guard, chunks.iter().map(String::as_str)),
            None
        );
    }

    #[test]
    fn does_not_trip_before_the_window_has_filled() {
        let mut guard = RepetitionGuard::new(RepetitionConfig {
            identical_run_enabled: false,
            window: 200,
            min_distinct: 5,
            ..BASE
        });
        assert_eq!(any_trip(&mut guard, std::iter::repeat_n("a", 199)), None);
    }

    #[test]
    fn stays_disabled_by_default_matches_ship_default_and_never_trips() {
        let mut guard = RepetitionGuard::new(RepetitionConfig {
            low_diversity_enabled: false,
            ..BASE
        });
        assert_eq!(any_trip(&mut guard, alternating(500)), None);
        assert!(!RepetitionConfig::default().low_diversity_enabled);
    }

    #[test]
    fn clears_both_detectors_so_post_reset_feeding_needs_a_fresh_full_threshold() {
        let mut guard = RepetitionGuard::new(BASE);
        last_result(&mut guard, std::iter::repeat_n("!", BASE.run_length - 1));
        guard.reset();
        let trip = last_result(&mut guard, std::iter::repeat_n("!", BASE.run_length - 1));
        assert_eq!(trip, None);
    }
}

#[cfg(test)]
mod reasoning_tests {
    use super::*;

    fn guard_after(chunks: usize) -> ReasoningGuard {
        let mut guard = ReasoningGuard::new(100);
        (0..chunks).for_each(|_| guard.add_reasoning_chunk());
        guard
    }

    #[test]
    fn does_not_trip_below_the_limit() {
        assert_eq!(guard_after(99).check(), None);
    }

    #[test]
    fn trips_at_exactly_the_limit_with_zero_content_emitted() {
        assert_eq!(
            guard_after(100).check(),
            Some(ReasoningTrip {
                reasoning_chunk_count: 100,
                limit: 100,
            })
        );
    }

    #[test]
    fn a_tool_call_emitted_earlier_in_the_stream_does_not_disarm_a_later_block_the_corrected_semantics()
     {
        // The counter is scoped to the current reasoning block: a tool call resets it instead of
        // latching the guard off for the rest of the stream.
        let mut guard = guard_after(40);
        guard.mark_content_or_tool_call();
        assert_eq!(guard.check(), None);
        (0..100).for_each(|_| guard.add_reasoning_chunk());
        assert_eq!(guard.check().map(|t| t.reasoning_chunk_count), Some(100));
    }

    #[test]
    fn reasoning_that_stays_under_the_limit_and_then_produces_content_completes_normally() {
        let mut guard = guard_after(60);
        assert_eq!(guard.check(), None);
        guard.mark_content_or_tool_call();
        assert_eq!(guard.check(), None);
    }

    #[test]
    fn exposes_the_raw_count_for_logging_regardless_of_trip_state() {
        assert_eq!(guard_after(12).reasoning_chunk_count(), 12);
    }
}
