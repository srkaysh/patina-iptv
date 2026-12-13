//! Device-local VPN policy exposed by a host to Settings.

/// Device-local route status. Only an authenticated tunnel may report Connected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VpnState {
    #[default]
    Unavailable,
    MissingProfile,
    Off,
    Connecting,
    Connected,
    Blocked,
}

impl VpnState {
    /// The switch represents the requested policy, including during outages.
    pub fn enabled(self) -> bool {
        matches!(self, Self::Connecting | Self::Connected | Self::Blocked)
    }
}

/// Host-owned control for all Patina traffic. Implementations must close direct
/// egress synchronously before starting any asynchronous connection work.
/// A failed connection stays blocked until recovery or explicit disable.
pub trait VpnControl: Send + Sync {
    fn state(&self) -> VpnState;
    fn set_enabled(&self, enabled: bool) -> VpnState;
}
