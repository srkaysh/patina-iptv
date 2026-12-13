//! Review the selected profile without displaying names, paths or secrets.
use crate::host::vpn::{self, Operation, Status};
use crate::kit::{i18n::tr, toast::notify};
use iptv_runtime::Runtime;

async fn confirm(description: &'static str, action: &'static str) -> bool {
    nsh_base::alert_dialog()
        .title(tr("VPN profile"))
        .description(description)
        .cancel("cancel", tr("Cancel"))
        .action("accept", action)
        .show()
        .await
        .is_ok_and(|answer| answer.action.as_deref() == Some("accept"))
}

pub(super) async fn manage(runtime: &Runtime) {
    if runtime
        .network()
        .vpn()
        .is_some_and(|vpn| vpn.state().enabled())
    {
        notify(tr("Turn off the VPN first."));
        return;
    }
    let op = match vpn::operation(runtime, Operation::Inspect).await {
        Some(Status::Empty) => {
            if !confirm(
                tr("Choose a WireGuard .conf file with a numeric endpoint, DNS and a full tunnel."),
                tr("Choose file…"),
            )
            .await
            {
                return;
            }
            let raw = match vpn::pick().await {
                Ok(Some(raw)) => raw,
                Ok(None) => return,
                Err(()) => {
                    notify(tr("Invalid or unsupported WireGuard profile."));
                    return;
                }
            };
            if !confirm(
                tr("Save this WireGuard profile on this device? The VPN will stay off."),
                tr("Save"),
            )
            .await
            {
                return;
            }
            Operation::Import(raw)
        }
        Some(status) => {
            let note = if status == Status::Saved {
                tr("A WireGuard profile is saved on this device. Delete it?")
            } else {
                tr("The VPN profile could not be unlocked. Delete it anyway?")
            };
            if !confirm(note, tr("Delete")).await {
                return;
            }
            Operation::Delete
        }
        None => {
            notify(tr("VPN profile storage unavailable."));
            return;
        }
    };
    notify(match vpn::operation(runtime, op).await {
        Some(Status::Saved) => tr("WireGuard profile saved. VPN is off."),
        Some(Status::Empty) => tr("VPN profile deleted."),
        _ => tr("VPN profile storage unavailable."),
    });
}
