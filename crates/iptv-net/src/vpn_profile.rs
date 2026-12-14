//! One fixed outbound. No arbitrary transport or routing rules.
pub use crate::wireguard::MAX_BYTES;
use crate::wireguard::{self, Invalid, unicast};
use std::net::{IpAddr, SocketAddr};
use zeroize::Zeroizing;

pub enum Profile {
    WireGuard(wireguard::Profile),
    Proxy(Proxy),
}

pub struct Proxy {
    pub endpoint: SocketAddr,
    pub server_name: Option<String>,
    pub dns: IpAddr,
    pub auth: Auth,
}

pub enum Auth {
    Vmess(Zeroizing<[u8; 16]>),
    Vless(Zeroizing<[u8; 16]>),
    Hysteria2(Zeroizing<String>),
    Shadowsocks {
        method: &'static str,
        password: Zeroizing<String>,
    },
    Socks5(Option<Login>),
    HttpConnect(Option<Login>),
}

pub struct Login {
    pub username: Zeroizing<String>,
    pub password: Zeroizing<String>,
}

fn shadowsocks(method: &str, password: Zeroizing<String>) -> Result<Auth, Invalid> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let (method, size) = match method {
        "aes-128-gcm" => ("aes-128-gcm", 0),
        "aes-256-gcm" => ("aes-256-gcm", 0),
        "chacha20-ietf-poly1305" => ("chacha20-ietf-poly1305", 0),
        "2022-blake3-aes-128-gcm" => ("2022-blake3-aes-128-gcm", 16),
        "2022-blake3-aes-256-gcm" => ("2022-blake3-aes-256-gcm", 32),
        "2022-blake3-chacha20-poly1305" => ("2022-blake3-chacha20-poly1305", 32),
        _ => return Err(Invalid::Unsupported),
    };
    if size != 0 {
        let mut key = Zeroizing::new([0; 32]);
        if STANDARD.decode_slice(password.as_bytes(), &mut *key) != Ok(size)
            || key.iter().all(|&b| b == 0)
        {
            return Err(Invalid::Key);
        }
    }
    Ok(Auth::Shadowsocks { method, password })
}

impl Profile {
    pub fn protocol(&self) -> &'static str {
        match self {
            Self::WireGuard(_) => "WireGuard",
            Self::Proxy(p) => match p.auth {
                Auth::Vmess(_) => "VMess",
                Auth::Vless(_) => "VLESS",
                Auth::Hysteria2(_) => "Hysteria 2",
                Auth::Shadowsocks { .. } => "Shadowsocks",
                Auth::Socks5(_) => "SOCKS5",
                Auth::HttpConnect(_) => "HTTP CONNECT",
            },
        }
    }

    pub fn dns(&self) -> IpAddr {
        match self {
            Self::WireGuard(w) => w.dns[0],
            Self::Proxy(p) => p.dns,
        }
    }

    /// Replace the `DNS=` line in a validated profile with `dns`, preserving all other fields.
    pub fn with_dns(raw: &[u8], dns: IpAddr) -> Option<Zeroizing<Vec<u8>>> {
        if !unicast(dns) {
            return None;
        }
        Self::parse(raw).ok()?;
        let text = std::str::from_utf8(raw).ok()?;
        let mut out = Zeroizing::new(String::with_capacity(text.len() + 32));
        let mut replaced = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some((key, _)) = trimmed.split_once('=')
                && key.trim() == "DNS"
            {
                if !replaced {
                    out.push_str(&format!("DNS={dns}\n"));
                    replaced = true;
                }
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        if !replaced {
            return None;
        }
        let bytes = Zeroizing::new(out.as_bytes().to_vec());
        Self::parse(&bytes).ok()?;
        Some(bytes)
    }

    /// Discard unrelated secrets in comments before transferring a profile.
    /// Only WireGuard accepts trailing comments. Proxy passwords can contain '#'.
    pub fn shareable(raw: &[u8]) -> Option<String> {
        let wireguard = matches!(Self::parse(raw).ok()?, Self::WireGuard(_));
        let lines = std::str::from_utf8(raw)
            .ok()?
            .lines()
            .map(str::trim)
            .filter_map(|line| {
                let value = if wireguard {
                    line.split('#').next()?.trim()
                } else {
                    line
                };
                (!value.is_empty() && !value.starts_with('#')).then_some(value)
            });
        Some(lines.collect::<Vec<_>>().join("\n"))
    }

    pub fn parse(raw: &[u8]) -> Result<Self, Invalid> {
        if raw.len() > MAX_BYTES {
            return Err(Invalid::Format);
        }
        let mut lines = std::str::from_utf8(raw)
            .map_err(|_| Invalid::Format)?
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        let protocol = lines.next().ok_or(Invalid::Format)?;
        if !matches!(
            protocol,
            "[VMess]" | "[VLESS]" | "[Hysteria2]" | "[Shadowsocks]" | "[SOCKS5]" | "[HTTP CONNECT]"
        ) {
            return wireguard::Profile::parse(raw).map(Self::WireGuard);
        }
        let mut endpoint = None;
        let mut server_name = None;
        let mut dns = None;
        let mut auth = None;
        let mut username = None;
        let mut password = None;
        let mut method = None;
        let login = matches!(protocol, "[SOCKS5]" | "[HTTP CONNECT]");
        for line in lines {
            let (key, value) = line.split_once('=').ok_or(Invalid::Format)?;
            let value = value.trim();
            match key.trim() {
                "Endpoint" if endpoint.is_none() => {
                    let addr: SocketAddr = value.parse().map_err(|_| Invalid::Endpoint)?;
                    if !unicast(addr.ip()) || addr.port() == 0 || value.contains('%') {
                        return Err(Invalid::Endpoint);
                    }
                    endpoint = Some(addr);
                }
                "ServerName" if server_name.is_none() && protocol != "[Shadowsocks]" => {
                    if value.len() > 253
                        || !value.contains('.')
                        || value.parse::<IpAddr>().is_ok()
                        || value.split('.').any(|label| {
                            label.is_empty()
                                || label.len() > 63
                                || label.starts_with('-')
                                || label.ends_with('-')
                                || !label
                                    .bytes()
                                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                        })
                    {
                        return Err(Invalid::Address);
                    }
                    server_name = Some(value.to_owned());
                }
                "DNS" if dns.is_none() => {
                    let ip = value.parse().map_err(|_| Invalid::Dns)?;
                    if !unicast(ip) {
                        return Err(Invalid::Dns);
                    }
                    dns = Some(ip);
                }
                "UUID" if auth.is_none() && matches!(protocol, "[VMess]" | "[VLESS]") => {
                    let id = uuid(value)?;
                    auth = Some(if protocol == "[VMess]" {
                        Auth::Vmess(id)
                    } else {
                        Auth::Vless(id)
                    });
                }
                "Method" if method.is_none() && protocol == "[Shadowsocks]" => method = Some(value),
                "Username" if username.is_none() && login => {
                    if value.is_empty()
                        || value.len() > 255
                        || value.contains(':')
                        || !value.bytes().all(|b| b.is_ascii_graphic())
                    {
                        return Err(Invalid::Key);
                    }
                    username = Some(Zeroizing::new(value.to_owned()));
                }
                "Password"
                    if password.is_none()
                        && (login || matches!(protocol, "[Hysteria2]" | "[Shadowsocks]")) =>
                {
                    if value.is_empty()
                        || value.len() > if login { 255 } else { 1024 }
                        || !value.bytes().all(|c| c.is_ascii_graphic())
                    {
                        return Err(Invalid::Key);
                    }
                    password = Some(Zeroizing::new(value.to_owned()));
                }
                _ => return Err(Invalid::Unsupported),
            }
        }
        if protocol != "[Shadowsocks]" && server_name.is_none() {
            return Err(Invalid::Address);
        }
        let auth = match protocol {
            "[Shadowsocks]" => shadowsocks(
                method.ok_or(Invalid::Unsupported)?,
                password.ok_or(Invalid::Key)?,
            )?,
            "[Hysteria2]" => Auth::Hysteria2(password.ok_or(Invalid::Key)?),
            "[SOCKS5]" | "[HTTP CONNECT]" => {
                let credentials = match (username, password) {
                    (None, None) => None,
                    (Some(username), Some(password)) => Some(Login { username, password }),
                    _ => return Err(Invalid::Key),
                };
                if protocol == "[SOCKS5]" {
                    Auth::Socks5(credentials)
                } else {
                    Auth::HttpConnect(credentials)
                }
            }
            _ => auth.ok_or(Invalid::Key)?,
        };
        Ok(Self::Proxy(Proxy {
            endpoint: endpoint.ok_or(Invalid::Endpoint)?,
            server_name,
            dns: dns.ok_or(Invalid::Dns)?,
            auth,
        }))
    }
}

fn uuid(text: &str) -> Result<Zeroizing<[u8; 16]>, Invalid> {
    if text.len() != 36 || !text.is_ascii() {
        return Err(Invalid::Key);
    }
    let mut bytes = Zeroizing::new([0; 16]);
    let mut offset = 0;
    for (i, byte) in bytes.iter_mut().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            if text.as_bytes()[offset] != b'-' {
                return Err(Invalid::Key);
            }
            offset += 1;
        }
        let pair = &text[offset..offset + 2];
        if !pair.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(Invalid::Key);
        }
        *byte = u8::from_str_radix(pair, 16).map_err(|_| Invalid::Key)?;
        offset += 2;
    }
    if *bytes == [0; 16] {
        return Err(Invalid::Key);
    }
    Ok(bytes)
}

/// Subscription URLs are secrets. Accept only direct HTTPS fetches with a
/// bounded, single-profile response. The network adapter enforces public DNS.
pub fn subscription_url(text: &str) -> bool {
    if text.len() > 4096
        || !text.starts_with("https://")
        || text.contains(['\\', '#'])
        || text.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let Ok(url) = url::Url::parse(text) else {
        return false;
    };
    url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && !text[8..]
            .split(['/', '?'])
            .next()
            .unwrap_or_default()
            .contains('@')
        && !text[8..].starts_with('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shadowsocks_requires_a_supported_method_and_exact_key_length() {
        let base = "[Shadowsocks]\nEndpoint=192.0.2.1:8388\nDNS=192.0.2.2\nPassword=generated-secret\nMethod=";
        let plain = format!("{base}aes-128-gcm").replace("generated-secret", "generated#secret");
        let raw = format!("# unrelated\n{plain}\n# synthetic");
        assert_eq!(Profile::shareable(raw.as_bytes()).unwrap(), plain);
        for method in [
            "",
            "none",
            "rc4-md5",
            "2022-blake3-aes-128-gcm",
            "2022-blake3-aes-256-gcm",
            "aes-256-gcm\nPlugin=anything",
            "aes-128-gcm\nServerName=edge.test",
        ] {
            assert!(Profile::parse(format!("{base}{method}").as_bytes()).is_err());
        }
        assert_eq!(
            Profile::parse(format!("{base}aes-128-gcm").as_bytes())
                .unwrap()
                .protocol(),
            "Shadowsocks"
        );
    }

    #[test]
    fn tls_proxy_credentials_are_paired_and_no_plaintext_switch_exists() {
        for protocol in ["SOCKS5", "HTTP CONNECT"] {
            let raw = format!(
                "[{protocol}]\nEndpoint=192.0.2.1:443\nDNS=192.0.2.2\nServerName=edge.test"
            );
            assert_eq!(Profile::parse(raw.as_bytes()).unwrap().protocol(), protocol);
            for suffix in [
                "Username=generated",
                "Password=generated",
                "TLS=false",
                "UDP=true",
                "Username=x:y\nPassword=test",
            ] {
                assert!(Profile::parse(format!("{raw}\n{suffix}").as_bytes()).is_err());
            }
            assert!(Profile::parse(raw.replace("ServerName=edge.test", "").as_bytes()).is_err());
        }
    }

    #[test]
    fn fixed_tls_proxies_reject_mixed_or_unsafe_profiles() {
        for protocol in ["VMess", "VLESS", "Hysteria2"] {
            let credential = if protocol == "Hysteria2" {
                "Password=generated=secret"
            } else {
                "UUID=01234567-89ab-4cde-abcd-0123456789ab"
            };
            let raw = format!(
                "[{protocol}]\nEndpoint=192.0.2.1:443\nServerName=edge.test\nDNS=192.0.2.2\n{credential}"
            );
            assert!(matches!(
                Profile::parse(raw.as_bytes()),
                Ok(Profile::Proxy(_))
            ));
            for invalid in [
                raw.replace("192.0.2.1", "edge.test"),
                raw.replace("edge.test", "*.test"),
                raw.replace(credential, ""),
                raw.replace("192.0.2.2", "127.0.0.1"),
                format!("{raw}\nDNS=192.0.2.3"),
                format!("{raw}\nSkipVerify=true"),
                format!("{raw}\n[Peer]"),
            ] {
                assert!(Profile::parse(invalid.as_bytes()).is_err());
            }
        }
    }

    #[test]
    fn with_dns_replaces_dns_and_rejects_non_unicast() {
        let raw =
            b"[Shadowsocks]\nEndpoint=192.0.2.1:8388\nMethod=aes-256-gcm\nPassword=gen\nDNS=192.0.2.2\n";
        let updated = Profile::with_dns(raw, "1.1.1.1".parse().unwrap()).unwrap();
        assert_eq!(
            Profile::parse(&updated).unwrap().dns(),
            "1.1.1.1".parse::<IpAddr>().unwrap()
        );
        assert!(Profile::with_dns(raw, "127.0.0.1".parse().unwrap()).is_none());
    }
}
