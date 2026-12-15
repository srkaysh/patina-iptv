//! VPN import, server switching, DNS, and removal operations for `SettingsStore`.
use std::net::IpAddr;

use crate::host::vpn::{
    self, CachedNode, DEFAULT_DNS, ImportResult, Operation, PendingImport, SecretUrl, Status,
    VpnSummary,
};
use crate::kit::{
    i18n::{tr, trf},
    toast::notify,
};
use iptv_core::vpn::VpnState;
use iptv_runtime::Runtime;
use zeroize::Zeroizing;

pub(crate) async fn inspect_summary(runtime: &Runtime) -> VpnSummary {
    vpn::inspect_summary(runtime).await
}

pub(crate) async fn import_raw(
    runtime: &Runtime,
    raw: Zeroizing<Vec<u8>>,
    url: Option<SecretUrl>,
) -> ImportResult {
    // Phone handoff sends pasted subscription links as raw UTF-8 POST bodies.
    if url.is_none()
        && let Ok(text) = std::str::from_utf8(&raw)
    {
        let trimmed = text.trim();
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            return import_text(runtime, trimmed.to_owned()).await;
        }
    }
    parse_raw_bytes(runtime, raw, url).await
}

async fn parse_raw_bytes(
    runtime: &Runtime,
    raw: Zeroizing<Vec<u8>>,
    url: Option<SecretUrl>,
) -> ImportResult {
    if let Some(protocol) = vpn::protocol(&raw) {
        return ImportResult::Ready(PendingImport::Direct { raw, protocol });
    }
    match vpn::servers_with_stats(runtime, raw).await {
        Some(feed) if !feed.nodes.is_empty() => {
            let skipped = feed.skipped;
            let nodes: Vec<CachedNode> = feed
                .nodes
                .into_iter()
                .filter_map(|s| s.into_cached())
                .collect();
            if nodes.is_empty() {
                return ImportResult::Failed(
                    tr("None of the servers in this link work with Patina yet. Ask your provider for a WireGuard .conf or standard server link, or try another link.").to_owned(),
                );
            }
            ImportResult::Ready(PendingImport::Feed {
                url,
                nodes,
                skipped,
                dns: DEFAULT_DNS,
            })
        }
        Some(feed) if feed.skipped > 0 => {
            let count = feed.skipped.to_string();
            ImportResult::Failed(trf(
                "None of the {count} servers in this link work with Patina yet. Ask your provider for a WireGuard .conf or standard server link, or try another link.",
                &[("count", count.as_str().into())],
            ))
        }
        _ => ImportResult::Failed(
            tr("Could not read a valid VPN link or config. Paste a subscription link, server link, or WireGuard .conf.").to_owned(),
        ),
    }
}

pub(crate) async fn import_text(runtime: &Runtime, text: String) -> ImportResult {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ImportResult::Failed(tr("Paste a VPN link or config first.").to_owned());
    }
    if trimmed.starts_with("https://") {
        let url = SecretUrl(Zeroizing::new(trimmed.to_owned()));
        notify(tr("Downloading server list…"));
        let Some(raw) = vpn::download(runtime, &url).await else {
            return ImportResult::Failed(
                tr("Could not download that VPN link. Check the URL and your connection.")
                    .to_owned(),
            );
        };
        return parse_raw_bytes(runtime, raw, Some(url)).await;
    }
    if trimmed.starts_with("http://") {
        return ImportResult::Failed(tr("VPN subscription links must use HTTPS.").to_owned());
    }
    parse_raw_bytes(runtime, Zeroizing::new(trimmed.as_bytes().to_vec()), None).await
}

pub(crate) async fn paste_clipboard(runtime: &Runtime) -> ImportResult {
    let text = nsh_core::element::clipboard_text().await;
    if text.trim().is_empty() {
        return ImportResult::Failed(tr("Clipboard is empty.").to_owned());
    }
    import_text(runtime, text).await
}

pub(crate) async fn scan_qr(runtime: &Runtime) -> ImportResult {
    use crate::host::qr_scan::PhotoScan;
    match crate::host::qr_scan::take_text_photo().await {
        PhotoScan::Code(text) => import_text(runtime, text).await,
        PhotoScan::Canceled => ImportResult::Canceled,
        PhotoScan::NoCode => ImportResult::Failed(
            tr("No QR code found in the photo. Try again with the QR code centered.").to_owned(),
        ),
        PhotoScan::Denied => ImportResult::Failed(
            tr("Allow camera access for Patina in system settings.").to_owned(),
        ),
        PhotoScan::Failed => {
            ImportResult::Failed(tr("The camera did not work. Try again.").to_owned())
        }
    }
}

pub(crate) async fn import_file(runtime: &Runtime) -> ImportResult {
    let Some(raw) = vpn::pick().await else {
        return ImportResult::Canceled;
    };
    import_raw(runtime, raw, None).await
}

pub(crate) async fn save_pending(
    runtime: &Runtime,
    pending: PendingImport,
    selected: usize,
    turn_on: bool,
    replace: bool,
) -> bool {
    let op = match pending {
        PendingImport::Direct { raw, .. } => {
            if replace {
                Operation::ImportReplace(raw)
            } else {
                Operation::Import(raw)
            }
        }
        PendingImport::Feed {
            url, nodes, dns, ..
        } => {
            let index = selected.min(nodes.len().saturating_sub(1));
            Operation::SaveCached {
                url,
                nodes,
                selected: index,
                dns,
                replace,
            }
        }
    };
    if vpn::operation(runtime, op).await != Some(Status::Saved) {
        notify(tr(
            "VPN profile storage unavailable. Unlock your device key storage and try again.",
        ));
        return false;
    }
    if turn_on {
        let state = set_enabled_with_cast_prompt(runtime, true).await;
        if state == VpnState::Connected || state == VpnState::Connecting {
            notify(tr("Profile saved. Connecting VPN…"));
        }
    } else {
        notify(tr("Profile saved. VPN is off."));
    }
    true
}

pub(crate) async fn select_server(runtime: &Runtime, index: usize) -> bool {
    if vpn::operation(runtime, Operation::SelectServer(index)).await == Some(Status::Saved) {
        if runtime.network().vpn().is_some_and(|v| v.state().enabled()) {
            notify(tr("Switching server…"));
        } else {
            notify(tr("Server updated."));
        }
        true
    } else {
        notify(tr("Could not switch VPN server."));
        false
    }
}

pub(crate) async fn set_dns(runtime: &Runtime, dns: IpAddr) -> bool {
    if vpn::operation(runtime, Operation::SetDns(dns)).await == Some(Status::Saved) {
        notify(tr("DNS server updated."));
        true
    } else {
        notify(tr("Could not update DNS server."));
        false
    }
}

pub(crate) async fn update_servers(runtime: &Runtime) -> bool {
    let state = runtime
        .network()
        .vpn()
        .map_or_else(VpnState::default, |v| v.state());
    if state == VpnState::Blocked {
        notify(tr(
            "VPN is paused. Switch servers or turn off VPN before updating the server list.",
        ));
        return false;
    }
    let summary = inspect_summary(runtime).await;
    let Some(Status::Subscribed(url)) = vpn::operation(runtime, Operation::Inspect).await else {
        notify(tr("No saved subscription link to update."));
        return false;
    };
    notify(tr("Updating server list…"));
    let Some(raw) = vpn::download(runtime, &url).await else {
        notify(tr("Could not download the latest server list."));
        return false;
    };
    match import_raw(runtime, raw, Some(url)).await {
        ImportResult::Ready(PendingImport::Feed {
            url, nodes, dns, ..
        }) => {
            let current_label = summary.server_label.as_deref();
            let selected = current_label
                .and_then(|label| nodes.iter().position(|n| n.label == label))
                .unwrap_or(0);
            let dns = summary.dns.unwrap_or(dns);
            let op = Operation::SaveCached {
                url,
                nodes,
                selected,
                dns,
                replace: true,
            };
            if vpn::operation(runtime, op).await == Some(Status::Saved) {
                notify(tr("Server list updated."));
                true
            } else {
                notify(tr("VPN profile storage unavailable."));
                false
            }
        }
        ImportResult::Failed(msg) => {
            notify(&msg);
            false
        }
        _ => false,
    }
}

pub(crate) async fn remove_profile(runtime: &Runtime) -> bool {
    if runtime.network().vpn().is_some_and(|v| v.state().enabled()) {
        let _ = vpn::set_enabled(runtime, false).await;
    }
    if vpn::operation(runtime, Operation::Delete).await == Some(Status::Empty) {
        notify(tr("VPN profile removed."));
        true
    } else {
        notify(tr("Could not remove VPN profile."));
        false
    }
}

pub(crate) async fn retry(runtime: &Runtime) {
    let _ = vpn::operation(runtime, Operation::Reconnect).await;
}

pub(crate) async fn set_enabled_with_cast_prompt(runtime: &Runtime, enabled: bool) -> VpnState {
    if enabled && runtime.active_cast_ticket().is_some() {
        notify(tr("Stop casting before turning on the VPN."));
        return runtime
            .network()
            .vpn()
            .map_or_else(VpnState::default, |vpn| vpn.state());
    }
    vpn::set_enabled(runtime, enabled).await
}
