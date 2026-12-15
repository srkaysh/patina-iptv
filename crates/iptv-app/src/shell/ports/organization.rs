//! Live [`OrganizationPort`] implementation backed by `iptv_runtime`.

use std::collections::BTreeSet;
use std::rc::Rc;

use iptv_core::organization::{BlockKind, Blocks, Edit as CoreEdit, Item, Sort};
use iptv_library::{OrganizationScope as Kind, Playlist, SourceId};
use iptv_presentation::organization::Items;
use iptv_runtime::model::SaveError;
use iptv_runtime::{Runtime, commands, data};
use nsh_core::prelude::idiom;

use crate::kit::i18n::tr;
use crate::stores::organization::{OrgSaveError, OrganizationPort};
use crate::stores::ports::BoxFuture;

fn map_save_error(error: SaveError) -> OrgSaveError {
    match error {
        SaveError::ParentalLocked => OrgSaveError::ParentalLocked,
        SaveError::Storage(_) => OrgSaveError::Storage,
        SaveError::Durability(_) => OrgSaveError::Durability,
        SaveError::Invalid(_) => OrgSaveError::Invalid(error.to_string()),
    }
}

pub(crate) struct LiveOrganizationPort {
    runtime: Rc<Runtime>,
}

impl LiveOrganizationPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl OrganizationPort for LiveOrganizationPort {
    fn load_items(
        &self,
        source: SourceId,
        kind: Kind,
        favorites: Vec<String>,
        order: Option<Sort>,
    ) -> BoxFuture<Result<Items, ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            commands::organization_editor(&rt, source, kind, favorites, order)
                .await
                .map(|loaded| Items {
                    rows: loaded.rows,
                    sort: loaded.sort,
                    blocks: loaded.blocks,
                })
                .map_err(|error| {
                    log::warn!("iptv organization: {error}");
                })
        })
    }

    fn playlists(&self) -> Result<Vec<Playlist>, ()> {
        self.runtime.playlists().map_err(|_| ())
    }

    fn playlists_by_hand(&self) -> bool {
        self.runtime.playlists_by_hand()
    }

    fn check_playlist_sort_write(&self) -> Result<(), OrgSaveError> {
        self.runtime
            .check_setting_write(iptv_settings::keys::PLAYLIST_SORT.as_str())
            .map_err(map_save_error)
    }

    fn set_playlist_sort_manual(&self) -> BoxFuture<Result<(), OrgSaveError>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            rt.set_setting_and_wait(
                iptv_settings::keys::PLAYLIST_SORT.as_str(),
                iptv_settings::Value::choice("manual"),
            )
            .await
            .map_err(map_save_error)
        })
    }

    fn reorder_playlists(&self, ids: Vec<SourceId>) -> BoxFuture<Result<(), OrgSaveError>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            data::reorder(&rt, ids).await.map_err(|error| {
                log::warn!("iptv organization: {error}");
                if error.settings_locked() {
                    OrgSaveError::ParentalLocked
                } else {
                    OrgSaveError::Other
                }
            })
        })
    }

    fn save_favorite_order(
        &self,
        playlist: Option<SourceId>,
        order: Vec<String>,
    ) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            let result = rt.save_favorite_order(playlist, order).await;
            #[cfg(feature = "test-support")]
            rt.wait_boundary_hold("store_results", "favorite_order_resolved")
                .await;
            result.map_err(|error| {
                log::warn!("iptv organization: {error}");
            })
        })
    }

    fn favorite_provider_order(
        &self,
        source: SourceId,
        keys: Vec<String>,
    ) -> BoxFuture<Result<Vec<String>, ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            let result = commands::favorite_provider_order(&rt, source, keys).await;
            #[cfg(feature = "test-support")]
            rt.wait_boundary_hold("store_results", "favorite_order_read")
                .await;
            result.map_err(|error| {
                log::warn!("iptv organization: change refused: {error}");
            })
        })
    }

    fn rebased_favorite_order(&self, draft: &[String]) -> Vec<String> {
        self.runtime.rebased_favorite_order(draft)
    }

    fn save_organization_order(
        &self,
        source: SourceId,
        kind: Kind,
        original: Vec<String>,
        order: Vec<String>,
        expected_sort: Sort,
        from_custom: bool,
    ) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            commands::save_organization_order(
                &rt,
                source,
                kind,
                original,
                order,
                expected_sort,
                from_custom,
            )
            .await
            .map_err(|error| {
                log::warn!("iptv organization: {error}");
            })
        })
    }

    fn edit_organization(
        &self,
        source: SourceId,
        kind: Kind,
        items: Vec<Item>,
        item: Item,
        edit: CoreEdit,
        selected: BTreeSet<String>,
    ) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            commands::edit_organization(&rt, source, kind, items, item, edit, selected)
                .await
                .map_err(|error| {
                    log::warn!("iptv organization: change refused: {error}");
                })
        })
    }

    fn set_organization_sort(
        &self,
        source: SourceId,
        kind: Kind,
        sort: Sort,
    ) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            commands::set_organization_sort(&rt, source, kind, sort)
                .await
                .map_err(|error| {
                    log::warn!("iptv organization: change refused: {error}");
                })
        })
    }

    fn rename_organization_item(
        &self,
        source: SourceId,
        kind: Kind,
        id: String,
        name: String,
        incarnation: String,
    ) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            commands::rename_organization_item(&rt, source, kind, id, name, incarnation)
                .await
                .map_err(|error| log::warn!("iptv organization: change refused: {error}"))
        })
    }

    fn set_guide_block(
        &self,
        source: SourceId,
        kind: BlockKind,
        id: String,
        blocked: bool,
    ) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            commands::set_guide_block(&rt, source, kind, id, blocked)
                .await
                .map_err(|_| ())
        })
    }

    fn guide_blocks(&self, source: SourceId) -> BoxFuture<Result<Blocks, ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { commands::guide_blocks(&rt, source).await.map_err(|_| ()) })
    }

    fn organization_changed(&self, source: SourceId) {
        data::organization_changed(&self.runtime, source);
    }

    fn notify_save_error(&self, error: OrgSaveError, playlist_sort_fallback: bool) {
        match error {
            OrgSaveError::Storage if playlist_sort_fallback => {
                crate::kit::toast::notify(tr(
                    "Playlist positions saved. Could not switch to Custom order. Try saving again.",
                ));
            }
            OrgSaveError::ParentalLocked => {
                crate::kit::toast::notify(tr("Unlock parental controls before changing settings"));
            }
            OrgSaveError::Storage => {
                crate::kit::toast::notify(tr(
                    "Settings could not be saved. Check storage permissions and try again.",
                ));
            }
            OrgSaveError::Durability => {
                crate::kit::toast::notify(tr(
                    "Settings updated, but we could not confirm they were saved safely. Check storage and try again.",
                ));
            }
            OrgSaveError::Invalid(msg) => {
                crate::kit::toast::notify(&msg);
            }
            OrgSaveError::Other => {
                crate::kit::toast::notify(tr(
                    "The change could not be saved. Reopen the list and try again.",
                ));
            }
        }
    }

    fn drag_editing(&self) -> bool {
        !matches!(
            idiom(),
            nsh_core::platform::Idiom::Tv | nsh_core::platform::Idiom::Terminal
        )
    }

    fn is_desktop(&self) -> bool {
        idiom() == nsh_core::platform::Idiom::Desktop
    }

    fn channel_name(&self, channel: usize) -> String {
        self.runtime.schedule().channel_name(channel)
    }

    fn channel_playlist(&self, channel: usize) -> Option<String> {
        self.runtime
            .schedule()
            .channel_playlist(channel)
            .map(str::to_owned)
    }

    fn favorites_ordered_keys(&self) -> Vec<String> {
        self.runtime.ordered_favorite_keys()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_by_hand_tracks_live_settings_changes_without_caching() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Rc::new(Runtime::new(iptv_runtime::Ports::new(
            dir.path().to_owned(),
            |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x41; 32])),
        )));
        let port = LiveOrganizationPort::new(Rc::clone(&runtime));

        assert!(port.playlists_by_hand());
        assert!(port.check_playlist_sort_write().is_ok());

        for (choice, expected_manual) in [("name", false), ("added", false), ("manual", true)] {
            runtime
                .set_setting(
                    iptv_settings::keys::PLAYLIST_SORT.as_str(),
                    iptv_settings::Value::choice(choice),
                )
                .unwrap();
            assert_eq!(port.playlists_by_hand(), expected_manual);
            assert!(port.check_playlist_sort_write().is_ok());
        }
    }
}
