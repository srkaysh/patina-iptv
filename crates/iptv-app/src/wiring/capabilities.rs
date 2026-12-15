//! One host projection for feature controls and action admission.
use iptv_presentation::capabilities::RecordNow;

/// Where Record now is offered on the device as it is now (reactive): by
/// its form factor ([`iptv_presentation::capabilities::record_now`]), and
/// nowhere on a host without workers, which cannot record.
pub fn record_now() -> RecordNow {
    if !crate::host::HAS_WORKERS {
        return RecordNow::Absent;
    }
    iptv_presentation::capabilities::record_now(crate::wiring::device::host())
}

/// Whether the Recordings library shows on the device as it is now
/// (reactive): always, never, or once the library's last read found
/// recordings in it ([`iptv_presentation::capabilities::RecordingsLibrary`]).
pub fn recordings_library(owner: nsh_core::prelude::Owner) -> bool {
    crate::root::recordings::library_offered(owner)
}

pub use crate::kit::playback_words::reason;
