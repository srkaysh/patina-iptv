//! What plays on a surface, as one pure value (step C1).
//!
//! The window holds the inputs as separate signals (the playing channel row,
//! live or catch-up, a movie, a recording); [`SurfacePlay`] is the one read
//! over them, so every consumer asks the same question of the same value
//! instead of rederiving the answer from two to four signals. No signals, no
//! owner: the caller reads its inputs (tracked or not) and builds the value.

use iptv_guide::playback::Archive;

/// What the player is showing for the playing channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Playback {
    Live,
    /// An archived program. The guide minute locates its cell, while a
    /// selected EPG listing keeps both UTC bounds through seeks and retries.
    CatchUp {
        start: i32,
        offset: i32,
        window: Option<Archive>,
    },
}

/// What a surface plays, classified once for every consumer.
///
/// Starting VOD or a recording clears the channel and resets [`Playback`]
/// to Live, so the kinds do not overlap in practice; the order of
/// [`SurfacePlay::content`] (recording, movie, catch-up, live, nothing) only
/// settles inconsistent inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    Nothing,
    Live { channel: usize },
    CatchUp,
    Vod,
    Recording,
}

impl Content {
    /// Catch-up, recordings and VOD use replay controls. The native player
    /// decides separately whether a particular stream can seek.
    pub fn is_replay(self) -> bool {
        matches!(self, Self::CatchUp | Self::Vod | Self::Recording)
    }

    pub fn is_on_demand(self) -> bool {
        matches!(self, Self::Vod | Self::Recording)
    }

    /// The channel playing live here: not a replay, recording, movie or episode.
    pub fn live_channel(self) -> Option<usize> {
        match self {
            Self::Live { channel } => Some(channel),
            _ => None,
        }
    }
}

/// The inputs of one surface's answer, joined: the playing channel row, the
/// live or catch-up mode, and whether a movie or a recording is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfacePlay {
    channel: Option<usize>,
    playback: Playback,
    vod: bool,
    recorded: bool,
}

impl SurfacePlay {
    pub fn new(channel: Option<usize>, playback: Playback, vod: bool, recorded: bool) -> Self {
        Self {
            channel,
            playback,
            vod,
            recorded,
        }
    }

    /// Nothing plays: no channel, the Live mode, no movie, no recording.
    pub fn nothing() -> Self {
        Self::new(None, Playback::Live, false, false)
    }

    /// The same surface with another playing channel row.
    pub fn with_channel(self, channel: Option<usize>) -> Self {
        Self { channel, ..self }
    }

    /// The same surface in another mode.
    pub fn with_playback(self, playback: Playback) -> Self {
        Self { playback, ..self }
    }

    /// The one classification: recorded, then movie, then catch-up, then the
    /// playing channel live, else nothing.
    pub fn content(self) -> Content {
        if self.recorded {
            Content::Recording
        } else if self.vod {
            Content::Vod
        } else if matches!(self.playback, Playback::CatchUp { .. }) {
            Content::CatchUp
        } else if let Some(channel) = self.channel {
            Content::Live { channel }
        } else {
            Content::Nothing
        }
    }

    /// The playing channel row, whatever else is open (the channel signal).
    pub fn channel(self) -> Option<usize> {
        self.channel
    }

    /// Live or catch-up for the playing channel (the playback signal).
    pub fn playback(self) -> Playback {
        self.playback
    }

    /// A movie, episode or recording is open.
    pub fn is_on_demand(self) -> bool {
        self.vod || self.recorded
    }

    /// Replay controls apply: catch-up, a recording or a movie.
    pub fn is_replay(self) -> bool {
        matches!(self.playback, Playback::CatchUp { .. }) || self.is_on_demand()
    }

    /// Something plays: a channel row, a movie or a recording.
    pub fn has_active_playback(self) -> bool {
        self.channel.is_some() || self.is_on_demand()
    }

    /// `channel` is the playing row and plays live (a movie or recording open
    /// beside it does not change this answer).
    pub fn plays_live(self, channel: usize) -> bool {
        self.plays(channel, Playback::Live)
    }

    /// `channel` is the playing row, in exactly this mode.
    pub fn plays(self, channel: usize, playback: Playback) -> bool {
        self.channel == Some(channel) && self.playback == playback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catch_up() -> Playback {
        Playback::CatchUp {
            start: 600,
            offset: 0,
            window: None,
        }
    }

    #[test]
    fn content_orders_recording_movie_catch_up_live_nothing() {
        let play = |channel, playback, vod, recorded| {
            SurfacePlay::new(channel, playback, vod, recorded).content()
        };
        assert_eq!(play(None, Playback::Live, false, false), Content::Nothing);
        assert_eq!(
            play(Some(2), Playback::Live, false, false),
            Content::Live { channel: 2 }
        );
        assert_eq!(play(Some(2), catch_up(), false, false), Content::CatchUp);
        assert_eq!(play(Some(2), catch_up(), true, false), Content::Vod);
        assert_eq!(play(Some(2), catch_up(), true, true), Content::Recording);
    }

    #[test]
    fn the_narrow_questions_agree_with_the_classification() {
        for channel in [None, Some(3)] {
            for playback in [Playback::Live, catch_up()] {
                for vod in [false, true] {
                    for recorded in [false, true] {
                        let play = SurfacePlay::new(channel, playback, vod, recorded);
                        let content = play.content();
                        assert_eq!(play.is_replay(), content.is_replay());
                        assert_eq!(play.is_on_demand(), content.is_on_demand());
                        assert_eq!(
                            play.has_active_playback(),
                            channel.is_some() || vod || recorded
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_write_changes_one_input_and_leaves_the_others() {
        let play = SurfacePlay::new(Some(4), catch_up(), true, false);
        assert_eq!(
            play.with_channel(None),
            SurfacePlay::new(None, catch_up(), true, false)
        );
        assert_eq!(
            play.with_playback(Playback::Live),
            SurfacePlay::new(Some(4), Playback::Live, true, false)
        );
        assert_eq!(SurfacePlay::nothing().content(), Content::Nothing);
    }

    #[test]
    fn the_questions_follow_the_inputs() {
        let live = SurfacePlay::new(Some(4), Playback::Live, false, false);
        assert!(live.plays_live(4) && !live.plays_live(5));
        assert!(live.has_active_playback() && !live.is_on_demand() && !live.is_replay());

        let replay = SurfacePlay::new(Some(4), catch_up(), false, false);
        assert!(replay.is_replay() && !replay.is_on_demand() && !replay.plays_live(4));

        let movie = SurfacePlay::new(None, Playback::Live, true, false);
        assert!(movie.is_on_demand() && movie.is_replay() && movie.has_active_playback());

        let nothing = SurfacePlay::new(None, Playback::Live, false, false);
        assert!(!nothing.has_active_playback() && !nothing.is_replay());
    }
}
