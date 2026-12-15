//! Per-playlist Guide Data (EPG sources) feature store.
//!
//! Owns the private `Signal<Option<Screen>>` for guide sources, talks to the
//! runtime through [`EpgSourcesPort`], and delegates cross-owner operations
//! through [`EpgSourcesHooks`].

use std::cell::RefCell;
use std::rc::Rc;

use iptv_epg::FeedId;
use iptv_library::guides::Edit as GuideEdit;
use iptv_library::{ReusableGuideSource, SourceId, SourceLine};
use iptv_nav::Action;
use iptv_presentation::library::epg_sources::{
    Act, EditKind, Effect, Item, Key, Layer, Notice, Screen,
};
use nsh_core::prelude::*;

use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};

/// Typed guide refresh status fact for a playlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuideStatusFact {
    Updating,
    Updated { at: i64, channels: u64 },
    Failed { at: i64 },
    NotDownloaded,
}

/// Narrow runtime-area port for per-playlist guide sources.
pub(crate) trait EpgSourcesPort {
    fn imports_enabled(&self) -> bool;
    fn source_lines(&self, playlist: SourceId) -> Vec<SourceLine>;
    fn reusable_sources(&self, playlist: SourceId) -> Vec<ReusableGuideSource>;
    fn playlist_name(&self, playlist: SourceId) -> Option<String>;
    fn playlist_incarnation(&self, playlist: SourceId) -> Option<String>;
    fn refresh_guide_status(&self);
    fn parental_content_closed(&self);
    fn needs_parental_for_edit(&self) -> bool;
    fn edit_guides(
        &self,
        playlist: SourceId,
        incarnation: Option<String>,
        edit: GuideEdit,
    ) -> BoxFuture<Result<(), ()>>;
    fn update_source(&self, playlist: SourceId, on_done: Box<dyn FnOnce(bool)>) -> bool;
    fn clear_source(
        &self,
        playlist: SourceId,
        incarnation: Option<String>,
        on_done: Box<dyn FnOnce(bool)>,
    );
    fn guide_status(&self, playlist: SourceId) -> GuideStatusFact;
    fn wall_unix(&self) -> i64;
    fn local_offset_minutes(&self, unix: i64) -> i32;
}

/// Cross-owner callbacks wired by the composition root.
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct EpgSourcesHooks {
    pub(crate) retire_parental_gate: Rc<dyn Fn()>,
    pub(crate) protected_settings_if: Rc<dyn Fn(Box<dyn Fn() -> bool>, Box<dyn FnOnce()>)>,
    pub(crate) settings_is_open: Rc<dyn Fn() -> bool>,
    pub(crate) open_inspect: Rc<dyn Fn(SourceId)>,
}

impl Default for EpgSourcesHooks {
    fn default() -> Self {
        Self {
            retire_parental_gate: Rc::new(|| {}),
            protected_settings_if: Rc::new(|current, done| {
                if current() {
                    done();
                }
            }),
            settings_is_open: Rc::new(|| false),
            open_inspect: Rc::new(|_| {}),
        }
    }
}

/// Cohesive reactive projection for the guide sources page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EpgSourcesView {
    pub(crate) playlist: SourceId,
    pub(crate) playlist_name: Option<String>,
    pub(crate) layer: Layer,
    pub(crate) notice: Option<Notice>,
    pub(crate) editing_kind: Option<EditKind>,
    pub(crate) editing_text: String,
    pub(crate) items_len: usize,
    pub(crate) focused_index: Option<usize>,
    pub(crate) update_status: GuideStatusFact,
    pub(crate) wall_unix: i64,
}

struct Deps {
    port: Rc<dyn EpgSourcesPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    keyboard: Rc<dyn KeyboardPort>,
    hooks: EpgSourcesHooks,
}

/// Per-window guide sources feature store.
#[derive(Clone, Copy)]
pub(crate) struct EpgSourcesStore {
    owner: Owner,
    screen: Signal<Option<Screen>>,
    incarnation: Stored<RefCell<Option<String>>>,
    deps: Stored<Rc<Deps>>,
}

impl EpgSourcesStore {
    pub(crate) fn new(
        port: impl EpgSourcesPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        keyboard: impl KeyboardPort + 'static,
        hooks: EpgSourcesHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            screen: signal(None),
            incarnation: stored(RefCell::new(None)),
            deps: stored(Rc::new(Deps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                keyboard: Rc::new(keyboard),
                hooks,
            })),
        }
    }

    pub(crate) fn is_open(self) -> bool {
        self.owner.is_live() && self.screen.with(Option::is_some)
    }

    pub(crate) fn open(self, playlist: SourceId) {
        if !self.owner.is_live() {
            return;
        }
        let deps = self.deps();
        let incarnation = deps.port.playlist_incarnation(playlist);
        self.incarnation
            .with(|slot| *slot.borrow_mut() = incarnation);
        let mut screen = Screen::new(playlist, deps.port.source_lines(playlist))
            .with_reusable(deps.port.reusable_sources(playlist));
        if !deps.port.imports_enabled() {
            screen = screen.without_downloads();
        }
        self.screen.set(Some(screen));
        // Timer failures can occur without publishing a new visible guide.
        // Opening the controls always reads the latest persisted refresh result.
        deps.port.refresh_guide_status();
    }

    pub(crate) fn close(self) {
        if !self.owner.is_live() || !self.screen.with_untracked(Option::is_some) {
            return;
        }
        let deps = self.deps();
        (deps.hooks.retire_parental_gate)();
        self.incarnation.with(|slot| *slot.borrow_mut() = None);
        self.screen.set(None);
        if !(deps.hooks.settings_is_open)() {
            deps.port.parental_content_closed();
        }
        deps.keyboard.dismiss_keyboard();
    }

    pub(crate) fn reload(self) {
        if !self.owner.is_live() {
            return;
        }
        let playlist = self
            .screen
            .with_untracked(|s| s.as_ref().map(Screen::playlist));
        if let Some(playlist) = playlist {
            let expected = self.incarnation.with(|slot| slot.borrow().clone());
            if let Some(expected) = expected
                && self.deps().port.playlist_incarnation(playlist).as_deref()
                    != Some(expected.as_str())
            {
                self.close();
                return;
            }
            let lines = self.deps().port.source_lines(playlist);
            let reusable = self.deps().port.reusable_sources(playlist);
            self.screen.update(|s| {
                if let Some(s) = s {
                    s.set_lines(lines);
                    s.set_reusable(reusable);
                }
            });
        }
    }

    pub(crate) fn back(self) -> bool {
        if !self.is_open() {
            return false;
        }
        self.key(Action::Back);
        true
    }

    pub(crate) fn key(self, action: Action) {
        if !self.owner.is_live() {
            return;
        }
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
        let was_editing = self.is_editing_untracked();
        self.apply(|s| s.key(key));
        if was_editing && !self.is_editing_untracked() {
            self.deps().keyboard.dismiss_keyboard();
        }
    }

    pub(crate) fn tap_item(self, index: usize) {
        if !self.owner.is_live() {
            return;
        }
        let item = self
            .screen
            .with_untracked(|s| s.as_ref().and_then(|s| s.items().get(index).copied()));
        if let Some(item) = item {
            self.apply(|s| s.tap(item));
        }
    }

    pub(crate) fn dismiss_sheet(self) {
        if !self.owner.is_live() {
            return;
        }
        self.apply(Screen::dismiss);
    }

    pub(crate) fn act(self, feed: FeedId, act: Act) {
        if !self.owner.is_live() {
            return;
        }
        self.apply(|s| s.act(feed, act));
    }

    pub(crate) fn shift(self, feed: FeedId, dir: i32) {
        if !self.owner.is_live() {
            return;
        }
        self.apply(|s| s.shift(feed, dir));
    }

    pub(crate) fn confirm_remove(self, feed: FeedId, remove: bool) {
        if !self.owner.is_live() {
            return;
        }
        self.apply(|s| s.confirm(feed, remove));
    }

    pub(crate) fn confirm_clear(self, confirm: bool) {
        if !self.owner.is_live() {
            return;
        }
        self.apply(|s| s.confirm_clear(confirm));
    }

    pub(crate) fn pick_reusable(self, index: usize) {
        if !self.owner.is_live() {
            return;
        }
        self.apply(|s| s.pick_reusable(index));
    }

    pub(crate) fn reusable_sources(self) -> Vec<ReusableGuideSource> {
        if !self.owner.is_live() {
            return Vec::new();
        }
        self.screen.with(|open| {
            open.as_ref()
                .map_or_else(Vec::new, |s| s.reusable().to_vec())
        })
    }

    pub(crate) fn set_text(self, value: &str) {
        if !self.owner.is_live() {
            return;
        }
        self.screen.update(|s| {
            if let Some(s) = s {
                s.set_text(value);
            }
        });
    }

    pub(crate) fn commit_edit(self) {
        if !self.owner.is_live() {
            return;
        }
        self.apply(|s| s.key(Key::Ok));
        if !self.is_editing_untracked() {
            self.deps().keyboard.dismiss_keyboard();
        }
    }

    pub(crate) fn cancel_edit(self) {
        if !self.owner.is_live() {
            return;
        }
        self.deps().keyboard.dismiss_keyboard();
        self.apply(|s| {
            s.cancel_edit();
            None
        });
    }

    pub(crate) fn wall_unix(self) -> i64 {
        if !self.owner.is_live() {
            return 0;
        }
        self.deps().port.wall_unix()
    }

    pub(crate) fn update_status(self) -> Option<(GuideStatusFact, i64)> {
        if !self.owner.is_live() {
            return None;
        }
        let port = &self.deps().port;
        self.screen.with(|open| {
            let s = open.as_ref()?;
            Some((port.guide_status(s.playlist()), port.wall_unix()))
        })
    }

    pub(crate) fn view(self) -> Option<EpgSourcesView> {
        if !self.owner.is_live() {
            return None;
        }
        let port = &self.deps().port;
        self.screen.with(|open| {
            let s = open.as_ref()?;
            let playlist = s.playlist();
            let items = s.items();
            let focus = s.focus();
            let focused_index = items.iter().position(|i| *i == focus);
            let editing = s.editing();
            Some(EpgSourcesView {
                playlist,
                playlist_name: port.playlist_name(playlist),
                layer: s.layer(),
                notice: s.notice(),
                editing_kind: editing.map(|e| e.kind.clone()),
                editing_text: editing.map(|e| e.text.clone()).unwrap_or_default(),
                items_len: items.len(),
                focused_index,
                update_status: port.guide_status(playlist),
                wall_unix: port.wall_unix(),
            })
        })
    }

    pub(crate) fn item_at(self, index: usize) -> Option<(Item, Option<SourceLine>)> {
        if !self.owner.is_live() {
            return None;
        }
        self.screen.with(|open| {
            let s = open.as_ref()?;
            let item = *s.items().get(index)?;
            let line = match item {
                Item::Source(feed) => s.line(feed).cloned(),
                _ => None,
            };
            Some((item, line))
        })
    }

    pub(crate) fn line_and_acts(self, feed: FeedId) -> Option<(SourceLine, Vec<Act>)> {
        if !self.owner.is_live() {
            return None;
        }
        self.screen.with(|open| {
            let s = open.as_ref()?;
            let line = s.line(feed)?.clone();
            Some((line, s.acts(feed)))
        })
    }

    pub(crate) fn local_offset_minutes(self, unix: i64) -> i32 {
        if !self.owner.is_live() {
            return 0;
        }
        self.deps().port.local_offset_minutes(unix)
    }

    fn deps(self) -> Rc<Deps> {
        self.deps.with(|d| Rc::clone(d))
    }

    fn is_editing_untracked(self) -> bool {
        self.screen
            .with_untracked(|s| s.as_ref().is_some_and(|s| s.editing().is_some()))
    }

    fn apply(self, f: impl FnOnce(&mut Screen) -> Option<Effect>) {
        let mut effect = None;
        self.screen.update(|s| {
            if let Some(s) = s {
                effect = f(s).map(|e| (s.playlist(), e));
            }
        });
        if let Some((playlist, effect)) = effect {
            self.perform(playlist, effect);
        }
    }

    fn perform(self, playlist: SourceId, effect: Effect) {
        let incarnation = self.incarnation.with(|slot| slot.borrow().clone());
        self.perform_for(playlist, incarnation, effect);
    }

    fn perform_for(self, playlist: SourceId, incarnation: Option<String>, effect: Effect) {
        if !self.owner.is_live() {
            return;
        }
        let deps = self.deps();
        if matches!(&effect, Effect::Clear | Effect::Edit(_) | Effect::Update)
            && deps.port.needs_parental_for_edit()
        {
            let expected = incarnation.clone();
            let port = Rc::clone(&deps.port);
            (deps.hooks.protected_settings_if)(
                Box::new(move || {
                    self.owner.is_live()
                        && self.screen.with_untracked(|s| {
                            s.as_ref().is_some_and(|o| o.playlist() == playlist)
                        })
                        && expected.as_deref().is_none_or(|exp| {
                            port.playlist_incarnation(playlist).as_deref() == Some(exp)
                        })
                }),
                Box::new(move || self.perform_for(playlist, incarnation, effect)),
            );
            return;
        }
        if let Some(expected) = incarnation.as_deref()
            && deps.port.playlist_incarnation(playlist).as_deref() != Some(expected)
        {
            self.close();
            return;
        }
        match effect {
            Effect::Inspect => (deps.hooks.open_inspect)(playlist),
            Effect::Edit(edit) => {
                log::info!("iptv guide sources of {}: {}", playlist.0, edit_name(&edit));
                let fut = deps.port.edit_guides(playlist, incarnation, edit);
                deps.tasks.spawn(Box::pin(async move {
                    let _ = fut.await;
                }));
            }
            Effect::Update => {
                let notices = Rc::clone(&deps.notices);
                let started = deps.port.update_source(
                    playlist,
                    Box::new(move |completed| {
                        if completed {
                            notices.notify(StoreNotice::GuideUpdated);
                        }
                    }),
                );
                if started {
                    self.reload();
                } else {
                    deps.notices.notify(StoreNotice::NoGuideSourceSwitchedOn);
                }
            }
            Effect::Clear => {
                let owner = self.owner;
                let store = self;
                let notices = Rc::clone(&deps.notices);
                deps.port.clear_source(
                    playlist,
                    incarnation,
                    Box::new(move |deleted| {
                        if !owner.is_live() {
                            return;
                        }
                        notices.notify(if deleted {
                            StoreNotice::GuideDataDeleted
                        } else {
                            StoreNotice::GuideDataDeleteFailed
                        });
                        store.reload();
                    }),
                );
            }
            Effect::Close => self.close(),
        }
    }
}

/// For the log: the edit without names or links.
pub(crate) fn edit_name(edit: &GuideEdit) -> String {
    match edit {
        GuideEdit::Add { name, .. } => format!("add (named {})", name.is_some()),
        GuideEdit::Remove(f) => format!("remove {}", f.0),
        GuideEdit::SetEnabled(f, on) => {
            format!("switch {} {}", f.0, if *on { "on" } else { "off" })
        }
        GuideEdit::Move(f, step) => format!("move {} by {step}", f.0),
        GuideEdit::Shift(f, m) => format!("shift {} to {m} min", f.0),
        GuideEdit::Rename(f, _) => format!("rename {}", f.0),
        GuideEdit::Relink(f, _) => format!("new link for {}", f.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_library::guides::FIRST_USER_FEED as F;
    use iptv_providers::SecretUrl;
    use std::cell::RefCell;

    #[test]
    fn the_log_never_names_sources_or_links() {
        let link = || SecretUrl::new("http://private.example.test/e.xml?token=secret");
        let named = GuideEdit::Add {
            url: link(),
            name: Some("Private".into()),
        };
        assert_eq!(edit_name(&named), "add (named true)");
        let feed = F.0;
        let all = [
            (GuideEdit::Remove(F), format!("remove {feed}")),
            (GuideEdit::SetEnabled(F, true), format!("switch {feed} on")),
            (
                GuideEdit::SetEnabled(F, false),
                format!("switch {feed} off"),
            ),
            (GuideEdit::Move(F, -1), format!("move {feed} by -1")),
            (GuideEdit::Shift(F, 90), format!("shift {feed} to 90 min")),
            (
                GuideEdit::Rename(F, Some("Private".into())),
                format!("rename {feed}"),
            ),
            (GuideEdit::Relink(F, link()), format!("new link for {feed}")),
        ];
        for (edit, text) in all {
            assert_eq!(edit_name(&edit), text);
        }
    }

    #[derive(Default)]
    struct FakeState {
        refreshed: usize,
        closed_parental: usize,
        notices: Vec<StoreNotice>,
        retired: usize,
        dismissed: usize,
    }

    struct FakePort(Rc<RefCell<FakeState>>);
    impl EpgSourcesPort for FakePort {
        fn imports_enabled(&self) -> bool {
            true
        }
        fn source_lines(&self, _playlist: SourceId) -> Vec<SourceLine> {
            Vec::new()
        }
        fn reusable_sources(&self, _playlist: SourceId) -> Vec<ReusableGuideSource> {
            Vec::new()
        }
        fn playlist_name(&self, _playlist: SourceId) -> Option<String> {
            Some("Synth".into())
        }
        fn playlist_incarnation(&self, _playlist: SourceId) -> Option<String> {
            Some("synth-inc".into())
        }
        fn refresh_guide_status(&self) {
            self.0.borrow_mut().refreshed += 1;
        }
        fn parental_content_closed(&self) {
            self.0.borrow_mut().closed_parental += 1;
        }
        fn needs_parental_for_edit(&self) -> bool {
            false
        }
        fn edit_guides(
            &self,
            _playlist: SourceId,
            _incarnation: Option<String>,
            _edit: GuideEdit,
        ) -> BoxFuture<Result<(), ()>> {
            Box::pin(async { Ok(()) })
        }
        fn update_source(&self, _playlist: SourceId, _on_done: Box<dyn FnOnce(bool)>) -> bool {
            false
        }
        fn clear_source(
            &self,
            _playlist: SourceId,
            _incarnation: Option<String>,
            on_done: Box<dyn FnOnce(bool)>,
        ) {
            on_done(true);
        }
        fn guide_status(&self, _playlist: SourceId) -> GuideStatusFact {
            GuideStatusFact::NotDownloaded
        }
        fn wall_unix(&self) -> i64 {
            1_700_000_000
        }
        fn local_offset_minutes(&self, _unix: i64) -> i32 {
            0
        }
    }

    struct NoopTasks;
    impl TaskPort for NoopTasks {
        fn spawn(&self, _task: BoxFuture<()>) {}
    }

    struct FakeNotices(Rc<RefCell<FakeState>>);
    impl NoticePort for FakeNotices {
        fn notify(&self, notice: StoreNotice) {
            self.0.borrow_mut().notices.push(notice);
        }
    }

    struct FakeKeyboard(Rc<RefCell<FakeState>>);
    impl KeyboardPort for FakeKeyboard {
        fn dismiss_keyboard(&self) {
            self.0.borrow_mut().dismissed += 1;
        }
    }

    #[test]
    fn open_refreshes_status_and_close_retires_gate_and_closes_parental() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = Rc::new(RefCell::new(FakeState::default()));
        let s_ret = Rc::clone(&state);
        let hooks = EpgSourcesHooks {
            retire_parental_gate: Rc::new(move || s_ret.borrow_mut().retired += 1),
            ..Default::default()
        };
        let (root, ()) = nsh_core::element::create_root(|| {
            let store = EpgSourcesStore::new(
                FakePort(Rc::clone(&state)),
                NoopTasks,
                FakeNotices(Rc::clone(&state)),
                FakeKeyboard(Rc::clone(&state)),
                hooks,
            );
            store.open(SourceId(7));
            assert!(store.is_open());
            assert_eq!(state.borrow().refreshed, 1);
            let v = store.view().unwrap();
            assert_eq!(v.playlist, SourceId(7));
            assert_eq!(v.playlist_name.as_deref(), Some("Synth"));

            store.close();
            assert!(!store.is_open());
            assert_eq!(state.borrow().retired, 1);
            assert_eq!(state.borrow().closed_parental, 1);
            assert_eq!(state.borrow().dismissed, 1);
        });
        root.dispose();
    }
}
