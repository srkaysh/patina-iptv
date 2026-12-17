//! Typed keys for the settings other crates read in code, so a read cannot
//! ask for the wrong type. The test suite checks each against the schema.
//! Add a constant here when a crate starts reading a setting.

/// A key whose value is a [`Value::Bool`](crate::Value::Bool).
/// ```compile_fail
/// let forged = iptv_settings::keys::BoolKey("guide.switch_delay");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoolKey(pub(crate) &'static str);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntKey(pub(crate) &'static str);
/// Milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DurationKey(pub(crate) &'static str);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnumKey(pub(crate) &'static str);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextKey(pub(crate) &'static str);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorKey(pub(crate) &'static str);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindingsKey(pub(crate) &'static str);

pub const LANGUAGE: TextKey = TextKey("general.language");
pub const CLOCK: EnumKey = EnumKey("general.clock");
pub const APP_UPDATE_FREQUENCY: EnumKey = EnumKey("general.app_update_frequency");
pub const APP_UPDATE_CHANNEL: EnumKey = EnumKey("general.app_update_channel");
pub const PLAYBACK_DIAGNOSTICS: BoolKey = BoolKey("general.playback_diagnostics");
pub const AIRPLAY_CASTING: BoolKey = BoolKey("general.airplay_casting");
pub const CHROMECAST_HTTP_RELAY: BoolKey = BoolKey("general.chromecast_http_relay");
pub const CHROMECAST_PROVIDER_URL: BoolKey = BoolKey("general.chromecast_provider_url");

// Input (iptv-nav).
pub const LONG_PRESS: DurationKey = DurationKey("remote.long_press");
pub const DIGIT_TIMEOUT: DurationKey = DurationKey("remote.digit_timeout");
pub const KEY_OVERRIDES: BindingsKey = BindingsKey("remote.key_overrides");
pub const PLAYER_UP_DOWN: EnumKey = EnumKey("remote.player_up_down");

// Player panels (iptv-core panels::Timeouts).
pub const INFO_PANEL_TIMEOUT: DurationKey = DurationKey("player.info_panel_timeout");
pub const CONTROLS_PANEL_TIMEOUT: DurationKey = DurationKey("player.controls_panel_timeout");

// Full-screen play bar shortcuts.
pub const PLAY_BAR_DISPLAY: BoolKey = BoolKey("player.play_bar_display");
pub const PLAY_BAR_SEARCH: BoolKey = BoolKey("player.play_bar_search");
pub const PLAY_BAR_RECORD: BoolKey = BoolKey("player.play_bar_record");
pub const PLAY_BAR_MULTIVIEW: BoolKey = BoolKey("player.play_bar_multiview");

// Channel switching.
pub const SWITCH_DELAY: DurationKey = DurationKey("guide.switch_delay");
pub const FULLSCREEN_TIMEOUT: DurationKey = DurationKey("guide.fullscreen_timeout");
pub const AUTOPLAY: BoolKey = BoolKey("guide.autoplay");
pub const BROWSE_MODE: EnumKey = EnumKey("guide.browse_mode");

// Appearance (iptv-app theme).
pub const ACCENT: ColorKey = ColorKey("appearance.accent");
pub const BACKGROUND: ColorKey = ColorKey("appearance.background");
pub const FONT_SIZE: EnumKey = EnumKey("appearance.font_size");

// Organization.
pub const CHANNEL_SORT: EnumKey = EnumKey("channels.channel_sort");
pub const GROUP_SORT: EnumKey = EnumKey("channels.group_sort");
/// Playlists in lists that show several: by hand or by name.
pub const PLAYLIST_SORT: EnumKey = EnumKey("playlists.sort");
pub const RECENT_COUNT: IntKey = IntKey("history.recent_count");
pub const USER_AGENT: TextKey = TextKey("general.user_agent");

// EPG refresh (iptv-import refresh policy).
pub const EPG_UPDATE: EnumKey = EnumKey("epg.update");

// Sports.
pub const SPORTS_ENABLED: BoolKey = BoolKey("sports.enabled");
pub const SPORTS_ESPN_FIXTURES: BoolKey = BoolKey("guide.espn_fixtures");

// Startup and leaving.
pub const RESUME_LAST_CHANNEL: BoolKey = BoolKey("general.resume_last_channel");
/// Whether the groups column offers the Favorites category.
pub const SHOW_FAVORITES: BoolKey = BoolKey("channels.show_favorites");
pub const SHOW_RECENT: BoolKey = BoolKey("channels.show_recent");
pub const SHOW_ALL_CHANNELS: BoolKey = BoolKey("channels.show_all_channels");
/// The list the guide opens on: All channels, or Favorites when there are any.
pub const PLAYLIST_OPENS: EnumKey = EnumKey("channels.playlist_opens");
/// On by default on Android TV. The older confirm_exit settings remain retired.
pub const DOUBLE_BACK_TO_EXIT: BoolKey = BoolKey("general.double_back_to_exit");
pub const CONFIRM_EXIT: BoolKey = BoolKey("general.confirm_exit");
pub const CONFIRM_EXIT_WINDOW: DurationKey = DurationKey("general.confirm_exit_window");

// Appearance over video.
pub const UI_TRANSPARENCY: IntKey = IntKey("appearance.ui_transparency");

// Guide and player behavior.
pub const BACK_RETURNS_TO_NOW: BoolKey = BoolKey("guide.back_returns_to_now");
pub const INFO_ON_SWITCH: BoolKey = BoolKey("player.info_on_switch");
/// A vertical swipe over full-screen live video changes channel (#285).
pub const SWIPE_TO_ZAP: BoolKey = BoolKey("playback.swipe_to_zap");
pub const PIP_ON_LEAVE: EnumKey = EnumKey("player.pip_on_leave");
/// Multiview: focusing a tile makes it heard (#179).
pub const SOUND_FOLLOWS_TILE: BoolKey = BoolKey("player.sound_follows_tile");
/// Separate opt-in so restoring TV settings cannot change a desktop monitor.
pub const DESKTOP_AFR: BoolKey = BoolKey("playback.desktop_afr");
/// Android TV matches the display to full-screen content.
pub const AFR: BoolKey = BoolKey("playback.afr");

// Catch-up seeking.
pub const SEEK_KEYS: EnumKey = EnumKey("catchup.seek_keys");
pub const FORWARD_STEP: DurationKey = DurationKey("catchup.forward_step");
pub const REWIND_STEP: DurationKey = DurationKey("catchup.rewind_step");
pub const TIMEBAR_STEP: DurationKey = DurationKey("catchup.timebar_step");

// Search.
pub const SEARCH_SHOW_HISTORY: BoolKey = BoolKey("search.show_history");

// Cross-provider channel stacks.
pub const STACK_AUTO_FAILOVER: BoolKey = BoolKey("playback.stack_auto_failover");
pub const STACK_PRIORITY_MODE: EnumKey = EnumKey("playback.stack_priority_mode");
pub const STACK_PROBE_WINDOW: DurationKey = DurationKey("playback.stack_probe_window");
pub const STACK_SCHEDULED_PROBE: BoolKey = BoolKey("playback.stack_scheduled_probe");

/// Every typed key with its expected type name, for the schema test.
pub const ALL: &[(&str, &str)] = &[
    (LANGUAGE.0, "text"),
    (CLOCK.0, "enum"),
    (APP_UPDATE_FREQUENCY.0, "enum"),
    (APP_UPDATE_CHANNEL.0, "enum"),
    (PLAYBACK_DIAGNOSTICS.0, "bool"),
    (AIRPLAY_CASTING.0, "bool"),
    (CHROMECAST_HTTP_RELAY.0, "bool"),
    (CHROMECAST_PROVIDER_URL.0, "bool"),
    (LONG_PRESS.0, "duration"),
    (DIGIT_TIMEOUT.0, "duration"),
    (KEY_OVERRIDES.0, "key_bindings"),
    (PLAYER_UP_DOWN.0, "enum"),
    (INFO_PANEL_TIMEOUT.0, "duration"),
    (CONTROLS_PANEL_TIMEOUT.0, "duration"),
    (SWITCH_DELAY.0, "duration"),
    (FULLSCREEN_TIMEOUT.0, "duration"),
    (AUTOPLAY.0, "bool"),
    (BROWSE_MODE.0, "enum"),
    (ACCENT.0, "color"),
    (BACKGROUND.0, "color"),
    (FONT_SIZE.0, "enum"),
    (CHANNEL_SORT.0, "enum"),
    (GROUP_SORT.0, "enum"),
    (PLAYLIST_SORT.0, "enum"),
    (RECENT_COUNT.0, "integer"),
    (USER_AGENT.0, "text"),
    (EPG_UPDATE.0, "enum"),
    (SPORTS_ENABLED.0, "bool"),
    (SPORTS_ESPN_FIXTURES.0, "bool"),
    (RESUME_LAST_CHANNEL.0, "bool"),
    (SHOW_FAVORITES.0, "bool"),
    (SHOW_RECENT.0, "bool"),
    (SHOW_ALL_CHANNELS.0, "bool"),
    (PLAYLIST_OPENS.0, "enum"),
    (DOUBLE_BACK_TO_EXIT.0, "bool"),
    (CONFIRM_EXIT.0, "bool"),
    (CONFIRM_EXIT_WINDOW.0, "duration"),
    (UI_TRANSPARENCY.0, "integer"),
    (BACK_RETURNS_TO_NOW.0, "bool"),
    (INFO_ON_SWITCH.0, "bool"),
    (SWIPE_TO_ZAP.0, "bool"),
    (PIP_ON_LEAVE.0, "enum"),
    (SOUND_FOLLOWS_TILE.0, "bool"),
    (AFR.0, "bool"),
    (DESKTOP_AFR.0, "bool"),
    (SEEK_KEYS.0, "enum"),
    (FORWARD_STEP.0, "duration"),
    (REWIND_STEP.0, "duration"),
    (TIMEBAR_STEP.0, "duration"),
    (SEARCH_SHOW_HISTORY.0, "bool"),
    (PLAYLISTS_INCLUDE_VOD.0, "bool"),
    (PARENTAL_UNLOCK_WINDOW.0, "enum"),
    (PARENTAL_LIVE_ENABLED.0, "bool"),
    (PARENTAL_VOD_ENABLED.0, "bool"),
    (PARENTAL_REQUIRE_PIN_FOR.0, "enum"),
    (GUIDE_LIST_BROWSE_MODE.0, "enum"),
    (GUIDE_SHOW_CHANNEL_NUMBERS.0, "bool"),
    (GUIDE_VISIBLE_MINUTES.0, "integer"),
    (VOD_SORT.0, "enum"),
    (PLAYLISTS_MAX_CONNECTIONS.0, "integer"),
    (VOD_AUTOPLAY_NEXT_EPISODE.0, "bool"),
    (GUIDE_SHOW_LOGOS.0, "bool"),
    (GUIDE_AFTER_CHOOSING.0, "enum"),
    (GUIDE_NOW_LINE.0, "enum"),
    (GUIDE_STAY_ON_GUIDE.0, "bool"),
    (GUIDE_STAY_ON_LIST.0, "bool"),
    (STACK_AUTO_FAILOVER.0, "bool"),
    (STACK_PRIORITY_MODE.0, "enum"),
    (STACK_PROBE_WINDOW.0, "duration"),
    (STACK_SCHEDULED_PROBE.0, "bool"),
];

pub const PLAYLISTS_INCLUDE_VOD: BoolKey = BoolKey("playlists.include_vod");

pub const PARENTAL_UNLOCK_WINDOW: EnumKey = EnumKey("parental.unlock_window");

pub const PARENTAL_LIVE_ENABLED: BoolKey = BoolKey("parental.live_enabled");

pub const PARENTAL_VOD_ENABLED: BoolKey = BoolKey("parental.vod_enabled");

pub const PARENTAL_REQUIRE_PIN_FOR: EnumKey = EnumKey("parental.require_pin_for");

pub const GUIDE_LIST_BROWSE_MODE: EnumKey = EnumKey("guide.list_browse_mode");

pub const GUIDE_SHOW_CHANNEL_NUMBERS: BoolKey = BoolKey("guide.show_channel_numbers");

pub const GUIDE_VISIBLE_MINUTES: IntKey = IntKey("guide.visible_minutes");

/// The catalog's Sort, which the catalog itself stores (#282).
pub const VOD_SORT: EnumKey = EnumKey("vod.sort");

/// A playlist's own streams-at-once ceiling (#282).
pub const PLAYLISTS_MAX_CONNECTIONS: IntKey = IntKey("playlists.max_connections");

/// Allow media stream requests to follow HTTPS-to-HTTP redirects (#722).
pub const PLAYLISTS_ALLOW_HTTPS_DOWNGRADE: BoolKey = BoolKey("playlists.allow_https_downgrade");

pub const VOD_AUTOPLAY_NEXT_EPISODE: BoolKey = BoolKey("vod.autoplay_next_episode");

pub const GUIDE_SHOW_LOGOS: BoolKey = BoolKey("guide.show_logos");

impl BoolKey {
    /// Resolve a catalog key, rejecting unknown keys and wrong value types.
    pub fn try_new(key: &'static str) -> Result<Self, crate::SettingsError> {
        let setting = crate::catalog::setting(key)
            .ok_or_else(|| crate::SettingsError::UnknownKey(key.to_owned()))?;
        let found = setting.ty.type_name();
        if found != "bool" {
            return Err(crate::SettingsError::TypeMismatch {
                key,
                expected: "bool",
                found,
            });
        }
        Ok(Self(key))
    }
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl IntKey {
    /// Resolve a catalog key, rejecting unknown keys and wrong value types.
    pub fn try_new(key: &'static str) -> Result<Self, crate::SettingsError> {
        let setting = crate::catalog::setting(key)
            .ok_or_else(|| crate::SettingsError::UnknownKey(key.to_owned()))?;
        let found = setting.ty.type_name();
        if found != "integer" {
            return Err(crate::SettingsError::TypeMismatch {
                key,
                expected: "integer",
                found,
            });
        }
        Ok(Self(key))
    }
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl DurationKey {
    /// Resolve a catalog key, rejecting unknown keys and wrong value types.
    pub fn try_new(key: &'static str) -> Result<Self, crate::SettingsError> {
        let setting = crate::catalog::setting(key)
            .ok_or_else(|| crate::SettingsError::UnknownKey(key.to_owned()))?;
        let found = setting.ty.type_name();
        if found != "duration" {
            return Err(crate::SettingsError::TypeMismatch {
                key,
                expected: "duration",
                found,
            });
        }
        Ok(Self(key))
    }
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl EnumKey {
    /// Resolve a catalog key, rejecting unknown keys and wrong value types.
    pub fn try_new(key: &'static str) -> Result<Self, crate::SettingsError> {
        let setting = crate::catalog::setting(key)
            .ok_or_else(|| crate::SettingsError::UnknownKey(key.to_owned()))?;
        let found = setting.ty.type_name();
        if found != "enum" {
            return Err(crate::SettingsError::TypeMismatch {
                key,
                expected: "enum",
                found,
            });
        }
        Ok(Self(key))
    }
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl TextKey {
    /// Resolve a catalog key, rejecting unknown keys and wrong value types.
    pub fn try_new(key: &'static str) -> Result<Self, crate::SettingsError> {
        let setting = crate::catalog::setting(key)
            .ok_or_else(|| crate::SettingsError::UnknownKey(key.to_owned()))?;
        let found = setting.ty.type_name();
        if found != "text" {
            return Err(crate::SettingsError::TypeMismatch {
                key,
                expected: "text",
                found,
            });
        }
        Ok(Self(key))
    }
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl ColorKey {
    /// Resolve a catalog key, rejecting unknown keys and wrong value types.
    pub fn try_new(key: &'static str) -> Result<Self, crate::SettingsError> {
        let setting = crate::catalog::setting(key)
            .ok_or_else(|| crate::SettingsError::UnknownKey(key.to_owned()))?;
        let found = setting.ty.type_name();
        if found != "color" {
            return Err(crate::SettingsError::TypeMismatch {
                key,
                expected: "color",
                found,
            });
        }
        Ok(Self(key))
    }
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl BindingsKey {
    /// Resolve a catalog key, rejecting unknown keys and wrong value types.
    pub fn try_new(key: &'static str) -> Result<Self, crate::SettingsError> {
        let setting = crate::catalog::setting(key)
            .ok_or_else(|| crate::SettingsError::UnknownKey(key.to_owned()))?;
        let found = setting.ty.type_name();
        if found != "key_bindings" {
            return Err(crate::SettingsError::TypeMismatch {
                key,
                expected: "key_bindings",
                found,
            });
        }
        Ok(Self(key))
    }
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

pub const GUIDE_AFTER_CHOOSING: EnumKey = EnumKey("guide.after_choosing");

/// The guide's current-time indicator placement.
pub const GUIDE_NOW_LINE: EnumKey = EnumKey("guide.now_line");

pub const GUIDE_STAY_ON_GUIDE: BoolKey = BoolKey("guide.stay_on_guide");

pub const GUIDE_STAY_ON_LIST: BoolKey = BoolKey("guide.stay_on_list");
