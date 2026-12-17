//! Resume points for retained media. Positions are source-relative milliseconds.

/// Progress shorter than this resumes from the start and is not listed in
/// Continue watching. Movies, episodes and recordings share this rule.
pub const CONTINUE_MIN_MS: u64 = 5_000;

/// Which kind of media a point belongs to: where its finished tail starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tail {
    /// Movies and episodes: finished once 95% has played, with no cap in
    /// seconds (owner decision 2026-12-16).
    Title,
    /// Recordings: finished in the last minute, or the last 5% if that is
    /// shorter (owner decision 2026-12-16).
    Recording,
}
impl Tail {
    /// The most that may remain unplayed for a title of this length to count
    /// as finished.
    fn remaining_ms(self, duration_ms: u64) -> u64 {
        let five_percent = duration_ms / 20;
        match self {
            Self::Title => five_percent,
            Self::Recording => five_percent.min(60_000),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub completed: bool,
}
impl Progress {
    /// The one place a position becomes a point. A length of zero means
    /// unknown, whatever the kind.
    pub fn observed_as(
        tail: Tail,
        position_ms: u64,
        duration_ms: Option<u64>,
        ended: bool,
    ) -> Self {
        let duration_ms = duration_ms.filter(|duration| *duration > 0);
        let position_ms = duration_ms.map_or(position_ms, |duration| position_ms.min(duration));
        let completed = ended
            || duration_ms.is_some_and(|duration| {
                position_ms > 0 && duration - position_ms <= tail.remaining_ms(duration)
            });
        Self {
            position_ms,
            duration_ms,
            completed,
        }
    }
    /// A movie or episode point.
    pub fn observed(position_ms: u64, duration_ms: Option<u64>, ended: bool) -> Self {
        Self::observed_as(Tail::Title, position_ms, duration_ms, ended)
    }
    /// A recording point.
    pub fn observed_recording(position_ms: u64, duration_ms: Option<u64>, ended: bool) -> Self {
        Self::observed_as(Tail::Recording, position_ms, duration_ms, ended)
    }
    pub fn resume_ms(self) -> u64 {
        if self.unfinished() {
            self.position_ms
        } else {
            0
        }
    }
    /// Whether this saved point belongs in Continue watching or offers
    /// Resume: started for at least [`CONTINUE_MIN_MS`] and not completed
    /// (the store applies the same rule in SQL).
    pub fn unfinished(self) -> bool {
        !self.completed && self.position_ms >= CONTINUE_MIN_MS
    }
}

#[cfg(test)]
mod tests {
    use super::{CONTINUE_MIN_MS, Progress};

    const HOUR: u64 = 3_600_000;

    #[test]
    fn a_recording_is_finished_in_its_last_minute_or_last_five_percent_if_shorter() {
        // A 2-hour recording: the last minute (not 5% = 6 minutes).
        assert!(Progress::observed_recording(2 * HOUR - 60_000, Some(2 * HOUR), false).completed);
        assert!(!Progress::observed_recording(2 * HOUR - 60_001, Some(2 * HOUR), false).completed);
        // A 10-minute recording: 5% = 30 s is shorter than a minute.
        assert!(Progress::observed_recording(570_000, Some(600_000), false).completed);
        assert!(!Progress::observed_recording(569_999, Some(600_000), false).completed);
    }

    #[test]
    fn a_title_keeps_its_ninety_five_percent_line_beside_a_recording_in_the_same_type() {
        // The same 2-hour length and position, one rule per kind.
        let at = 2 * HOUR - 5 * 60_000;
        assert!(Progress::observed(at, Some(2 * HOUR), false).completed);
        assert!(!Progress::observed_recording(at, Some(2 * HOUR), false).completed);
    }

    #[test]
    fn the_resume_minimum_is_exactly_five_seconds_for_both_kinds() {
        // Literals, not the constant: changing the number must fail here.
        for make in [Progress::observed, Progress::observed_recording] {
            assert_eq!(make(4_999, Some(HOUR), false).resume_ms(), 0);
            assert_eq!(make(5_000, Some(HOUR), false).resume_ms(), 5_000);
            assert!(!make(4_999, Some(HOUR), false).unfinished());
            assert!(make(5_000, Some(HOUR), false).unfinished());
        }
        assert_eq!(CONTINUE_MIN_MS, 5_000);
    }

    #[test]
    fn resume_needs_five_seconds_for_both_kinds_and_length_zero_means_unknown() {
        for make in [Progress::observed, Progress::observed_recording] {
            assert_eq!(make(CONTINUE_MIN_MS - 1, Some(HOUR), false).resume_ms(), 0);
            assert_eq!(
                make(CONTINUE_MIN_MS, Some(HOUR), false).resume_ms(),
                CONTINUE_MIN_MS
            );
            assert_eq!(make(2_300, None, false).resume_ms(), 0);
            assert_eq!(make(80_000, Some(0), false).duration_ms, None);
            assert_eq!(make(80_000, Some(0), false).resume_ms(), 80_000);
            assert!(!make(80_000, Some(0), false).completed);
            assert_eq!(make(30_000, Some(HOUR), true).resume_ms(), 0);
            assert_eq!(make(u64::MAX, Some(100), false).position_ms, 100);
        }
    }
}
