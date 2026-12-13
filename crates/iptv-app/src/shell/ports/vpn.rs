//! Select a local profile or a single compatible server from a subscription.
use crate::host::vpn::{self, SecretUrl, protocol};
use iptv_runtime::Runtime;
use zeroize::Zeroizing;
async fn choose(
    runtime: &Runtime,
    raw: Zeroizing<Vec<u8>>,
) -> Result<Option<(Zeroizing<Vec<u8>>, &'static str)>, ()> {
    use crate::kit::i18n::tr;

    if let Some(protocol) = protocol(&raw) {
        return Ok(Some((raw, protocol)));
    }

    let feed = vpn::servers(runtime, raw).await.ok_or(())?;
    let mut page = 0;
    const SIZE: usize = 4;
    let node = loop {
        let mut dialog = nsh_base::alert_dialog()
            .action_sheet()
            .title(format!(
                "{} · {}\n{} · {}",
                tr("Servers"),
                feed.nodes.len(),
                tr("Unsupported"),
                feed.skipped
            ))
            .cancel("cancel", tr("Cancel"));
        for (index, node) in feed.nodes.iter().enumerate().skip(page * SIZE).take(SIZE) {
            dialog = dialog.action(
                index.to_string(),
                format!("{} · {} {}", index + 1, node.protocol, node.label),
            );
        }
        if page > 0 {
            dialog = dialog.action("back", tr("Back"));
        }
        if (page + 1) * SIZE < feed.nodes.len() {
            dialog = dialog.action("next", tr("Next"));
        }
        let answer = dialog.show().await.map_err(|_| ())?;
        match answer.action.as_deref() {
            Some("back") if page > 0 => page -= 1,
            Some("next") => page += 1,
            None | Some("cancel") => return Ok(None),
            Some(id) => {
                break feed
                    .nodes
                    .get(id.parse::<usize>().map_err(|_| ())?)
                    .ok_or(())?;
            }
        }
    };
    let reply = nsh_base::alert_dialog()
        .title(tr("VPN profile"))
        .description(tr("Enter a DNS server IP reachable through this proxy."))
        .input(nsh_base::AlertDialogInput::new().required(true))
        .cancel("cancel", tr("Cancel"))
        .action("accept", tr("Continue"))
        .show()
        .await
        .map_err(|_| ())?;
    if reply.action.as_deref() != Some("accept") {
        return Ok(None);
    }
    let dns = reply.value.ok_or(())?.trim().parse().map_err(|_| ())?;
    let profile = node.profile(dns).ok_or(())?;
    let name = protocol(&profile).ok_or(())?;
    Ok(Some((profile, name)))
}

pub(crate) struct Selection {
    pub raw: Zeroizing<Vec<u8>>,
    pub protocol: &'static str,
    pub url: Option<SecretUrl>,
}

pub(crate) async fn select(runtime: &Runtime, saved: Option<SecretUrl>) -> Option<Selection> {
    use crate::kit::{i18n::tr, toast::notify};
    let from_url = if saved.is_some() {
        true
    } else {
        let answer = nsh_base::alert_dialog()
                .title(tr("VPN profile"))
                .description(tr("Choose a WireGuard, Shadowsocks, SOCKS5, HTTP CONNECT, VMess, VLESS or Hysteria 2 .conf file."))
                .cancel("cancel", tr("Cancel"))
                .action("subscribe", tr("VPN subscription"))
                .action("file", tr("Choose file…"))
                .show().await;
        match answer.ok().and_then(|a| a.action).as_deref() {
            Some("file") => false,
            Some("subscribe") => true,
            _ => return None,
        }
    };
    let (result, url) = if from_url {
        let url = match saved {
            Some(url) => url,
            None => {
                let Ok(reply) = nsh_base::alert_dialog()
                    .title(tr("VPN subscription"))
                    .description(tr(
                        "Enter an HTTPS link to a profile or subscription. Refresh is manual.",
                    ))
                    .input(nsh_base::AlertDialogInput::new().required(true))
                    .cancel("cancel", tr("Cancel"))
                    .action("fetch", tr("Continue"))
                    .show()
                    .await
                else {
                    return None;
                };
                if reply.action.as_deref() != Some("fetch") {
                    return None;
                }
                let value = reply.value?;
                SecretUrl(zeroize::Zeroizing::new(value.trim().to_owned()))
            }
        };
        notify(tr("Refreshing…"));
        let Some(raw) = vpn::download(runtime, &url).await else {
            notify(tr("Could not download a valid VPN profile."));
            return None;
        };

        (choose(runtime, raw).await, Some(url))
    } else {
        (choose(runtime, vpn::pick().await?).await, None)
    };
    match result {
        Ok(Some((raw, protocol))) => Some(Selection { raw, protocol, url }),
        Ok(None) => None,
        Err(()) => {
            notify(tr("Invalid or unsupported VPN profile."));
            None
        }
    }
}
