//! Select a local profile or a single compatible server for device-to-device sharing.
use crate::host::vpn::{self, DEFAULT_DNS, SecretUrl, protocol};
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
    let profile = node.profile(DEFAULT_DNS).ok_or(())?;
    let name = protocol(&profile).ok_or(())?;
    Ok(Some((profile, name)))
}

pub(crate) struct Selection {
    pub raw: Zeroizing<Vec<u8>>,
    pub protocol: &'static str,
}

pub(crate) async fn select(runtime: &Runtime, saved: Option<SecretUrl>) -> Option<Selection> {
    use crate::kit::{i18n::tr, toast::notify};
    let result = if let Some(url) = saved {
        notify(tr("Refreshing…"));
        let Some(raw) = vpn::download(runtime, &url).await else {
            notify(tr("Could not download a valid VPN profile."));
            return None;
        };
        choose(runtime, raw).await
    } else {
        choose(runtime, vpn::pick().await?).await
    };
    match result {
        Ok(Some((raw, protocol))) => Some(Selection { raw, protocol }),
        Ok(None) => None,
        Err(()) => {
            notify(tr("Invalid or unsupported VPN profile."));
            None
        }
    }
}
