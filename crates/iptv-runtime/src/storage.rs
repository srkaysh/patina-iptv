//! Native private-directory protection shared by startup and recovery tests.
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

/// Serializes catalog file replacement, startup restore activation, and store
/// opens across independent owners sharing the same private storage directory.
pub fn with_directory_replacement<T>(directory: &Path, run: impl FnOnce() -> T) -> T {
    static REPLACEMENT: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
    let gate = {
        let mut gates = REPLACEMENT
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gates.retain(|_, gate| gate.strong_count() > 0);
        if let Some(gate) = gates.get(directory).and_then(Weak::upgrade) {
            gate
        } else {
            let gate = Arc::new(Mutex::new(()));
            gates.insert(directory.to_owned(), Arc::downgrade(&gate));
            gate
        }
    };
    let _guard = gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    run()
}

/// The application data directory's subdirectory for this computer's
/// diagnostics: the desktop log (`patina.log` and its rotations) and the
/// last crash report. They are not in backups, and a restore keeps them.
pub const DIAGNOSTICS_DIR: &str = "diagnostics";

/// Linux's opt-in library key. Restores preserve this device's copy.
pub const LIBRARY_FILE_KEY: &str = "iptv.sqlite.file-key";

/// Device-local encrypted profile and requested routing policy. Only the
/// current device's copies survive a restore. Neither is a backup entry.
pub const VPN_PROFILE: &str = "wireguard.v1";
pub const VPN_ENABLED: &str = "vpn-enabled.v1";

pub fn sibling(root: &Path, suffix: &str) -> PathBuf {
    root.with_file_name(format!(
        "{}.{}",
        root.file_name().unwrap_or_default().to_string_lossy(),
        suffix
    ))
}

/// Correct old installations too. Never follow a link out of private storage.
pub fn protect_directory(path: &Path, exclude: fn(&Path) -> io::Result<()>) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    protect_tree(path)?;
    exclude(path)
}

fn protect_tree(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject junctions and all other reparse points, not just symlinks.
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "App storage contains a reparse point",
            ));
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "App storage contains a symbolic link",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if metadata.is_dir() { 0o700 } else { 0o600 }),
        )?;
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            protect_child(&entry?.path())?;
        }
    }
    Ok(())
}

fn protect_child(path: &Path) -> io::Result<()> {
    match protect_tree(path) {
        // An atomic writer may publish or remove this entry after read_dir listed it.
        Err(error) if child_disappeared(&error) => Ok(()),
        result => result,
    }
}

fn child_disappeared(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        // ERROR_DELETE_PENDING identifies deletion specifically. CreateFile can
        // also report ERROR_ACCESS_DENIED, which cannot distinguish permissions.
        const ERROR_DELETE_PENDING: i32 = 303;
        if error.raw_os_error() == Some(ERROR_DELETE_PENDING) {
            return true;
        }
    }
    error.kind() == io::ErrorKind::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renamed_child_does_not_fail_permission_protection() {
        let directory = tempfile::tempdir().unwrap();
        let temp = directory.path().join("settings.json.tmp");
        let published = directory.path().join("settings.json");
        fs::write(&temp, b"{}").unwrap();
        let listed_path = fs::read_dir(directory.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(listed_path, temp);

        fs::rename(temp, &published).unwrap();

        protect_child(&listed_path).unwrap();
        assert_eq!(fs::read(published).unwrap(), b"{}");
    }

    #[test]
    fn permission_errors_do_not_mean_a_child_disappeared() {
        assert!(!child_disappeared(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        #[cfg(windows)]
        assert!(child_disappeared(&io::Error::from_raw_os_error(303)));
    }

    #[test]
    fn a_missing_root_still_fails_permission_protection() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("missing");
        assert_eq!(
            protect_tree(&root).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
