//! Root coordinator for [`SharedStore`].

use std::collections::BTreeSet;

use iptv_library::SourceId;
use iptv_presentation::player_options::PictureSize;
use nsh_core::prelude::Owner;

use crate::kit::facts::{SettingsFacts, ThemeFacts};

pub(crate) use crate::stores::shared::{SharedCommand, SharedStore};
use crate::stores::window::WindowSet;

pub(crate) fn build_shared_store() -> SharedStore {
    SharedStore::new()
}

pub(crate) fn share_from(parent: Owner) -> SharedStore {
    store(parent).unwrap_or_else(SharedStore::new)
}

fn store(owner: Owner) -> Option<SharedStore> {
    owner.run(WindowSet::lookup).shared()
}

pub(crate) fn theme_facts(owner: Owner) -> Option<ThemeFacts> {
    store(owner).map(|s| s.theme_facts())
}

pub(crate) fn settings_facts(owner: Owner) -> Option<SettingsFacts> {
    store(owner).map(|s| s.settings_facts())
}

pub(crate) fn settings_version(owner: Owner) -> u64 {
    store(owner).map_or(0, |s| s.settings_version())
}

pub(crate) fn list_version(owner: Owner) -> u64 {
    store(owner).map_or(0, |s| s.list_version())
}

pub(crate) fn data_version(owner: Owner) -> u64 {
    store(owner).map_or(0, |s| s.data_version())
}

pub(crate) fn guide_pages(owner: Owner) -> u64 {
    store(owner).map_or(0, |s| s.guide_pages())
}

pub(crate) fn guide_data(owner: Owner) -> u64 {
    store(owner).map_or(0, |s| s.guide_data())
}

pub(crate) fn now_ms(owner: Owner) -> u64 {
    store(owner).map_or(0, |s| s.now_ms())
}

pub(crate) fn favorites(owner: Owner) -> BTreeSet<usize> {
    store(owner).map(|s| s.favorites()).unwrap_or_default()
}

pub(crate) fn with_favorites<R>(owner: Owner, f: impl FnOnce(&BTreeSet<usize>) -> R) -> R {
    match store(owner) {
        Some(s) => s.favorites_facts().with(f),
        None => f(&BTreeSet::new()),
    }
}

pub(crate) fn favorites_contains(owner: Owner, channel: usize) -> bool {
    store(owner).is_some_and(|s| s.favorites_contains(channel))
}

pub(crate) fn has_vod(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.has_vod())
}

pub(crate) fn any_vod(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.any_vod())
}

pub(crate) fn picture_for_channel(owner: Owner, channel: Option<&str>) -> PictureSize {
    store(owner)
        .map(|s| s.picture_for_channel(channel))
        .unwrap_or_default()
}

pub(crate) fn account_streams(owner: Owner) -> Option<u32> {
    store(owner).and_then(|s| s.account_streams())
}

pub(crate) fn library_shown(owner: Owner) -> Option<SourceId> {
    store(owner).and_then(|s| s.library_shown())
}

pub(crate) fn library_shown_untracked(owner: Owner) -> Option<SourceId> {
    store(owner).and_then(|s| s.library_shown_untracked())
}

pub(crate) fn library_catalog_shown(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.library_catalog_shown())
}

pub(crate) fn library_catalog_shown_untracked(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.library_catalog_shown_untracked())
}

pub(crate) fn library_version(owner: Owner) -> u64 {
    store(owner).map_or(0, |s| s.library_version())
}

pub(crate) fn apply(owner: Owner, cmd: SharedCommand) {
    if let Some(store) = store(owner) {
        store.apply(cmd);
    }
}
