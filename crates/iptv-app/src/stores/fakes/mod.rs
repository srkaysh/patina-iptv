//! In-memory ports shared by store tests and page fixtures.

#[cfg(test)]
pub(crate) mod backup;
#[cfg(test)]
pub(crate) mod cast;
#[cfg(test)]
mod channel_numbers_tests;
#[cfg(test)]
pub(crate) mod chooser;
#[cfg(test)]
pub(crate) mod custom_groups;
#[cfg(test)]
pub(crate) mod epg_sources;
#[cfg(test)]
pub(crate) mod favorites_editor;
pub(crate) mod guide_assign;
#[cfg(test)]
pub(crate) mod guide_inspect;
#[cfg(test)]
pub(crate) mod guide_repair;
#[cfg(test)]
pub(crate) mod media;
pub(crate) mod menu;
#[cfg(test)]
mod menu_rows_tests;
#[cfg(test)]
pub(crate) mod organization;
#[cfg(test)]
pub(crate) mod panels;
#[cfg(test)]
pub(crate) mod parental;
#[cfg(test)]
pub(crate) mod picker;
pub(crate) mod play_bar;
#[cfg(test)]
pub(crate) mod playback_controllers_tests;
#[cfg(test)]
pub(crate) mod playlists;
#[cfg(test)]
pub(crate) mod rate_match;
#[cfg(test)]
pub(crate) mod recordings;
#[cfg(test)]
pub(crate) mod remote_editor;
#[cfg(test)]
pub(crate) mod search;
pub(crate) mod settings;
#[cfg(test)]
pub(crate) mod updates;
pub(crate) mod vod;
#[cfg(test)]
mod window_tests;
#[cfg(test)]
pub(crate) mod wizard;

#[cfg(test)]
use crate::stores::ports::{BoxFuture, TaskPort};

/// Fails a synchronous test if the store schedules work unexpectedly.
#[cfg(test)]
pub(crate) struct NoTasks;

#[cfg(test)]
impl TaskPort for NoTasks {
    fn spawn(&self, _task: BoxFuture<()>) {
        panic!("this store test did not expect a task");
    }
}
