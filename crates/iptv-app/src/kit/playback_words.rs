//! Shared playback waiting and failure wording (no addresses, no feature
//! dependencies).

use iptv_core::playback::{Cause, ErrorKind};
use iptv_presentation::capabilities::Reason;
use iptv_presentation::playback_health::Waiting;

use crate::kit::i18n::{tr, trf};

/// Localized explanation for a capability/availability [`Reason`].
pub fn reason(reason: Reason) -> &'static str {
    match reason {
        Reason::Casting => tr("Stop casting to open multiview."),
        Reason::WaitingForPlayer => tr("Waiting for player availability"),
        Reason::UnsupportedPip => tr("Picture in picture is unavailable on this device"),
        Reason::PlaybackRequired => tr("Play a channel first"),
        Reason::ExtraPlayerWindows => tr("Close the extra player windows before opening multiview"),
        Reason::DecoderLimit => tr("No additional player surface is available"),
        Reason::PipAlreadyActive => tr("Picture in picture is already open"),
        Reason::MainPlayerRequired => tr("Use the main player for multiview"),
        Reason::PhoneUpright => tr("Turn the phone sideways for multiview"),
        Reason::WindowTooSmall => tr("Make the window larger for multiview"),
        Reason::MeteredNetwork => tr("Multiview is unavailable on a metered network"),
        Reason::ConnectionLimit => tr("Your provider allows one stream at a time"),
    }
}

/// Our own wording for a failure.
pub(crate) fn failure_message(
    kind: &ErrorKind,
    catch_up: bool,
    account_limit: Option<u32>,
) -> String {
    let fixed = match kind {
        ErrorKind::Unavailable if catch_up => tr("This program can't be replayed."),
        ErrorKind::Unavailable => tr("This channel has no stream address."),
        ErrorKind::Account => tr("The provider refused this account."),
        ErrorKind::StreamLimit => tr("No provider connection available; check Streams at once"),
        ErrorKind::HttpsDowngrade => tr("This provider redirected to an unencrypted connection."),
        // True on a card with or without retries behind it.
        ErrorKind::RecordingReserved => tr("A recording is using the connection."),
        ErrorKind::Http(404 | 410) => tr("The provider doesn't have this stream."),
        _ if kind.cause() == Cause::Refused => return refused_message(account_limit),
        ErrorKind::Http(_) => tr("The provider answered with an error."),
        ErrorKind::Network => tr("Can't reach the provider. Check the connection."),
        ErrorKind::Format => tr("This stream's format isn't supported."),
        ErrorKind::Ended => tr("The stream ended."),
        ErrorKind::Stalled => tr("The stream stopped sending video."),
        ErrorKind::Resolve => tr("The portal didn't give a stream address."),
        ErrorKind::Other => tr("Playback stopped with an error."),
    };
    fixed.to_owned()
}

/// The provider refuses the stream for now: most often every stream the
/// account allows plays elsewhere.
fn refused_message(account_limit: Option<u32>) -> String {
    match account_limit {
        Some(n) => trf(
            "{count, plural, \
             one {Your provider allows # stream at once — another device may be using it.} \
             other {Your provider allows # streams at once — another device may be using one.}}",
            &[("count", n.into())],
        ),
        None => tr("The provider is refusing this stream for now.").into(),
    }
}

/// The waiting pill's words.
pub(crate) fn waiting_text(waiting: &Waiting) -> String {
    match waiting {
        Waiting::Loading => tr("Loading…").into(),
        Waiting::Buffering => tr("Buffering…").into(),
        Waiting::Recording => tr("Waiting for the recording to free the connection").into(),
        Waiting::Reconnecting { .. } => tr("Reconnecting…").into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_failure_has_its_own_words_without_addresses() {
        let replay = failure_message(&ErrorKind::Unavailable, true, None);
        assert_eq!(replay, "This program can't be replayed.");
        let cases = [
            (
                ErrorKind::Unavailable,
                "This channel has no stream address.",
            ),
            (ErrorKind::Account, "The provider refused this account."),
            (
                ErrorKind::RecordingReserved,
                "A recording is using the connection.",
            ),
            (
                ErrorKind::StreamLimit,
                "No provider connection available; check Streams at once",
            ),
            (
                ErrorKind::HttpsDowngrade,
                "This provider redirected to an unencrypted connection.",
            ),
            (
                ErrorKind::Http(410),
                "The provider doesn't have this stream.",
            ),
            (ErrorKind::Http(500), "The provider answered with an error."),
            (ErrorKind::Format, "This stream's format isn't supported."),
            (ErrorKind::Ended, "The stream ended."),
            (ErrorKind::Stalled, "The stream stopped sending video."),
            (
                ErrorKind::Resolve,
                "The portal didn't give a stream address.",
            ),
            (ErrorKind::Other, "Playback stopped with an error."),
        ];
        for (kind, words) in cases {
            assert_eq!(failure_message(&kind, false, None), words, "{kind:?}");
        }
        assert_eq!(waiting_text(&Waiting::Loading), "Loading…");
        assert_eq!(waiting_text(&Waiting::Buffering), "Buffering…");
    }

    #[test]
    fn a_refusal_names_the_accounts_streams_when_known() {
        let refused = failure_message(&ErrorKind::Http(509), false, None);
        assert_eq!(refused, "The provider is refusing this stream for now.");
        let full = failure_message(&ErrorKind::Http(403), false, Some(2));
        assert!(
            full.starts_with("Your provider allows 2 streams at once"),
            "{full}"
        );
        let one = failure_message(&ErrorKind::Http(429), false, Some(1));
        assert!(
            one.starts_with("Your provider allows 1 stream at once"),
            "{one}"
        );
        assert_eq!(
            failure_message(&ErrorKind::Http(404), false, Some(1)),
            "The provider doesn't have this stream."
        );
        let network = failure_message(&ErrorKind::Network, false, None);
        assert!(!network.contains("://"), "no addresses");
        assert_eq!(
            waiting_text(&Waiting::Reconnecting { attempt: 9 }),
            "Reconnecting…"
        );
    }
}
