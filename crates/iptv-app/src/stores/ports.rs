//! Shared host/shell service ports defined once for all feature stores.
//!
//! Feature stores take only the shared ports they need alongside their narrow
//! runtime-area port. Live implementations live in `shell/ports/`.

use std::future::Future;
use std::pin::Pin;

use iptv_library::{Playlist, SourceId};

pub(crate) type BoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// Typed user-facing notice emitted by feature stores; the live shell port
/// formats each variant into localized text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StoreNotice {
    NoPlaylistOnScreen,
    NoGuideDataStored,
    GuideDataChanged,
    GuideDataDownloading,
    GuideDataLater,
    GuideDataSaveFailed,
    ParentalUnavailable,
    ParentalUnlockSettingsFirst,
    ParentalBlocked,
    ParentalUnblocked,
    ParentalBlockFailed,
    ParentalLocked,
    RecentChannelChangesSaveFailed,
    SearchHistoryClearFailed,
    BackupWriting,
    BackupSaved,
    BackupCanceled,
    BackupChecking,
    BackupRestoreCanceled,
    BackupRestoreScheduled,
    GuideUpdated,
    NoGuideSourceSwitchedOn,
    GuideDataDeleted,
    GuideDataDeleteFailed,
    ImportsUnavailable,
    GuideChangesSaveFailed,
    FinishCurrentGuideChangesFirst,
    ChangeSaveFailed,
    ListReloadFailed,
    ChannelBlockedByGroup,
    EnterGroupName,
    ScheduledRecordingRemoved,
    OnlyProgramOnNowCanRecord,
    ChooseAvailableChannel,
    RecordingStarted,
    RecordingActionFailed,
    CastLocalBlocked,
    CastConnecting(String),
    CastCopiedFirewallCommand,
    CastEnterFourDigits,
    CastForgetPairingFailed,
    CastError(iptv_core::cast::Error),
    UpdatePreferencesSaveFailed,
    UpdateCopiedInstallCommand,
    UpdateHostMessage(&'static str),
}

/// Spawns local async work bound to the app's UI task owner.
pub(crate) trait TaskPort {
    fn spawn(&self, task: BoxFuture<()>);
}

/// Shows a transient user-facing notice (toast).
pub(crate) trait NoticePort {
    fn notify(&self, notice: StoreNotice);
}

/// Dismisses the on-screen keyboard / IME when text entry ends.
pub(crate) trait KeyboardPort {
    fn dismiss_keyboard(&self);
}

/// Reads plain text from the platform clipboard.
pub(crate) trait ClipboardPort {
    fn read_text(&self) -> BoxFuture<String>;
}

/// Bind a settings prompt to the playlist that was selected. A later
/// approval can follow a reordered row, but never an ID reused by a new source.
pub(crate) fn guard_playlist_action(
    id: SourceId,
    rows: impl Fn() -> Vec<Playlist> + 'static,
    guard: &dyn Fn(Box<dyn FnOnce()>),
    action: impl FnOnce() + 'static,
) -> bool {
    let Some(selected) = rows().into_iter().find(|row| row.id == id) else {
        return false;
    };
    let incarnation = selected.incarnation;
    guard(Box::new(move || {
        if rows()
            .iter()
            .any(|row| row.id == id && row.incarnation == incarnation)
        {
            action();
        }
    }));
    true
}
