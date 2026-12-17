//! Feature store for the first-run / add-playlist wizard.
//!
//! Owns the open wizard state and active text-entry session, driving
//! [`iptv_presentation::wizard::Wizard`] against narrow ports and cross-feature
//! hooks.

use std::rc::Rc;

use iptv_nav::Action;
use iptv_presentation::wizard::{
    Field, FieldError, ImportCounts, ImportFailure, ImportId, ImportProgress, Notice, Origin,
    PlaylistDraft, PlaylistKind, SecretText, Step, Target, Wizard, WizardEffect, WizardEvent,
    WizardExit,
};
use nsh_core::prelude::*;

use crate::stores::ports::{
    BoxFuture, ClipboardPort, KeyboardPort, NoticePort, StoreNotice, TaskPort,
};

/// Result of choosing a local playlist file from the host picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PickedPlaylistFile {
    pub(crate) path: String,
    pub(crate) origin: Option<String>,
}

/// A file the user chose, whose private copy is still being written.
pub(crate) struct ChosenPlaylistFile {
    /// Its name, known as soon as the picker answers.
    pub(crate) name: String,
    /// Resolves with the copy; `None` when it could not be written. The
    /// store awaits it in its own task: nothing blocks on the store here.
    pub(crate) saved: BoxFuture<Option<PickedPlaylistFile>>,
}

/// Progress or terminal outcome of an in-flight wizard import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WizardImportUpdate {
    Progress(ImportProgress),
    Succeeded(ImportCounts),
    Failed(ImportFailure),
}

/// Narrow runtime/host port for the wizard store.
pub(crate) trait WizardPort {
    fn imports_available(&self) -> bool;
    fn dev_playlist_url(&self) -> Option<&'static str>;
    fn parental_settings_blocked(&self) -> bool;
    fn parental_content_closed(&self);
    fn fallback_playlist_name(&self) -> String;
    /// Answers when the picker has: `None` when it was dismissed.
    fn choose_playlist_file(&self) -> BoxFuture<Option<ChosenPlaylistFile>>;
    fn start_import(
        &self,
        draft: PlaylistDraft,
        fallback_name: &str,
        on_admitted: Box<dyn FnOnce(ImportId)>,
        on_update: Box<dyn Fn(ImportId, WizardImportUpdate)>,
    ) -> ImportId;
    fn cancel_import(&self, id: ImportId, wait_for_commit: bool);
}

/// Cross-feature hooks needed by [`WizardStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct WizardHooks {
    pub(crate) request_settings_access: Rc<dyn Fn(Box<dyn FnOnce()>)>,
    /// Returns `(picks_files, restore_available)` from the backup owner.
    pub(crate) restore_availability: Rc<dyn Fn() -> (bool, bool)>,
    pub(crate) request_restore: Rc<dyn Fn()>,
    pub(crate) request_sync: Rc<dyn Fn()>,
    pub(crate) sports_available: Rc<dyn Fn() -> bool>,
    pub(crate) explore_sports: Rc<dyn Fn()>,
    pub(crate) on_playlist_added: Rc<dyn Fn(Option<iptv_core::vod::Kind>)>,
    pub(crate) ask_before_leaving: Rc<dyn Fn() -> bool>,
}

/// Which screen the wizard is showing; the view rebuilds only when this changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WizardScreen {
    Empty,
    ChooseType,
    Form(PlaylistKind),
    Processing,
    Succeeded,
    Failed,
}

/// Form-level reactive snapshot read in one signal access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WizardFormState {
    pub(crate) optional_expanded: bool,
    pub(crate) notice: Option<Notice>,
    pub(crate) failure: Option<ImportFailure>,
    pub(crate) has_http_url: bool,
}

/// Processing-step reactive snapshot read in one signal access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WizardProcessingState {
    pub(crate) canceling: bool,
    pub(crate) progress: Option<ImportProgress>,
    pub(crate) kind: PlaylistKind,
}

#[derive(Clone, PartialEq, Eq)]
struct Editing {
    field: Field,
    text: String,
}

#[derive(Clone, PartialEq)]
struct Open {
    wizard: Wizard,
    editing: Option<Editing>,
    prefilled: bool,
}

struct WizardDeps {
    port: Rc<dyn WizardPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    keyboard: Rc<dyn KeyboardPort>,
    clipboard: Rc<dyn ClipboardPort>,
    hooks: WizardHooks,
}

/// Store for the first-run / add-playlist wizard.
#[derive(Clone, Copy)]
pub(crate) struct WizardStore {
    owner: Owner,
    open: Signal<Option<Open>>,
    form_revision: Signal<u64>,
    /// Counts the times this wizard opened or closed: a file picker that
    /// answers after that belongs to a wizard that is gone.
    pick_epoch: Signal<u64>,
    /// Counts the files chosen in this wizard: only the newest one's copy is
    /// used, so two choices never both land in the form. A picker that is
    /// dismissed chooses nothing and ends no earlier choice.
    pick_sequence: Signal<u64>,
    deps: Stored<WizardDeps>,
}

impl WizardStore {
    pub(crate) fn new(
        port: impl WizardPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        keyboard: impl KeyboardPort + 'static,
        clipboard: impl ClipboardPort + 'static,
        hooks: WizardHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            open: signal(None),
            form_revision: signal(0),
            pick_epoch: signal(0),
            pick_sequence: signal(0),
            deps: stored(WizardDeps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                keyboard: Rc::new(keyboard),
                clipboard: Rc::new(clipboard),
                hooks,
            }),
        }
    }

    fn deps(&self) -> Rc<dyn WizardPort> {
        self.deps.with(|d| Rc::clone(&d.port))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.deps.with(|d| Rc::clone(&d.tasks))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.deps.with(|d| Rc::clone(&d.notices))
    }

    fn keyboard(&self) -> Rc<dyn KeyboardPort> {
        self.deps.with(|d| Rc::clone(&d.keyboard))
    }

    fn clipboard(&self) -> Rc<dyn ClipboardPort> {
        self.deps.with(|d| Rc::clone(&d.clipboard))
    }

    fn hooks(&self) -> WizardHooks {
        self.deps.with(|d| d.hooks.clone())
    }

    fn read<R>(&self, f: impl FnOnce(&Wizard) -> R) -> Option<R> {
        self.open.with(|w| w.as_ref().map(|o| f(&o.wizard)))
    }

    fn imports_unavailable(&self) -> bool {
        if self.deps().imports_available() {
            return false;
        }
        self.notices().notify(StoreNotice::ImportsUnavailable);
        true
    }

    // A chooser, clipboard or PIN reply belongs to the form action that
    // requested it. Import progress and cancellation use the runtime ImportId.
    fn advance_form(&self) {
        self.form_revision
            .update(|revision| *revision = revision.wrapping_add(1));
    }

    /// The file choice `sequence` is still the newest one of this open
    /// wizard. Unlike a chooser or clipboard reply, the copy of a chosen file
    /// outlives the form events that follow it: Add pressed meanwhile waits
    /// for it, and typing elsewhere does not drop it.
    fn current_pick(&self, sequence: u64) -> bool {
        self.owner.is_live()
            && self.is_open_untracked()
            && self.pick_sequence.get_untracked() == sequence
    }

    /// The wizard that asked for a file picker (`epoch`) is still the open one.
    fn current_epoch(&self, epoch: u64) -> bool {
        self.owner.is_live() && self.is_open_untracked() && self.pick_epoch.get_untracked() == epoch
    }

    /// A file was chosen: it replaces any older choice still waiting for its
    /// copy. Answers the new choice's sequence.
    fn claim_pick(&self) -> u64 {
        self.pick_sequence
            .update(|sequence| *sequence = sequence.wrapping_add(1));
        self.pick_sequence.get_untracked()
    }

    /// Ends every file picker and choice still waiting: the wizard opens or
    /// closes.
    fn forget_picks(&self) {
        self.pick_epoch
            .update(|epoch| *epoch = epoch.wrapping_add(1));
        self.pick_sequence
            .update(|sequence| *sequence = sequence.wrapping_add(1));
    }

    fn current_form(&self, revision: u64) -> bool {
        self.owner.is_live() && self.form_revision.get_untracked() == revision
    }

    fn open_with(&self, mut wizard: Wizard) {
        self.advance_form();
        let (picks_files, _) = (self.hooks().restore_availability)();
        wizard.set_files(picks_files);
        if let Some(Step::Processing { id, .. } | Step::Canceling { id }) = self.read(Wizard::step)
        {
            self.deps().cancel_import(id, false);
        }
        self.forget_picks();
        self.open.set(Some(Open {
            wizard,
            editing: None,
            prefilled: false,
        }));
        self.prefill();
    }

    /// No playlists yet: offer library setup.
    pub(crate) fn open_first_run(&self) {
        if self.imports_unavailable() {
            return;
        }
        let (_, restore_available) = (self.hooks().restore_availability)();
        self.open_with(
            Wizard::first_run()
                .with_restore(restore_available)
                .with_sync(crate::host::HAS_WORKERS)
                .with_sports((self.hooks().sports_available)()),
        );
    }

    /// Opens the add-playlist form.
    pub(crate) fn open_add(&self) {
        if self.imports_unavailable() {
            return;
        }
        if self.deps().parental_settings_blocked() {
            let store = *self;
            let revision = self.form_revision.get_untracked();
            (self.hooks().request_settings_access)(Box::new(move || {
                if store.current_form(revision) {
                    store.open_add();
                }
            }));
            return;
        }
        if !self.is_open() {
            self.open_with(Wizard::add_playlist());
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.with(Option::is_some)
    }

    /// Closes the wizard when playlists arrive from another flow (e.g. Device Sync).
    pub(crate) fn close_after_external_import(&self) {
        self.advance_form();
        if !self.is_open() {
            return;
        }
        if let Some(Step::Processing { id, .. } | Step::Canceling { id }) = self.read(Wizard::step)
        {
            self.deps().cancel_import(id, false);
        }
        self.deps().parental_content_closed();
        (self.hooks().on_playlist_added)(None);
        self.forget_picks();
        self.open.set(None);
    }

    pub(crate) fn is_open_untracked(&self) -> bool {
        self.open.with_untracked(Option::is_some)
    }

    /// Updates host document-picker availability while the wizard is open.
    pub(crate) fn set_pickers(&self, files: bool, restore: bool) {
        if !files && untracked(|| self.kind()) == Some(PlaylistKind::M3uFile) {
            self.advance_form();
        }
        self.open.update(|open| {
            if let Some(open) = open {
                open.wizard.set_restore(restore);
                open.wizard.set_files(files);
            }
        });
    }

    pub(crate) fn refresh_sports_availability(&self) {
        let available = (self.hooks().sports_available)();
        untracked(|| {
            self.open.update(|open| {
                if let Some(open) = open {
                    open.wizard.set_sports(available);
                }
            });
        });
    }

    /// Feeds `event` to the wizard and performs what it asks for.
    pub(crate) fn send(&self, event: WizardEvent) {
        if !self.owner.is_live() {
            return;
        }
        if matches!(
            &event,
            WizardEvent::Ok
                | WizardEvent::Tap(_)
                | WizardEvent::Back
                | WizardEvent::Paste
                | WizardEvent::SetField { .. }
        ) {
            self.advance_form();
        }
        let submit = matches!(&event, WizardEvent::Tap(Target::Submit))
            || (matches!(&event, WizardEvent::Ok)
                && self
                    .read(|w| w.focus() == Some(Target::Submit))
                    .unwrap_or(false));
        if submit && self.deps().parental_settings_blocked() {
            let store = *self;
            let revision = self.form_revision.get_untracked();
            (self.hooks().request_settings_access)(Box::new(move || {
                if store.current_form(revision) {
                    store.send(WizardEvent::Tap(Target::Submit));
                }
            }));
            return;
        }
        let mut effect = None;
        self.open.update(|w| {
            if let Some(open) = w {
                effect = open.wizard.handle(event);
            }
        });
        if let Some(effect) = effect {
            self.perform(effect);
        }
        self.prefill();
    }

    fn prefill(&self) {
        let Some(url) = self.deps().dev_playlist_url().filter(|u| !u.is_empty()) else {
            return;
        };
        let due = self.open.with(|w| {
            w.as_ref().is_some_and(|o| {
                !o.prefilled
                    && o.wizard.step() == Step::Form
                    && o.wizard.kind() == PlaylistKind::M3uUrl
                    && o.wizard.value(Field::PlaylistUrl).is_empty()
            })
        });
        if due {
            self.open.update(|w| {
                if let Some(open) = w {
                    open.prefilled = true;
                    open.wizard.handle(WizardEvent::SetField {
                        field: Field::PlaylistUrl,
                        value: url.to_owned(),
                    });
                }
            });
        }
    }

    fn perform(&self, effect: WizardEffect) {
        let store = *self;
        let revision = self.form_revision.get_untracked();
        match effect {
            WizardEffect::SyncDevice => {
                if self.deps().parental_settings_blocked() {
                    (self.hooks().request_settings_access)(Box::new(move || {
                        if store.current_form(revision) {
                            (store.hooks().request_sync)();
                        }
                    }));
                } else {
                    (self.hooks().request_sync)();
                }
            }
            WizardEffect::RestoreBackup => (self.hooks().request_restore)(),
            WizardEffect::ExploreSports => (self.hooks().explore_sports)(),
            WizardEffect::EditField { field } => {
                self.open.update(|w| {
                    if let Some(open) = w {
                        let text = open.wizard.value(field).to_owned();
                        open.editing = Some(Editing { field, text });
                    }
                });
            }
            WizardEffect::ReadClipboard { field } => {
                let clipboard = self.clipboard();
                self.tasks().spawn(Box::pin(async move {
                    if !store.current_form(revision) {
                        return;
                    }
                    let text = clipboard.read_text().await;
                    if !store.current_form(revision) {
                        return;
                    }
                    store.send(WizardEvent::ClipboardText {
                        field,
                        text: Some(text),
                    });
                }));
            }
            WizardEffect::PickFile => {
                let port = self.deps();
                let epoch = self.pick_epoch.get_untracked();
                self.tasks().spawn(Box::pin(async move {
                    if !store.current_epoch(epoch) {
                        return;
                    }
                    let chosen = port.choose_playlist_file().await;
                    if !store.current_epoch(epoch) {
                        return;
                    }
                    let Some(ChosenPlaylistFile { name, saved }) = chosen else {
                        store.send(WizardEvent::FilePicked(None));
                        return;
                    };
                    // A newer choice ends the older one's wait for its copy.
                    let sequence = store.claim_pick();
                    // The name shows at once; this task awaits the copy
                    // itself, so no store call waits for it from a UI
                    // thread or from inside another store job.
                    store.send(WizardEvent::FileChosen(name));
                    let saved = saved.await;
                    if !store.current_pick(sequence) || store.saving_file().is_none() {
                        return;
                    }
                    store.send(match saved {
                        Some(PickedPlaylistFile {
                            path,
                            origin: Some(origin),
                        }) => WizardEvent::FileLinked {
                            path,
                            origin: SecretText::new(origin),
                        },
                        Some(saved) => WizardEvent::FilePicked(Some(saved.path)),
                        None => WizardEvent::FileSaveFailed,
                    });
                }));
            }
            WizardEffect::StartImport { draft } => {
                let port = self.deps();
                let fallback = port.fallback_playlist_name();
                let id = port.start_import(
                    draft,
                    &fallback,
                    Box::new(move |id| {
                        if !store.owner.is_live() {
                            return;
                        }
                        store.open.update(|open| {
                            if let Some(open) = open {
                                open.wizard.admit_import(id);
                            }
                        });
                    }),
                    Box::new(move |id, update| {
                        store.send(match update {
                            WizardImportUpdate::Progress(progress) => {
                                WizardEvent::Progress { id, progress }
                            }
                            WizardImportUpdate::Succeeded(counts) => {
                                WizardEvent::Succeeded { id, counts }
                            }
                            WizardImportUpdate::Failed(failure) => {
                                WizardEvent::Failed { id, failure }
                            }
                        });
                    }),
                );
                log::info!("iptv wizard: import {id:?}");
            }
            WizardEffect::CancelImport { id } => {
                let wait_for_commit = self.read(Wizard::step) == Some(Step::Canceling { id });
                self.deps().cancel_import(id, wait_for_commit);
            }
            WizardEffect::Close(exit) => {
                self.deps().parental_content_closed();
                log::info!("iptv wizard: closed ({exit:?})");
                if let WizardExit::Added { counts, .. } = exit {
                    let browse = (self.kind() == Some(PlaylistKind::Emby))
                        .then(|| iptv_presentation::wizard::emby_destination(counts))
                        .flatten();
                    (self.hooks().on_playlist_added)(browse);
                }
                self.forget_picks();
                self.open.set(None);
            }
        }
    }

    /// A remote action while the wizard is open.
    pub(crate) fn key(&self, action: Action) {
        if self.is_editing() {
            if matches!(action, Action::Select | Action::Back) {
                self.commit_editing();
            }
            return;
        }
        match action {
            Action::MoveUp => self.send(WizardEvent::Up),
            Action::MoveDown => self.send(WizardEvent::Down),
            Action::MoveLeft => self.send(WizardEvent::Left),
            Action::MoveRight => self.send(WizardEvent::Right),
            Action::Select => self.send(WizardEvent::Ok),
            Action::ShowMenu => self.send(WizardEvent::Paste),
            Action::Back => {
                let _ = self.back() || (self.hooks().ask_before_leaving)();
            }
            _ => {}
        }
    }

    /// Back: ends text entry, else goes back a step. On the first-run empty
    /// state it returns `false` so the host handles leaving.
    pub(crate) fn back(&self) -> bool {
        if self.is_editing() {
            self.commit_editing();
            return true;
        }
        if self.back_leaves() {
            return false;
        }
        self.send(WizardEvent::Back);
        true
    }

    /// The welcome screen has no previous step; keep the platform Back gesture
    /// available there unless text entry still needs to close.
    pub(crate) fn back_leaves(&self) -> bool {
        !self.is_editing()
            && self.read(|w| w.origin() == Origin::FirstRun && w.step() == Step::Empty)
                == Some(true)
    }

    pub(crate) fn screen(&self) -> Option<WizardScreen> {
        self.read(screen_of).flatten()
    }

    pub(crate) fn is_editing(&self) -> bool {
        self.open
            .with(|w| w.as_ref().is_some_and(|o| o.editing.is_some()))
    }

    pub(crate) fn editing_field(&self) -> Option<Field> {
        self.open
            .with_untracked(|w| w.as_ref().and_then(|o| o.editing.as_ref().map(|e| e.field)))
    }

    pub(crate) fn editing_text(&self) -> String {
        self.open.with(|w| {
            w.as_ref()
                .and_then(|o| o.editing.as_ref().map(|e| e.text.clone()))
                .unwrap_or_default()
        })
    }

    pub(crate) fn set_editing_text(&self, text: &str) {
        self.open.update(|w| {
            if let Some(e) = w.as_mut().and_then(|o| o.editing.as_mut()) {
                e.text = text.to_owned();
            }
        });
    }

    pub(crate) fn commit_editing(&self) {
        let mut done = None;
        self.open
            .update(|w| done = w.as_mut().and_then(|o| o.editing.take()));
        self.keyboard().dismiss_keyboard();
        if let Some(Editing { field, text }) = done {
            self.send(WizardEvent::SetField { field, value: text });
        }
    }

    pub(crate) fn cancel_editing(&self) {
        self.open
            .update(|w| w.iter_mut().for_each(|o| o.editing = None));
        self.keyboard().dismiss_keyboard();
    }

    pub(crate) fn focus(&self) -> Option<Target> {
        self.read(Wizard::focus).flatten()
    }

    pub(crate) fn can_restore(&self) -> bool {
        self.read(Wizard::can_restore).unwrap_or(false)
    }

    pub(crate) fn can_explore_sports(&self) -> bool {
        self.read(Wizard::can_explore_sports).unwrap_or(false)
    }

    pub(crate) fn can_sync(&self) -> bool {
        self.read(Wizard::can_sync).unwrap_or(false)
    }

    pub(crate) fn kinds(&self) -> Vec<PlaylistKind> {
        self.read(|w| w.kinds().collect())
            .unwrap_or_else(|| PlaylistKind::ALL.to_vec())
    }

    pub(crate) fn kind(&self) -> Option<PlaylistKind> {
        self.read(Wizard::kind)
    }

    pub(crate) fn field_state(&self, field: Field) -> (String, Option<FieldError>) {
        self.read(|w| (w.value(field).to_owned(), w.error(field)))
            .unwrap_or_default()
    }

    /// The name of a chosen file whose copy is still being written.
    pub(crate) fn saving_file(&self) -> Option<String> {
        self.read(|w| w.saving_file().map(str::to_owned)).flatten()
    }

    pub(crate) fn form_state(&self, kind: PlaylistKind) -> WizardFormState {
        self.read(|w| WizardFormState {
            optional_expanded: w.optional_expanded(),
            notice: w.notice(),
            failure: w.failure(),
            has_http_url: kind.fields().iter().any(|field| {
                field.is_url()
                    && w.value(*field)
                        .trim()
                        .to_ascii_lowercase()
                        .starts_with("http://")
            }),
        })
        .unwrap_or(WizardFormState {
            optional_expanded: false,
            notice: None,
            failure: None,
            has_http_url: false,
        })
    }

    pub(crate) fn processing_state(&self) -> WizardProcessingState {
        self.read(|w| WizardProcessingState {
            canceling: matches!(w.step(), Step::Canceling { .. }),
            progress: match w.step() {
                Step::Processing { progress, .. } => progress,
                _ => None,
            },
            kind: w.kind(),
        })
        .unwrap_or(WizardProcessingState {
            canceling: false,
            progress: None,
            kind: PlaylistKind::M3uUrl,
        })
    }

    pub(crate) fn succeeded_counts(&self) -> Option<ImportCounts> {
        self.read(|w| match w.step() {
            Step::Succeeded { counts, .. } => Some(counts),
            _ => None,
        })
        .flatten()
    }

    pub(crate) fn failed_state(&self) -> Option<(PlaylistKind, ImportFailure)> {
        self.read(|w| match w.step() {
            Step::Failed { failure } => Some((w.kind(), failure)),
            _ => None,
        })
        .flatten()
    }
}

fn screen_of(w: &Wizard) -> Option<WizardScreen> {
    Some(match w.step() {
        Step::Empty => WizardScreen::Empty,
        Step::ChooseType { .. } => WizardScreen::ChooseType,
        Step::Form => WizardScreen::Form(w.kind()),
        Step::Admitting | Step::Processing { .. } | Step::Canceling { .. } => {
            WizardScreen::Processing
        }
        Step::Succeeded { .. } => WizardScreen::Succeeded,
        Step::Failed { .. } => WizardScreen::Failed,
        Step::Closed => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::task::{Context, Poll, Waker};

    use iptv_presentation::wizard::{FailureKind, ImportStage};
    use nsh_core::element::create_root;

    use super::*;

    type AdmitCb = Box<dyn FnOnce(ImportId)>;
    type UpdateCb = Box<dyn Fn(ImportId, WizardImportUpdate)>;

    #[derive(Default)]
    struct FakeState {
        imports_available: Cell<bool>,
        dev_url: Cell<Option<&'static str>>,
        parental_blocked: Cell<bool>,
        parental_closed: Cell<usize>,
        clipboard: RefCell<String>,
        picked_file:
            RefCell<Option<futures_channel::oneshot::Receiver<Option<PickedPlaylistFile>>>>,
        /// The next picker stays open until this is sent.
        picker_gate: RefCell<Option<futures_channel::oneshot::Receiver<()>>>,
        notices: RefCell<Vec<StoreNotice>>,
        keyboard_dismissed: Cell<usize>,
        pending_access: RefCell<Option<Box<dyn FnOnce()>>>,
        restore_availability: Cell<(bool, bool)>,
        restore_requested: Cell<usize>,
        playlist_added: Cell<usize>,
        asked_leave: Cell<usize>,
        next_import: Cell<u64>,
        canceled: RefCell<Vec<(ImportId, bool)>>,
        on_admitted: RefCell<Option<AdmitCb>>,
        on_update: RefCell<Option<UpdateCb>>,
        tasks: RefCell<Vec<BoxFuture<()>>>,
    }

    impl FakeState {
        fn new() -> Rc<Self> {
            let s = Rc::new(Self::default());
            s.imports_available.set(true);
            s.restore_availability.set((true, true));
            s
        }

        /// Polls every spawned task once; the ones still waiting stay.
        fn settle(&self) {
            let mut cx = Context::from_waker(Waker::noop());
            let tasks = std::mem::take(&mut *self.tasks.borrow_mut());
            for mut task in tasks {
                if task.as_mut().poll(&mut cx).is_pending() {
                    self.tasks.borrow_mut().push(task);
                }
            }
        }

        fn drain_tasks(&self) {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            while let Some(mut fut) = self.tasks.borrow_mut().pop() {
                assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Ready(())));
            }
        }
    }

    struct FakePort(Rc<FakeState>);

    impl WizardPort for FakePort {
        fn imports_available(&self) -> bool {
            self.0.imports_available.get()
        }
        fn dev_playlist_url(&self) -> Option<&'static str> {
            self.0.dev_url.get()
        }
        fn parental_settings_blocked(&self) -> bool {
            self.0.parental_blocked.get()
        }
        fn parental_content_closed(&self) {
            self.0.parental_closed.set(self.0.parental_closed.get() + 1);
        }
        fn fallback_playlist_name(&self) -> String {
            "Playlist".to_owned()
        }
        fn choose_playlist_file(&self) -> BoxFuture<Option<ChosenPlaylistFile>> {
            let file = self.0.picked_file.borrow_mut().take();
            let gate = self.0.picker_gate.borrow_mut().take();
            Box::pin(async move {
                if let Some(gate) = gate {
                    let _ = gate.await;
                }
                let file = file?;
                Some(ChosenPlaylistFile {
                    name: "synthetic.m3u".to_owned(),
                    saved: Box::pin(async move { file.await.ok().flatten() }),
                })
            })
        }
        fn start_import(
            &self,
            _draft: PlaylistDraft,
            _fallback_name: &str,
            on_admitted: Box<dyn FnOnce(ImportId)>,
            on_update: Box<dyn Fn(ImportId, WizardImportUpdate)>,
        ) -> ImportId {
            let next = self.0.next_import.get() + 1;
            self.0.next_import.set(next);
            *self.0.on_admitted.borrow_mut() = Some(on_admitted);
            *self.0.on_update.borrow_mut() = Some(on_update);
            ImportId(next)
        }
        fn cancel_import(&self, id: ImportId, wait_for_commit: bool) {
            self.0.canceled.borrow_mut().push((id, wait_for_commit));
        }
    }

    impl TaskPort for FakePort {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.tasks.borrow_mut().push(task);
        }
    }

    impl NoticePort for FakePort {
        fn notify(&self, notice: StoreNotice) {
            self.0.notices.borrow_mut().push(notice);
        }
    }

    impl KeyboardPort for FakePort {
        fn dismiss_keyboard(&self) {
            self.0
                .keyboard_dismissed
                .set(self.0.keyboard_dismissed.get() + 1);
        }
    }

    impl ClipboardPort for FakePort {
        fn read_text(&self) -> BoxFuture<String> {
            let text = self.0.clipboard.borrow().clone();
            Box::pin(async move { text })
        }
    }

    fn make_store(state: &Rc<FakeState>) -> WizardStore {
        let s1 = Rc::clone(state);
        let s2 = Rc::clone(state);
        let s3 = Rc::clone(state);
        let s4 = Rc::clone(state);
        let s5 = Rc::clone(state);
        WizardStore::new(
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            WizardHooks {
                request_settings_access: Rc::new(move |done| {
                    *s1.pending_access.borrow_mut() = Some(done);
                }),
                restore_availability: Rc::new(move || s2.restore_availability.get()),
                request_restore: Rc::new(move || {
                    s3.restore_requested.set(s3.restore_requested.get() + 1);
                }),
                request_sync: Rc::new(|| {}),
                sports_available: Rc::new(|| false),
                explore_sports: Rc::new(|| {}),
                on_playlist_added: Rc::new(move |_| {
                    s4.playlist_added.set(s4.playlist_added.get() + 1);
                }),
                ask_before_leaving: Rc::new(move || {
                    s5.asked_leave.set(s5.asked_leave.get() + 1);
                    true
                }),
            },
        )
    }

    fn in_root(f: impl FnOnce()) {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(f);
    }

    #[test]
    fn first_run_back_leaves_and_unavailable_imports_notify() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            state.imports_available.set(false);
            store.open_first_run();
            assert!(!store.is_open());
            assert_eq!(
                *state.notices.borrow(),
                vec![StoreNotice::ImportsUnavailable]
            );

            state.imports_available.set(true);
            store.open_first_run();
            assert!(store.is_open());
            assert_eq!(store.screen(), Some(WizardScreen::Empty));
            assert!(store.can_restore());
            assert!(store.back_leaves());
            assert!(!store.back());
            store.key(Action::Back);
            assert_eq!(state.asked_leave.get(), 1);

            store.set_pickers(false, false);
            assert!(!store.can_restore());
        });
    }

    #[test]
    fn open_add_respects_parental_gate_and_prefills_dev_url() {
        in_root(|| {
            let state = FakeState::new();
            state.parental_blocked.set(true);
            state.dev_url.set(Some("http://dev.example/list.m3u"));
            let store = make_store(&state);

            store.open_add();
            assert!(!store.is_open());
            let resume = state.pending_access.borrow_mut().take().expect("gate");
            state.parental_blocked.set(false);
            resume();

            assert!(store.is_open());
            assert_eq!(
                store.screen(),
                Some(WizardScreen::Form(PlaylistKind::M3uUrl))
            );
            assert_eq!(
                store.field_state(Field::PlaylistUrl).0,
                "http://dev.example/list.m3u"
            );
            assert!(store.form_state(PlaylistKind::M3uUrl).has_http_url);
        });
    }

    #[test]
    fn delayed_form_actions_cannot_change_a_new_draft() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            store.open_add();
            *state.clipboard.borrow_mut() = "https://example.test/old.m3u".into();
            store.send(WizardEvent::Tap(Target::PastePlaylistLink));
            let url = "https://example.test/current.m3u";
            store.send(WizardEvent::SetField {
                field: Field::PlaylistUrl,
                value: url.into(),
            });
            state.drain_tasks();
            assert_eq!(store.field_state(Field::PlaylistUrl).0, url);

            state.parental_blocked.set(true);
            store.send(WizardEvent::Tap(Target::Submit));
            let submit = state.pending_access.borrow_mut().take().expect("gate");
            state.parental_blocked.set(false);
            store.close_after_external_import();
            store.open_add();
            store.send(WizardEvent::SetField {
                field: Field::PlaylistUrl,
                value: "https://example.test/reopened.m3u".into(),
            });
            submit();
            assert_eq!(state.next_import.get(), 0);

            let file_form = || {
                store.send(WizardEvent::Tap(Target::SourceType));
                store.send(WizardEvent::Tap(Target::Kind(PlaylistKind::M3uFile)));
                assert_eq!(
                    store.screen(),
                    Some(WizardScreen::Form(PlaylistKind::M3uFile))
                );
            };
            file_form();
            let pick = || {
                let (send, reply) = futures_channel::oneshot::channel();
                *state.picked_file.borrow_mut() = Some(reply);
                store.send(WizardEvent::Tap(Target::Field(Field::PlaylistFile)));
                let mut tasks = state.tasks.borrow_mut();
                let task = tasks.last_mut().expect("picker task");
                assert!(
                    task.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                send
            };
            let pending = pick();
            store.close_after_external_import();
            store.open_add();
            file_form();
            pending
                .send(Some(PickedPlaylistFile {
                    path: "/generated/old.m3u".into(),
                    origin: None,
                }))
                .unwrap();
            state.drain_tasks();
            assert!(store.field_state(Field::PlaylistFile).0.is_empty());
            pick()
                .send(Some(PickedPlaylistFile {
                    path: "/generated/current.m3u".into(),
                    origin: None,
                }))
                .unwrap();
            state.drain_tasks();
            assert_eq!(
                store.field_state(Field::PlaylistFile).0,
                "/generated/current.m3u"
            );
        });
    }

    /// A file choice whose copy waits on the returned sender.
    fn begin_pick(
        state: &Rc<FakeState>,
        store: &WizardStore,
    ) -> futures_channel::oneshot::Sender<Option<PickedPlaylistFile>> {
        let (send, reply) = futures_channel::oneshot::channel();
        *state.picked_file.borrow_mut() = Some(reply);
        store.send(WizardEvent::Tap(Target::Field(Field::PlaylistFile)));
        state.settle();
        send
    }

    fn file_form(store: &WizardStore) {
        store.open_add();
        store.send(WizardEvent::Tap(Target::SourceType));
        store.send(WizardEvent::Tap(Target::Kind(PlaylistKind::M3uFile)));
        assert_eq!(
            store.screen(),
            Some(WizardScreen::Form(PlaylistKind::M3uFile))
        );
    }

    fn copy(path: &str) -> Option<PickedPlaylistFile> {
        Some(PickedPlaylistFile {
            path: path.into(),
            origin: None,
        })
    }

    #[test]
    fn a_chosen_file_shows_its_name_while_the_copy_is_pending_and_add_waits_for_it() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            file_form(&store);
            let written = begin_pick(&state, &store);
            assert_eq!(store.saving_file().as_deref(), Some("synthetic.m3u"));
            // Add pressed while the copy is pending: nothing starts yet.
            store.send(WizardEvent::Tap(Target::Submit));
            assert_eq!(state.next_import.get(), 0);
            written.send(copy("/generated/synthetic.m3u")).unwrap();
            state.settle();
            assert_eq!(state.next_import.get(), 1, "Add starts once the copy is in");
            assert_eq!(store.saving_file(), None);
        });
    }

    #[test]
    fn a_failed_copy_says_so_and_adds_nothing() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            file_form(&store);
            let written = begin_pick(&state, &store);
            store.send(WizardEvent::Tap(Target::Submit));
            written.send(None).unwrap();
            state.settle();
            assert_eq!(state.next_import.get(), 0);
            assert_eq!(store.saving_file(), None);
            assert!(store.field_state(Field::PlaylistFile).0.is_empty());
            assert_eq!(
                store.form_state(PlaylistKind::M3uFile).notice,
                Some(Notice::FileNotSaved)
            );
        });
    }

    #[test]
    fn a_second_choice_before_the_first_copy_ends_replaces_it_in_either_order() {
        in_root(|| {
            for first_ends_first in [true, false] {
                let state = FakeState::new();
                let store = make_store(&state);
                file_form(&store);
                let first = begin_pick(&state, &store);
                let second = begin_pick(&state, &store);
                if first_ends_first {
                    first.send(copy("/generated/first.m3u")).unwrap();
                    state.settle();
                    assert!(
                        store.field_state(Field::PlaylistFile).0.is_empty(),
                        "the older copy must not land"
                    );
                    assert!(store.saving_file().is_some(), "the newer is still saving");
                    second.send(copy("/generated/second.m3u")).unwrap();
                } else {
                    second.send(copy("/generated/second.m3u")).unwrap();
                    state.settle();
                    first.send(copy("/generated/first.m3u")).unwrap();
                }
                state.settle();
                assert_eq!(
                    store.field_state(Field::PlaylistFile).0,
                    "/generated/second.m3u"
                );
                assert_eq!(store.saving_file(), None);
            }
        });
    }

    #[test]
    fn a_copy_of_a_type_left_behind_is_not_delivered() {
        in_root(|| {
            for result in [None, copy("/generated/left-behind.m3u")] {
                let state = FakeState::new();
                let store = make_store(&state);
                file_form(&store);
                let written = begin_pick(&state, &store);
                for kind in [PlaylistKind::M3uUrl, PlaylistKind::M3uFile] {
                    store.send(WizardEvent::Tap(Target::SourceType));
                    store.send(WizardEvent::Tap(Target::Kind(kind)));
                }
                written.send(result).unwrap();
                state.settle();
                assert!(store.field_state(Field::PlaylistFile).0.is_empty());
                assert_eq!(store.form_state(PlaylistKind::M3uFile).notice, None);
            }
        });
    }

    /// The picker the next tap on the file field opens stays open until the
    /// returned sender is used; it answers with `file`'s copy or, `None`,
    /// is dismissed.
    fn held_picker(
        state: &Rc<FakeState>,
        store: &WizardStore,
        file: Option<futures_channel::oneshot::Receiver<Option<PickedPlaylistFile>>>,
    ) -> futures_channel::oneshot::Sender<()> {
        let (open, gate) = futures_channel::oneshot::channel();
        *state.picker_gate.borrow_mut() = Some(gate);
        *state.picked_file.borrow_mut() = file;
        store.send(WizardEvent::Tap(Target::Field(Field::PlaylistFile)));
        state.settle();
        open
    }

    #[test]
    fn a_dismissed_second_picker_keeps_the_first_choice_and_its_copy() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            file_form(&store);
            let written = begin_pick(&state, &store);
            let dismissed = held_picker(&state, &store, None);
            dismissed.send(()).unwrap();
            state.settle();
            assert_eq!(store.saving_file().as_deref(), Some("synthetic.m3u"));
            written.send(copy("/generated/first.m3u")).unwrap();
            state.settle();
            assert_eq!(
                store.field_state(Field::PlaylistFile).0,
                "/generated/first.m3u"
            );
        });
    }

    #[test]
    fn a_picker_of_a_wizard_that_was_replaced_chooses_nothing_for_the_new_one() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            file_form(&store);
            let (written, reply) = futures_channel::oneshot::channel();
            let answer = held_picker(&state, &store, Some(reply));
            // The first-run wizard replaces the open one before the picker
            // answers; its own file form is where the answer would land.
            store.open_first_run();
            store.send(WizardEvent::Tap(Target::AddPlaylist));
            store.send(WizardEvent::Tap(Target::SourceType));
            store.send(WizardEvent::Tap(Target::Kind(PlaylistKind::M3uFile)));
            answer.send(()).unwrap();
            written.send(copy("/generated/old.m3u")).unwrap();
            state.settle();
            assert_eq!(store.saving_file(), None);
            assert!(store.field_state(Field::PlaylistFile).0.is_empty());
        });
    }

    #[test]
    fn add_pressed_for_a_copy_does_not_start_once_the_form_is_being_edited() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            file_form(&store);
            let written = begin_pick(&state, &store);
            store.send(WizardEvent::Tap(Target::Submit));
            store.send(WizardEvent::Tap(Target::OptionalDetails));
            store.send(WizardEvent::Tap(Target::Field(Field::EpgUrl)));
            assert_eq!(
                store.editing_field(),
                Some(Field::EpgUrl),
                "the guide entry is open"
            );
            written.send(copy("/generated/synthetic.m3u")).unwrap();
            state.settle();
            assert_eq!(state.next_import.get(), 0, "no import under an open entry");
            assert_eq!(
                store.field_state(Field::PlaylistFile).0,
                "/generated/synthetic.m3u"
            );
        });
    }

    #[test]
    fn a_linked_file_shows_its_name_while_its_copy_is_pending_and_add_waits_for_it() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            file_form(&store);
            let written = begin_pick(&state, &store);
            assert_eq!(store.saving_file().as_deref(), Some("synthetic.m3u"));
            store.send(WizardEvent::Tap(Target::Submit));
            assert_eq!(state.next_import.get(), 0);
            // A device that reads the picked file again answers its origin.
            written
                .send(Some(PickedPlaylistFile {
                    path: "/generated/synthetic.m3u".into(),
                    origin: Some("/home/example/synthetic.m3u".into()),
                }))
                .unwrap();
            state.settle();
            assert_eq!(state.next_import.get(), 1, "Add starts once the copy is in");
            assert_eq!(store.saving_file(), None);
            assert_eq!(
                store.field_state(Field::PlaylistFile).0,
                "/generated/synthetic.m3u"
            );
        });
    }

    #[test]
    fn closing_the_wizard_while_the_copy_is_pending_drops_the_copy() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            file_form(&store);
            let written = begin_pick(&state, &store);
            store.close_after_external_import();
            assert!(!store.is_open());
            written.send(copy("/generated/late.m3u")).unwrap();
            state.settle();
            assert!(!store.is_open());
            assert_eq!(state.next_import.get(), 0);
            file_form(&store);
            assert!(store.field_state(Field::PlaylistFile).0.is_empty());
            assert_eq!(store.saving_file(), None);
        });
    }

    #[test]
    fn editing_clipboard_and_import_lifecycle_work_end_to_end() {
        in_root(|| {
            let state = FakeState::new();
            *state.clipboard.borrow_mut() = "https://example.test/p.m3u".to_owned();
            let store = make_store(&state);
            store.open_add();

            // Paste via clipboard port.
            store.send(WizardEvent::Tap(Target::PastePlaylistLink));
            state.drain_tasks();
            assert_eq!(
                store.field_state(Field::PlaylistUrl).0,
                "https://example.test/p.m3u"
            );

            // Edit and cancel, then edit and commit.
            store.send(WizardEvent::Tap(Target::Field(Field::PlaylistUrl)));
            assert!(store.is_editing());
            assert_eq!(store.editing_field(), Some(Field::PlaylistUrl));
            store.set_editing_text("https://ignored.test/x.m3u");
            store.cancel_editing();
            assert!(!store.is_editing());
            assert_eq!(
                store.field_state(Field::PlaylistUrl).0,
                "https://example.test/p.m3u"
            );

            store.send(WizardEvent::Tap(Target::Field(Field::PlaylistUrl)));
            store.set_editing_text("https://final.test/list.m3u");
            store.key(Action::Select);
            assert!(!store.is_editing());
            assert_eq!(
                store.field_state(Field::PlaylistUrl).0,
                "https://final.test/list.m3u"
            );
            assert_eq!(state.keyboard_dismissed.get(), 2);

            // Submit import -> admit -> progress -> succeed -> Watch closes & notifies hook.
            store.send(WizardEvent::Tap(Target::Submit));
            assert_eq!(store.screen(), Some(WizardScreen::Processing));
            let admit = state.on_admitted.borrow_mut().take().expect("admit");
            admit(ImportId(1));
            {
                let mut cb = state.on_update.borrow_mut();
                let cb = cb.as_mut().expect("update");
                cb(
                    ImportId(1),
                    WizardImportUpdate::Progress(ImportProgress {
                        stage: ImportStage::Downloading,
                        done: 50,
                        total: Some(100),
                    }),
                );
            }
            assert_eq!(
                store.processing_state().progress.and_then(|p| p.percent()),
                Some(50)
            );
            let counts = ImportCounts {
                channels: 10,
                groups: 2,
                movies: 0,
                series: 0,
            };
            {
                let mut cb = state.on_update.borrow_mut();
                let cb = cb.as_mut().expect("update");
                cb(ImportId(1), WizardImportUpdate::Succeeded(counts));
            }
            assert_eq!(store.screen(), Some(WizardScreen::Succeeded));
            assert_eq!(store.succeeded_counts(), Some(counts));

            store.send(WizardEvent::Tap(Target::Done));
            assert!(!store.is_open());
            assert_eq!(state.playlist_added.get(), 1);
            assert_eq!(state.parental_closed.get(), 1);
        });
    }

    #[test]
    fn failed_import_exposes_failure_state() {
        in_root(|| {
            let state = FakeState::new();
            let store = make_store(&state);
            store.open_add();
            store.send(WizardEvent::SetField {
                field: Field::PlaylistUrl,
                value: "https://example.test/bad.m3u".to_owned(),
            });
            store.send(WizardEvent::Tap(Target::Submit));
            let admit = state.on_admitted.borrow_mut().take().expect("admit");
            admit(ImportId(1));
            {
                let mut cb = state.on_update.borrow_mut();
                cb.as_mut().expect("update")(
                    ImportId(1),
                    WizardImportUpdate::Failed(ImportFailure::new(FailureKind::Unsupported)),
                );
            }
            assert_eq!(store.screen(), Some(WizardScreen::Failed));
            assert_eq!(
                store.failed_state(),
                Some((
                    PlaylistKind::M3uUrl,
                    ImportFailure::new(FailureKind::Unsupported),
                ))
            );
        });
    }
}
