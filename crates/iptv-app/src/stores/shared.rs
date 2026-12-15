//! App-wide shared reactive facts store.
//!
//! Owns the presentation facts deliberately shared by every window (the main
//! window and all secondary desktop player windows): theme, settings revision,
//! catalog/page/list/library revisions, favorites membership, VOD availability,
//! play bar visibility, per-channel picture sizing, account stream limit,
//! library refresh activity, and the monotonic clock epoch.

use std::collections::{BTreeMap, BTreeSet};

use iptv_library::SourceId;
use iptv_presentation::play_bar::layout::Visibility;
use iptv_presentation::player_options::{PictureSettings, PictureSize};
use iptv_runtime::model::Activity;
use nsh_core::prelude::*;
use nsh_core::time::Instant;

use crate::theme::Theme;

/// Typed state transitions for [`SharedStore`].
pub(crate) enum SharedCommand {
    BumpListVersion,
    SetAppearance {
        theme: Theme,
        play_bar: Visibility,
    },
    SetFavorites(BTreeSet<usize>),
    SetVod {
        has_vod: bool,
        any_vod: bool,
    },
    BumpDataVersion,
    BumpGuidePages,
    SetChannelPicture {
        channel: Option<String>,
        size: PictureSize,
    },
    ApplyPictureToAll {
        channel: Option<String>,
    },
    BumpSettings,
    SetAccountStreams(Option<u32>),
    SetLibraryShown(Option<SourceId>),
    SetLibraryAll(bool),
    SetLibraryCatalogShown(bool),
    SetLibraryActivity(SourceId, Option<Activity>),
    BumpLibraryVersion,
}

/// App-wide shared presentation facts.
#[derive(Clone, Copy)]
pub(crate) struct SharedStore {
    list_version: Signal<u64>,
    theme: Signal<Theme>,
    play_bar: Signal<Visibility>,
    epoch: Instant,
    favorites: Signal<BTreeSet<usize>>,
    has_vod: Signal<bool>,
    any_vod: Signal<bool>,
    data_version: Signal<u64>,
    guide_pages: Signal<u64>,
    picture: Signal<PictureSettings>,
    settings: Signal<u64>,
    account_streams: Signal<Option<u32>>,
    library_shown: Signal<Option<SourceId>>,
    library_all: Signal<bool>,
    library_catalog_shown: Signal<bool>,
    library_activity: Signal<BTreeMap<SourceId, Activity>>,
    library_version: Signal<u64>,
}

impl SharedStore {
    pub(crate) fn new() -> Self {
        Self {
            list_version: signal(0),
            theme: signal(Theme::default()),
            play_bar: signal(Visibility::default()),
            epoch: nsh_core::time::now(),
            favorites: signal(BTreeSet::new()),
            has_vod: signal(false),
            any_vod: signal(false),
            data_version: signal(0),
            guide_pages: signal(0),
            picture: signal(PictureSettings::default()),
            settings: signal(0),
            account_streams: signal(None),
            library_shown: signal(None),
            library_all: signal(false),
            library_catalog_shown: signal(false),
            library_activity: signal(BTreeMap::new()),
            library_version: signal(0),
        }
    }

    pub(crate) fn theme_facts(&self) -> crate::kit::facts::ThemeFacts {
        crate::kit::facts::ThemeFacts::new(self.theme)
    }

    pub(crate) fn play_bar_visibility(&self) -> Visibility {
        self.play_bar.get()
    }

    pub(crate) fn settings_facts(&self) -> crate::kit::facts::SettingsFacts {
        crate::kit::facts::SettingsFacts::new(self.settings)
    }

    pub(crate) fn settings_version(&self) -> u64 {
        self.settings.get()
    }

    pub(crate) fn list_version(&self) -> u64 {
        self.list_version.get()
    }

    pub(crate) fn data_version(&self) -> u64 {
        self.data_version.get()
    }

    pub(crate) fn guide_pages(&self) -> u64 {
        self.guide_pages.get()
    }

    pub(crate) fn guide_data(&self) -> u64 {
        self.data_version.get() << 32 | (self.guide_pages.get() & 0xFFFF_FFFF)
    }

    pub(crate) fn epoch(&self) -> Instant {
        self.epoch
    }

    pub(crate) fn now_ms(&self) -> u64 {
        nsh_core::time::now()
            .saturating_duration_since(self.epoch)
            .as_millis() as u64
    }

    pub(crate) fn favorites(&self) -> BTreeSet<usize> {
        self.favorites.get()
    }

    pub(crate) fn favorites_facts(&self) -> crate::kit::facts::FavoritesFacts {
        crate::kit::facts::FavoritesFacts::new(self.favorites)
    }

    pub(crate) fn favorites_contains(&self, channel: usize) -> bool {
        self.favorites.with(|favs| favs.contains(&channel))
    }

    pub(crate) fn has_vod(&self) -> bool {
        self.has_vod.get()
    }

    pub(crate) fn any_vod(&self) -> bool {
        self.any_vod.get()
    }

    pub(crate) fn picture_for_channel(&self, channel: Option<&str>) -> PictureSize {
        self.picture.with(|p| p.for_channel(channel))
    }

    pub(crate) fn picture_for_channel_untracked(&self, channel: Option<&str>) -> PictureSize {
        self.picture.with_untracked(|p| p.for_channel(channel))
    }

    pub(crate) fn account_streams(&self) -> Option<u32> {
        self.account_streams.get()
    }

    pub(crate) fn library_shown(&self) -> Option<SourceId> {
        self.library_shown.get()
    }

    pub(crate) fn library_shown_untracked(&self) -> Option<SourceId> {
        self.library_shown.get_untracked()
    }

    pub(crate) fn library_all(&self) -> bool {
        self.library_all.get()
    }

    pub(crate) fn library_catalog_shown(&self) -> bool {
        self.library_catalog_shown.get()
    }

    pub(crate) fn library_catalog_shown_untracked(&self) -> bool {
        self.library_catalog_shown.get_untracked()
    }

    pub(crate) fn library_activity(&self) -> BTreeMap<SourceId, Activity> {
        self.library_activity.get()
    }

    pub(crate) fn library_version(&self) -> u64 {
        self.library_version.get()
    }

    pub(crate) fn apply(&self, cmd: SharedCommand) {
        match cmd {
            SharedCommand::BumpListVersion => self.list_version.update(|v| *v += 1),
            SharedCommand::SetAppearance { theme, play_bar } => {
                self.theme.set(theme);
                if self.play_bar.get_untracked() != play_bar {
                    self.play_bar.set(play_bar);
                }
            }
            SharedCommand::SetFavorites(favs) => self.favorites.set(favs),
            SharedCommand::SetVod { has_vod, any_vod } => {
                self.has_vod.set(has_vod);
                self.any_vod.set(any_vod);
            }
            SharedCommand::BumpDataVersion => self.data_version.update(|v| *v += 1),
            SharedCommand::BumpGuidePages => self.guide_pages.update(|v| *v += 1),
            SharedCommand::SetChannelPicture { channel, size } => {
                self.picture
                    .update(|p| p.set_channel(channel.as_deref(), size));
            }
            SharedCommand::ApplyPictureToAll { channel } => {
                self.picture.update(|p| p.apply_to_all(channel.as_deref()));
            }
            SharedCommand::BumpSettings => self.settings.update(|v| *v += 1),
            SharedCommand::SetAccountStreams(limit) => self.account_streams.set(limit),
            SharedCommand::SetLibraryShown(shown) => self.library_shown.set(shown),
            SharedCommand::SetLibraryAll(all) => self.library_all.set(all),
            SharedCommand::SetLibraryCatalogShown(shown) => self.library_catalog_shown.set(shown),
            SharedCommand::SetLibraryActivity(source, activity) => {
                self.library_activity.update(|activities| {
                    if let Some(activity) = activity {
                        activities.insert(source, activity);
                    } else {
                        activities.remove(&source);
                    }
                });
            }
            SharedCommand::BumpLibraryVersion => self.library_version.update(|v| *v += 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;

    #[test]
    fn shared_store_tracks_versions_favorites_and_library_activity() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let store = SharedStore::new();
            let initial_guide = store.guide_data();
            store.apply(SharedCommand::BumpDataVersion);
            assert_ne!(store.guide_data(), initial_guide);

            store.apply(SharedCommand::SetFavorites(BTreeSet::from([3, 7])));
            assert!(store.favorites_contains(3));
            assert!(!store.favorites_contains(4));

            let source = SourceId(1);
            store.apply(SharedCommand::SetLibraryShown(Some(source)));
            assert_eq!(store.library_shown_untracked(), Some(source));

            store.apply(SharedCommand::SetLibraryActivity(
                source,
                Some(Activity::Running(None)),
            ));
            assert!(matches!(
                store.library_activity().get(&source),
                Some(Activity::Running(None))
            ));
            store.apply(SharedCommand::SetLibraryActivity(source, None));
            assert!(!store.library_activity().contains_key(&source));
        });
        owner.dispose();
    }
}
