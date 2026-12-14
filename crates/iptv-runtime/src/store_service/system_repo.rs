//! Typed application metadata and history repository.

use super::{Connection, Service, Services, Store, StoreError};
use iptv_search::SearchHistory;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) struct SystemRepo {
    pub(super) services: Services,
}

impl SystemRepo {
    pub(crate) fn load_search_history(
        self,
        legacy: PathBuf,
    ) -> impl Future<Output = Result<Vec<String>, StoreError>> + use<> {
        self.merge_search_history(legacy, SearchHistory::default())
    }

    /// Each admitted session contributes its touches to the latest durable
    /// history. A load also folds in any earlier batch left waiting on a read.
    pub(crate) fn merge_search_history(
        self,
        legacy: PathBuf,
        edits: SearchHistory,
    ) -> impl Future<Output = Result<Vec<String>, StoreError>> + use<> {
        self.services
            .queue_writer_job(move |owner, epoch, connection| {
                if !owner.epochs.permits(epoch) {
                    return Err(super::stale());
                }
                let mut pending = connection
                    .search_edits
                    .take()
                    .filter(|(at, _)| *at == epoch)
                    .map(|(_, changes)| changes)
                    .unwrap_or_default();
                pending.merge(&edits);
                let result = owner.write(epoch, connection, |store| {
                    let saved = store.search_history()?;
                    let old_file = if owner.ports.file_storage {
                        match std::fs::read(&legacy) {
                            Ok(bytes) => Some(bytes),
                            Err(error)
                                if saved.is_empty()
                                    && error.kind() != std::io::ErrorKind::NotFound =>
                            {
                                return Err(StoreError::Unavailable(
                                    "legacy search history could not be read",
                                ));
                            }
                            Err(_) => None,
                        }
                    } else {
                        None
                    };
                    let imported = if saved.is_empty()
                        && let Some(bytes) = &old_file
                    {
                        serde_json::from_slice::<Vec<String>>(bytes).unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let list = if imported.is_empty() && pending.is_empty() {
                        saved
                    } else {
                        let mut merged = SearchHistory::from_list(
                            saved.into_iter().chain(imported),
                            SearchHistory::DEFAULT_CAPACITY,
                        );
                        merged.merge(&pending);
                        let list = merged.to_list();
                        // The baseline was read. A write error can have an
                        // ambiguous outcome, so never replay this batch.
                        pending.clear();
                        store.set_search_history(&list)?;
                        list
                    };
                    if old_file.is_some()
                        && let Err(error) = std::fs::remove_file(&legacy)
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        log::warn!(
                            "iptv search: could not delete the old recent searches file ({})",
                            error.kind()
                        );
                    }
                    Ok(list)
                });
                if !pending.is_empty() {
                    connection.search_edits = Some((epoch, pending));
                }
                result
            })
    }

    pub(crate) fn set_search_history(
        self,
        history: Vec<String>,
    ) -> impl Future<Output = Result<(), StoreError>> + use<> {
        self.replace_search_history(history, None)
    }

    pub(crate) fn clear_search_history(
        self,
        legacy: PathBuf,
    ) -> impl Future<Output = Result<(), StoreError>> + use<> {
        self.replace_search_history(Vec::new(), Some(legacy))
    }

    fn replace_search_history(
        self,
        history: Vec<String>,
        legacy: Option<PathBuf>,
    ) -> impl Future<Output = Result<(), StoreError>> + use<> {
        self.services
            .queue_writer_job(move |owner, epoch, connection| {
                if !owner.epochs.permits(epoch) {
                    return Err(super::stale());
                }
                connection.search_edits = None;
                owner.write(epoch, connection, |store| {
                    store.set_search_history(&history)?;
                    if let Some(legacy) = legacy.filter(|_| owner.ports.file_storage)
                        && let Err(error) = std::fs::remove_file(legacy)
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        return Err(StoreError::Unavailable(
                            "legacy search history could not be removed",
                        ));
                    }
                    Ok(())
                })
            })
    }
}

impl Service {
    /// A host that keeps the store persists what the last writer job
    /// committed (natively the file is the persistence: nothing to do).
    pub(crate) fn persist(&self, store: &Store) {
        let Some(host) = &self.ports.store_host else {
            return;
        };
        let me = self.me.get().cloned().unwrap_or_default();
        host.committed(
            store,
            Arc::new(move || {
                if let Some(service) = me.upgrade() {
                    service.queue_persist();
                }
            }),
        );
    }

    /// Persists again on the writer, after what is queued there.
    fn queue_persist(self: &Arc<Self>) {
        let owner = self.clone();
        let _ = self
            .writer
            .queue(Box::new(move |connection: &mut Connection| {
                if let Some(store) = &connection.store {
                    owner.persist(store);
                }
            }));
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::{Arc, SearchHistory};

    #[test]
    fn search_history_survives_failure_before_the_store_operation_runs() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let directory = tempfile::tempdir().unwrap();
        let locked = Arc::new(AtomicBool::new(true));
        let fail = locked.clone();
        let owner = crate::Runtime::new(crate::Ports::new(directory.path().into(), move |_| {
            if fail.load(Ordering::SeqCst) {
                return Err(crate::Error::unavailable("synthetic locked key store"));
            }
            Ok(crate::model::DatabaseKey::from_bytes([0x47; 32]))
        }));
        owner.start_services();
        let legacy = directory.path().join("history.json");
        let services = owner.services();
        services.block_on(async {
            let batch = SearchHistory::from_list(["new"], 20);
            assert!(
                services
                    .system()
                    .merge_search_history(legacy.clone(), batch)
                    .await
                    .is_err()
            );
            locked.store(false, Ordering::SeqCst);
            services.call_at_startup(|_| Ok(())).await.unwrap();
            assert_eq!(
                services.system().load_search_history(legacy).await.unwrap(),
                ["new"]
            );
        });
        assert!(owner.drain_services());
    }
}
