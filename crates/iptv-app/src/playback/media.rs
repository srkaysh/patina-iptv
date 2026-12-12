//! What the open streams offer and how they sound: each surface's tracks
//! and format as the `tv.player` host reports them (`tracks` and `format`
//! events, kept in its [`crate::playback::player::Stream`]), the viewer's track
//! choices, and the app's volume, mute and audio delay (props). A new
//! stream forgets the old one's tracks and choices; the sound settings
//! stay. `video.rs` binds these to the hosts; the panels and choosers read
//! and change the full-screen player's (surface 0).

use iptv_core::tracks::{Kind, Tracks};
use iptv_presentation::player_info::StreamFormat;
use iptv_presentation::tracks::Choice;

use super::player::Stream;

/// Whether this host can delay the sound (`audioDelay`): mpv on the
/// desktop, Media3 through the host's delayed audio sink.
pub const AUDIO_DELAY: bool = true;

/// `surface` opened another stream: its tracks are not known yet and the
/// choices made for the last one do not apply.
pub(crate) fn reset(m: Stream, surface: usize) {
    if m.tracks.with_untracked(|t| *t != Tracks::default()) {
        m.tracks.set(Tracks::default());
    }
    if m.choice.with_untracked(|c| *c != Choice::default()) {
        m.choice.set(Choice::default());
    }
    if m.format.with_untracked(|f| *f != StreamFormat::default()) {
        m.format.set(StreamFormat::default());
    }
    // A new source can replace UHD video without an intervening close.
    // Never publish its token alongside the old picture dimensions.
    if m.size.with_untracked(Option::is_some) {
        m.size.set(None);
    }
    crate::playback::pacing::reset(m, surface);
}

/// The viewer picked `value` (a track id, `auto` or `off`) for `kind` of
/// the full-screen player.
pub(crate) fn choose(stream: Stream, kind: Kind, value: String) {
    log::info!("iptv tracks: {kind:?} → {value}");
    stream.choice.update(|c| match kind {
        Kind::Video => c.video = value,
        Kind::Audio => c.audio = value,
        Kind::Text => c.text = value,
    });
}

/// The host's `tracks` event from `surface`.
pub(crate) fn on_tracks(m: Stream, surface: usize, tracks: Tracks) {
    log::info!(
        "iptv tracks {surface}: {} video, {} audio, {} subtitles",
        tracks.video.len(),
        tracks.audio.len(),
        tracks.text.len()
    );
    if m.tracks.with_untracked(|t| *t != tracks) {
        m.tracks.set(tracks);
    }
}

/// The host's `format` event for the stream, with its known FPS or channel count.
pub(crate) fn on_format(m: Stream, fps: Option<f64>, channels: Option<u32>) {
    let mut f = m.format.get_untracked();
    // The declared rate yields to the measured one (`pacing`) for the
    // source it was measured on.
    if let Some(fps) = fps.filter(|_| !crate::playback::pacing::has_rate(m)) {
        f.fps = fps as f32;
    }
    if let Some(channels) = channels {
        f.channels = channels;
    }
    if m.format.with_untracked(|old| *old != f) {
        m.format.set(f);
    }
}
