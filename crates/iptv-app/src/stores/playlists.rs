//! Feature store for the playlists management screen and its contextual sheets.

use std::collections::BTreeMap;
use std::rc::Rc;

use iptv_library::{Playlist, SourceId};
use iptv_nav::Action;
use iptv_presentation::library::details::Param;
use iptv_presentation::library::playlists::{
    Act, EditKind, Effect, Item, Key, Layer, Only, PolicyEdit, Screen,
};
use iptv_providers::model::Source;
use nsh_core::prelude::*;

use crate::kit::playlists_words::PlaylistActivity;
use crate::stores::ports::{BoxFuture, KeyboardPort, TaskPort};

/// Organization screen request initiated from a playlist's action sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaylistsOrgRequest {
    ReorderPlaylists(SourceId),
    ReorderGroups(SourceId),
    SortGroups(SourceId),
    Organize { id: SourceId, groups: bool },
}

/// Narrow save error reported by [`PlaylistsPort`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaylistSaveError {
    ParentalLocked,
    Other,
}

/// Snapshot of library selection & activity state synced into [`PlaylistsStore`].
#[derive(Clone, Default, PartialEq)]
pub(crate) struct LibrarySync {
    pub(crate) shown: Option<SourceId>,
    pub(crate) all: bool,
    pub(crate) activity: BTreeMap<SourceId, PlaylistActivity>,
}

/// Narrow runtime/host/settings port for [`PlaylistsStore`].
pub(crate) trait PlaylistsPort {
    fn load(&self) -> Vec<Playlist>;
    fn is_current(&self, id: SourceId, incarnation: &str) -> bool {
        self.load()
            .iter()
            .any(|row| row.id == id && row.incarnation == incarnation)
    }
    fn now_unix(&self) -> i64;
    fn local_offset_minutes(&self, unix: i64) -> i32;
    fn playlist_files_available(&self) -> bool;
    fn parental_settings_blocked(&self) -> bool;
    fn on_demand_enabled(&self, id: SourceId) -> bool;
    fn playlist_sort_label(&self) -> String;
    fn next_playlist_after_deletion(&self, id: SourceId) -> Option<String>;
    fn switch_all(&self);
    fn switch_to(&self, id: SourceId);
    fn refresh(&self, id: SourceId);
    fn refresh_all(&self);
    fn choose_file(&self, id: SourceId) -> BoxFuture<()>;
    fn update_policy(
        &self,
        id: SourceId,
        edit: PolicyEdit,
    ) -> BoxFuture<Result<(), PlaylistSaveError>>;
    fn toggle_on_demand(&self, id: SourceId);
    fn rename(&self, id: SourceId, name: String) -> BoxFuture<Result<(), PlaylistSaveError>>;
    fn delete(&self, id: SourceId) -> BoxFuture<Result<(), PlaylistSaveError>>;
    fn source_details(&self, id: SourceId) -> Option<Source>;
    fn try_details(&self, id: SourceId, source: Source);
    fn set_user_agent(&self, id: SourceId, agent: Option<String>);
    fn group_order_label(&self, id: SourceId) -> String;
    fn notify_save_error(&self, error: PlaylistSaveError, changes_library: bool);
}

/// Cross-feature hooks needed by [`PlaylistsStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct PlaylistsHooks {
    pub(crate) request_settings_access: Rc<dyn Fn(Box<dyn FnOnce()>)>,
    pub(crate) settings_guarded: Rc<dyn Fn(Box<dyn FnOnce()>)>,
    pub(crate) picks_files: Rc<dyn Fn() -> bool>,
    pub(crate) wizard_is_open: Rc<dyn Fn() -> bool>,
    pub(crate) open_add_wizard: Rc<dyn Fn()>,
    pub(crate) open_custom_groups: Rc<dyn Fn(SourceId)>,
    pub(crate) open_epg_sources: Rc<dyn Fn(SourceId)>,
    pub(crate) open_organization: Rc<dyn Fn(PlaylistsOrgRequest)>,
    pub(crate) open_playlist_order: Rc<dyn Fn(SourceId)>,
    pub(crate) return_to_browse: Rc<dyn Fn()>,
}

struct PlaylistsDeps {
    port: Rc<dyn PlaylistsPort>,
    tasks: Rc<dyn TaskPort>,
    keyboard: Rc<dyn KeyboardPort>,
    hooks: PlaylistsHooks,
}

/// Store for the playlists screen and its contextual action/confirm/details sheets.
#[derive(Clone, Copy)]
pub(crate) struct PlaylistsStore {
    owner: Owner,
    screen: Signal<Option<Screen>>,
    library: Signal<LibrarySync>,
    checking_seen: Stored<std::collections::HashSet<SourceId>>,
    settings_revision: Signal<u64>,
    deps: Stored<PlaylistsDeps>,
}

impl PlaylistsStore {
    pub(crate) fn new(
        port: impl PlaylistsPort + 'static,
        tasks: impl TaskPort + 'static,
        keyboard: impl KeyboardPort + 'static,
        hooks: PlaylistsHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            screen: signal(None),
            library: signal(LibrarySync::default()),
            checking_seen: stored(std::collections::HashSet::new()),
            settings_revision: signal(0),
            deps: stored(PlaylistsDeps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                keyboard: Rc::new(keyboard),
                hooks,
            }),
        }
    }

    fn port(&self) -> Rc<dyn PlaylistsPort> {
        self.deps.with(|d| Rc::clone(&d.port))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.deps.with(|d| Rc::clone(&d.tasks))
    }

    fn keyboard(&self) -> Rc<dyn KeyboardPort> {
        self.deps.with(|d| Rc::clone(&d.keyboard))
    }

    fn hooks(&self) -> PlaylistsHooks {
        self.deps.with(|d| d.hooks.clone())
    }

    fn state<R>(&self, f: impl FnOnce(&Screen) -> R) -> Option<R> {
        self.screen.with(|s| s.as_ref().map(f))
    }

    fn update(&self, f: impl FnOnce(&mut Screen) -> Option<Effect>) {
        let mut effect = None;
        let mut finished = false;
        self.screen.update(|s| {
            if let Some(s) = s {
                effect = f(s).and_then(|effect| {
                    // A PIN or the task queue can outlive this screen. Keep the
                    // identity from the displayed row even when the task closes.
                    let target = match &effect {
                        Effect::Reorder(id)
                        | Effect::PlaylistOrder(id)
                        | Effect::ReorderGroups(id)
                        | Effect::GroupOrder(id)
                        | Effect::Show(id)
                        | Effect::Refresh(id)
                        | Effect::Organize(id, _)
                        | Effect::CustomGroups(id)
                        | Effect::Guides(id)
                        | Effect::Rename(id, _)
                        | Effect::Delete(id)
                        | Effect::Policy(id, _)
                        | Effect::ToggleOnDemand(id)
                        | Effect::OpenDetails(id)
                        | Effect::TryDetails(id, _)
                        | Effect::ChooseFile(id)
                        | Effect::SetUserAgent(id, _) => {
                            Some((*id, s.row(*id)?.incarnation.clone()))
                        }
                        Effect::Add | Effect::RefreshAll | Effect::AllPlaylists | Effect::Close => {
                            None
                        }
                    };
                    Some((effect, target))
                });
                finished = s.finished();
            }
        });
        if finished {
            self.close();
        }
        if let Some((effect, target)) = effect {
            self.perform(effect, target);
        }
    }

    /// Opens the full playlists screen.
    pub(crate) fn open(&self) {
        if self.is_open() || (self.hooks().wizard_is_open)() {
            return;
        }
        let lib = self.library.get_untracked();
        let mut screen = Screen::new(self.port().load(), lib.shown);
        screen.set_files((self.hooks().picks_files)());
        if lib.all {
            screen.focus_all();
        }
        self.screen.set(Some(screen));
        (self.hooks().return_to_browse)();
    }

    pub(crate) fn choose_for_management(&self) {
        let mut screen = Screen::settings_picker(self.port().load());
        screen.set_files((self.hooks().picks_files)());
        self.screen.set(Some(screen));
    }

    /// Opens a single playlist task over Settings or a guide heading.
    pub(crate) fn open_only(&self, id: SourceId, only: Only) {
        if self.is_open() || (self.hooks().wizard_is_open)() {
            return;
        }
        if let Some(mut screen) = Screen::only(self.port().load(), id, only) {
            screen.set_files((self.hooks().picks_files)());
            log::info!("iptv playlists: {only:?} of {}", id.0);
            self.screen.set(Some(screen));
        }
    }

    pub(crate) fn open_on_demand(&self, id: SourceId) {
        self.open();
        self.screen.update(|s| {
            if let Some(s) = s {
                s.open_actions(id, Act::OnDemand);
            }
        });
    }

    pub(crate) fn close(&self) {
        if self.screen.with_untracked(Option::is_some) {
            self.screen.set(None);
            self.keyboard().dismiss_keyboard();
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.screen.with(Option::is_some)
    }

    pub(crate) fn task_open(&self) -> bool {
        self.state(|s| s.opened_for().is_some()).unwrap_or(false)
    }

    pub(crate) fn set_files(&self, available: bool) {
        self.screen.update(|s| {
            if let Some(s) = s {
                s.set_files(available);
            }
        });
    }

    /// Reloads rows when the library or settings change while open.
    pub(crate) fn reload(&self) {
        self.settings_revision.update(|v| *v += 1);
        if self.screen.with_untracked(Option::is_some) {
            let rows = self.port().load();
            let mut finished = false;
            self.screen.update(|s| {
                if let Some(s) = s {
                    s.set_rows(rows);
                    finished = s.finished();
                }
            });
            if finished {
                self.close();
            }
        }
    }

    /// Syncs active playlist selection, activities, and completed details checks.
    pub(crate) fn sync_library(&self, sync: LibrarySync) {
        let mut ended = Vec::new();
        self.checking_seen.with(|seen| {
            for (&id, act) in &sync.activity {
                match act {
                    PlaylistActivity::Checking(_) => {
                        seen.insert(id);
                    }
                    PlaylistActivity::Succeeded if seen.remove(&id) => {
                        ended.push((id, true));
                    }
                    PlaylistActivity::Failed(_) | PlaylistActivity::Rejected(_)
                        if seen.remove(&id) =>
                    {
                        ended.push((id, false));
                    }
                    _ => {}
                }
            }
        });
        self.library.set(sync);
        if ended.is_empty() {
            return;
        }
        let mut finished = false;
        self.screen.update(|s| {
            if let Some(s) = s {
                for (id, saved) in &ended {
                    s.details_checked(*id, *saved);
                }
                finished = s.finished();
            }
        });
        if finished {
            self.close();
        }
    }

    pub(crate) fn key(&self, action: Action) {
        let key = match action {
            Action::MoveUp => Key::Up,
            Action::MoveDown => Key::Down,
            Action::MoveLeft => Key::Left,
            Action::MoveRight => Key::Right,
            Action::Select => Key::Ok,
            Action::Back => Key::Back,
            Action::ShowMenu => Key::Menu,
            _ => return,
        };
        if self.state(|s| s.editing().is_some()).unwrap_or(false) {
            if matches!(key, Key::Ok | Key::Back) {
                self.commit_edit();
            }
            return;
        }
        self.update(|s| s.key(key));
    }

    pub(crate) fn back(&self) -> bool {
        self.key(Action::Back);
        true
    }

    pub(crate) fn tap(&self, item: Item) {
        self.update(|s| s.tap(item));
    }

    pub(crate) fn act(&self, id: SourceId, act: Act) {
        self.update(|s| s.act(id, act));
    }

    pub(crate) fn confirm(&self, id: SourceId, delete: bool) {
        self.update(|s| s.confirm(id, delete));
    }

    pub(crate) fn dismiss(&self) {
        self.update(Screen::dismiss);
    }

    pub(crate) fn edit_param(&self, param: Param) {
        self.update(|s| s.edit_param(param));
    }

    pub(crate) fn check_details(&self) {
        self.update(Screen::check);
    }

    pub(crate) fn set_edit_text(&self, text: &str) {
        self.screen.update(|s| {
            if let Some(s) = s {
                s.set_text(text);
            }
        });
    }

    pub(crate) fn commit_edit(&self) {
        self.keyboard().dismiss_keyboard();
        self.update(Screen::commit);
    }

    pub(crate) fn cancel_edit(&self) {
        self.keyboard().dismiss_keyboard();
        self.update(|s| {
            s.cancel_edit();
            None
        });
    }

    fn perform(&self, effect: Effect, target: Option<(SourceId, String)>) {
        if !self.owner.is_live() {
            return;
        }
        let store = *self;
        if matches!(effect, Effect::Policy(..)) {
            (self.hooks().settings_guarded)(Box::new(move || {
                if store.owner.is_live() {
                    store.apply_effect(effect, target);
                }
            }));
            return;
        }
        if matches!(
            &effect,
            Effect::Add
                | Effect::Delete(_)
                | Effect::OpenDetails(_)
                | Effect::TryDetails(..)
                | Effect::ChooseFile(_)
                | Effect::SetUserAgent(..)
                | Effect::ToggleOnDemand(_)
        ) && self.port().parental_settings_blocked()
        {
            (self.hooks().request_settings_access)(Box::new(move || {
                if store.owner.is_live() {
                    store.perform(effect, target);
                }
            }));
            return;
        }
        self.apply_effect(effect, target);
    }

    fn apply_effect(&self, effect: Effect, target: Option<(SourceId, String)>) {
        if !self.owner.is_live() {
            return;
        }
        let store = *self;
        let port = self.port();
        let hooks = self.hooks();
        self.tasks().spawn(Box::pin(async move {
            if !store.owner.is_live() {
                return;
            }
            if let Some((id, incarnation)) = target
                && !port.is_current(id, &incarnation)
            {
                store.reload();
                return;
            }
            log::info!("iptv playlists: {}", effect_name(&effect));
            let changes_library = matches!(effect, Effect::Delete(_) | Effect::Policy(..));
            let result = match effect {
                Effect::Reorder(id) => {
                    store.close();
                    (hooks.open_organization)(PlaylistsOrgRequest::ReorderPlaylists(id));
                    Ok(())
                }
                Effect::PlaylistOrder(id) => {
                    (hooks.open_playlist_order)(id);
                    Ok(())
                }
                Effect::ReorderGroups(id) => {
                    (hooks.open_organization)(PlaylistsOrgRequest::ReorderGroups(id));
                    Ok(())
                }
                Effect::GroupOrder(id) => {
                    (hooks.open_organization)(PlaylistsOrgRequest::SortGroups(id));
                    Ok(())
                }
                Effect::AllPlaylists => {
                    store.close();
                    port.switch_all();
                    Ok(())
                }
                Effect::Add => {
                    (hooks.open_add_wizard)();
                    Ok(())
                }
                Effect::Show(id) => {
                    store.close();
                    port.switch_to(id);
                    Ok(())
                }
                Effect::Refresh(id) => {
                    port.refresh(id);
                    Ok(())
                }
                Effect::ChooseFile(id) => {
                    port.choose_file(id).await;
                    Ok(())
                }
                Effect::Policy(id, edit) => port.update_policy(id, edit).await,
                Effect::ToggleOnDemand(id) => {
                    port.toggle_on_demand(id);
                    Ok(())
                }
                Effect::CustomGroups(id) => {
                    (hooks.open_custom_groups)(id);
                    Ok(())
                }
                Effect::Organize(id, groups) => {
                    (hooks.open_organization)(PlaylistsOrgRequest::Organize { id, groups });
                    Ok(())
                }
                Effect::Rename(id, name) => port.rename(id, name).await,
                Effect::Guides(id) => {
                    (hooks.open_epg_sources)(id);
                    Ok(())
                }
                Effect::Delete(id) => port.delete(id).await,
                Effect::RefreshAll => {
                    port.refresh_all();
                    Ok(())
                }
                Effect::OpenDetails(id) => {
                    if let Some(source) = port.source_details(id) {
                        store.update(|s| {
                            if matches!(s.layer(), Layer::Actions { id: current, .. } if current == id) {
                                s.open_details(source);
                            }
                            None
                        });
                    }
                    Ok(())
                }
                Effect::TryDetails(id, source) => {
                    port.try_details(id, *source);
                    Ok(())
                }
                Effect::SetUserAgent(id, agent) => {
                    port.set_user_agent(id, agent);
                    Ok(())
                }
                Effect::Close => {
                    store.close();
                    Ok(())
                }
            };
            if let Err(err) = result {
                log::warn!("iptv playlists: the store refused it: {err:?}");
                port.notify_save_error(err, changes_library);
            }
        }));
    }

    pub(crate) fn read_screen<R>(&self, f: impl FnOnce(&Screen) -> R) -> Option<R> {
        self.state(f)
    }

    pub(crate) fn layer(&self) -> Layer {
        self.state(Screen::layer).unwrap_or(Layer::List)
    }

    pub(crate) fn editing_meta(&self) -> Option<(EditKind, bool)> {
        self.state(|s| s.editing().map(|e| (e.kind, e.prefilled)))
            .flatten()
    }

    pub(crate) fn read_library<R>(&self, f: impl FnOnce(&LibrarySync) -> R) -> R {
        self.library.with(f)
    }

    pub(crate) fn now_unix(&self) -> i64 {
        self.port().now_unix()
    }

    pub(crate) fn local_offset_minutes(&self, unix: i64) -> i32 {
        self.port().local_offset_minutes(unix)
    }

    pub(crate) fn playlist_files_available(&self) -> bool {
        self.port().playlist_files_available()
    }

    pub(crate) fn on_demand_enabled(&self, id: SourceId) -> bool {
        self.settings_revision.get();
        self.port().on_demand_enabled(id)
    }

    pub(crate) fn playlist_sort_label(&self) -> String {
        self.settings_revision.get();
        self.port().playlist_sort_label()
    }

    pub(crate) fn group_order_label(&self, id: SourceId) -> String {
        self.settings_revision.get();
        self.port().group_order_label(id)
    }

    pub(crate) fn next_playlist_after_deletion(&self, id: SourceId) -> Option<String> {
        self.port().next_playlist_after_deletion(id)
    }
}

/// For the log: the effect without names or links.
fn effect_name(effect: &Effect) -> String {
    match effect {
        Effect::Add => "add".to_owned(),
        Effect::Reorder(id) => format!("reorder playlist {}", id.0),
        Effect::PlaylistOrder(_) | Effect::GroupOrder(_) => "playlist order".to_owned(),
        Effect::ReorderGroups(id) => format!("reorder playlist {}", id.0),
        Effect::AllPlaylists => "show all playlists".to_owned(),
        Effect::Show(id) => format!("show {}", id.0),
        Effect::Refresh(id) => format!("refresh {}", id.0),
        Effect::ChooseFile(id) => format!("choose file {}", id.0),
        Effect::Policy(id, _) => format!("playlist policy {}", id.0),
        Effect::ToggleOnDemand(id) => format!("movie and series import of {}", id.0),
        Effect::CustomGroups(id) => format!("custom groups {}", id.0),
        Effect::Organize(id, _) => format!("organize {}", id.0),
        Effect::Rename(id, _) => format!("rename {}", id.0),
        Effect::Guides(id) => format!("guide sources of {}", id.0),
        Effect::Delete(id) => format!("delete {}", id.0),
        Effect::RefreshAll => "refresh all".to_owned(),
        Effect::OpenDetails(id) => format!("details of {}", id.0),
        Effect::TryDetails(id, _) => format!("try new details of {}", id.0),
        Effect::SetUserAgent(id, agent) => {
            format!("User-Agent of {}: set {}", id.0, agent.is_some())
        }
        Effect::Close => "close".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::task::{Context, Poll, Waker};

    use iptv_providers::model::SourceKind;
    use nsh_core::element::create_root;

    use super::*;

    #[test]
    fn the_log_never_names_playlists_or_links() {
        let text = effect_name(&Effect::Guides(SourceId(3)));
        assert_eq!(text, "guide sources of 3");
        let text = effect_name(&Effect::Rename(SourceId(3), "Private name".into()));
        assert!(!text.contains("Private"));
        let agent = Effect::SetUserAgent(SourceId(3), Some("Private/1".into()));
        assert_eq!(effect_name(&agent), "User-Agent of 3: set true");
        let source = iptv_providers::model::Source {
            name: "Private name".into(),
            config: iptv_providers::model::SourceConfig::M3u(
                iptv_providers::model::M3uSourceConfig {
                    location: iptv_providers::SecretUrl::new(
                        "http://private.example.test/list.m3u?token=secret",
                    ),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                },
            ),
        };
        let all = [
            (Effect::Add, "add"),
            (Effect::Show(SourceId(1)), "show 1"),
            (Effect::Refresh(SourceId(1)), "refresh 1"),
            (Effect::Delete(SourceId(1)), "delete 1"),
            (Effect::RefreshAll, "refresh all"),
            (Effect::OpenDetails(SourceId(1)), "details of 1"),
            (
                Effect::TryDetails(SourceId(1), Box::new(source)),
                "try new details of 1",
            ),
            (Effect::Close, "close"),
        ];
        for (effect, text) in all {
            assert_eq!(effect_name(&effect), text);
        }
    }

    fn sample_playlist(id: i64, name: &str) -> Playlist {
        Playlist {
            incarnation: "generated".into(),
            id: SourceId(id),
            name: name.into(),
            kind: SourceKind::M3u,
            channels: 10,
            has_movies: false,
            has_series: false,
            movies_failed: None,
            series_failed: None,
            updated_at: None,
            failed: None,
            guides: Vec::new(),
            guide_failed: false,
            user_agent: None,
            from_file: false,
            linked: false,
            policy: Default::default(),
        }
    }

    #[derive(Default)]
    struct FakeState {
        rows: RefCell<Vec<Playlist>>,
        parental_blocked: Cell<bool>,
        pending_access: RefCell<Option<Box<dyn FnOnce()>>>,
        wizard_open: Cell<bool>,
        add_opened: Cell<usize>,
        refreshed: RefCell<Vec<SourceId>>,
        switched: RefCell<Vec<SourceId>>,
        deleted: RefCell<Vec<SourceId>>,
        tasks: RefCell<Vec<BoxFuture<()>>>,
    }

    impl FakeState {
        fn drain(&self) {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            while let Some(mut fut) = self.tasks.borrow_mut().pop() {
                assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Ready(())));
            }
        }
    }

    struct FakePort(Rc<FakeState>);

    impl PlaylistsPort for FakePort {
        fn load(&self) -> Vec<Playlist> {
            self.0.rows.borrow().clone()
        }
        fn now_unix(&self) -> i64 {
            1_800_000_000
        }
        fn local_offset_minutes(&self, _unix: i64) -> i32 {
            0
        }
        fn playlist_files_available(&self) -> bool {
            true
        }
        fn parental_settings_blocked(&self) -> bool {
            self.0.parental_blocked.get()
        }
        fn on_demand_enabled(&self, _id: SourceId) -> bool {
            true
        }
        fn playlist_sort_label(&self) -> String {
            "Manual".to_owned()
        }
        fn next_playlist_after_deletion(&self, _id: SourceId) -> Option<String> {
            None
        }
        fn switch_all(&self) {}
        fn switch_to(&self, id: SourceId) {
            self.0.switched.borrow_mut().push(id);
        }
        fn refresh(&self, id: SourceId) {
            self.0.refreshed.borrow_mut().push(id);
        }
        fn refresh_all(&self) {}
        fn choose_file(&self, _id: SourceId) -> BoxFuture<()> {
            Box::pin(async {})
        }
        fn update_policy(
            &self,
            _id: SourceId,
            _edit: PolicyEdit,
        ) -> BoxFuture<Result<(), PlaylistSaveError>> {
            Box::pin(async { Ok(()) })
        }
        fn toggle_on_demand(&self, _id: SourceId) {}
        fn rename(&self, _id: SourceId, _name: String) -> BoxFuture<Result<(), PlaylistSaveError>> {
            Box::pin(async { Ok(()) })
        }
        fn delete(&self, id: SourceId) -> BoxFuture<Result<(), PlaylistSaveError>> {
            self.0.deleted.borrow_mut().push(id);
            Box::pin(async { Ok(()) })
        }
        fn source_details(&self, _id: SourceId) -> Option<Source> {
            None
        }
        fn try_details(&self, _id: SourceId, _source: Source) {}
        fn set_user_agent(&self, _id: SourceId, _agent: Option<String>) {}
        fn group_order_label(&self, _id: SourceId) -> String {
            String::new()
        }
        fn notify_save_error(&self, _error: PlaylistSaveError, _changes_library: bool) {}
    }

    impl TaskPort for FakePort {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.tasks.borrow_mut().push(task);
        }
    }

    impl KeyboardPort for FakePort {
        fn dismiss_keyboard(&self) {}
    }

    #[test]
    fn open_show_refresh_and_parental_gated_add_work() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            *state.rows.borrow_mut() = vec![sample_playlist(1, "Alpha")];
            let s1 = Rc::clone(&state);
            let s2 = Rc::clone(&state);
            let s3 = Rc::clone(&state);
            let store = PlaylistsStore::new(
                FakePort(Rc::clone(&state)),
                FakePort(Rc::clone(&state)),
                FakePort(Rc::clone(&state)),
                PlaylistsHooks {
                    request_settings_access: Rc::new(move |done| {
                        *s1.pending_access.borrow_mut() = Some(done);
                    }),
                    settings_guarded: Rc::new(|done| done()),
                    picks_files: Rc::new(|| true),
                    wizard_is_open: Rc::new(move || s2.wizard_open.get()),
                    open_add_wizard: Rc::new(move || {
                        s3.add_opened.set(s3.add_opened.get() + 1);
                    }),
                    open_custom_groups: Rc::new(|_| {}),
                    open_epg_sources: Rc::new(|_| {}),
                    open_organization: Rc::new(|_| {}),
                    open_playlist_order: Rc::new(|_| {}),
                    return_to_browse: Rc::new(|| {}),
                },
            );

            store.open();
            assert!(store.is_open());
            store.tap(Item::Playlist(SourceId(1)));
            store.act(SourceId(1), Act::Refresh);
            state.drain();
            assert_eq!(*state.refreshed.borrow(), vec![SourceId(1)]);

            store.act(SourceId(1), Act::Refresh);
            store.act(SourceId(1), Act::Show);
            assert_eq!(state.tasks.borrow().len(), 2);
            state.rows.borrow_mut()[0].incarnation = "changed before dispatch".into();
            state.drain();
            assert_eq!(*state.refreshed.borrow(), vec![SourceId(1)]);
            assert!(state.switched.borrow().is_empty());

            state.parental_blocked.set(true);
            store.tap(Item::Add);
            assert_eq!(state.add_opened.get(), 0);
            let resume = state.pending_access.borrow_mut().take().expect("gate");
            state.parental_blocked.set(false);
            resume();
            state.drain();
            assert_eq!(state.add_opened.get(), 1);

            state.parental_blocked.set(true);
            store.act(SourceId(1), Act::Delete);
            store.confirm(SourceId(1), true);
            let resume = state
                .pending_access
                .borrow_mut()
                .take()
                .expect("delete gate");
            state.parental_blocked.set(false);
            resume();
            state.rows.borrow_mut()[0].incarnation = "replacement".into();
            state.drain();
            assert!(state.deleted.borrow().is_empty());
            store.act(SourceId(1), Act::Delete);
            store.confirm(SourceId(1), true);
            state.drain();
            assert_eq!(*state.deleted.borrow(), vec![SourceId(1)]);
        });
    }

    /// The store of a Settings "Manage playlists" sheet with one playlist, and
    /// the fake it reads.
    fn management_store() -> (PlaylistsStore, Rc<FakeState>) {
        let state = Rc::new(FakeState::default());
        *state.rows.borrow_mut() = vec![sample_playlist(1, "Alpha")];
        let store = PlaylistsStore::new(
            FakePort(Rc::clone(&state)),
            FakePort(Rc::clone(&state)),
            FakePort(Rc::clone(&state)),
            PlaylistsHooks {
                request_settings_access: Rc::new(|done| done()),
                settings_guarded: Rc::new(|done| done()),
                picks_files: Rc::new(|| true),
                wizard_is_open: Rc::new(|| false),
                open_add_wizard: Rc::new(|| {}),
                open_custom_groups: Rc::new(|_| {}),
                open_epg_sources: Rc::new(|_| {}),
                open_organization: Rc::new(|_| {}),
                open_playlist_order: Rc::new(|_| {}),
                return_to_browse: Rc::new(|| {}),
            },
        );
        (store, state)
    }

    /// The row's Hide landed: the playlist is stored disabled and the screen
    /// reloads it, as the library change does after the write.
    fn hide_lands(store: &PlaylistsStore, state: &FakeState) {
        state.rows.borrow_mut()[0].policy.enabled = false;
        store.reload();
    }

    /// Back on the actions of a playlist opened from Settings: each order of
    /// Back, the reload after Hide and the spawned Close ends with the sheet
    /// closed (the coordinator's suspects, library_management flake).
    #[test]
    fn back_closes_the_management_sheet_in_every_order_with_the_reload() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            let open = || {
                let (store, state) = management_store();
                store.choose_for_management();
                store.tap(Item::Playlist(SourceId(1)));
                assert_eq!(
                    store.read_screen(|s| s.opened_for()),
                    Some(Some(Only::Management))
                );
                assert!(matches!(store.layer(), Layer::Actions { .. }));
                (store, state)
            };

            // Actions layer, the reload lands, then Back.
            let (store, state) = open();
            hide_lands(&store, &state);
            assert!(store.is_open(), "the reload keeps the actions open");
            store.back();
            state.drain();
            assert!(!store.is_open(), "reload, then Back");

            // Back, the reload lands, then the Close task runs.
            let (store, state) = open();
            store.back();
            hide_lands(&store, &state);
            state.drain();
            assert!(!store.is_open(), "Back, reload, Close task");

            // Back, then the Close task runs, then the reload lands.
            let (store, state) = open();
            store.back();
            state.drain();
            hide_lands(&store, &state);
            assert!(!store.is_open(), "Back, Close task, reload");

            // Back twice.
            let (store, state) = open();
            store.back();
            store.back();
            state.drain();
            assert!(!store.is_open(), "Back twice");

            // Back while a notice is set (an empty name was refused).
            let (store, state) = open();
            store.act(SourceId(1), Act::Rename);
            store.set_edit_text("   ");
            store.commit_edit();
            assert_eq!(
                store.read_screen(|s| s.finished()),
                Some(false),
                "a notice keeps the sheet",
            );
            store.back();
            state.drain();
            assert!(!store.is_open(), "Back with a notice");
        });
    }

    /// The same orders on the sheet's list layer (a Back from the list is the
    /// spawned `Effect::Close`): the picker opened by Settings, the reload
    /// before or after the Close task, and Back twice.
    #[test]
    fn back_on_the_playlist_list_closes_whatever_order_the_close_task_and_reload_run() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            let (store, state) = management_store();
            store.choose_for_management();
            store.back();
            hide_lands(&store, &state);
            state.drain();
            assert!(!store.is_open(), "Back, reload, Close task");

            let (store, state) = management_store();
            store.choose_for_management();
            store.back();
            state.drain();
            hide_lands(&store, &state);
            assert!(!store.is_open(), "Back, Close task, reload");

            let (store, state) = management_store();
            store.choose_for_management();
            hide_lands(&store, &state);
            store.back();
            store.back();
            state.drain();
            assert!(!store.is_open(), "reload, Back twice");
        });
    }
}
