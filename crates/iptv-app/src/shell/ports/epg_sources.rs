//! Live runtime adapter for [`EpgSourcesPort`].
//!
//! Holds only `Rc<Runtime>` — no `Ui`, no ambient calls, and no sibling
//! feature imports.

use std::rc::Rc;

use iptv_library::guides::Edit as GuideEdit;
use iptv_library::{ReusableGuideSource, SourceId, SourceLine};
use iptv_runtime::Runtime;
use iptv_runtime::model::GuideStatus;

use crate::stores::epg_sources::{EpgSourcesPort, GuideStatusFact};
use crate::stores::ports::BoxFuture;

pub(crate) struct LiveEpgSourcesPort {
    runtime: Rc<Runtime>,
}

impl LiveEpgSourcesPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl EpgSourcesPort for LiveEpgSourcesPort {
    fn imports_enabled(&self) -> bool {
        crate::host::IMPORTS
    }

    fn source_lines(&self, playlist: SourceId) -> Vec<SourceLine> {
        self.runtime.source_lines(playlist)
    }

    fn reusable_sources(&self, playlist: SourceId) -> Vec<ReusableGuideSource> {
        self.runtime.reusable_guide_sources(playlist)
    }

    fn playlist_name(&self, playlist: SourceId) -> Option<String> {
        self.runtime
            .playlists()
            .ok()?
            .into_iter()
            .find(|p| p.id == playlist)
            .map(|p| p.name)
    }

    fn playlist_incarnation(&self, playlist: SourceId) -> Option<String> {
        self.runtime.playlist_incarnation(playlist)
    }

    fn refresh_guide_status(&self) {
        iptv_runtime::data::refresh_guide_status(&self.runtime);
    }

    fn parental_content_closed(&self) {
        self.runtime.parental_content_closed();
    }

    fn needs_parental_for_edit(&self) -> bool {
        self.runtime
            .parental_settings_guard(iptv_runtime::parental::SettingsGuard::SettingsArea)
    }

    fn edit_guides(
        &self,
        playlist: SourceId,
        incarnation: Option<String>,
        edit: GuideEdit,
    ) -> BoxFuture<Result<(), ()>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            let Some(expected) = incarnation else {
                return Err(());
            };
            iptv_runtime::data::edit_guides_if_current(&runtime, playlist, &expected, &edit)
                .await
                .map(|_| ())
                .map_err(|e| {
                    log::warn!("iptv guide sources: the store refused it: {e}");
                })
        })
    }

    fn update_source(&self, playlist: SourceId, on_done: Box<dyn FnOnce(bool)>) -> bool {
        iptv_runtime::data::update_source_guide(&self.runtime, playlist, on_done)
    }

    fn clear_source(
        &self,
        playlist: SourceId,
        incarnation: Option<String>,
        on_done: Box<dyn FnOnce(bool)>,
    ) {
        let Some(expected) = incarnation else {
            on_done(false);
            return;
        };
        iptv_runtime::data::clear_source_guide_if_current(
            &self.runtime,
            playlist,
            &expected,
            on_done,
        );
    }

    fn guide_status(&self, playlist: SourceId) -> GuideStatusFact {
        if self.runtime.is_updating(playlist) {
            return GuideStatusFact::Updating;
        }
        let state = self.runtime.cached_guide_state(playlist);
        match GuideStatus::from_snapshot(state.as_ref()) {
            GuideStatus::Updated { at, channels } => GuideStatusFact::Updated { at, channels },
            GuideStatus::Failed { at, .. } => GuideStatusFact::Failed { at },
            _ => GuideStatusFact::NotDownloaded,
        }
    }

    fn wall_unix(&self) -> i64 {
        crate::host::since_epoch().map_or(0, |d| d.as_secs() as i64)
    }

    fn local_offset_minutes(&self, unix: i64) -> i32 {
        crate::host::offset_minutes(unix)
    }
}
