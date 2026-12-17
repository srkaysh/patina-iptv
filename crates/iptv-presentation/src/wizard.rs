//! The first-run and add-playlist wizard as a pure state machine.
//!
//! The app feeds [`WizardEvent`]s (remote keys, touch taps, text-entry and
//! clipboard results, import progress and results) into [`Wizard::handle`]
//! and performs the [`WizardEffect`] it returns (open a text entry, read the
//! clipboard, start or cancel an import, close the wizard). Nothing here
//! does I/O or reads a clock.
//!
//! First run opens on welcome with an add action and, where supported, a
//! restore action. The form starts with the M3U link source and offers a
//! source picker for other formats.
//!
//! - A recoverable failure returns to the form with the chosen type and
//!   every entered value kept, focus on the field most likely at fault
//!   (AC02). Provider failures are typed so they never look like an empty
//!   playlist (AC11).
//! - Back from the source picker returns to the form's source control.
//!   Back from the form returns to welcome or closes the settings wizard.
//! - Submitting while an import runs does nothing. Canceling a draft with
//!   a required guide waits for that import's result before another submit.
//!   Progress and results are matched by import ID. Stale IDs are ignored.
//!
//! Secrets: usernames, passwords, MAC addresses and serials print as `***` in
//! `Debug`; URLs print only `scheme://host[:port]` because playlist URLs
//! often carry credentials in their path or query. Labels and the empty
//! state's wording are the shell's own (i18n), not stored here.

use iptv_core::add_playlist::{UrlError, UrlScheme, url_origin, validate_url};
use iptv_providers::xtream::xmltv_url_from_m3u;
use std::collections::BTreeMap;

pub use iptv_core::add_playlist::{
    DraftGuide, DraftSource, FailureKind, ImportCounts, ImportFailure, ImportId, ImportInput,
    ImportProgress, ImportStage, PlaylistDraft, SecretText, UrlText, normalize_mac,
};
use std::fmt;

/// The available library to open after adding an Emby source.
pub fn emby_destination(counts: ImportCounts) -> Option<iptv_core::vod::Kind> {
    if counts.movies > 0 {
        Some(iptv_core::vod::Kind::Movie)
    } else {
        (counts.series > 0).then_some(iptv_core::vod::Kind::Series)
    }
}

/// What the user is adding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PlaylistKind {
    M3uUrl,
    M3uFile,
    Xtream,
    Stalker,
    Emby,
}

impl PlaylistKind {
    /// Type-list order.
    pub const ALL: [PlaylistKind; 5] = [
        PlaylistKind::M3uUrl,
        PlaylistKind::M3uFile,
        PlaylistKind::Xtream,
        PlaylistKind::Stalker,
        PlaylistKind::Emby,
    ];

    /// The form's fields, in focus order.
    pub fn fields(self) -> &'static [Field] {
        use Field::*;
        match self {
            PlaylistKind::M3uUrl => &[PlaylistUrl, Name, EpgUrl],
            PlaylistKind::M3uFile => &[PlaylistFile, Name, EpgUrl],
            PlaylistKind::Xtream => &[Server, Username, Password, Name, EpgUrl],
            PlaylistKind::Emby => &[Server, Username, Password],
            PlaylistKind::Stalker => &[PortalUrl, Mac, Serial, Name, EpgUrl],
        }
    }

    pub fn has_field(self, field: Field) -> bool {
        self.fields().contains(&field)
    }

    /// Where the content comes from: the field a network or parse failure
    /// points at.
    fn source_field(self) -> Field {
        match self {
            PlaylistKind::M3uUrl => Field::PlaylistUrl,
            PlaylistKind::M3uFile => Field::PlaylistFile,
            PlaylistKind::Xtream | PlaylistKind::Emby => Field::Server,
            PlaylistKind::Stalker => Field::PortalUrl,
        }
    }

    /// The account identity: the field an authentication failure points at.
    /// M3U credentials live inside the URL.
    fn auth_field(self) -> Field {
        match self {
            PlaylistKind::Xtream | PlaylistKind::Emby => Field::Username,
            PlaylistKind::Stalker => Field::Mac,
            other => other.source_field(),
        }
    }
}

/// Where a field's characters are on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// At rest, in a form's row.
    Form,
    /// In the text entry, while they are typed.
    Typing,
}

/// One input of the parameters form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Field {
    PlaylistUrl,
    /// A path or content URI from the platform's file picker.
    PlaylistFile,
    Server,
    Username,
    Password,
    PortalUrl,
    Mac,
    /// Optional box serial number; some Stalker portals check it.
    Serial,
    /// Optional display name.
    Name,
    /// Optional; Xtream and Stalker portals usually provide their own guide.
    EpgUrl,
}

impl Field {
    const COUNT: usize = 10;

    /// Whether the shell hides this field's characters there: the one list
    /// of a playlist's secrets, for adding and editing. A username can be
    /// read while it is typed.
    pub fn is_masked(self, shown: Shown) -> bool {
        match self {
            Field::Password | Field::Mac | Field::Serial => true,
            Field::Username => shown == Shown::Form,
            _ => false,
        }
    }

    /// Never shown in `Debug` or put back into a text entry.
    pub fn is_secret(self) -> bool {
        self.is_masked(Shown::Form)
    }

    pub fn is_url(self) -> bool {
        matches!(
            self,
            Field::PlaylistUrl | Field::Server | Field::PortalUrl | Field::EpgUrl
        )
    }

    pub fn is_required(self) -> bool {
        !matches!(self, Field::Serial | Field::Name | Field::EpgUrl)
    }

    /// Text fields take clipboard text; the file field is filled by the
    /// picker only.
    pub fn accepts_paste(self) -> bool {
        self != Field::PlaylistFile
    }
}

/// Everything typed so far, for every field (kept when the type changes, so
/// going back and forth loses nothing). `Debug` redacts as described in the
/// module docs.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FormValues([String; Field::COUNT]);

impl FormValues {
    pub fn get(&self, field: Field) -> &str {
        &self.0[field as usize]
    }

    pub fn set(&mut self, field: Field, value: impl Into<String>) {
        self.0[field as usize] = value.into();
    }
}

impl fmt::Debug for FormValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut map = f.debug_map();
        for (i, value) in self.0.iter().enumerate() {
            if value.is_empty() {
                continue;
            }
            let field = FIELDS_BY_INDEX[i];
            if field.is_secret() {
                map.entry(&field, &format_args!("***"));
            } else if field.is_url() {
                map.entry(&field, &format_args!("{}", url_origin(value)));
            } else {
                map.entry(&field, value);
            }
        }
        map.finish()
    }
}

const FIELDS_BY_INDEX: [Field; Field::COUNT] = [
    Field::PlaylistUrl,
    Field::PlaylistFile,
    Field::Server,
    Field::Username,
    Field::Password,
    Field::PortalUrl,
    Field::Mac,
    Field::Serial,
    Field::Name,
    Field::EpgUrl,
];

/// Why a field was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldError {
    Required,
    ContainsWhitespace,
    /// The playlist and EPG URLs need `http://` or `https://`.
    MissingScheme,
    UnsupportedScheme,
    InvalidHost,
    InvalidPort,
    /// Not 12 hexadecimal digits.
    InvalidMac,
}

impl From<UrlError> for FieldError {
    fn from(error: UrlError) -> Self {
        match error {
            UrlError::ContainsWhitespace => Self::ContainsWhitespace,
            UrlError::MissingScheme => Self::MissingScheme,
            UrlError::UnsupportedScheme => Self::UnsupportedScheme,
            UrlError::InvalidHost => Self::InvalidHost,
            UrlError::InvalidPort => Self::InvalidPort,
        }
    }
}

/// Validates one field's raw value (surrounding whitespace is ignored,
/// except that a password must not be empty).
pub fn validate_field(field: Field, value: &str) -> Result<(), FieldError> {
    let value = if field == Field::Password {
        value
    } else {
        value.trim()
    };
    if value.is_empty() {
        return if field.is_required() {
            Err(FieldError::Required)
        } else {
            Ok(())
        };
    }
    match field {
        Field::PlaylistUrl | Field::EpgUrl => {
            validate_url(value, UrlScheme::Required).map_err(FieldError::from)
        }
        Field::Server | Field::PortalUrl => {
            validate_url(value, UrlScheme::Optional).map_err(FieldError::from)
        }
        Field::Mac => normalize_mac(value)
            .map(|_| ())
            .ok_or(FieldError::InvalidMac),
        _ => Ok(()),
    }
}

/// Where the wizard was opened from: decides where Back from the form
/// goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// No playlists yet: the empty state is the root.
    FirstRun,
    /// "Add playlist" from settings: Back from the form closes.
    Settings,
}

/// The screen being shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Empty,
    ChooseType {
        focus: Target,
    },
    Form,
    /// The host is admitting a submitted import and will assign its identity.
    Admitting,
    /// The form is locked; Back or [`WizardEvent::Cancel`] stops it.
    Processing {
        id: ImportId,
        progress: Option<ImportProgress>,
    },
    /// A required-guide import is settling a cancellation at publication.
    Canceling {
        id: ImportId,
    },
    Succeeded {
        id: ImportId,
        counts: ImportCounts,
    },
    /// An unrecoverable failure.
    Failed {
        failure: ImportFailure,
    },
    Closed,
}

/// The focused (or tapped) control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    AddPlaylist,
    SyncDevice,
    RestoreBackup,
    /// Opens optional fixture browsing during first-run setup.
    ExploreSports,
    SourceType,
    Kind(PlaylistKind),
    Field(Field),
    PastePlaylistLink,
    OptionalDetails,
    Submit,
    Back,
    CancelImport,
    Done,
    ChooseAnotherType,
}

#[derive(Clone, PartialEq, Eq)]
pub enum WizardEvent {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    /// Touch: focus this control and activate it.
    Tap(Target),
    /// Text entry for `field` finished with `value`.
    SetField {
        field: Field,
        value: String,
    },
    /// Paste into the focused field.
    Paste,
    /// The clipboard read requested by [`WizardEffect::ReadClipboard`].
    ClipboardText {
        field: Field,
        text: Option<String>,
    },
    /// The picker answered with a file called `name` and its copy is being
    /// written. The form shows the name at once; adding waits for the copy.
    FileChosen(String),
    /// The copy of the chosen file could not be written.
    FileSaveFailed,
    /// The copy is written (`path`); `None` when the picker was dismissed.
    FilePicked(Option<String>),
    /// A picked file this device can read again: its private copy (`path`)
    /// and where it was picked from (`origin`), kept for refreshes (#551).
    FileLinked {
        path: String,
        origin: SecretText,
    },
    /// Stop the running import.
    Cancel,
    Progress {
        id: ImportId,
        progress: ImportProgress,
    },
    Succeeded {
        id: ImportId,
        counts: ImportCounts,
    },
    Failed {
        id: ImportId,
        failure: ImportFailure,
    },
}

impl std::fmt::Debug for WizardEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Up => f.write_str("Up"),
            Self::Down => f.write_str("Down"),
            Self::Left => f.write_str(stringify!(Left)),
            Self::Right => f.write_str(stringify!(Right)),
            Self::Ok => f.write_str("Ok"),
            Self::Back => f.write_str("Back"),
            Self::Tap(target) => f.debug_tuple("Tap").field(target).finish(),
            Self::SetField { field, .. } => f
                .debug_struct("SetField")
                .field("field", field)
                .field("value", &"[redacted]")
                .finish(),
            Self::Paste => f.write_str("Paste"),
            Self::ClipboardText { field, .. } => f
                .debug_struct("ClipboardText")
                .field("field", field)
                .field("text", &"[redacted]")
                .finish(),
            Self::FileChosen(_) => f.write_str("FileChosen([redacted])"),
            Self::FileSaveFailed => f.write_str("FileSaveFailed"),
            Self::FilePicked(_) => f.debug_tuple("FilePicked").field(&"[redacted]").finish(),
            Self::FileLinked { .. } => f.write_str("FileLinked([redacted])"),
            Self::Cancel => f.write_str("Cancel"),
            Self::Progress { id, progress } => f
                .debug_struct("Progress")
                .field("id", id)
                .field("progress", progress)
                .finish(),
            Self::Succeeded { id, counts } => f
                .debug_struct("Succeeded")
                .field("id", id)
                .field("counts", counts)
                .finish(),
            Self::Failed { id, failure } => f
                .debug_struct("Failed")
                .field("id", id)
                .field("failure", failure)
                .finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WizardEffect {
    /// Open Device Sync while leaving welcome mounted underneath.
    SyncDevice,
    /// Open a backup picker while leaving welcome mounted underneath.
    RestoreBackup,
    /// Leave setup state mounted while entering separately opted-in Sports.
    ExploreSports,
    /// Open text entry for `field`, prefilled with [`Wizard::value`];
    /// answer with [`WizardEvent::SetField`].
    EditField {
        field: Field,
    },
    /// Answer with [`WizardEvent::ClipboardText`].
    ReadClipboard {
        field: Field,
    },
    /// Answer with [`WizardEvent::FilePicked`].
    PickFile,
    /// Submit a draft. The runtime admits it and assigns the operation ID.
    StartImport {
        draft: PlaylistDraft,
    },
    CancelImport {
        id: ImportId,
    },
    Close(WizardExit),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardExit {
    /// The playlist from import `id` is ready.
    Added {
        id: ImportId,
        counts: ImportCounts,
    },
    Dismissed,
}

/// Short-lived feedback; cleared by the next event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    ClipboardEmpty,
    /// The chosen file's copy could not be written; choose it again.
    FileNotSaved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wizard {
    origin: Origin,
    step: Step,
    kind: PlaylistKind,
    values: FormValues,
    /// A cleared guide counts as an edit so later playlist changes leave it blank.
    epg_url_edited: bool,
    restore_available: bool,
    sync_available: bool,
    sports_available: bool,
    /// Whether this device can pick a playlist file (#561); without a
    /// document picker the type list offers no file.
    files_available: bool,
    welcome_focus: Target,
    optional_expanded: bool,
    /// The form's focus, kept while the type list or processing is shown.
    form_focus: Target,
    errors: BTreeMap<Field, FieldError>,
    /// The last import's failure, shown on the form until the next submit.
    failure: Option<ImportFailure>,
    notice: Option<Notice>,
    /// Where the picked playlist file came from, when it can be read
    /// again ([`WizardEvent::FileLinked`]).
    file_origin: Option<SecretText>,
    /// The name of a chosen file whose copy is still being written.
    saving_file: Option<String>,
    /// Add was pressed while the copy was still being written: it starts the
    /// import when the copy arrives.
    submit_when_saved: bool,
}

impl Wizard {
    /// No playlists yet: start on the empty state.
    pub fn first_run() -> Self {
        Self::new(Origin::FirstRun, Step::Empty)
    }

    /// Enables the welcome screen's device-sync action for a capable host.
    pub fn with_sync(mut self, available: bool) -> Self {
        self.set_sync(available);
        self
    }

    /// The host gained or lost the device-sync action; focus leaves an action that is gone.
    pub fn set_sync(&mut self, available: bool) {
        self.sync_available = available;
        if !available && self.welcome_focus == Target::SyncDevice {
            self.welcome_focus = Target::AddPlaylist;
        }
    }

    /// Enables the welcome screen's restore action for a capable host.
    pub fn with_restore(mut self, available: bool) -> Self {
        self.set_restore(available);
        self
    }

    /// The host gained or lost the restore action (its document picker);
    /// the focus leaves an action that is gone.
    pub fn set_restore(&mut self, available: bool) {
        self.restore_available = available;
        if !available && self.welcome_focus == Target::RestoreBackup {
            self.welcome_focus = Target::AddPlaylist;
        }
    }

    /// Adds the setup entry when a separately approved fixture source is available.
    pub fn with_sports(mut self, available: bool) -> Self {
        self.set_sports(available);
        self
    }

    /// Updates the setup entry when the host's Sports availability changes.
    pub fn set_sports(&mut self, available: bool) {
        self.sports_available = available;
        if !available && self.welcome_focus == Target::ExploreSports {
            self.welcome_focus = Target::AddPlaylist;
        }
    }

    /// Whether setup can open the independent Sports fixture browser.
    pub fn can_explore_sports(&self) -> bool {
        self.sports_available
    }

    /// The device gained or lost its document picker. Without one a
    /// chosen file type gives way to the link it would be shared as.
    pub fn set_files(&mut self, available: bool) {
        self.files_available = available;
        if available || self.kind != PlaylistKind::M3uFile {
            return;
        }
        match self.step {
            Step::ChooseType {
                focus: Target::Kind(PlaylistKind::M3uFile),
            } => {
                self.step = Step::ChooseType {
                    focus: Target::Kind(PlaylistKind::M3uUrl),
                };
            }
            Step::ChooseType { .. } | Step::Form | Step::Empty => {}
            // An add under way or just finished keeps its type.
            _ => return,
        }
        self.kind = PlaylistKind::M3uUrl;
        self.update_epg_suggestion();
        self.errors.clear();
        self.failure = None;
        self.file_origin = None;
        self.saving_file = None;
        self.submit_when_saved = false;
        if matches!(self.form_focus, Target::Field(_)) {
            self.form_focus = Target::SourceType;
        }
    }

    /// The types this device can add, in type-list order.
    pub fn kinds(&self) -> impl Iterator<Item = PlaylistKind> + Clone + use<> {
        let files = self.files_available;
        PlaylistKind::ALL
            .into_iter()
            .filter(move |kind| files || *kind != PlaylistKind::M3uFile)
    }

    /// From settings: start on the M3U link form.
    pub fn add_playlist() -> Self {
        Self::new(Origin::Settings, Step::Form)
    }

    fn new(origin: Origin, step: Step) -> Self {
        Wizard {
            origin,
            step,
            kind: PlaylistKind::M3uUrl,
            values: FormValues::default(),
            epg_url_edited: false,
            restore_available: false,
            sync_available: false,
            sports_available: false,
            files_available: true,
            welcome_focus: Target::AddPlaylist,
            optional_expanded: false,
            form_focus: Target::SourceType,
            errors: BTreeMap::new(),
            failure: None,
            notice: None,
            file_origin: None,
            saving_file: None,
            submit_when_saved: false,
        }
    }

    pub fn origin(&self) -> Origin {
        self.origin
    }

    pub fn step(&self) -> Step {
        self.step
    }

    /// The chosen (or last chosen) type.
    pub fn kind(&self) -> PlaylistKind {
        self.kind
    }

    pub fn can_restore(&self) -> bool {
        self.restore_available
    }

    pub fn can_sync(&self) -> bool {
        self.sync_available
    }

    pub fn optional_expanded(&self) -> bool {
        self.optional_expanded
    }

    pub fn value(&self, field: Field) -> &str {
        self.values.get(field)
    }

    pub fn values(&self) -> &FormValues {
        &self.values
    }

    pub fn error(&self, field: Field) -> Option<FieldError> {
        self.errors.get(&field).copied()
    }

    pub fn failure(&self) -> Option<ImportFailure> {
        self.failure
    }

    pub fn notice(&self) -> Option<Notice> {
        self.notice
    }

    /// The name of a chosen file whose copy is still being written.
    pub fn saving_file(&self) -> Option<&str> {
        self.saving_file.as_deref()
    }

    /// Add was pressed and waits for the chosen file's copy.
    pub fn waiting_for_file(&self) -> bool {
        self.submit_when_saved
    }

    /// The focused control; `None` while processing (OK must not cancel by
    /// accident) and once closed.
    pub fn focus(&self) -> Option<Target> {
        match self.step {
            Step::Empty => Some(self.welcome_focus),
            Step::ChooseType { focus } => Some(focus),
            Step::Form => Some(self.form_focus),
            Step::Succeeded { .. } => Some(Target::Done),
            Step::Failed { .. } => Some(Target::ChooseAnotherType),
            Step::Admitting | Step::Processing { .. } | Step::Canceling { .. } | Step::Closed => {
                None
            }
        }
    }

    pub fn handle(&mut self, event: WizardEvent) -> Option<WizardEffect> {
        self.notice = None;
        // A chosen file's copy ends when the disk is done, whichever of these
        // screens is showing then.
        if matches!(
            event,
            WizardEvent::FilePicked(_)
                | WizardEvent::FileLinked { .. }
                | WizardEvent::FileSaveFailed
        ) && matches!(self.step, Step::Empty | Step::ChooseType { .. })
        {
            return self.on_form(event);
        }
        match self.step {
            Step::Empty => self.on_empty(event),
            Step::ChooseType { focus } => self.on_choose_type(focus, event),
            Step::Form => self.on_form(event),
            Step::Admitting => None,
            Step::Processing { id, .. } => self.on_processing(id, event),
            Step::Canceling { id } => match event {
                WizardEvent::Succeeded { .. } | WizardEvent::Failed { .. } => {
                    self.on_processing(id, event)
                }
                _ => None,
            },
            Step::Succeeded { id, counts } => match event {
                WizardEvent::Ok | WizardEvent::Back | WizardEvent::Tap(Target::Done) => {
                    self.step = Step::Closed;
                    Some(WizardEffect::Close(WizardExit::Added { id, counts }))
                }
                _ => None,
            },
            Step::Failed { .. } => match event {
                WizardEvent::Ok
                | WizardEvent::Back
                | WizardEvent::Tap(Target::ChooseAnotherType) => {
                    self.open_source_picker();
                    None
                }
                _ => None,
            },
            Step::Closed => None,
        }
    }

    fn welcome_targets(&self) -> Vec<Target> {
        let mut targets = vec![Target::AddPlaylist];
        if self.sync_available {
            targets.push(Target::SyncDevice);
        }
        if self.restore_available {
            targets.push(Target::RestoreBackup);
        }
        if self.sports_available {
            targets.push(Target::ExploreSports);
        }
        targets
    }

    fn on_empty(&mut self, event: WizardEvent) -> Option<WizardEffect> {
        match event {
            WizardEvent::Back => self.close(),
            WizardEvent::Up => {
                let targets = self.welcome_targets();
                let idx = targets
                    .iter()
                    .position(|&t| t == self.welcome_focus)
                    .unwrap_or(0);
                self.welcome_focus = targets[idx.saturating_sub(1)];
                None
            }
            WizardEvent::Down => {
                let targets = self.welcome_targets();
                let idx = targets
                    .iter()
                    .position(|&t| t == self.welcome_focus)
                    .unwrap_or(0);
                self.welcome_focus = targets[(idx + 1).min(targets.len() - 1)];
                None
            }
            WizardEvent::Ok => self.activate_welcome(self.welcome_focus),
            WizardEvent::Tap(target) => self.activate_welcome(target),
            _ => None,
        }
    }

    fn activate_welcome(&mut self, target: Target) -> Option<WizardEffect> {
        match target {
            Target::AddPlaylist => {
                self.form_focus = Target::SourceType;
                self.step = Step::Form;
                None
            }
            Target::SyncDevice if self.sync_available => {
                self.welcome_focus = target;
                Some(WizardEffect::SyncDevice)
            }
            Target::RestoreBackup if self.restore_available => {
                self.welcome_focus = target;
                Some(WizardEffect::RestoreBackup)
            }
            Target::ExploreSports if self.sports_available => {
                self.welcome_focus = target;
                Some(WizardEffect::ExploreSports)
            }
            _ => None,
        }
    }

    fn open_source_picker(&mut self) {
        self.submit_when_saved = false;
        self.form_focus = Target::SourceType;
        self.step = Step::ChooseType {
            focus: Target::Kind(self.kind),
        };
    }

    fn on_choose_type(&mut self, focus: Target, event: WizardEvent) -> Option<WizardEffect> {
        let target = match event {
            WizardEvent::Up | WizardEvent::Down => {
                let mut targets = self.kinds().map(Target::Kind).chain([Target::Back]);
                let at = targets.clone().position(|target| target == focus)?;
                let next = if event == WizardEvent::Up {
                    at.saturating_sub(1)
                } else {
                    at + 1
                };
                if let Some(focus) = targets.nth(next) {
                    self.step = Step::ChooseType { focus };
                }
                return None;
            }
            WizardEvent::Ok => focus,
            WizardEvent::Tap(target) => target,
            WizardEvent::Back => Target::Back,
            _ => return None,
        };
        match target {
            Target::Kind(kind) if self.kinds().any(|offered| offered == kind) => self.choose(kind),
            Target::Back => self.step = Step::Form,
            _ => {}
        }
        None
    }

    /// A source selection moves to its first field. Switching sources
    /// keeps entered values and clears errors from the previous source.
    fn choose(&mut self, kind: PlaylistKind) {
        if kind != self.kind {
            self.kind = kind;
            self.update_epg_suggestion();
            self.errors.clear();
            self.failure = None;
            self.saving_file = None;
            self.submit_when_saved = false;
        }
        self.form_focus = Target::Field(kind.source_field());
        self.step = Step::Form;
    }

    fn on_form(&mut self, event: WizardEvent) -> Option<WizardEffect> {
        match event {
            WizardEvent::Up => self.move_form_focus(-1),
            WizardEvent::Down => self.move_form_focus(1),
            WizardEvent::Left => match self.form_focus {
                Target::PastePlaylistLink => self.form_focus = Target::Field(Field::PlaylistUrl),
                Target::Back => self.form_focus = Target::Submit,
                _ => {}
            },
            WizardEvent::Right => match self.form_focus {
                Target::Field(Field::PlaylistUrl) => self.form_focus = Target::PastePlaylistLink,
                Target::Submit => self.form_focus = Target::Back,
                _ => {}
            },
            WizardEvent::Ok => return self.activate(self.form_focus),
            WizardEvent::Tap(target) if self.form_targets().any(|visible| visible == target) => {
                self.form_focus = target;
                return self.activate(target);
            }
            WizardEvent::SetField { field, value } => {
                self.submit_when_saved = false;
                self.set_field(field, value);
            }
            WizardEvent::Paste => {
                if let Target::Field(field) = self.form_focus {
                    return self.request_paste(field);
                }
            }
            WizardEvent::ClipboardText { field, text } => {
                match text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                    Some(text) => {
                        let text = text.to_owned();
                        self.set_field(field, text);
                    }
                    None => self.notice = Some(Notice::ClipboardEmpty),
                }
            }
            WizardEvent::FileChosen(name) => {
                if self.kind.has_field(Field::PlaylistFile) {
                    // A newer choice replaces the older one, and an Add
                    // pressed for the older file is not carried over.
                    self.saving_file = Some(name);
                    self.submit_when_saved = false;
                    self.focus_field(Field::PlaylistFile);
                }
            }
            WizardEvent::FileSaveFailed => {
                self.saving_file = None;
                self.submit_when_saved = false;
                self.file_origin = None;
                self.values.set(Field::PlaylistFile, "");
                self.notice = Some(Notice::FileNotSaved);
            }
            // A dismissed picker changes nothing: an earlier choice still
            // being saved, and an Add waiting for it, carry on.
            WizardEvent::FilePicked(None) => {}
            WizardEvent::FilePicked(Some(path)) => {
                self.file_origin = None;
                self.set_field(Field::PlaylistFile, path);
                return self.file_saved();
            }
            WizardEvent::FileLinked { path, origin } => {
                if self.kind.has_field(Field::PlaylistFile) {
                    self.file_origin = Some(origin);
                    self.set_field(Field::PlaylistFile, path);
                    return self.file_saved();
                }
            }
            WizardEvent::Back => return self.back_from_form(),
            _ => {}
        }
        None
    }

    /// The copy of the chosen file is written. An Add pressed meanwhile
    /// starts now.
    fn file_saved(&mut self) -> Option<WizardEffect> {
        self.saving_file = None;
        if std::mem::take(&mut self.submit_when_saved) {
            return self.submit();
        }
        None
    }

    fn form_targets(&self) -> impl Iterator<Item = Target> + use<> {
        let optional_expanded = self.optional_expanded;
        let fields = self.kind.fields().iter().copied();
        std::iter::once(Target::SourceType)
            .chain(
                fields
                    .clone()
                    .filter(|field| field.is_required())
                    .map(Target::Field),
            )
            .chain((self.kind == PlaylistKind::M3uUrl).then_some(Target::PastePlaylistLink))
            .chain(std::iter::once(Target::OptionalDetails))
            .chain(
                fields
                    .filter(move |field| optional_expanded && !field.is_required())
                    .map(Target::Field),
            )
            .chain([Target::Submit, Target::Back])
    }

    fn move_form_focus(&mut self, step: isize) {
        let Some(at) = self
            .form_targets()
            .position(|target| target == self.form_focus)
        else {
            return;
        };
        if let Some(target) = self.form_targets().nth(at.saturating_add_signed(step)) {
            self.form_focus = target;
        }
    }

    fn activate(&mut self, target: Target) -> Option<WizardEffect> {
        match target {
            Target::SourceType => {
                self.open_source_picker();
                None
            }
            Target::Field(Field::PlaylistFile) => Some(WizardEffect::PickFile),
            Target::Field(field) => {
                // The form is being changed after Add: it is pressed again
                // when the user is done.
                self.submit_when_saved = false;
                Some(WizardEffect::EditField { field })
            }
            Target::PastePlaylistLink => self.request_paste(Field::PlaylistUrl),
            Target::OptionalDetails => {
                self.optional_expanded = !self.optional_expanded;
                None
            }
            Target::Submit => self.submit(),
            Target::Back => self.back_from_form(),
            _ => None,
        }
    }

    fn back_from_form(&mut self) -> Option<WizardEffect> {
        self.submit_when_saved = false;
        match self.origin {
            Origin::FirstRun => {
                self.welcome_focus = Target::AddPlaylist;
                self.step = Step::Empty;
                None
            }
            Origin::Settings => self.close(),
        }
    }

    fn focus_field(&mut self, field: Field) {
        self.optional_expanded |= !field.is_required();
        self.form_focus = Target::Field(field);
    }

    fn set_field(&mut self, field: Field, value: String) {
        if !self.kind.has_field(field) {
            return;
        }
        // Only a field already marked wrong is re-checked while typing.
        if let Some(error) = self.errors.get_mut(&field) {
            match validate_field(field, &value) {
                Ok(()) => {
                    self.errors.remove(&field);
                }
                Err(e) => *error = e,
            }
        }
        if field == Field::EpgUrl && self.value(field).trim() != value.trim() {
            self.epg_url_edited = true;
        }
        self.values.set(field, value);
        if field == Field::PlaylistUrl {
            self.update_epg_suggestion();
        }
        self.focus_field(field);
    }

    fn update_epg_suggestion(&mut self) {
        if self.epg_url_edited {
            return;
        }
        let mut guide = None;
        if self.kind == PlaylistKind::M3uUrl {
            let playlist = self.value(Field::PlaylistUrl);
            if validate_field(Field::PlaylistUrl, playlist).is_ok() {
                guide = xmltv_url_from_m3u(playlist);
            }
        }
        if guide.is_some() && self.value(Field::EpgUrl).is_empty() {
            self.optional_expanded = true;
        }
        self.values
            .set(Field::EpgUrl, guide.as_ref().map_or("", |url| url.expose()));
    }

    fn request_paste(&mut self, field: Field) -> Option<WizardEffect> {
        (self.kind.has_field(field) && field.accepts_paste()).then(|| {
            self.submit_when_saved = false;
            self.focus_field(field);
            WizardEffect::ReadClipboard { field }
        })
    }

    fn submit(&mut self) -> Option<WizardEffect> {
        if self.saving_file.is_some() {
            // The copy of the chosen file is not written yet: wait for it
            // here, in the state, not in a runtime job that would queue
            // behind the write.
            self.submit_when_saved = true;
            return None;
        }
        self.errors = self
            .kind
            .fields()
            .iter()
            .filter_map(|f| {
                if self.kind == PlaylistKind::Emby && *f == Field::Password {
                    return None;
                }
                validate_field(*f, self.values.get(*f))
                    .err()
                    .map(|e| (*f, e))
            })
            .collect();
        if let Some(first) = self
            .kind
            .fields()
            .iter()
            .find(|f| self.errors.contains_key(f))
        {
            self.focus_field(*first);
            return None;
        }
        self.failure = None;
        self.step = Step::Admitting;
        Some(WizardEffect::StartImport {
            draft: self.draft(),
        })
    }

    /// The runtime accepted the submitted draft and assigned its identity.
    pub fn admit_import(&mut self, id: ImportId) {
        if self.step == Step::Admitting {
            self.step = Step::Processing { id, progress: None };
        }
    }

    /// The draft for the current values. Only meaningful once they validate.
    fn draft(&self) -> PlaylistDraft {
        let text = |f: Field| self.values.get(f).trim().to_owned();
        let optional = |f: Field| Some(text(f)).filter(|t| !t.is_empty());
        let source = match self.kind {
            PlaylistKind::M3uUrl => DraftSource::M3uUrl {
                url: UrlText::new(text(Field::PlaylistUrl)),
            },
            PlaylistKind::M3uFile => DraftSource::M3uFile {
                path: text(Field::PlaylistFile),
                origin: self.file_origin.clone(),
            },
            PlaylistKind::Xtream => DraftSource::Xtream {
                server: UrlText::new(text(Field::Server)),
                username: SecretText::new(text(Field::Username)),
                password: SecretText::new(self.values.get(Field::Password)),
            },
            PlaylistKind::Emby => DraftSource::Emby {
                server: UrlText::new(text(Field::Server)),
                username: SecretText::new(text(Field::Username)),
                password: SecretText::new(self.values.get(Field::Password)),
            },
            PlaylistKind::Stalker => DraftSource::Stalker {
                portal: UrlText::new(text(Field::PortalUrl)),
                mac: SecretText::new(
                    normalize_mac(self.values.get(Field::Mac)).unwrap_or_default(),
                ),
                serial: optional(Field::Serial).map(SecretText::new),
            },
        };
        PlaylistDraft {
            source,
            name: self
                .kind
                .has_field(Field::Name)
                .then(|| optional(Field::Name))
                .flatten(),
            epg_url: self
                .kind
                .has_field(Field::EpgUrl)
                .then(|| optional(Field::EpgUrl))
                .flatten()
                .map(UrlText::new)
                .map(if self.epg_url_edited {
                    DraftGuide::Required
                } else {
                    DraftGuide::Suggested
                }),
        }
    }

    fn on_processing(&mut self, running: ImportId, event: WizardEvent) -> Option<WizardEffect> {
        match event {
            WizardEvent::Cancel | WizardEvent::Back | WizardEvent::Tap(Target::CancelImport) => {
                if self.epg_url_edited
                    && self.kind.has_field(Field::EpgUrl)
                    && !self.value(Field::EpgUrl).trim().is_empty()
                {
                    // The required guide can have swapped in just before
                    // Cancel. Wait for that import's answer before retry.
                    self.step = Step::Canceling { id: running };
                } else {
                    self.fail(ImportFailure::new(FailureKind::Canceled));
                }
                Some(WizardEffect::CancelImport { id: running })
            }
            WizardEvent::Progress { id, progress } if id == running => {
                self.step = Step::Processing {
                    id,
                    progress: Some(progress),
                };
                None
            }
            WizardEvent::Succeeded { id, counts } if id == running => {
                if counts.is_empty() && self.kind != PlaylistKind::Emby {
                    self.fail(ImportFailure::new(FailureKind::EmptyPlaylist));
                } else {
                    self.step = Step::Succeeded { id, counts };
                }
                None
            }
            WizardEvent::Failed { id, failure } if id == running => {
                self.fail(failure);
                None
            }
            // OK, Submit, edits and stale results: the form is locked.
            _ => None,
        }
    }

    fn fail(&mut self, failure: ImportFailure) {
        self.failure = Some(failure);
        if matches!(
            failure.kind,
            FailureKind::Unsupported | FailureKind::Unavailable
        ) {
            self.step = Step::Failed { failure };
            return;
        }
        let field = failure.input.map(|input| match input {
            ImportInput::PlaylistAddress => self.kind.source_field(),
            ImportInput::Credentials => self.kind.auth_field(),
            ImportInput::GuideAddress => Field::EpgUrl,
        });
        match (field, failure.kind) {
            (Some(field), _) if self.kind.has_field(field) => self.focus_field(field),
            (_, FailureKind::Canceled) => self.form_focus = Target::Submit,
            (_, FailureKind::Auth) => self.focus_field(self.kind.auth_field()),
            _ => self.focus_field(self.kind.source_field()),
        }
        self.step = Step::Form;
    }

    fn close(&mut self) -> Option<WizardEffect> {
        self.step = Step::Closed;
        Some(WizardEffect::Close(WizardExit::Dismissed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FailureKind::*;
    use Field::*;
    use WizardEvent as E;

    fn set(w: &mut Wizard, field: Field, value: &str) {
        w.handle(E::SetField {
            field,
            value: value.into(),
        });
    }

    /// A wizard on `kind`'s form, every required field valid.
    fn filled(kind: PlaylistKind) -> Wizard {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(kind)));
        match kind {
            PlaylistKind::M3uUrl => set(&mut w, PlaylistUrl, "http://iptv.example.test/list.m3u"),
            PlaylistKind::M3uFile => {
                w.handle(E::FilePicked(Some("/sdcard/Download/synthetic.m3u".into())));
            }
            PlaylistKind::Xtream | PlaylistKind::Emby => {
                set(&mut w, Server, "http://panel.example.test:8080");
                set(&mut w, Username, "synthetic-user");
                set(&mut w, Password, "s3cret-pass");
            }
            PlaylistKind::Stalker => {
                set(&mut w, PortalUrl, "http://portal.example.test/c/");
                set(&mut w, Mac, "00:1a:79:00:00:01");
            }
        }
        w
    }

    #[test]
    fn submit_waits_for_runtime_admission_before_processing() {
        let mut w = filled(PlaylistKind::M3uUrl);
        let effect = w.handle(E::Tap(Target::Submit));
        let Some(WizardEffect::StartImport { draft }) = effect else {
            panic!("validated submit should request import admission");
        };
        assert_eq!(w.step(), Step::Admitting);
        assert_eq!(w.handle(E::Cancel), None);
        assert_eq!(w.step(), Step::Admitting);

        let id = ImportId(44);
        w.admit_import(id);
        assert_eq!(w.step(), Step::Processing { id, progress: None });
        assert!(matches!(draft.source, DraftSource::M3uUrl { .. }));
    }

    fn submit(w: &mut Wizard) -> Option<(ImportId, PlaylistDraft)> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        match w.handle(E::Tap(Target::Submit)) {
            Some(WizardEffect::StartImport { draft }) => {
                let id = ImportId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
                w.admit_import(id);
                Some((id, draft))
            }
            _ => None,
        }
    }

    // --- Navigation and focus restoration (AC01, AC13) ---

    #[test]
    fn first_run_opens_the_default_form_from_welcome() {
        let mut w = Wizard::first_run();
        assert_eq!(w.step(), Step::Empty);
        assert_eq!(w.focus(), Some(Target::AddPlaylist));
        assert_eq!(w.handle(E::Up), None);
        assert_eq!(w.step(), Step::Empty);
        assert_eq!(w.handle(E::Ok), None);
        assert_eq!(w.step(), Step::Form);
        assert_eq!(w.kind(), PlaylistKind::M3uUrl);
        assert_eq!(w.focus(), Some(Target::SourceType));
    }

    #[test]
    fn restore_is_offered_only_on_hosts_with_the_capability() {
        let mut w = Wizard::first_run();
        assert_eq!(w.handle(E::Tap(Target::RestoreBackup)), None);
        w.handle(E::Down);
        assert_eq!(w.focus(), Some(Target::AddPlaylist));

        let mut w = Wizard::first_run().with_restore(true);
        w.handle(E::Down);
        assert_eq!(w.focus(), Some(Target::RestoreBackup));
        assert_eq!(w.handle(E::Ok), Some(WizardEffect::RestoreBackup));
        assert_eq!(w.step(), Step::Empty);
        assert_eq!(w.focus(), Some(Target::RestoreBackup));
        w.handle(E::Up);
        assert_eq!(
            w.handle(E::Tap(Target::RestoreBackup)),
            Some(WizardEffect::RestoreBackup)
        );
        assert_eq!(w.focus(), Some(Target::RestoreBackup));
        assert_eq!(w.handle(E::Tap(Target::AddPlaylist)), None);
        assert_eq!(w.focus(), Some(Target::SourceType));
    }

    #[test]
    fn a_device_without_a_file_picker_offers_no_file_type() {
        let mut w = Wizard::add_playlist();
        w.set_files(false);
        assert!(!w.kinds().any(|kind| kind == PlaylistKind::M3uFile));
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Down);
        assert_eq!(
            w.focus(),
            Some(Target::Kind(PlaylistKind::Xtream)),
            "the list skips the file type"
        );
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        assert_eq!(w.kind(), PlaylistKind::M3uUrl, "a file cannot be chosen");
        w.set_files(true);
        assert_eq!(w.kinds().count(), PlaylistKind::ALL.len());
    }

    #[test]
    fn a_file_type_whose_picker_goes_away_gives_way_to_a_link() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        assert_eq!(w.kind(), PlaylistKind::M3uFile);
        w.set_files(false);
        assert_eq!(w.kind(), PlaylistKind::M3uUrl);
        assert_eq!(w.focus(), Some(Target::SourceType));
        w.handle(E::Tap(Target::SourceType));
        assert_eq!(w.focus(), Some(Target::Kind(PlaylistKind::M3uUrl)));
    }

    #[test]
    fn a_restore_action_that_goes_away_takes_its_focus_along() {
        let mut w = Wizard::first_run();
        w.set_restore(true);
        w.handle(E::Down);
        assert_eq!(w.focus(), Some(Target::RestoreBackup));
        w.set_restore(false);
        assert!(!w.can_restore());
        assert_eq!(w.focus(), Some(Target::AddPlaylist));
        assert_eq!(w.handle(E::Tap(Target::RestoreBackup)), None);
    }

    #[test]
    fn sync_from_another_device_is_offered_and_reachable_on_first_run() {
        let mut w = Wizard::first_run().with_sync(true).with_restore(true);
        assert!(w.can_sync());
        assert_eq!(w.focus(), Some(Target::AddPlaylist));

        assert_eq!(w.handle(E::Down), None);
        assert_eq!(w.focus(), Some(Target::SyncDevice));
        assert_eq!(w.handle(E::Ok), Some(WizardEffect::SyncDevice));

        assert_eq!(w.handle(E::Down), None);
        assert_eq!(w.focus(), Some(Target::RestoreBackup));
        assert_eq!(w.handle(E::Up), None);
        assert_eq!(w.focus(), Some(Target::SyncDevice));

        w.set_sync(false);
        assert!(!w.can_sync());
        assert_eq!(w.focus(), Some(Target::AddPlaylist));
        assert_eq!(w.handle(E::Tap(Target::SyncDevice)), None);
    }

    #[test]
    fn back_from_the_empty_state_dismisses() {
        let mut w = Wizard::first_run();
        assert_eq!(
            w.handle(E::Back),
            Some(WizardEffect::Close(WizardExit::Dismissed))
        );
        assert_eq!(w.step(), Step::Closed);
        assert_eq!(w.focus(), None);
    }

    #[test]
    fn back_from_picker_returns_to_source_type_then_to_welcome() {
        let mut w = Wizard::first_run();
        w.handle(E::Ok);
        w.handle(E::Ok);
        for _ in PlaylistKind::ALL {
            w.handle(E::Down);
        }
        assert_eq!(w.focus(), Some(Target::Back));
        assert_eq!(w.handle(E::Ok), None);
        assert_eq!(w.step(), Step::Form);
        assert_eq!(w.focus(), Some(Target::SourceType));
        assert_eq!(w.handle(E::Back), None);
        assert_eq!(w.step(), Step::Empty);
        assert_eq!(w.focus(), Some(Target::AddPlaylist));
    }

    #[test]
    fn settings_entry_starts_on_the_default_form_and_back_dismisses() {
        let mut w = Wizard::add_playlist();
        assert_eq!(w.origin(), Origin::Settings);
        assert_eq!(w.focus(), Some(Target::SourceType));
        assert_eq!(
            w.handle(E::Back),
            Some(WizardEffect::Close(WizardExit::Dismissed))
        );
    }

    #[test]
    fn type_list_focus_moves_and_clamps() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Ok);
        w.handle(E::Up);
        assert_eq!(w.focus(), Some(Target::Kind(PlaylistKind::M3uUrl)));
        for _ in 0..6 {
            w.handle(E::Down);
        }
        assert_eq!(w.focus(), Some(Target::Back));
        w.handle(E::Up);
        assert_eq!(w.focus(), Some(Target::Kind(PlaylistKind::Emby)));
        w.handle(E::Up);
        assert_eq!(w.focus(), Some(Target::Kind(PlaylistKind::Stalker)));
        w.handle(E::Up);
        assert_eq!(w.focus(), Some(Target::Kind(PlaylistKind::Xtream)));
        w.handle(E::Ok);
        assert_eq!(w.step(), Step::Form);
        assert_eq!(w.kind(), PlaylistKind::Xtream);
        assert_eq!(w.focus(), Some(Target::Field(Server)));
    }

    #[test]
    fn each_type_opens_its_own_fields_on_the_first_one() {
        let expected: [(PlaylistKind, &[Field]); 5] = [
            (PlaylistKind::M3uUrl, &[PlaylistUrl, Name, EpgUrl]),
            (PlaylistKind::M3uFile, &[PlaylistFile, Name, EpgUrl]),
            (
                PlaylistKind::Xtream,
                &[Server, Username, Password, Name, EpgUrl],
            ),
            (
                PlaylistKind::Stalker,
                &[PortalUrl, Mac, Serial, Name, EpgUrl],
            ),
            (PlaylistKind::Emby, &[Server, Username, Password]),
        ];
        for (kind, fields) in expected {
            assert_eq!(kind.fields(), fields);
            let mut w = Wizard::add_playlist();
            w.handle(E::Tap(Target::SourceType));
            w.handle(E::Tap(Target::Kind(kind)));
            assert_eq!(w.focus(), Some(Target::Field(fields[0])), "{kind:?}");
        }
    }

    #[test]
    fn form_focus_includes_only_disclosed_fields() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::Stalker)));
        w.handle(E::Up);
        assert_eq!(w.focus(), Some(Target::SourceType));
        for target in [
            Target::Field(PortalUrl),
            Target::Field(Mac),
            Target::OptionalDetails,
        ] {
            w.handle(E::Down);
            assert_eq!(w.focus(), Some(target));
        }
        assert!(!w.optional_expanded());
        assert_eq!(w.handle(E::Tap(Target::Field(Name))), None);
        w.handle(E::Down);
        assert_eq!(w.focus(), Some(Target::Submit));

        w.handle(E::Up);
        w.handle(E::Ok);
        assert!(w.optional_expanded());
        for target in [
            Target::Field(Serial),
            Target::Field(Name),
            Target::Field(EpgUrl),
            Target::Submit,
            Target::Back,
        ] {
            w.handle(E::Down);
            assert_eq!(w.focus(), Some(target));
        }
        w.handle(E::Down);
        assert_eq!(w.focus(), Some(Target::Back));
        w.handle(E::Left);
        assert_eq!(w.focus(), Some(Target::Submit));
    }

    #[test]
    fn choosing_the_same_source_keeps_entered_values() {
        let mut w = filled(PlaylistKind::Xtream);
        w.handle(E::Tap(Target::SourceType));
        assert_eq!(w.focus(), Some(Target::Kind(PlaylistKind::Xtream)));
        w.handle(E::Ok);
        assert_eq!(w.focus(), Some(Target::Field(Server)));
        assert_eq!(w.value(Username), "synthetic-user");
    }

    #[test]
    fn another_type_starts_fresh_focus_and_errors_but_keeps_shared_values() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::Xtream)));
        set(&mut w, Name, "Synthetic TV");
        submit(&mut w);
        assert!(w.error(Server).is_some());
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Up);
        w.handle(E::Ok);
        assert_eq!(w.kind(), PlaylistKind::M3uFile);
        assert_eq!(w.focus(), Some(Target::Field(PlaylistFile)));
        assert_eq!(w.error(Server), None);
        assert_eq!(w.value(Name), "Synthetic TV");
    }

    // --- Field entry, picker and clipboard ---

    #[test]
    fn ok_on_a_text_field_requests_text_entry_and_set_field_fills_it() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Down);
        assert_eq!(
            w.handle(E::Ok),
            Some(WizardEffect::EditField { field: PlaylistUrl })
        );
        set(&mut w, PlaylistUrl, "http://a.example.test/x.m3u");
        assert_eq!(w.value(PlaylistUrl), "http://a.example.test/x.m3u");
    }

    #[test]
    fn set_field_moves_focus_there_and_ignores_foreign_fields() {
        let mut w = Wizard::add_playlist();
        set(&mut w, EpgUrl, "http://epg.example.test/guide.xml");
        assert!(w.optional_expanded());
        assert_eq!(w.focus(), Some(Target::Field(EpgUrl)));
        set(&mut w, Password, "nope");
        assert_eq!(w.value(Password), "");
        assert_eq!(w.focus(), Some(Target::Field(EpgUrl)));
        let mut fresh = Wizard::first_run();
        set(&mut fresh, PlaylistUrl, "http://a.example.test");
        assert_eq!(fresh.value(PlaylistUrl), "", "not on the form yet");
    }

    #[test]
    fn the_file_field_opens_the_picker_and_a_dismissed_picker_changes_nothing() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        assert_eq!(w.handle(E::Ok), Some(WizardEffect::PickFile));
        w.handle(E::FilePicked(None));
        assert_eq!(w.value(PlaylistFile), "");
        w.handle(E::FilePicked(Some("content://docs/synthetic.m3u8".into())));
        assert_eq!(w.value(PlaylistFile), "content://docs/synthetic.m3u8");
        assert_eq!(w.focus(), Some(Target::Field(PlaylistFile)));
        assert_eq!(w.handle(E::Paste), None, "no paste into the file field");
    }

    fn file_form() -> Wizard {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        assert_eq!(w.handle(E::Ok), Some(WizardEffect::PickFile));
        w
    }

    #[test]
    fn a_chosen_file_shows_its_name_while_its_copy_is_written() {
        let mut w = file_form();
        w.handle(E::FileChosen("synthetic.m3u".into()));
        assert_eq!(w.saving_file(), Some("synthetic.m3u"));
        w.handle(E::FilePicked(Some("/private/synthetic.m3u".into())));
        assert_eq!(w.saving_file(), None);
        assert_eq!(w.value(PlaylistFile), "/private/synthetic.m3u");
    }

    #[test]
    fn add_pressed_while_the_copy_is_written_starts_when_it_arrives() {
        let mut w = file_form();
        w.handle(E::FileChosen("synthetic.m3u".into()));
        assert_eq!(w.handle(E::Tap(Target::Submit)), None, "nothing to add yet");
        assert!(w.waiting_for_file());
        assert_eq!(w.step(), Step::Form);
        let started = w.handle(E::FilePicked(Some("/private/synthetic.m3u".into())));
        let Some(WizardEffect::StartImport { draft }) = started else {
            panic!("the Add pressed meanwhile did not start: {started:?}");
        };
        assert!(matches!(
            draft.source,
            DraftSource::M3uFile { ref path, .. } if path == "/private/synthetic.m3u"
        ));
        assert!(!w.waiting_for_file());
    }

    #[test]
    fn a_failed_copy_clears_the_file_and_says_so_without_starting() {
        let mut w = file_form();
        w.handle(E::FileChosen("synthetic.m3u".into()));
        w.handle(E::Tap(Target::Submit));
        assert_eq!(w.handle(E::FileSaveFailed), None);
        assert_eq!(w.saving_file(), None);
        assert!(!w.waiting_for_file());
        assert_eq!(w.value(PlaylistFile), "");
        assert_eq!(w.notice(), Some(Notice::FileNotSaved));
        assert_eq!(w.step(), Step::Form);
    }

    #[test]
    fn a_second_choice_replaces_the_first_and_forgets_an_add_for_it() {
        let mut w = file_form();
        w.handle(E::FileChosen("first.m3u".into()));
        w.handle(E::Tap(Target::Submit));
        w.handle(E::FileChosen("second.m3u".into()));
        assert_eq!(w.saving_file(), Some("second.m3u"));
        assert!(!w.waiting_for_file(), "Add was for the first file");
        assert_eq!(
            w.handle(E::FilePicked(Some("/private/second.m3u".into()))),
            None
        );
    }

    #[test]
    fn leaving_the_file_type_forgets_the_pending_copy() {
        let mut w = file_form();
        w.handle(E::FileChosen("synthetic.m3u".into()));
        w.handle(E::Tap(Target::Submit));
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uUrl)));
        assert_eq!(w.saving_file(), None);
        assert!(!w.waiting_for_file());
    }

    #[test]
    fn a_copy_that_ends_on_the_type_list_is_not_lost() {
        let mut w = file_form();
        w.handle(E::FileChosen("synthetic.m3u".into()));
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::FilePicked(Some("/private/synthetic.m3u".into())));
        w.handle(E::Back);
        assert_eq!(w.saving_file(), None);
        assert_eq!(w.value(PlaylistFile), "/private/synthetic.m3u");
        assert!(matches!(
            w.handle(E::Tap(Target::Submit)),
            Some(WizardEffect::StartImport { .. })
        ));
    }

    #[test]
    fn a_copy_that_ends_on_the_welcome_screen_is_not_lost_and_starts_nothing() {
        let mut w = Wizard::first_run();
        w.handle(E::Tap(Target::AddPlaylist));
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        w.handle(E::FileChosen("synthetic.m3u".into()));
        w.handle(E::Tap(Target::Submit));
        w.handle(E::Back);
        assert_eq!(
            w.handle(E::FilePicked(Some("/private/synthetic.m3u".into()))),
            None
        );
        assert_eq!(w.step(), Step::Empty);
        w.handle(E::Tap(Target::AddPlaylist));
        assert_eq!(w.saving_file(), None);
        assert_eq!(w.value(PlaylistFile), "/private/synthetic.m3u");
    }

    #[test]
    fn leaving_the_form_forgets_a_pending_add() {
        let mut w = Wizard::first_run();
        w.handle(E::Tap(Target::AddPlaylist));
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        w.handle(E::FileChosen("synthetic.m3u".into()));
        w.handle(E::Tap(Target::Submit));
        w.handle(E::Back);
        w.handle(E::Tap(Target::AddPlaylist));
        assert_eq!(
            w.handle(E::FilePicked(Some("/private/synthetic.m3u".into()))),
            None
        );
    }

    #[test]
    fn a_dismissed_picker_leaves_a_choice_being_saved_and_its_add_alone() {
        let mut w = file_form();
        w.handle(E::FileChosen("synthetic.m3u".into()));
        w.handle(E::Tap(Target::Submit));
        // The file field was tapped again and that picker dismissed.
        w.handle(E::FilePicked(None));
        assert_eq!(w.saving_file(), Some("synthetic.m3u"));
        assert!(w.waiting_for_file());
        assert!(matches!(
            w.handle(E::FilePicked(Some("/private/synthetic.m3u".into()))),
            Some(WizardEffect::StartImport { .. })
        ));
    }

    #[test]
    fn changing_the_form_after_add_ends_the_pending_add() {
        type Change = fn(&mut Wizard);
        let changes: [(&str, Change); 3] = [
            ("opening an entry field", |w| {
                assert_eq!(
                    w.handle(E::Tap(Target::OptionalDetails)),
                    None,
                    "the optional fields open first"
                );
                assert_eq!(
                    w.handle(E::Tap(Target::Field(EpgUrl))),
                    Some(WizardEffect::EditField { field: EpgUrl })
                );
            }),
            ("typing into a field", |w| {
                w.handle(E::SetField {
                    field: EpgUrl,
                    value: "http://epg.example.test/guide.xml".into(),
                });
            }),
            ("pasting into a field", |w| {
                w.handle(E::Tap(Target::OptionalDetails));
                // The focus is back on the field a keyboard would be on.
                w.form_focus = Target::Field(EpgUrl);
                assert_eq!(
                    w.handle(E::Paste),
                    Some(WizardEffect::ReadClipboard { field: EpgUrl })
                );
            }),
        ];
        for (what, change) in changes {
            let mut w = file_form();
            w.handle(E::FileChosen("synthetic.m3u".into()));
            w.handle(E::Tap(Target::Submit));
            assert!(w.waiting_for_file(), "{what}: Add is waiting");
            change(&mut w);
            assert!(!w.waiting_for_file(), "{what} ends the pending Add");
            assert_eq!(
                w.handle(E::FilePicked(Some("/private/synthetic.m3u".into()))),
                None,
                "{what}: the copy arrives without starting an import"
            );
            assert_eq!(w.value(PlaylistFile), "/private/synthetic.m3u");
        }
    }

    #[test]
    fn a_picked_file_outside_the_file_form_is_ignored() {
        let mut w = Wizard::add_playlist();
        w.handle(E::FilePicked(Some("/x.m3u".into())));
        assert_eq!(w.value(PlaylistFile), "");
    }

    #[test]
    fn paste_reads_the_clipboard_for_the_focused_field_and_trims() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Down);
        assert_eq!(
            w.handle(E::Paste),
            Some(WizardEffect::ReadClipboard { field: PlaylistUrl })
        );
        w.handle(E::ClipboardText {
            field: PlaylistUrl,
            text: Some("  http://p.example.test/get.m3u\n".into()),
        });
        assert_eq!(w.value(PlaylistUrl), "http://p.example.test/get.m3u");
        assert_eq!(w.notice(), None);
    }

    #[test]
    fn explicit_paste_is_only_for_playlist_links() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Down);
        w.handle(E::Right);
        assert_eq!(w.focus(), Some(Target::PastePlaylistLink));
        assert_eq!(
            w.handle(E::Ok),
            Some(WizardEffect::ReadClipboard { field: PlaylistUrl })
        );
        assert_eq!(w.focus(), Some(Target::Field(PlaylistUrl)));

        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::Stalker)));
        assert_eq!(w.handle(E::Tap(Target::PastePlaylistLink)), None);
        w.handle(E::Down);
        assert_eq!(
            w.handle(E::Paste),
            Some(WizardEffect::ReadClipboard { field: Mac })
        );
    }

    #[test]
    fn an_empty_clipboard_leaves_the_value_and_shows_a_notice_once() {
        let mut w = Wizard::add_playlist();
        set(&mut w, PlaylistUrl, "http://kept.example.test");
        for text in [None, Some(" \n ".to_owned())] {
            w.handle(E::ClipboardText {
                field: PlaylistUrl,
                text,
            });
            assert_eq!(w.notice(), Some(Notice::ClipboardEmpty));
            assert_eq!(w.value(PlaylistUrl), "http://kept.example.test");
        }
        w.handle(E::Down);
        assert_eq!(w.notice(), None);
    }

    #[test]
    fn paste_on_submit_does_nothing() {
        let mut w = Wizard::add_playlist();
        for _ in 0..4 {
            w.handle(E::Down);
        }
        assert_eq!(w.focus(), Some(Target::Submit));
        assert_eq!(w.handle(E::Paste), None);
    }

    // --- Validation ---

    const PANEL_PLAYLIST: &str =
        "https://panel.example.test/get.php?username=demo&password=sample&type=m3u";
    const PANEL_GUIDE: &str = "https://panel.example.test/xmltv.php?username=demo&password=sample";

    #[test]
    fn pasting_an_xtream_m3u_link_suggests_a_guide_for_that_playlist() {
        let mut w = Wizard::add_playlist();
        assert_eq!(
            w.handle(E::Tap(Target::PastePlaylistLink)),
            Some(WizardEffect::ReadClipboard { field: PlaylistUrl })
        );
        w.handle(E::ClipboardText {
            field: PlaylistUrl,
            text: Some(PANEL_PLAYLIST.into()),
        });
        assert_eq!(w.value(EpgUrl), PANEL_GUIDE);
        assert!(w.optional_expanded());
        assert_eq!(w.focus(), Some(Target::Field(PlaylistUrl)));
        assert_eq!(
            w.handle(E::Tap(Target::Field(EpgUrl))),
            Some(WizardEffect::EditField { field: EpgUrl })
        );

        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        assert_eq!(w.value(EpgUrl), "");
        w.set_files(false);
        assert_eq!(w.value(EpgUrl), PANEL_GUIDE);

        set(&mut w, PlaylistUrl, "https://panel.example.test/plain.m3u");
        assert_eq!(w.value(EpgUrl), "");
        set(&mut w, PlaylistUrl, PANEL_PLAYLIST);
        let (_, draft) = submit(&mut w).unwrap();
        assert_eq!(
            draft.epg_url,
            Some(DraftGuide::Suggested(UrlText::new(PANEL_GUIDE)))
        );
    }

    #[test]
    fn inspecting_a_suggestion_keeps_it_tied_to_the_playlist() {
        let mut w = Wizard::add_playlist();
        set(&mut w, PlaylistUrl, PANEL_PLAYLIST);
        set(&mut w, EpgUrl, PANEL_GUIDE);
        set(
            &mut w,
            PlaylistUrl,
            "https://panel.example.test/get.php?username=other&password=example",
        );
        assert_eq!(
            w.value(EpgUrl),
            "https://panel.example.test/xmltv.php?username=other&password=example"
        );
    }

    #[test]
    fn a_manual_or_cleared_guide_survives_playlist_edits() {
        let manual = "https://guide.example.test/custom.xml";
        let mut w = Wizard::add_playlist();
        set(&mut w, EpgUrl, manual);
        set(&mut w, PlaylistUrl, PANEL_PLAYLIST);
        assert_eq!(w.value(EpgUrl), manual);

        let mut w = Wizard::add_playlist();
        set(&mut w, PlaylistUrl, PANEL_PLAYLIST);
        assert_eq!(w.value(EpgUrl), PANEL_GUIDE);
        set(&mut w, EpgUrl, "");
        set(
            &mut w,
            PlaylistUrl,
            "https://panel.example.test/get.php?username=other&password=example",
        );
        let (_, draft) = submit(&mut w).unwrap();
        assert_eq!(draft.epg_url, None);
    }

    #[test]
    fn required_fields_per_type() {
        for kind in PlaylistKind::ALL {
            let mut w = Wizard::add_playlist();
            w.handle(E::Tap(Target::SourceType));
            w.handle(E::Tap(Target::Kind(kind)));
            assert_eq!(submit(&mut w), None);
            for field in kind.fields() {
                let needs_password = kind != PlaylistKind::Emby || *field != Field::Password;
                let expected =
                    (field.is_required() && needs_password).then_some(FieldError::Required);
                assert_eq!(w.error(*field), expected, "{kind:?} {field:?}");
            }
            assert_eq!(w.step(), Step::Form);
        }
    }

    #[test]
    fn server_and_portal_may_omit_the_scheme_but_playlist_and_epg_urls_may_not() {
        assert_eq!(validate_field(Server, "panel.example.test:8080"), Ok(()));
        assert_eq!(validate_field(PortalUrl, "portal.example.test/c/"), Ok(()));
        assert_eq!(
            validate_field(PlaylistUrl, "list.example.test/a.m3u"),
            Err(FieldError::MissingScheme)
        );
        assert_eq!(
            validate_field(EpgUrl, "epg.example.test/a.xml"),
            Err(FieldError::MissingScheme)
        );
        assert_eq!(
            validate_field(Server, "ftp://panel.example.test"),
            Err(FieldError::UnsupportedScheme)
        );
    }

    #[test]
    fn mac_rules() {
        for mac in [
            "00:1a:79:12:34:56",
            "00-1A-79-12-34-56",
            "001A.7912.3456",
            "001a79123456",
            " 00:1A:79:12:34:56 ",
        ] {
            assert_eq!(
                normalize_mac(mac).as_deref(),
                Some("00:1A:79:12:34:56"),
                "{mac}"
            );
            assert_eq!(validate_field(Mac, mac), Ok(()));
        }
        for mac in [
            "00:1A:79:12:34",
            "00:1A:79:12:34:56:78",
            "00:1A:79:12:34:5G",
            "x",
        ] {
            assert_eq!(normalize_mac(mac), None, "{mac}");
            assert_eq!(validate_field(Mac, mac), Err(FieldError::InvalidMac));
        }
        assert_eq!(validate_field(Mac, "  "), Err(FieldError::Required));
    }

    #[test]
    fn optional_fields_may_be_blank_but_a_present_epg_url_is_checked() {
        assert_eq!(validate_field(Name, ""), Ok(()));
        assert_eq!(validate_field(EpgUrl, "   "), Ok(()));
        assert_eq!(
            validate_field(EpgUrl, "epg"),
            Err(FieldError::MissingScheme)
        );
        let mut w = filled(PlaylistKind::M3uUrl);
        set(&mut w, EpgUrl, "nonsense");
        w.handle(E::Tap(Target::OptionalDetails));
        assert!(!w.optional_expanded());
        assert_eq!(submit(&mut w), None);
        assert!(w.optional_expanded());
        assert_eq!(w.error(EpgUrl), Some(FieldError::MissingScheme));
        assert_eq!(w.focus(), Some(Target::Field(EpgUrl)));
    }

    #[test]
    fn passwords_are_not_trimmed_but_must_not_be_empty() {
        assert_eq!(validate_field(Password, ""), Err(FieldError::Required));
        assert_eq!(validate_field(Password, " "), Ok(()));
        assert_eq!(validate_field(Username, "  "), Err(FieldError::Required));
    }

    #[test]
    fn submit_with_errors_focuses_the_first_invalid_field() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::Xtream)));
        set(&mut w, Server, "http://panel.example.test");
        set(&mut w, EpgUrl, "bad");
        assert_eq!(submit(&mut w), None);
        assert_eq!(w.focus(), Some(Target::Field(Username)));
        assert_eq!(w.error(Server), None);
        assert_eq!(w.error(Username), Some(FieldError::Required));
        assert_eq!(w.error(Password), Some(FieldError::Required));
        assert_eq!(w.error(EpgUrl), Some(FieldError::MissingScheme));
    }

    #[test]
    fn editing_a_field_with_an_error_revalidates_it() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::Stalker)));
        submit(&mut w);
        set(&mut w, Mac, "00:1A");
        assert_eq!(w.error(Mac), Some(FieldError::InvalidMac));
        set(&mut w, Mac, "00:1A:79:00:00:02");
        assert_eq!(w.error(Mac), None);
        assert_eq!(w.error(PortalUrl), Some(FieldError::Required), "untouched");
    }

    // --- Submit, drafts and no double submit ---

    #[test]
    fn submit_builds_a_trimmed_provider_neutral_draft_for_each_type() {
        let mut w = filled(PlaylistKind::Stalker);
        set(&mut w, PortalUrl, "  portal.example.test/c/ ");
        set(&mut w, Name, "  Portal one ");
        let (_, draft) = submit(&mut w).unwrap();
        assert_eq!(
            draft,
            PlaylistDraft {
                source: DraftSource::Stalker {
                    portal: UrlText::new("portal.example.test/c/"),
                    mac: SecretText::new("00:1A:79:00:00:01"),
                    serial: None,
                },
                name: Some("Portal one".into()),
                epg_url: None,
            }
        );

        let mut w = filled(PlaylistKind::Stalker);
        set(&mut w, Serial, "  SYNTH0000001 ");
        let (_, draft) = submit(&mut w).unwrap();
        assert_eq!(
            draft.source,
            DraftSource::Stalker {
                portal: UrlText::new("http://portal.example.test/c/"),
                mac: SecretText::new("00:1A:79:00:00:01"),
                serial: Some(SecretText::new("SYNTH0000001")),
            }
        );

        let mut w = filled(PlaylistKind::Xtream);
        set(&mut w, Password, " pass with spaces ");
        set(&mut w, EpgUrl, " http://epg.example.test/x.xml.gz ");
        let (_, draft) = submit(&mut w).unwrap();
        let DraftSource::Xtream {
            server,
            username,
            password,
        } = &draft.source
        else {
            panic!("{draft:?}")
        };
        assert_eq!(server.expose(), "http://panel.example.test:8080");
        assert_eq!(username.expose(), "synthetic-user");
        assert_eq!(password.expose(), " pass with spaces ");
        assert_eq!(
            draft.epg_url,
            Some(DraftGuide::Required(UrlText::new(
                "http://epg.example.test/x.xml.gz"
            )))
        );
        assert_eq!(draft.name, None);

        let (_, draft) = submit(&mut filled(PlaylistKind::M3uUrl)).unwrap();
        assert!(matches!(draft.source, DraftSource::M3uUrl { .. }));
        let (_, draft) = submit(&mut filled(PlaylistKind::M3uFile)).unwrap();
        assert_eq!(
            draft.source,
            DraftSource::M3uFile {
                path: "/sdcard/Download/synthetic.m3u".into(),
                origin: None,
            }
        );
    }

    #[test]
    fn a_linked_file_keeps_its_origin_until_another_file_is_picked() {
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        w.handle(E::FileLinked {
            path: "/private/playlists/0a/synthetic.m3u".into(),
            origin: SecretText::new("/home/viewer/synthetic.m3u"),
        });
        assert_eq!(w.value(PlaylistFile), "/private/playlists/0a/synthetic.m3u");
        let (_, draft) = submit(&mut w).unwrap();
        assert_eq!(
            draft.source,
            DraftSource::M3uFile {
                path: "/private/playlists/0a/synthetic.m3u".into(),
                origin: Some(SecretText::new("/home/viewer/synthetic.m3u")),
            }
        );
        // A one-time copy picked afterwards has no origin.
        let mut w = Wizard::add_playlist();
        w.handle(E::Tap(Target::SourceType));
        w.handle(E::Tap(Target::Kind(PlaylistKind::M3uFile)));
        w.handle(E::FileLinked {
            path: "/private/playlists/0a/synthetic.m3u".into(),
            origin: SecretText::new("/home/viewer/synthetic.m3u"),
        });
        w.handle(E::FilePicked(Some(
            "/private/playlists/0b/other.m3u".into(),
        )));
        let (_, draft) = submit(&mut w).unwrap();
        assert_eq!(
            draft.source,
            DraftSource::M3uFile {
                path: "/private/playlists/0b/other.m3u".into(),
                origin: None,
            }
        );
        let linked = E::FileLinked {
            path: "/private/x.m3u".into(),
            origin: SecretText::new("/home/viewer/x.m3u"),
        };
        assert!(!format!("{linked:?}").contains("viewer"));
    }

    #[test]
    fn processing_locks_the_form_and_ignores_every_second_submit() {
        let mut w = filled(PlaylistKind::M3uUrl);
        let (id, _) = submit(&mut w).unwrap();
        assert_eq!(w.step(), Step::Processing { id, progress: None });
        assert_eq!(w.focus(), None);
        for event in [
            E::Ok,
            E::Tap(Target::Submit),
            E::Tap(Target::Field(PlaylistUrl)),
            E::Paste,
            E::Up,
            E::Down,
            E::SetField {
                field: PlaylistUrl,
                value: "http://other.example.test".into(),
            },
        ] {
            assert_eq!(w.handle(event.clone()), None, "{event:?}");
            assert!(matches!(w.step(), Step::Processing { .. }));
        }
        assert_eq!(w.value(PlaylistUrl), "http://iptv.example.test/list.m3u");
    }

    #[test]
    fn progress_updates_only_for_the_running_import() {
        let mut w = filled(PlaylistKind::M3uUrl);
        let (id, _) = submit(&mut w).unwrap();
        let p = ImportProgress {
            stage: ImportStage::Downloading,
            done: 250,
            total: Some(1000),
        };
        w.handle(E::Progress {
            id: ImportId(id.0 + 7),
            progress: p,
        });
        assert_eq!(w.step(), Step::Processing { id, progress: None });
        w.handle(E::Progress { id, progress: p });
        assert_eq!(
            w.step(),
            Step::Processing {
                id,
                progress: Some(p)
            }
        );
        assert_eq!(p.percent(), Some(25));
    }

    #[test]
    fn progress_percent_needs_a_total_and_clamps() {
        let p = |done, total| ImportProgress {
            stage: ImportStage::Parsing,
            done,
            total,
        };
        assert_eq!(p(5, None).percent(), None);
        assert_eq!(p(5, Some(0)).percent(), None);
        assert_eq!(p(50, Some(10)).percent(), Some(100));
        assert_eq!(p(u64::MAX, Some(u64::MAX)).percent(), Some(100));
    }

    #[test]
    fn success_shows_counts_and_ok_closes_with_the_import() {
        let mut w = filled(PlaylistKind::Xtream);
        let (id, _) = submit(&mut w).unwrap();
        let counts = ImportCounts {
            channels: 120,
            groups: 9,
            movies: 40,
            series: 3,
        };
        w.handle(E::Succeeded {
            id: ImportId(99),
            counts,
        });
        assert!(matches!(w.step(), Step::Processing { .. }), "stale id");
        w.handle(E::Succeeded { id, counts });
        assert_eq!(w.step(), Step::Succeeded { id, counts });
        assert_eq!(w.focus(), Some(Target::Done));
        assert_eq!(w.handle(E::Up), None);
        assert_eq!(
            w.handle(E::Ok),
            Some(WizardEffect::Close(WizardExit::Added { id, counts }))
        );
        assert_eq!(w.step(), Step::Closed);
    }

    #[test]
    fn back_on_success_also_closes_with_the_import() {
        let mut w = filled(PlaylistKind::M3uUrl);
        let (id, _) = submit(&mut w).unwrap();
        let counts = ImportCounts {
            movies: 1,
            ..Default::default()
        };
        w.handle(E::Succeeded { id, counts });
        assert_eq!(
            w.handle(E::Back),
            Some(WizardEffect::Close(WizardExit::Added { id, counts }))
        );
    }

    #[test]
    fn a_closed_wizard_ignores_everything() {
        let mut w = Wizard::first_run();
        w.handle(E::Back);
        for event in [E::Ok, E::Back, E::Tap(Target::AddPlaylist), E::Cancel] {
            assert_eq!(w.handle(event), None);
            assert_eq!(w.step(), Step::Closed);
        }
    }

    // --- Failures retain input (AC02, AC11) ---

    #[test]
    fn a_playlist_with_nothing_playable_is_an_empty_playlist_failure() {
        let mut w = filled(PlaylistKind::M3uUrl);
        let (id, _) = submit(&mut w).unwrap();
        let counts = ImportCounts {
            groups: 4,
            ..Default::default()
        };
        w.handle(E::Succeeded { id, counts });
        assert_eq!(w.step(), Step::Form);
        assert_eq!(w.failure(), Some(ImportFailure::new(EmptyPlaylist)));
        assert_eq!(w.focus(), Some(Target::Field(PlaylistUrl)));
    }

    #[test]
    fn an_empty_emby_library_can_be_added() {
        let mut w = filled(PlaylistKind::Emby);
        let (id, _) = submit(&mut w).unwrap();
        let counts = ImportCounts::default();
        w.handle(E::Succeeded { id, counts });
        assert_eq!(w.step(), Step::Succeeded { id, counts });
        assert_eq!(w.failure(), None);
    }

    #[test]
    fn recoverable_failures_keep_type_and_values_and_focus_the_likely_field() {
        let cases = [
            (PlaylistKind::M3uUrl, Network, PlaylistUrl),
            (PlaylistKind::M3uUrl, Auth, PlaylistUrl),
            (PlaylistKind::M3uUrl, Parse, PlaylistUrl),
            (PlaylistKind::M3uFile, Parse, PlaylistFile),
            (PlaylistKind::M3uFile, EmptyPlaylist, PlaylistFile),
            (PlaylistKind::Xtream, Network, Server),
            (PlaylistKind::Xtream, Auth, Username),
            (PlaylistKind::Xtream, Parse, Server),
            (PlaylistKind::Xtream, EmptyPlaylist, Server),
            (PlaylistKind::Stalker, Network, PortalUrl),
            (PlaylistKind::Stalker, Auth, Mac),
            (PlaylistKind::Stalker, Parse, PortalUrl),
        ];
        for (kind, failure, focus) in cases {
            let mut w = filled(kind);
            let before = w.values().clone();
            let (id, _) = submit(&mut w).unwrap();
            w.handle(E::Failed {
                id,
                failure: ImportFailure::new(failure),
            });
            assert_eq!(w.step(), Step::Form, "{kind:?} {failure:?}");
            assert_eq!(w.kind(), kind);
            assert_eq!(w.values(), &before, "{kind:?} {failure:?}");
            assert_eq!(w.failure(), Some(ImportFailure::new(failure)));
            assert_eq!(
                w.focus(),
                Some(Target::Field(focus)),
                "{kind:?} {failure:?}"
            );
        }
    }

    #[test]
    fn the_password_survives_an_auth_failure_and_resubmits_unchanged() {
        let mut w = filled(PlaylistKind::Xtream);
        let (first, draft) = submit(&mut w).unwrap();
        w.handle(E::Failed {
            id: first,
            failure: ImportFailure::new(Auth),
        });
        assert_eq!(w.value(Password), "s3cret-pass");
        let (second, again) = submit(&mut w).unwrap();
        assert!(second > first);
        assert_eq!(again, draft);
        assert_eq!(w.failure(), None, "cleared by the new submit");
    }

    #[test]
    fn the_importers_field_hint_wins_when_it_is_on_the_form() {
        let mut w = filled(PlaylistKind::Xtream);
        let (id, _) = submit(&mut w).unwrap();
        w.handle(E::Failed {
            id,
            failure: ImportFailure {
                kind: Network,
                input: Some(ImportInput::GuideAddress),
            },
        });
        assert_eq!(w.focus(), Some(Target::Field(EpgUrl)));

        let (id, _) = submit(&mut w).unwrap();
        w.handle(E::Failed {
            id,
            failure: ImportFailure {
                kind: Auth,
                input: Some(ImportInput::Credentials),
            },
        });
        assert_eq!(w.focus(), Some(Target::Field(Username)));
    }

    #[test]
    fn a_stale_failure_does_not_touch_the_running_import() {
        let mut w = filled(PlaylistKind::M3uUrl);
        let (id, _) = submit(&mut w).unwrap();
        w.handle(E::Failed {
            id: ImportId(id.0 + 1),
            failure: ImportFailure::new(Network),
        });
        assert_eq!(w.step(), Step::Processing { id, progress: None });
        assert_eq!(w.failure(), None);
    }

    #[test]
    fn unsupported_ends_on_the_failure_screen_and_leads_back_to_the_type_list() {
        for exit in [E::Ok, E::Back, E::Tap(Target::ChooseAnotherType)] {
            let mut w = filled(PlaylistKind::Xtream);
            let (id, _) = submit(&mut w).unwrap();
            let failure = ImportFailure::new(Unsupported);
            w.handle(E::Failed { id, failure });
            assert_eq!(w.step(), Step::Failed { failure });
            assert_eq!(w.focus(), Some(Target::ChooseAnotherType));
            assert_eq!(w.handle(E::Down), None);
            w.handle(exit);
            assert_eq!(w.focus(), Some(Target::Kind(PlaylistKind::Xtream)));
            assert_eq!(w.value(Server), "http://panel.example.test:8080");
            w.handle(E::Ok);
            assert_eq!(w.value(Password), "s3cret-pass", "still there");
        }
    }

    // --- Cancel ---

    #[test]
    fn cancel_stops_the_import_and_returns_to_submit_with_values_kept() {
        for cancel in [E::Cancel, E::Back, E::Tap(Target::CancelImport)] {
            let mut w = filled(PlaylistKind::Stalker);
            let (id, _) = submit(&mut w).unwrap();
            assert_eq!(
                w.handle(cancel.clone()),
                Some(WizardEffect::CancelImport { id })
            );
            assert_eq!(w.step(), Step::Form);
            assert_eq!(w.focus(), Some(Target::Submit));
            assert_eq!(w.failure(), Some(ImportFailure::new(Canceled)));
            assert_eq!(w.value(Mac), "00:1a:79:00:00:01");
            // The importer's late answer for the canceled id is ignored.
            w.handle(E::Succeeded {
                id,
                counts: ImportCounts {
                    channels: 3,
                    ..Default::default()
                },
            });
            assert_eq!(w.step(), Step::Form, "{cancel:?}");
        }
    }

    #[test]
    fn cancel_with_a_typed_guide_waits_for_the_matching_commit_result() {
        let counts = ImportCounts {
            channels: 3,
            ..Default::default()
        };
        for committed in [false, true] {
            let mut w = filled(PlaylistKind::M3uUrl);
            set(&mut w, Field::EpgUrl, "https://example.test/guide.xml");
            let (id, _) = submit(&mut w).unwrap();
            assert_eq!(w.handle(E::Cancel), Some(WizardEffect::CancelImport { id }));
            assert_eq!(w.step(), Step::Canceling { id });
            assert_eq!(w.handle(E::Tap(Target::Submit)), None, "cannot add twice");
            assert_eq!(w.handle(E::Back), None, "one cancellation request");
            w.handle(E::Succeeded {
                id: ImportId(id.0.wrapping_add(1)),
                counts,
            });
            assert_eq!(w.step(), Step::Canceling { id });

            if committed {
                w.handle(E::Succeeded { id, counts });
                assert_eq!(w.step(), Step::Succeeded { id, counts });
            } else {
                w.handle(E::Failed {
                    id,
                    failure: ImportFailure::new(Canceled),
                });
                assert_eq!(w.step(), Step::Form);
                assert_eq!(w.focus(), Some(Target::Submit));
                assert_eq!(w.value(Field::EpgUrl), "https://example.test/guide.xml");
            }
        }
    }

    #[test]
    fn ok_during_processing_never_cancels() {
        let mut w = filled(PlaylistKind::M3uUrl);
        submit(&mut w).unwrap();
        w.handle(E::Ok);
        w.handle(E::Ok);
        assert!(matches!(w.step(), Step::Processing { .. }));
    }

    #[test]
    fn an_importer_reported_cancel_returns_to_submit() {
        let mut w = filled(PlaylistKind::M3uUrl);
        let (id, _) = submit(&mut w).unwrap();
        assert_eq!(
            w.handle(E::Failed {
                id,
                failure: ImportFailure::new(Canceled)
            }),
            None
        );
        assert_eq!(w.focus(), Some(Target::Submit));
    }

    // --- Secrets ---

    #[test]
    fn debug_never_shows_credentials() {
        let mut w = filled(PlaylistKind::Xtream);
        set(
            &mut w,
            EpgUrl,
            "http://epguser:epgpass@epg.example.test/xmltv.php?password=epgpass",
        );
        let (_, draft) = submit(&mut w).unwrap();
        let mut m3u = filled(PlaylistKind::M3uUrl);
        set(
            &mut m3u,
            PlaylistUrl,
            "http://list.example.test/get.php?username=listuser&password=listpass",
        );
        let mut stalker = filled(PlaylistKind::Stalker);
        let (_, stalker_draft) = submit(&mut stalker).unwrap();
        let (_, m3u_draft) = submit(&mut m3u).unwrap();
        let dumps = [
            format!("{w:?}"),
            format!("{draft:?}"),
            format!("{:?}", w.values()),
            format!("{m3u:?}"),
            format!("{m3u_draft:?}"),
            format!("{stalker:?}"),
            format!("{stalker_draft:?}"),
        ];
        for dump in &dumps {
            for secret in [
                "s3cret-pass",
                "synthetic-user",
                "epguser",
                "epgpass",
                "listuser",
                "listpass",
                "00:1a:79:00:00:01",
                "00:1A:79:00:00:01",
            ] {
                assert!(!dump.contains(secret), "{secret} in {dump}");
            }
        }
        assert!(dumps[1].contains("panel.example.test:8080"));
        assert!(dumps[1].contains("UrlText(http://epg.example.test/…)"));
        assert!(dumps[3].contains("http://list.example.test/…"));
    }

    #[test]
    fn field_secrecy_and_url_classes() {
        let secret: Vec<Field> = FIELDS_BY_INDEX
            .into_iter()
            .filter(|f| f.is_secret())
            .collect();
        assert_eq!(secret, [Username, Password, Mac, Serial]);
        let masked = |shown| -> Vec<Field> {
            FIELDS_BY_INDEX
                .into_iter()
                .filter(|f| f.is_masked(shown))
                .collect()
        };
        assert_eq!(masked(Shown::Form), [Username, Password, Mac, Serial]);
        assert_eq!(masked(Shown::Typing), [Password, Mac, Serial]);
        for (i, field) in FIELDS_BY_INDEX.iter().enumerate() {
            assert_eq!(*field as usize, i, "index table in sync");
        }
        assert_eq!(url_origin("example.test"), "example.test");
        assert_eq!(url_origin("http://u:p@h.test:81"), "http://h.test:81/…");
        assert_eq!(url_origin("https://h.test"), "https://h.test");
    }
}

#[cfg(test)]
mod event_diagnostic_regression {
    use super::*;
    #[test]
    fn entry_clipboard_and_file_events_redact_their_text() {
        for event in [
            WizardEvent::SetField {
                field: Field::Password,
                value: "synthetic-private-marker".into(),
            },
            WizardEvent::ClipboardText {
                field: Field::PlaylistUrl,
                text: Some("synthetic-private-marker".into()),
            },
            WizardEvent::FilePicked(Some("synthetic-private-marker".into())),
        ] {
            assert!(!format!("{event:?}").contains("synthetic-private-marker"));
        }
    }
}
