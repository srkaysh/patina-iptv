//! Root wiring for [`ChooserStore`].

use std::rc::Rc;

use iptv_core::cast::Receiver;
use iptv_presentation::chooser::Kind;
use iptv_runtime::Runtime;
use iptv_runtime::model::SourceId;
use nsh_core::prelude::*;

use crate::playback::picker::Picker;
use crate::shell::ports::LiveTaskPort;
use crate::shell::ports::chooser::LiveChooserPort;
use crate::stores::chooser::{CastAction, CastQuery, ChooserHooks, ChooserStore};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<ChooserStore> {
    owner.run(WindowSet::lookup).chooser()
}

impl Picker {
    pub(crate) fn of(owner: Owner) -> Option<Self> {
        WindowSet::picker(owner)
    }
}

/// Creates a window's [`ChooserStore`] with its live port and hooks.
pub(crate) fn build_chooser_store(ui: nsh_core::prelude::Owner, rt: Rc<Runtime>) -> ChooserStore {
    let hooks = ChooserHooks {
        playing_channel: Rc::new(move || crate::root::player::playing_untracked(ui)),
        play_recent: Rc::new(move |channel| crate::root::live_tune::play_recent(ui, channel)),
        guide_now: Rc::new(move || crate::root::guide::focus_now_untracked(ui)),
        channel_number: Rc::new(move |ch| crate::guide::lists::shown_number(ui, ch)),
        data_version: Rc::new(move || crate::root::shared::data_version(ui)),
        cast_state: Rc::new(move |query| match query {
            CastQuery::IsBusy => crate::root::cast::is_busy(ui),
            CastQuery::DestinationSelected(value) => {
                crate::root::cast::destination_selected(ui, &value)
            }
        }),
        cast_action: Rc::new(move |action| {
            let Some(cast) = crate::root::cast::store(ui) else {
                return;
            };
            use crate::stores::cast::LocalAction;
            match action {
                CastAction::Cancel => cast.local_action(LocalAction::Cancel),
                CastAction::PlayHere => cast.local_action(LocalAction::PlayHere),
                CastAction::Select(receiver) => cast.select(receiver),
                CastAction::Retry => cast.open(),
            }
        }),
        touch_zap: Rc::new(move || crate::root::panels::touch_zap_touched(ui)),
    };
    let scores_hidden = move || crate::root::sports_watch::history_scores_hidden(ui);
    let protect_listing =
        move |key: &str| crate::root::sports_watch::protects_history_listing(ui, key);
    ChooserStore::new(
        LiveChooserPort::new(rt, Rc::new(scores_hidden), Rc::new(protect_listing)),
        LiveTaskPort,
        hooks,
    )
}

pub(crate) fn is_open(owner: Owner, leave: bool) -> bool {
    store(owner).is_some_and(|s| s.is_open(leave))
}

pub(crate) fn is_any_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_any_open())
}

pub(crate) fn is_any_open_untracked(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_any_open_untracked())
}

pub(crate) fn open_kind(owner: Owner) -> Option<Kind> {
    store(owner).and_then(|s| s.open_kind())
}

pub(crate) fn open_kind_untracked(owner: Owner) -> Option<Kind> {
    store(owner).and_then(|s| s.open_kind_untracked())
}

pub(crate) fn open(owner: Owner, kind: Kind) {
    if let Some(s) = store(owner) {
        s.open(kind);
    }
}

pub(crate) fn open_remove_missing(
    owner: Owner,
    heading: String,
    labels: Vec<String>,
    keys: Vec<(SourceId, String)>,
) {
    if let Some(s) = store(owner) {
        s.open_remove_missing(heading, labels, keys);
    }
}

pub(crate) fn show_receivers(
    owner: Owner,
    receivers: Vec<Receiver>,
    discovery: iptv_presentation::cast::Discovery,
) {
    if let Some(s) = store(owner) {
        s.show_receivers(receivers, discovery);
    }
}

pub(crate) fn close(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close();
    }
}

pub(crate) fn close_silent(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close_silent();
    }
}

pub(crate) fn close_if_cast_or_airplay(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close_if_cast_or_airplay();
    }
}
