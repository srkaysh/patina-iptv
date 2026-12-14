//! Platform-neutral entry point for the profile dialog.
use iptv_runtime::Runtime;
use zeroize::Zeroizing;

pub(crate) const PROFILE_SHARING: bool = cfg!(any(target_os = "android", target_os = "linux"));

pub(crate) enum Operation {
    Inspect,
    Import(Zeroizing<Vec<u8>>),
    #[cfg(any(target_os = "android", target_os = "linux"))]
    Reserved(super::credential_key::vpn::Reservation),
    Subscribe {
        url: SecretUrl,
        raw: Zeroizing<Vec<u8>>,
        replace: bool,
    },
    Delete,
}

// Hosts without profile storage expose the same dialog contract but return None.
#[cfg_attr(
    not(any(target_os = "android", target_os = "linux")),
    expect(dead_code)
)]
#[derive(PartialEq, Eq, Debug)]
pub(crate) enum Status {
    Empty,
    Saved,
    Subscribed(SecretUrl),
    Unreadable,
}

/// Reserve the receiving device's profile slot before changing its library.
/// Dropping the returned operation cancels the reservation without storing a key.
pub(crate) async fn reserve_import(
    runtime: &Runtime,
    raw: Zeroizing<Vec<u8>>,
) -> Option<Operation> {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        if !allowed(runtime, false) {
            return None;
        }
        profile_task(runtime, move |dir| {
            super::credential_key::vpn::reserve(dir, raw)
        })
        .await
        .map(Operation::Reserved)
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        let _ = (runtime, raw);
        None
    }
}

#[cfg(any(target_os = "android", target_os = "linux"))]
async fn profile_task<T: Send + 'static>(
    runtime: &Runtime,
    task: impl FnOnce(&std::path::Path) -> Result<T, super::credential_key::vpn::Unavailable>
    + Send
    + 'static,
) -> Option<T> {
    let dir = runtime.data_dir().to_owned();
    runtime
        .spawn_network(async move {
            tokio::task::spawn_blocking(move || task(&dir))
                .await
                .ok()?
                .ok()
        })
        .await
        .ok()
        .flatten()
}

fn allowed(runtime: &Runtime, recovery: bool) -> bool {
    let writable = match runtime.check_setting_write("general.vpn_profile") {
        Ok(()) => true,
        Err(iptv_runtime::model::SaveError::Storage(_)) => recovery,
        Err(_) => false,
    };
    writable
        && !runtime
            .network()
            .vpn()
            .is_some_and(|vpn| vpn.state().enabled())
}

pub(crate) async fn operation(runtime: &Runtime, op: Operation) -> Option<Status> {
    if !allowed(
        runtime,
        matches!(op, Operation::Delete | Operation::Inspect),
    ) {
        return None;
    }
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        profile_task(runtime, move |dir| super::credential_key::vpn::run(dir, op)).await
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        match op {
            Operation::Import(raw) => drop(raw),
            Operation::Subscribe { url, raw, replace } => drop((url, raw, replace)),
            Operation::Delete | Operation::Inspect => {}
        }
        None
    }
}

use iptv_core::vpn::VpnState;
pub(crate) async fn set_enabled(runtime: &Runtime, enabled: bool) -> VpnState {
    if runtime
        .check_setting_write("general.vpn")
        .is_err_and(|err| enabled || !matches!(err, iptv_runtime::model::SaveError::Storage(_)))
    {
        return VpnState::Unavailable;
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let activation = enabled
            .then(super::credential_key::vpn::control::activating)
            .flatten();
        if enabled {
            runtime.next_cast_intent();
            runtime.leave_sync();
        }
        let network = runtime.network();
        runtime
            .spawn_network(async move {
                tokio::task::spawn_blocking(move || {
                    let _activation = activation;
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

pub(crate) fn shareable(raw: &[u8]) -> Option<String> {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        iptv_net::vpn_profile::Profile::shareable(raw)
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        let _ = raw;
        None
    }
}

pub(crate) fn protocol(raw: &[u8]) -> Option<&'static str> {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        Some(iptv_net::vpn_profile::Profile::parse(raw).ok()?.protocol())
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        let _ = raw;
        None
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct SecretUrl(pub Zeroizing<String>);

impl std::fmt::Debug for SecretUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

#[cfg(any(target_os = "android", target_os = "linux"))]
pub(crate) async fn download(runtime: &Runtime, url: &SecretUrl) -> Option<Zeroizing<Vec<u8>>> {
    use iptv_import::Fetch;
    use iptv_net::{subscription::MAX_FEED, vpn_profile::subscription_url};
    use iptv_providers::HttpRequest;
    if !subscription_url(&url.0) || runtime.check_setting_write("general.vpn_profile").is_err() {
        return None;
    }
    let network = runtime.network();
    let mut request = HttpRequest::get(url.0.as_str());
    request.public_only = true;
    request.same_origin_only = true;
    runtime
        .spawn_network(async move {
            let config = iptv_runtime::network::NetworkConfig {
                max_redirects: 0,
                max_streamed_bytes: MAX_FEED as u64,
                max_buffered_bytes: MAX_FEED,
                allow_files: false,
                request_timeout: std::time::Duration::from_secs(15),
                ..Default::default()
            };
            let response = network.client(&config).ok()?.fetch(request).await.ok()?;
            let raw = Zeroizing::new(response.body);
            (response.status == 200).then_some(raw)
        })
        .await
        .ok()
        .flatten()
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
pub(crate) async fn download(_: &Runtime, _: &SecretUrl) -> Option<Zeroizing<Vec<u8>>> {
    None
}

pub(crate) struct Servers {
    pub nodes: Vec<Server>,
    pub skipped: usize,
}

pub(crate) struct Server {
    pub label: String,
    pub protocol: &'static str,
    #[cfg(any(target_os = "android", target_os = "linux"))]
    node: iptv_net::subscription::Node,
}

impl Server {
    pub fn profile(&self, dns: std::net::IpAddr) -> Option<Zeroizing<Vec<u8>>> {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        {
            self.node.profile(dns)
        }
        #[cfg(not(any(target_os = "android", target_os = "linux")))]
        {
            let _ = dns;
            None
        }
    }
}

pub(crate) async fn servers(runtime: &Runtime, raw: Zeroizing<Vec<u8>>) -> Option<Servers> {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        let feed = runtime
            .spawn_network(async move {
                tokio::task::spawn_blocking(move || iptv_net::subscription::Feed::parse(&raw))
                    .await
                    .ok()
                    .flatten()
            })
            .await
            .ok()
            .flatten()?;
        Some(Servers {
            skipped: feed.skipped,
            nodes: feed
                .nodes
                .into_iter()
                .map(|node| Server {
                    label: node.label.clone(),
                    protocol: node.protocol,
                    node,
                })
                .collect(),
        })
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        let _ = (runtime, raw);
        None
    }
}

pub(crate) async fn pick() -> Option<Zeroizing<Vec<u8>>> {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        use iptv_net::subscription::MAX_FEED;
        let request = nsh_core::picker::FilePickRequest::new(false, 1).max_size(MAX_FEED as u64);
        let files = nsh_core::element::pick_files(request).await;
        Some(Zeroizing::new(files.first()?.data.bytes().to_vec()))
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        None
    }
}
