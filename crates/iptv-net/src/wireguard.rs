//! Strict, single-peer WireGuard import. No hooks, includes or system DNS.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use base64::{Engine, engine::general_purpose::STANDARD};
use curve25519_dalek::montgomery::MontgomeryPoint;
use ipnet::IpNet;
use zeroize::Zeroizing;

pub const MAX_BYTES: usize = 16 * 1024;

/// No Debug or serialization. Errors never contain input.
pub struct Profile {
    pub private_key: Zeroizing<[u8; 32]>,
    pub public_key: [u8; 32],
    pub preshared_key: Option<Zeroizing<[u8; 32]>>,
    pub endpoint: SocketAddr,
    pub ipv4: Ipv4Addr,
    pub ipv6: Option<Ipv6Addr>,
    pub dns: Vec<IpAddr>,
    pub mtu: u16,
    pub keepalive: u16,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Invalid {
    Format,
    Unsupported,
    Key,
    Address,
    Dns,
    Endpoint,
    Routes,
}

fn key(s: &str) -> Result<Zeroizing<[u8; 32]>, Invalid> {
    let mut bytes = Zeroizing::new([0; 32]);
    if STANDARD.decode_slice(s, &mut *bytes) != Ok(32) || *bytes == [0; 32] {
        return Err(Invalid::Key);
    }
    Ok(bytes)
}

pub(crate) fn unicast(ip: IpAddr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && match ip {
            IpAddr::V4(v) => !v.is_broadcast() && v.octets()[0] != 0 && !v.is_link_local(),
            IpAddr::V6(v) => v.to_ipv4_mapped().is_none() && !v.is_unicast_link_local(),
        }
}

impl Profile {
    pub fn parse(bytes: &[u8]) -> Result<Self, Invalid> {
        if bytes.len() > MAX_BYTES {
            return Err(Invalid::Format);
        }
        let text = std::str::from_utf8(bytes).map_err(|_| Invalid::Format)?;
        let mut interface = false;
        let mut peer = false;
        let mut private = None;
        let mut public = None;
        let mut psk = None;
        let mut endpoint = None;
        let mut addresses = None;
        let mut routes = None;
        let mut dns = None;
        let mut mtu = None;
        let mut keepalive = None;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            match line {
                "" => continue,
                "[Interface]" if !interface => {
                    interface = true;
                    continue;
                }
                "[Peer]" if interface && !peer => {
                    peer = true;
                    continue;
                }
                _ if !interface || line.starts_with('[') => return Err(Invalid::Format),
                _ => {}
            }
            let (name, value) = line.split_once('=').ok_or(Invalid::Format)?;
            let slot = match (peer, name.trim()) {
                (false, "PrivateKey") => &mut private,
                (false, "Address") => &mut addresses,
                (false, "DNS") => &mut dns,
                (false, "MTU") => &mut mtu,
                (true, "PublicKey") => &mut public,
                (true, "PresharedKey") => &mut psk,
                (true, "Endpoint") => &mut endpoint,
                (true, "AllowedIPs") => &mut routes,
                (true, "PersistentKeepalive") => &mut keepalive,
                _ => return Err(Invalid::Unsupported),
            };
            if value.trim().is_empty() || slot.replace(value.trim()).is_some() {
                return Err(Invalid::Format);
            }
        }
        let mut ipv4 = None;
        let mut ipv6 = None;
        for address in addresses.ok_or(Invalid::Address)?.split(',') {
            let network: IpNet = address.trim().parse().map_err(|_| Invalid::Address)?;
            if !unicast(network.addr()) {
                return Err(Invalid::Address);
            }
            match network.addr() {
                IpAddr::V4(v) if ipv4.is_none() => ipv4 = Some(v),
                IpAddr::V6(v) if ipv6.is_none() => ipv6 = Some(v),
                _ => return Err(Invalid::Address),
            }
        }
        let ipv4 = ipv4.ok_or(Invalid::Address)?;
        let mut v4 = false;
        let mut v6 = false;
        for route in routes.ok_or(Invalid::Routes)?.split(',') {
            match route.trim() {
                "0.0.0.0/0" if !v4 => v4 = true,
                "::/0" if !v6 => v6 = true,
                _ => return Err(Invalid::Routes),
            }
        }
        if !v4 || ipv6.is_some() != v6 {
            return Err(Invalid::Routes);
        }
        let mut servers = Vec::new();
        for item in dns.ok_or(Invalid::Dns)?.split(',') {
            let ip = item.trim().parse().map_err(|_| Invalid::Dns)?;
            if !unicast(ip) || (ip.is_ipv6() && !v6) || servers.len() >= 4 || servers.contains(&ip)
            {
                return Err(Invalid::Dns);
            }
            servers.push(ip);
        }
        let endpoint: SocketAddr = endpoint
            .ok_or(Invalid::Endpoint)?
            .parse()
            .map_err(|_| Invalid::Endpoint)?;
        if !unicast(endpoint.ip())
            || endpoint.port() == 0
            || matches!(endpoint, SocketAddr::V6(v) if v.scope_id()!=0)
        {
            return Err(Invalid::Endpoint);
        }
        let mtu = mtu.unwrap_or("1420").parse().map_err(|_| Invalid::Format)?;
        if !(1344..=1500).contains(&mtu) {
            return Err(Invalid::Format);
        }
        let keepalive = keepalive
            .unwrap_or("0")
            .parse()
            .map_err(|_| Invalid::Format)?;
        let private_key = key(private.ok_or(Invalid::Key)?)?;
        let public_key = *key(public.ok_or(Invalid::Key)?)?;
        // Reject low-order peers and self-peering.
        let point = MontgomeryPoint(public_key);
        if point.mul_clamped([0x42; 32]).to_bytes() == [0; 32]
            || point == MontgomeryPoint::mul_base_clamped(*private_key)
        {
            return Err(Invalid::Key);
        }
        Ok(Self {
            private_key,
            public_key,
            preshared_key: psk.map(key).transpose()?,
            endpoint,
            ipv4,
            ipv6,
            dns: servers,
            mtu,
            keepalive,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn fixture() -> String {
        format!(
            "[Interface]\r\nAddress = 10.0.0.2/32, fd00::2/128\nPrivateKey = {}\nDNS = 10.0.0.1, fd00::1\n[Peer]\n\
            PublicKey = {}\nAllowedIPs = 0.0.0.0/0, ::/0\nEndpoint = [2001:db8::1]:51820 # synthetic\nPersistentKeepalive = 25\n",
            STANDARD.encode([3; 32]),
            STANDARD.encode([4; 32])
        )
    }

    #[test]
    fn dual_stack_and_optional_psk() {
        let input = format!("{}PresharedKey = {}\n", fixture(), STANDARD.encode([5; 32]));
        let p = Profile::parse(input.as_bytes()).unwrap();
        assert_eq!(p.ipv4.octets(), [10, 0, 0, 2]);
        assert_eq!(p.ipv6.unwrap().to_string(), "fd00::2");
        assert_eq!(p.dns.len(), 2);
        assert_eq!(p.endpoint.port(), 51820);
        assert_eq!(p.keepalive, 25);
        assert_eq!(p.mtu, 1420);
        assert_eq!(p.preshared_key.as_deref(), Some(&[5; 32]));
    }

    #[test]
    fn rejects_unsupported_or_ambiguous_profiles() {
        for (old, new) in [
            ("[Peer]", "[Peer]\n[Peer]"),
            ("DNS =", "PostUp = script\nDNS ="),
            ("[Peer]", "DNS = 10.0.0.3\n[Peer]"),
            ("PrivateKey =", "PrivateKey = !"),
            ("0.0.0.0/0", "10.0.0.0/8"),
            (", ::/0", ""),
            ("10.0.0.1,", "test.invalid,"),
            ("[2001:db8::1]", "example.test"),
            ("51820", "0"),
            ("25", "65536"),
            ("[Peer]", "MTU = 42\n[Peer]"),
            ("10.0.0.2/32", "127.0.0.1/32"),
        ] {
            assert!(Profile::parse(fixture().replace(old, new).as_bytes()).is_err());
        }
        for public in [
            [0; 32],
            MontgomeryPoint::mul_base_clamped([3; 32]).to_bytes(),
            {
                let mut u = [0; 32];
                u[0] = 1;
                u
            },
        ] {
            assert_eq!(
                Profile::parse(
                    fixture()
                        .replace(&STANDARD.encode([4; 32]), &STANDARD.encode(public))
                        .as_bytes()
                )
                .err(),
                Some(Invalid::Key)
            );
        }
        assert!(Profile::parse(&[0; MAX_BYTES + 1]).is_err());
    }
}
