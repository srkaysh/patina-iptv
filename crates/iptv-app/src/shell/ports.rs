//! Live implementations of the shared shell service ports and per-store
//! runtime ports.

pub(crate) mod backup;
pub(crate) mod cast;
pub(crate) mod chooser;
pub(crate) mod custom_groups;
pub(crate) mod epg_sources;
pub(crate) mod favorites_editor;
pub(crate) mod guide_assign;
pub(crate) mod guide_inspect;
pub(crate) mod guide_repair;
pub(crate) mod media;
pub(crate) mod menu;
pub(crate) mod organization;
pub(crate) mod panels;
pub(crate) mod parental;
pub(crate) mod picker;
pub(crate) mod play_bar;
pub(crate) mod playlists;
pub(crate) mod rate_match;
pub(crate) mod recordings;
pub(crate) mod remote_editor;
pub(crate) mod search;
pub(crate) mod settings;
pub(crate) mod updates;
pub(crate) mod vod;
pub(crate) mod vpn;
pub(crate) mod wizard;

use crate::kit::i18n::{tr, trf};
use crate::stores::ports::{
    BoxFuture, ClipboardPort, KeyboardPort, NoticePort, StoreNotice, TaskPort,
};

/// Spawns tasks on the app's UI task owner.
#[derive(Clone, Copy, Default)]
pub(crate) struct LiveTaskPort;

impl TaskPort for LiveTaskPort {
    fn spawn(&self, task: BoxFuture<()>) {
        crate::wiring::tasks::spawn_in_app(task);
    }
}

/// Delivers transient notices through the shared toast overlay.
#[derive(Clone, Copy, Default)]
pub(crate) struct LiveNoticePort;

impl NoticePort for LiveNoticePort {
    fn notify(&self, notice: StoreNotice) {
        let message = match notice {
            StoreNotice::NoPlaylistOnScreen => tr("No playlist on screen"),
            StoreNotice::NoGuideDataStored => {
                tr("No guide data is stored yet: update the guide first")
            }
            StoreNotice::GuideDataChanged => tr("Guide data changed"),
            StoreNotice::GuideDataDownloading => tr("Saved; the guide is downloading to show it"),
            StoreNotice::GuideDataLater => tr("Saved; it shows after the next guide update"),
            StoreNotice::GuideDataSaveFailed => tr("The choice could not be saved"),
            StoreNotice::ParentalUnavailable => tr("Parental settings are unavailable"),
            StoreNotice::ParentalUnlockSettingsFirst => tr("Unlock parental settings first"),
            StoreNotice::ParentalBlocked => tr("Content blocked"),
            StoreNotice::ParentalUnblocked => tr("Content unblocked"),
            StoreNotice::ParentalBlockFailed => tr("Could not change parental protection"),
            StoreNotice::ParentalLocked => tr("Parental controls locked"),
            StoreNotice::RecentChannelChangesSaveFailed => {
                tr("Recent channel changes could not be saved; try again")
            }
            StoreNotice::SearchHistoryClearFailed => {
                tr("Could not clear recent searches. Try again.")
            }
            StoreNotice::BackupWriting => tr("Writing backup…"),
            StoreNotice::BackupSaved => tr("Backup saved"),
            StoreNotice::BackupCanceled => tr("Backup canceled"),
            StoreNotice::BackupChecking => tr("Checking backup…"),
            StoreNotice::BackupRestoreCanceled => tr("Scheduled restore canceled"),
            StoreNotice::BackupRestoreScheduled => {
                tr("Restore scheduled. Close and reopen Patina to apply it")
            }
            StoreNotice::GuideUpdated => tr("Guide updated"),
            StoreNotice::NoGuideSourceSwitchedOn => tr("No guide source is switched on"),
            StoreNotice::GuideDataDeleted => tr("Guide data deleted"),
            StoreNotice::GuideDataDeleteFailed => tr("The guide data could not be deleted"),
            StoreNotice::ImportsUnavailable => tr("This device cannot import playlists yet."),
            StoreNotice::GuideChangesSaveFailed => tr("Guide changes could not be saved"),
            StoreNotice::FinishCurrentGuideChangesFirst => {
                tr("Finish the current guide changes first")
            }
            StoreNotice::ChangeSaveFailed => {
                tr("The change could not be saved. Reopen the list and try again.")
            }
            StoreNotice::ListReloadFailed => {
                tr("The list could not be reloaded. Reopen it and try again.")
            }
            StoreNotice::ChannelBlockedByGroup => tr("This channel is blocked by a group."),
            StoreNotice::EnterGroupName => tr("Enter a group name."),
            StoreNotice::ScheduledRecordingRemoved => {
                tr("Scheduled recording was removed. Open Recordings to see what was canceled.")
            }
            StoreNotice::OnlyProgramOnNowCanRecord => tr("Only a program on now can be recorded"),
            StoreNotice::ChooseAvailableChannel => tr("Choose an available channel"),
            StoreNotice::RecordingStarted => tr("Recording started"),
            StoreNotice::RecordingActionFailed => tr("Recording action failed"),
            StoreNotice::CastLocalBlocked => tr("Stop casting before starting local playback."),
            StoreNotice::CastConnecting(name) => {
                crate::kit::toast::notify(&trf(
                    "Connecting to {name}…",
                    &[("name", name.as_str().into())],
                ));
                return;
            }
            StoreNotice::CastCopiedFirewallCommand => tr("Copied firewall command."),
            StoreNotice::CastEnterFourDigits => tr("Enter the four digits shown on the receiver."),
            StoreNotice::CastForgetPairingFailed => tr("Could not forget the AirPlay pairing."),
            StoreNotice::CastError(error) => {
                notify_cast_error(error);
                return;
            }
            StoreNotice::UpdatePreferencesSaveFailed => {
                tr("Could not save update preferences. Try again.")
            }
            StoreNotice::UpdateCopiedInstallCommand => tr("Copied install command."),
            StoreNotice::UpdateHostMessage(key) => tr(key),
        };
        crate::kit::toast::notify(message);
    }
}

fn notify_cast_error(error: iptv_core::cast::Error) {
    use iptv_core::cast::Error;
    log::debug!("cast operation result: {error:?}");
    match error {
        Error::Cancelled => {}
        Error::NoRequest { relay_port } => crate::kit::toast::notify(&trf(
            "The TV did not request the stream. Allow TCP port {port} from the TV in your firewall and check Wi-Fi client isolation.",
            &[("port", relay_port.into())],
        )),
        Error::AirPlayTiming { port } => crate::kit::toast::notify(&trf(
            "AirPlay timing did not arrive. Allow UDP port {port} from the receiver.",
            &[("port", port.into())],
        )),
        Error::AirPlayTimingSocket { port: Some(port) } => crate::kit::toast::notify(&trf(
            "AirPlay UDP timing failed on port {port}.",
            &[("port", port.into())],
        )),
        Error::AirPlayTimingSocket { port: None } => {
            crate::kit::toast::notify(tr("Could not start AirPlay UDP timing."))
        }
        Error::AirPlayRelayAddress => {
            crate::kit::toast::notify(tr("Patina cannot relay through a link-local IPv6 address."))
        }
        Error::InvalidAirPlayTimingPort => {
            crate::kit::toast::notify(tr("Choose an AirPlay UDP timing port from 1 to 65535."))
        }
        Error::PairingRejected => crate::kit::toast::notify(tr(
            "AirPlay pairing was denied or the code expired. Try again.",
        )),
        Error::PairingStorage => {
            crate::kit::toast::notify(tr("Could not access the AirPlay pairing."))
        }
        Error::PairingInvalid => {
            crate::kit::toast::notify(tr("The saved AirPlay pairing is invalid."))
        }
        Error::PairingIdentityChanged => {
            crate::kit::toast::notify(tr("The AirPlay receiver identity changed."))
        }
        Error::Unavailable | Error::Refused | Error::Unknown => {
            crate::kit::toast::notify(tr("Could not start playback on the selected device."))
        }
        Error::Busy => crate::kit::toast::notify(tr("No provider connection is available.")),
        Error::Denied => crate::kit::toast::notify(tr("Playback is no longer authorized.")),
        Error::Unsupported => crate::kit::toast::notify(tr("This channel cannot be cast.")),
        Error::StopUnconfirmed | Error::ProviderStopUnconfirmed => {
            crate::kit::toast::notify(tr("Could not confirm that the TV stopped playback."))
        }
    }
}

/// Dismisses the platform keyboard / IME.
#[derive(Clone, Copy, Default)]
pub(crate) struct LiveKeyboardPort;

impl KeyboardPort for LiveKeyboardPort {
    fn dismiss_keyboard(&self) {
        crate::kit::input::dismiss_keyboard();
    }
}

/// Reads plain text from the platform clipboard.
#[derive(Clone, Copy, Default)]
pub(crate) struct LiveClipboardPort;

impl ClipboardPort for LiveClipboardPort {
    fn read_text(&self) -> BoxFuture<String> {
        Box::pin(nsh_core::prelude::clipboard_text())
    }
}
