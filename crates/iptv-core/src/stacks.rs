//! Channel stacks across playlists and stream ranking rules.
//!
//! A [`ChannelStack`] ties duplicate channels from multiple playlists together
//! so playback picks the healthiest stream and fails over to backups on error.

use std::cmp::{Ordering, Reverse};
use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct StackId(pub i64);

impl fmt::Display for StackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum StackPriorityMode {
    /// Buffer-free health first, then fewer stalls, faster startup, higher
    /// resolution, higher bitrate, higher fps, and manual order last.
    #[default]
    QualityFirst,
    /// User-defined order, demoting streams that timed out or failed.
    Manual,
}

impl StackPriorityMode {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::QualityFirst => "quality_first",
            Self::Manual => "manual",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "quality_first" => Some(Self::QualityFirst),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StackMember {
    pub source: i64,
    pub channel: String,
}

impl StackMember {
    pub fn new(source: i64, channel: impl Into<String>) -> Self {
        Self {
            source,
            channel: channel.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeOutcome {
    Healthy,
    Buffered,
    TimedOut,
    Failed,
}

impl ProbeOutcome {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Buffered => "buffered",
            Self::TimedOut => "timed_out",
            Self::Failed => "failed",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "healthy" => Some(Self::Healthy),
            "buffered" => Some(Self::Buffered),
            "timed_out" => Some(Self::TimedOut),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Latest stability and media stats for one candidate stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamProbeMetrics {
    pub outcome: ProbeOutcome,
    /// Milliseconds to the first decoded frame, if measured.
    pub startup_ms: Option<u32>,
    pub stall_count: u32,
    pub buffer_events: u32,
    pub width: u32,
    pub height: u32,
    /// Frame rate scaled by 100 (`5994` = 59.94 fps) so metrics stay `Eq`.
    pub fps_x100: u32,
    /// Bits per second (`0` if unknown).
    pub bitrate: u32,
    /// Unix seconds when recorded.
    pub measured_at: i64,
}

impl StreamProbeMetrics {
    /// Encodes floating-point fps as `fps_x100`, clamping invalid values to `0`.
    pub fn fps_from_f32(fps: f32) -> u32 {
        if !fps.is_finite() || fps <= 0.0 {
            return 0;
        }
        let scaled = (f64::from(fps) * 100.0).round();
        if scaled >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            scaled as u32
        }
    }

    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub fn stability_events(&self) -> u64 {
        u64::from(self.stall_count).saturating_add(u64::from(self.buffer_events))
    }

    pub fn is_buffer_free(&self) -> bool {
        self.outcome == ProbeOutcome::Healthy && self.stability_events() == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelStack {
    pub id: StackId,
    pub name: String,
    pub priority_mode: StackPriorityMode,
    /// Manual preference order (index 0 first).
    pub members: Vec<StackMember>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemberCandidate<'a> {
    pub member: &'a StackMember,
    pub manual_order: usize,
    pub metrics: Option<&'a StreamProbeMetrics>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct QualitySortKey<'a> {
    tier: u8,
    stability_events: u64,
    startup: (u8, u32),
    rev_pixels: Reverse<u64>,
    rev_bitrate: Reverse<u32>,
    rev_fps_x100: Reverse<u32>,
    manual_order: usize,
    source: i64,
    channel: &'a str,
}

fn quality_tier(metrics: Option<&StreamProbeMetrics>) -> u8 {
    match metrics {
        Some(m) if m.is_buffer_free() => 0,
        Some(m) if m.outcome == ProbeOutcome::Healthy => 1,
        Some(m) if m.outcome == ProbeOutcome::Buffered => 2,
        // Try unprobed streams before ones known to time out or fail.
        None => 3,
        Some(m) if m.outcome == ProbeOutcome::TimedOut => 4,
        Some(_) => 5,
    }
}

fn quality_sort_key<'a>(candidate: &MemberCandidate<'a>) -> QualitySortKey<'a> {
    let tier = quality_tier(candidate.metrics);
    // Ignore stale bitrate/resolution on unprobed or failed tiers so manual order governs fallback.
    let playable = (tier <= 2).then_some(candidate.metrics).flatten();
    let (stability_events, startup, rev_pixels, rev_bitrate, rev_fps_x100) = match playable {
        Some(m) => (
            m.stability_events(),
            m.startup_ms.map_or((1, u32::MAX), |ms| (0, ms)),
            Reverse(m.pixels()),
            Reverse(m.bitrate),
            Reverse(m.fps_x100),
        ),
        None => (0, (0, 0), Reverse(0), Reverse(0), Reverse(0)),
    };
    QualitySortKey {
        tier,
        stability_events,
        startup,
        rev_pixels,
        rev_bitrate,
        rev_fps_x100,
        manual_order: candidate.manual_order,
        source: candidate.member.source,
        channel: candidate.member.channel.as_str(),
    }
}

fn manual_sort_key<'a>(candidate: &MemberCandidate<'a>) -> (u8, usize, i64, &'a str) {
    let tier = match candidate.metrics.map(|m| m.outcome) {
        None | Some(ProbeOutcome::Healthy | ProbeOutcome::Buffered) => 0,
        Some(ProbeOutcome::TimedOut) => 1,
        Some(ProbeOutcome::Failed) => 2,
    };
    (
        tier,
        candidate.manual_order,
        candidate.member.source,
        candidate.member.channel.as_str(),
    )
}

pub fn compare_candidates(
    mode: StackPriorityMode,
    a: &MemberCandidate<'_>,
    b: &MemberCandidate<'_>,
) -> Ordering {
    match mode {
        StackPriorityMode::QualityFirst => quality_sort_key(a).cmp(&quality_sort_key(b)),
        StackPriorityMode::Manual => manual_sort_key(a).cmp(&manual_sort_key(b)),
    }
}

pub fn rank_members<'a, F>(stack: &'a ChannelStack, mut metrics_for: F) -> Vec<MemberCandidate<'a>>
where
    F: FnMut(&StackMember) -> Option<&'a StreamProbeMetrics>,
{
    let mut ranked: Vec<MemberCandidate<'a>> = stack
        .members
        .iter()
        .enumerate()
        .map(|(manual_order, member)| MemberCandidate {
            member,
            manual_order,
            metrics: metrics_for(member),
        })
        .collect();
    ranked.sort_by(|a, b| compare_candidates(stack.priority_mode, a, b));
    ranked
}

/// Picks the next backup feed in `stack`, skipping already tried members,
/// excluded sources (such as disabled or locked playlists), and failed streams.
pub fn next_failover_candidate<'a, F>(
    stack: &'a ChannelStack,
    metrics_for: F,
    attempted: &[&StackMember],
    excluded_sources: &[i64],
) -> Option<MemberCandidate<'a>>
where
    F: FnMut(&StackMember) -> Option<&'a StreamProbeMetrics>,
{
    let tried: HashSet<(i64, &str)> = attempted
        .iter()
        .map(|m| (m.source, m.channel.as_str()))
        .collect();
    rank_members(stack, metrics_for).into_iter().find(|cand| {
        !excluded_sources.contains(&cand.member.source)
            && !tried.contains(&(cand.member.source, cand.member.channel.as_str()))
            && !matches!(
                cand.metrics.map(|m| m.outcome),
                Some(ProbeOutcome::TimedOut | ProbeOutcome::Failed)
            )
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn metrics(
        outcome: ProbeOutcome,
        (stall_count, buffer_events): (u32, u32),
        startup_ms: Option<u32>,
        (width, height): (u32, u32),
        (fps, bitrate): (f32, u32),
    ) -> StreamProbeMetrics {
        StreamProbeMetrics {
            outcome,
            startup_ms,
            stall_count,
            buffer_events,
            width,
            height,
            fps_x100: StreamProbeMetrics::fps_from_f32(fps),
            bitrate,
            measured_at: 1_700_000_000,
        }
    }

    fn dead(outcome: ProbeOutcome) -> StreamProbeMetrics {
        metrics(outcome, (0, 0), None, (0, 0), (0.0, 0))
    }

    fn member(source: i64, channel: &str) -> StackMember {
        StackMember::new(source, channel)
    }

    #[test]
    fn quality_first_prefers_buffer_free_over_higher_resolution_with_stalls() {
        let stack = ChannelStack {
            id: StackId(1),
            name: "Alpha News".to_owned(),
            priority_mode: StackPriorityMode::QualityFirst,
            members: vec![
                member(1, "ch-4k-stalling"),
                member(2, "ch-1080p-smooth"),
                member(3, "ch-720p-buffered"),
                member(4, "ch-unprobed"),
                member(5, "ch-timeout"),
                member(6, "ch-failed"),
            ],
        };
        let telemetry = HashMap::from([
            (
                member(1, "ch-4k-stalling"),
                metrics(
                    ProbeOutcome::Healthy,
                    (1, 0),
                    Some(200),
                    (3840, 2160),
                    (60.0, 20_000_000),
                ),
            ),
            (
                member(2, "ch-1080p-smooth"),
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(450),
                    (1920, 1080),
                    (50.0, 6_000_000),
                ),
            ),
            (
                member(3, "ch-720p-buffered"),
                metrics(
                    ProbeOutcome::Buffered,
                    (0, 2),
                    Some(300),
                    (1280, 720),
                    (50.0, 4_000_000),
                ),
            ),
            (member(5, "ch-timeout"), dead(ProbeOutcome::TimedOut)),
            (
                member(6, "ch-failed"),
                metrics(
                    ProbeOutcome::Failed,
                    (0, 0),
                    Some(10),
                    (1920, 1080),
                    (60.0, 9_000_000),
                ),
            ),
        ]);

        let ranked: Vec<i64> = rank_members(&stack, |m| telemetry.get(m))
            .into_iter()
            .map(|c| c.member.source)
            .collect();
        assert_eq!(ranked, vec![2, 1, 3, 4, 5, 6]);
    }

    #[test]
    fn quality_first_breaks_buffer_free_ties_by_startup_res_bitrate_fps_then_manual() {
        let stack = ChannelStack {
            id: StackId(2),
            name: "Beta Sports".to_owned(),
            priority_mode: StackPriorityMode::QualityFirst,
            members: vec![
                member(1, "slow-4k"),
                member(2, "fast-1080-low"),
                member(3, "fast-1080-hi-50"),
                member(4, "fast-1080-hi-60-a"),
                member(5, "fast-1080-hi-60-b"),
            ],
        };
        let telemetry = HashMap::from([
            (
                member(1, "slow-4k"),
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(900),
                    (3840, 2160),
                    (60.0, 18_000_000),
                ),
            ),
            (
                member(2, "fast-1080-low"),
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(300),
                    (1920, 1080),
                    (60.0, 4_000_000),
                ),
            ),
            (
                member(3, "fast-1080-hi-50"),
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(300),
                    (1920, 1080),
                    (50.0, 8_000_000),
                ),
            ),
            (
                member(4, "fast-1080-hi-60-a"),
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(300),
                    (1920, 1080),
                    (59.94, 8_000_000),
                ),
            ),
            (
                member(5, "fast-1080-hi-60-b"),
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(300),
                    (1920, 1080),
                    (59.94, 8_000_000),
                ),
            ),
        ]);

        let channels: Vec<&str> = rank_members(&stack, |m| telemetry.get(m))
            .into_iter()
            .map(|c| c.member.channel.as_str())
            .collect();
        assert_eq!(
            channels,
            vec![
                "fast-1080-hi-60-a",
                "fast-1080-hi-60-b",
                "fast-1080-hi-50",
                "fast-1080-low",
                "slow-4k",
            ]
        );
    }

    #[test]
    fn manual_mode_preserves_order_while_demoting_timed_out_and_failed() {
        let stack = ChannelStack {
            id: StackId(3),
            name: "Gamma Cinema".to_owned(),
            priority_mode: StackPriorityMode::Manual,
            members: vec![
                member(1, "first-failed"),
                member(2, "second-unprobed"),
                member(3, "third-healthy"),
                member(4, "fourth-timed-out"),
            ],
        };
        let telemetry = HashMap::from([
            (member(1, "first-failed"), dead(ProbeOutcome::Failed)),
            (
                member(3, "third-healthy"),
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(120),
                    (1920, 1080),
                    (60.0, 10_000_000),
                ),
            ),
            (member(4, "fourth-timed-out"), dead(ProbeOutcome::TimedOut)),
        ]);

        let channels: Vec<&str> = rank_members(&stack, |m| telemetry.get(m))
            .into_iter()
            .map(|c| c.member.channel.as_str())
            .collect();
        assert_eq!(
            channels,
            vec![
                "second-unprobed",
                "third-healthy",
                "fourth-timed-out",
                "first-failed",
            ]
        );
    }

    #[test]
    fn failover_skips_attempted_excluded_sources_and_dead_streams() {
        let m1 = member(1, "primary");
        let m2 = member(2, "locked-best");
        let m3 = member(3, "dead");
        let m4 = member(4, "backup");
        let stack = ChannelStack {
            id: StackId(4),
            name: "Delta Doc".to_owned(),
            priority_mode: StackPriorityMode::QualityFirst,
            members: vec![m1.clone(), m2.clone(), m3.clone(), m4.clone()],
        };
        let telemetry = HashMap::from([
            (
                m2,
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(100),
                    (3840, 2160),
                    (60.0, 15_000_000),
                ),
            ),
            (m3, dead(ProbeOutcome::Failed)),
            (
                m4.clone(),
                metrics(
                    ProbeOutcome::Healthy,
                    (0, 0),
                    Some(400),
                    (1920, 1080),
                    (50.0, 5_000_000),
                ),
            ),
        ]);

        let next = next_failover_candidate(&stack, |m| telemetry.get(m), &[&m1], &[2])
            .expect("backup feed selected");
        assert_eq!(next.member, &m4);
        assert!(next_failover_candidate(&stack, |m| telemetry.get(m), &[&m1, &m4], &[2]).is_none());
    }

    #[test]
    fn metrics_helpers_and_slugs_round_trip() {
        assert_eq!(StreamProbeMetrics::fps_from_f32(59.94), 5994);
        assert_eq!(StreamProbeMetrics::fps_from_f32(f32::NAN), 0);
        assert_eq!(StreamProbeMetrics::fps_from_f32(-10.0), 0);
        for mode in [StackPriorityMode::QualityFirst, StackPriorityMode::Manual] {
            assert_eq!(StackPriorityMode::from_slug(mode.slug()), Some(mode));
        }
        assert_eq!(StackPriorityMode::from_slug("unknown"), None);
        for outcome in [
            ProbeOutcome::Healthy,
            ProbeOutcome::Buffered,
            ProbeOutcome::TimedOut,
            ProbeOutcome::Failed,
        ] {
            assert_eq!(ProbeOutcome::from_slug(outcome.slug()), Some(outcome));
        }
    }
}
