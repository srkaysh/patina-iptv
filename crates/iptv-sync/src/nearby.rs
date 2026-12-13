//! Finding the devices that share, or wait for a library, on this network
//! (mDNS).
//!
//! A device announces itself only while its Share or Import screen is open. An
//! announcement is a claim anyone on the network can make, so it does
//! not decide who gets a library: a number on the screens tells whether it is the
//! device the user means ([`crate::transport`]). Whoever imports from a listed
//! device trusts its name, though: only the sharing side confirms.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use mdns_sd::{IfKind, ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::sync::watch;

use crate::SyncError;
use crate::ticket::{MAX_DIRECT_ADDRS, TicketPurpose, sanitize_device_name};
use crate::transport::SyncCancel;

/// Announcements kept at once. More than a household has, few enough that a
/// flood of forged ones stays harmless.
const MAX_DEVICES: usize = 32;

/// Where devices announce themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearbyNetwork {
    service: String,
    loopback: bool,
}

impl NearbyNetwork {
    /// The local network.
    #[must_use]
    pub fn lan() -> Self {
        Self {
            service: "_patina-sync._udp.local.".to_owned(),
            loopback: false,
        }
    }

    /// This machine only, under a service name of `tag`'s own (at most eight
    /// letters and digits), so parallel tests never see each other.
    #[must_use]
    pub fn loopback(tag: &str) -> Self {
        Self {
            // Two test runs on one machine must not see each other.
            service: format!("_pt-{tag}{:04x}._udp.local.", std::process::id() & 0xFFFF),
            loopback: true,
        }
    }

    fn daemon(&self) -> Result<ServiceDaemon, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        if self.loopback {
            daemon.disable_interface(IfKind::All)?;
            daemon.enable_interface(IfKind::LoopbackV4)?;
        }
        Ok(daemon)
    }
}

/// A device that shares, or waits for a library, on this network right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearbyDevice {
    pub purpose: TicketPurpose,
    /// Its Iroh endpoint ID for this session, in hexadecimal.
    pub endpoint_id: String,
    pub device_name: String,
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<SocketAddr>,
}

impl NearbyDevice {
    fn from_service(service: &ResolvedService) -> Option<Self> {
        let endpoint_id = service.get_property_val_str("id")?.to_ascii_lowercase();
        if endpoint_id.len() != 64 || !endpoint_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut addrs: Vec<_> = service.get_addresses_v4().into_iter().collect();
        addrs.sort_unstable();
        addrs.truncate(MAX_DIRECT_ADDRS);
        Some(Self {
            purpose: match service.get_property_val_str("for") {
                Some("receive") => TicketPurpose::Receive,
                _ => TicketPurpose::Share,
            },
            endpoint_id,
            device_name: sanitize_device_name(
                service.get_property_val_str("name").unwrap_or_default(),
            ),
            relay_url: service
                .get_property_val_str("relay")
                .filter(|url| url.starts_with("https://"))
                .map(str::to_owned),
            direct_addrs: addrs
                .into_iter()
                .map(|ip| SocketAddr::new(IpAddr::V4(ip), service.get_port()))
                .collect(),
        })
    }
}

/// Announces this device until dropped.
pub struct Announcement {
    admission: Option<crate::transport::Admission>,
    daemon: ServiceDaemon,
    fullname: String,
}

impl Announcement {
    /// Announces `device`, reachable on `port`.
    pub fn start(
        network: &NearbyNetwork,
        device: &NearbyDevice,
        port: u16,
    ) -> Result<Self, SyncError> {
        let failed =
            |err: mdns_sd::Error| SyncError::Transport(format!("could not announce: {err}"));
        // The endpoint ID is new for every session, so its start names the
        // record without a clash and without telling sessions apart.
        let tag = device.endpoint_id.get(..16).unwrap_or(&device.endpoint_id);
        let mut properties = vec![
            ("id", device.endpoint_id.as_str()),
            ("name", device.device_name.as_str()),
        ];
        if device.purpose == TicketPurpose::Receive {
            properties.push(("for", "receive"));
        }
        if let Some(relay) = &device.relay_url {
            properties.push(("relay", relay));
        }
        let host = format!("patina-{tag}.local.");
        let service = if network.loopback {
            let mut service = ServiceInfo::new(
                &network.service,
                tag,
                &host,
                "127.0.0.1",
                port,
                &properties[..],
            )
            .map_err(failed)?;
            service.set_interfaces(vec![IfKind::LoopbackV4]);
            service
        } else {
            ServiceInfo::new(&network.service, tag, &host, "", port, &properties[..])
                .map_err(failed)?
                .enable_addr_auto()
        };
        let fullname = service.get_fullname().to_owned();
        let admission = crate::transport::admit()?;
        let daemon = network.daemon().map_err(failed)?;
        // Stops the daemon should registering fail.
        let announcement = Self {
            daemon,
            fullname,
            admission: Some(admission),
        };
        announcement.daemon.register(service).map_err(failed)?;
        Ok(announcement)
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        // The daemon's thread sends the goodbye, then stops: it handles its
        // commands in order.
        let _ = self.daemon.unregister(&self.fullname);
        if let (Ok(done), Some(permit)) = (self.daemon.shutdown(), self.admission.take())
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                let _ = done.recv_async().await;
                drop(permit);
            });
        }
    }
}

/// Watches the devices announced on `network`, sorted by name, until `cancel` is
/// raised; then the channel closes. Call it on a Tokio runtime.
pub fn browse(
    network: &NearbyNetwork,
    cancel: SyncCancel,
) -> Result<watch::Receiver<Vec<NearbyDevice>>, SyncError> {
    let failed =
        |err: mdns_sd::Error| SyncError::Transport(format!("could not look for devices: {err}"));
    let admission = crate::transport::admit()?;
    let daemon = network.daemon().map_err(failed)?;
    let events = daemon.browse(&network.service).map_err(failed)?;
    let (found, watching) = watch::channel(Vec::new());
    tokio::spawn(async move {
        let mut devices = BTreeMap::new();
        loop {
            let event = tokio::select! {
                () = cancel.cancelled() => break,
                () = found.closed() => break,
                event = events.recv_async() => event,
            };
            let Ok(event) = event else { break };
            if record(&mut devices, event) {
                let mut sorted: Vec<NearbyDevice> = devices.values().cloned().collect();
                sorted.sort_by(|a, b| {
                    (&a.device_name, &a.endpoint_id).cmp(&(&b.device_name, &b.endpoint_id))
                });
                let _ = found.send(sorted);
            }
        }
        if let Ok(done) = daemon.shutdown() {
            let _ = done.recv_async().await;
        }
        drop(admission);
    });
    Ok(watching)
}

/// Applies one browse event; whether the devices changed.
fn record(devices: &mut BTreeMap<String, NearbyDevice>, event: ServiceEvent) -> bool {
    match event {
        ServiceEvent::ServiceResolved(service) => {
            let name = service.get_fullname().to_owned();
            match NearbyDevice::from_service(&service) {
                Some(_) if devices.len() >= MAX_DEVICES && !devices.contains_key(&name) => false,
                Some(device) => devices.insert(name, device.clone()) != Some(device),
                None => devices.remove(&name).is_some(),
            }
        }
        ServiceEvent::ServiceRemoved(_, name) => devices.remove(&name).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn resolved(tag: &str, properties: &[(&str, &str)]) -> ServiceEvent {
        ServiceEvent::ServiceResolved(Box::new(
            ServiceInfo::new(
                "_patina-sync._udp.local.",
                tag,
                "patina-synthetic.local.",
                "192.0.2.4",
                4242,
                properties,
            )
            .unwrap()
            .as_resolved_service(),
        ))
    }

    #[test]
    fn announcements_are_validated_bounded_and_removed() {
        let id = "ab".repeat(32);
        let mut devices = BTreeMap::new();
        for bad in ["", "zz", &"g".repeat(64)] {
            assert!(!record(&mut devices, resolved("bad", &[("id", bad)])));
        }
        let good = [
            ("id", id.as_str()),
            ("name", "Study\n PC"),
            ("relay", "file:///etc/passwd"),
        ];
        assert!(record(&mut devices, resolved("good", &good)));
        assert!(!record(&mut devices, resolved("good", &good)), "unchanged");
        let device = devices.values().next().unwrap().clone();
        assert_eq!(device.device_name, "Study PC");
        assert_eq!(device.relay_url, None);
        assert_eq!(
            device.direct_addrs,
            ["192.0.2.4:4242".parse::<SocketAddr>().unwrap()]
        );
        for n in 0..100 {
            record(&mut devices, resolved(&format!("flood-{n}"), &good));
        }
        assert_eq!(devices.len(), MAX_DEVICES);
        let removed = ServiceEvent::ServiceRemoved(
            "_patina-sync._udp.local.".to_owned(),
            "good._patina-sync._udp.local.".to_owned(),
        );
        assert!(record(&mut devices, removed));
        assert_eq!(devices.len(), MAX_DEVICES - 1);
    }

    #[tokio::test]
    async fn a_sharing_device_appears_and_leaves_with_its_announcement() {
        let network = NearbyNetwork::loopback("nearby");
        let device = NearbyDevice {
            purpose: TicketPurpose::Receive,
            endpoint_id: "cd".repeat(32),
            device_name: "Study PC".to_owned(),
            relay_url: Some("https://relay.synthetic.invalid/".to_owned()),
            direct_addrs: vec!["127.0.0.1:41234".parse().unwrap()],
        };
        let cancel = SyncCancel::new();
        let mut found = browse(&network, cancel.clone()).unwrap();
        let announcement = Announcement::start(&network, &device, 41234).unwrap();
        let wait = Duration::from_secs(20);
        tokio::time::timeout(wait, found.wait_for(|all| *all == [device.clone()]))
            .await
            .expect("the device appears")
            .unwrap();
        drop(announcement);
        tokio::time::timeout(wait, found.wait_for(Vec::is_empty))
            .await
            .expect("the device leaves")
            .unwrap();
        cancel.cancel();
        let closed = tokio::time::timeout(wait, found.changed()).await;
        assert!(closed.expect("the search ends").is_err());
    }
}
