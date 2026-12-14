//! One device-local VPN profile. The platform root never enters the
//! settings or export paths. Only ciphertext reaches the temporary file.
pub(crate) mod control;
mod engine;

use iptv_net::vpn_profile::{MAX_BYTES, Profile};
use ring::{aead, hkdf};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use zeroize::Zeroizing;

const CONTEXT: &[u8] = b"patina/device/wireguard/v1";
use iptv_runtime::storage::{VPN_PROFILE as FILE, with_directory_replacement};
const SALT: usize = 32;
const LIMIT: usize = MAX_BYTES + 4096 + 2 + SALT + aead::NONCE_LEN + 16;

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
    #[cfg(all(target_os = "linux", not(feature = "test-support")))]
    {
        // Deliberately never fall back to a plaintext library file key.
        let secret = super::catalog_entry()
            .and_then(|entry| entry.get_secret())
            .map(Zeroizing::new)
            .map_err(|_| Unavailable)?;
        super::decode_key(&secret).map_err(|_| Unavailable)?;
        Ok(secret)
    }
}

fn key(root: &[u8], salt: &[u8]) -> Result<aead::LessSafeKey> {
    let secret = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(root);
    let info = [CONTEXT];
    let output = secret
        .expand(&info, &aead::AES_256_GCM)
        .map_err(|_| Unavailable)?;
    Ok(aead::LessSafeKey::new(output.into()))
}

fn seal(root: &[u8], raw: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    Profile::parse(split_record(raw)?.1).map_err(|_| Unavailable)?;
    let mut header = [0; SALT + aead::NONCE_LEN];
    getrandom::fill(&mut header).map_err(|_| Unavailable)?;
    let (salt, iv) = header.split_at(SALT);
    let mut sealed = Zeroizing::new(Vec::with_capacity(LIMIT));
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
    Ok(Zeroizing::new(split_record(&record)?.1.to_vec()))
}

fn read_record(dir: &Path, root: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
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

fn sync(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|_| Unavailable)
}

use crate::host::vpn::{Operation, Status};
fn profile_lock(dir: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(LOCK))
        .map_err(|_| Unavailable)?;
    lock.try_lock().map_err(|_| Unavailable)?;
    Ok(lock)
}

fn inspect(dir: &Path, root: &[u8]) -> Result<Status> {
    let data = read_record(dir, root)?;
    let (url, raw) = split_record(&data)?;
    Profile::parse(raw).map_err(|_| Unavailable)?;
    Ok(match url {
        Some(url) => {
            Status::Subscribed(crate::host::vpn::SecretUrl(Zeroizing::new(url.to_owned())))
        }
        None => Status::Saved,
    })
}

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
    use std::os::unix::fs::MetadataExt;
    let root = root_secret()?;
    // A restore can swap the directory while merging or fetching the key.
    // Keep the identity check and publication in one critical section.
    with_directory_replacement(dir, || {
        let held = reserved.lock.metadata().map_err(|_| Unavailable)?;
        let current = fs::symlink_metadata(dir.join(LOCK)).map_err(|_| Unavailable)?;
        if (held.dev(), held.ino()) != (current.dev(), current.ino())
            || control::requested_locked(dir)
        {
            return Err(Unavailable);
        }
        save(dir, &root, &reserved.raw)
    })?;
    control::refresh();
    Ok(Status::Saved)
}

pub(crate) fn run(dir: &Path, op: Operation) -> Result<Status> {
    let path = dir.join(FILE);
    match op {
        Operation::Inspect => {
            let _lock = profile_lock(dir)?;
            if !path.try_exists().map_err(|_| Unavailable)? {
                return Ok(Status::Empty);
            }
            Ok(root_secret()
                .and_then(|root| inspect(dir, &root))
                .unwrap_or(Status::Unreadable))
        }
        Operation::Subscribe { url, raw, replace } => {
            let root = root_secret()?;
            with_slot(dir, |_lock| subscribe(dir, &root, &url.0, &raw, replace))?;
            control::refresh();
            Ok(Status::Saved)
        }
        Operation::Reserved(reserved) => commit(dir, reserved),
        Operation::Import(raw) => {
            let root = root_secret()?;
            with_slot(dir, |_lock| save(dir, &root, &raw))?;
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
}
