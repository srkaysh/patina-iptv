//! Cross-feature root coordinator for per-window search screens.

use crate::kit::tune_ticket::{TuneGroup, TuneIntent};
use std::rc::Rc;

use iptv_nav::Action;
use iptv_presentation::search::SearchAction;
use nsh_core::prelude::*;

use crate::stores::ports::BoxFuture;
use crate::stores::search::{SearchHooks, SearchStore};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<SearchStore> {
    owner.run(WindowSet::lookup).search()
}

pub(crate) fn open(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open();
    }
}

pub(crate) fn open_sports(owner: Owner) {
    if let Some(store) = store(owner) {
        store.open_sports();
    }
}

pub(crate) fn refresh_sports(ui: Owner) {
    if let Some(store) = store(ui) {
        store.search_again();
    }
}

pub(crate) fn return_from_sports(ui: Owner) {
    if let Some(store) = store(ui) {
        store.on_left_sports();
    }
}

pub(crate) fn open_to_pick(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open_to_pick();
    }
}

pub(crate) fn picking(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.picking())
}

pub(crate) fn close(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close();
    }
}

pub(crate) fn clear_history(owner: Owner) {
    if let Some(s) = store(owner) {
        s.clear_history();
    }
}

pub(crate) fn load_saved_history(owner: Owner) {
    if let Some(s) = store(owner) {
        s.load_saved_history();
    }
}

pub(crate) fn refresh_saved_history(owner: Owner) -> BoxFuture<()> {
    match store(owner) {
        Some(s) => s.refresh_saved_history(),
        None => Box::pin(async {}),
    }
}

pub(crate) fn is_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_open())
}

pub(crate) fn key(owner: Owner, action: Action) {
    if let Some(s) = store(owner) {
        s.key(action);
    }
}

pub(crate) fn apply(owner: Owner, action: SearchAction) {
    if let Some(s) = store(owner) {
        s.apply(action);
    }
}

pub(crate) fn hooks(ui: nsh_core::prelude::Owner) -> SearchHooks {
    SearchHooks {
        data_version: Rc::new(move || crate::root::shared::data_version(ui)),
        show_history: Rc::new(move || {
            crate::wiring::settings::flag(iptv_settings::keys::SEARCH_SHOW_HISTORY)
        }),
        channel_numbers_shown: Rc::new(move || crate::guide::lists::numbers_shown(ui)),
        favorites: Rc::new(move || crate::root::shared::favorites(ui)),
        playing_channel: Rc::new(move || crate::root::player::playing(ui)),
        now_minute: Rc::new(crate::wiring::schedule_clock::now_minute),
        return_to_browse: Rc::new(move || {
            if crate::root::chrome::mode_untracked(ui) == crate::ViewMode::Fullscreen {
                crate::root::chrome::apply(
                    ui,
                    crate::root::chrome::ChromeCommand::ApplyMode(
                        crate::kit::mode::Action::ReturnToBrowse,
                    ),
                );
            }
        }),
        multiview_list_closed: Rc::new(move || {
            crate::playback::multiview::list_closed(ui);
        }),
        multiview_picked: Rc::new(move |channel| crate::playback::multiview::picked(ui, channel)),
        watch: Rc::new(move |channel, playback| {
            if let crate::Playback::CatchUp { .. } = playback {
                if let Some(search) = store(ui) {
                    let ticket = search.replay_ticket();
                    super::live_tune::tune_scoped(
                        ui,
                        channel,
                        playback,
                        move || ticket.upgrade().is_some(),
                        move |admitted| {
                            search.replay_admitted();
                            crate::guide::lists::tap(
                                ui,
                                admitted,
                                crate::root::guide::focus_now(ui),
                            );
                            crate::root::panels::present_started(
                                ui,
                                crate::root::panels::Started::Watch,
                            );
                        },
                    );
                }
                return;
            }
            let now = crate::root::guide::focus_now(ui);
            let started = crate::root::live_tune::enter_after(
                ui,
                TuneIntent::Channel {
                    channel,
                    playback,
                    group: TuneGroup::Current,
                },
                || {
                    crate::guide::lists::tap(ui, channel, now);
                    true
                },
            );
            if started {
                crate::root::panels::present_started(ui, crate::root::panels::Started::Watch);
            }
        }),
        sports_offered: Rc::new(move || crate::root::sports::search_offered(ui)),
        sports_matches: Rc::new(move |query| crate::root::sports::search_matches(ui, query)),
        open_sports_event: Rc::new(move |event| crate::root::sports::open_event(ui, event)),
        open_description: Rc::new(move |origin| {
            crate::root::menu::open_description(ui, origin);
        }),
    }
}
