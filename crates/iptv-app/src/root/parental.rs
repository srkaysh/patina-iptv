//! Parental entry points for the active window.

use iptv_core::parental::Target;
use nsh_core::prelude::Owner;

use crate::stores::{
    parental::ParentalStore,
    window::{WindowLookup, WindowSet},
};

fn store(window: WindowLookup) -> Option<ParentalStore> {
    window.parental()
}

/// Always re-resolve durable ancestry before executing a content action.
pub(crate) fn request(owner: Owner, target: Target, done: impl FnOnce() + 'static) {
    request_if(owner, target, || true, done);
}

/// A superseded content choice must not open a late PIN prompt or resume it.
pub(crate) fn request_if(
    owner: Owner,
    target: Target,
    current: impl Fn() -> bool + 'static,
    done: impl FnOnce() + 'static,
) {
    if let Some(parental) = store(owner.run(WindowSet::lookup)) {
        parental.request_if(target, current, done);
    }
}

/// Presents the settings PIN in the requesting window.
pub(crate) fn protected_settings(owner: Owner, then: impl FnOnce() + 'static) {
    if let Some(parental) = store(owner.run(WindowSet::lookup)) {
        parental.protected_settings(then);
    }
}

/// The window hides (the main window closing while recordings run): the
/// PIN prompt and any verification in flight retire now.
pub(crate) fn hidden(owner: Owner) {
    if let Some(parental) = store(owner.run(WindowSet::lookup)) {
        parental.hidden();
    }
}
