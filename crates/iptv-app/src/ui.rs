//! Small value types and pure helpers shared across the app.

use nsh_core::prelude::*;

use crate::guide::Program;
use crate::wiring::runtime_owner::schedule;

/// The last kind of input (`iptv_presentation::input_mode`): the focus fill and key
/// hints only show for keys, as in Android's touch mode.
pub use iptv_presentation::input_mode::InputMode as Input;

/// How the UI sits over the video layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    /// Opaque guide; video in the preview rectangle.
    Guide,
    /// Full-screen video under a translucent guide.
    Overlay,
    /// Full-screen video, no UI.
    Fullscreen,
}

/// What the player is showing for the playing channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Playback {
    Live,
    /// An archived program. The guide minute locates its cell, while a
    /// selected EPG listing keeps both UTC bounds through seeks and retries.
    CatchUp {
        start: i32,
        offset: i32,
        window: Option<iptv_guide::playback::Archive>,
    },
}

/// What the window is playing, classified once for every consumer.
///
/// The player store (`PlaybackFacts::kind`) owns the answer. The type lives
/// here, beside [`Playback`], so every feature can name it.
///
/// Starting VOD or a recording clears the channel and resets [`Playback`]
/// to Live, so the kinds do not overlap in practice; the order below only
/// settles inconsistent inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlayingKind {
    Nothing,
    Live { channel: usize },
    CatchUp,
    Vod,
    Recording,
}

impl PlayingKind {
    pub(crate) fn classify(
        playing: Option<usize>,
        playback: Playback,
        vod: bool,
        recorded: bool,
    ) -> Self {
        if recorded {
            Self::Recording
        } else if vod {
            Self::Vod
        } else if matches!(playback, Playback::CatchUp { .. }) {
            Self::CatchUp
        } else if let Some(channel) = playing {
            Self::Live { channel }
        } else {
            Self::Nothing
        }
    }

    /// Catch-up, recordings and VOD use replay controls. The native player
    /// decides separately whether a particular stream can seek.
    pub(crate) fn is_replay(self) -> bool {
        matches!(self, Self::CatchUp | Self::Vod | Self::Recording)
    }

    pub(crate) fn is_on_demand(self) -> bool {
        matches!(self, Self::Vod | Self::Recording)
    }

    /// The channel playing live here: not a replay, recording, movie or episode.
    pub(crate) fn live_channel(self) -> Option<usize> {
        match self {
            Self::Live { channel } => Some(channel),
            _ => None,
        }
    }
}

/// Keys handled and handler time, for the status line and logcat.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Stats {
    pub keys: u64,
    pub last_us: u128,
    pub max_us: u128,
}

/// Whether lists are edited by dragging with visible Save and Cancel
/// (tablets and desktops) rather than by OK, the arrows and Back asking
/// to save (TVs and terminals). A property of the host, not of the last
/// input: an editing session keeps one model however it is driven.
pub fn drag_editing() -> bool {
    !matches!(
        idiom(),
        nsh_core::platform::Idiom::Tv | nsh_core::platform::Idiom::Terminal
    )
}

/// Whether `program` on `channel` is inside the channel's catch-up window
/// at guide minute `now`.
pub fn in_archive(channel: usize, program: Program, now: i32) -> bool {
    program.end <= now && program.can_replay(now, schedule().catchup_days(channel))
}

/// `0xRRGGBB` with alpha, as an NSH color.
pub fn tint(rgb_hex: u32, alpha: u8) -> Rgba {
    rgba(crate::theme::with_alpha(rgb_hex, alpha))
}

pub fn channel_name(ch: usize) -> String {
    schedule().channel_name(ch)
}
