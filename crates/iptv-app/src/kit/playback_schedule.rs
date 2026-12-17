//! What the guide says about the playing program, for a [`Playback`].

use crate::Playback;
use iptv_core::guide::{Listing, Program, Schedule};

/// What the guide says about the playing program, for a [`Playback`] (which
/// lives in presentation and cannot carry guide lookups itself).
pub(crate) trait PlaybackSchedule: Sized {
    /// Use the selected bounds for the replay timeline even when its guide cell
    /// now belongs to a different programme.
    fn program(self, schedule: &dyn Schedule, channel: usize, now: impl FnOnce() -> i32)
    -> Program;

    fn listing(self, schedule: &dyn Schedule, channel: usize, program: Program) -> Option<Listing>;
}

impl PlaybackSchedule for Playback {
    fn program(
        self,
        schedule: &dyn Schedule,
        channel: usize,
        now: impl FnOnce() -> i32,
    ) -> Program {
        match self {
            Playback::Live => schedule.program_at(channel, now()),
            Playback::CatchUp {
                window: Some(window),
                ..
            } => {
                let start = crate::kit::clock::minute_of(schedule, window.start);
                let end = crate::kit::clock::minute_of(schedule, window.end);
                Program {
                    start,
                    end: end.max(start.saturating_add(1)),
                }
            }
            Playback::CatchUp { start, .. } => schedule.program_at(channel, start),
        }
    }

    fn listing(self, schedule: &dyn Schedule, channel: usize, program: Program) -> Option<Listing> {
        let Playback::CatchUp {
            window: Some(window),
            ..
        } = self
        else {
            return schedule.listing(channel, program);
        };
        iptv_guide::combined::epg_channel(schedule, channel)
            .and_then(|(epg, local)| epg.archive_listing(local, window))
            .or(Some(Listing::Gap))
    }
}
