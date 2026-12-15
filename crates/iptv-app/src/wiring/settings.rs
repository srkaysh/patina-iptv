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
use iptv_settings::keys;

use nsh_core::prelude::font_scale;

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

pub fn font_factor() -> f32 {
    #[cfg(feature = "test-support")]
    if let Some(fixture) = nsh_core::prelude::use_context::<FixtureSettings>() {
        return fixture.0.with(|settings| {
            font_choice_factor(settings.choice(keys::FONT_SIZE, &iptv_settings::Target::Global))
        });
    }
    observe();
    font_choice_factor(choice(keys::FONT_SIZE))
}

pub(crate) fn font_choice_factor(choice: &str) -> f32 {
    match choice {
        "small" => 0.9,
        "large" => 1.15,
        "extra_large" => 1.3,
        _ => 1.0,
    }
}

/// How much larger than the default the text draws (reactive): the app's
/// own text size times the system's (Android's font scale, iOS Dynamic
/// Type), which the platform applies to every text. The layout classes
/// and the guide header measure their room in it.
pub fn text_factor() -> f32 {
    font_factor() * font_scale()
}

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
