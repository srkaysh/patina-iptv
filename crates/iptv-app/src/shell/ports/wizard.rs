//! Live [`WizardPort`] implementation backed by `iptv_runtime` and host pickers.

use std::rc::Rc;

use iptv_presentation::wizard::{ImportId, PlaylistDraft};
use iptv_runtime::Runtime;
use iptv_runtime::data::{Job, Purpose, Update, source_from_draft};

use crate::stores::ports::BoxFuture;
use crate::stores::wizard::{
    ChosenPlaylistFile, PickedPlaylistFile, WizardImportUpdate, WizardPort,
};

pub(crate) struct LiveWizardPort {
    runtime: Rc<Runtime>,
}

impl LiveWizardPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl WizardPort for LiveWizardPort {
    fn imports_available(&self) -> bool {
        crate::host::IMPORTS
    }

    fn dev_playlist_url(&self) -> Option<&'static str> {
        iptv_runtime::build_config::DEV_PLAYLIST.filter(|u| !u.is_empty())
    }

    fn parental_settings_blocked(&self) -> bool {
        self.runtime
            .parental_settings_guard(iptv_runtime::parental::SettingsGuard::ConfiguredPin)
    }

    fn parental_content_closed(&self) {
        self.runtime.parental_content_closed();
    }

    fn fallback_playlist_name(&self) -> String {
        iptv_presentation::i18n::translate(crate::kit::i18n::language(), "Playlist").to_owned()
    }

    fn choose_playlist_file(&self) -> BoxFuture<Option<ChosenPlaylistFile>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            let picking = crate::host::playlist_files::begin(runtime).await?;
            Some(ChosenPlaylistFile {
                name: picking.name,
                saved: Box::pin(async move {
                    picking.saved.await.map(|chosen| PickedPlaylistFile {
                        path: chosen.path,
                        origin: chosen.origin,
                    })
                }),
            })
        })
    }

    fn start_import(
        &self,
        draft: PlaylistDraft,
        fallback_name: &str,
        on_admitted: Box<dyn FnOnce(ImportId)>,
        on_update: Box<dyn Fn(ImportId, WizardImportUpdate)>,
    ) -> ImportId {
        let (source, epg_url) = source_from_draft(&draft, fallback_name);
        let source_kind = source.kind();
        let job = Job {
            source,
            epg_url,
            stored: None,
            purpose: Purpose::Add,
            edit: false,
        };
        let (id, _) = self.runtime.start_wizard_import(
            job,
            move |id, _store_epoch| on_admitted(id),
            move |id, update| {
                on_update(
                    id,
                    match update {
                        Update::Progress(progress) => WizardImportUpdate::Progress(progress),
                        Update::Done(Ok(counts)) => WizardImportUpdate::Succeeded(counts),
                        Update::Done(Err(failure)) => WizardImportUpdate::Failed(failure),
                    },
                );
            },
        );
        log::info!("iptv wizard: import {id:?} of {source_kind:?}");
        id
    }

    fn cancel_import(&self, id: ImportId, wait_for_commit: bool) {
        self.runtime.cancel_wizard_import(id, wait_for_commit);
    }
}
