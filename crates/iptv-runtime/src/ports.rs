//! Platform inputs captured by each runtime and its native workers.
use crate::model::{DatabaseKey, StoreError};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

type KeyBroker = dyn Fn(&Path) -> Result<DatabaseKey, StoreError> + Send + Sync;

/// Fills a buffer with random bytes from the platform's secure source.
pub type Entropy = fn(&mut [u8]) -> io::Result<()>;

/// Why the recording host should post an incomplete-capture alert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingFailure {
    /// The capture failed or ended with incomplete media.
    Unexpected,
    /// The TV was already in standby when the capture worker took the job.
    TvStandby,
}

#[derive(Clone)]
pub struct Ports {
    pub cast: Option<Arc<dyn crate::cast::port::Port>>,
    pub native_cast: Option<Arc<dyn crate::cast::port::NativePort>>,
    pub directory: PathBuf,
    /// Native host keeps recording independently of UI engine ownership.
    pub background_recordings: bool,
    /// Whether a capture is running or due, so the host keeps running for
    /// it (Android's foreground service and its watchdog alarm, a desktop's
    /// idle-sleep hold) or lets go. Runs on a native worker; returns once
    /// the host has applied it.
    pub recording_schedule: fn(bool),
    /// An active capture failed or ended with incomplete media. The host
    /// may notify a viewer in the background. No recording metadata crosses.
    pub recording_failed: fn(RecordingFailure),
    /// Read whether TV standby currently prevents a capture from opening
    /// or resuming. Runs on a native blocking worker.
    pub recording_standby: Option<fn() -> bool>,
    /// Default for a profile with no explicit Sports preference.
    pub sports_default: fn() -> bool,
    /// Whether this host provides foreground delivery of Sports reminders.
    pub sports_reminder_delivery: iptv_core::sports::reminders::Delivery,
    pub database_key: Arc<KeyBroker>,
    pub exclude_from_backup: fn(&Path) -> io::Result<()>,
    pub startup_mark: fn(&'static str, String),
    /// Makes the network clients of imports, browsing and link resolves.
    pub network: Arc<dyn crate::network::Network>,
    /// Runs store lanes, workers and each owner's tasks.
    pub execution: Arc<dyn crate::execution::Execution>,
    /// Random bytes for salts, recovery codes and private identities.
    pub entropy: Entropy,
    /// The private directory is a file-system directory this process must
    /// hold alone: it is locked against other instances and a scheduled
    /// restore is activated in it at startup. A browser host keeps its
    /// storage in one Worker and has neither, so it sets this false.
    pub file_storage: bool,
    /// Opens and persists the store in place of the encrypted file in
    /// `directory` (a browser's memory files), and publishes on a copy
    /// in slices. `None` natively.
    pub store_host: Option<Arc<dyn crate::store_host::StoreHost>>,
    /// Keeps the app's small files (settings, last channels) in place of
    /// files in `directory` (a browser's IndexedDB). `None` natively.
    pub file_host: Option<Arc<dyn crate::file_host::FileHost>>,
    /// Copies picked playlist files again from where they were picked
    /// ([`crate::file_host::documents`]). `None`: file playlists are saved copies only.
    pub documents: Option<Arc<dyn crate::file_host::documents::Documents>>,
}

impl Ports {
    /// The ports of a host that supplies its own network, execution and entropy.
    pub fn with_adapters(
        directory: PathBuf,
        database_key: impl Fn(&Path) -> Result<DatabaseKey, StoreError> + Send + Sync + 'static,
        network: Arc<dyn crate::network::Network>,
        execution: Arc<dyn crate::execution::Execution>,
        entropy: Entropy,
    ) -> Self {
        Self {
            cast: None,
            native_cast: None,
            directory,
            background_recordings: false,
            recording_schedule: |_| {},
            recording_failed: |_| {},
            recording_standby: None,
            sports_default: || false,
            sports_reminder_delivery: iptv_core::sports::reminders::Delivery::Unavailable,
            database_key: Arc::new(database_key),
            exclude_from_backup: |_| Ok(()),
            startup_mark: |_, _| {},
            network,
            execution,
            entropy,
            file_storage: true,
            store_host: None,
            file_host: None,
            documents: None,
        }
    }
}
