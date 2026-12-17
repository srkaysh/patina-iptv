//! The app's integration tests: headless runs of the whole app, one
//! scenario per module, all in this one test binary (each binary links
//! the app, NSH, GTK and libmpv; one link instead of one per scenario).
//!
//! A scenario still runs in a process of its own with a fresh `$HOME`:
//! its `#[test]` starts with `let Some(home) = isolated!() else { return };`
//! (see [`isolated`]). `IPTV_RS_TEST_JOBS` caps how many scenario
//! processes run at once (default 6). Tests that need no app (like
//! `type_drift`) are plain `#[test]`s and run in this process.
//!
//! Adding a scenario: a module here (`mod my_scenario;` below and
//! `tests/app/my_scenario.rs`) whose `#[test]` starts with that line.
//! `cargo test -p iptv-app my_scenario` runs it alone.

#[macro_use]
mod isolated;
mod headless;
pub use headless::{AppHeadlessExt, Headless};
/// Settings for the player scenarios that browse in two steps.
mod browse_fixture;
/// The personalization scenarios' start: a stored playlist of favorites.
mod personalization;
/// State a test records itself, read only by waiting.
mod recorded;
/// What the guide sources scenarios share.
mod support;

mod accessibility_visibility;
mod android_keep_rules;
mod app_updates;
mod architecture;
mod archive_external;
mod back_prediction;
mod backup_restore;
mod boundary_delay;
mod casting;
mod catalog_lint;
mod cold_start;
mod cold_start_slow_provider;
mod combined_playlists;
mod combined_resume;
mod corrupt_library_recovery;
mod cov_data;
mod cov_data_player;
mod cov_mpv_pip_window;
mod cov_nav;
mod cov_nav_touch;
mod cov_settings_screen;
mod cov_settings_wizard;
mod cov_sources;
mod cov_sources_assign;
mod desktop_workflows;
mod device_settings;
mod device_signals;
mod device_sync;
mod diagnostics;
mod external_player_fixture;
mod foundation_inspection;
mod foundation_repair;
mod guide_check_recovery;
mod guide_gate_refusals;
mod guide_look;
mod guide_nav;
mod guide_pages;
mod guide_player_windows;
mod guide_rows;
mod guide_scroll_cost;
mod headless_contract;
mod interface_languages;
mod ipad_windows;
mod keyboard_dismissal;
mod keyboard_remote_settings;
mod library_cached_epg;
mod library_management;
mod library_refresh;
mod multiview_by_device;
mod multiview_heard;
mod multiview_menu;
mod page_states;
mod pane_collapse;
mod parental;
mod personalization_appearance;
mod personalization_groups;
mod personalization_order;
mod personalization_overlay;
mod personalization_playback;
mod personalization_selection;
mod personalization_zapping;
mod phone_windows;
mod pip_control;
mod play_bar_controls;
mod play_bar_customization;
mod pointer;
mod present_started_callers;
mod rate_match;
mod record_now_hosts;
mod recorder_startup;
mod recordings;
mod recordings_transport;
mod resume_favorites;
mod screens_look;
mod search_history;
mod secret_fields;
mod sports_final_cutoffs;
mod sports_nba;
mod sports_pl_clubs;
mod sports_pl_hub;
mod sports_playback;
mod sports_premier_league;
mod sports_ui;
mod sports_watch;
mod stalker_cancel;
mod tablet_gestures;
mod tablet_journey;
mod tablet_rows;
mod touch_zap;
mod tune_sequences;
mod tv_player;
mod tv_remote_journey;
mod tv_replay;
mod tv_shared_controls;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod two_roots;
mod type_drift;
mod vod_empty_compact;
mod vod_episode_end;
pub(crate) mod vod_finished_back;
mod vod_library;
mod vod_pip;
mod window_store_workflows;

mod store_latency;

mod performance;
