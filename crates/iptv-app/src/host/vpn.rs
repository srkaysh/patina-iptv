//! Platform-neutral entry point for the profile dialog.
use iptv_runtime::Runtime;
use std::net::IpAddr;
use zeroize::Zeroizing;

pub(crate) const PROFILE_SHARING: bool = cfg!(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
));
pub(crate) const DEFAULT_DNS: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(1, 1, 1, 1));

/// Non-secret metadata for rendering `Settings → VPN` and server selection.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct VpnSummary {
    pub has_profile: bool,
    pub unreadable: bool,
    pub keyring_unavailable: bool,
    pub protocol: Option<&'static str>,
    pub server_label: Option<String>,
    pub dns: Option<IpAddr>,
    pub dns_from_config: bool,
    pub has_subscription: bool,
    pub servers: Vec<(String, &'static str)>,
    pub selected_server: Option<usize>,
}

pub(crate) struct CachedNode {
    pub label: String,
    pub protocol: &'static str,
    #[cfg_attr(
        not(any(
            target_os = "android",
            target_os = "linux",
            target_os = "macos",
            windows
        )),
        expect(dead_code)
    )]
    pub body: Zeroizing<String>,
}

/// A validated VPN import waiting for server selection and save confirmation.
pub(crate) enum PendingImport {
    Direct {
        raw: Zeroizing<Vec<u8>>,
        protocol: &'static str,
    },
    Feed {
        url: Option<SecretUrl>,
        nodes: Vec<CachedNode>,
        skipped: usize,
        dns: IpAddr,
    },
}

impl PendingImport {
    pub(crate) fn servers(&self) -> Vec<(String, &'static str)> {
        match self {
            Self::Direct { protocol, .. } => vec![((*protocol).to_owned(), *protocol)],
            Self::Feed { nodes, .. } => nodes
                .iter()
                .map(|n| (n.label.clone(), n.protocol))
                .collect(),
        }
    }

    pub(crate) fn skipped(&self) -> usize {
        match self {
            Self::Direct { .. } => 0,
            Self::Feed { skipped, .. } => *skipped,
        }
    }
}

pub(crate) enum ImportResult {
    Ready(PendingImport),
    Canceled,
    Failed(String),
}

pub(crate) enum VpnCommand {
    InspectSummary,
    SetEnabled(bool),
    ImportText(String),
    ImportRaw(Zeroizing<Vec<u8>>),
    PasteClipboard,
    ScanQr,
    ImportFile,
    SavePending {
        pending: PendingImport,
        selected: usize,
        turn_on: bool,
        replace: bool,
    },
    SelectServer(usize),
    UpdateServers,
    SetDns(IpAddr),
    RemoveProfile,
    Retry,
    StartPhoneHandoff,
}

pub(crate) enum VpnReply {
    Summary(VpnSummary),
    State(VpnState),
    Import(ImportResult),
    Ok(bool),
    Handoff(Option<crate::host::vpn_handoff::HandoffSession>),
    Done,
}

pub(crate) enum Operation {
    Inspect,
    Import(Zeroizing<Vec<u8>>),
    ImportReplace(Zeroizing<Vec<u8>>),
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    Reserved(super::credential_key::vpn::Reservation),
    SaveCached {
        url: Option<SecretUrl>,
        nodes: Vec<CachedNode>,
        selected: usize,
        dns: IpAddr,
        replace: bool,
    },
    SelectServer(usize),
    SetDns(IpAddr),
    Reconnect,
    Delete,
}

// Hosts without profile storage expose the same dialog contract but return None.
#[cfg_attr(
    not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )),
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
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    {
        if !allowed(runtime, false, false) {
            return None;
        }
        profile_task(runtime, move |dir| {
            super::credential_key::vpn::reserve(dir, raw)
        })
        .await
        .map(Operation::Reserved)
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )))]
    {
        let _ = (runtime, raw);
        None
    }
}

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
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

fn allowed(runtime: &Runtime, recovery: bool, allow_while_enabled: bool) -> bool {
    let writable = match runtime.check_setting_write("general.vpn_profile") {
        Ok(()) => true,
        Err(iptv_runtime::model::SaveError::Storage(_)) => recovery,
        Err(_) => false,
    };
    writable
        && (allow_while_enabled
            || !runtime
                .network()
                .vpn()
                .is_some_and(|vpn| vpn.state().enabled()))
}

pub(crate) async fn inspect_summary(runtime: &Runtime) -> VpnSummary {
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    {
        profile_task(runtime, super::credential_key::vpn::summary)
            .await
            .unwrap_or_else(|| VpnSummary {
                keyring_unavailable: true,
                ..Default::default()
            })
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )))]
    {
        let _ = runtime;
        VpnSummary::default()
    }
}

pub(crate) async fn operation(runtime: &Runtime, op: Operation) -> Option<Status> {
    let allow_while_enabled = matches!(
        op,
        Operation::Inspect
            | Operation::SelectServer(_)
            | Operation::SetDns(_)
            | Operation::Reconnect
            | Operation::SaveCached { replace: true, .. }
            | Operation::ImportReplace(_)
    );
    if !allowed(
        runtime,
        matches!(op, Operation::Delete | Operation::Inspect),
        allow_while_enabled,
    ) {
        return None;
    }
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    {
        profile_task(runtime, move |dir| super::credential_key::vpn::run(dir, op)).await
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )))]
    {
        match op {
            Operation::Import(raw) | Operation::ImportReplace(raw) => drop(raw),
            Operation::SaveCached {
                url,
                nodes,
                selected,
                dns,
                replace,
            } => drop((url, nodes, selected, dns, replace)),
            Operation::SelectServer(index) => {
                let _ = index;
            }
            Operation::SetDns(dns) => {
                let _ = dns;
            }
            Operation::Reconnect | Operation::Delete | Operation::Inspect => {}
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
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        windows
    ))]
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
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        windows
    )))]
    {
        let _ = enabled;
        VpnState::Unavailable
    }
}

pub(crate) fn changes() -> Option<tokio::sync::watch::Receiver<VpnState>> {
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        windows
    ))]
    {
        super::credential_key::vpn::control::changes()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        windows
    )))]
    {
        None
    }
}

pub(crate) fn shareable(raw: &[u8]) -> Option<String> {
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    {
        iptv_net::vpn_profile::Profile::shareable(raw)
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )))]
    {
        let _ = raw;
        None
    }
}

pub(crate) fn protocol(raw: &[u8]) -> Option<&'static str> {
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    {
        Some(iptv_net::vpn_profile::Profile::parse(raw).ok()?.protocol())
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )))]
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

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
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

#[cfg(not(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
)))]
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
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    node: iptv_net::subscription::Node,
}

impl Server {
    pub fn profile(&self, dns: std::net::IpAddr) -> Option<Zeroizing<Vec<u8>>> {
        #[cfg(any(
            target_os = "android",
            target_os = "linux",
            target_os = "macos",
            windows
        ))]
        {
            self.node.profile(dns)
        }
        #[cfg(not(any(
            target_os = "android",
            target_os = "linux",
            target_os = "macos",
            windows
        )))]
        {
            let _ = dns;
            None
        }
    }

    pub fn into_cached(self) -> Option<CachedNode> {
        #[cfg(any(
            target_os = "android",
            target_os = "linux",
            target_os = "macos",
            windows
        ))]
        {
            Some(CachedNode {
                label: self.label,
                protocol: self.protocol,
                body: Zeroizing::new(self.node.cached_body().to_owned()),
            })
        }
        #[cfg(not(any(
            target_os = "android",
            target_os = "linux",
            target_os = "macos",
            windows
        )))]
        {
            None
        }
    }
}

pub(crate) async fn servers_with_stats(
    runtime: &Runtime,
    raw: Zeroizing<Vec<u8>>,
) -> Option<Servers> {
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    {
        let feed = runtime
            .spawn_network(async move {
                tokio::task::spawn_blocking(move || {
                    iptv_net::subscription::Feed::parse_with_stats(&raw)
                })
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
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )))]
    {
        let _ = (runtime, raw);
        None
    }
}

pub(crate) async fn servers(runtime: &Runtime, raw: Zeroizing<Vec<u8>>) -> Option<Servers> {
    servers_with_stats(runtime, raw)
        .await
        .filter(|s| !s.nodes.is_empty())
}

pub(crate) async fn pick() -> Option<Zeroizing<Vec<u8>>> {
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    {
        use iptv_net::subscription::MAX_FEED;
        let request = nsh_core::picker::FilePickRequest::new(false, 1).max_size(MAX_FEED as u64);
        let files = nsh_core::element::pick_files(request).await;
        Some(Zeroizing::new(files.first()?.data.bytes().to_vec()))
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )))]
    {
        None
    }
}
