//! Frame-rate matching on Android TV, including which display mode a
//! stream's measured frame rate asks for ([`rate::choose`]), and when that
//! mode is requested, tried, kept, reverted and released ([`Matcher`]).
//! Portable policy only: the host reports the display and the stream and
//! executes the request (`displayMode` on `tv.device`); it never decides.
//!
//! The matcher's transitions, by [`Phase`]:
//!
//! | From | Input | To |
//! |---|---|---|
//! | any | setting off (enabled = offered and on), or no display | Idle; the request is cleared, remembered modes forgotten when turned off |
//! | any | system preference Never | Blocked; the request is cleared |
//! | Idle | an eligible source on the main player | Measuring |
//! | Measuring | exact measured rate and HDR type known, the chooser asks for a switch the target is not suppressed for | Dwelling |
//! | Dwelling | 5 s of full-screen dwell, nothing focused over it, speed 1.0, the rate held 10 s if it changed | Notifying |
//! | Dwelling / Notifying | a new token (surfing) | Measuring (dwell from 0; a reopened stream of the same channel keeps it) |
//! | Notifying | an overlay takes the focus, full screen left, speed ≠ 1.0 | Dwelling (the notice waits) |
//! | Notifying | Back | Measuring; that channel is not matched again until restart |
//! | Notifying | 2 s more | Requesting (trial unless the mode was accepted on this display or is the system's own) |
//! | Measuring | back in the app, the target the one kept last | Requesting at once |
//! | Requesting | the mode is active | Trial, or Confirming |
//! | Requesting | 5 s without it | Requesting, the active mode read again for 5 s more, then the mode fails |
//! | Requesting | rejected, or still inactive | The request is released and the next eligible mode gets a notice, or the target is Failed |
//! | Requesting / Trial / Confirming | Back within 10 s of the request | Reverting; the target is suppressed and its mode forgotten until restart |
//! | Trial | Keep | Confirming (accepted, remembered) |
//! | Trial | Revert | Reverting, as Back |
//! | Trial | the countdown ends in the foreground, or the app returns with it unanswered | Reverting; the mode's unanswered count rises (two: unusable) |
//! | Requesting / Trial / Reverting | the display goes, its identity changes, or (not within 5 s of a request) its mode list changes | Idle; released, remembered modes dropped |
//! | Confirming | a clean window of the same source from 10 s after confirmation presents ≥ 0.9 × min(measured, display at confirmation) frames/s with good or unknown spacing | Matched |
//! | Confirming | two consecutive clean windows with too few pictures (no prior deficit) or mostly uneven holds on an exact mode | Reverting; after rollback the next eligible mode can be tried |
//! | Confirming | the window has no presented count (before Android 14) | Matched; inconclusive, never reverted on rendered frames alone |
//! | Reverting | the prior mode is active | Matched (a mode was held before) or Idle (the request cleared) |
//! | Reverting | 5 s without it | Idle; the request cleared |
//! | Measuring / Matched | an exact active mode repeatedly presents full counts with uneven spacing | Notifying if an eligible alternative remains |
//! | Matched | a zap to a channel of the same target, pause, the guide, multiview | Matched |
//! | Matched | a channel with another target dwells | Dwelling → Notifying → Requesting |
//! | Matched | the stream's HDR type is one the mode lacks | Idle; released |
//! | Matched | an ineligible source opens; no source for 10 s; destroyed | Idle; released |
//!
//! A failed mode is skipped for this display setup. Each tune gets at most
//! one alternative after a failure for a given target. An explicit revert
//! suppresses the target refresh rate until restart.

mod matcher;
mod memory;
pub mod rate;

pub use matcher::{
    Ack, Answer, BACK_MS, CONSENT_MS, Check, DWELL_MS, Failure, Matcher, NOTICE_MS, Note, Pacing,
    Phase, Prompt, Request, Revert, Scene, Source, TRIAL_MS,
};
pub use memory::{Memory, UNANSWERED_LIMIT};
pub use rate::{Choice, Connection, Display, Hdr, Mode, ModeKey, Preference, Rate, SetupMode, Why};

#[cfg(test)]
mod tests;
