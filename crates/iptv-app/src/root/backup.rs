//! Cross-feature root operations for backup availability and export/restore.

use nsh_core::prelude::Owner;

use crate::stores::backup::{BackupStore, Pickers, settings_offer};
use crate::stores::window::{WindowLookup, WindowSet};

fn initial_host_pickers() -> Pickers {
    #[cfg(feature = "test-support")]
    if let Some(pickers) = crate::stores::backup::test_pickers_override() {
        return pickers;
    }
    Pickers::of(crate::host::PLATFORM)
}

fn store(window: WindowLookup) -> Option<BackupStore> {
    window.main(|main| main.backup)
}

fn current_store() -> Option<BackupStore> {
    store(Owner::current().run(WindowSet::lookup))
}

pub(crate) fn pickers() -> Pickers {
    current_store().map_or_else(initial_host_pickers, |store| store.pickers())
}

pub(crate) fn offered(key: &str) -> bool {
    current_store().map_or_else(
        || {
            if !crate::host::HAS_WORKERS {
                return false;
            }
            settings_offer(key, initial_host_pickers(), || {
                crate::wiring::runtime_owner::runtime().restore_is_pending()
            })
        },
        |store| store.offered(key),
    )
}

pub(crate) fn probe_pickers(ui: nsh_core::prelude::Owner) {
    if let Some(store) = store(ui.run(WindowSet::lookup)) {
        store.probe_pickers();
    }
}

pub(crate) fn export(ui: nsh_core::prelude::Owner) {
    if let Some(store) = store(ui.run(WindowSet::lookup)) {
        store.export();
    }
}

pub(crate) fn request_restore(ui: nsh_core::prelude::Owner) {
    if let Some(store) = store(ui.run(WindowSet::lookup)) {
        store.request_restore();
    }
}
