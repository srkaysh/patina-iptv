//! The settings screen's wording (iptv-rs's own): names of sections,
//! subsections, settings, commands and choices, and how values read. The
//! catalog's summaries serve as the rows' descriptions.

use crate::kit::i18n::{tr, trf};

use iptv_settings::schema::{IntUnit, TimeUnit, ValueType};
use iptv_settings::{Section, Setting, Value};

/// A failed save before publication differs from an update whose durability
/// could not be confirmed. OS details are already recorded by the runtime.
pub fn save_failure(failure: iptv_runtime::model::SaveFailure) -> &'static str {
    match failure {
        iptv_runtime::model::SaveFailure::NotPublished => {
            tr("Settings could not be saved. Check storage permissions and try again.")
        }
        iptv_runtime::model::SaveFailure::DurabilityUnconfirmed => tr(
            "Settings updated, but we could not confirm they were saved safely. Check storage and try again.",
        ),
    }
}

/// Localized notice copy for every [`iptv_runtime::model::SaveError`] variant.
/// Surfaces deliver the returned text locally while sharing one wording policy.
pub fn save_error(error: &iptv_runtime::model::SaveError) -> std::borrow::Cow<'static, str> {
    use iptv_runtime::model::{SaveError, SaveFailure};
    use std::borrow::Cow;
    match error {
        SaveError::ParentalLocked => {
            Cow::Borrowed(tr("Unlock parental controls before changing settings"))
        }
        SaveError::Storage(_) => Cow::Borrowed(save_failure(SaveFailure::NotPublished)),
        SaveError::Durability(_) => Cow::Borrowed(save_failure(SaveFailure::DurabilityUnconfirmed)),
        SaveError::Invalid(_) => Cow::Owned(error.to_string()),
    }
}

/// Whether the keys set up now are a keyboard's (`input::keys_for`).
fn keyboard() -> bool {
    crate::kit::input::keys_now() == Some(iptv_presentation::capabilities::Keys::Keyboard)
}

pub(crate) const PRIVACY_POLICY_URL: &str =
    "https://teng-lin.github.io/patina-iptv/privacy-policy/";

/// The name of a settings page (`settings_view::PAGES`). The keys' page
/// is named after the keys connected now (reactive).
pub fn page(key: &str) -> &'static str {
    match key {
        "remote" if keyboard() => tr("Keyboard"),
        "general" => tr("General"),
        "playlists" => tr("Playlists"),
        "epg" => tr("TV guide data"),
        "appearance" => tr("Appearance"),
        "playback" => tr("Playback"),
        "remote" => tr("Remote control"),
        "parental" => tr("Parental control"),
        "other" => tr("Other"),
        "advanced" => tr("Advanced"),
        "sports" => tr("Sports"),
        "vpn" => tr("VPN"),
        "about" => tr("About"),
        _ => "",
    }
}

/// A heading: a subsection's name, or (on a page of several sections)
/// the section's.
pub fn heading(section: Section, subsection: Option<&str>) -> &'static str {
    match subsection {
        Some(sub) => self::subsection(section, sub),
        None => self::section(section),
    }
}

pub fn section(section: Section) -> &'static str {
    match section {
        Section::General => tr("General"),
        Section::Playlists => tr("Playlists"),
        Section::Channels => tr("Channels"),
        Section::Epg => tr("Guide data"),
        Section::Appearance => tr("Appearance"),
        Section::Guide => tr("Guide"),
        Section::Logos => tr("Logos"),
        Section::Player => tr("Player"),
        Section::Playback => tr("Playback"),
        Section::Catchup => tr("Replay"),
        Section::History => tr("History"),
        Section::Search => tr("Search"),
        Section::Recordings => tr("Recordings"),
        Section::Parental => tr("Parental control"),
        Section::Remote => tr("Remote control"),
        Section::Vod => tr("Movies and series"),
        Section::Sports => tr("Sports"),
        Section::Vpn => tr("VPN"),
        Section::About => tr("About"),
    }
}

pub fn subsection(section: Section, subsection: &str) -> &'static str {
    match (section, subsection) {
        (Section::General, "startup") => tr("Starting and leaving"),
        (Section::General, "language") => tr("Language and keyboard"),
        (Section::Guide, "browsing") => tr("Guide layout"),
        (Section::Guide, "content") => tr("In the guide"),
        (Section::Playback, "decoding") => tr("Picture"),
        (Section::Catchup, "seeking") => tr("Replay keys"),
        (Section::Catchup, "steps") => tr("Replay jumps"),
        (Section::Vod, "catalog") => tr("Movies and series"),
        (Section::Vod, "playback") => tr("Series playback"),
        (_, "network") => tr("Network"),
        (Section::General, "privacy") => tr("Data and privacy"),
        (_, "privacy") => tr("Privacy"),
        (_, "updates") => tr("Updates"),
        (_, "content") => tr("Content"),
        (_, "sorting") => tr("Order"),
        (_, "categories") => tr("Categories"),
        (_, "names") => tr("Channel names"),
        (_, "storage") => tr("Storage"),
        (_, "matching") => tr("Matching channels"),
        (_, "colors") => tr("Colors"),
        (_, "text") => tr("Text"),
        (_, "motion") => tr("Motion"),

        (_, "emphasis") => tr("Emphasis"),
        (_, "switching") => tr("Changing channels"),
        (_, "panels") => tr("Panels"),
        (_, "info") => tr("Stream information"),
        (_, "clock") => tr("Clock"),
        (Section::Player, "play_bar") => tr("Play bar"),
        (_, "buttons") => tr("Buttons"),
        (_, "pip") => tr("Picture in picture"),
        (_, "multiview") => tr("Multiview"),
        (_, "decoding") => tr("Decoding"),
        (_, "audio") => tr("Audio"),
        (_, "buffering") => tr("Buffering"),
        (_, "frame_rate") => tr("Frame rate"),
        (_, "external") => tr("Other players"),
        (Section::Playback, "stacks") => tr("Channel stacks"),
        (_, "source") => tr("Replay source"),

        (_, "history") => tr("Watched"),
        (_, "recent") => tr("Recent channels"),
        (_, "recording") => tr("Recording"),
        (_, "reminders") => tr("Reminders"),
        (_, "scope") => tr("Protection"),
        (_, "unlock") => tr("Unlocking"),
        (_, "timing") => tr("Timing"),
        (_, "mapping") => tr("Keys"),
        (_, "accessibility") => tr("Accessibility"),

        _ => "",
    }
}

/// The name of a setting or command.
pub fn label(key: &str) -> &'static str {
    match key {
        "general.start_on_boot" => tr("Start when the device turns on"),
        "general.start_on_wake" => tr("Start when the device wakes"),
        "general.resume_last_channel" => tr("Play the last channel on start"),
        "general.double_back_to_exit" | "general.confirm_exit" => tr("Press Back twice to leave"),
        "general.confirm_exit_window" => tr("Time for the second Back"),
        "general.language" => tr("Language"),
        "general.clock" => tr("Clock"),
        "general.keyboard" => tr("On-screen keyboard"),
        "general.user_agent" => tr("Default User-Agent"),
        "general.vpn" => tr("Use VPN"),
        "vpn.server" => tr("Server"),
        "vpn.update_servers" => tr("Update server list"),
        "vpn.dns" => tr("DNS server"),
        "vpn.setup_phone" => tr("Set up from phone"),
        "vpn.scan_qr" => tr("Scan QR code"),
        "vpn.paste" => tr("Paste from clipboard"),
        "vpn.enter_link" => tr("Enter link"),
        "vpn.import_file" => tr("Import file"),
        "vpn.device_transfer" => tr("From another Patina device"),
        "vpn.remove" => tr("Remove profile"),
        "general.udp_proxy" => tr("UDP relay"),
        "general.airplay_casting" => tr("AirPlay casting"),
        "general.chromecast_provider_url" => tr("Let Chromecast use provider URLs"),
        "general.chromecast_http_relay" => tr("Chromecast HTTP relay"),
        "general.usage_statistics" => tr("Share anonymous usage counts"),
        "general.app_update_frequency" => tr("Automatically check for app updates"),
        "general.app_update_channel" => tr("Update channel"),
        "general.auto_update" => tr("Update by itself"),
        "general.beta_updates" => tr("Offer test versions"),
        "general.backup" => tr("Back up"),
        "general.restore" => tr("Restore a backup"),
        "general.reset_watch_time" => tr("Forget viewing time"),
        "general.restart" => tr("Restart the app"),
        "general.playback_diagnostics" => tr("Playback diagnostics"),
        "general.send_logs" => tr("Send a diagnostic log"),
        "general.check_updates" => tr("Check for updates"),
        "general.about" => tr("About this app"),
        "about.privacy_policy" => tr("Privacy policy"),
        "sports.mappings" => tr("Sports mappings"),
        "sports.enabled" => tr("Sports Hub"),
        "guide.espn_fixtures" => tr("ESPN schedules and scores"),
        "playlists.include_live" => tr("Live channels"),
        "playlists.include_vod" => tr("Movies and series"),
        "playlists.max_connections" => tr("Streams at once"),
        "playlists.allow_https_downgrade" => tr("Allow HTTPS to HTTP redirects"),
        "playlists.sort" => tr("Playlist order"),
        "playlists.update_interval" => tr("Refresh playlists every"),
        "playlists.update_on_start" => tr("Refresh when the app starts"),
        "playlists.manage" => tr("Manage playlists"),
        "playlists.show_all" => tr("Show all playlists"),
        "playlists.add" => tr("Add a playlist"),
        "playlists.share_library" => tr("Share with another device"),
        "playlists.import_library" => tr("Import from another device"),
        "playlists.reorder" => tr("Reorder playlists"),
        "playlists.update_all" => tr("Refresh all playlists now"),
        "channels.group_sort" => tr("Group order"),
        "channels.channel_sort" => tr("Channel order"),
        "channels.show_new_groups" => tr("Show groups that appear later"),
        "channels.show_all_channels" => tr("All channels category"),
        "channels.show_favorites" => tr("Favorites category"),
        "channels.show_recent" => tr("Recently watched category"),
        "channels.show_all_playlists" => tr("All playlists category"),
        "channels.group_all_playlists_by_playlist" => tr("Keep each playlist together"),
        "channels.playlist_opens" => tr("The guide opens on"),
        "channels.show_hidden_group_channels" => tr("Channels of hidden groups"),
        "channels.strip_prefixes" => tr("Remove from the start of names"),
        "channels.strip_suffixes" => tr("Remove from the end of names"),
        "channels.manage_groups" => tr("Manage groups"),
        "epg.update" => tr("Update guide"),
        "epg.update_interval" => tr("Download the guide every"),
        "epg.update_on_start" => tr("Update when the app starts"),
        "epg.update_on_playlist_change" => tr("Update after a playlist changes"),
        "epg.keep_past" => tr("Keep finished programs for"),
        "epg.store_descriptions" => tr("Keep program descriptions"),
        "epg.full_scan" => tr("Thorough channel matching"),
        "epg.time_offset" => tr("Shift guide times by"),
        "epg.add_source" => tr("Add a guide source"),
        "epg.manage_sources" => tr("Guide sources"),
        "epg.update_now" => tr("Update the guide now"),
        "epg.clear" => tr("Delete stored guide data"),
        "appearance.accent" => tr("Accent color"),
        "appearance.background" => tr("Background color"),
        "appearance.selection_style" => tr("Focus fill"),
        "appearance.ui_transparency" => tr("Video showing through screens"),
        "appearance.panel_transparency" => tr("See-through player panels"),
        "appearance.font_size" => tr("Text size"),
        "appearance.two_line_channel_names" => tr("Channel names on two lines"),
        "appearance.two_line_program_titles" => tr("Program titles on two lines"),
        "appearance.animated_scrolling" => tr("Animated scrolling"),
        "appearance.animated_transitions" => tr("Animated transitions"),
        "guide.browse_mode" => tr("Guide layout"),
        "guide.list_browse_mode" => tr("Channel list layout"),
        "guide.visible_minutes" => tr("Visible guide minutes"),
        "guide.show_logos" => tr("Channel logos"),
        "guide.show_channel_names" => tr("Channel names"),
        "guide.show_channel_numbers" => tr("Channel numbers"),
        "guide.show_now_playing" => tr("Program on air in the list"),
        "guide.show_programs" => tr("Program grid"),
        "guide.show_description" => tr("Program description"),
        "guide.show_source_labels" => tr("Playlist and group of channels"),
        "guide.show_catchup_badge" => tr("Replay mark"),
        "guide.dim_past" => tr("Dim finished programs"),
        "guide.highlight_playing" => tr("Color the playing channel"),
        "guide.highlight_now" => tr("Emphasize programs on air"),
        "guide.now_highlight_style" => tr("On-air emphasis"),
        "guide.now_line_full_height" => tr("Time line across the grid"),
        "guide.now_line" => tr("Current-time line"),
        "guide.autoplay" => tr("Play the focused channel by itself"),
        "guide.switch_delay" => tr("Wait before tuning"),
        "guide.fullscreen_timeout" => tr("Go full screen after"),
        "guide.after_choosing" => tr("After choosing a channel"),
        "guide.stay_on_list" => tr("Keep the channel list after choosing"),
        "guide.stay_on_guide" => tr("Keep the guide overlay after choosing"),
        "guide.back_returns_to_now" => tr("Back returns to the programs on air"),
        "logos.source" => tr("Preferred logos"),
        "logos.folder" => tr("Logo folder"),
        "logos.inexact_match" => tr("Near matches of file names"),
        "logos.clear_cache" => tr("Forget downloaded logos"),
        "player.info_panel_timeout" => tr("Hide the info panel after"),
        "player.controls_panel_timeout" => tr("Hide the controls after"),
        "player.info_on_switch" => tr("Show info on a channel change"),
        "player.switch_info_at_bottom" => tr("That info along the bottom"),
        "player.description_on_switch_only" => tr("Description only on a channel change"),
        "player.show_media_info" => tr("Stream properties"),
        "player.numeric_resolution" => tr("Resolution in pixels"),
        "player.clock" => tr("Clock"),
        "player.clock_date" => tr("Date with the clock"),
        "player.clock_position" => tr("Clock corner"),
        "player.clock_size" => tr("Clock size"),
        "player.history_button" => tr("History button"),
        "player.guide_button" => tr("Guide button"),
        "player.pip_on_leave" => tr("Picture in picture when leaving"),
        "player.sound_follows_tile" => tr("Sound follows the selected tile"),
        "player.play_bar_display" => tr("Display"),
        "player.play_bar_search" => tr("Search"),
        "player.play_bar_record" => tr("Record"),
        "player.play_bar_multiview" => tr("Multiview"),
        "playback.swipe_to_zap" => tr("Swipe to change channel"),
        "playback.video_decoder" => tr("Video decoding"),
        "playback.audio_decoder" => tr("Audio decoding"),
        "playback.tunneling" => tr("Tunneled video"),
        "playback.amlogic_workaround" => tr("Amlogic workaround"),
        "playback.black_frame_on_switch" => tr("Black picture while tuning"),
        "playback.passthrough" => tr("Surround audio to the receiver"),
        "playback.prefer_surround" => tr("Prefer surround audio tracks"),
        "playback.audio_offset" => tr("Audio delay"),
        "playback.buffer" => tr("Buffer"),
        "playback.afr" | "playback.desktop_afr" => tr("Match the content's frame rate"),
        "playback.afr_refresh_rate" => tr("May change the refresh rate"),
        "playback.afr_resolution" => tr("May change the resolution"),
        "playback.afr_50_60_only" => tr("Only for 50 and 60 fps"),
        "playback.external_player" => tr("Play in another app"),
        "playback.stack_auto_failover" => tr("Automatic source failover"),
        "playback.stack_priority_mode" => tr("Channel stack priority"),
        "playback.stack_probe_window" => tr("Stream quality probe duration"),
        "playback.stack_scheduled_probe" => tr("Scheduled quality checks"),
        "catchup.scheme" => tr("Replay addresses"),
        "catchup.archive_days" => tr("Replay window"),
        "catchup.start_offset" => tr("Correct replay start by"),
        "catchup.rewind_live_key" => tr("Rewind live channels with"),
        "catchup.seek_keys" => tr("Seek in replays with"),
        "catchup.forward_step" => tr("Fast-forward jumps"),
        "catchup.rewind_step" => tr("Rewind jumps"),
        "catchup.timebar_step" => tr("Time bar jumps"),
        "history.keep_days" => tr("Keep history for"),
        "history.add_after" => tr("Add to history after"),
        "history.recent_count" => tr("Recent channels kept"),
        "history.recent_add_after" => tr("Add to recent channels after"),
        "history.clear" => tr("Clear history"),
        "search.prefer_voice" => tr("Start with voice input"),
        "search.favorites_first" => tr("Favorites first"),
        "search.show_history" => tr("Show recent searches"),
        "search.include_past_without_catchup" => tr("Finished programs without replay"),
        "search.stay_on_search" => tr("Back to search after watching"),
        "search.clear_history" => tr("Clear recent searches"),
        "recordings.folder" => tr("Recording folder"),
        "recordings.format" => tr("File type"),
        "recordings.lead_padding" => tr("Start early by"),
        "recordings.trail_padding" => tr("Stop late by"),
        "recordings.reminder_lead" => tr("Remind me before the start"),
        "recordings.reminder_action" => tr("When a reminder is due"),
        "recordings.reminder_popup_timeout" => tr("Reminder closes after"),
        "recordings.reminder_wake" => tr("Wake the device for reminders"),
        "parental.live_enabled" => tr("Protect live channels"),
        "parental.vod_enabled" => tr("Protect movies and series"),
        "parental.require_pin_for" => tr("The PIN guards"),
        "parental.pin_input" => tr("Enter the PIN with"),
        "parental.unlock_window" => tr("Stay unlocked"),
        "parental.change_pin" => tr("Set the PIN"),
        "remote.long_press" => tr("Long press after"),
        "remote.digit_timeout" => tr("Channel number pause"),
        "remote.player_up_down" => tr("Up and Down in the player"),
        "remote.key_overrides" => tr("Changed keys"),
        "remote.customize" if keyboard() => tr("Edit keyboard shortcuts"),
        "remote.customize" => tr("Edit remote bindings"),
        "remote.restore_defaults" => tr("Restore the original keys"),
        "vod.movies_by_category" => tr("Movies by category"),
        "vod.shows_by_category" => tr("Series by category"),
        "vod.card_style" => tr("Tile shape"),
        "vod.sort" => tr("Movie and series order"),
        "vod.autoplay_next_episode" => tr("Play the next episode"),
        _ => "",
    }
}

/// What a command row does, where the catalog's summary says more than
/// this version does.
pub fn description(key: &str) -> Option<&'static str> {
    Some(match key {
        "remote.customize" => {
            tr("Choose a key, press and action per screen; capture keys or restore defaults.")
        }
        "general.check_updates" => crate::host::updates::RELEASES,
        "about.privacy_policy" => PRIVACY_POLICY_URL,
        "general.about" => tr(
            "The version of this app. Text is set in Roboto and Roboto Condensed (Google, \
             SIL Open Font License 1.1).",
        ),
        "playlists.manage" => tr(
            "Add, choose, refresh, rename and delete playlists, and arrange their guide sources.",
        ),
        "epg.add_source" => tr("Add an XMLTV guide link to the playlist on screen."),
        "epg.manage_sources" => tr(
            "The playlist's guide sources: switch on or off, order (the first with a channel \
             wins), time shift, how each last downloaded.",
        ),
        "epg.update_now" => tr("Download every guide source of the playlist on screen now."),
        _ => return None,
    })
}

/// The name of a choice (enum variant or palette key).
pub fn choice(family: &str, variant: &str) -> String {
    if family == "language" {
        return crate::kit::i18n::language_name(variant).to_owned();
    }
    let name = match (family, variant) {
        ("app_update_frequency", "never") => tr("Never"),
        ("app_update_frequency", "on_launch") => tr("On launch"),
        ("app_update_frequency", "daily") => tr("Daily"),
        ("app_update_frequency", "weekly") => tr("Weekly"),
        ("app_update_frequency", "monthly") => tr("Monthly"),
        ("app_update_channel", "stable") => tr("Stable"),
        ("app_update_channel", "beta") => tr("Beta"),
        ("sort", "manual") => tr("Custom order"),
        ("sort", "name") => tr("By name"),
        ("sort", "added") => tr("By date added"),
        ("sort", "playlist_order") => tr("As in the playlist"),
        ("sort", "watch_time") => tr("Most watched first"),
        ("sort", "date_added") => tr("Newest first"),
        ("sort", "rating") => tr("Best rated first"),
        ("sort", "year") => tr("By year"),
        ("guide_update", "on_request") => tr("Only on request"),
        ("guide_update", "every_6_hours") => tr("Every 6 hours"),
        ("guide_update", "every_12_hours") => tr("Every 12 hours"),
        ("guide_update", "daily") => tr("Every day"),
        ("guide_update", "every_2_days") => tr("Every 2 days"),
        ("guide_update", "weekly") => tr("Every week"),
        ("sort", "last_modified") => tr("Recently changed first"),
        (_, "small") => tr("Small"),
        (_, "medium") => tr("Medium"),
        (_, "large") => tr("Large"),
        (_, "extra_large") => tr("Extra large"),
        ("level", "none") => tr("None"),
        ("level", "low") => tr("Low"),
        ("level", "high") => tr("High"),
        ("selection_style", "accent_fill") => tr("Accent color"),
        ("selection_style", "neutral_fill") => tr("Neutral"),
        ("browse_mode", "preview") => tr("Video beside the list"),
        ("browse_mode", "overlay") => tr("List over the video"),
        ("after_choosing", "full_screen") => tr("Go full screen"),
        ("after_choosing", "stay") => tr("Keep it open"),
        ("guide_now_line", "hidden") => tr("Hidden"),
        ("guide_now_line", "time_bar") => tr("In the time bar"),
        ("guide_now_line", "grid") => tr("Across the grid"),
        ("now_highlight", "plain") => tr("Plain"),
        ("now_highlight", "color") => tr("Tinted"),
        ("now_highlight", "progress_only") => tr("Progress bar only"),
        ("corner", "top_left") => tr("Top left"),
        ("corner", "top_right") => tr("Top right"),
        ("corner", "bottom_left") => tr("Bottom left"),
        ("corner", "bottom_right") => tr("Bottom right"),
        ("logo_source", "playlist") => tr("From the playlist"),
        ("logo_source", "epg") => tr("From the guide data"),
        ("logo_source", "folder") => tr("From the logo folder"),
        ("decoder", "hardware") => tr("Hardware"),
        ("decoder", "software") => tr("Software"),
        ("external_player", "never") => tr("Never"),
        ("external_player", "vod_only") => tr("Movies and series only"),
        ("external_player", "always") => tr("Always"),
        ("pip_on_leave", "auto") => tr("On phones and tablets"),
        ("pip_on_leave", "always") => tr("Always"),
        ("pip_on_leave", "never") => tr("Never"),
        ("catchup_scheme", "auto") => tr("As the playlist says"),
        ("catchup_scheme", "shift") => tr("Time shift"),
        ("catchup_scheme", "append") => tr("Appended"),
        ("catchup_scheme", "flussonic") => tr("Flussonic"),
        ("catchup_scheme", "xtream") => tr("Xtream Codes"),
        ("catchup_scheme", "disabled") => tr("No replay"),
        ("rewind_live_key", "off") => tr("Nothing"),
        ("rewind_live_key", "left") => tr("Left"),
        ("rewind_live_key", "down") => tr("Down"),
        ("rewind_live_key", "rewind") => tr("The rewind key"),
        ("seek_keys", "left_right") => tr("Left and Right"),
        ("seek_keys", "down_up") => tr("Down and Up"),
        ("seek_keys", "transport") => tr("Rewind and fast-forward keys"),
        ("player_up_down", "switch_channels") => tr("Switch channels"),
        ("player_up_down", "channel_list") => tr("Open the channel list"),
        ("recording_format", "ts") => "MPEG-TS",
        ("recording_format", "mkv") => tr("Matroska"),
        ("reminder_action", "ask") => tr("Ask"),
        ("reminder_action", "switch_channel") => tr("Switch to the channel"),
        ("reminder_action", "notify_only") => tr("Only tell me"),
        ("pin_scope", "blocked_content") => tr("Blocked content"),
        ("pin_scope", "blocked_content_and_settings") => tr("Blocked content and settings"),
        ("unlock_window", "every_time") => tr("Ask every time"),
        ("unlock_window", "min_10") => tr("10 minutes"),
        ("unlock_window", "min_30") => tr("30 minutes"),
        ("unlock_window", "hour_1") => tr("1 hour"),
        ("unlock_window", "hour_2") => tr("2 hours"),
        ("unlock_window", "until_restart") => tr("Until the app restarts"),
        ("unlock_window", "until_unblocked_channel") => tr("Until an open channel plays"),
        ("pin_input", "keypad") => tr("On-screen keypad"),
        ("pin_input", "number_keys") => tr("Number keys"),
        ("clock", "auto") => tr("As the language writes it"),
        ("clock", "h12") => tr("12-hour"),
        ("clock", "h24") => tr("24-hour"),
        ("keyboard", "system") => tr("The device's"),
        ("keyboard", "built_in") => tr("The app's own"),
        ("playlist_opens", "all_channels") => tr("All channels"),
        ("playlist_opens", "favorites") => tr("Favorites"),
        ("card_style", "poster") => tr("Poster"),
        ("card_style", "landscape") => tr("Wide"),
        ("card_style", "compact") => tr("Compact"),
        ("stack_priority_mode", "quality_first") => tr("Best buffer-free quality"),
        ("stack_priority_mode", "manual") => tr("Custom order"),
        // Palettes: the theme's names (`blue_gray` → "Blue gray").
        ("accent" | "background", v) => return title(v),
        _ => "",
    };
    name.to_owned()
}

fn title(key: &str) -> String {
    match key {
        "amber" => tr("Amber"),
        "black" => tr("Black"),
        "blue" => tr("Blue"),
        "blue_gray" => tr("Blue gray"),
        "brown" => tr("Brown"),
        "cyan" => tr("Cyan"),
        "dark" => tr("Dark"),
        "dark_gray" => tr("Dark gray"),
        "green" => tr("Green"),
        "gray" => tr("Gray"),
        "indigo" => tr("Indigo"),
        "lime" => tr("Lime"),
        "orange" => tr("Orange"),
        "pink" => tr("Pink"),
        "purple" => tr("Purple"),
        "red" => tr("Red"),
        "teal" => tr("Teal"),
        "yellow" => tr("Yellow"),
        _ => "",
    }
    .to_owned()
}

/// How a zero reads where it means something else than an amount.
fn zero(key: &str) -> Option<&'static str> {
    Some(match key {
        "epg.update_interval" | "playlists.update_interval" => tr("Only on request"),
        "guide.fullscreen_timeout" => tr("Never"),
        "catchup.archive_days" => tr("As the provider says"),
        "history.add_after" | "history.recent_add_after" => tr("At once"),
        "recordings.reminder_lead" => tr("At the start"),
        "epg.keep_past" => tr("None"),
        // The provider's reported allowance, else 2 (#482).
        "playlists.max_connections" => tr("Automatic"),
        _ => return None,
    })
}

/// How an empty text reads.
fn empty(key: &str) -> &'static str {
    match key {
        "general.user_agent" => tr("The app's own"),
        "recordings.folder" => tr("App storage"),
        "channels.strip_prefixes" | "channels.strip_suffixes" | "logos.folder" => tr("None"),
        _ => tr("Not set"),
    }
}

/// A number beside its unit: `message` names where `{value}` goes.
fn with_unit(message: &str, value: impl std::fmt::Display) -> String {
    trf(message, &[("value", (&value.to_string()).into())])
}

/// A signed offset as `h:mm` or `h:mm:ss`.
fn offset(ms: i64, seconds: bool) -> String {
    let sign = if ms < 0 {
        "−"
    } else if ms > 0 {
        "+"
    } else {
        ""
    };
    let s = ms.abs() / 1000;
    if seconds {
        format!("{sign}{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{sign}{}:{:02}", s / 3600, s / 60 % 60)
    }
}

/// A number of a setting's type, in its unit.
pub fn amount(ty: &ValueType, n: i64) -> String {
    match *ty {
        ValueType::Int { unit, .. } => match unit {
            IntUnit::Percent => with_unit("{value} %", n),
            IntUnit::Count | IntUnit::None => n.to_string(),
        },
        ValueType::Duration { unit, min_ms, .. } => match unit {
            TimeUnit::Millis if min_ms < 0 && n > 0 => with_unit("{value} ms", format!("+{n}")),
            TimeUnit::Millis if n < 0 => with_unit("{value} ms", format!("−{}", -n)),
            TimeUnit::Millis => with_unit("{value} ms", n),
            TimeUnit::Seconds => {
                let secs = format!("{:.3}", n as f64 / 1000.0);
                with_unit(
                    "{value} s",
                    secs.trim_end_matches('0').trim_end_matches('.'),
                )
            }
            TimeUnit::Minutes => with_unit("{value} min", n / 60_000),
            TimeUnit::Hours => with_unit("{value} h", n / 3_600_000),
            TimeUnit::Days => trf(
                "{count, plural, one {# day} other {# days}}",
                &[("count", (n / 86_400_000).unsigned_abs().into())],
            ),
            TimeUnit::HoursMinutes => offset(n, false),
            TimeUnit::HoursMinutesSeconds => offset(n, true),
        },
        _ => n.to_string(),
    }
}

/// How `value` of `setting` reads.
pub fn value(setting: &Setting, value: &Value) -> String {
    match value {
        Value::Bool(true) => tr("On").to_owned(),
        Value::Bool(false) => tr("Off").to_owned(),
        Value::Int(0) | Value::Duration(0) if zero(setting.key).is_some() => {
            zero(setting.key).unwrap_or_default().to_owned()
        }
        Value::Int(n) | Value::Duration(n) => amount(&setting.ty, *n),
        Value::Enum(v) | Value::Color(v) => setting
            .ty
            .choices()
            .map(|c| choice(c.family, v))
            .unwrap_or_else(|| v.clone()),
        Value::Text(t) if t.is_empty() => empty(setting.key).to_owned(),
        Value::Text(t) if setting.key == "general.language" => {
            let name = crate::kit::i18n::language_name(t);
            if name.is_empty() {
                t.clone()
            } else {
                name.to_owned()
            }
        }
        Value::Text(t) => t.clone(),
        Value::KeyBindings(list) if list.is_empty() => tr("None").to_owned(),
        Value::KeyBindings(list) => trf(
            "{count, plural, one {# change} other {# changes}}",
            &[("count", list.len().into())],
        ),
    }
}

#[cfg(test)]
mod tests {
    use iptv_settings::catalog;

    use super::*;

    #[test]
    fn everything_has_a_name() {
        for sec in Section::ALL {
            assert!(!heading(sec, None).is_empty(), "{sec:?}");
            for sub in sec.subsections() {
                assert!(!heading(sec, Some(sub)).is_empty(), "{sec:?}.{sub}");
            }
        }
        for s in catalog::settings() {
            assert!(!label(s.key).is_empty(), "{}", s.key);
            if let Some(choices) = s.ty.choices() {
                for v in choices.variants {
                    assert!(!choice(choices.family, v).is_empty(), "{}: {v}", s.key);
                }
            }
        }
        for c in catalog::commands() {
            assert!(!label(c.key).is_empty(), "{}", c.key);
        }
    }

    #[test]
    fn values_read_in_their_units() {
        let read = |key: &str, v: Value| value(catalog::setting(key).unwrap(), &v);
        assert_eq!(read("general.resume_last_channel", Value::Bool(true)), "On");
        assert_eq!(
            read("epg.update_interval", Value::Duration(0)),
            "Only on request"
        );
        assert_eq!(read("epg.update_interval", Value::secs(24 * 3600)), "24 h");
        assert_eq!(read("epg.keep_past", Value::secs(86_400)), "1 day");
        assert_eq!(read("epg.keep_past", Value::secs(7 * 86_400)), "7 days");
        assert_eq!(read("catchup.forward_step", Value::secs(30)), "30 s");
        assert_eq!(read("catchup.timebar_step", Value::secs(300)), "5 min");
        assert_eq!(read("guide.switch_delay", Value::ms(500)), "0.5 s");
        assert_eq!(read("guide.switch_delay", Value::ms(1250)), "1.25 s");
        assert_eq!(read("remote.long_press", Value::ms(400)), "400 ms");
        assert_eq!(read("playback.audio_offset", Value::ms(-120)), "−120 ms");
        assert_eq!(read("playback.audio_offset", Value::ms(40)), "+40 ms");
        assert_eq!(read("epg.time_offset", Value::secs(-5400)), "−1:30");
        assert_eq!(read("catchup.start_offset", Value::secs(75)), "+0:01:15");
        assert_eq!(read("appearance.ui_transparency", Value::Int(20)), "20 %");
        assert_eq!(
            read("appearance.accent", Value::color("blue_gray")),
            "Blue gray"
        );
        assert_eq!(
            read("catchup.seek_keys", Value::choice("down_up")),
            "Down and Up"
        );
        assert_eq!(read("general.user_agent", Value::text("")), "The app's own");
        assert_eq!(
            read("remote.key_overrides", Value::KeyBindings(Vec::new())),
            "None"
        );
    }
}

#[cfg(test)]
mod save_failure_tests {
    use super::{save_error, save_failure};
    use iptv_runtime::model::{SaveError, SaveFailure};

    #[test]
    fn save_error_maps_all_variants_through_one_policy() {
        assert_eq!(
            save_error(&SaveError::ParentalLocked).as_ref(),
            "Unlock parental controls before changing settings"
        );
        assert_eq!(
            save_error(&SaveError::Storage(std::io::ErrorKind::Other)).as_ref(),
            save_failure(SaveFailure::NotPublished)
        );
        assert_eq!(
            save_error(&SaveError::Durability(std::io::ErrorKind::Other)).as_ref(),
            save_failure(SaveFailure::DurabilityUnconfirmed)
        );
        let invalid = SaveError::Invalid(iptv_settings::SettingsError::UnknownKey(
            "test.unknown".into(),
        ));
        assert_eq!(save_error(&invalid).as_ref(), invalid.to_string());
    }

    #[test]
    fn publication_distinctions_are_translated_in_every_interface_language() {
        let unsaved = save_failure(SaveFailure::NotPublished).to_owned();
        let updated = save_failure(SaveFailure::DurabilityUnconfirmed).to_owned();
        assert_ne!(unsaved, updated);
        for language in iptv_presentation::i18n::LANGUAGES.iter().skip(1) {
            crate::kit::i18n::in_language(language.tag, || {
                let not_published = save_failure(SaveFailure::NotPublished);
                let durability = save_failure(SaveFailure::DurabilityUnconfirmed);
                assert_ne!(not_published, unsaved, "{}", language.tag);
                assert_ne!(durability, updated, "{}", language.tag);
                assert_ne!(not_published, durability, "{}", language.tag);
            });
        }
    }
}
