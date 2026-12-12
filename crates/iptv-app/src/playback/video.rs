//! The persistent video layer: one `tv.player` native component (registered by
//! the Android host, `hosts/android`, and on Linux by `mpv`), laid out per view mode — the preview
//! rectangle in the guide's header, or the whole screen under an overlay or under
//! nothing. Changing modes changes layout only; the player is never recreated.

mod diagnostics;

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use iptv_player_mpv::{PlayerBindings, SourceProps};
use nsh_core::prelude::*;

use crate::stores::player::PlayerStore;

const SURFACES: usize = iptv_core::multiview::MAX_SURFACES;

/// Each surface's opens: `source` values handed to its player with a new
/// url or token (what makes a host open a stream).
static OPENS: [AtomicU64; SURFACES] = [const { AtomicU64::new(0) }; SURFACES];

/// How many streams surface `surface`'s player was told to open so far
/// (for tests: one change of channel must open it once).
pub fn opens(surface: usize) -> u64 {
    OPENS.get(surface).map_or(0, |n| n.load(Ordering::Relaxed))
}

/// Whether any mounted player on `surface` has a source now.
pub fn has_source(surface: usize) -> bool {
    SOURCED
        .get(surface)
        .is_some_and(|s| s.load(Ordering::Relaxed) != 0)
}

static SOURCED: [AtomicUsize; SURFACES] = [const { AtomicUsize::new(0) }; SURFACES];

/// Each binding contributes its own source presence for its mounted lifetime.
struct SourceObservation {
    surface: usize,
    last: RefCell<Option<(String, u64)>>,
}

impl SourceObservation {
    fn observe(&self, source: Option<&SourceProps>) {
        let now = source.map(|s| (s.url.clone(), s.token));
        let mut last = self.last.borrow_mut();
        let sourced = &SOURCED[self.surface];
        match (last.is_some(), now.is_some()) {
            (false, true) => {
                sourced.fetch_add(1, Ordering::Relaxed);
            }
            (true, false) => {
                sourced.fetch_sub(1, Ordering::Relaxed);
            }
            _ => {}
        }
        if now.is_some() && *last != now {
            OPENS[self.surface].fetch_add(1, Ordering::Relaxed);
        }
        *last = now;
    }
}

impl Drop for SourceObservation {
    fn drop(&mut self) {
        if self.last.get_mut().is_some() {
            SOURCED[self.surface].fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Player surface `surface` (0: the full-screen one).
pub fn layer(
    store: PlayerStore,
    surface: usize,
    playback_diagnostics: Signal<bool>,
    desktop_refresh: Signal<iptv_player_mpv::RefreshPolicy>,
) -> impl IntoElement {
    let hooks = store.hooks();
    let observation = SourceObservation {
        surface,
        last: RefCell::new(None),
    };
    let source_prop = hooks.source_prop.clone();
    let surface_paused = hooks.surface_paused.clone();
    let surface_seek = hooks.surface_seek.clone();
    let picture_size = hooks.picture_size.clone();
    let video_track = hooks.video_track.clone();
    let audio_track = hooks.audio_track.clone();
    let text_track = hooks.text_track.clone();
    let surface_volume = hooks.surface_volume.clone();
    let surface_muted = hooks.surface_muted.clone();
    let surface_audio_delay = hooks.surface_audio_delay.clone();
    let surface_pip = hooks.surface_pip.clone();
    let props = PlayerBindings {
        source: Box::new(move || {
            let source = source_prop(surface);
            observation.observe(source.as_ref());
            source
        }),
        paused: Box::new(move || surface_paused(surface)),
        seek: Box::new(move || surface_seek(surface)),
        picture_size: Box::new(move || picture_size(surface)),
        video_track: Box::new(move || video_track(surface)),
        audio_track: Box::new(move || audio_track(surface)),
        text_track: Box::new(move || text_track(surface)),
        volume: Box::new(move || surface_volume(surface)),
        muted: Box::new(move || surface_muted(surface)),
        audio_delay: Box::new(move || surface_audio_delay(surface)),
        pip: Box::new(move || surface_pip(surface)),
    };
    let rect_x = hooks.surface_rect.clone();
    let rect_y = hooks.surface_rect.clone();
    let rect_w = hooks.surface_rect.clone();
    let rect_h = hooks.surface_rect.clone();
    let on_native_event = hooks.on_native_event.clone();
    let mut player = native(iptv_player_mpv::PLAYER_VIEW)
        .test_id("video-player")
        .absolute()
        .left(move || px(rect_x(surface).0))
        .top(move || px(rect_y(surface).1))
        .w(move || px(rect_w(surface).2))
        .h(move || px(rect_h(surface).3));
    if crate::host::DESKTOP || crate::host::ANDROID {
        player = player.prop(iptv_player_mpv::PLAYBACK_DIAGNOSTICS_PROP, move || {
            serde_json::json!(playback_diagnostics.get())
        });
    }
    if crate::host::DESKTOP && surface == 0 {
        player = player.prop(iptv_player_mpv::MATCH_REFRESH_PROP, move || {
            serde_json::json!(desktop_refresh.get())
        });
    }
    // Desktop prototype routing metadata; the shared player wire stays unchanged.
    if crate::host::PLAYER_POPUPS {
        player = player.prop("popupSurface", move || serde_json::json!(surface));
    }
    // Every prop of the contract, under its one declared name.
    for (prop, value) in props.into_wire() {
        player = player.prop(prop.wire(), value);
    }
    player.on_native_event(move |e: &NativeEvent| {
        if crate::host::ANDROID && e.name.as_ref() == "playbackDiagnostics" {
            if playback_diagnostics.get_untracked() {
                diagnostics::log_android(surface, &e.data);
            }
            return;
        }
        on_native_event(surface, e);
    })
}
