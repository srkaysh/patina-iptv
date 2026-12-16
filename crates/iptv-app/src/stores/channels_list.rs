//! Standalone store for the full-screen player's channel list overlay / preview panel.

use std::rc::Rc;
use std::time::Duration;

use iptv_core::live::ChannelTarget;
use iptv_nav::Action;
use iptv_presentation::channel_list::{ChannelList, ListMode, ListPane, Outcome};
use iptv_presentation::lists::{ChannelList as Rows, VisibleEntries};
use nsh_core::prelude::*;

use crate::kit::layout::ListPanel;

/// The list's width at full size (scaled with the guide, as is the groups column's).
pub(crate) const LIST_W: f32 = 460.0;
/// Groups column width at full size (matches `guide::panels::GROUPS_W`).
pub(crate) const GROUPS_W: f32 = 260.0;
/// Page Up/Down moves this many rows.
const PAGE: isize = 8;

/// Renderable data for one channel row in the player's channel list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChannelRowFact {
    pub(crate) heading: String,
    pub(crate) detail: String,
    pub(crate) channel_name: String,
}

/// Renderable data for the focused channel's program shown under the video preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviewInfoFact {
    pub(crate) channel_line: String,
    pub(crate) title: String,
    pub(crate) times: String,
}

/// Identity of a rendered groups-column entry. Labels can change or repeat.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct EntryTarget {
    pub(crate) entry: usize,
    pub(crate) group_key: Option<String>,
    pub(crate) source: Option<(i64, Option<String>)>,
}

/// Host/guide data port for [`ChannelsListStore`].
pub(crate) trait ChannelsListPort {
    fn browse_mode_is_preview(&self) -> bool;
    fn window_is_compact(&self) -> bool;
    fn show_channel_logos(&self) -> bool;
    fn group_rest_delay(&self) -> Duration;
    fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>);
    fn visible_entries(&self) -> VisibleEntries;
    fn entry_row(&self, entry: usize) -> (EntryTarget, String);
    fn list_name(&self) -> String;
    fn list_len(&self) -> usize;
    fn empty_text(&self) -> String;
    fn current_entry(&self) -> usize;
    fn current_list_untracked(&self) -> Rc<Rows>;
    fn channel_target(&self, row: usize) -> Option<ChannelTarget>;
    fn channel_row(&self, row: usize) -> Option<ChannelRowFact>;
    fn channel_logo(&self, row: usize) -> String;
    fn preview_info(&self, row: usize) -> Option<PreviewInfoFact>;
}

/// Cross-feature callbacks for [`ChannelsListStore`].
#[derive(Clone)]
pub(crate) struct ChannelsListHooks {
    pub(crate) is_fullscreen: Rc<dyn Fn() -> bool>,
    pub(crate) is_accessibility_hidden: Rc<dyn Fn() -> bool>,
    pub(crate) hide_panels: Rc<dyn Fn()>,
    pub(crate) pick_from: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) playing_channel: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) is_picking_multiview: Rc<dyn Fn() -> bool>,
    pub(crate) on_list_closed: Rc<dyn Fn()>,
    pub(crate) on_multiview_picked: Rc<dyn Fn(usize) -> bool>,
    pub(crate) preview_group: Rc<dyn Fn(usize)>,
    pub(crate) play_channel: Rc<dyn Fn(usize)>,
    pub(crate) zap: Rc<dyn Fn(isize)>,
    pub(crate) toggle_pause: Rc<dyn Fn()>,
    pub(crate) has_group_options: Rc<dyn Fn(usize) -> bool>,
    pub(crate) open_group_options: Rc<dyn Fn(usize)>,
    pub(crate) open_channel_menu: Rc<dyn Fn(usize)>,
    pub(crate) on_drag: Rc<dyn Fn()>,
}

/// Per-window store for the full-screen channel list.
#[derive(Clone, Copy)]
pub(crate) struct ChannelsListStore {
    state: Signal<Option<ChannelList>>,
    preview_generation: Stored<u64>,
    port: Stored<Rc<dyn ChannelsListPort>>,
    hooks: Stored<ChannelsListHooks>,
}

impl ChannelsListStore {
    pub(crate) fn new(port: impl ChannelsListPort + 'static, hooks: ChannelsListHooks) -> Self {
        Self {
            state: signal(None),
            preview_generation: stored(0),
            port: stored(Rc::new(port) as Rc<dyn ChannelsListPort>),
            hooks: stored(hooks),
        }
    }

    fn port(self) -> Rc<dyn ChannelsListPort> {
        self.port.with(|p| Rc::clone(p))
    }

    fn hooks(self) -> ChannelsListHooks {
        self.hooks.with(|h| h.clone())
    }

    pub(crate) fn is_open(self) -> bool {
        self.state.with(Option::is_some)
    }

    pub(crate) fn is_open_untracked(self) -> bool {
        self.state.with_untracked(Option::is_some)
    }

    pub(crate) fn state(self) -> Option<ChannelList> {
        self.state.get()
    }

    pub(crate) fn state_untracked(self) -> Option<ChannelList> {
        self.state.get_untracked()
    }

    pub(crate) fn set_state(self, state: Option<ChannelList>) {
        self.state.set(state);
    }

    pub(crate) fn is_accessibility_hidden(self) -> bool {
        (self.hooks().is_accessibility_hidden)()
    }

    pub(crate) fn is_picking_multiview(self) -> bool {
        (self.hooks().is_picking_multiview)()
    }

    pub(crate) fn visible_entries(self) -> VisibleEntries {
        self.port().visible_entries()
    }

    pub(crate) fn entry_row(self, row: usize) -> Option<(EntryTarget, String)> {
        let port = self.port();
        Some(port.entry_row(port.visible_entries().entry(row)?))
    }

    pub(crate) fn list_name(self) -> String {
        self.port().list_name()
    }

    pub(crate) fn list_len(self) -> usize {
        self.port().list_len()
    }

    pub(crate) fn empty_text(self) -> String {
        self.port().empty_text()
    }

    pub(crate) fn current_entry(self) -> usize {
        self.port().current_entry()
    }

    pub(crate) fn show_channel_logos(self) -> bool {
        self.port().show_channel_logos()
    }

    pub(crate) fn channel_target(self, row: usize) -> Option<ChannelTarget> {
        self.port().channel_target(row)
    }

    pub(crate) fn channel_row(self, row: usize) -> Option<ChannelRowFact> {
        self.port().channel_row(row)
    }

    pub(crate) fn channel_logo(self, row: usize) -> String {
        self.port().channel_logo(row)
    }

    pub(crate) fn preview_info(self) -> Option<PreviewInfoFact> {
        let row = self.state.get()?.row;
        self.port().preview_info(row)
    }

    pub(crate) fn has_group_options(self, entry: usize) -> bool {
        (self.hooks().has_group_options)(entry)
    }

    pub(crate) fn panel(self, width: f32, scale: f32) -> ListPanel {
        let groups = if self
            .state
            .with(|c| c.is_some_and(|c| c.pane == ListPane::Groups))
        {
            (GROUPS_W * scale).round()
        } else {
            0.0
        };
        ListPanel::of(width, (LIST_W * scale).round(), groups)
    }

    /// The video's rectangle while the list shows beside it: right of the list, 16:9, at the top.
    pub(crate) fn preview_rect(
        self,
        width: f32,
        scale: impl FnOnce() -> f32,
    ) -> Option<(f32, f32, f32, f32)> {
        let port = self.port();
        let preview = self
            .state
            .with(|c| c.is_some_and(|c| c.mode == ListMode::Preview || port.window_is_compact()));
        if !preview {
            return None;
        }
        self.panel(width, scale()).preview(width)
    }

    /// Opens the list over (or beside) full-screen video.
    pub(crate) fn open(self, mode: ListMode) {
        let port = self.port();
        let hooks = self.hooks();
        let mode = if mode == ListMode::Overlay && port.browse_mode_is_preview() {
            ListMode::Preview
        } else {
            mode
        };
        if !untracked(|| (hooks.is_fullscreen)()) {
            return;
        }
        (hooks.hide_panels)();
        let list = port.current_list_untracked();
        let from = (hooks.pick_from)().or_else(|| (hooks.playing_channel)());
        self.state.set(Some(ChannelList::open(mode, from, &list)));
    }

    pub(crate) fn close(self) {
        self.state.set(None);
        (self.hooks().on_list_closed)();
    }

    pub(crate) fn follow(self, channel: usize, list: &Rows) {
        self.state
            .update(|c| c.iter_mut().for_each(|c| c.follow(channel, list)));
    }

    pub(crate) fn on_fullscreen_changed(self, fullscreen: bool) {
        if !fullscreen && self.is_open_untracked() {
            self.close();
        }
    }

    pub(crate) fn on_visible_entries_changed(self) {
        if self
            .state
            .with(|c| c.is_some_and(|c| c.pane == ListPane::Groups))
            && self.visible_entries().is_empty()
        {
            untracked(|| self.back());
        }
    }

    pub(crate) fn on_drag(self) {
        (self.hooks().on_drag)();
    }

    pub(crate) fn back(self) {
        self.update_state(false, |state, _, _| state.back());
    }

    pub(crate) fn open_groups_column(self) {
        self.update_state(false, |c, l, entries| {
            if !entries.is_empty() {
                c.left(l);
            }
            Outcome::Stay
        });
    }

    pub(crate) fn tap_entry(self, entry: usize) {
        self.forgo_preview();
        self.update_state(false, |c, l, _| c.tap_entry(entry, l));
    }

    pub(crate) fn open_group_options(self, entry: usize) {
        let hooks = self.hooks();
        if !(hooks.is_picking_multiview)() {
            (hooks.open_group_options)(entry);
        }
    }

    pub(crate) fn tap_row(self, row: usize) {
        self.forgo_preview();
        let playing = self.playing_for_select();
        self.update_state(false, |c, l, _| c.tap_row(row, playing, l));
    }

    pub(crate) fn open_channel_menu_for_row(self, row: usize) {
        self.forgo_preview();
        self.open_channel_menu(row);
    }

    /// Handles a remote / keyboard action while the list is open.
    pub(crate) fn key(self, action: Action) {
        let playing = self.playing_for_select();
        let step = |by: isize| self.update_state(true, move |c, l, n| c.move_focus(by, l, n));
        match action {
            Action::MoveUp => step(-1),
            Action::MoveDown => step(1),
            Action::PageUp => step(-PAGE),
            Action::PageDown => step(PAGE),
            Action::MoveLeft => self.open_groups_column(),
            Action::MoveRight => self.update_state(false, |c, l, _| {
                c.right(l);
                Outcome::Stay
            }),
            Action::Select => self.update_state(false, |c, l, _| c.select(playing, l)),
            Action::ShowMenu if !(self.hooks().is_picking_multiview)() => {
                if let Some(list) = self.state.get_untracked() {
                    match list.pane {
                        ListPane::Groups => (self.hooks().open_group_options)(list.entry),
                        ListPane::Channels => self.open_channel_menu(list.row),
                    }
                }
            }
            Action::Back => self.back(),
            Action::ChannelUp | Action::ChannelDown | Action::PlayPause
                if (self.hooks().is_picking_multiview)() => {}
            Action::ChannelUp | Action::ChannelDown => {
                self.update_state(false, rest);
                (self.hooks().zap)(if action == Action::ChannelUp { 1 } else { -1 });
                if let Some(ch) = (self.hooks().playing_channel)() {
                    self.update_state(false, |c, l, _| {
                        c.follow(ch, l);
                        Outcome::Stay
                    });
                }
            }
            Action::PlayPause => (self.hooks().toggle_pause)(),
            _ => {}
        }
    }

    fn playing_for_select(self) -> Option<usize> {
        let hooks = self.hooks();
        if (hooks.is_picking_multiview)() {
            None
        } else {
            (hooks.playing_channel)()
        }
    }

    fn open_channel_menu(self, row: usize) {
        let hooks = self.hooks();
        if (hooks.is_picking_multiview)() {
            return;
        }
        let list = self.port().current_list_untracked();
        if let Some(channel) = list.channel(row) {
            batch(|| {
                self.state.update(|state| {
                    if let Some(state) = state {
                        state.focus_row(row);
                    }
                });
                (hooks.open_channel_menu)(channel);
            });
        }
    }

    fn forgo_preview(self) {
        let shown = self.port().current_list_untracked();
        let owed = self.state.with_untracked(|c| {
            c.as_ref()
                .is_some_and(|c| c.pending_preview(&shown).is_some())
        });
        if owed {
            self.preview_generation.with(|g| *g = g.wrapping_add(1));
            self.state.update(|c| {
                if let Some(c) = c.as_mut() {
                    c.entry = shown.entry();
                }
            });
        }
    }

    fn update_state(
        self,
        defer: bool,
        f: impl FnOnce(&mut ChannelList, &Rows, VisibleEntries) -> Outcome,
    ) {
        let port = self.port();
        let hooks = self.hooks();
        let show = |entry: usize| {
            (hooks.preview_group)(entry);
            let list = port.current_list_untracked();
            self.state
                .update(|c| c.iter_mut().for_each(|c| c.shown(&list)));
        };
        if !defer {
            let shown = port.current_list_untracked();
            if let Some(entry) = self
                .state
                .with_untracked(|c| c.as_ref().and_then(|c| c.pending_preview(&shown)))
            {
                show(entry);
            }
        }
        let list = port.current_list_untracked();
        let entries = port.visible_entries();
        let mut outcome = Outcome::Stay;
        self.state.update(|c| {
            if let Some(c) = c.as_mut() {
                outcome = f(c, &list, entries);
            }
        });
        match outcome {
            Outcome::Stay => {}
            Outcome::Close => self.close(),
            Outcome::Play(channel) if (hooks.is_picking_multiview)() => {
                if (hooks.on_multiview_picked)(channel) {
                    self.close();
                }
            }
            Outcome::Play(channel) => {
                log::info!("iptv channel list: play {channel}");
                (hooks.play_channel)(channel);
            }
            Outcome::Preview(_) if defer => {
                let generation = self.preview_generation.with(|g| {
                    *g = g.wrapping_add(1);
                    *g
                });
                port.schedule_timeout(
                    port.group_rest_delay(),
                    Box::new(move || {
                        if self.preview_generation.try_with(|g| *g == generation) == Some(true) {
                            self.update_state(false, rest);
                        }
                    }),
                );
            }
            Outcome::Preview(entry) => show(entry),
        }
    }
}

fn rest(_: &mut ChannelList, _: &Rows, _: VisibleEntries) -> Outcome {
    Outcome::Stay
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::facts::{InputFacts, Kit, ThemeFacts, TouchHook};
    use iptv_presentation::lists::ALL;
    use nsh_core::element::create_root;
    use std::cell::{Cell, RefCell};

    struct FakePort {
        refresh: Option<Signal<Change>>,
        preview_mode: Cell<bool>,
        compact: Cell<bool>,
        list: RefCell<Rows>,
        entries: RefCell<VisibleEntries>,
        timers: RefCell<Vec<Box<dyn FnOnce()>>>,
    }

    impl Default for FakePort {
        fn default() -> Self {
            Self {
                refresh: None,
                preview_mode: Cell::new(false),
                compact: Cell::new(false),
                list: RefCell::new(Rows::new(ALL, vec![10, 20, 30])),
                entries: RefCell::new(VisibleEntries::all(2)),
                timers: RefCell::new(Vec::new()),
            }
        }
    }

    impl ChannelsListPort for Rc<FakePort> {
        fn browse_mode_is_preview(&self) -> bool {
            self.preview_mode.get()
        }
        fn window_is_compact(&self) -> bool {
            self.compact.get()
        }
        fn show_channel_logos(&self) -> bool {
            false
        }
        fn group_rest_delay(&self) -> Duration {
            Duration::from_millis(150)
        }
        fn schedule_timeout(&self, _duration: Duration, on_fire: Box<dyn FnOnce()>) {
            self.timers.borrow_mut().push(on_fire);
        }
        fn visible_entries(&self) -> VisibleEntries {
            if self.refresh.is_some_and(|s| s.get() == Change::Filter) {
                let mut enabled = [true; iptv_presentation::lists::FIRST_GROUP];
                enabled[0] = false;
                return VisibleEntries::new(80, enabled);
            }
            *self.entries.borrow()
        }
        fn entry_row(&self, entry: usize) -> (EntryTarget, String) {
            let change = self.refresh.map(|s| s.get()).unwrap_or_default();
            let incarnation = if change == Change::GroupSource {
                "replacement"
            } else {
                "original"
            };
            (
                EntryTarget {
                    entry,
                    group_key: Some(group_key(entry, change).to_string()),
                    source: Some((1, Some(incarnation.to_owned()))),
                },
                format!("Group {entry}"),
            )
        }
        fn list_name(&self) -> String {
            "All channels".to_owned()
        }
        fn list_len(&self) -> usize {
            self.list.borrow().len()
        }
        fn empty_text(&self) -> String {
            String::new()
        }
        fn current_entry(&self) -> usize {
            self.list.borrow().entry()
        }
        fn current_list_untracked(&self) -> Rc<Rows> {
            Rc::new(self.list.borrow().clone())
        }
        fn channel_target(&self, row: usize) -> Option<ChannelTarget> {
            let change = self.refresh?.get();
            let ch = self.list.borrow().channel(row)?;
            Some(ChannelTarget {
                key: format!("station:{ch}"),
                identity: Some(iptv_core::live::Identity {
                    source: 1,
                    incarnation: if change == Change::ReplaceSource {
                        "new"
                    } else {
                        "original"
                    }
                    .into(),
                    channel: ch.to_string(),
                }),
            })
        }
        fn channel_row(&self, row: usize) -> Option<ChannelRowFact> {
            let rev = self.refresh?.get();
            let id = self.list.borrow().channel(row)?;
            Some(ChannelRowFact {
                heading: format!("Station {id}"),
                channel_name: format!("Station {id}"),
                detail: format!(
                    "Source A start {}",
                    if rev == Change::Program { 120 } else { 60 }
                ),
            })
        }
        fn channel_logo(&self, _row: usize) -> String {
            String::new()
        }
        fn preview_info(&self, _row: usize) -> Option<PreviewInfoFact> {
            None
        }
    }

    #[test]
    fn open_select_plays_and_close_notifies_multiview() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakePort::default());
        let played = Rc::new(RefCell::new(Vec::new()));
        let closed = Rc::new(Cell::new(0usize));

        let (owner, store) = create_root(|| {
            ChannelsListStore::new(
                Rc::clone(&port),
                ChannelsListHooks {
                    is_fullscreen: Rc::new(|| true),
                    is_accessibility_hidden: Rc::new(|| false),
                    hide_panels: Rc::new(|| {}),
                    pick_from: Rc::new(|| None),
                    playing_channel: Rc::new(|| Some(10)),
                    is_picking_multiview: Rc::new(|| false),
                    on_list_closed: {
                        let closed = Rc::clone(&closed);
                        Rc::new(move || closed.set(closed.get() + 1))
                    },
                    on_multiview_picked: Rc::new(|_| false),
                    preview_group: Rc::new(|_| {}),
                    play_channel: {
                        let played = Rc::clone(&played);
                        Rc::new(move |ch| played.borrow_mut().push(ch))
                    },
                    zap: Rc::new(|_| {}),
                    toggle_pause: Rc::new(|| {}),
                    has_group_options: Rc::new(|_| false),
                    open_group_options: Rc::new(|_| {}),
                    open_channel_menu: Rc::new(|_| {}),
                    on_drag: Rc::new(|| {}),
                },
            )
        });

        let scale_reads = Cell::new(0);
        let scale = || {
            scale_reads.set(scale_reads.get() + 1);
            1.0
        };
        assert_eq!(store.preview_rect(1280.0, scale), None);
        store.open(ListMode::Overlay);
        assert_eq!(store.preview_rect(1280.0, scale), None);
        assert_eq!(scale_reads.get(), 0);
        port.compact.set(true);
        assert!(store.preview_rect(1280.0, scale).is_some());
        assert_eq!(scale_reads.get(), 1);
        port.compact.set(false);
        assert!(store.is_open());
        assert_eq!(store.state().map(|c| c.pane), Some(ListPane::Channels));

        // Move down to channel 20 and select it.
        store.key(Action::MoveDown);
        store.key(Action::Select);
        assert_eq!(*played.borrow(), vec![20]);

        // Back closes the list and notifies multiview.
        store.key(Action::Back);
        assert!(!store.is_open());
        assert_eq!(closed.get(), 1);

        owner.dispose();
    }

    /// What the list asked of other features, in order.
    #[derive(Default)]
    struct Calls {
        log: RefCell<Vec<String>>,
    }

    impl Calls {
        fn note(self: &Rc<Self>, call: String) {
            self.log.borrow_mut().push(call);
        }
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.log.borrow_mut())
        }
    }

    /// A store over three channels (10, 20, 30) that records every outbound call.
    /// `picking` is whether multiview is choosing a channel, `admit` its answer to a pick.
    fn recorded_store(
        picking: bool,
        admit: bool,
    ) -> (nsh_core::prelude::Owner, ChannelsListStore, Rc<Calls>) {
        let port = Rc::new(FakePort::default());
        let calls = Rc::new(Calls::default());
        let note = |name: &'static str| {
            let calls = Rc::clone(&calls);
            move || calls.note(name.to_owned())
        };
        let (owner, store) = create_root(|| {
            ChannelsListStore::new(
                port,
                ChannelsListHooks {
                    is_fullscreen: Rc::new(|| true),
                    is_accessibility_hidden: Rc::new(|| false),
                    hide_panels: Rc::new(note("hide_panels")),
                    pick_from: Rc::new(|| None),
                    playing_channel: Rc::new(|| Some(10)),
                    is_picking_multiview: Rc::new(move || picking),
                    on_list_closed: Rc::new(note("list_closed")),
                    on_multiview_picked: {
                        let calls = Rc::clone(&calls);
                        Rc::new(move |ch| {
                            calls.note(format!("picked {ch}"));
                            admit
                        })
                    },
                    preview_group: Rc::new(|_| {}),
                    play_channel: {
                        let calls = Rc::clone(&calls);
                        Rc::new(move |ch| calls.note(format!("play {ch}")))
                    },
                    zap: {
                        let calls = Rc::clone(&calls);
                        Rc::new(move |by| calls.note(format!("zap {by}")))
                    },
                    toggle_pause: Rc::new(note("toggle_pause")),
                    has_group_options: Rc::new(|_| true),
                    open_group_options: {
                        let calls = Rc::clone(&calls);
                        Rc::new(move |entry| calls.note(format!("group_options {entry}")))
                    },
                    open_channel_menu: {
                        let calls = Rc::clone(&calls);
                        Rc::new(move |ch| calls.note(format!("channel_menu {ch}")))
                    },
                    on_drag: Rc::new(|| {}),
                },
            )
        });
        (owner, store, calls)
    }

    #[test]
    fn an_admitted_multiview_pick_closes_the_list_without_playing() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store, calls) = recorded_store(true, true);
        store.open(ListMode::Overlay);
        calls.take();
        store.key(Action::MoveDown);
        store.key(Action::Select);
        assert_eq!(calls.take(), ["picked 20", "list_closed"]);
        assert!(!store.is_open());
        owner.dispose();
    }

    #[test]
    fn a_refused_multiview_pick_keeps_the_list_open_without_playing() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store, calls) = recorded_store(true, false);
        store.open(ListMode::Overlay);
        calls.take();
        store.key(Action::MoveDown);
        store.key(Action::Select);
        assert_eq!(calls.take(), ["picked 20"]);
        assert!(store.is_open());
        owner.dispose();
    }

    #[test]
    fn picking_for_multiview_can_pick_the_playing_channel() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store, calls) = recorded_store(true, true);
        store.open(ListMode::Overlay);
        calls.take();
        // Row 0 is channel 10, the one playing. Outside picking, Select on it only closes.
        store.key(Action::Select);
        assert_eq!(calls.take(), ["picked 10", "list_closed"]);
        assert!(!store.is_open());
        owner.dispose();
    }

    #[test]
    fn the_groups_column_offers_its_menu_only_outside_multiview_picking() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store, calls) = recorded_store(true, true);
        store.open(ListMode::Overlay);
        store.key(Action::MoveLeft);
        calls.take();
        store.key(Action::ShowMenu);
        assert_eq!(calls.take(), Vec::<String>::new());
        owner.dispose();

        // Control: the same key press in the same column asks for the group's options.
        let (owner, store, calls) = recorded_store(false, true);
        store.open(ListMode::Overlay);
        store.key(Action::MoveLeft);
        calls.take();
        store.key(Action::ShowMenu);
        let asked = calls.take();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].starts_with("group_options "), "{asked:?}");
        owner.dispose();
    }

    #[test]
    fn picking_for_multiview_refuses_menus_zapping_and_pause() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store, calls) = recorded_store(true, true);
        store.open(ListMode::Overlay);
        calls.take();
        store.key(Action::ShowMenu);
        store.open_channel_menu_for_row(1);
        store.open_group_options(2);
        store.key(Action::ChannelUp);
        store.key(Action::ChannelDown);
        store.key(Action::PlayPause);
        assert_eq!(calls.take(), Vec::<String>::new());
        assert!(store.is_open());
        owner.dispose();
    }

    #[test]
    fn outside_multiview_the_list_menus_zaps_and_pauses() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store, calls) = recorded_store(false, true);
        store.open(ListMode::Overlay);
        assert_eq!(calls.take(), ["hide_panels"]);
        store.key(Action::MoveDown);
        store.key(Action::ShowMenu);
        assert_eq!(calls.take(), ["channel_menu 20"]);
        store.open_group_options(2);
        store.key(Action::PlayPause);
        store.key(Action::ChannelUp);
        assert_eq!(calls.take(), ["group_options 2", "toggle_pause", "zap 1"]);
        // The zap followed the playing channel (10), so selecting it closes the list.
        store.key(Action::Select);
        assert_eq!(calls.take(), ["list_closed"]);
        assert!(!store.is_open());
        owner.dispose();
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug, Default, nsh_core::element::PropEnum)]
    enum Change {
        #[default]
        Stable,
        Reorder,
        Program,
        ReplaceSource,
        Scroll,
        Preview,
        Group,
        Filter,
        GroupScroll,
        GroupReplacement,
        GroupSource,
    }
    // The replacement has the same name and ordinal, but a new group key.
    fn group_key(entry: usize, change: Change) -> usize {
        if entry == 4 && change == Change::GroupReplacement {
            84
        } else {
            entry
        }
    }

    #[derive(Clone, PartialEq, Props)]
    struct FixtureProps {
        update: Change,
    }

    #[component]
    fn ChannelListFixture(props: FixtureProps) -> impl IntoElement {
        let change = signal(Change::Stable);
        let action = signal("No action".to_owned());
        let groups = matches!(
            props.update,
            Change::Group
                | Change::Filter
                | Change::GroupScroll
                | Change::GroupReplacement
                | Change::GroupSource
        );
        let port = Rc::new(FakePort {
            refresh: Some(change),
            entries: RefCell::new(VisibleEntries::all(if groups { 80 } else { 2 })),
            list: RefCell::new(Rows::new(ALL, (10..90).collect())),
            ..Default::default()
        });
        let preview = port.clone();
        let store = ChannelsListStore::new(
            port.clone(),
            ChannelsListHooks {
                is_fullscreen: Rc::new(|| true),
                is_accessibility_hidden: Rc::new(|| false),
                hide_panels: Rc::new(|| {}),
                pick_from: Rc::new(|| None),
                playing_channel: Rc::new(|| Some(10)),
                is_picking_multiview: Rc::new(|| false),
                on_list_closed: Rc::new(|| {}),
                on_multiview_picked: Rc::new(|_| false),
                preview_group: Rc::new(move |entry| {
                    if groups {
                        assert_eq!(action.get_untracked(), "No action");
                        action.set(format!(
                            "Preview {}",
                            group_key(entry, change.get_untracked())
                        ));
                        return;
                    }
                    *preview.list.borrow_mut() = Rows::new(entry, (110..190).collect());
                    change.set(Change::Preview);
                }),
                play_channel: Rc::new(move |ch| action.set(format!("Play {ch}"))),
                zap: Rc::new(|_| {}),
                toggle_pause: Rc::new(|| {}),
                has_group_options: Rc::new(move |_| groups),
                open_group_options: Rc::new(move |entry| {
                    assert_eq!(action.get_untracked(), "No action");
                    action.set(format!(
                        "Options {}",
                        group_key(entry, change.get_untracked())
                    ))
                }),
                open_channel_menu: Rc::new(move |ch| action.set(format!("Menu {ch}"))),
                on_drag: Rc::new(|| {}),
            },
        );
        store.open(ListMode::Overlay);
        let kit = Kit::new(
            ThemeFacts::new(signal(crate::theme::Theme::default())),
            InputFacts::new(signal(crate::Input::Pointer)),
        );
        if groups {
            store.open_groups_column();
        }
        if props.update == Change::Preview {
            store.open_groups_column();
            store.key(Action::MoveDown);
        }
        // Controlled time starts paused. Publish after touch-down, before
        // either the short release or the long-press deadline.
        drop(set_timeout(Duration::from_millis(150), move || {
            match props.update {
                Change::Reorder => {
                    let mut ids: Vec<_> = (10..90).collect();
                    ids.swap(1, 2);
                    *port.list.borrow_mut() = Rows::new(ALL, ids);
                }
                Change::Scroll | Change::GroupScroll => {
                    for _ in 0..6 {
                        store.key(Action::PageDown);
                    }
                }
                Change::Preview => {
                    let task = port.timers.borrow_mut().pop().unwrap();
                    task();
                }
                Change::Group
                | Change::Filter
                | Change::GroupReplacement
                | Change::GroupSource
                | Change::Program
                | Change::ReplaceSource
                | Change::Stable => {}
            }
            change.set(props.update);
        }));
        view()
            .w(px(1280.))
            .h(px(720.))
            .child(text(move || action.get()))
            .child(text(move || match change.get() {
                Change::Stable => "Unchanged".to_owned(),
                published => format!("Published {published:?}"),
            }))
            .child(crate::screens::channels_view::layer(
                store,
                kit,
                TouchHook::new(|| {}),
            ))
    }

    fn press_during(change: Change, long: bool, expected: &str) {
        use crate::test_support::headless::Headless;
        let root = nsh_core::element::Root::new::<ChannelListFixture>(move || FixtureProps {
            update: change,
        });
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport = nsh_core::Size::new(px(1280.), px(720.));
        let mut app = Headless::start_controlled(config).unwrap();
        let station = "text:Station 11";
        app.wait_for(station).unwrap();
        let publication = format!("Published {change:?}");
        assert!(!app.screen().shows(&publication));
        if long {
            app.long_press(station).unwrap();
        } else {
            app.drag_and_hold(station, Default::default()).unwrap();
            app.run_for(Duration::from_millis(200)).unwrap();
        }
        // Only the update cases publish. Check once, before a short release
        // could act on the replacement, while the controlled clock is paused.
        if change != Change::Stable {
            assert!(app.screen().shows(&publication), "{change:?}");
        }
        if !long {
            app.drop_held().unwrap();
        }
        if change == Change::Preview {
            app.wait_for("text:Station 111").unwrap();
        }
        app.settle();
        assert!(
            app.screen().shows(expected),
            "{change:?}: {:?}",
            app.screen().texts()
        );
        if change == Change::Reorder {
            // The replacement accepts a new interaction.
            if long {
                app.press("label:More options for Station 12").unwrap();
                app.wait_for("text:Menu 12").unwrap();
            } else {
                app.press("text:Station 12").unwrap();
                app.wait_for("text:Play 12").unwrap();
            }
        }
    }

    #[test]
    fn a_release_cannot_play_the_replacement_channel() {
        press_during(Change::Stable, false, "Play 11");
        press_during(Change::Reorder, false, "No action");
    }

    #[test]
    fn a_hold_cannot_open_the_replacement_channel_menu() {
        press_during(Change::Stable, true, "Menu 11");
        press_during(Change::Program, true, "Menu 11");
        press_during(Change::Reorder, true, "No action");
    }

    #[test]
    fn a_scroll_or_group_preview_cancels_a_recycled_channel_hold() {
        press_during(Change::Scroll, true, "No action");
        press_during(Change::Preview, true, "No action");
    }

    #[test]
    fn a_replaced_source_cancels_a_press_even_when_the_channel_key_is_reused() {
        press_during(Change::ReplaceSource, false, "No action");
    }

    fn probe_group(update: Change, gesture: &str) {
        use crate::test_support::headless::Headless;
        let root =
            nsh_core::element::Root::new::<ChannelListFixture>(move || FixtureProps { update });
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport = nsh_core::Size::new(px(1280.), px(720.));
        let mut app = Headless::start_controlled(config).unwrap();
        // Use two ordinary groups. ALL would enter the current list without preview.
        let row = "id:channel-list-groups >> role:tab[Group 4]";
        app.wait_for(row).unwrap();
        let before = app.screen().id(row).unwrap();
        let marker = format!("Published {update:?}");
        assert!(!app.screen().shows(&marker));
        if gesture == "hold" {
            app.long_press(row).unwrap();
        } else {
            let delta = if gesture == "drag" { -155. } else { 0. };
            app.drag_and_hold(row, nsh_core::geometry::point(px(0.), px(delta)))
                .unwrap();
            app.run_for(Duration::from_millis(200)).unwrap();
        }
        assert!(app.screen().shows(&marker));
        if update == Change::GroupScroll {
            assert!(!app.screen().matches(row).unwrap());
            assert!(
                app.screen()
                    .matches("id:channel-list-groups >> role:tab[Group 68]")
                    .unwrap()
            );
        }
        if gesture != "hold" {
            app.drop_held().unwrap();
        }
        app.settle();
        let seen = app
            .screen()
            .texts()
            .into_iter()
            .find(|t| t.starts_with("Preview ") || t.starts_with("Options ") || *t == "No action")
            .unwrap()
            .to_owned();
        eprintln!(
            "PROBE {update:?} gesture={gesture} pressed=4 old={before:?} current={:?} outcome={seen}",
            app.screen().id(row).ok()
        );
        let expected = match (update, gesture) {
            (Change::Group, "hold") => "Options 4",
            (Change::Group, "tap") => "Preview 4",
            _ => "No action",
        };
        assert_eq!(seen, expected);
        if update == Change::GroupSource {
            app.press(row).unwrap();
            app.wait_for("text:Preview 4").unwrap();
        }
    }
    #[test]
    fn list_reuse_group_controls() {
        probe_group(Change::Group, "tap");
        probe_group(Change::Group, "hold");
        probe_group(Change::Group, "drag");
    }
    #[test]
    fn list_reuse_group_filter_release() {
        probe_group(Change::Filter, "tap");
    }
    #[test]
    fn list_reuse_group_filter_hold() {
        probe_group(Change::Filter, "hold");
    }
    #[test]
    fn list_reuse_group_scroll_release() {
        probe_group(Change::GroupScroll, "tap");
    }
    #[test]
    fn list_reuse_group_scroll_hold() {
        probe_group(Change::GroupScroll, "hold");
    }
    #[test]
    fn list_reuse_group_same_position_replacement() {
        probe_group(Change::GroupReplacement, "hold");
    }
    #[test]
    fn list_reuse_group_source_replaced_on_hold() {
        probe_group(Change::GroupSource, "hold");
    }
    #[test]
    fn list_reuse_group_source_replaced_on_release() {
        probe_group(Change::GroupSource, "tap");
    }
}
