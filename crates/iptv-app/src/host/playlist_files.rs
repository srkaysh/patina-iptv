//! Picking a playlist file the app can read again (#551).
//!
//! Where a platform can keep access to a picked file (a desktop path, an
//! Android document with a persisted read grant), [`pick`] answers its
//! [`PickedOrigin`] and [`documents`] gives the runtime the
//! [`Documents`](iptv_runtime::file_host::documents::Documents) that copies it again
//! on refresh. Elsewhere [`available`] is false and the wizard keeps a
//! one-time copy of the picked file, as before.

#[cfg(not(target_family = "wasm"))]
use std::sync::Arc;

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod desktop;

/// A picked playlist file: what to read it from again, and its display
/// name (never a path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PickedOrigin {
    /// Desktop: an absolute path. Android: a `content://` document URI the
    /// app holds a persisted read grant for. Kept as a secret: it can name
    /// the user's folders.
    pub origin: String,
    /// The file's name, for the playlist's default name and the copy.
    pub name: String,
}

/// Whether this device can pick a playlist file and read it again later.
/// False on a TV without a real document picker, in browsers and on hosts
/// not wired yet.
pub(crate) fn available() -> bool {
    #[cfg(target_os = "android")]
    return android::available();
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    return true;
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        target_os = "windows"
    )))]
    false
}

/// The platform's linking picker cannot show here after all.
pub(crate) struct NoDialog;

/// Shows the platform's picker for one playlist file. `Ok(None)`:
/// cancelled.
async fn pick() -> Result<Option<PickedOrigin>, NoDialog> {
    #[cfg(target_os = "android")]
    return Ok(android::pick().await);
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    return desktop::pick().await;
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        target_os = "windows"
    )))]
    Err(NoDialog)
}

/// A playlist file the user chose, kept in the app's private storage.
pub(crate) struct Chosen {
    /// Its private copy: the playlist's location.
    pub path: String,
    /// Where it is read again on refresh; `None` for a one-time copy, on a
    /// device that cannot read picked files again.
    pub origin: Option<String>,
}

/// A playlist file the user chose, whose private copy is still being written.
pub(crate) struct Picking {
    /// The file's name (never a path), known as soon as the picker answers.
    pub name: String,
    /// Resolves when the copy is kept: `None` when it could not be (logged).
    /// Nothing waits on the store for it from outside: whoever needs the
    /// copy awaits this future.
    pub saved: std::pin::Pin<Box<dyn std::future::Future<Output = Option<Chosen>>>>,
}

/// Lets the user choose a playlist file and keeps it: linked to where it
/// was picked when this device can read it again, else a one-time copy.
/// `None`: cancelled, or it could not be kept (logged).
pub(crate) async fn choose(runtime: &std::rc::Rc<iptv_runtime::Runtime>) -> Option<Chosen> {
    begin(std::rc::Rc::clone(runtime)).await?.saved.await
}

/// Like [`choose`], but answers as soon as the picker has: the file's name
/// now, its kept copy when [`Picking::saved`] resolves. `None`: cancelled.
pub(crate) async fn begin(runtime: std::rc::Rc<iptv_runtime::Runtime>) -> Option<Picking> {
    if available()
        && let Ok(picked) = pick().await
    {
        let picked = picked?;
        let name = picked.name.clone();
        return Some(Picking {
            name,
            saved: Box::pin(async move {
                #[cfg(feature = "test-support")]
                runtime.wait_boundary_delay("file_picks", "keep_file").await;
                match runtime
                    .keep_playlist_origin(&picked.origin, &picked.name)
                    .await
                {
                    Ok(path) => Some(Chosen {
                        path,
                        origin: Some(picked.origin),
                    }),
                    Err(e) => {
                        log::warn!("iptv playlist file: keeping the file failed: {e}");
                        None
                    }
                }
            }),
        });
    }
    #[cfg(feature = "test-support")]
    runtime
        .wait_boundary_delay("file_picks", "pick_files")
        .await;
    let files =
        nsh_core::element::pick_files(nsh_core::picker::FilePickRequest::new(false, 1)).await;
    // With "queued ... for the store worker" in the runtime, this tells
    // whether a picked file that never showed was never answered or never
    // written.
    log::info!(
        "iptv playlist file: the picker answered with {} file(s)",
        files.len()
    );
    let file = files.into_iter().next()?;
    Some(Picking {
        name: file.name.clone(),
        saved: Box::pin(async move {
            #[cfg(feature = "test-support")]
            runtime.wait_boundary_delay("file_picks", "keep_file").await;
            runtime
                .keep_picked_file(&file.name, file.data.bytes())
                .await
                .inspect_err(|e| log::warn!("iptv playlist file: keeping the file failed: {e}"))
                .ok()
                .map(|path| Chosen { path, origin: None })
        }),
    })
}

/// The runtime's access to picked files on this host, for
/// [`iptv_runtime::Ports::documents`].
#[cfg(not(target_family = "wasm"))]
pub(crate) fn documents() -> Option<Arc<dyn iptv_runtime::file_host::documents::Documents>> {
    #[cfg(target_os = "android")]
    return android::documents();
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    return desktop::documents();
    #[cfg(not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        target_os = "windows"
    )))]
    None
}
