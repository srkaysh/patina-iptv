//! The app's settings: one `iptv_settings::Settings`, kept in
//! `settings.json` in [`crate::wiring::data::data_dir`] and loaded at startup.
//!
//! - [`get`]: the effective settings, from any thread (the import threads
//!   read the guide's refresh and storage settings).
//! - [`crate::wiring::settings_wiring::read`]: the same inside a reactive closure; it subscribes to
//!   `Ui::app.settings`, which bumps after every change.
//! - `Runtime::set_setting`: validates and applies at once; the file is saved in the
//!   background (`file_writer`), and a save that fails is reported and
//!   undone, so the live settings never stay ahead of what a restart
//!   reads. Only the UI thread writes.
//!
//! Values are global, except a playlist's own movie and series import
//! (`playlists.include_vod`), which its actions on the playlists screen
//! set (`Runtime::set_playlist_setting`). Other playlist-scoped settings read
//! their global value; a deleted playlist's own values go with it. The
//! catalog's Sort keeps `vod.sort` itself.
//!
use std::sync::Arc;

use iptv_settings::Settings;

use crate::kit::facts::SettingsFacts;

thread_local! { static REVISION: std::cell::Cell<Option<SettingsFacts>> = const { std::cell::Cell::new(None) }; }

/// Connects reactive shell consumers to the app's settings revision.
pub(crate) fn bind_revision(revision: SettingsFacts) {
    REVISION.set(Some(revision));
}

pub fn observe() {
    REVISION.with(|v| {
        if let Some(s) = v.get() {
            let _ = s.version();
        }
    });
}

/// Page fixtures read typography from their own in-memory settings.
#[cfg(feature = "test-support")]
#[derive(Clone, Copy)]
pub(crate) struct FixtureSettings(pub nsh_core::prelude::Signal<Arc<Settings>>);

/// The effective settings of the shell's application owner.
pub fn get() -> Arc<Settings> {
    crate::wiring::runtime_owner::runtime().settings()
}

/// Loads the saved settings (startup).
pub fn load() {
    crate::wiring::runtime_owner::runtime().load_settings();
}

pub fn flag(key: iptv_settings::keys::BoolKey) -> bool {
    crate::wiring::runtime_owner::runtime().setting_flag(key)
}

pub fn choice(key: iptv_settings::keys::EnumKey) -> &'static str {
    crate::wiring::runtime_owner::runtime().setting_choice(key)
}

/// `remote.long_press`, in ms.
pub fn long_press_ms() -> u64 {
    crate::wiring::runtime_owner::runtime().long_press_ms()
}

/// Playlists are listed in their hand order (`playlists.sort`), which
/// "Reorder playlists" arranges; sorted by name, it is not offered.
pub fn playlists_by_hand() -> bool {
    crate::wiring::runtime_owner::runtime().playlists_by_hand()
}
