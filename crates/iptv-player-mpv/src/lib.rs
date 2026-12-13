//! Native libmpv adapter, and the player and device wire contracts shared
//! with Android.
mod wire;

mod device;
pub use device::{
    Connection, DEVICE_VIEW, DeviceEvent, DeviceEventError, DeviceEventKind, DeviceProp, Display,
    DisplayHdr, DisplayMode, DisplayModeProps, MatchPreference, ModeReport, ModeState,
};

mod events;
pub use events::{
    AudioChange, Hdr, Pacing, PipAction, PlayerEvent, PlayerEventError, PlayerEventKind,
};
mod props;
pub use props::{
    PipProps, PlayerBindings, PlayerProp, PlayerProps, SeekProps, SourceProps, WireValue,
};
mod tracks;
pub use tracks::parse_tracks;

/// Native player preference for periodic local playback measurements.
pub const PLAYBACK_DIAGNOSTICS_PROP: &str = "playbackDiagnostics";

/// Desktop only. Opted-in main surface in a fullscreen playback scene.
pub const MATCH_REFRESH_PROP: &str = "matchRefresh";

/// Whether desktop fullscreen playback can start a new mode change.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefreshPolicy {
    /// Release an outstanding request.
    #[default]
    Off,
    /// Keep the current mode while the viewer uses playback controls.
    Hold,
    /// Consider a switch after stable playback.
    Match,
}

/// The player component, registered by each host.
pub const PLAYER_VIEW: &str = "tv.player";

pub mod pip_window;
pub use pip_window::PIP_VIEW;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios", windows))]
mod mpv;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios", windows))]
pub use mpv::{arrange_compact_window, compact_main_window, register};

#[cfg(all(target_os = "linux", not(test)))]
pub use mpv::{
    hyprland_places_compact_window, hyprland_supports_addressed_modes,
    restore_hyprland_compact_window,
};

/// Whether the compositor owns the main window's compact geometry.
#[cfg(not(all(target_os = "linux", not(test))))]
pub fn hyprland_places_compact_window() -> bool {
    false
}

/// No addressed compositor mode changes are available on this host.
#[cfg(not(all(target_os = "linux", not(test))))]
pub fn hyprland_supports_addressed_modes() -> bool {
    false
}

/// No compositor placement is scheduled on this host.
#[cfg(not(all(target_os = "linux", not(test))))]
pub fn restore_hyprland_compact_window(
    _title: String,
    _complete: impl FnOnce(bool) + Send + 'static,
) -> bool {
    false
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
pub use mpv::observe_fresh_video_frames;

/// The main window turns compact or back: where this adapter draws no
/// desktop window (Android's picture in picture is its host's system
/// window, `PipHost.kt`), there is nothing to ask of the window system.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios", windows)))]
pub fn compact_main_window(_size: Option<(f32, f32)>) {}

/// Arranges or restores a compact desktop window after its presentation applies.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios", windows)))]
pub fn arrange_compact_window(_size: Option<(f32, f32)>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_host_hyprland_stubs_report_unavailable() {
        assert!(!hyprland_places_compact_window());
        assert!(!hyprland_supports_addressed_modes());
        assert!(!restore_hyprland_compact_window(String::new(), |_| {}));
    }
}
