//! Setup attachments are chosen for a single outgoing transfer. Never read a
//! saved profile or put a credential in an advertised code or the library.
use std::rc::Rc;

use iptv_runtime::Runtime;
use iptv_settings::keys;
use iptv_sync::{DeviceSetup, GuideChoices, SyncCounts, SyncTicket, TicketPurpose};
use zeroize::Zeroizing;

use super::{
    BoxFuture, CameraKind, DeviceSyncPort, Extras, FormFactor, LiveDeviceSyncPort, PhotoScan,
    Platform, SetupTarget, SyncRole, SyncScope, SyncStatus, device_name,
};
use crate::host::qr_scan;
use crate::host::vpn::{self, Operation, Status};
use crate::kit::{
    i18n::{tr, trf},
    toast::notify,
};
use nsh_core::prelude::*;

async fn approve(description: String) -> bool {
    nsh_base::alert_dialog()
        .title(tr("Library setup"))
        .description(description)
        .cancel("cancel", tr("Cancel"))
        .action("accept", tr("Continue"))
        .show()
        .await
        .is_ok_and(|result| result.action.as_deref() == Some("accept"))
}

fn send(runtime: Rc<Runtime>, target: SetupTarget, extras: Extras) -> BoxFuture<()> {
    runtime.cancel_sync();
    let generation = runtime.sync_generation();

    Box::pin(async move {
        let receiver = match &target {
            SetupTarget::Nearby { name, .. } => name.clone(),
            SetupTarget::Ticket(code) => {
                let Ok(ticket) = SyncTicket::decode(code) else {
                    notify(tr(
                        "That is not a Patina code. Copy it again on the other device.",
                    ));
                    return;
                };
                if ticket.purpose != TicketPurpose::Receive {
                    notify(tr(
                        "On the other device, open Patina and choose Import from another device.",
                    ));
                    return;
                }
                ticket.device_name.clone()
            }
        };
        let mut setup = DeviceSetup {
            guide: extras.guide.then(|| GuideChoices {
                favorites: runtime.setting_flag(keys::SHOW_FAVORITES),
                recent: runtime.setting_flag(keys::SHOW_RECENT),
                all_channels: runtime.setting_flag(keys::SHOW_ALL_CHANNELS),
            }),
            profile: None,
        };
        if extras.profile {
            // Transfer only the chosen node. The update link stays with the sender.
            let Some(crate::shell::ports::vpn::Selection {
                raw: bytes,
                protocol,
                ..
            }) = crate::shell::ports::vpn::select(&runtime, None).await
            else {
                return;
            };
            if generation != runtime.sync_generation()
                || !approve(trf(
                    "Send this {protocol} profile and its credentials to {device}?",
                    &[
                        ("protocol", protocol.into()),
                        ("device", receiver.as_str().into()),
                    ],
                ))
                .await
            {
                return;
            }
            let Some(raw) = vpn::shareable(&bytes) else {
                return;
            };
            setup.profile = Some(raw);
        }
        if generation == runtime.sync_generation() {
            match target {
                SetupTarget::Ticket(code) => runtime.send_setup(&code, device_name(), Some(setup)),
                SetupTarget::Nearby { id, number, .. } => {
                    runtime.send_setup_to_device(&id, number, device_name(), Some(setup))
                }
            }
        }
    })
}

fn receive(runtime: &Rc<Runtime>) {
    let owner = Rc::downgrade(runtime);
    runtime.receive_setup(
        device_name(),
        Some(Box::new(move |setup, counts| {
            Box::pin(async move {
                let Some(runtime) = owner.upgrade() else {
                    return Err(super::SyncFailure::LibrarySaveFailed);
                };
                review(&runtime, setup, counts).await
            })
        })),
    );
}

async fn review(
    runtime: &Rc<Runtime>,
    mut setup: DeviceSetup,
    counts: SyncCounts,
) -> Result<BoxFuture<Result<(), super::SyncFailure>>, super::SyncFailure> {
    let generation = runtime.sync_generation();
    let mut lines = Vec::new();
    if !counts.is_empty() {
        for (label, count) in [
            (tr("Playlists"), counts.playlists),
            (tr("Favorites"), counts.favorites),
            (tr("Watch history"), counts.history),
        ] {
            if count > 0 {
                lines.push(format!("{label} · {count}"));
            }
        }
    }
    if let Some(guide) = setup.guide {
        lines.push(tr("Guide settings").to_owned());
        for (label, enabled) in [
            (tr("Favorites"), guide.favorites),
            (tr("Recent channels"), guide.recent),
            (tr("All channels"), guide.all_channels),
        ] {
            lines.push(format!(
                "{label} · {}",
                if enabled { tr("On") } else { tr("Off") }
            ));
        }
    }
    if let Some(raw) = &setup.profile {
        let Some(protocol) = vpn::protocol(raw.as_bytes()) else {
            notify(tr("Invalid or unsupported VPN profile."));
            return Err(super::SyncFailure::LibrarySaveFailed);
        };
        match vpn::operation(runtime, Operation::Inspect).await {
            Some(Status::Empty) => {}
            Some(_) => {
                notify(tr("Delete the existing VPN profile first."));
                return Err(super::SyncFailure::LibrarySaveFailed);
            }
            None => {
                notify(tr("VPN profile storage unavailable."));
                return Err(super::SyncFailure::LibrarySaveFailed);
            }
        }
        lines.push(trf(
            "Save this {protocol} profile on this device? The VPN will stay off.",
            &[("protocol", protocol.into())],
        ));
        if counts.playlists > 0 {
            lines.push(tr("Playlists may refresh before you turn on the VPN.").to_owned());
        }
    }
    if generation != runtime.sync_generation()
        || !approve(lines.join("\n")).await
        || generation != runtime.sync_generation()
    {
        return Err(super::SyncFailure::Declined);
    }
    let runtime = Rc::downgrade(runtime);
    Ok(Box::pin(async move {
        let runtime = runtime
            .upgrade()
            .ok_or(super::SyncFailure::LibrarySaveFailed)?;
        if let Some(guide) = setup.guide
            && !runtime.apply_guide_choices(guide, generation).await
        {
            return Err(super::SyncFailure::LibrarySaveFailed);
        }
        // Store credentials last so a failed library or guide write never
        // leaves a new VPN key behind on the receiving device.
        if let Some(raw) = setup.profile.take() {
            if generation != runtime.sync_generation()
                || vpn::operation(
                    &runtime,
                    Operation::Import(Zeroizing::new(raw.into_bytes())),
                )
                .await
                    != Some(Status::Saved)
            {
                notify(tr("VPN profile storage unavailable."));
                return Err(super::SyncFailure::LibrarySaveFailed);
            }
            notify(tr("Profile saved. VPN is off."));
        }
        Ok(())
    }))
}

impl DeviceSyncPort for LiveDeviceSyncPort {
    fn current_status(&self) -> SyncStatus {
        self.runtime.sync_status()
    }

    fn set_scope(&self, scope: SyncScope) {
        self.runtime.set_sync_scope(scope);
    }

    fn show_code(&self, role: SyncRole) {
        match role {
            SyncRole::Share => self.runtime.share_library(device_name()),
            SyncRole::Import => receive(&self.runtime),
        }
    }

    fn answer(&self, id: u64, approve: bool) {
        self.runtime.answer_sync_request(id, approve);
    }

    fn find_devices(&self, role: SyncRole) {
        self.runtime.find_sync_devices(match role {
            SyncRole::Share => TicketPurpose::Receive,
            SyncRole::Import => TicketPurpose::Share,
        });
    }

    fn send_setup(&self, target: SetupTarget, extras: Extras) {
        self.spawn(send(Rc::clone(&self.runtime), target, extras));
    }

    fn use_code(&self, role: SyncRole, code: &str) {
        match role {
            SyncRole::Share => self.runtime.send_with_code(code, device_name()),
            SyncRole::Import => self.runtime.import_with_code(code, device_name()),
        }
    }

    fn connect(&self, id: &str, number: Option<String>) {
        match number {
            Some(number) => self.runtime.send_to_device(id, number, device_name()),
            None => self.runtime.import_from_device(id, device_name()),
        }
    }

    fn cancel(&self) {
        self.runtime.cancel_sync();
    }

    fn leave(&self) {
        self.runtime.leave_sync();
    }

    fn has_text(&self) -> bool {
        crate::wiring::device::host().form_factor != FormFactor::Tv
    }

    fn camera(&self) -> BoxFuture<CameraKind> {
        let host = crate::wiring::device::host();
        Box::pin(async move {
            match (host.platform, host.form_factor) {
                (_, FormFactor::Tv) => CameraKind::None,
                (Platform::Ipad, _) if qr_scan::photo_available().await => CameraKind::Photo,
                (Platform::Ipad, _) => CameraKind::None,
                (Platform::Android, _) | (_, FormFactor::Phone | FormFactor::Tablet) => {
                    CameraKind::Viewfinder
                }
                _ => CameraKind::None,
            }
        })
    }

    fn take_photo(&self) -> BoxFuture<PhotoScan> {
        Box::pin(qr_scan::take_photo())
    }

    fn can_share_text(&self) -> BoxFuture<bool> {
        Box::pin(qr_scan::share_available())
    }

    fn share_text(&self, text: String) -> BoxFuture<bool> {
        let title = tr("Patina library code").to_owned();
        Box::pin(qr_scan::share_text(title, text))
    }

    fn copy_text(&self, text: String) -> BoxFuture<bool> {
        Box::pin(async move {
            !matches!(
                set_clipboard_text(text).await,
                nsh_core::element::ClipboardWrite::Failed
            )
        })
    }

    fn copied_text(&self) -> BoxFuture<String> {
        Box::pin(clipboard_text())
    }

    fn spawn(&self, task: BoxFuture<()>) {
        drop(spawn(task));
    }
}
