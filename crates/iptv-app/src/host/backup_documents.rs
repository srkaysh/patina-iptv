//! Native backup document transport, with caller-owned picker state and labels.
//! On Android its `tv.backup` bridge also picks playlist files (#551,
//! [`crate::host::playlist_files`]).
use std::{fs, path::PathBuf};

use iptv_runtime::backup::{Busy, error::Result};

#[cfg(target_os = "android")]
mod android {
    use super::*;
    use iptv_runtime::backup::error::Context;
    use iptv_runtime::backup::next_document_request;
    use nsh_core::prelude::*;
    use serde_json::{Value, json};
    use std::cell::{Cell, RefCell};
    use std::path::Path;

    enum Document {
        Complete(Option<String>),
        /// A playlist file and the persisted grant to read it again.
        Picked(String, String),
        Canceled,
    }

    thread_local! {
        static REQUEST: Cell<Option<Signal<Value>>> = const { Cell::new(None) };
        static ANSWER: RefCell<Option<(String, futures_channel::oneshot::Sender<Result<Document>>)>> = const { RefCell::new(None) };
        /// Bumped to have the host report its pickers again.
        static PROBE: Cell<Option<Signal<u64>>> = const { Cell::new(None) };
        /// Whether Android resolved a non-stub `ACTION_CREATE_DOCUMENT` (`text/plain`) handler.
        static CREATE_TEXT: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
        /// Whether Android resolved a non-stub `ACTION_SEND` (`text/plain`) handler.
        static SHARE: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
        /// Whether Android resolved a non-stub `ACTION_OPEN_DOCUMENT` picker.
        static OPEN: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
    }
    pub fn probe() {
        if let Some(probe) = PROBE.with(Cell::get) {
            probe.update(|n| *n += 1);
        }
    }
    pub fn create_text_supported() -> bool {
        CREATE_TEXT
            .with(Cell::get)
            .is_some_and(|create| create.get())
    }
    pub fn share_supported() -> bool {
        SHARE.with(Cell::get).is_some_and(|share| share.get())
    }
    /// Whether a real document picker opens files here (reactive; false
    /// until the host first reports, and off the UI thread).
    pub fn open_supported() -> bool {
        OPEN.with(Cell::get).is_some_and(|open| open.get())
    }
    pub fn layer(on_pickers: impl Fn(bool, bool) + 'static) -> impl IntoElement {
        let request = signal(Value::Null);
        REQUEST.with(|slot| slot.set(Some(request)));
        // The host reports its pickers once mounted, and again each time
        // this changes and each time the app resumes: never per frame.
        let probe = signal(0u64);
        PROBE.with(|slot| slot.set(Some(probe)));
        let create_text = signal(false);
        CREATE_TEXT.with(|slot| slot.set(Some(create_text)));
        let share = signal(false);
        SHARE.with(|slot| slot.set(Some(share)));
        let open = signal(false);
        OPEN.with(|slot| slot.set(Some(open)));
        native("tv.backup")
            .absolute()
            .w(px(0.))
            .h(px(0.))
            .prop("archivePath", move || request.get()["archivePath"].clone())
            .prop("requestId", move || request.get()["requestId"].clone())
            .prop("operation", move || request.get()["operation"].clone())
            .prop("probe", move || Value::from(probe.get()))
            .on_native_event(move |event: &NativeEvent| {
                if event.name.as_ref() == "pickers" {
                    let can_create_text = event.data["createText"].as_bool() == Some(true);
                    if create_text.get_untracked() != can_create_text {
                        create_text.set(can_create_text);
                    }
                    let can_share = event.data["share"].as_bool() == Some(true);
                    if share.get_untracked() != can_share {
                        share.set(can_share);
                    }
                    let can_open = event.data["open"].as_bool() == Some(true);
                    if open.get_untracked() != can_open {
                        open.set(can_open);
                    }
                    on_pickers(event.data["create"].as_bool() == Some(true), can_open);
                    return;
                }
                if event.name.as_ref() != "complete" {
                    return;
                }
                ANSWER.with(|slot| {
                    let mut answer = slot.borrow_mut();
                    if answer.as_ref().is_some_and(|(id, _)| {
                        event.data["requestId"].as_str() == Some(id.as_str())
                    }) {
                        let (_, tx) = answer.take().unwrap();
                        let value = if event.data["success"].as_bool() == Some(true) {
                            let display = event.data["displayName"].as_str();
                            match event.data["origin"].as_str() {
                                Some(origin) => match picked_playlist(origin, display) {
                                    Some((origin, name)) => Ok(Document::Picked(origin, name)),
                                    None => Err("The chosen playlist file is unusable".into()),
                                },
                                None => Ok(Document::Complete(display.and_then(backup_name))),
                            }
                        } else if event.data["canceled"].as_bool() == Some(true) {
                            Ok(Document::Canceled)
                        } else {
                            Err("Could not read or write the chosen backup document".into())
                        };
                        let _ = tx.send(value);
                        request.set(Value::Null);
                    }
                });
            })
    }
    async fn document(request_id: String, path: &Path, operation: &str) -> Result<Document> {
        let Some(request) = REQUEST.with(Cell::get) else {
            return Err("The document service is unavailable".into());
        };
        let (tx, rx) = futures_channel::oneshot::channel();
        let busy = ANSWER.with(|slot| {
            let mut active = slot.borrow_mut();
            if active.is_some() {
                return true;
            }
            *active = Some((request_id.clone(), tx));
            false
        });
        if busy {
            return Err("The document service is unavailable".into());
        }
        struct SlotGuard<'a>(&'a str);
        impl Drop for SlotGuard<'_> {
            fn drop(&mut self) {
                ANSWER.with(|slot| {
                    let mut active = slot.borrow_mut();
                    if active.as_ref().is_some_and(|(id, _)| id == self.0) {
                        *active = None;
                    }
                });
            }
        }
        let _guard = SlotGuard(&request_id);
        request.set(json!({"requestId": request_id, "archivePath": path.to_string_lossy(), "operation": operation}));
        rx.await.context("The document service stopped")?
    }
    pub async fn save(busy: &Busy, root: PathBuf, settings: String) -> Result<bool> {
        let request_id = next_document_request();
        let path = root.join(format!("backup-export-{request_id}.ptn"));
        let prepared = path.clone();
        busy.worker(move |archive| archive.export(&prepared, &settings))
            .await?;
        let result = document(request_id, &path, "export")
            .await
            .map(|result| matches!(result, Document::Complete(_)));
        let _ = fs::remove_file(path);
        result
    }
    pub async fn close(root: PathBuf) {
        let request_id = next_document_request();
        let _ = document(request_id, &root, "close").await;
    }
    pub async fn save_diagnostic_log(path: PathBuf) -> Result<bool> {
        let request_id = next_document_request();
        let result = document(request_id, &path, "export-log")
            .await
            .map(|result| matches!(result, Document::Complete(_)));
        let _ = fs::remove_file(path);
        result
    }
    /// Picks a playlist file through the system picker and keeps a lasting
    /// read grant for it: its document URI and display name. `Ok(None)`:
    /// canceled.
    pub async fn pick_playlist() -> Result<Option<(String, String)>> {
        let request_id = next_document_request();
        match document(request_id, Path::new(""), "playlist").await? {
            Document::Picked(origin, name) => Ok(Some((origin, name))),
            Document::Complete(_) => Err("The chosen playlist file is unusable".into()),
            Document::Canceled => Ok(None),
        }
    }
    pub async fn select(root: PathBuf) -> Result<Option<ImportFile>> {
        let request_id = next_document_request();
        let path = root.join(format!("backup-import-{request_id}.ptn"));
        let mut file = ImportFile {
            path,
            name: None,
            temporary: true,
        };
        match document(request_id, &file.path, "import").await? {
            Document::Complete(name) => {
                file.name = name;
                Ok(Some(file))
            }
            Document::Picked(..) => {
                Err("Could not read or write the chosen backup document".into())
            }
            Document::Canceled => Ok(None),
        }
    }
}

#[cfg(target_os = "android")]
pub(crate) use android::{
    close, create_text_supported, layer, open_supported, pick_playlist, probe, save_diagnostic_log,
    share_supported,
};

#[cfg(not(target_os = "android"))]
pub(crate) fn probe() {}

#[cfg(not(target_os = "android"))]
pub(crate) async fn close(_: PathBuf) {}

#[cfg(not(target_os = "android"))]
pub(crate) fn layer(_: impl Fn(bool, bool) + 'static) -> impl nsh_core::prelude::IntoElement {
    use nsh_core::prelude::*;
    view().absolute().w(px(0.)).h(px(0.))
}

/// Default filename for a newly exported backup archive: local
/// `Patina-YYYYMMDD-HHMMSS.ptn`, falling back to `Patina.ptn` if the clock is unset.
#[cfg_attr(
    all(not(test), target_os = "android"),
    expect(dead_code, reason = "Android names the export in DocumentPickers")
)]
pub(crate) fn export_file_name(epoch_secs: Option<u64>, offset_minutes: i32) -> String {
    match epoch_secs.filter(|&s| s > 0) {
        Some(secs) => {
            let local_secs = (secs as i64).saturating_add(i64::from(offset_minutes) * 60);
            let (year, month, day, hour, min, sec) = civil_ymdhms(local_secs);
            format!("Patina-{year:04}{month:02}{day:02}-{hour:02}{min:02}{sec:02}.ptn")
        }
        None => "Patina.ptn".to_owned(),
    }
}

/// Howard Hinnant's civil-from-days algorithm (proleptic Gregorian).
#[cfg_attr(
    all(not(test), target_os = "android"),
    expect(dead_code, reason = "Android names the export in DocumentPickers")
)]
fn civil_ymdhms(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u32;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::from(yoe) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year, month, day, hour, min, sec)
}

#[cfg(not(target_os = "android"))]
pub(crate) async fn save_export(
    busy: &Busy,
    _root: PathBuf,
    settings: String,
    label: &'static str,
) -> Result<bool> {
    use nsh_core::file_dialog::{FileFilter, SaveDialog};
    let now = crate::host::since_epoch().map(|d| d.as_secs());
    let offset = now.map_or(0, |secs| crate::host::offset_minutes(secs as i64));
    let file_name = export_file_name(now, offset);
    let destination = nsh_core::element::pick_save_path(
        SaveDialog::new()
            .file_name(&file_name)
            .filter(FileFilter::new(label, ["ptn"])),
    )
    .await;
    let destination = match destination {
        Ok(Some(path)) => path,
        Ok(None) => return Ok(false),
        Err(_) => return Err("Saving backup files is unavailable on this device".into()),
    };
    busy.worker(move |archive| archive.export(&destination, &settings))
        .await?;
    Ok(true)
}

#[cfg(target_os = "android")]
pub(crate) async fn save_export(
    busy: &Busy,
    root: PathBuf,
    settings: String,
    _label: &'static str,
) -> Result<bool> {
    android::save(busy, root, settings).await
}

pub(crate) struct ImportFile {
    pub(crate) path: PathBuf,
    pub(crate) name: Option<String>,
    temporary: bool,
}

/// A document's display label is a basename without hidden directional controls.
fn backup_name(name: &str) -> Option<String> {
    let name: String = name
        .rsplit(['/', '\\'])
        .next()?
        .chars()
        .filter(|ch| {
            !ch.is_control()
                && !matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(255)
        .collect();
    match name.trim() {
        "" | "." | ".." => None,
        name => Some(name.to_owned()),
    }
}
/// A picked playlist's origin and file name from the host's answer: only a
/// `content://` document, named by its safe basename or a generic one.
#[cfg_attr(
    all(not(test), not(target_os = "android")),
    expect(dead_code, reason = "Android's picker answers through tv.backup")
)]
fn picked_playlist(origin: &str, display: Option<&str>) -> Option<(String, String)> {
    let authority = origin.strip_prefix("content://")?;
    if authority.is_empty()
        || authority.starts_with('/')
        || origin
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    let name = display
        .and_then(backup_name)
        .unwrap_or_else(|| "playlist.m3u".to_owned());
    Some((origin.to_owned(), name))
}
impl Drop for ImportFile {
    fn drop(&mut self) {
        if self.temporary {
            let _ = fs::remove_file(&self.path);
        }
    }
}
#[cfg(not(target_os = "android"))]
pub(crate) async fn select_import(
    _root: PathBuf,
    label: &'static str,
    extensions: &[&str],
) -> Result<Option<ImportFile>> {
    use nsh_core::file_dialog::{FileFilter, OpenDialog};
    match nsh_core::element::pick_paths(
        OpenDialog::files().filter(FileFilter::new(label, extensions.iter().copied())),
    )
    .await
    {
        Ok(Some(paths)) => Ok(paths.into_iter().next().map(|path| ImportFile {
            name: path
                .file_name()
                .and_then(|name| backup_name(&name.to_string_lossy())),
            path,
            temporary: false,
        })),
        Ok(None) => Ok(None),
        Err(_) => Err("Opening backup documents is unavailable on this device".into()),
    }
}
#[cfg(target_os = "android")]
pub(crate) async fn select_import(
    root: PathBuf,
    _label: &'static str,
    _extensions: &[&str],
) -> Result<Option<ImportFile>> {
    android::select(root).await
}

/// Android copies the document under a private name, and its provider
/// may omit the display name or time out while looking it up.
pub(crate) async fn unnamed_tivimate(_runtime: &iptv_runtime::Runtime, _file: &ImportFile) -> bool {
    #[cfg(target_os = "android")]
    return _runtime.is_tivimate_backup(_file.path.clone()).await;
    #[cfg(not(target_os = "android"))]
    false
}

/// Keep the picker handle alive while the worker reads its temporary copy.
#[cfg(not(target_family = "wasm"))]
pub(crate) async fn import_tivimate(
    busy: &Busy,
    file: ImportFile,
    confirm: impl AsyncFnOnce(usize, usize) -> bool,
) -> Result<Option<usize>> {
    use iptv_runtime::backup::error::Context;
    let selection = busy
        .worker(move |_| {
            let input = fs::File::open(&file.path).context("Could not read the chosen backup")?;
            iptv_runtime::backup::tivimate::read(input)
        })
        .await?;
    if !confirm(selection.count(), selection.skipped()).await {
        return Ok(None);
    }
    busy.import_tivimate(selection).await.map(Some)
}

#[cfg(target_family = "wasm")]
pub(crate) async fn import_tivimate(
    _: &Busy,
    _: ImportFile,
    _: impl AsyncFnOnce(usize, usize) -> bool,
) -> Result<Option<usize>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::{backup_name, export_file_name, picked_playlist};

    #[test]
    fn export_file_name_uses_local_date_time_and_ptn_extension() {
        assert_eq!(
            export_file_name(Some(1_700_000_000), 0),
            "Patina-20231114-221320.ptn"
        );
        assert_eq!(
            export_file_name(Some(1_700_000_000), -300),
            "Patina-20231114-171320.ptn"
        );
        assert_eq!(
            export_file_name(Some(1_700_000_000), 180),
            "Patina-20231115-011320.ptn"
        );
        assert_eq!(
            export_file_name(Some(1_704_067_200), 0),
            "Patina-20240101-000000.ptn"
        );
        assert_eq!(
            export_file_name(Some(1_709_164_800), 0),
            "Patina-20240229-000000.ptn"
        );
        assert_eq!(export_file_name(None, 0), "Patina.ptn");
        assert_eq!(export_file_name(Some(0), -300), "Patina.ptn");
    }

    #[test]
    fn backup_names_show_only_the_safe_basename() {
        assert_eq!(
            backup_name("/generated/path/家庭.ptn").as_deref(),
            Some("家庭.ptn")
        );
        assert_eq!(
            backup_name("C:\\generated\\archive\u{202e}\n.patinabackup").as_deref(),
            Some("archive.patinabackup")
        );
        assert_eq!(backup_name(" /.. "), None);
        assert_eq!(backup_name("\u{2067}\u{2069}"), None);
    }

    #[test]
    fn a_picked_playlist_is_a_content_document_with_a_safe_name() {
        let origin = "content://com.android.externalstorage.documents/document/primary%3ADownload%2Flist.m3u";
        assert_eq!(
            picked_playlist(origin, Some("/generated/list\u{202e}.m3u")),
            Some((origin.to_owned(), "list.m3u".to_owned()))
        );
        assert_eq!(
            picked_playlist(origin, None),
            Some((origin.to_owned(), "playlist.m3u".to_owned()))
        );
        assert_eq!(
            picked_playlist(origin, Some(" .. ")).map(|(_, name)| name),
            Some("playlist.m3u".to_owned())
        );
        for origin in [
            "",
            "content://",
            "content:///document/1",
            "file:///sdcard/Download/list.m3u",
            "/sdcard/Download/list.m3u",
            "content://generated/document/1\n",
        ] {
            assert_eq!(
                picked_playlist(origin, Some("list.m3u")),
                None,
                "{origin:?}"
            );
        }
    }
}
