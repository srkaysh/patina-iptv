//! Synthetic fixtures, shared guards, and observations for application tests.

#[cfg(test)]
pub(crate) mod headless {
    pub(crate) use iptv_test_headless::Headless;
}
#[cfg(feature = "test-support")]
pub(crate) mod pages;
#[cfg(feature = "test-support")]
pub(crate) mod playback;
#[cfg(feature = "test-support")]
pub(crate) mod record_delivery;
#[cfg(test)]
pub(crate) mod row_press;
#[cfg(feature = "test-support")]
pub(crate) mod sports_fixture;
#[cfg(feature = "test-support")]
pub(crate) mod sports_nba_fixture;
#[cfg(feature = "test-support")]
pub(crate) mod sports_preferences;
#[cfg(feature = "test-support")]
pub(crate) mod sports_premier_league_fixture;
#[cfg(feature = "test-support")]
pub(crate) mod sports_setup_fixture;
