//! Library keys use the platform broker, with an explicit file-key option on Linux.
//! Blocking platform credential access runs exclusively on the store worker.
use std::path::Path;

use iptv_runtime::{Error, model::DatabaseKey};
#[cfg(all(any(target_os = "linux", windows), not(feature = "test-support")))]
mod cast_store;
#[cfg(all(any(target_os = "linux", windows), not(feature = "test-support")))]
pub(super) use cast_store::CastStore;
#[cfg(all(target_os = "linux", not(feature = "test-support")))]
mod linux;
#[cfg(all(
    any(target_os = "macos", target_os = "ios", windows),
    not(feature = "test-support")
))]
use keyring::Entry;
#[cfg(all(target_os = "linux", not(feature = "test-support")))]
use linux::Entry;
#[cfg(all(target_os = "linux", not(feature = "test-support")))]
mod file_key;
#[cfg(all(target_os = "linux", not(feature = "test-support")))]
pub(in crate::host) use file_key::enable;

#[cfg(all(target_os = "android", not(feature = "test-support")))]
mod android;

#[cfg(feature = "test-support")]
static TEST_KEY: std::sync::OnceLock<zeroize::Zeroizing<[u8; 32]>> = std::sync::OnceLock::new();

/// Explicit synthetic key injection, absent from production builds.
#[cfg(feature = "test-support")]
pub fn install_test_key(bytes: [u8; 32]) {
    let _ = TEST_KEY.set(zeroize::Zeroizing::new(bytes));
}

/// Bind the key broker to the profile, including requests for staged databases.
pub(super) fn broker(
    directory: &Path,
) -> impl Fn(&Path) -> Result<DatabaseKey, Error> + Send + Sync + 'static {
    #[cfg(all(target_os = "linux", not(feature = "test-support")))]
    {
        let directory = directory.to_owned();
        move |path| platform_key(&directory, path)
    }
    #[cfg(any(not(target_os = "linux"), feature = "test-support"))]
    {
        let _ = directory;
        database_key
    }
}

#[cfg(all(target_os = "linux", not(feature = "test-support")))]
fn catalog_entry() -> Result<Entry, keyring::Error> {
    Entry::new(
        "org.iptv-rs.database",
        "catalog-v1",
        "Patina catalog key".to_owned(),
    )
}

/// The catalog key's Keychain (macOS) or Credential Manager (Windows) entry.
/// The VPN profile key derives from it, so a library file key never suffices.
#[cfg(all(any(target_os = "macos", windows), not(feature = "test-support")))]
fn catalog_entry() -> Result<Entry, keyring::Error> {
    Entry::new("org.iptv-rs.database", "catalog-v1")
}

/// Reads a provisioned key without opening the catalog's key lock or creating an entry.
#[cfg(target_os = "linux")]
pub(super) fn existing_database_key(directory: &Path) -> Result<DatabaseKey, Error> {
    #[cfg(feature = "test-support")]
    {
        database_key(&directory.join("iptv.sqlite"))
    }
    #[cfg(not(feature = "test-support"))]
    {
        if let Some(key) = file_key::read(directory)? {
            return Ok(key);
        }
        let secret = catalog_entry()
            .and_then(|entry| entry.get_secret())
            .map(zeroize::Zeroizing::new)
            .map_err(|_| {
                Error::key_unavailable("the provisioned database key could not be read")
            })?;
        decode_key(&secret)
    }
}

/// Platform credential port. The runtime owns opening and migrating the store.
#[cfg(any(not(target_os = "linux"), feature = "test-support"))]
pub(crate) fn database_key(path: &Path) -> Result<DatabaseKey, Error> {
    #[cfg(feature = "test-support")]
    {
        let _ = path;
        TEST_KEY
            .get()
            .map(|key| DatabaseKey::from_bytes(**key))
            .ok_or(Error::key_unavailable(
                "synthetic database key was not installed",
            ))
    }
    #[cfg(not(feature = "test-support"))]
    {
        platform_key(path)
    }
}

#[cfg(all(target_os = "android", not(feature = "test-support")))]
fn platform_key(_: &Path) -> Result<DatabaseKey, Error> {
    android::database_key()
}

#[cfg(all(
    not(feature = "test-support"),
    any(target_os = "linux", target_os = "macos", target_os = "ios", windows)
))]
fn catalog_lock(path: &Path) -> Result<std::fs::File, Error> {
    let mut lock_name = path.as_os_str().to_owned();
    lock_name.push(".key-lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let lock = options
        .open(Path::new(&lock_name))
        .map_err(|_| Error::key_unavailable("cannot lock the credential broker"))?;
    lock.lock()
        .map_err(|_| Error::key_unavailable("cannot lock the credential broker"))?;
    Ok(lock)
}

#[cfg(all(
    not(feature = "test-support"),
    any(target_os = "linux", target_os = "macos", target_os = "ios", windows)
))]
fn platform_key(
    #[cfg(target_os = "linux")] root: &Path,
    path: &Path,
) -> Result<DatabaseKey, Error> {
    use std::io::Read;
    use zeroize::Zeroizing;

    // Serialize first use across processes, including file-key opt-in.
    #[cfg(target_os = "linux")]
    let _lock = catalog_lock(&root.join("iptv.sqlite"))?;
    #[cfg(not(target_os = "linux"))]
    let _lock = catalog_lock(path)?;
    #[cfg(target_os = "linux")]
    if let Some(key) = file_key::read(root)? {
        return Ok(key);
    }
    #[cfg(target_os = "linux")]
    let entry = catalog_entry();
    #[cfg(not(target_os = "linux"))]
    let entry = Entry::new("org.iptv-rs.database", "catalog-v1");
    let entry = entry.map_err(|error| {
        #[cfg(target_os = "linux")]
        if let Some(error) = linux::recovery_error(&error, root, path) {
            return error;
        }
        let _ = error;
        Error::key_unavailable("platform credential broker could not be opened")
    })?;
    let secret = match entry.get_secret() {
        Ok(secret) => Zeroizing::new(secret),
        Err(keyring::Error::NoEntry) => {
            let mut header = [0; 16];
            match std::fs::File::open(path) {
                Ok(mut file) => {
                    let count = file
                        .read(&mut header)
                        .map_err(|_| Error::unavailable("cannot inspect existing database"))?;
                    if count != 0 && &header != b"SQLite format 3\0" {
                        return Err(Error::key_unavailable(
                            "database key is missing from the platform credential broker",
                        ));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(Error::unavailable("cannot inspect existing database")),
            }
            let mut bytes = Zeroizing::new(vec![0; 32]);
            getrandom::fill(&mut bytes)
                .map_err(|_| Error::unavailable("secure random generator failed"))?;
            // UTF-8 encoding also supports KDE Wallet's Secret Service backend.
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let encoded = Zeroizing::new(
                bytes
                    .iter()
                    .flat_map(|byte| [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]])
                    .collect::<Vec<_>>(),
            );
            entry.set_secret(&encoded).map_err(|error| {
                #[cfg(target_os = "linux")]
                if let Some(error) = linux::recovery_error(&error, root, path) {
                    return error;
                }
                let _ = error;
                Error::key_unavailable("platform credential broker could not save the database key")
            })?;
            encoded
        }
        Err(error) => {
            #[cfg(target_os = "linux")]
            if let Some(error) = linux::recovery_error(&error, root, path) {
                return Err(error);
            }
            let _ = error;
            return Err(Error::key_unavailable(
                "platform credential broker is locked or unavailable",
            ));
        }
    };
    decode_key(&secret)
}

// Also built for tests: the VPN profile key is vetted with it (vpn.rs).
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios", windows))]
#[cfg_attr(feature = "test-support", allow(dead_code))]
fn decode_key(secret: &[u8]) -> Result<DatabaseKey, Error> {
    let mut bytes = [0; 32];
    if secret.len() != bytes.len() * 2 {
        return Err(Error::key_unavailable(
            "platform database key has an invalid length",
        ));
    }
    for (byte, pair) in bytes.iter_mut().zip(secret.as_chunks::<2>().0.iter()) {
        let digit = |value: u8| match value {
            b'0'..=b'9' => Some(value - b'0'),
            b'a'..=b'f' => Some(value - b'a' + 10),
            _ => None,
        };
        let (Some(high), Some(low)) = (digit(pair[0]), digit(pair[1])) else {
            zeroize::Zeroize::zeroize(&mut bytes);
            return Err(Error::key_unavailable(
                "platform database key has an invalid encoding",
            ));
        };
        *byte = (high << 4) | low;
    }
    let key = DatabaseKey::from_bytes(bytes);
    zeroize::Zeroize::zeroize(&mut bytes);
    Ok(key)
}

#[cfg(all(
    not(feature = "test-support"),
    not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "android",
        windows
    ))
))]
fn platform_key(_: &Path) -> Result<DatabaseKey, Error> {
    Err(Error::unavailable(
        "no platform credential broker for this target",
    ))
}

#[cfg(all(test, target_os = "linux", not(feature = "test-support")))]
mod tests {
    use super::*;

    /// Drives a store reply on this thread; the store's worker wakes it.
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        struct Unpark(std::thread::Thread);
        impl std::task::Wake for Unpark {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = std::sync::Arc::new(Unpark(std::thread::current())).into();
        let mut context = std::task::Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            if let std::task::Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
            std::thread::park();
        }
    }

    /// Run only in a new dbus-run-session with an isolated unlocked daemon.
    #[test]
    #[ignore = "requires an isolated Secret Service daemon"]
    fn isolated_secret_service_persists_key_and_reopens_catalog() {
        assert_eq!(
            std::env::var("IPTV_TEST_ISOLATED_BROKER").as_deref(),
            Ok("1")
        );
        super::cast_store::verify_disposable_pairing_store();
        let directory = tempfile::tempdir().unwrap();
        let owner = || {
            std::rc::Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                directory.path().to_owned(),
                broker(directory.path()),
            )))
        };
        let first = owner();
        first.start_services();
        block_on(iptv_runtime::commands::remember_combined_channel(
            &first,
            "synthetic-secret".into(),
        ))
        .unwrap();
        assert!(first.drain_services());
        drop(first);
        let second = owner();
        second.start_services();
        let saved = block_on(iptv_runtime::commands::combined_resume_key(&second)).unwrap();
        assert_eq!(saved.as_deref(), Some("synthetic-secret"));
        assert!(second.drain_services());
        drop(second);
        let path = directory.path().join("iptv.sqlite");
        let encrypted = std::fs::read(&path).unwrap();
        assert!(
            !encrypted
                .windows(16)
                .any(|bytes| bytes == b"synthetic-secret")
        );

        let entry = linux::Entry::new(
            "org.iptv-rs.database",
            "catalog-v1",
            "Patina catalog key".to_owned(),
        )
        .unwrap();
        let original = zeroize::Zeroizing::new(entry.get_secret().unwrap());
        let assert_closed = || {
            let failed = owner();
            failed.start_services();
            assert!(block_on(iptv_runtime::commands::combined_resume_key(&failed)).is_err());
            assert!(failed.drain_services());
            drop(failed);
            assert_eq!(std::fs::read(&path).unwrap(), encrypted);
        };
        // These replacements are synthetic and occur only in the disposable broker.
        entry.set_secret(&[b'0'; 64]).unwrap();
        assert_closed();
        entry.set_secret(b"invalid-key-encoding").unwrap();
        assert_closed();
        entry.delete_secret().unwrap();
        assert_closed();
        assert!(matches!(entry.get_secret(), Err(keyring::Error::NoEntry)));
        entry.set_secret(&original).unwrap();
        let restored = owner();
        restored.start_services();
        assert_eq!(
            block_on(iptv_runtime::commands::combined_resume_key(&restored))
                .unwrap()
                .as_deref(),
            Some("synthetic-secret")
        );
        assert!(restored.drain_services());
        drop(restored);

        // The isolated session has no UI to respond to the unlock prompt.
        entry.lock_collection().unwrap();
        let problem = platform_key(directory.path(), &path).err().unwrap();
        assert_eq!(
            problem.unavailable_reason(),
            Some(crate::host::library_key::LOCKED)
        );
        assert!(file_key::enable(directory.path()).is_err());
        assert!(
            !directory
                .path()
                .join(iptv_runtime::storage::LIBRARY_FILE_KEY)
                .exists()
        );
        assert_closed();
    }

    /// Run on a disposable D-Bus session configured without service activation.
    #[test]
    #[ignore = "requires an isolated D-Bus session with no Secret Service provider"]
    fn isolated_missing_secret_service_requires_explicit_file_key() {
        use std::os::unix::fs::PermissionsExt;

        use crate::host::library_key::{FILE_KEY_EXISTING, NO_KEYRING, NO_KEYRING_NEW};

        assert_eq!(
            std::env::var("IPTV_TEST_ISOLATED_BROKER").as_deref(),
            Ok("1")
        );
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let path = root.join("iptv.sqlite");
        let key_file = root.join(iptv_runtime::storage::LIBRARY_FILE_KEY);
        let open = || platform_key(root, &path);

        assert_eq!(
            open().err().unwrap().unavailable_reason(),
            Some(NO_KEYRING_NEW)
        );
        assert!(!path.exists());
        assert!(!key_file.exists());

        // Even a fully encrypted file whose key is unavailable must be kept.
        let existing =
            iptv_runtime::Runtime::new(iptv_runtime::Ports::new(root.to_owned(), |_| {
                Ok(DatabaseKey::from_bytes([0x73; 32]))
            }));
        existing.start_services();
        block_on(iptv_runtime::commands::combined_resume_key(&existing)).unwrap();
        assert!(existing.drain_services());
        drop(existing);
        let original = std::fs::read(&path).unwrap();
        assert_eq!(open().err().unwrap().unavailable_reason(), Some(NO_KEYRING));
        assert_eq!(
            file_key::enable(root).unwrap_err().unavailable_reason(),
            Some(FILE_KEY_EXISTING)
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!key_file.exists());

        // Simulate the restore window in which the previous DB is set aside.
        let previous = iptv_runtime::storage::sibling(root, "restore-previous");
        std::fs::rename(root, &previous).unwrap();
        std::fs::create_dir(root).unwrap();
        assert_eq!(open().err().unwrap().unavailable_reason(), Some(NO_KEYRING));
        assert!(file_key::enable(root).is_err());
        std::fs::remove_dir_all(&previous).unwrap();

        file_key::enable(root).unwrap();
        assert_eq!(
            std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let owner = || {
            std::rc::Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                root.to_owned(),
                broker(root),
            )))
        };
        let first = owner();
        first.start_services();
        block_on(iptv_runtime::commands::remember_combined_channel(
            &first,
            "synthetic-file-key-channel".into(),
        ))
        .unwrap();
        assert!(first.drain_services());
        drop(first);

        // Repeated consent is idempotent, including after the catalog exists.
        file_key::enable(root).unwrap();
        let second = owner();
        second.start_services();
        assert_eq!(
            block_on(iptv_runtime::commands::combined_resume_key(&second))
                .unwrap()
                .as_deref(),
            Some("synthetic-file-key-channel")
        );
        assert!(second.drain_services());
        drop(second);

        // Activate a real staged restore, which renames the profile while
        // keeping the file key out of the portable backup and staging tree.
        let stage = iptv_runtime::storage::sibling(root, "restore-pending");
        std::fs::create_dir(&stage).unwrap();
        let staged_path = stage.join("iptv.sqlite");
        std::fs::copy(&path, &staged_path).unwrap();
        std::fs::write(
            stage.join("settings.json"),
            iptv_settings::Settings::new().to_json_string(),
        )
        .unwrap();
        let restored = owner();
        assert!((restored.restore_activation())().is_ok());
        assert!(!stage.exists());
        assert!(key_file.is_file());
        restored.start_services();
        assert_eq!(
            block_on(iptv_runtime::commands::combined_resume_key(&restored))
                .unwrap()
                .as_deref(),
            Some("synthetic-file-key-channel")
        );
        assert!(restored.drain_services());
    }
}

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
pub(crate) mod vpn;
