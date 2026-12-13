//! One device-local WireGuard profile. The platform root never enters the
//! settings or export paths. Only ciphertext reaches the temporary file.
use iptv_net::wireguard::{MAX_BYTES, Profile};
use ring::{aead, hkdf};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use zeroize::Zeroizing;

const CONTEXT: &[u8] = b"patina/device/wireguard/v1";
const FILE: &str = "wireguard.v1";
const SALT: usize = 32;
const LIMIT: usize = MAX_BYTES + SALT + aead::NONCE_LEN + 16;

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
    Profile::parse(raw).map_err(|_| Unavailable)?;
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
    Profile::parse(raw).map_err(|_| Unavailable)
}

fn save(dir: &Path, root: &[u8], raw: &[u8]) -> Result<()> {
    let sealed = seal(root, raw)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| Unavailable)?;
    tmp.write_all(&sealed).map_err(|_| Unavailable)?;
    tmp.as_file().sync_all().map_err(|_| Unavailable)?;
    tmp.persist_noclobber(dir.join(FILE))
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
pub(crate) fn run(dir: &Path, op: Operation) -> Result<Status> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(".vpn-lock"))
        .map_err(|_| Unavailable)?;
    lock.try_lock().map_err(|_| Unavailable)?;
    let path = dir.join(FILE);
    match op {
        Operation::Inspect => {
            if !path.try_exists().map_err(|_| Unavailable)? {
                return Ok(Status::Empty);
            }
            Ok(if root_secret().and_then(|root| load(dir, &root)).is_ok() {
                Status::Saved
            } else {
                Status::Unreadable
            })
        }
        Operation::Import(raw) => {
            save(dir, &root_secret()?, &raw)?;
            Ok(Status::Saved)
        }
        Operation::Delete => {
            fs::remove_file(path).map_err(|_| Unavailable)?;
            sync(dir)?;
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
        assert!(save(dir.path(), &root, b"bad").is_err());
        assert!(!path.exists());
        save(dir.path(), &root, raw.as_bytes()).unwrap();
        let mut file = fs::read(&path).unwrap();
        assert!(!file.windows(10).any(|w| w == b"PrivateKey"));
        assert_ne!(file, *seal(&root, raw.as_bytes()).unwrap());
        assert!(save(dir.path(), &root, raw.as_bytes()).is_err());
        assert_eq!(load(dir.path(), &root).unwrap().endpoint.port(), 51820);
        assert!(load(dir.path(), &[9; 32]).is_err());
        file[0] ^= 1;
        fs::write(&path, &file).unwrap();
        assert!(load(dir.path(), &root).is_err());
        fs::write(&path, &file[..20]).unwrap();
        assert!(load(dir.path(), &root).is_err());
        assert_eq!(run(dir.path(), Operation::Delete), Ok(Status::Empty));
        assert!(!path.exists());
    }
}
