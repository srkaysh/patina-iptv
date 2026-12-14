//! Live runtime and native host adapter for [`BackupPort`].
//!
//! Holds only `Rc<Runtime>` — no `Ui`, no ambient calls, and no sibling
//! feature imports.

use std::any::Any;
use std::fs::File;
use std::rc::Rc;

use iptv_runtime::Runtime;
use iptv_runtime::backup::error::Context;
use iptv_runtime::backup::{Busy, report};

use crate::host::backup_documents as documents;
use crate::kit::backup_words::rejection_description;
use crate::kit::i18n::tr;
use crate::stores::backup::{
    BackupPort, BackupSession, ExportOutcome, PendingRestoreAction, Pickers, SelectedBackup,
    StageOutcome,
};
use crate::stores::ports::BoxFuture;

/// What a backup holds, before its file is chosen.
const EXPORT_NOTE: &str = crate::kit::i18n::key(
    "The unencrypted backup includes playlist logins and passwords, settings, \
     channel arrangements, history and guide setup. Downloaded guide listings are excluded. \
     Keep the file private.",
);
/// A restore is already scheduled: what happens to changes until then.
const PENDING_NOTE: &str = crate::kit::i18n::key(
    "The backup replaces current data when you next open Patina. \
     Changes made before then will be replaced.",
);
/// Android: the app has to be closed and opened for the restore to apply.
const RESTART_NOTE: &str = crate::kit::i18n::key(
    "Close Patina, then open it again to apply the backup. Keep the \
     app open to cancel the scheduled restore from Settings first.",
);

pub(crate) fn initial_host_pickers() -> Pickers {
    #[cfg(feature = "test-support")]
    if let Some(pickers) = crate::stores::backup::test_pickers_override() {
        return pickers;
    }
    Pickers::of(crate::host::PLATFORM)
}

struct LiveBackupSession {
    runtime: Rc<Runtime>,
    busy: Busy,
}

impl BackupSession for LiveBackupSession {
    fn save_export(self: Box<Self>) -> BoxFuture<ExportOutcome> {
        let LiveBackupSession { runtime, busy } = *self;
        let settings = runtime.settings().to_json_string();
        let root = runtime.data_dir().to_path_buf();
        Box::pin(async move {
            match documents::save_export(&busy, root, settings, tr("Patina backup")).await {
                Ok(true) => ExportOutcome::Saved,
                Ok(false) => ExportOutcome::Canceled,
                Err(error) => {
                    crate::kit::toast::notify(tr(report("writing a backup", error)));
                    ExportOutcome::Failed
                }
            }
        })
    }

    fn cancel_scheduled(self: Box<Self>) -> BoxFuture<bool> {
        let LiveBackupSession { busy, .. } = *self;
        Box::pin(async move {
            match busy.worker(|archive| archive.cancel()).await {
                Ok(()) => true,
                Err(error) => {
                    crate::kit::toast::notify(tr(report("canceling the scheduled restore", error)));
                    false
                }
            }
        })
    }

    fn import_tivimate(self: Box<Self>, payload: Box<dyn Any>) -> BoxFuture<bool> {
        Box::pin(async move {
            let Ok(file) = payload.downcast::<documents::ImportFile>() else {
                return false;
            };
            if self.runtime.restore_is_pending() {
                crate::kit::toast::notify(tr(
                    "Cancel the scheduled restore before importing playlists",
                ));
                return false;
            }
            match documents::import_tivimate(&self.busy, *file, confirm_tivimate).await {
                Ok(Some(added)) => {
                    crate::kit::toast::notify(&crate::kit::i18n::trf(
                        "Playlists added: {count}",
                        &[("count", added.into())],
                    ));
                    added > 0
                }
                Ok(None) => false,
                Err(error) => {
                    crate::kit::toast::notify(tr(report("importing playlists", error)));
                    false
                }
            }
        })
    }

    fn stage_restore(self: Box<Self>, payload: Box<dyn Any>) -> BoxFuture<StageOutcome> {
        let LiveBackupSession { busy, .. } = *self;
        let Ok(file) = payload.downcast::<documents::ImportFile>() else {
            return Box::pin(async { StageOutcome::Failed });
        };
        Box::pin(async move {
            let result = busy
                .worker(move |archive| {
                    let mut input =
                        File::open(&file.path).context("Could not read the chosen backup")?;
                    archive.stage(&mut input)
                })
                .await;
            // Release operation ownership before presenting a dismissible failure.
            drop(busy);
            match result {
                Ok(()) => StageOutcome::Scheduled,
                Err(error) => {
                    if let Some(rejection) = error.rejection() {
                        report("scheduling a restore", error);
                        let _ = nsh_base::alert_dialog()
                            .title(tr("Backup could not be restored"))
                            .description(rejection_description(Some(rejection)))
                            .cancel("close", tr("Close"))
                            .show()
                            .await;
                        StageOutcome::Rejected
                    } else {
                        crate::kit::toast::notify(tr(report("scheduling a restore", error)));
                        StageOutcome::Failed
                    }
                }
            }
        })
    }
}

pub(crate) struct LiveBackupPort {
    runtime: Rc<Runtime>,
}

impl LiveBackupPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl BackupPort for LiveBackupPort {
    fn initial_pickers(&self) -> Pickers {
        initial_host_pickers()
    }

    fn has_workers(&self) -> bool {
        crate::host::HAS_WORKERS
    }

    fn is_android(&self) -> bool {
        crate::host::ANDROID
    }

    fn restore_is_pending(&self) -> bool {
        self.runtime.restore_is_pending()
    }

    fn probe_pickers(&self) {
        documents::probe();
    }

    fn begin_backup(&self) -> Option<Box<dyn BackupSession>> {
        let busy = self.runtime.begin_backup()?;
        Some(Box::new(LiveBackupSession {
            runtime: Rc::clone(&self.runtime),
            busy,
        }))
    }

    fn flush_favorites(&self) -> BoxFuture<bool> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.flush_favorites().await })
    }

    fn confirm_export_dialog(&self) -> BoxFuture<bool> {
        Box::pin(async {
            let answer = nsh_base::alert_dialog()
                .title(tr("Back up Patina"))
                .description(tr(EXPORT_NOTE))
                .cancel("cancel", tr("Cancel"))
                .action("export", tr("Choose file…"))
                .show()
                .await;
            answer.is_ok_and(|a| a.action.as_deref() == Some("export"))
        })
    }

    fn pending_restore_dialog(&self, can_replace: bool) -> BoxFuture<PendingRestoreAction> {
        Box::pin(async move {
            let dialog = nsh_base::alert_dialog()
                .title(tr("Restore scheduled"))
                .description(tr(PENDING_NOTE))
                .cancel("keep", tr("Keep scheduled"))
                .action("cancel", tr("Cancel restore"));
            let dialog = if can_replace {
                dialog.action("replace", tr("Choose another backup…"))
            } else {
                dialog
            };
            let answer = dialog.show().await;
            match answer.ok().and_then(|a| a.action).as_deref() {
                Some("cancel") => PendingRestoreAction::Cancel,
                Some("replace") => PendingRestoreAction::Replace,
                _ => PendingRestoreAction::Keep,
            }
        })
    }

    fn select_import(&self) -> BoxFuture<Option<SelectedBackup>> {
        let runtime = Rc::clone(&self.runtime);
        let root = runtime.data_dir().to_path_buf();
        Box::pin(async move {
            match documents::select_import(
                root,
                tr("Patina / TiviMate"),
                &["ptn", "patinabackup", "tmb"],
            )
            .await
            {
                Ok(Some(mut file)) => Some(SelectedBackup {
                    unnamed_tivimate: file.name.is_none()
                        && documents::unnamed_tivimate(&runtime, &file).await,
                    name: file.name.take(),
                    payload: Box::new(file),
                }),
                Ok(None) => None,
                Err(error) => {
                    crate::kit::toast::notify(tr(report("choosing a backup", error)));
                    None
                }
            }
        })
    }

    fn offer_restart(&self) -> BoxFuture<()> {
        let root = self.runtime.data_dir().to_path_buf();
        Box::pin(async move {
            if crate::host::ANDROID {
                let answer = nsh_base::alert_dialog()
                    .title(tr("Restore scheduled"))
                    .description(tr(RESTART_NOTE))
                    .cancel("keep", tr("Keep app open"))
                    .action("close", tr("Close Patina"))
                    .show()
                    .await;
                if answer.is_ok_and(|a| a.action.as_deref() == Some("close")) {
                    documents::close(root).await;
                }
            }
        })
    }
}

async fn confirm_tivimate(count: usize, skipped: usize) -> bool {
    use crate::kit::i18n::trf;
    if count == 0 {
        crate::kit::toast::notify(tr("No supported playlists found"));
        return false;
    }
    let answer = nsh_base::alert_dialog()
        .title(tr("Import from TiviMate"))
        .description(trf(
            "Supported playlists: {count}. Skipped: {skipped}. Patina will contact providers to refresh new playlists. Existing playlists stay unchanged. Parental locks do not transfer.",
            &[("count", count.into()), ("skipped", skipped.into())],
        ))
        .cancel("cancel", tr("Cancel"))
        .action("add", tr("Add"))
        .show().await;
    answer.is_ok_and(|a| a.action.as_deref() == Some("add"))
}
