//! Per-window guide state store and read-only guide facts.
//!
//! Owns the window's guide focus, channel list snapshot, visible row range,
//! browse-playback state machine, autoplay hold, timeline pan anchor, and
//! deferred group-preview tracking. Secondary desktop player windows build
//! an independent [`GuideStore`] seeded from the main window's current focus
//! and list snapshot via [`GuideStore::new_secondary`].

use std::collections::HashMap;
use std::rc::Rc;

use iptv_core::guide::{Program, Schedule};
use iptv_presentation::browse::{Columns, Outcome, RailItem};
use iptv_presentation::browse_playback::{
    BrowsePlayback, Effect as BrowseEffect, PanAnchor, Policy as BrowsePolicy,
    Target as BrowseTarget,
};
use iptv_presentation::guide::{Focus, Move, Pane, home_window, page_row};
use iptv_presentation::lists::{ChannelList, ListId, ListView, Opening, VisibleEntries};
use iptv_presentation::organization::Scope as OrganizationScope;
use nsh_core::prelude::*;

use crate::kit::guide_appearance::NowLine;

/// Read-only projection of one window's guide state.
#[derive(Clone)]
pub(crate) struct GuideFacts {
    list: Signal<Rc<ChannelList>>,
    pub(crate) game_guide: Option<Rc<GameGuide>>,
}

impl GuideFacts {
    /// The displayed channel number for `channel` in the current list.
    pub(crate) fn channel_number(self, channel: usize, catalog: &dyn Schedule) -> u32 {
        self.list.with(|l| l.number_of(channel, catalog))
    }
}

/// Typed focus navigation step applied to [`GuideStore::step_focus`].
pub(crate) enum FocusStep {
    Navigate(Move),
    Ok,
    Back,
    OpenRail(Option<RailItem>),
    TapEntry(usize),
    PreviewList(usize),
    TapRail(usize),
}

/// Typed state transitions for [`GuideStore`].
pub(crate) enum GuideCommand {
    Tick {
        now: i32,
        view: ListView,
    },
    Tap {
        row: usize,
        minute: i32,
        view: ListView,
    },
    ShowChannel {
        row: usize,
        view: ListView,
    },
    SelectGroup(usize),
    OpenGroups,
    CloseColumns {
        clear_hint: bool,
    },
    ClearHint,
    ToggleGroups(ListView),
    StepTime {
        minutes: i32,
        view: ListView,
    },
    JumpToNow,
    PanTo {
        window: i32,
        view: ListView,
    },
    RestorePlace {
        channel: usize,
        cursor: i32,
        window: i32,
    },
    AdoptRows {
        first: usize,
        last: usize,
    },
    Page {
        delta: isize,
    },
    SetVisibleSpan {
        span: i32,
        view: ListView,
    },
    RetainRail(Vec<RailItem>),
    DropPreviewFocus(ListView),
    #[cfg(feature = "test-support")]
    FocusGuideTop,
    ReplaceList {
        list: Rc<ChannelList>,
        game_guide: Option<Rc<GameGuide>>,
        entry: usize,
        owed: bool,
        keep_scroll: bool,
        row: Option<usize>,
        view: ListView,
    },
    RestoreCatalog {
        list: Rc<ChannelList>,
        focus: Focus,
        default_row: bool,
        opening: Opening,
    },
    ForgoPreview,
    /// The viewer picked a row (or one was picked for them): it is followed
    /// from here, and the startup list is decided.
    ClaimRow,
    SetVisibleRows(Option<(usize, usize)>),
    ClampVisibleRows,
    ResetBrowsePlayback,
    HoldAutoplay(Option<String>),
    ClearAutoplayHold,
    BrowseFocus {
        target: Option<BrowseTarget>,
        policy: BrowsePolicy,
        now_ms: u64,
        playing_live_key: Option<String>,
    },
    BrowseDragged,
    BrowseActivity(u64),
    BrowseSelect(u64),
    BrowsePlaying {
        key: String,
        now_ms: u64,
    },
    SetBrowsePlayback(BrowsePlayback),
    SetPanAnchor(Option<PanAnchor>),
}

/// Cross-owner hooks for [`GuideStore`] views.
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct GuideHooks {
    pub(crate) rail_items: Rc<dyn Fn() -> Vec<RailItem>>,
    pub(crate) tap_rail: Rc<dyn Fn(usize)>,
    pub(crate) guide_header: Rc<dyn Fn() -> crate::kit::layout::GuideHeader>,
    pub(crate) surface_bg: Rc<dyn Fn(u32) -> Rgba>,
    pub(crate) overlay_alpha_setting: Rc<dyn Fn() -> u8>,
    pub(crate) guide_chrome_pointer_events: Rc<dyn Fn() -> PointerEvents>,
    pub(crate) columns_shown: Rc<dyn Fn() -> bool>,
    pub(crate) visible_entries: Rc<dyn Fn() -> VisibleEntries>,
    pub(crate) activate_entry: Rc<dyn Fn(usize)>,
    pub(crate) tap_entry: Rc<dyn Fn(usize)>,
    pub(crate) open_group_options: Rc<dyn Fn(usize)>,
    pub(crate) backdrop_clear: Rc<dyn Fn() -> bool>,
    pub(crate) player_rect: Rc<dyn Fn() -> (f32, f32, f32, f32)>,
    pub(crate) video_under_page: bool,
    pub(crate) has_active_playback: Rc<dyn Fn() -> bool>,
    pub(crate) mode: Rc<dyn Fn() -> crate::ViewMode>,
    pub(crate) enter_fullscreen: Rc<dyn Fn()>,
    pub(crate) show_playing_panel: Rc<dyn Fn()>,
    pub(crate) now_ms: Rc<dyn Fn() -> u64>,
    pub(crate) guide_data: Rc<dyn Fn() -> u64>,
    pub(crate) game_guide_includes: Rc<dyn Fn(usize, Program) -> bool>,
    pub(crate) guide_pages: Rc<dyn Fn() -> u64>,
    pub(crate) data_version: Rc<dyn Fn() -> u64>,
    pub(crate) library_version: Rc<dyn Fn() -> u64>,
    pub(crate) single_playlist_name: Rc<dyn Fn() -> Option<String>>,
    pub(crate) catalog: Rc<dyn Fn() -> Rc<dyn Schedule>>,
    pub(crate) channel_label: Rc<dyn Fn(String) -> String>,
    pub(crate) list_view: Rc<dyn Fn() -> ListView>,
    pub(crate) favorites_contains: Rc<dyn Fn(usize) -> bool>,
    pub(crate) remove_favorite: Rc<dyn Fn(&str)>,
    pub(crate) inline_order_open: Rc<dyn Fn() -> bool>,
    pub(crate) guide_order_open: Rc<dyn Fn() -> bool>,
    pub(crate) open_menu: Rc<dyn Fn()>,
    pub(crate) key_stats: Rc<dyn Fn() -> crate::Stats>,
    pub(crate) open_groups: Rc<dyn Fn()>,
    pub(crate) open_rail: Rc<dyn Fn()>,
    pub(crate) show_channel_logos: Rc<dyn Fn() -> bool>,
    pub(crate) show_channel_numbers: Rc<dyn Fn() -> bool>,
    pub(crate) now_line: Rc<dyn Fn() -> NowLine>,
    pub(crate) font_factor: Rc<dyn Fn() -> f32>,
    pub(crate) playing_channel: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) recording_badge: Rc<dyn Fn(usize, Program) -> &'static str>,
    pub(crate) in_archive: Rc<dyn Fn(usize, Program, i32) -> bool>,
    pub(crate) forgo_preview: Rc<dyn Fn()>,
    pub(crate) settle_list: Rc<dyn Fn()>,
    pub(crate) watch_focused: Rc<dyn Fn()>,
    pub(crate) open_timeline_context: Rc<dyn Fn()>,
    pub(crate) open_menu_at: Rc<dyn Fn(usize)>,
    pub(crate) draft_playlist: Rc<dyn Fn(usize) -> Option<String>>,
    pub(crate) drag_callbacks: Rc<dyn Fn() -> crate::kit::reorder_drag::DragCallbacks>,
    pub(crate) guide_order_scope: Rc<dyn Fn() -> Option<(OrganizationScope, ListId)>>,
    pub(crate) guide_order_keys: Rc<dyn Fn(&OrganizationScope, &ListId) -> HashMap<String, usize>>,
    pub(crate) invalidate_changed_guide_order: Rc<dyn Fn(&HashMap<String, usize>)>,
    pub(crate) guide_order: Rc<dyn Fn(&HashMap<String, usize>) -> Option<Vec<usize>>>,
    pub(crate) guide_order_focus: Rc<dyn Fn() -> Option<(usize, bool)>>,
    pub(crate) browse_dragged: Rc<dyn Fn()>,
    pub(crate) browse_activity: Rc<dyn Fn()>,
    pub(crate) want_page: Rc<dyn Fn(i32)>,
    pub(crate) list_name: Rc<dyn Fn() -> String>,
    pub(crate) pointer_input: Rc<dyn Fn()>,
    pub(crate) focused_channel_untracked: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) missing_favorites_banner:
        Rc<dyn Fn() -> Option<Vec<(iptv_library::SourceId, String)>>>,
    pub(crate) missing_favorites_summary: Rc<dyn Fn(&[(iptv_library::SourceId, String)]) -> String>,
    pub(crate) missing_favorites_empty: Rc<dyn Fn() -> bool>,
    pub(crate) missing_favorites_empty_text: Rc<dyn Fn() -> String>,
    pub(crate) missing_favorites_confirm_removal: Rc<dyn Fn()>,
    pub(crate) missing_favorites_dismiss: Rc<dyn Fn()>,
    pub(crate) empty_group_settings_available: Rc<dyn Fn() -> bool>,
    pub(crate) open_empty_group_settings: Rc<dyn Fn()>,
    pub(crate) is_tui_mode: bool,
}

#[cfg(test)]
impl Default for GuideHooks {
    fn default() -> Self {
        Self {
            rail_items: Rc::new(Vec::new),
            tap_rail: Rc::new(|_| {}),
            guide_header: Rc::new(|| crate::kit::layout::GuideHeader::of(960.0, 540.0, 1.0, 1.0)),
            surface_bg: Rc::new(rgb),
            overlay_alpha_setting: Rc::new(|| 0xFF),
            guide_chrome_pointer_events: Rc::new(|| PointerEvents::Auto),
            columns_shown: Rc::new(|| false),
            visible_entries: Rc::new(|| VisibleEntries::all(0)),
            activate_entry: Rc::new(|_| {}),
            tap_entry: Rc::new(|_| {}),
            open_group_options: Rc::new(|_| {}),
            backdrop_clear: Rc::new(|| false),
            player_rect: Rc::new(|| (0.0, 0.0, 0.0, 0.0)),
            video_under_page: false,
            has_active_playback: Rc::new(|| false),
            mode: Rc::new(|| crate::ViewMode::Guide),
            enter_fullscreen: Rc::new(|| {}),
            show_playing_panel: Rc::new(|| {}),
            now_ms: Rc::new(|| 0),
            guide_data: Rc::new(|| 0),
            game_guide_includes: Rc::new(|_, _| true),
            guide_pages: Rc::new(|| 0),
            data_version: Rc::new(|| 0),
            library_version: Rc::new(|| 0),
            single_playlist_name: Rc::new(|| None),
            catalog: Rc::new(|| Rc::new(iptv_core::guide::SyntheticSchedule)),
            channel_label: Rc::new(|name| name),
            list_view: Rc::new(|| {
                ListView::new(
                    Rc::new(iptv_core::guide::SyntheticSchedule),
                    Rc::new(ChannelList::new(0, Vec::new())),
                )
            }),
            favorites_contains: Rc::new(|_| false),
            remove_favorite: Rc::new(|_| {}),
            inline_order_open: Rc::new(|| false),
            guide_order_open: Rc::new(|| false),
            open_menu: Rc::new(|| {}),
            key_stats: Rc::new(crate::Stats::default),
            open_groups: Rc::new(|| {}),
            open_rail: Rc::new(|| {}),
            show_channel_logos: Rc::new(|| false),
            show_channel_numbers: Rc::new(|| false),
            now_line: Rc::new(|| NowLine::Grid),
            font_factor: Rc::new(|| 1.0),
            playing_channel: Rc::new(|| None),
            recording_badge: Rc::new(|_, _| ""),
            in_archive: Rc::new(|_, _, _| false),
            forgo_preview: Rc::new(|| {}),
            settle_list: Rc::new(|| {}),
            watch_focused: Rc::new(|| {}),
            open_timeline_context: Rc::new(|| {}),
            open_menu_at: Rc::new(|_| {}),
            draft_playlist: Rc::new(|_| None),
            drag_callbacks: Rc::new(|| crate::kit::reorder_drag::DragCallbacks {
                can_grab: Rc::new(|| false),
                guide_closed: Rc::new(|| false),
                contents_hidden: Rc::new(|| false),
                rows_len: Rc::new(|| 0),
                start: Rc::new(|_| None),
                move_to: Rc::new(|_, _| {}),
                finish: Rc::new(|_, _, _| {}),
            }),
            guide_order_scope: Rc::new(|| None),
            guide_order_keys: Rc::new(|_, _| HashMap::new()),
            invalidate_changed_guide_order: Rc::new(|_| {}),
            guide_order: Rc::new(|_| None),
            guide_order_focus: Rc::new(|| None),
            browse_dragged: Rc::new(|| {}),
            browse_activity: Rc::new(|| {}),
            want_page: Rc::new(|_| {}),
            list_name: Rc::new(String::new),
            pointer_input: Rc::new(|| {}),
            focused_channel_untracked: Rc::new(|| None),
            missing_favorites_banner: Rc::new(|| None),
            missing_favorites_summary: Rc::new(|_| String::new()),
            missing_favorites_empty: Rc::new(|| false),
            missing_favorites_empty_text: Rc::new(String::new),
            missing_favorites_confirm_removal: Rc::new(|| {}),
            missing_favorites_dismiss: Rc::new(|| {}),
            empty_group_settings_available: Rc::new(|| false),
            open_empty_group_settings: Rc::new(|| {}),
            is_tui_mode: false,
        }
    }
}

/// A game and the sports listings available at its guide time.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct GameGuide {
    pub event: iptv_core::sports::Event,
    pub title: String,
    pub at: i64,
    pub notice: Option<String>,
    pub options: Vec<iptv_core::sports::WatchOption>,
}

/// Per-window guide state.
#[derive(Clone, Copy)]
pub(crate) struct GuideStore {
    focus: Signal<Focus>,
    navigation_revision: Signal<u64>,
    browse_playback: Signal<BrowsePlayback>,
    autoplay_held: Signal<Option<Option<String>>>,
    pan_anchor: Signal<Option<PanAnchor>>,
    default_row: Stored<bool>,
    /// The startup list (**The guide opens on**), until decided.
    opening: Stored<Opening>,
    preview_wait: Stored<u64>,
    list: Signal<Rc<ChannelList>>,
    scroll_list_revision: Signal<u64>,
    visible_rows: Signal<Option<(usize, usize)>>,
    hooks: Stored<Rc<GuideHooks>>,
    game_guide: Signal<Option<Rc<GameGuide>>>,
}

impl GuideStore {
    pub(crate) fn new(initial_list: Rc<ChannelList>, hooks: GuideHooks) -> Self {
        Self {
            focus: signal(Focus::default()),
            navigation_revision: signal(0),
            browse_playback: signal(BrowsePlayback::default()),
            autoplay_held: signal(None),
            pan_anchor: signal(None),
            default_row: stored(false),
            opening: stored(Opening::Pending),
            preview_wait: stored(0),
            list: signal(initial_list),
            scroll_list_revision: signal(0),
            visible_rows: signal(None),
            hooks: stored(Rc::new(hooks)),
            game_guide: signal(None),
        }
    }

    /// Seeds a secondary player window's guide from the main window's current
    /// focus (snapped to `now`) and channel list snapshot.
    pub(crate) fn new_secondary(parent: Self, hooks: GuideHooks) -> Self {
        let mut focus = parent.focus.get_untracked();
        focus.cursor = focus.now;
        focus.window = home_window(focus.now);
        let list = parent.list.get_untracked();
        if focus.pending_preview(list.entry()).is_some() {
            focus.group = list.entry();
        }
        Self {
            focus: signal(focus),
            navigation_revision: signal(0),
            browse_playback: signal(BrowsePlayback::default()),
            autoplay_held: signal(None),
            pan_anchor: signal(None),
            default_row: stored(false),
            // The main window's guide opened already.
            opening: stored(Opening::Settled),
            preview_wait: stored(0),
            list: signal(list),
            scroll_list_revision: signal(0),
            visible_rows: signal(None),
            hooks: stored(Rc::new(hooks)),
            game_guide: signal(None),
        }
    }

    pub(crate) fn hooks(self) -> Rc<GuideHooks> {
        self.hooks.with(|h| Rc::clone(h))
    }

    pub(crate) fn facts(&self) -> GuideFacts {
        GuideFacts {
            list: self.list,
            game_guide: self.game_guide.get(),
        }
    }

    pub(crate) fn focus(&self) -> Focus {
        self.focus.get()
    }

    pub(crate) fn focus_untracked(&self) -> Focus {
        self.focus.get_untracked()
    }

    /// Explicit navigation can keep the same focus window during a wheel pan.
    pub(crate) fn navigation_revision(&self) -> u64 {
        self.navigation_revision.get()
    }

    fn note_navigation(&self) {
        self.navigation_revision
            .update(|revision| *revision = revision.wrapping_add(1));
    }

    pub(crate) fn focus_now(&self) -> i32 {
        self.focus.with(|f| f.now)
    }

    pub(crate) fn focus_now_untracked(&self) -> i32 {
        self.focus.with_untracked(|f| f.now)
    }

    pub(crate) fn focus_channel(&self) -> usize {
        self.focus.with(|f| f.channel)
    }

    pub(crate) fn focus_channel_untracked(&self) -> usize {
        self.focus.with_untracked(|f| f.channel)
    }

    pub(crate) fn focus_pane(&self) -> Pane {
        self.focus.with(|f| f.pane)
    }

    pub(crate) fn list_rc(&self) -> Rc<ChannelList> {
        self.list.get()
    }

    /// Changes when the viewport should reveal the focused row after a list swap.
    pub(crate) fn scroll_list_revision(&self) -> u64 {
        self.scroll_list_revision.get()
    }

    pub(crate) fn list_len(&self) -> usize {
        self.list.with(|l| l.len())
    }

    pub(crate) fn list_entry(&self) -> usize {
        self.list.with(|l| l.entry())
    }

    pub(crate) fn list_entry_untracked(&self) -> usize {
        self.list.with_untracked(|l| l.entry())
    }

    pub(crate) fn list_channel(&self, row: usize) -> Option<usize> {
        self.list.with(|l| l.channel(row))
    }

    pub(crate) fn list_channel_untracked(&self, row: usize) -> Option<usize> {
        self.list.with_untracked(|l| l.channel(row))
    }

    pub(crate) fn visible_rows(&self) -> Option<(usize, usize)> {
        self.visible_rows.get()
    }

    pub(crate) fn visible_rows_untracked(&self) -> Option<(usize, usize)> {
        self.visible_rows.get_untracked()
    }

    /// Whether the focused row is only the app's default, and how far the
    /// startup list is decided.
    pub(crate) fn defaults(&self) -> (bool, Opening) {
        (self.default_row.with(|d| *d), self.opening.with(|o| *o))
    }

    /// `channel`, resumed at start, decides the startup list. The list it
    /// returns the guide to, when the guide opened on Favorites without it
    /// ([`Opening::resumed_entry`]).
    pub(crate) fn settle_opening(&self, channel: usize) -> Option<usize> {
        let opening = self
            .opening
            .with(|o| std::mem::replace(o, Opening::Settled));
        let listed = self.list.with_untracked(|l| l.row_of(channel).is_some());
        opening.resumed_entry(listed)
    }

    pub(crate) fn bump_preview_wait(&self) -> u64 {
        self.preview_wait.with(|n| {
            *n = n.wrapping_add(1);
            *n
        })
    }

    pub(crate) fn preview_wait_matches(&self, generation: u64) -> bool {
        self.preview_wait.try_with(|n| *n == generation) == Some(true)
    }

    pub(crate) fn browse_playback_untracked(&self) -> BrowsePlayback {
        self.browse_playback.get_untracked()
    }

    pub(crate) fn browse_deadline_untracked(&self) -> Option<u64> {
        self.browse_playback
            .with_untracked(BrowsePlayback::deadline)
    }

    pub(crate) fn autoplay_held(&self) -> Option<Option<String>> {
        self.autoplay_held.get()
    }

    pub(crate) fn pan_anchor(&self) -> Option<PanAnchor> {
        self.pan_anchor.get()
    }

    pub(crate) fn pan_anchor_untracked(&self) -> Option<PanAnchor> {
        self.pan_anchor.get_untracked()
    }

    pub(crate) fn browse_tick(&self, now_ms: u64) -> Option<BrowseEffect> {
        let mut out = None;
        self.browse_playback.update(|b| out = b.tick(now_ms));
        out
    }

    fn game_minute(&self, view: &ListView) -> Option<i32> {
        let guide = self.game_guide.get_untracked()?;
        Some(crate::kit::clock::minute_of(&**view.catalog(), guide.at))
    }

    pub(crate) fn step_focus(&self, cols: &Columns, view: &ListView, step: FocusStep) -> Outcome {
        batch(|| {
            let direction = matches!(step, FocusStep::Navigate(_));
            let mut out = Outcome::None;
            self.focus.update(|f| {
                out = match step {
                    FocusStep::Navigate(Move::Left | Move::Right)
                        if f.pane == Pane::Guide
                            && self.game_guide.with_untracked(Option::is_some) =>
                    {
                        Outcome::None
                    }
                    FocusStep::Navigate(mv) => f.navigate(mv, cols, view),
                    FocusStep::Ok => f.ok(cols, view),
                    FocusStep::Back => f.back(cols, view),
                    FocusStep::OpenRail(destination) => {
                        if let Some(item) = destination {
                            f.open_rail_at(cols, item);
                        } else {
                            f.open_rail(cols);
                        }
                        Outcome::Moved
                    }
                    FocusStep::TapEntry(entry) => f.tap_entry(entry, cols),
                    FocusStep::PreviewList(entry) => {
                        if f.preview_list(entry, cols) {
                            Outcome::Preview
                        } else {
                            Outcome::None
                        }
                    }
                    FocusStep::TapRail(index) => f.tap_rail(index, cols, view),
                };
            });
            if direction && out != Outcome::None {
                self.note_navigation();
            }
            out
        })
    }

    pub(crate) fn focus_preview(&self, has_active_playback: bool) -> bool {
        let mut moved = false;
        self.focus
            .update(|f| moved = f.focus_preview(has_active_playback));
        moved
    }

    pub(crate) fn command(&self, cmd: GuideCommand) {
        match cmd {
            GuideCommand::Tick { now, view } => {
                let kickoff = self.game_minute(&view);
                self.focus.update(|f| {
                    f.tick(now, &view);
                    if let Some(kickoff) = kickoff {
                        f.cursor = kickoff;
                        f.window = home_window(kickoff);
                    }
                });
            }
            GuideCommand::Tap { row, minute, view } => {
                let minute = self.game_minute(&view).unwrap_or(minute);
                self.focus.update(|f| f.tap(row, minute, &view));
            }
            GuideCommand::ShowChannel { row, view } => {
                let kickoff = self.game_minute(&view);
                self.focus.update(|f| {
                    if let Some(kickoff) = kickoff {
                        f.tap(row, kickoff, &view);
                    } else {
                        f.show_channel(row, &view);
                    }
                });
            }
            GuideCommand::SelectGroup(entry) => {
                self.focus.update(|f| f.group = entry);
            }
            GuideCommand::OpenGroups => {
                self.focus.update(Focus::open_groups);
            }
            GuideCommand::CloseColumns { clear_hint } => {
                self.focus.update(|f| {
                    f.close_columns();
                    if clear_hint {
                        f.hint = false;
                    }
                });
            }
            GuideCommand::ClearHint => {
                self.focus.update(|f| f.hint = false);
            }
            GuideCommand::ToggleGroups(view) => {
                self.focus.update(|f| {
                    f.toggle_groups(&view);
                });
            }
            GuideCommand::StepTime { .. }
            | GuideCommand::PanTo { .. }
            | GuideCommand::JumpToNow
                if self.game_guide.with_untracked(Option::is_some) => {}
            GuideCommand::StepTime { minutes, view } => batch(|| {
                self.focus.update(|f| f.step_time(minutes, &view));
                self.note_navigation();
            }),
            GuideCommand::JumpToNow => batch(|| {
                self.focus.update(Focus::jump_to_now);
                self.note_navigation();
            }),
            GuideCommand::PanTo { window, view } => {
                // Keep anchor and focus as two separate writes (matching
                // `Pan::settle` before store extraction) so consecutive pans
                // on one row still transition the browse-playback sync effect.
                let mut next = self.focus.get_untracked();
                next.pan_to(window, &view);
                if self.pan_anchor.with_untracked(Option::is_some) {
                    self.pan_anchor
                        .update(|a| a.iter_mut().for_each(|a| a.panned(&next)));
                }
                self.focus.update(|f| f.pan_to(window, &view));
            }
            GuideCommand::RestorePlace {
                channel,
                cursor,
                window,
            } => {
                self.focus.update(|f| {
                    f.channel = channel;
                    f.cursor = cursor;
                    f.window = window;
                });
            }
            GuideCommand::AdoptRows { first, last } => {
                self.focus.update(|f| f.adopt_rows(first, last));
            }
            GuideCommand::Page { delta } => batch(|| {
                let len = self.list.with_untracked(|l| l.len());
                self.focus.update(|f| {
                    f.channel = page_row(f.channel, len, delta);
                });
                self.note_navigation();
            }),
            GuideCommand::SetVisibleSpan { span, view } => {
                self.focus.update(|f| f.set_visible(span, &view));
            }
            GuideCommand::RetainRail(items) => {
                self.focus.update(|f| f.retain_rail(&items));
            }
            GuideCommand::DropPreviewFocus(view) => {
                self.focus.update(|f| {
                    f.retain_preview(false);
                    f.restore(None, &view);
                });
            }
            #[cfg(feature = "test-support")]
            GuideCommand::FocusGuideTop => {
                self.focus.update(|f| {
                    f.pane = Pane::Guide;
                    f.channel = 0;
                });
            }
            GuideCommand::ReplaceList {
                list,
                game_guide,
                entry,
                owed,
                keep_scroll,
                row,
                view,
            } => batch(|| {
                let changed = self.list.with_untracked(|prev| *prev != list);
                if self.game_guide.with_untracked(|prev| prev != &game_guide) {
                    self.game_guide.set(game_guide);
                }
                self.list.set(list);
                self.focus.update(|f| {
                    f.group = entry;
                    if owed {
                        f.go_to_top();
                    }
                    f.restore(row, &view);
                    if let Some(minute) = self.game_minute(&view) {
                        f.cursor = minute;
                        f.window = home_window(minute);
                        f.close_columns();
                    }
                });
                if changed && !keep_scroll {
                    self.scroll_list_revision.update(|n| *n = n.wrapping_add(1));
                }
            }),
            GuideCommand::RestoreCatalog {
                list,
                focus,
                default_row,
                opening,
            } => {
                // Before the signals: an effect they run may choose a channel.
                self.default_row.with(|d| *d = default_row);
                self.opening.with(|o| *o = opening);
                let changed = self.list.with_untracked(|prev| *prev != list);
                self.list.set(list);
                self.focus.set(focus);
                if changed {
                    self.scroll_list_revision.update(|n| *n = n.wrapping_add(1));
                }
            }
            GuideCommand::ForgoPreview => {
                let shown = self.list.with_untracked(|l| l.entry());
                let owed = self
                    .focus
                    .with_untracked(|f| f.pending_preview(shown).is_some());
                if owed {
                    self.bump_preview_wait();
                    self.focus.update(|f| f.group = shown);
                }
            }
            GuideCommand::ClaimRow => {
                self.default_row.with(|d| *d = false);
                // No row to pick before the first channels arrive.
                if self.list.with_untracked(|l| !l.is_empty()) {
                    self.opening.with(|o| *o = Opening::Settled);
                }
            }

            GuideCommand::SetVisibleRows(rows) => {
                self.visible_rows.set(rows);
            }
            GuideCommand::ClampVisibleRows => {
                let len = self.list.with_untracked(|l| l.len());
                let current = self.visible_rows.get_untracked();
                if let Some((first, last)) = current {
                    if len == 0 {
                        self.visible_rows.set(None);
                    } else if last >= len {
                        let clamped_last = len - 1;
                        let clamped_first = first.min(clamped_last);
                        self.visible_rows.set(Some((clamped_first, clamped_last)));
                    }
                }
            }
            GuideCommand::ResetBrowsePlayback => {
                self.browse_playback.set(BrowsePlayback::default());
            }
            GuideCommand::HoldAutoplay(focused) => {
                self.autoplay_held.set(Some(focused));
                self.browse_playback.set(BrowsePlayback::default());
            }
            GuideCommand::ClearAutoplayHold => {
                self.autoplay_held.set(None);
            }
            GuideCommand::BrowseFocus {
                target,
                policy,
                now_ms,
                playing_live_key,
            } => {
                self.browse_playback.update(|b| {
                    b.focus(target, policy, now_ms);
                    if let Some(key) = playing_live_key {
                        b.playing(&key, now_ms);
                    }
                });
            }
            GuideCommand::BrowseDragged => {
                self.browse_playback.update(BrowsePlayback::dragged);
            }
            GuideCommand::BrowseActivity(now_ms) => {
                self.browse_playback.update(|b| b.activity(now_ms));
            }
            GuideCommand::BrowseSelect(now_ms) => {
                self.browse_playback.update(|b| b.select(now_ms));
            }
            GuideCommand::BrowsePlaying { key, now_ms } => {
                self.browse_playback.update(|b| b.playing(&key, now_ms));
            }
            GuideCommand::SetBrowsePlayback(state) => {
                self.browse_playback.set(state);
            }
            GuideCommand::SetPanAnchor(anchor) => {
                self.pan_anchor.set(anchor);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::guide::SyntheticSchedule;
    use nsh_core::element::create_root;

    fn empty_view() -> ListView {
        ListView::new(
            Rc::new(SyntheticSchedule),
            Rc::new(ChannelList::new(0, Vec::new())),
        )
    }

    #[test]
    fn guide_facts_tracks_channel_numbers() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let schedule = SyntheticSchedule;
            let list = Rc::new(ChannelList::build(
                iptv_presentation::lists::ALL,
                &schedule,
                &[],
                &[],
            ));
            let store = GuideStore::new(list, GuideHooks::default());
            let facts = store.facts();
            assert_eq!(facts.channel_number(0, &schedule), 1);
        });
        owner.dispose();
    }

    /// Input settles the startup list only once the guide has rows to pick:
    /// keys over a guide still empty leave it to open on Favorites.
    #[test]
    fn only_input_over_rows_settles_the_opening() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store) = create_root(|| {
            GuideStore::new(
                Rc::new(ChannelList::new(0, Vec::new())),
                GuideHooks::default(),
            )
        });
        store.command(GuideCommand::ClaimRow);
        assert_eq!(store.defaults().1, Opening::Pending);
        store.command(GuideCommand::RestoreCatalog {
            list: Rc::new(ChannelList::new(0, vec![0, 1])),
            focus: Default::default(),
            default_row: false,
            opening: Opening::Favorites,
        });
        store.command(GuideCommand::ClaimRow);
        assert_eq!(store.defaults().1, Opening::Settled);
        owner.dispose();
    }

    #[test]
    fn guide_facts_tracks_focus_minute_changes() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, (store, minute)) = create_root(|| {
            let store = GuideStore::new(
                Rc::new(ChannelList::new(0, Vec::new())),
                GuideHooks::default(),
            );
            let minute = computed(move || store.focus_now());
            (store, minute)
        });
        assert_eq!(minute.get(), 0);
        store.command(GuideCommand::Tick {
            now: 90,
            view: empty_view(),
        });
        assert_eq!(minute.get(), 90);
        owner.dispose();
    }

    #[test]
    fn secondary_guide_store_isolates_focus_and_snaps_to_now() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let main = GuideStore::new(
                Rc::new(ChannelList::new(0, Vec::new())),
                GuideHooks::default(),
            );
            main.command(GuideCommand::Tick {
                now: 120,
                view: empty_view(),
            });
            main.command(GuideCommand::RestorePlace {
                channel: 0,
                cursor: 300,
                window: 300,
            });
            let secondary = GuideStore::new_secondary(main, GuideHooks::default());
            assert_eq!(secondary.focus_now_untracked(), 120);
            assert_eq!(secondary.focus_untracked().cursor, 120);
            assert_eq!(secondary.focus_untracked().window, home_window(120));

            let main_group = main.focus_untracked().group;
            let other_group = main_group + 1;
            secondary.command(GuideCommand::SelectGroup(other_group));
            assert_eq!(main.focus_untracked().group, main_group);
            assert_eq!(secondary.focus_untracked().group, other_group);
        });
        owner.dispose();
    }

    #[test]
    fn two_consecutive_pans_rearm_browse_playback_via_separate_writes() {
        use iptv_core::guide::Airing;
        use iptv_presentation::browse_playback::{Policy, Surface, Target};
        use std::cell::Cell;

        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let now_ms = Rc::new(Cell::new(1_000u64));
        let (owner, (store, view, key)) = create_root(|| {
            let schedule: Rc<dyn iptv_core::guide::Schedule> = Rc::new(SyntheticSchedule);
            let list = Rc::new(ChannelList::build(
                iptv_presentation::lists::ALL,
                &*schedule,
                &[],
                &[],
            ));
            let view = ListView::new(schedule.clone(), list.clone());
            let store = GuideStore::new(list, GuideHooks::default());
            let policy = Policy {
                autoplay: true,
                delay_ms: 500,
                fullscreen_ms: 0,
                stay: true,
            };
            let key = schedule.channel_key(0).unwrap();

            // Mirror `browse_playback::bind`'s sync effect: target is `None`
            // Hand copy of `playback::browse_playback::bind`'s effect (keep in
            // sync if `browse_playback::bind` changes its pan_anchor/focus read
            // order): tracks `focus` and `pan_anchor` so a non-live focus not
            // held by the current `pan_anchor` clears `target`.
            let effect_view = view.clone();
            let effect_key = key.clone();
            let effect_now = now_ms.clone();
            effect(move || {
                let focus = store.focus();
                let live = focus.program(&effect_view).airing(focus.now) == Airing::Live;
                let target = if !live {
                    let held = store
                        .pan_anchor()
                        .as_ref()
                        .is_some_and(|a| a.holds(&effect_key, &focus));
                    held.then(|| Target {
                        channel: iptv_core::live::ChannelTarget {
                            key: effect_key.clone(),
                            identity: None,
                        },
                        source: None,
                        surface: Surface::Guide,
                    })
                } else {
                    Some(Target {
                        channel: iptv_core::live::ChannelTarget {
                            key: effect_key.clone(),
                            identity: None,
                        },
                        source: None,
                        surface: Surface::Guide,
                    })
                };
                untracked(|| {
                    store.command(GuideCommand::BrowseFocus {
                        target,
                        policy,
                        now_ms: effect_now.get(),
                        playing_live_key: None,
                    });
                });
            });
            (store, view, key)
        });

        // Give the timeline a non-zero visible span (3 hours) so panning
        // advances `focus.cursor` off the live program.
        store.command(GuideCommand::SetVisibleSpan {
            span: 180,
            view: view.clone(),
        });

        // Initial autoplay armed at t = 1_000 -> deadline 1_500.
        assert_eq!(store.browse_deadline_untracked(), Some(1_500));

        // First pan away from live on the same row: focus is still live during
        // the `pan_anchor` write and held during the `focus` write, so the
        // initial deadline stays armed.
        let initial = store.focus_untracked();
        store.command(GuideCommand::SetPanAnchor(Some(PanAnchor::new(
            key, &initial,
        ))));
        now_ms.set(1_200);
        store.command(GuideCommand::PanTo {
            window: initial.window + 180,
            view: view.clone(),
        });
        let after_first = store.focus_untracked();
        assert_ne!(after_first.cursor, initial.cursor);
        assert_eq!(store.browse_deadline_untracked(), Some(1_500));

        // Second consecutive pan on the same row without returning to live:
        // separate `pan_anchor` and `focus` writes briefly leave `holds` false,
        // dropping the old pending preview and re-arming at 2_000 + 500 = 2_500.
        now_ms.set(2_000);
        store.command(GuideCommand::PanTo {
            window: initial.window + 360,
            view,
        });
        assert_ne!(store.focus_untracked().cursor, after_first.cursor);
        assert_eq!(store.browse_deadline_untracked(), Some(2_500));
        owner.dispose();
    }
}
