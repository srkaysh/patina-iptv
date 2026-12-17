//! Cross-feature root coordinators.
//!
//! Each coordinator in `root/` orchestrates operations that span multiple
//! feature stores and runtime boundaries (such as live tuning across parental
//! admission, capacity reservation, and playback) while keeping feature stores
//! independent of each other.

pub(crate) mod backup;
pub(crate) mod cast;
pub(crate) mod channels_list;
pub(crate) mod chooser;
pub(crate) mod chrome;
pub(crate) mod epg_sources;
pub(crate) mod external_player;
pub(crate) mod favorites_editor;
pub(crate) mod guide;
pub(crate) mod live_tune;
pub(crate) mod media;
pub(crate) mod menu;
pub(crate) mod multiview;
pub(crate) mod organization;
pub(crate) mod panels;
pub(crate) mod parental;
pub(crate) mod pip;
pub(crate) mod play_bar;
pub(crate) mod player;
pub(crate) mod player_windows;
pub(crate) mod playlists;
pub(crate) mod rate_match;
pub(crate) mod recordings;
pub(crate) mod remote_editor;
pub(crate) mod search;
pub(crate) mod settings_screen;
pub(crate) mod shared;
pub(crate) mod sports;
pub(crate) mod sports_tune;
pub(crate) mod sports_watch;
pub(crate) mod updates;
pub(crate) mod vod;
pub(crate) mod window_wiring;
pub(crate) mod wizard;
