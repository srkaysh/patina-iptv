//! One device-local VPN profile. The platform root never enters the
//! settings or export paths. Only ciphertext reaches the temporary file.
pub(crate) mod control;
mod engine;

use iptv_net::{
    subscription::{MAX_FEED, Node},
    vpn_profile::{MAX_BYTES, Profile},
};
use ring::{aead, hkdf};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    net::IpAddr,
    path::Path,
};
use zeroize::Zeroizing;

const CONTEXT: &[u8] = b"patina/device/wireguard/v1";

/// Never follow a final symlink (on Windows, any reparse point) and never
/// block opening a FIFO. Profile files are plain files in the app directory.
fn guarded(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: open the link itself, not its target.
        options.custom_flags(0x0020_0000)
    }
}

/// Owner-only creation. Windows files inherit the user-profile directory's ACL.
fn owner_only(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600)
    }
    #[cfg(windows)]
    options
}

/// Whether `held` is still the file at `path`, without following a link there.
pub(super) fn is_same_file(held: &File, path: &Path) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let held = held.metadata().map_err(|_| Unavailable)?;
        let current = fs::symlink_metadata(path).map_err(|_| Unavailable)?;
        Ok((held.dev(), held.ino()) == (current.dev(), current.ino()))
    }
    #[cfg(windows)]
    {
        let current = guarded(OpenOptions::new().read(true))
            .open(path)
            .map_err(|_| Unavailable)?;
        let held = same_file::Handle::from_file(held.try_clone().map_err(|_| Unavailable)?)
            .map_err(|_| Unavailable)?;
        let current = same_file::Handle::from_file(current).map_err(|_| Unavailable)?;
        Ok(held == current)
    }
}
use iptv_runtime::storage::{VPN_PROFILE as FILE, with_directory_replacement};
const SALT: usize = 32;
// Allow cached subscription server lists up to worst-case JSON expansion of MAX_FEED.
const LIMIT: usize = MAX_FEED * 2 + MAX_BYTES + 8192 + 2 + SALT + aead::NONCE_LEN + 16;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unavailable;
type Result<T> = std::result::Result<T, Unavailable>;

fn root_secret() -> Result<Zeroizing<Vec<u8>>> {
    #[cfg(feature = "test-support")]
    {
        // Isolated tests must never contact the user's keyring.
        super::TEST_KEY
            .get()
            .map(|bytes| Zeroizing::new(bytes.to_vec()))
            .ok_or(Unavailable)
    }
    #[cfg(all(target_os = "android", not(feature = "test-support")))]
    {
        super::android::vpn_root()
            .map(|bytes| Zeroizing::new(bytes.to_vec()))
            .ok_or(Unavailable)
    }
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", windows),
        not(feature = "test-support")
    ))]
    {
        // Deliberately never fall back to a plaintext library file key.
        vetted_root(super::catalog_entry().and_then(|entry| entry.get_secret()))
    }
}

/// The catalog key from the platform credential store (Secret Service, the
/// macOS Keychain or Windows Credential Manager), or nothing. Only a key the
/// catalog itself would accept roots the profile key.
#[cfg(any(
    test,
    all(
        any(target_os = "linux", target_os = "macos", windows),
        not(feature = "test-support")
    )
))]
fn vetted_root<E>(stored: std::result::Result<Vec<u8>, E>) -> Result<Zeroizing<Vec<u8>>> {
    let secret = stored.map(Zeroizing::new).map_err(|_| Unavailable)?;
    super::decode_key(&secret).map_err(|_| Unavailable)?;
    Ok(secret)
}

fn key(root: &[u8], salt: &[u8]) -> Result<aead::LessSafeKey> {
    let secret = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(root);
    let info = [CONTEXT];
    let output = secret
        .expand(&info, &aead::AES_256_GCM)
        .map_err(|_| Unavailable)?;
    Ok(aead::LessSafeKey::new(output.into()))
}

struct CachedRecord {
    url: Option<Zeroizing<String>>,
    dns: Option<IpAddr>,
    selected: usize,
    nodes: Vec<(String, Zeroizing<String>)>,
    raw: Zeroizing<Vec<u8>>,
}

fn encode_v2(rec: &CachedRecord) -> Result<Zeroizing<Vec<u8>>> {
    let mut json = Zeroizing::new(Vec::with_capacity(rec.raw.len() + 256));
    json.push(b'{');
    if let Some(url) = &rec.url {
        json.extend_from_slice(b"\"url\":");
        serde_json::to_writer(&mut *json, url.as_str()).map_err(|_| Unavailable)?;
        json.push(b',');
    }
    if let Some(dns) = rec.dns {
        json.extend_from_slice(b"\"dns\":");
        serde_json::to_writer(&mut *json, &dns.to_string()).map_err(|_| Unavailable)?;
        json.push(b',');
    }
    json.extend_from_slice(format!("\"selected\":{},\"nodes\":[", rec.selected).as_bytes());
    for (i, (label, body)) in rec.nodes.iter().enumerate() {
        if i > 0 {
            json.push(b',');
        }
        json.extend_from_slice(b"{\"label\":");
        serde_json::to_writer(&mut *json, label.as_str()).map_err(|_| Unavailable)?;
        json.extend_from_slice(b",\"body\":");
        serde_json::to_writer(&mut *json, body.as_str()).map_err(|_| Unavailable)?;
        json.push(b'}');
    }
    json.extend_from_slice(b"],\"raw\":");
    let raw_str = std::str::from_utf8(&rec.raw).map_err(|_| Unavailable)?;
    serde_json::to_writer(&mut *json, raw_str).map_err(|_| Unavailable)?;
    json.push(b'}');
    let mut out = Zeroizing::new(Vec::with_capacity(json.len() + 2));
    out.push(0);
    out.push(2);
    out.extend_from_slice(&json);
    Ok(out)
}

fn decode_v2(rest: &[u8]) -> Result<CachedRecord> {
    let value: serde_json::Value = serde_json::from_slice(rest).map_err(|_| Unavailable)?;
    let url = match value.get("url").and_then(|v| v.as_str()) {
        Some(u) => {
            if !iptv_net::vpn_profile::subscription_url(u) {
                return Err(Unavailable);
            }
            Some(Zeroizing::new(u.to_owned()))
        }
        None => None,
    };
    let dns = match value.get("dns").and_then(|v| v.as_str()) {
        Some(s) => Some(s.parse::<IpAddr>().map_err(|_| Unavailable)?),
        None => None,
    };
    let selected = value.get("selected").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let raw_str = value
        .get("raw")
        .and_then(|v| v.as_str())
        .ok_or(Unavailable)?;
    let raw = Zeroizing::new(raw_str.as_bytes().to_vec());
    Profile::parse(&raw).map_err(|_| Unavailable)?;
    let mut nodes = Vec::new();
    if let Some(arr) = value.get("nodes").and_then(|v| v.as_array()) {
        for item in arr {
            let label = item
                .get("label")
                .and_then(|v| v.as_str())
                .ok_or(Unavailable)?
                .to_owned();
            let body = Zeroizing::new(
                item.get("body")
                    .and_then(|v| v.as_str())
                    .ok_or(Unavailable)?
                    .to_owned(),
            );
            nodes.push((label, body));
        }
    }
    Ok(CachedRecord {
        url,
        dns,
        selected,
        nodes,
        raw,
    })
}

fn parse_record(record: &[u8]) -> Result<CachedRecord> {
    if let Some(rest) = record.strip_prefix(&[0, 2]) {
        return decode_v2(rest);
    }
    let (url, raw) = split_record(record)?;
    Profile::parse(raw).map_err(|_| Unavailable)?;
    Ok(CachedRecord {
        url: url.map(|u| Zeroizing::new(u.to_owned())),
        dns: None,
        selected: 0,
        nodes: Vec::new(),
        raw: Zeroizing::new(raw.to_vec()),
    })
}

fn seal(root: &[u8], raw: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    parse_record(raw)?;
    let total = raw
        .len()
        .checked_add(SALT + aead::NONCE_LEN + 16)
        .ok_or(Unavailable)?;
    if total > LIMIT {
        return Err(Unavailable);
    }
    let mut header = [0; SALT + aead::NONCE_LEN];
    getrandom::fill(&mut header).map_err(|_| Unavailable)?;
    let (salt, iv) = header.split_at(SALT);
    let mut sealed = Zeroizing::new(Vec::with_capacity(total));
    sealed.extend_from_slice(&header);
    sealed.extend_from_slice(raw);
    let tag = key(root, salt)?
        .seal_in_place_separate_tag(
            aead::Nonce::try_assume_unique_for_key(iv).map_err(|_| Unavailable)?,
            aead::Aad::from(CONTEXT),
            &mut sealed[header.len()..],
        )
        .map_err(|_| Unavailable)?;
    sealed.extend_from_slice(tag.as_ref());
    Ok(sealed)
}

fn load(dir: &Path, root: &[u8]) -> Result<Profile> {
    Profile::parse(&raw_profile(dir, root)?).map_err(|_| Unavailable)
}

// Bare profiles remain readable. The encrypted envelope is only constructed
// locally, so a downloaded file can never redirect future refreshes.
fn split_record(record: &[u8]) -> Result<(Option<&str>, &[u8])> {
    let Some(rest) = record.strip_prefix(&[0]) else {
        return Ok((None, record));
    };
    let end = rest.iter().position(|b| *b == 0).ok_or(Unavailable)?;
    let url = std::str::from_utf8(&rest[..end]).map_err(|_| Unavailable)?;
    if !iptv_net::vpn_profile::subscription_url(url) {
        return Err(Unavailable);
    }
    Ok((Some(url), &rest[end + 1..]))
}

fn raw_profile(dir: &Path, root: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let record = read_record(dir, root)?;
    Ok(parse_record(&record)?.raw)
}

fn read_record(dir: &Path, root: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
    let file = guarded(OpenOptions::new().read(true))
        .open(dir.join(FILE))
        .map_err(|_| Unavailable)?;
    if !file.metadata().map_err(|_| Unavailable)?.is_file() {
        return Err(Unavailable);
    }
    file.take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Unavailable)?;
    if !(SALT + aead::NONCE_LEN + 16..=LIMIT).contains(&bytes.len()) {
        return Err(Unavailable);
    }
    let (header, body) = bytes.split_at_mut(SALT + aead::NONCE_LEN);
    let (salt, iv) = header.split_at(SALT);
    let raw = key(root, salt)?
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(iv).map_err(|_| Unavailable)?,
            aead::Aad::from(CONTEXT),
            body,
        )
        .map_err(|_| Unavailable)?;
    Ok(Zeroizing::new(raw.to_vec()))
}

fn save(dir: &Path, root: &[u8], raw: &[u8]) -> Result<()> {
    Profile::parse(raw).map_err(|_| Unavailable)?;
    publish(dir, root, raw, false)
}

fn publish(dir: &Path, root: &[u8], raw: &[u8], replace: bool) -> Result<()> {
    let sealed = seal(root, raw)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| Unavailable)?;
    tmp.write_all(&sealed).map_err(|_| Unavailable)?;
    tmp.as_file().sync_all().map_err(|_| Unavailable)?;
    if replace {
        tmp.persist(dir.join(FILE))
    } else {
        tmp.persist_noclobber(dir.join(FILE))
    }
    .map_err(|_| Unavailable)?;
    sync(dir)?;
    load(dir, root).map(drop)
}

// NTFS cannot open a directory like a file, and has no directory fsync.
#[cfg(windows)]
fn sync(_: &Path) -> Result<()> {
    Ok(())
}

#[cfg(not(windows))]
fn sync(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|_| Unavailable)
}

use crate::host::vpn::{CachedNode, Operation, Status, VpnSummary};
fn profile_lock(dir: &Path) -> Result<File> {
    let lock = guarded(owner_only(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
    ))
    .open(dir.join(LOCK))
    .map_err(|_| Unavailable)?;
    lock.try_lock().map_err(|_| Unavailable)?;
    Ok(lock)
}

fn inspect(dir: &Path, root: &[u8]) -> Result<Status> {
    let data = read_record(dir, root)?;
    let rec = parse_record(&data)?;
    Ok(match rec.url {
        Some(url) => Status::Subscribed(crate::host::vpn::SecretUrl(url)),
        None => Status::Saved,
    })
}

pub(crate) fn summary(dir: &Path) -> Result<VpnSummary> {
    let root = match root_secret() {
        Ok(root) => root,
        Err(_) => {
            return Ok(VpnSummary {
                has_profile: dir.join(FILE).try_exists().unwrap_or(false),
                keyring_unavailable: true,
                ..Default::default()
            });
        }
    };
    with_directory_replacement(dir, || {
        let path = dir.join(FILE);
        let _lock = profile_lock(dir)?;
        if !path.try_exists().map_err(|_| Unavailable)? {
            return Ok(VpnSummary::default());
        }
        let Ok(data) = read_record(dir, &root) else {
            return Ok(VpnSummary {
                has_profile: true,
                unreadable: true,
                ..Default::default()
            });
        };
        let Ok(rec) = parse_record(&data) else {
            return Ok(VpnSummary {
                has_profile: true,
                unreadable: true,
                ..Default::default()
            });
        };
        let Ok(parsed) = Profile::parse(&rec.raw) else {
            return Ok(VpnSummary {
                has_profile: true,
                unreadable: true,
                ..Default::default()
            });
        };
        let servers: Vec<(String, &'static str)> = rec
            .nodes
            .iter()
            .filter_map(|(label, body)| {
                Node::from_cached(label.clone(), body.clone()).map(|n| (n.label, n.protocol))
            })
            .collect();
        let selected_server = (!servers.is_empty()).then(|| rec.selected.min(servers.len() - 1));
        let server_label = selected_server.and_then(|i| servers.get(i).map(|(l, _)| l.clone()));
        let dns = rec.dns.or_else(|| Some(parsed.dns()));
        let dns_from_config = rec.nodes.is_empty() && rec.dns.is_none();
        Ok(VpnSummary {
            has_profile: true,
            unreadable: false,
            keyring_unavailable: false,
            protocol: Some(parsed.protocol()),
            server_label,
            dns,
            dns_from_config,
            has_subscription: rec.url.is_some(),
            servers,
            selected_server,
        })
    })
}

fn save_cached(
    dir: &Path,
    root: &[u8],
    url: Option<&str>,
    nodes: Vec<CachedNode>,
    selected: usize,
    dns: IpAddr,
    replace: bool,
) -> Result<()> {
    if let Some(u) = url
        && !iptv_net::vpn_profile::subscription_url(u)
    {
        return Err(Unavailable);
    }
    let node = nodes.get(selected).ok_or(Unavailable)?;
    let parsed_node =
        Node::from_cached(node.label.clone(), node.body.clone()).ok_or(Unavailable)?;
    let raw = parsed_node.profile(dns).ok_or(Unavailable)?;
    let rec = CachedRecord {
        url: url.map(|u| Zeroizing::new(u.to_owned())),
        dns: Some(dns),
        selected,
        nodes: nodes.into_iter().map(|n| (n.label, n.body)).collect(),
        raw,
    };
    let encoded = encode_v2(&rec)?;
    publish(dir, root, &encoded, replace)
}

fn select_server(dir: &Path, root: &[u8], index: usize) -> Result<()> {
    let data = read_record(dir, root)?;
    let mut rec = parse_record(&data)?;
    let (label, body) = rec.nodes.get(index).ok_or(Unavailable)?;
    let dns = rec
        .dns
        .or_else(|| Profile::parse(&rec.raw).ok().map(|p| p.dns()))
        .unwrap_or(crate::host::vpn::DEFAULT_DNS);
    let node = Node::from_cached(label.clone(), body.clone()).ok_or(Unavailable)?;
    rec.raw = node.profile(dns).ok_or(Unavailable)?;
    rec.selected = index;
    rec.dns = Some(dns);
    let encoded = encode_v2(&rec)?;
    publish(dir, root, &encoded, true)
}

fn update_dns(dir: &Path, root: &[u8], dns: IpAddr) -> Result<()> {
    let data = read_record(dir, root)?;
    let mut rec = parse_record(&data)?;
    if let Some((label, body)) = rec.nodes.get(rec.selected) {
        let node = Node::from_cached(label.clone(), body.clone()).ok_or(Unavailable)?;
        rec.raw = node.profile(dns).ok_or(Unavailable)?;
    } else {
        rec.raw = Profile::with_dns(&rec.raw, dns).ok_or(Unavailable)?;
    }
    rec.dns = Some(dns);
    let encoded = encode_v2(&rec)?;
    publish(dir, root, &encoded, true)
}

#[cfg(test)]
fn subscribe(dir: &Path, root: &[u8], url: &str, raw: &[u8], replace: bool) -> Result<()> {
    Profile::parse(raw).map_err(|_| Unavailable)?;
    if !iptv_net::vpn_profile::subscription_url(url) {
        return Err(Unavailable);
    }
    if replace && split_record(&read_record(dir, root)?)?.0 != Some(url) {
        return Err(Unavailable);
    }
    let mut data = Zeroizing::new(Vec::with_capacity(url.len() + raw.len() + 2));
    data.push(0);
    data.extend_from_slice(url.as_bytes());
    data.push(0);
    data.extend_from_slice(raw);
    publish(dir, root, &data, replace)
}

const LOCK: &str = ".vpn-lock";

pub(crate) struct Reservation {
    lock: File,
    raw: Zeroizing<Vec<u8>>,
}

// Acquire the file lock only after entering the restore guard. Otherwise a
// directory swap can leave us holding a lock on the previous profile slot.
fn with_slot<T>(dir: &Path, action: impl FnOnce(File) -> Result<T>) -> Result<T> {
    with_directory_replacement(dir, || {
        let lock = profile_lock(dir)?;
        if control::requested_locked(dir) {
            return Err(Unavailable);
        }
        action(lock)
    })
}

pub(crate) fn reserve(dir: &Path, raw: Zeroizing<Vec<u8>>) -> Result<Reservation> {
    Profile::parse(&raw).map_err(|_| Unavailable)?;
    // Fetch keys outside the restore guard and never keep one across a merge.
    root_secret()?;
    with_slot(dir, |lock| {
        if !matches!(fs::symlink_metadata(dir.join(FILE)), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(Unavailable);
        }
        Ok(Reservation { lock, raw })
    })
}

fn commit(dir: &Path, reserved: Reservation) -> Result<Status> {
    let root = root_secret()?;
    // A restore can swap the directory while merging or fetching the key.
    // Keep the identity check and publication in one critical section.
    with_directory_replacement(dir, || {
        if !is_same_file(&reserved.lock, &dir.join(LOCK))? || control::requested_locked(dir) {
            return Err(Unavailable);
        }
        save(dir, &root, &reserved.raw)
    })?;
    control::refresh();
    Ok(Status::Saved)
}

// Same as `with_slot`, but permits atomic in-place profile replacement while
// VPN is enabled (immediately followed by `control::reconnect()`).
fn with_live_slot<T>(dir: &Path, action: impl FnOnce(File) -> Result<T>) -> Result<T> {
    with_directory_replacement(dir, || {
        let lock = profile_lock(dir)?;
        action(lock)
    })
}

pub(crate) fn run(dir: &Path, op: Operation) -> Result<Status> {
    let path = dir.join(FILE);
    match op {
        Operation::Inspect => with_directory_replacement(dir, || {
            let _lock = profile_lock(dir)?;
            if !path.try_exists().map_err(|_| Unavailable)? {
                return Ok(Status::Empty);
            }
            Ok(root_secret()
                .and_then(|root| inspect(dir, &root))
                .unwrap_or(Status::Unreadable))
        }),
        Operation::SaveCached {
            url,
            nodes,
            selected,
            dns,
            replace,
        } => {
            let root = root_secret()?;
            if replace {
                with_live_slot(dir, |_lock| {
                    save_cached(
                        dir,
                        &root,
                        url.as_ref().map(|u| u.0.as_str()),
                        nodes,
                        selected,
                        dns,
                        true,
                    )
                })?;
                control::reconnect();
            } else {
                with_slot(dir, |_lock| {
                    save_cached(
                        dir,
                        &root,
                        url.as_ref().map(|u| u.0.as_str()),
                        nodes,
                        selected,
                        dns,
                        false,
                    )
                })?;
            }
            control::refresh();
            Ok(Status::Saved)
        }
        Operation::SelectServer(index) => {
            let root = root_secret()?;
            with_live_slot(dir, |_lock| select_server(dir, &root, index))?;
            control::reconnect();
            Ok(Status::Saved)
        }
        Operation::SetDns(dns) => {
            let root = root_secret()?;
            with_live_slot(dir, |_lock| update_dns(dir, &root, dns))?;
            control::reconnect();
            Ok(Status::Saved)
        }
        Operation::Reconnect => {
            control::reconnect();
            Ok(Status::Saved)
        }
        Operation::Reserved(reserved) => commit(dir, reserved),
        Operation::Import(raw) => {
            let root = root_secret()?;
            with_slot(dir, |_lock| save(dir, &root, &raw))?;
            control::refresh();
            Ok(Status::Saved)
        }
        Operation::ImportReplace(raw) => {
            let root = root_secret()?;
            with_live_slot(dir, |_lock| {
                Profile::parse(&raw).map_err(|_| Unavailable)?;
                publish(dir, &root, &raw, true)
            })?;
            control::reconnect();
            control::refresh();
            Ok(Status::Saved)
        }
        Operation::Delete => {
            with_slot(dir, |_lock| {
                fs::remove_file(path).map_err(|_| Unavailable)?;
                sync(dir)
            })?;
            control::refresh();
            Ok(Status::Empty)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};

    #[test]
    fn only_a_catalog_key_from_the_platform_store_roots_the_profile_key() {
        let stored = "0123456789abcdef".repeat(4).into_bytes();
        let root = vetted_root::<()>(Ok(stored.clone())).unwrap();
        assert_eq!(*root, stored);
        // A missing entry or a locked store is never replaced by a file key.
        assert_eq!(vetted_root::<()>(Err(())).err(), Some(Unavailable));
        // A value the catalog would reject cannot root the profile key.
        for bad in [
            Vec::new(),
            b"0123456789abcdef".repeat(2),
            b"0123456789abcdef".repeat(5),
            b"0123456789ABCDEF".repeat(4),
            b"0123456789abcdeg".repeat(4),
            [7; 32].to_vec(),
        ] {
            assert_eq!(vetted_root::<()>(Ok(bad)).err(), Some(Unavailable));
        }
    }

    #[test]
    fn the_lock_identity_changes_when_the_slot_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOCK);
        let lock = profile_lock(dir.path()).unwrap();
        assert!(is_same_file(&lock, &path).unwrap());
        // Another process holds the lock while the file is held open.
        assert!(profile_lock(dir.path()).is_err());
        fs::rename(&path, dir.path().join("moved")).unwrap();
        // The slot is gone, then it is a different file.
        assert!(is_same_file(&lock, &path).is_err());
        File::create(&path).unwrap();
        assert!(!is_same_file(&lock, &path).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_profile_or_lock_is_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, [0; 128]).unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(FILE)).unwrap();
        assert!(read_record(dir.path(), &[7; 32]).is_err());
        std::os::unix::fs::symlink(&target, dir.path().join(LOCK)).unwrap();
        assert!(profile_lock(dir.path()).is_err());
    }

    #[test]
    fn a_vetted_root_seals_and_a_different_one_cannot_open() {
        let dir = tempfile::tempdir().unwrap();
        let root = vetted_root::<()>(Ok("ab".repeat(32).into_bytes())).unwrap();
        let raw = format!(
            "[Interface]\nAddress=10.0.0.2/32\nPrivateKey={}\nDNS=10.0.0.1\n[Peer]\nEndpoint=192.0.2.1:51820\nPublicKey={}\nAllowedIPs=0.0.0.0/0",
            STANDARD.encode([3; 32]),
            STANDARD.encode([4; 32])
        );
        save(dir.path(), &root, raw.as_bytes()).unwrap();
        assert!(load(dir.path(), &root).is_ok());
        let other = vetted_root::<()>(Ok("cd".repeat(32).into_bytes())).unwrap();
        assert!(load(dir.path(), &other).is_err());
    }
    #[test]
    fn ciphertext_round_trip_and_failure_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let raw = format!(
            "[Interface]\nAddress=10.0.0.2/32\nPrivateKey={}\nDNS=10.0.0.1\n[Peer]\nEndpoint=192.0.2.1:51820\nPublicKey={}\nAllowedIPs=0.0.0.0/0",
            STANDARD.encode([3; 32]),
            STANDARD.encode([4; 32])
        );
        let root = [7; 32];
        let subscription = tempfile::tempdir().unwrap();
        let sub = subscription.path();
        let url = "https://feed.test/synthetic";
        subscribe(sub, &root, url, raw.as_bytes(), false).unwrap();
        let before = fs::read(sub.join(FILE)).unwrap();
        assert!(!before.windows(url.len()).any(|w| w == url.as_bytes()));
        assert!(subscribe(sub, &root, url, b"bad", true).is_err());
        assert!(subscribe(sub, &root, "https://other.test/", raw.as_bytes(), true).is_err());
        assert_eq!(fs::read(sub.join(FILE)).unwrap(), before);
        let updated = raw.replace("51820", "51821");
        subscribe(sub, &root, url, updated.as_bytes(), true).unwrap();
        assert!(raw_profile(sub, &root).unwrap().as_slice() == updated.as_bytes());
        assert!(matches!(
            inspect(sub, &root).unwrap(),
            Status::Subscribed(_)
        ));
        assert!(save(dir.path(), &root, b"bad").is_err());
        assert!(!path.exists());
        save(dir.path(), &root, raw.as_bytes()).unwrap();
        let mut file = fs::read(&path).unwrap();
        assert!(!file.windows(10).any(|w| w == b"PrivateKey"));
        assert_ne!(file, *seal(&root, raw.as_bytes()).unwrap());
        assert!(save(dir.path(), &root, raw.as_bytes()).is_err());
        assert!(
            matches!(load(dir.path(), &root).unwrap(), Profile::WireGuard(w) if w.endpoint.port()==51820)
        );
        assert!(load(dir.path(), &[9; 32]).is_err());
        if let Ok(bind) = std::env::var("PATINA_TEST_LOCAL_IPV4") {
            // Bind locally before using the interface as a synthetic peer.
            // Import deliberately refuses loopback endpoint addresses.
            let socket =
                std::net::UdpSocket::bind((bind.parse::<std::net::Ipv4Addr>().unwrap(), 0))
                    .unwrap();
            let limit = Some(std::time::Duration::from_secs(10));
            socket.set_read_timeout(limit).unwrap();
            let open = || {
                let app = iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                    dir.path().to_owned(),
                    move |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes(root)),
                ));
                app.start_services();
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(iptv_runtime::commands::combined_resume_key(&app))
                    .unwrap();
                assert!(app.drain_services());
            };
            open();
            let local = raw.replace("192.0.2.1:51820", &socket.local_addr().unwrap().to_string());
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let route = runtime.block_on(iptv_net::tunnel::Route::bind()).unwrap();
            let mut handle = engine::start(&route, local.as_bytes()).unwrap();
            let control = handle.socket.as_mut().unwrap();
            control.set_read_timeout(limit).unwrap();
            assert_eq!(
                engine::next(control).unwrap(),
                iptv_core::vpn::VpnState::Connecting
            );
            let mut packet = [0; 2048];
            assert_eq!(socket.recv(&mut packet).unwrap(), 148);
            assert_eq!(
                engine::next(control).unwrap(),
                iptv_core::vpn::VpnState::Blocked
            );
            open();
        }
        file[0] ^= 1;
        fs::write(&path, &file).unwrap();
        assert!(load(dir.path(), &root).is_err());
        fs::write(&path, &file[..20]).unwrap();
        assert!(load(dir.path(), &root).is_err());
        assert_eq!(run(dir.path(), Operation::Delete), Ok(Status::Empty));
        assert!(!path.exists());
    }

    #[test]
    fn v2_cached_servers_dns_update_and_direct_summary_never_panic() {
        let dir = tempfile::tempdir().unwrap();
        let root = [11u8; 32];
        let dns1: IpAddr = "1.1.1.1".parse().unwrap();
        let dns2: IpAddr = "8.8.8.8".parse().unwrap();
        let nodes = vec![
            CachedNode {
                label: "North".into(),
                protocol: "Shadowsocks",
                body: Zeroizing::new(
                    "[Shadowsocks]\nEndpoint=192.0.2.10:8388\nMethod=aes-256-gcm\nPassword=gen-a\n"
                        .into(),
                ),
            },
            CachedNode {
                label: "South".into(),
                protocol: "Shadowsocks",
                body: Zeroizing::new(
                    "[Shadowsocks]\nEndpoint=192.0.2.11:8388\nMethod=aes-256-gcm\nPassword=gen-b\n"
                        .into(),
                ),
            },
        ];
        save_cached(
            dir.path(),
            &root,
            Some("https://feed.test/sub"),
            nodes,
            0,
            dns1,
            false,
        )
        .unwrap();
        let p0 = load(dir.path(), &root).unwrap();
        assert_eq!(p0.protocol(), "Shadowsocks");
        assert_eq!(p0.dns(), dns1);

        select_server(dir.path(), &root, 1).unwrap();
        let p1 = load(dir.path(), &root).unwrap();
        assert_eq!(p1.dns(), dns1);

        update_dns(dir.path(), &root, dns2).unwrap();
        let p2 = load(dir.path(), &root).unwrap();
        assert_eq!(p2.dns(), dns2);

        // Direct WireGuard profile has 0 cached servers — must never underflow.
        let wg_dir = tempfile::tempdir().unwrap();
        let wg = format!(
            "[Interface]\nAddress=10.0.0.2/32\nPrivateKey={}\nDNS=10.0.0.1\n[Peer]\nEndpoint=192.0.2.1:51820\nPublicKey={}\nAllowedIPs=0.0.0.0/0",
            STANDARD.encode([3; 32]),
            STANDARD.encode([4; 32])
        );
        save(wg_dir.path(), &root, wg.as_bytes()).unwrap();
        let rec = parse_record(&read_record(wg_dir.path(), &root).unwrap()).unwrap();
        assert!(rec.nodes.is_empty());
        assert_eq!(
            Profile::parse(&rec.raw).unwrap().dns(),
            "10.0.0.1".parse::<IpAddr>().unwrap()
        );
    }
}
