//! Settings persistence and effective values, owned by the application runtime.
use super::file_writer::WriteError;
pub use crate::model::SaveFailure;
use crate::network::NetworkConfig;
use futures_channel::oneshot;
use iptv_settings::keys::{self, BoolKey, DurationKey, EnumKey};
use iptv_settings::{Settings, SettingsError, Target, Value};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

type SavedSettings = Option<(u64, Arc<Settings>)>;

/// Only the explicit choice crosses UI roots. An unset choice keeps
/// inheriting each root's host default.
struct Choice {
    revision: u64,
    current: Option<bool>,
    saved: Option<bool>,
    pending: bool,
}

pub(crate) struct SportsPreference {
    live: tokio::sync::watch::Sender<Choice>,
    // Only native file workers take this lock, never the UI thread.
    published: std::sync::Mutex<u64>,
}

impl SportsPreference {
    pub(crate) fn new(initial: Option<bool>) -> Self {
        Self {
            live: tokio::sync::watch::Sender::new(Choice {
                revision: 0,
                current: initial,
                saved: initial,
                pending: false,
            }),
            published: std::sync::Mutex::new(0),
        }
    }

    /// Order whole settings.json snapshots at admission, including unrelated
    /// edits queued before the peer processes its change notification.
    fn admit(
        self: &Arc<Self>,
        before: &Settings,
        next: &mut Arc<Settings>,
    ) -> (u64, crate::file_writer::Publication) {
        let requested = sports_choice(next);
        let mut version = 0;
        self.live.send_if_modified(|choice| {
            choice.revision += 1;
            version = choice.revision;
            choice.pending = true;
            if requested != sports_choice(before) {
                choice.current = requested;
                true
            } else {
                if requested != choice.current {
                    apply_sports_choice(next, choice.current);
                }
                false
            }
        });
        let value = sports_choice(next);
        let profile = self.clone();
        (
            version,
            Box::new(move |path, bytes| {
                let mut published = profile
                    .published
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if *published > version {
                    // A different root published its own snapshot. It may
                    // lack this edit, so we cannot acknowledge this save.
                    return Err(WriteError::Storage(std::io::ErrorKind::Interrupted));
                }
                let result =
                    crate::file_writer::publish(path, bytes, crate::file_writer::sync_directory);
                if settle(result) == Settled::Saved {
                    *published = version;
                    profile.live.send_if_modified(|choice| {
                        choice.saved = value;
                        if choice.revision == version {
                            choice.pending = false;
                        }
                        // An older write may succeed after a newer one failed.
                        if !choice.pending && choice.current != value {
                            choice.current = value;
                            return true;
                        }
                        false
                    });
                } else {
                    profile.failed(version);
                }
                result
            }),
        )
    }

    fn failed(&self, version: u64) {
        self.live.send_if_modified(|choice| {
            if choice.revision != version {
                return false;
            }
            choice.pending = false;
            let changed = choice.current != choice.saved;
            choice.current = choice.saved;
            changed
        });
    }
}

pub(crate) struct State {
    sports: std::cell::OnceCell<Arc<SportsPreference>>,
    saved: crate::Slot<RefCell<SavedSettings>>,
    changed: crate::Slot<Cell<u64>>,
    read_only: Cell<Option<std::io::ErrorKind>>,
    session_only_noted: Cell<bool>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            sports: Default::default(),
            saved: crate::Slot::default(),
            changed: crate::Slot::default(),
            read_only: Cell::new(None),
            session_only_noted: Cell::new(false),
        }
    }
}
impl State {
    pub(super) fn session_only_noted(&self) -> &Cell<bool> {
        &self.session_only_noted
    }
}

/// One owner's effective settings, shared with its workers.
pub(crate) type Shared = RwLock<Option<Arc<Settings>>>;

pub(crate) const FILE: &str = "settings.json";

const UNREADABLE: &str = "settings.unreadable.json";

/// The effective settings (defaults until [`load`]).
pub(crate) fn get(shared: &Shared) -> Arc<Settings> {
    shared
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

fn replace(shared: &Shared, settings: Arc<Settings>) {
    *shared.write().unwrap_or_else(PoisonError::into_inner) = Some(settings);
}

fn sports_choice(settings: &Settings) -> Option<bool> {
    match settings.stored(keys::SPORTS_ENABLED.as_str(), &Target::Global) {
        Some(Value::Bool(enabled)) => Some(*enabled),
        _ => None,
    }
}

impl crate::Runtime {
    /// Mirror the explicit Sports preference between live UI roots sharing a
    /// native profile. Each root keeps its own defaults, settings and writer.
    pub fn bind_sports_preference(self: &std::rc::Rc<Self>) {
        let Some(shared) = self
            .store
            .sports_preference(sports_choice(&self.settings()))
        else {
            return;
        };
        let mut updates = shared.live.subscribe();
        if self.settings.sports.set(shared).is_err() {
            return;
        }
        let owner = std::rc::Rc::downgrade(self);
        self.spawn(async move {
            loop {
                let choice = updates.borrow_and_update().current;
                {
                    let Some(owner) = owner.upgrade() else { break };
                    let mut current = owner.settings();
                    if sports_choice(&current) != choice {
                        apply_sports_choice(&mut current, choice);
                        replace(owner.services().shared_settings(), current);
                        owner.emit(crate::RuntimeEvent::SettingsChanged);
                    }
                }
                if updates.changed().await.is_err() {
                    break;
                }
            }
        });
    }
}

fn apply_sports_choice(settings: &mut Arc<Settings>, choice: Option<bool>) {
    let key = keys::SPORTS_ENABLED.as_str();
    let settings = Arc::make_mut(settings);
    match choice {
        Some(value) => settings.set(key, Value::Bool(value)),
        None => settings.clear_in(key, &Target::Global),
    }
    .expect("Sports has a global boolean setting");
}

fn publish(owner: &std::rc::Rc<super::Runtime>, before: &Settings, next: Arc<Settings>) {
    let order_changed = choice(before, keys::PLAYLIST_SORT) != choice(&next, keys::PLAYLIST_SORT);
    replace(owner.services().shared_settings(), next);
    if order_changed {
        crate::data::order_changed(owner);
    }
}

fn path(directory: &Path) -> PathBuf {
    directory.join(FILE)
}

/// Loads the saved settings (startup).
pub(crate) fn load(owner: &super::Runtime) {
    let services = owner.services();
    let (settings, read_only) = read_file(services.files(), &path(services.directory()));
    owner.settings.read_only.set(read_only);
    let mut settings = adopt_retired(settings);
    settings.set_sports_default(services.ports().sports_default);
    let settings = Arc::new(settings);
    owner
        .settings
        .saved
        .with(|saved| *saved.borrow_mut() = Some((owner.settings.changed.get(), settings.clone())));
    replace(services.shared_settings(), settings);
}

/// Carries retired settings into the ones that replaced them, as the
/// settings load: at startup, which is also when a restored backup's
/// settings are first read. Nothing is rewritten until the next save, and
/// the retired entries stay, so an older build that reads the file keeps
/// its own meaning of them.
///
/// - `guide.stay_on_guide` and `guide.stay_on_list` (#281): one
///   `guide.after_choosing` replaces them. While it is not stored, either
///   one on stands for `stay`: the viewer chose to keep a list open, and
///   one choice now covers both.
/// - An explicit `guide.now_line_full_height` selects the grid or time bar.
///   Without a saved preference the guide keeps its full-height line.
pub(crate) fn adopt_retired(mut settings: Settings) -> Settings {
    let at = Target::Global;
    let stayed = settings.bool(keys::GUIDE_STAY_ON_GUIDE, &at)
        || settings.bool(keys::GUIDE_STAY_ON_LIST, &at);
    if stayed
        && settings
            .stored(keys::GUIDE_AFTER_CHOOSING.as_str(), &at)
            .is_none()
        && let Err(error) = settings.set(keys::GUIDE_AFTER_CHOOSING.as_str(), Value::choice("stay"))
    {
        log::warn!("iptv settings: could not carry the stay choice over: {error}");
    }
    let now_line = keys::GUIDE_NOW_LINE.as_str();
    if settings.stored(now_line, &at).is_none()
        && let Some(Value::Bool(full_height)) = settings.stored("guide.now_line_full_height", &at)
        && let Err(error) = settings.set(
            now_line,
            Value::choice(if *full_height { "grid" } else { "time_bar" }),
        )
    {
        log::warn!("iptv settings: could not carry the current-time line choice over: {error}");
    }
    settings
}

/// The settings saved at `path` (or queued for it); defaults when there
/// are none. A file that cannot be read as settings is moved aside (never
/// overwritten); when that fails, the reason saving is disabled.
fn read_file(
    files: &super::file_writer::Files,
    path: &Path,
) -> (Settings, Option<std::io::ErrorKind>) {
    let text = match files.read(path).map(String::from_utf8) {
        Some(Ok(text)) => text,
        Some(Err(_)) => {
            log::warn!("iptv settings: invalid UTF-8; keeping the file aside");
            return (Settings::new(), preserve_unreadable(path));
        }
        None if !path.exists() => return (Settings::new(), None),
        _ => {
            log::warn!("iptv settings: cannot read the settings; using defaults");
            return (Settings::new(), preserve_unreadable(path));
        }
    };
    match Settings::from_json(&text) {
        Ok((settings, report)) => {
            if !report.is_clean() {
                log::info!(
                    "iptv settings: loaded with {} unknown, {} adjusted and {} rejected entries",
                    report.unknown.len(),
                    report.clamped.len(),
                    report.rejected.len()
                );
            }
            (settings, None)
        }
        Err(e) => {
            log::warn!("iptv settings: {e}; using defaults and keeping the file aside");
            (Settings::new(), preserve_unreadable(path))
        }
    }
}

/// Moves an unreadable settings file aside; `Some` when it could not be
/// kept, so nothing may be saved over it.
fn preserve_unreadable(path: &Path) -> Option<std::io::ErrorKind> {
    if !path.is_file() {
        return Some(std::io::ErrorKind::InvalidInput);
    }
    if let Some(dir) = path.parent()
        && let Err(error) = std::fs::rename(path, dir.join(UNREADABLE))
    {
        log::warn!("iptv settings: could not preserve unreadable file; saving disabled: {error}");
        return Some(error.kind());
    }
    None
}

/// What a finished save means for the live settings.
#[derive(Debug, PartialEq, Eq)]
enum Settled {
    /// The file holds them (perhaps not yet synced): they are the saved ones.
    Saved,
    /// The file still holds the previous ones.
    Failed,
}

fn settle(result: Result<(), WriteError>) -> Settled {
    match result {
        Ok(()) | Err(WriteError::Durability(_)) => Settled::Saved,
        Err(WriteError::Storage(_)) => Settled::Failed,
    }
}

pub use crate::model::SaveError;

impl From<WriteError> for SaveFailure {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::Storage(_) => Self::NotPublished,
            WriteError::Durability(_) => Self::DurabilityUnconfirmed,
        }
    }
}

pub(crate) fn check_setting_write(owner: &super::Runtime, key: &str) -> Result<(), SaveError> {
    let protect_all = owner.settings().get("parental.require_pin_for").ok()
        == Some(Value::Enum("blocked_content_and_settings".into()));
    if (key.starts_with("parental.") || protect_all) && !owner.parental_settings_allowed() {
        return Err(SaveError::ParentalLocked);
    }
    check_writable(owner)
}

fn check_writable(owner: &super::Runtime) -> Result<(), SaveError> {
    match owner.settings.read_only.get() {
        Some(error) => Err(SaveError::Storage(error)),
        None => Ok(()),
    }
}

/// Stores `value` for `key` (globally), tells the views, and saves in the
/// background. Only an invalid value is an error here; a save that fails
/// later is reported, and the settings go back to the saved ones unless a
/// newer change is on its way to the file.
pub(crate) fn set(
    owner: &std::rc::Rc<super::Runtime>,
    key: &str,
    value: Value,
) -> Result<(), SaveError> {
    set_in(owner, key, &Target::Global, value)
}

/// Sets a global preference and waits until its file write has settled.
pub(crate) async fn set_and_wait(
    owner: &std::rc::Rc<super::Runtime>,
    key: &str,
    value: Value,
) -> Result<(), SaveError> {
    check_setting_write(owner, key)?;
    let (reply, done) = oneshot::channel();
    apply_with_reply(owner, key, |next| next.set(key, value), Some(reply))?;
    done.await
        .unwrap_or(Err(WriteError::Storage(std::io::ErrorKind::Interrupted)))
        .map_err(SaveError::from)
}

/// [`set`] at `at`: a playlist's own value overrides the global one there.
/// A value equal to what `at` would inherit removes its own value instead,
/// so later global changes apply to it again.
pub(crate) fn set_in(
    owner: &std::rc::Rc<super::Runtime>,
    key: &str,
    at: &Target,
    value: Value,
) -> Result<(), SaveError> {
    let writable = check_setting_write(owner, key);
    if matches!(writable, Err(SaveError::Storage(_)))
        && key == keys::SPORTS_ESPN_FIXTURES.as_str()
        && *at == Target::Global
        && value == Value::Bool(false)
    {
        let before = owner.settings();
        if flag(&before, keys::SPORTS_ESPN_FIXTURES) {
            let mut opted_out = before.clone();
            disable_fixture_data(&mut opted_out);
            publish(owner, &before, opted_out);
            owner.emit(super::RuntimeEvent::SettingsChanged);
        }
    }
    writable?;
    apply(owner, key, |next| {
        if *at != Target::Global {
            let mut inheriting = next.clone();
            inheriting.clear_in(key, at)?;
            if inheriting.get_in(key, at)? == value {
                return next.clear_in(key, at);
            }
        }
        next.set_in(key, at, value)
    })
}

/// Saves an authorized batch in one settings write. The caller must check
/// each key or prove the change can only strengthen parental restrictions.
pub(crate) async fn save_switches(
    owner: &std::rc::Rc<super::Runtime>,
    switches: Vec<(&'static str, Value)>,
) -> Result<(), SaveError> {
    let Some((first, _)) = switches.first() else {
        return Ok(());
    };
    let (reply, done) = oneshot::channel();
    let turn_on = |next: &mut Settings| {
        let mut changes = Vec::new();
        for (key, value) in &switches {
            changes.extend(next.set(key, value.clone())?);
        }
        Ok(changes)
    };
    apply_with_reply(owner, first, turn_on, Some(reply))?;
    done.await
        .unwrap_or(Err(WriteError::Storage(std::io::ErrorKind::Interrupted)))
        .map_err(SaveError::from)
}

/// Drops the own settings of deleted playlist `source`: a later playlist
/// given the same id starts from the global ones.
pub(crate) fn forget_playlist(
    owner: &std::rc::Rc<super::Runtime>,
    source: iptv_library::SourceId,
) -> Result<(), SaveError> {
    let playlist = source.0.to_string();
    let mut without = (*owner.settings()).clone();
    without.remove_playlist(&playlist);
    if without == *owner.settings() {
        return Ok(());
    }
    apply(owner, "playlist_overrides", |next| {
        next.remove_playlist(&playlist);
        Ok(Vec::new())
    })
}

/// The own movie and series import switch (`playlists.include_vod`) of
/// every playlist in `playlists`, or (`None`) of every playlist not in
/// `kept`, is removed: a deletion whose settings save was lost (the app
/// stopped first, or the save failed) must not hand it to a new playlist
/// given the same id. Only this switch: other playlist values (its
/// streams at once among them) may be prepared for a playlist before it is
/// added.
pub(crate) fn forget_import_switches(
    owner: &std::rc::Rc<super::Runtime>,
    playlists: Option<&[iptv_library::SourceId]>,
    kept: &[iptv_library::SourceId],
) -> Result<(), SaveError> {
    let key = iptv_settings::keys::PLAYLISTS_INCLUDE_VOD.as_str();
    let kept: std::collections::BTreeSet<String> = kept.iter().map(|id| id.0.to_string()).collect();
    let settings = owner.settings();
    let targets: Vec<Target> = match playlists {
        Some(ids) => ids
            .iter()
            .map(|id| Target::playlist(id.0.to_string()))
            .collect::<Vec<_>>(),
        None => settings
            .playlists()
            .into_iter()
            .filter(|p| !kept.contains(*p))
            .map(Target::playlist)
            .collect::<Vec<_>>(),
    }
    .into_iter()
    .filter(|at| settings.stored(key, at).is_some())
    .collect();
    if targets.is_empty() {
        return Ok(());
    }
    apply(owner, key, |next| {
        let mut changes = Vec::new();
        for at in &targets {
            changes.extend(next.clear_in(key, at)?);
        }
        Ok(changes)
    })
}

/// Replaces the settings with what `edit` makes of them, tells the views
/// and saves in the background.
fn apply(
    owner: &std::rc::Rc<super::Runtime>,
    key: &str,
    edit: impl FnOnce(&mut Settings) -> Result<Vec<iptv_settings::Change>, SettingsError>,
) -> Result<(), SaveError> {
    apply_with_reply(owner, key, edit, None)
}

type SaveReply = oneshot::Sender<Result<(), WriteError>>;

fn apply_with_reply(
    owner: &std::rc::Rc<super::Runtime>,
    key: &str,
    edit: impl FnOnce(&mut Settings) -> Result<Vec<iptv_settings::Change>, SettingsError>,
    reply: Option<SaveReply>,
) -> Result<(), SaveError> {
    check_writable(owner)?;
    let services = owner.services();
    let before = services.settings();
    let mut next = (*before).clone();
    let changes = edit(&mut next).map_err(SaveError::Invalid)?;
    let mut next = Arc::new(next);
    let (profile_revision, publication) = owner
        .settings
        .sports
        .get()
        .map(|shared| shared.admit(&before, &mut next))
        .unzip();
    let json = next.to_json_string();
    publish(owner, &before, next.clone());
    if key == iptv_settings::keys::PLAYLISTS_MAX_CONNECTIONS.as_str() {
        owner.stream_limit_changed();
    }
    if key.starts_with("parental.") {
        owner.parental_policy_changed();
    }
    if !changes.is_empty() || sports_choice(&before) != sports_choice(&next) {
        log::info!("iptv settings: {key} changed");
        owner.emit(super::RuntimeEvent::SettingsChanged);
    }
    let revision = owner.settings.changed.get() + 1;
    owner.settings.changed.set(revision);
    if !services.files().can_write() {
        // Neither a file writer nor a host keeps the files here: the
        // settings apply for this session.
        owner.note_session_only();
        if let Some(reply) = reply {
            let _ = reply.send(Ok(()));
        }
        return Ok(());
    }
    let saved =
        services
            .files()
            .write_with(path(services.directory()), json.into_bytes(), publication);
    let task_owner = owner.clone();
    owner.spawn(async move {
        let owner = task_owner;
        let result = saved.await;
        match settle(result) {
            Settled::Saved => owner.settings.saved.with(|saved| {
                let mut saved = saved.borrow_mut();
                if saved.as_ref().is_none_or(|(at, _)| *at < revision) {
                    *saved = Some((revision, next));
                }
            }),
            Settled::Failed if owner.settings.changed.get() == revision => {
                if let Some((_, mut previous)) =
                    owner.settings.saved.with(|saved| saved.borrow().clone())
                {
                    let current = services.settings();
                    // A failed settings write must not resume fixture requests
                    // the viewer has stopped during this session.
                    if !flag(&current, keys::SPORTS_ESPN_FIXTURES)
                        && flag(&previous, keys::SPORTS_ESPN_FIXTURES)
                    {
                        disable_fixture_data(&mut previous);
                    }
                    if let (Some(shared), Some(version)) =
                        (owner.settings.sports.get(), profile_revision)
                    {
                        // Also covers a queue rejected before the worker ran.
                        shared.failed(version);
                        let live = shared.live.borrow().current;
                        if sports_choice(&previous) != live {
                            apply_sports_choice(&mut previous, live);
                        }
                    }
                    publish(&owner, &current, previous);
                    owner.emit(super::RuntimeEvent::SettingsChanged);
                }
            }
            Settled::Failed => {}
        }
        let handled = reply.is_some_and(|reply| reply.send(result).is_ok());
        if let Err(error) = result {
            log::warn!("iptv settings: {}", SaveError::from(error));
            if !handled {
                owner.emit(super::RuntimeEvent::SettingsSaveFailed(error.into()));
            }
        }
    });
    Ok(())
}

fn disable_fixture_data(settings: &mut Arc<Settings>) {
    Arc::make_mut(settings)
        .set(keys::SPORTS_ESPN_FIXTURES.as_str(), Value::Bool(false))
        .expect("fixture data has a global boolean setting");
}

pub fn flag(settings: &Settings, key: BoolKey) -> bool {
    settings.bool(key, &Target::Global)
}

pub fn duration_ms(settings: &Settings, key: DurationKey) -> i64 {
    settings.duration_ms(key, &Target::Global)
}

pub fn choice(settings: &Settings, key: EnumKey) -> &'static str {
    settings.choice(key, &Target::Global)
}

/// `general.user_agent`, when set.
pub fn user_agent(settings: &Settings) -> Option<String> {
    let ua = settings.text(keys::USER_AGENT, &Target::Global);
    (!ua.trim().is_empty()).then(|| ua.trim().to_owned())
}

pub use crate::network::base_network_config;

/// The network settings of provider requests: [`base_network_config`] with
/// `general.user_agent` for requests that do not name their own.
pub fn network_config(settings: &Settings) -> NetworkConfig {
    let mut config = base_network_config();
    if let Some(ua) = user_agent(settings) {
        config.user_agent = ua;
    }
    config
}

/// Adds `general.user_agent` to a stream's headers unless the stream
/// names its own (a playlist's per-channel agent wins).
pub fn add_user_agent(headers: &mut Vec<(String, String)>, ua: Option<String>) {
    let named = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"));
    if let (Some(ua), false) = (ua, named) {
        headers.push(("User-Agent".to_owned(), ua));
    }
}

/// `remote.long_press`, in ms.
pub fn long_press_ms(settings: &Settings) -> u64 {
    u64::try_from(duration_ms(settings, keys::LONG_PRESS)).unwrap_or(0)
}

/// Whether global playlist ordering is manual (`playlists.sort == "manual"`).
fn playlists_by_hand(settings: &Settings) -> bool {
    choice(settings, keys::PLAYLIST_SORT) == "manual"
}

impl crate::Runtime {
    /// Reads a global boolean setting using the effective settings snapshot.
    pub fn setting_flag(&self, key: BoolKey) -> bool {
        flag(&self.settings(), key)
    }

    /// Reads a global choice setting using the effective settings snapshot.
    pub fn setting_choice(&self, key: EnumKey) -> &'static str {
        choice(&self.settings(), key)
    }

    /// Returns the configured remote long-press threshold in milliseconds.
    pub fn long_press_ms(&self) -> u64 {
        long_press_ms(&self.settings())
    }

    /// Returns whether global playlist ordering is manual (`playlists.sort == "manual"`).
    pub fn playlists_by_hand(&self) -> bool {
        playlists_by_hand(&self.settings())
    }

    /// Returns the effective network settings for provider requests.
    pub fn network_config(&self) -> NetworkConfig {
        network_config(&self.settings())
    }

    /// Supplies the effective user agent unless a stream names its own.
    pub fn apply_user_agent(&self, headers: &mut Vec<(String, String)>) {
        add_user_agent(headers, user_agent(&self.settings()));
    }
}

#[cfg(test)]
#[test]
fn the_user_agent_goes_where_none_is_named() {
    let mut headers = Vec::new();
    add_user_agent(&mut headers, None);
    assert!(headers.is_empty());
    add_user_agent(&mut headers, Some("SyntheticPlayer/1.0".into()));
    assert_eq!(
        headers,
        [("User-Agent".to_owned(), "SyntheticPlayer/1.0".to_owned())]
    );
    let mut own = vec![("user-agent".to_owned(), "ChannelAgent".to_owned())];
    add_user_agent(&mut own, Some("SyntheticPlayer/1.0".into()));
    assert_eq!(own.len(), 1, "the channel's own agent wins");
}

#[cfg(test)]
#[test]
fn playlists_by_hand_decodes_manual_name_and_added_choices() {
    let mut settings = Settings::new();
    assert!(playlists_by_hand(&settings));
    for (value, expected) in [("name", false), ("added", false), ("manual", true)] {
        settings
            .set(keys::PLAYLIST_SORT.as_str(), Value::choice(value))
            .unwrap();
        assert_eq!(playlists_by_hand(&settings), expected);
    }
}

#[cfg(all(test, feature = "native"))]
mod persistence_tests {
    use super::*;
    /// What a restart reads, with no write queued.
    fn read_file(path: &Path) -> Settings {
        super::read_file(
            &crate::file_writer::Files::new(
                std::sync::Arc::new(crate::native::execution::NativeExecution),
                None,
            ),
            path,
        )
        .0
    }
    /// What the background writer does with a settings save.
    fn write_file(path: &Path, settings: &Settings) -> Result<(), WriteError> {
        super::super::file_writer::publish(path, settings.to_json_string().as_bytes(), |_| Ok(()))
    }

    #[test]
    fn settings_survive_a_save_and_an_unreadable_file_is_kept() {
        let dir = std::env::temp_dir().join(format!("iptv-settings-test-{}", std::process::id()));
        let path = dir.join(FILE);
        assert_eq!(read_file(&path), Settings::new(), "nothing saved yet");
        let mut s = Settings::new();
        s.set("catchup.forward_step", Value::secs(60)).unwrap();
        write_file(&path, &s).unwrap();
        assert_eq!(read_file(&path), s);
        std::fs::write(&path, "not settings").unwrap();
        assert_eq!(read_file(&path), Settings::new());
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_to_string(dir.join(UNREADABLE)).unwrap(),
            "not settings"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_utf8_is_preserved_before_a_later_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let original = b"synthetic settings \xff\xfe";
        std::fs::write(&path, original).unwrap();
        let mut settings = read_file(&path);
        assert_eq!(settings, Settings::new());
        settings
            .set("catchup.forward_step", Value::secs(90))
            .unwrap();
        write_file(&path, &settings).unwrap();
        assert_eq!(read_file(&path), settings);
        assert_eq!(
            std::fs::read(dir.path().join(UNREADABLE)).unwrap(),
            original
        );
    }

    #[test]
    fn fixture_data_can_be_disabled_for_a_read_only_session() {
        let directory = tempfile::tempdir().unwrap();
        let mut ports = crate::Ports::for_tests();
        ports.directory = directory.path().to_owned();
        let owner = std::rc::Rc::new(crate::Runtime::new(ports));
        owner.start_services();
        owner.load_settings();
        owner
            .settings
            .read_only
            .set(Some(std::io::ErrorKind::PermissionDenied));
        assert!(owner.setting_flag(keys::SPORTS_ESPN_FIXTURES));

        let result = owner.set_setting(keys::SPORTS_ESPN_FIXTURES.as_str(), Value::Bool(false));

        assert!(matches!(result, Err(SaveError::Storage(_))));
        assert!(!owner.setting_flag(keys::SPORTS_ESPN_FIXTURES));
        assert!(!path(directory.path()).exists());
    }

    #[test]
    fn directory_sync_failure_keeps_live_settings_aligned_with_published_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let live = Settings::new();
        write_file(&path, &live).unwrap();
        let mut next = live.clone();
        next.set("catchup.forward_step", Value::secs(90)).unwrap();
        let result =
            super::super::file_writer::publish(&path, next.to_json_string().as_bytes(), |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "synthetic directory sync failure",
                ))
            });
        assert!(matches!(
            result.map_err(SaveError::from),
            Err(SaveError::Durability(_))
        ));
        assert_eq!(
            SaveFailure::from(result.unwrap_err()),
            SaveFailure::DurabilityUnconfirmed,
            "a published value must not be reported as unsaved"
        );
        assert_eq!(settle(result), Settled::Saved, "the live settings stay");
        assert_eq!(read_file(&path), next, "restart must read the live setting");
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn failed_write_keeps_the_previous_settings_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut saved = Settings::new();
        saved.set("catchup.forward_step", Value::secs(60)).unwrap();
        write_file(&path, &saved).unwrap();
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        let mut changed = saved.clone();
        changed
            .set("catchup.forward_step", Value::secs(90))
            .unwrap();
        let result = write_file(&path, &changed);
        assert!(result.is_err());
        assert_eq!(
            SaveFailure::from(result.unwrap_err()),
            SaveFailure::NotPublished
        );
        assert_eq!(settle(result), Settled::Failed, "the live settings go back");
        assert_eq!(read_file(&path), saved);
        std::fs::remove_dir(path.with_extension("json.tmp")).unwrap();
        write_file(&path, &changed).unwrap();
        assert_eq!(read_file(&path), changed);
    }

    #[test]
    fn unknown_entries_are_skipped_and_an_unreadable_path_gives_defaults() {
        let dir = std::env::temp_dir().join(format!("iptv-settings-extra-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let mut s = Settings::new();
        s.set("catchup.forward_step", Value::secs(60)).unwrap();
        let mut json = s.to_json();
        json["global"]["synthetic.unknown"] = serde_json::Value::from(1);
        std::fs::write(&path, json.to_string()).unwrap();
        let read = read_file(&path);
        assert_eq!(read.get("catchup.forward_step"), Ok(Value::secs(60)));
        assert!(path.exists(), "a readable file stays");
        // A directory where the file should be: defaults, nothing moved.
        assert_eq!(read_file(&dir), Settings::new());
        assert!(dir.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(all(test, feature = "native"))]
mod host_tests {
    use super::*;

    struct Unpolled;
    impl crate::execution::CooperativeHost for Unpolled {
        fn spawn(&self, _: crate::execution::Task) {}
        fn delay(&self, _: std::time::Duration) -> crate::execution::Task {
            Box::pin(std::future::pending())
        }
        fn now(&self) -> std::time::Duration {
            std::time::Duration::ZERO
        }
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_superseded_playlist_save_reports_failure_and_preserves_the_newer_sports_choice() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path();
        let mut seed = Settings::new();
        seed.set(keys::PLAYLIST_SORT.as_str(), Value::choice("name"))
            .unwrap();
        std::fs::write(directory.join("settings.json"), seed.to_json_string()).unwrap();
        let executor = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&executor, async {
            let launch = || {
                let ports = crate::Ports::new(directory.to_owned(), |_| {
                    Ok(crate::model::DatabaseKey::from_bytes([0x74; 32]))
                });
                let owner = std::rc::Rc::new(crate::Runtime::new(ports));
                owner.bind_tasks(
                    |task| {
                        tokio::task::spawn_local(task);
                    },
                    |_| Box::pin(std::future::pending()),
                );
                owner.start_services();
                owner.load_settings();
                owner.bind_sports_preference();
                owner
            };
            let writer = launch();
            let peer = launch();
            let gate = writer.host_handle().hold_file_write().unwrap();
            let sort = keys::PLAYLIST_SORT;
            let sports = keys::SPORTS_ENABLED;
            let original = writer.settings().get(sort.as_str()).unwrap();
            assert_ne!(original, Value::choice("manual"));
            let mut save =
                std::pin::pin!(writer.set_setting_and_wait(sort.as_str(), Value::choice("manual")));
            assert!(
                save.as_mut()
                    .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
                    .is_pending()
            );
            assert!(gate.wait_entered(std::time::Duration::from_secs(5)));
            peer.set_setting_and_wait(sports.as_str(), Value::Bool(true))
                .await
                .unwrap();
            gate.release();
            let reply = save.await;
            let relaunched = launch();
            assert!(relaunched.settings().bool(sports, &Target::Global));
            let actual = relaunched.settings().get(sort.as_str()).unwrap();
            assert!(reply.is_err(), "the superseded sort was never published");
            assert_eq!(actual, original);
            assert_eq!(writer.settings().get(sort.as_str()).unwrap(), original);
            assert!(writer.setting_flag(sports));
        });
    }

    #[test]
    fn a_stale_failure_does_not_undo_a_newer_sports_choice() {
        let profile = Arc::new(SportsPreference::new(None));
        let before = Settings::new();
        let mut off = Arc::new(before.clone());
        apply_sports_choice(&mut off, Some(false));
        let (first, _) = profile.admit(&before, &mut off);
        let mut on = off.clone();
        apply_sports_choice(&mut on, Some(true));
        let (second, _) = profile.admit(&off, &mut on);
        profile.failed(first);
        assert_eq!(profile.live.borrow().current, Some(true));
        profile.failed(second);
        assert_eq!(profile.live.borrow().current, None);
    }

    #[test]
    fn sports_changes_follow_the_inherited_value_without_persisting_it() {
        for default in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let mut ports = crate::Ports::for_tests();
            ports.directory = directory.path().to_owned();
            ports.sports_default = if default { || true } else { || false };
            ports.execution = Arc::new(crate::execution::Cooperative::new(Arc::new(Unpolled)));
            let owner = std::rc::Rc::new(crate::Runtime::new(ports));
            owner.start_services();
            owner.load_settings();
            for choice in [None, Some(false), Some(true)] {
                let mut settings = (*owner.settings()).clone();
                if let Some(value) = choice {
                    settings
                        .set(keys::SPORTS_ENABLED.as_str(), Value::Bool(value))
                        .unwrap();
                }
                assert!(!settings.sports_enabled(false));
                assert_eq!(settings.sports_enabled(true), choice.unwrap_or(default));
            }
            let events = std::rc::Rc::new(Cell::new(0));
            let observed = events.clone();
            owner.bind(move |event| {
                if matches!(event, crate::RuntimeEvent::SettingsChanged) {
                    observed.set(observed.get() + 1);
                }
            });
            let key = keys::SPORTS_ENABLED;
            assert_eq!(owner.setting_flag(key), default);
            assert_eq!(owner.settings().stored(key.as_str(), &Target::Global), None);
            let (plain, _) = Settings::from_json(&owner.settings().to_json_string()).unwrap();
            assert_eq!(plain.stored(key.as_str(), &Target::Global), None);
            for (value, count) in [(!default, 1), (!default, 0), (default, 1)] {
                owner.set_setting(key.as_str(), Value::Bool(value)).unwrap();
                assert_eq!(owner.setting_flag(key), value);
                assert_eq!(events.replace(0), count);
                let (loaded, _) = Settings::from_json(&owner.settings().to_json_string()).unwrap();
                assert_eq!(
                    loaded.stored(key.as_str(), &Target::Global),
                    Some(&Value::Bool(value))
                );
            }
        }
    }

    #[test]
    fn without_a_file_writer_settings_apply_for_the_session() {
        let directory = tempfile::tempdir().unwrap();
        let mut ports = crate::Ports::for_tests();
        ports.directory = directory.path().to_owned();
        ports.execution = Arc::new(crate::execution::Cooperative::new(Arc::new(Unpolled)));
        let owner = std::rc::Rc::new(crate::Runtime::new(ports));
        owner.start_services();
        owner.load_settings();
        owner
            .set_setting(
                keys::USER_AGENT.as_str(),
                Value::Text("SyntheticAgent/2".into()),
            )
            .unwrap();
        assert_eq!(
            owner.settings().text(keys::USER_AGENT, &Target::Global),
            "SyntheticAgent/2"
        );
        assert!(!path(directory.path()).exists());
    }

    /// A browser's file port, in memory.
    #[derive(Default)]
    struct Kept(std::sync::Mutex<std::collections::HashMap<PathBuf, Vec<u8>>>);
    impl crate::file_host::FileHost for Kept {
        fn read(&self, path: &Path) -> Option<Vec<u8>> {
            self.0.lock().unwrap().get(path).cloned()
        }
        fn write(&self, path: &Path, content: Option<Vec<u8>>) -> crate::file_host::Stored {
            let mut files = self.0.lock().unwrap();
            match content {
                Some(bytes) => files.insert(path.to_owned(), bytes),
                None => files.remove(path),
            };
            Box::pin(async { true })
        }
    }

    #[test]
    fn with_a_file_host_settings_are_saved_and_read_at_the_next_launch() {
        let directory = tempfile::tempdir().unwrap();
        let kept = Arc::new(Kept::default());
        let launch = || {
            let mut ports = crate::Ports::for_tests();
            ports.directory = directory.path().to_owned();
            ports.execution = Arc::new(crate::execution::Cooperative::new(Arc::new(Unpolled)));
            ports.file_host = Some(kept.clone());
            let owner = std::rc::Rc::new(crate::Runtime::new(ports));
            let tasks = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let spawned = tasks.clone();
            owner.bind_tasks(
                move |task| spawned.borrow_mut().push(task),
                |_| Box::pin(std::future::pending()),
            );
            owner.start_services();
            owner.load_settings();
            (owner, tasks)
        };
        let (owner, tasks) = launch();
        let notices = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = notices.clone();
        owner.bind(move |event| {
            if matches!(event, crate::RuntimeEvent::Notify(_)) {
                seen.set(seen.get() + 1);
            }
        });
        owner
            .set_setting(
                keys::USER_AGENT.as_str(),
                Value::Text("SyntheticAgent/3".into()),
            )
            .unwrap();
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        for task in tasks.borrow_mut().iter_mut() {
            assert!(task.as_mut().poll(&mut context).is_ready());
        }
        assert_eq!(notices.get(), 0, "nothing tells the user changes are lost");
        assert!(crate::file_host::FileHost::read(&*kept, &path(directory.path())).is_some());
        assert!(
            !path(directory.path()).exists(),
            "the host keeps it, not the disk"
        );
        drop(owner);

        let (owner, _) = launch();
        assert_eq!(
            owner.settings().text(keys::USER_AGENT, &Target::Global),
            "SyntheticAgent/3"
        );
    }
}

#[cfg(test)]
mod adopt_tests {
    use super::*;

    fn after_choosing(settings: &Settings) -> Option<&Value> {
        settings.stored(keys::GUIDE_AFTER_CHOOSING.as_str(), &Target::Global)
    }

    #[test]
    fn a_stay_choice_carries_into_the_one_after_choosing() {
        // Nothing chosen: nothing is stored, the default (full screen) holds.
        assert_eq!(after_choosing(&adopt_retired(Settings::new())), None);
        // Either old switch on stands for staying; the old entry stays.
        for key in ["guide.stay_on_guide", "guide.stay_on_list"] {
            let mut old = Settings::new();
            old.set(key, Value::Bool(true)).unwrap();
            let adopted = adopt_retired(old);
            assert_eq!(after_choosing(&adopted), Some(&Value::choice("stay")));
            assert_eq!(adopted.get(key), Ok(Value::Bool(true)), "{key} is kept");
        }
        // Both off, as a viewer who turned one off again stored it.
        let mut off = Settings::new();
        off.set("guide.stay_on_guide", Value::Bool(false)).unwrap();
        assert_eq!(after_choosing(&adopt_retired(off)), None);
        // A choice made since wins over the old switches.
        let mut chosen = Settings::new();
        chosen.set("guide.stay_on_list", Value::Bool(true)).unwrap();
        chosen
            .set("guide.after_choosing", Value::choice("full_screen"))
            .unwrap();
        assert_eq!(
            after_choosing(&adopt_retired(chosen)),
            Some(&Value::choice("full_screen"))
        );
    }

    #[test]
    fn the_guide_adopts_only_an_explicit_old_line_preference() {
        let at = Target::Global;
        let key = keys::GUIDE_NOW_LINE;
        let empty = adopt_retired(Settings::new());
        assert_eq!(empty.choice(key, &at), "grid");
        assert_eq!(empty.stored(key.as_str(), &at), None);

        for (full_height, expected) in [(false, "time_bar"), (true, "grid")] {
            let mut old = Settings::new();
            old.set("guide.now_line_full_height", Value::Bool(full_height))
                .unwrap();
            let (loaded, report) = Settings::from_json(&old.to_json_string()).unwrap();
            assert!(report.is_clean());
            let mut adopted = adopt_retired(loaded);
            assert_eq!(adopted.choice(key, &at), expected);
            adopted.set(key.as_str(), Value::choice("hidden")).unwrap();
            assert_eq!(adopt_retired(adopted).choice(key, &at), "hidden");
        }
    }
}
