//! Review the selected profile without displaying names, paths or secrets.
use crate::host::vpn::{self, Operation, SecretUrl, Status};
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
        Some(Status::Empty) => return save_selection(runtime, None).await,
        Some(Status::Subscribed(url)) => {
            let answer = nsh_base::alert_dialog()
                .title(tr("VPN subscription"))
                .description(tr(
                    "Refresh the profile from its saved HTTPS link or delete both.",
                ))
                .cancel("cancel", tr("Cancel"))
                .action("refresh", tr("Refresh now"))
                .action("delete", tr("Delete"))
                .show()
                .await;
            match answer.ok().and_then(|a| a.action).as_deref() {
                Some("refresh") => return save_selection(runtime, Some(url)).await,
                Some("delete")
                    if confirm(
                        tr("A VPN profile is saved on this device. Delete it?"),
                        tr("Delete"),
                    )
                    .await =>
                {
                    Operation::Delete
                }
                _ => return,
            }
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

async fn save_selection(runtime: &Runtime, saved: Option<SecretUrl>) {
    let replace = saved.is_some();
    let Some(crate::shell::ports::vpn::Selection { raw, protocol, url }) =
        crate::shell::ports::vpn::select(runtime, saved).await
    else {
        return;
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
    let op = match url {
        Some(url) => Operation::Subscribe { url, raw, replace },
        None => Operation::Import(raw),
    };
    notify(
        if vpn::operation(runtime, op).await == Some(Status::Saved) {
            tr("Profile saved. VPN is off.")
        } else {
            tr("VPN profile storage unavailable.")
        },
    );
}
