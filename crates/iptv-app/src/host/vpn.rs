//! Platform-neutral entry point for the profile dialog.
use iptv_runtime::Runtime;
use zeroize::Zeroizing;

pub(crate) enum Operation {
    Inspect,
    Import(Zeroizing<Vec<u8>>),
    Delete,
}

// Hosts without profile storage expose the same dialog contract but return None.
#[cfg_attr(
    not(any(target_os = "android", target_os = "linux")),
    expect(dead_code)
)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Status {
    Empty,
    Saved,
    Unreadable,
}

pub(crate) async fn operation(runtime: &Runtime, op: Operation) -> Option<Status> {
    if runtime.check_setting_write("general.vpn_profile").is_err()
        || runtime
            .network()
            .vpn()
            .is_some_and(|vpn| vpn.state().enabled())
    {
        return None;
    }
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        let dir = runtime.data_dir().to_owned();
        runtime
            .spawn_network(async move {
                tokio::task::spawn_blocking(move || super::credential_key::vpn::run(&dir, op))
                    .await
                    .ok()?
                    .ok()
            })
            .await
            .ok()
            .flatten()
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        if let Operation::Import(raw) = op {
            drop(raw);
        }
        None
    }
}

pub(crate) async fn pick() -> Result<Option<(Zeroizing<Vec<u8>>, &'static str)>, ()> {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        use iptv_net::vpn_profile::{MAX_BYTES, Profile};
        let request = nsh_core::picker::FilePickRequest::new(false, 1).max_size(MAX_BYTES as u64);
        let files = nsh_core::element::pick_files(request).await;
        let Some(file) = files.first() else {
            return Ok(None);
        };
        let protocol = Profile::parse(file.data.bytes())
            .map_err(|_| ())?
            .protocol();
        Ok(Some((Zeroizing::new(file.data.bytes().to_vec()), protocol)))
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    Ok(None)
}

use iptv_core::vpn::VpnState;
pub(crate) async fn set_enabled(runtime: &Runtime, enabled: bool) -> VpnState {
    if runtime.check_setting_write("general.vpn").is_err() {
        return VpnState::Unavailable;
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if enabled {
            runtime.next_cast_intent();
            runtime.leave_sync();
        }
        let network = runtime.network();
        runtime
            .spawn_network(async move {
                tokio::task::spawn_blocking(move || {
                    network
                        .vpn()
                        .map_or_else(VpnState::default, |vpn| vpn.set_enabled(enabled))
                })
                .await
                .unwrap_or_default()
            })
            .await
            .unwrap_or_default()
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = enabled;
        VpnState::Unavailable
    }
}

pub(crate) fn changes() -> Option<tokio::sync::watch::Receiver<VpnState>> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        super::credential_key::vpn::control::changes()
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        None
    }
}
