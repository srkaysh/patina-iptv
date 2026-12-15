//! Root wiring for [`ChannelsListStore`].

use std::rc::Rc;
use std::time::Duration;

use iptv_nav::Action;
use iptv_presentation::channel_list::{ChannelList, ListMode, ListPane};
use iptv_presentation::lists::{ChannelList as Rows, FAVORITES, RECENT, VisibleEntries};
use nsh_core::prelude::*;

use crate::stores::channels_list::{
    ChannelRowFact, ChannelsListHooks, ChannelsListPort, ChannelsListStore, EntryTarget,
    PreviewInfoFact,
};
use crate::stores::window::WindowSet;
use crate::{ViewMode, clock};

struct LiveChannelsListPort {
    ui: nsh_core::prelude::Owner,
}

impl LiveChannelsListPort {
    fn channel_at(&self, row: usize) -> Option<usize> {
        crate::root::guide::list_channel(self.ui, row)
    }

    fn protect_history(&self) -> bool {
        self.current_entry() == RECENT && crate::root::sports_watch::history_scores_hidden(self.ui)
    }

    fn channel_label(&self, name: &str, number: Option<u32>, protect_playback: bool) -> String {
        if self.protect_history()
            && let Some(label) = crate::kit::sports_words::history_channel_label(name, || number)
        {
            return label;
        }
        crate::kit::listing_labels::channel_with_score_privacy(name, number, protect_playback)
    }
}

impl ChannelsListPort for LiveChannelsListPort {
    fn browse_mode_is_preview(&self) -> bool {
        crate::wiring::settings::choice(iptv_settings::keys::GUIDE_LIST_BROWSE_MODE) == "preview"
    }

    fn window_is_compact(&self) -> bool {
        crate::wiring::device::window_class() == crate::kit::layout::Class::Compact
    }

    fn show_channel_logos(&self) -> bool {
        crate::root::guide::show_channel_logos(self.ui)
    }

    fn group_rest_delay(&self) -> Duration {
        crate::guide::lists::GROUP_REST
    }

    fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>) {
        drop(set_timeout(duration, on_fire));
    }

    fn visible_entries(&self) -> VisibleEntries {
        crate::guide::lists::visible_entries(self.ui)
    }

    fn entry_row(&self, entry: usize) -> (EntryTarget, String) {
        use iptv_presentation::lists::ListId;
        crate::root::shared::data_version(self.ui);
        let runtime = crate::wiring::runtime_owner::runtime();
        let schedule = runtime.schedule();
        let group_key = match ListId::of(entry, &*schedule) {
            ListId::Group(key) => Some(key),
            _ => None,
        };
        let source = if crate::wiring::data::combined::active(&runtime) {
            group_key.as_deref().and_then(|key| {
                key.strip_prefix("playlist:")
                    .and_then(|id| id.parse().ok())
                    .map(iptv_library::SourceId)
                    .or_else(|| {
                        crate::wiring::data::combined::owner(&runtime, key)
                            .map(|(source, _)| source)
                    })
            })
        } else {
            crate::root::shared::library_shown(self.ui)
        };
        let target = EntryTarget {
            entry,
            group_key,
            source: source.map(|id| (id.0, runtime.playlist_incarnation(id))),
        };
        (
            target,
            crate::guide::lists::browser_entry_name(entry, &*schedule),
        )
    }

    fn list_name(&self) -> String {
        crate::guide::lists::list_name(self.ui)
    }

    fn list_len(&self) -> usize {
        crate::root::guide::list_len(self.ui)
    }

    fn empty_text(&self) -> String {
        let list = crate::root::guide::list_rc(self.ui);
        match (list.is_empty(), list.entry()) {
            (false, _) => String::new(),
            (true, FAVORITES) => crate::guide::missing_favorites::empty_list_text()
                .unwrap_or_else(|| crate::kit::i18n::tr("No favorites yet").to_owned()),
            (true, _) => crate::kit::i18n::tr("No channels here").to_owned(),
        }
    }

    fn current_entry(&self) -> usize {
        crate::root::guide::list_entry(self.ui)
    }

    fn current_list_untracked(&self) -> Rc<Rows> {
        crate::root::guide::list_rc_untracked(self.ui)
    }

    fn channel_target(&self, row: usize) -> Option<iptv_core::live::ChannelTarget> {
        crate::root::shared::data_version(self.ui);
        let ch = self.channel_at(row)?;
        iptv_guide::combined::capture_live(&*crate::wiring::runtime_owner::schedule(), ch)
    }

    fn channel_row(&self, row: usize) -> Option<ChannelRowFact> {
        crate::root::shared::data_version(self.ui);
        let ch = self.channel_at(row)?;
        let s = crate::wiring::runtime_owner::schedule();
        let now = crate::root::guide::focus_now(self.ui);
        let playing = if crate::root::player::playing(self.ui) == Some(ch) {
            "  ▶"
        } else {
            ""
        };
        let p = s.program_at(ch, now);
        let channel_name = s.channel_name(ch);
        let protect = crate::root::sports_watch::protects_playback_labels(self.ui);
        let number = crate::guide::lists::shown_number(self.ui, ch);
        let heading = self.channel_label(&channel_name, number, protect);
        Some(ChannelRowFact {
            heading: format!("{heading}{playing}"),
            detail: format!(
                "{}  {}",
                clock(p.start),
                crate::guide::listing_labels::listing_with_score_privacy(
                    s.listing(ch, p),
                    protect || self.protect_history(),
                )
            ),
            channel_name: self.channel_label(&channel_name, None, protect),
        })
    }

    fn channel_logo(&self, row: usize) -> String {
        crate::root::guide::channel_logo(self.ui, self.channel_at(row))
    }

    fn preview_info(&self, row: usize) -> Option<PreviewInfoFact> {
        crate::root::shared::data_version(self.ui);
        let ch = crate::root::guide::list_channel(self.ui, row)?;
        let s = crate::wiring::runtime_owner::schedule();
        let now = crate::root::guide::focus_now(self.ui);
        let p = s.program_at(ch, now);
        let protect = crate::root::sports_watch::protects_playback_labels(self.ui);
        let number = crate::guide::lists::shown_number(self.ui, ch);
        Some(PreviewInfoFact {
            channel_line: self.channel_label(&s.channel_name(ch), number, protect),
            title: crate::guide::listing_labels::listing_with_score_privacy(
                s.listing(ch, p),
                protect || self.protect_history(),
            ),
            times: format!("{}–{}", clock(p.start), clock(p.end)),
        })
    }
}

fn store(owner: Owner) -> Option<ChannelsListStore> {
    owner.run(WindowSet::lookup).channels_list()
}

/// Creates a window's [`ChannelsListStore`] with its live port and hooks.
pub(crate) fn build_channels_list_store(
    ui: nsh_core::prelude::Owner,
    chrome: crate::stores::chrome::ChromeStore,
) -> ChannelsListStore {
    let hooks = ChannelsListHooks {
        is_fullscreen: Rc::new(move || crate::root::chrome::mode(ui) == ViewMode::Fullscreen),
        is_accessibility_hidden: Rc::new(move || {
            crate::kit::overlay::Overlay::ChannelList.accessibility_hidden(ui)
        }),
        hide_panels: Rc::new(move || {
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
        }),
        pick_from: Rc::new(move || crate::playback::multiview::pick_from(ui)),
        playing_channel: Rc::new(move || crate::root::player::playing_untracked(ui)),
        is_picking_multiview: Rc::new(move || crate::playback::multiview::picking(ui)),
        on_list_closed: Rc::new(move || crate::playback::multiview::list_closed(ui)),
        on_multiview_picked: Rc::new(move |channel| {
            crate::playback::multiview::picked(ui, channel)
        }),
        preview_group: Rc::new(move |entry| crate::guide::lists::preview(ui, entry)),
        play_channel: Rc::new(move |channel| {
            crate::guide::lists::show_channel(ui, channel);
            crate::playback::browse_playback::select(ui, channel);
        }),
        zap: Rc::new(move |by| crate::playback::player_keys::zap(ui, by)),
        toggle_pause: Rc::new(move || {
            crate::root::player::command(ui, crate::root::player::PlayerCommand::TogglePaused)
        }),
        has_group_options: Rc::new(move |entry| {
            crate::wiring::navigation::has_group_options(ui, entry)
        }),
        open_group_options: Rc::new(move |entry| {
            crate::wiring::navigation::open_group_options(ui, entry);
        }),
        open_channel_menu: Rc::new(move |channel| {
            crate::root::player::command(ui, crate::root::player::PlayerCommand::CancelPendingZap);
            crate::playback::browse_playback::hold(ui);
            crate::wiring::navigation::open_channel_menu(ui, channel);
        }),
        on_drag: Rc::new(move || crate::playback::browse_playback::dragged(ui)),
    };
    let store = ChannelsListStore::new(LiveChannelsListPort { ui }, hooks);
    effect(move || {
        let fullscreen = chrome.mode() == ViewMode::Fullscreen;
        untracked(|| store.on_fullscreen_changed(fullscreen));
    });
    effect(move || {
        store.on_visible_entries_changed();
    });
    store
}

pub(crate) fn is_open(owner: Owner) -> bool {
    store(owner).is_some_and(ChannelsListStore::is_open)
}

pub(crate) fn is_open_untracked(owner: Owner) -> bool {
    store(owner).is_some_and(ChannelsListStore::is_open_untracked)
}

pub(crate) fn state(owner: Owner) -> Option<ChannelList> {
    store(owner).and_then(ChannelsListStore::state)
}

pub(crate) fn state_untracked(owner: Owner) -> Option<ChannelList> {
    store(owner).and_then(ChannelsListStore::state_untracked)
}

pub(crate) fn set_state(owner: Owner, state: Option<ChannelList>) {
    if let Some(s) = store(owner) {
        s.set_state(state);
    }
}

pub(crate) fn pane(owner: Owner) -> Option<ListPane> {
    store(owner).and_then(|s| s.state().map(|c| c.pane))
}

pub(crate) fn preview_rect(owner: Owner, width: f32, _height: f32) -> Option<(f32, f32, f32, f32)> {
    store(owner).and_then(|s| s.preview_rect(width, crate::kit::scale::now))
}

pub(crate) fn open(owner: Owner, mode: ListMode) {
    if let Some(s) = store(owner) {
        s.open(mode);
    }
}

pub(crate) fn close(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close();
    }
}

pub(crate) fn key(owner: Owner, action: Action) {
    if let Some(s) = store(owner) {
        s.key(action);
    }
}

pub(crate) fn back(owner: Owner) {
    if let Some(s) = store(owner) {
        s.back();
    }
}

pub(crate) fn follow(owner: Owner, channel: usize, list: &Rows) {
    if let Some(s) = store(owner) {
        s.follow(channel, list);
    }
}
