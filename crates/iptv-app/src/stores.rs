//! Feature stores carved out of the legacy composite UI handles.
//!
//! Each store owns its private reactive state, talks to host/runtime services
//! through narrow port traits, and exposes typed commands and read-only
//! projections to its view.

pub(crate) mod backup;
pub(crate) mod cast;
pub(crate) mod channels_list;
pub(crate) mod chooser;
pub(crate) mod chrome;
pub(crate) mod custom_groups;
pub(crate) mod device_sync;
pub(crate) mod epg_sources;
pub(crate) mod external_player;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod fakes;
pub(crate) mod favorites_editor;
pub(crate) mod guide;
pub(crate) mod guide_assign;
pub(crate) mod guide_inspect;
pub(crate) mod guide_repair;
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
pub(crate) mod ports;
pub(crate) mod rate_match;
pub(crate) mod recordings;
pub(crate) mod remote_editor;
pub(crate) mod search;
pub(crate) mod settings_screen;
pub(crate) mod shared;
pub(crate) mod sports;
pub(crate) mod surfaces;
pub(crate) mod tune;
pub(crate) mod updates;
pub(crate) mod vod;
pub(crate) mod window;
pub(crate) mod wizard;
