//! Review the selected profile without displaying names, paths or secrets.
use crate::host::vpn::{self, Operation, Status};
use crate::kit::{
    i18n::{tr, trf},
    toast::notify,
};
use iptv_runtime::Runtime;

async fn confirm(description: impl Into<String>, action: &'static str) -> bool {
    nsh_base::alert_dialog()
        .title(tr("VPN profile"))
        .description(description.into())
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
                tr("Choose a WireGuard, Shadowsocks, SOCKS5, HTTP CONNECT, VMess, VLESS or Hysteria 2 .conf file."),
                tr("Choose file…"),
            )
            .await
            {
                return;
            }
            let (raw, protocol) = match vpn::pick().await {
                Ok(Some(raw)) => raw,
                Ok(None) => return,
                Err(()) => {
                    notify(tr("Invalid or unsupported VPN profile."));
                    return;
                }
            };
            if !confirm(
                trf(
                    "Save this {protocol} profile on this device? The VPN will stay off.",
                    &[("protocol", protocol.into())],
                ),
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
                tr("A VPN profile is saved on this device. Delete it?")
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
        Some(Status::Saved) => tr("Profile saved. VPN is off."),
        Some(Status::Empty) => tr("VPN profile deleted."),
        _ => tr("VPN profile storage unavailable."),
    });
}
