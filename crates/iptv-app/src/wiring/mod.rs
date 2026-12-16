//! Runtime, device, settings, and navigation wiring.

pub(crate) mod capabilities;
pub(crate) mod capture_limits;
pub(crate) mod cast_playback;
pub(crate) mod data;
pub(crate) mod device;
pub(crate) mod device_wiring;
pub(crate) mod diagnostics;
#[cfg(feature = "test-support")]
pub(crate) mod guide_window_walkthrough;
pub(crate) mod listen;
pub(crate) mod navigation;
#[cfg(feature = "test-support")]
pub(crate) mod performance_probe;
pub(crate) mod playback_chrome;
pub(crate) mod runtime_events;
pub(crate) mod runtime_owner;
pub(crate) mod runtime_wiring;
pub(crate) mod schedule_clock;
pub(crate) mod settings;
pub(crate) mod settings_offer;
pub(crate) mod settings_wiring;
pub(crate) mod tasks;
pub(crate) mod viewing;
