//! Imports individual compatible outbounds. Provider routing, DNS, scripts,
//! remote includes and groups never become application configuration.
use std::net::{IpAddr, SocketAddr};

use base64::{Engine, engine::general_purpose as b64};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use url::Url;
use zeroize::Zeroizing;

use crate::vpn_profile::Profile;

pub const MAX_FEED: usize = 1024 * 1024;
const MAX_NODES: usize = 2048;

#[derive(Default)]
pub struct Feed {
    pub nodes: Vec<Node>,
    pub skipped: usize,
}

/// Only the provider's short label and protocol may be shown in the picker.
pub struct Node {
    pub label: String,
    pub protocol: &'static str,
    body: Zeroizing<String>,
}

impl Node {
    pub fn profile(&self, dns: IpAddr) -> Option<Zeroizing<Vec<u8>>> {
        let mut bytes = Zeroizing::new(self.body.as_bytes().to_vec());
        bytes.extend_from_slice(format!("DNS={dns}\n").as_bytes());
        Profile::parse(&bytes).ok()?;
        Some(bytes)
    }

    /// The validated headerless proxy body (without `DNS=`) for encrypted local caching.
    pub fn cached_body(&self) -> &str {
        &self.body
    }

    /// Rebuild a cached node after validating its body against a synthetic DNS IP.
    pub fn from_cached(label: String, body: Zeroizing<String>) -> Option<Self> {
        let probe = IpAddr::V4(std::net::Ipv4Addr::new(1, 1, 1, 1));
        let mut bytes = Zeroizing::new(body.as_bytes().to_vec());
        bytes.extend_from_slice(format!("DNS={probe}\n").as_bytes());
        let protocol = Profile::parse(&bytes).ok()?.protocol();
        Some(Self {
            label,
            protocol,
            body,
        })
    }
}

fn decode(text: &str) -> Option<Zeroizing<String>> {
    let bytes = [
        b64::STANDARD,
        b64::STANDARD_NO_PAD,
        b64::URL_SAFE,
        b64::URL_SAFE_NO_PAD,
    ]
    .into_iter()
    .find_map(|engine| engine.decode(text).ok())?;
    String::from_utf8(bytes).ok().map(Zeroizing::new)
}

fn field(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn supported_keys(v: &Value, keys: &str) -> bool {
    v.as_object().is_some_and(|map| {
        map.keys()
            .all(|key| keys.split_whitespace().any(|k| k == key))
    })
}

fn node(
    kind: &str,
    name: &str,
    host: &str,
    port: &str,
    sni: &str,
    user: &str,
    secret: &str,
) -> Option<Node> {
    let endpoint = SocketAddr::new(host.parse().ok()?, port.parse().ok()?);
    let protocol = match kind {
        "shadowsocks" | "ss" => "Shadowsocks",
        "hysteria2" | "hy2" => "Hysteria2",
        "vless" => "VLESS",
        "vmess" => "VMess",
        "http" => "HTTP CONNECT",
        "socks" | "socks5" => "SOCKS5",
        _ => return None,
    };
    for value in [sni, user, secret] {
        if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return None;
        }
    }
    let mut body = Zeroizing::new(format!("[{protocol}]\nEndpoint={endpoint}\n"));
    use std::fmt::Write;
    if protocol != "Shadowsocks" {
        writeln!(body, "ServerName={sni}").ok()?;
    }
    match protocol {
        "Shadowsocks" => writeln!(body, "Method={user}\nPassword={secret}").ok()?,
        "VMess" | "VLESS" => writeln!(body, "UUID={user}").ok()?,
        "Hysteria2" => writeln!(body, "Password={secret}").ok()?,
        _ if !user.is_empty() || !secret.is_empty() => {
            writeln!(body, "Username={user}\nPassword={secret}").ok()?
        }
        _ => {}
    }
    let label = name
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_.".contains(*c))
        .take(40)
        .collect();
    let out = Node {
        label,
        protocol,
        body,
    };
    // Validate all fields with a documentation-only address. Actual DNS is
    // chosen locally, never taken from an untrusted provider's routing rules.
    out.profile(IpAddr::from([192, 0, 2, 1]))?;
    Some(out)
}

fn outbound(v: &Value, sing: bool) -> Option<Node> {
    let kind = v.get("type")?.as_str()?;
    if matches!((sing, kind), (true, "ss") | (false, "shadowsocks")) {
        return None;
    }
    let (label, port, method, sni) = if sing {
        if !supported_keys(
            v,
            "type tag server server_port method password username uuid alter_id security tls version flow network",
        ) {
            return None;
        }
        if kind == "shadowsocks" && v.get("tls").is_some() {
            return None;
        }
        let tls = &v["tls"];
        if !matches!(kind, "shadowsocks")
            && (tls["enabled"] != true
                || !supported_keys(tls, "enabled server_name insecure")
                || tls.get("insecure").is_some_and(|i| i != false))
        {
            return None;
        }
        ("tag", "server_port", "method", &tls["server_name"])
    } else {
        if !supported_keys(
            v,
            "type name server port cipher password username uuid alterId tls servername sni skip-cert-verify network udp flow",
        ) {
            return None;
        }
        if kind == "ss"
            && (v.get("tls").is_some_and(|tls| tls != false)
                || v.get("servername").is_some()
                || v.get("sni").is_some())
        {
            return None;
        }
        if !matches!(kind, "ss" | "hysteria2" | "hy2") && v["tls"] != true {
            return None;
        }
        if v.get("skip-cert-verify").is_some_and(|i| i != false) || v["udp"] == false {
            return None;
        }
        (
            "name",
            "port",
            "cipher",
            v.get("servername").unwrap_or(&v["sni"]),
        )
    };
    if v.get("flow").is_some_and(|f| f != "")
        || v.get("network").is_some_and(|n| n != "tcp")
        || v.get("version").is_some_and(|x| x != "5" && x != 5)
        || ["alterId", "alter_id"]
            .iter()
            .any(|k| v.get(*k).is_some_and(|x| x != 0 && x != "0"))
    {
        return None;
    }
    let user = match kind {
        "vmess" | "vless" => {
            if kind == "vmess"
                && v.get(if sing { "security" } else { "cipher" })
                    .is_some_and(|c| c != "auto" && c != "aes-128-gcm")
            {
                return None;
            }
            v["uuid"].as_str()?
        }
        "ss" | "shadowsocks" => v[method].as_str()?,
        _ => v.get("username").map_or(Some(""), Value::as_str)?,
    };
    node(
        kind,
        v[label].as_str().unwrap_or(""),
        v["server"].as_str()?,
        &field(v, port)?,
        sni.as_str().unwrap_or(""),
        user,
        v.get("password").map_or(Some(""), Value::as_str)?,
    )
}

fn unescape(text: &str) -> Option<String> {
    Some(percent_decode_str(text).decode_utf8().ok()?.into_owned())
}

fn link(line: &str) -> Option<Node> {
    if let Some(encoded) = line.strip_prefix("vmess://") {
        let v: Value = serde_json::from_str(&decode(encoded)?).ok()?;
        if v["tls"] != "tls"
            || v["net"] != "tcp"
            || v.get("type").is_some_and(|t| t != "none" && t != "")
            || v.get("aid").is_some_and(|x| x != "0" && x != 0)
            || v.get("scy")
                .is_some_and(|c| c != "auto" && c != "aes-128-gcm" && c != "")
            || !supported_keys(&v, "v ps add port id aid scy net type host path tls sni")
        {
            return None;
        }
        return node(
            "vmess",
            v["ps"].as_str().unwrap_or(""),
            v["add"].as_str()?,
            &field(&v, "port")?,
            v["sni"].as_str()?,
            v["id"].as_str()?,
            "",
        );
    }
    let url = Url::parse(line).ok()?;
    let kind = url.scheme();
    if !matches!(url.path(), "" | "/") {
        return None;
    }
    let mut sni = None;
    let mut tls = false;
    for (k, v) in url.query_pairs() {
        match (k.as_ref(), v.as_ref()) {
            ("sni", _) if sni.is_none() => sni = Some(v.into_owned()),
            ("security", "tls") if !tls => tls = true,
            ("encryption", "none")
            | ("type", "tcp" | "raw")
            | ("insecure", "0" | "false")
            | ("headerType", "none") => {}
            _ => return None,
        }
    }
    let name = unescape(url.fragment().unwrap_or(""))?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    let port = url.port()?.to_string();
    let user = Zeroizing::new(unescape(url.username())?);
    let sni = sni.as_deref().unwrap_or("");
    match kind {
        "ss" if !tls && sni.is_empty() => {
            if let Some(password) = url.password() {
                let password = Zeroizing::new(unescape(password)?);
                return node(kind, &name, host, &port, "", &user, &password);
            }
            let auth = decode(&user)?;
            let (method, password) = auth.split_once(':')?;
            node(kind, &name, host, &port, "", method, password)
        }
        "vless" if tls && url.password().is_none() => {
            node(kind, &name, host, &port, sni, &user, "")
        }
        "hy2" | "hysteria2" if url.password().is_none() => {
            node(kind, &name, host, &port, sni, "", &user)
        }
        _ => None,
    }
}

impl Feed {
    pub fn parse(raw: &[u8]) -> Option<Self> {
        Self::parse_with_stats(raw).filter(|feed| !feed.nodes.is_empty())
    }

    /// Like [`Self::parse`], but distinguishes "valid feed with 0 compatible nodes"
    /// (`Some(feed)` with `feed.nodes.is_empty()` and `feed.skipped > 0`) from
    /// unparseable input (`None`).
    pub fn parse_with_stats(raw: &[u8]) -> Option<Self> {
        if raw.len() > MAX_FEED {
            return None;
        }
        let text = std::str::from_utf8(raw).ok()?.trim();
        let mut feed = Self::default();
        let mut seen = 0usize;
        let mut push = |node: Option<Node>| -> Option<()> {
            seen += 1;
            if seen > MAX_NODES {
                return None;
            }
            match node {
                Some(node) => feed.nodes.push(node),
                None => feed.skipped += 1,
            }
            Some(())
        };
        if text.starts_with('{') {
            let config: Value = serde_json::from_str(text).ok()?;
            for v in config["outbounds"].as_array()? {
                push(outbound(v, true))?;
            }
        } else if text.lines().any(|l| l.trim_start().starts_with("proxies:")) {
            let opts = serde_saphyr::options! { budget: serde_saphyr::budget! {
                max_documents: 1, max_depth: 24, max_aliases: 0, max_events: 100_000,
                max_nodes: 60_000, max_total_scalar_bytes: MAX_FEED,
            }};
            let config: Value = serde_saphyr::from_str_with_options(text, opts).ok()?;
            for v in config["proxies"].as_array()? {
                push(outbound(v, false))?;
            }
        } else {
            let decoded;
            let lines = if text.contains("://") {
                text
            } else {
                decoded = decode(&text.split_ascii_whitespace().collect::<String>())?;
                &decoded
            };
            for line in lines
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
            {
                push(link(line))?;
            }
        }
        (seen > 0).then_some(feed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "01234567-89ab-4cde-abcd-0123456789ab";
    const SERVER: &str = "192.0.2.10";
    const DNS: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 53));

    #[test]
    fn clash_and_singbox_import_only_compatible_outbounds() {
        let yaml = format!(
            "proxies:\n  - {{name: North, type: vless, server: {SERVER}, port: 443, uuid: {UUID}, tls: true, servername: edge.test}}\n  - {{name: ignored, type: direct}}\nrules: [DIRECT]"
        );
        let json = format!(
            r#"{{"outbounds":[{{"tag":"North","type":"vless","server":"{SERVER}","server_port":443,"uuid":"{UUID}","tls":{{"enabled":true,"server_name":"edge.test"}}}},{{"type":"direct"}}]}}"#
        );
        for feed in [yaml, json] {
            let parsed = Feed::parse(feed.as_bytes()).unwrap();
            assert_eq!((parsed.nodes.len(), parsed.skipped), (1, 1));
            assert_eq!(parsed.nodes[0].label, "North");
            let raw = parsed.nodes[0].profile(DNS).unwrap();
            assert_eq!(Profile::parse(&raw).unwrap().protocol(), "VLESS");
        }
    }

    #[test]
    fn v2ray_links_and_encoded_feeds_keep_only_validated_nodes() {
        let ss = b64::URL_SAFE_NO_PAD.encode("aes-128-gcm:generated");
        assert!(link(&format!("ss://{ss}@{SERVER}:443?security=tls")).is_none());
        for (sing, entry) in [
            (
                true,
                serde_json::json!({"type":"shadowsocks","tag":"A","server":SERVER,"server_port":443,"method":"aes-128-gcm","password":"generated","tls":{"enabled":true}}),
            ),
            (
                false,
                serde_json::json!({"type":"ss","name":"A","server":SERVER,"port":443,"cipher":"aes-128-gcm","password":"generated","tls":true}),
            ),
        ] {
            assert!(outbound(&entry, sing).is_none());
            let mut alias = entry.clone();
            alias["type"] = Value::from(if sing { "ss" } else { "shadowsocks" });
            assert!(outbound(&alias, sing).is_none());
            let mut plain = entry;
            plain.as_object_mut().unwrap().remove("tls");
            assert!(outbound(&plain, sing).is_some());
        }
        let vm=b64::STANDARD.encode(format!(r#"{{"v":"2","add":"{SERVER}","port":"443","id":"{UUID}","net":"tcp","tls":"tls","sni":"edge.test"}}"#));
        let lines = format!(
            "ss://{ss}@{SERVER}:443#North\nvmess://{vm}\nhy2://generated@{SERVER}:443?sni=edge.test\nvless://{UUID}@{SERVER}:443?security=tls&sni=edge.test&type=ws"
        );
        for input in [
            b64::STANDARD.encode(&lines),
            b64::URL_SAFE_NO_PAD.encode(&lines),
            lines,
        ] {
            let feed = Feed::parse(input.as_bytes()).unwrap();
            assert_eq!(feed.skipped, 1);
            assert_eq!(feed.nodes.len(), 3);
            for node in feed.nodes {
                assert!(node.profile(DNS).is_some());
            }
        }
    }

    #[test]
    fn subscriptions_reject_unsafe_inputs_without_a_direct_fallback() {
        for input in [
            "http://feed.test",
            "https://user:pwd@feed.test",
            "https://feed.test/#x",
            "file:///etc",
            "https:///bad",
        ] {
            assert!(!crate::vpn_profile::subscription_url(input));
        }
        assert!(crate::vpn_profile::subscription_url(
            "https://feed.test/list?key=synthetic"
        ));
        assert!(Feed::parse(&vec![b'a'; MAX_FEED + 1]).is_none());
        for extra in [
            "&flow=xtls-rprx-vision",
            "&allowInsecure=true",
            "&security=reality",
            "&sni=other.test",
            "%0aDNS=192.0.2.1",
        ] {
            let link = format!("vless://{UUID}@{SERVER}:443?security=tls&sni=edge.test{extra}");
            assert!(Feed::parse(link.as_bytes()).is_none());
            let stats = Feed::parse_with_stats(link.as_bytes()).unwrap();
            assert!(stats.nodes.is_empty());
            assert_eq!(stats.skipped, 1);
        }
    }
}
