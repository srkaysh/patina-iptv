//! Feature store for translucent choosers over full-screen video and the
//! leave confirmation chooser (`shell/chooser.rs`).

use std::rc::Rc;

use iptv_core::cast::{NetworkProtocol, Receiver};
use iptv_core::guide::Listing;
use iptv_presentation::cast::Discovery;
use iptv_presentation::chooser::{Kind, Open as BaseOpen};
use iptv_presentation::i18n::Language;
use iptv_presentation::player_options::Chooser;
use iptv_runtime::model::SourceId;
use nsh_core::prelude::*;

use crate::kit::i18n::{tr, trf};
use crate::stores::ports::{BoxFuture, TaskPort};

type Open = BaseOpen<Presented>;

const CAST_RETRY: &str = "\0retry";

/// The chooser's view of an action supplied by another feature.
pub(crate) type PresentedToken = Rc<dyn Fn()>;

pub(crate) struct PresentedRow {
    pub(crate) key: String,
    pub(crate) label: Rc<dyn Fn() -> String>,
    pub(crate) checked: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) is_action: bool,
    pub(crate) touch_zap: bool,
    pub(crate) token: PresentedToken,
}

pub(crate) struct PresentedEntries {
    pub(crate) rows: Vec<Rc<PresentedRow>>,
    pub(crate) checked: Option<usize>,
}

pub(crate) type PresentedInput = iptv_presentation::chooser::PresentedInput<Signal<Option<f32>>>;

pub(crate) enum PresentedFeed {
    Keep,
    Close,
    Rows(PresentedEntries),
}

type PresentedReader = Rc<dyn Fn(PresentedInput) -> PresentedFeed>;

pub(crate) struct PresentedHooks {
    pub(crate) entries: PresentedReader,
    pub(crate) initial_focus: Rc<dyn Fn(&PresentedEntries) -> usize>,
    pub(crate) title: Rc<dyn Fn() -> &'static str>,
    pub(crate) pick: Rc<dyn Fn(PresentedToken)>,
}

impl PresentedHooks {
    fn title(&self) -> String {
        (self.title)().to_owned()
    }
}

#[derive(Clone)]
pub(crate) enum PresentedPick {
    Action {
        hooks: Rc<PresentedHooks>,
        token: PresentedToken,
        touch_zap: bool,
    },
    Cast {
        session: Rc<()>,
        value: String,
    },
}

impl PartialEq for PresentedPick {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Action { hooks, token, .. },
                Self::Action {
                    hooks: other_hooks,
                    token: other_token,
                    ..
                },
            ) => Rc::ptr_eq(hooks, other_hooks) && Rc::ptr_eq(token, other_token),
            (
                Self::Cast { session, value },
                Self::Cast {
                    session: other_session,
                    value: other_value,
                },
            ) => Rc::ptr_eq(session, other_session) && value == other_value,
            _ => false,
        }
    }
}

#[derive(Clone)]
struct Session(Rc<PresentedHooks>);

impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone)]
struct Presented {
    hooks: Rc<PresentedHooks>,
    rows: Vec<Rc<PresentedRow>>,
    checked: Option<usize>,
}

impl PartialEq for Presented {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.hooks, &other.hooks)
            && self.checked == other.checked
            && self.rows.len() == other.rows.len()
            && self
                .rows
                .iter()
                .zip(&other.rows)
                .all(|(a, b)| Rc::ptr_eq(a, b))
    }
}

/// Stable key for virtual-list row recycling inside the chooser.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RowKey {
    Presented(String),
    Cast(String),
    CastRetry,
    Position(usize),
}

/// Snapshot of a single chooser row for pure view rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChooserRow {
    pub(crate) label: String,
    pub(crate) checked: bool,
    pub(crate) disabled: bool,
    pub(crate) focused: bool,
    pub(crate) is_action: bool,
}

/// A recently watched channel row fetched from runtime/schedule.
#[derive(Clone, Debug)]
pub(crate) struct HistoryItem {
    pub(crate) name: String,
    pub(crate) listing: Option<Listing>,
    pub(crate) key: String,
}

/// Query against `CastStore` needed by [`ChooserStore`].
#[derive(Clone, Debug)]
pub(crate) enum CastQuery {
    IsBusy,
    DestinationSelected(String),
}

/// Action sent to `CastStore` from [`ChooserStore`].
#[derive(Clone, Debug)]
pub(crate) enum CastAction {
    Cancel,
    Retry,
    PlayHere,
    Select(Receiver),
}

/// Narrow runtime and host port for [`ChooserStore`].
pub(crate) trait ChooserPort {
    fn active_cast_receiver(&self) -> Option<Receiver>;
    fn history_entries(
        &self,
        playing: Option<usize>,
        now_minute: i32,
    ) -> (Vec<HistoryItem>, Option<usize>);
    fn favorite_channel_of(&self, key: &str) -> Option<usize>;
    fn remove_missing_favorites(&self, keys: Vec<(SourceId, String)>) -> BoxFuture<()>;
    fn leave_app(&self);
    fn language(&self) -> &'static Language;
}

type PendingMissingRemoval = (String, Vec<(SourceId, String)>);

/// Root-wired hooks for cross-owner state used by [`ChooserStore`].
#[derive(Clone)]
pub(crate) struct ChooserHooks {
    pub(crate) playing_channel: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) play_recent: Rc<dyn Fn(usize)>,
    pub(crate) guide_now: Rc<dyn Fn() -> i32>,
    /// The number before a channel's name; none while numbers are hidden.
    pub(crate) channel_number: Rc<dyn Fn(usize) -> Option<u32>>,
    /// Tracks catalog swaps and changes to Recently Watched.
    pub(crate) observe_history: Rc<dyn Fn()>,
    pub(crate) cast_state: Rc<dyn Fn(CastQuery) -> bool>,
    pub(crate) cast_action: Rc<dyn Fn(CastAction)>,
    pub(crate) touch_zap: Rc<dyn Fn()>,
}

pub(crate) fn title(kind: Kind) -> &'static str {
    match kind {
        Kind::Presented(_) => "",
        Kind::History => tr("Recently watched"),
        Kind::Cast => tr("Cast to TV"),
        Kind::AirPlay => tr("Cast to TV"),
        Kind::Leave => tr("Close Patina?"),
        Kind::RemoveMissing => tr("Remove missing favorites?"),
    }
}

fn row_keys_for(open: Option<&Open>, len: usize) -> Vec<RowKey> {
    match open.filter(|_| len != 0) {
        Some(open) if open.kind == Kind::Cast => open
            .values
            .iter()
            .map(|value| {
                if value == CAST_RETRY {
                    RowKey::CastRetry
                } else {
                    RowKey::Cast(value.clone())
                }
            })
            .collect(),
        Some(Open {
            presented: Some(presented),
            ..
        }) => presented
            .rows
            .iter()
            .map(|row| RowKey::Presented(row.key.clone()))
            .collect(),
        _ => (0..len).map(RowKey::Position).collect(),
    }
}

/// Feature store owning one window's chooser overlay state.
#[derive(Clone, Copy)]
pub(crate) struct ChooserStore {
    owner: Owner,
    open: Signal<Option<Open>>,
    discovery: Signal<Discovery>,
    cast_session: Stored<Rc<()>>,
    remove_missing: Signal<Option<PendingMissingRemoval>>,
    port: Stored<Rc<dyn ChooserPort>>,
    tasks: Stored<Rc<dyn TaskPort>>,
    hooks: Stored<ChooserHooks>,
}

impl ChooserStore {
    pub(crate) fn new(
        port: impl ChooserPort + 'static,
        tasks: impl TaskPort + 'static,
        hooks: ChooserHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            open: signal(None),
            discovery: signal(Discovery::Idle),
            cast_session: stored(Rc::new(())),
            remove_missing: signal(None),
            port: stored(Rc::new(port) as Rc<dyn ChooserPort>),
            tasks: stored(Rc::new(tasks) as Rc<dyn TaskPort>),
            hooks: stored(hooks),
        }
    }

    fn port(&self) -> Rc<dyn ChooserPort> {
        self.port.with(|p| Rc::clone(p))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.tasks.with(|t| Rc::clone(t))
    }

    fn hooks(&self) -> ChooserHooks {
        self.hooks.with(|h| h.clone())
    }

    fn entries(&self, kind: Kind) -> (Vec<String>, Vec<String>, usize) {
        let hooks = self.hooks();
        match kind {
            Kind::History => {
                let now = (hooks.guide_now)();
                let playing = (hooks.playing_channel)();
                let (items, playing_row) = self.port().history_entries(playing, now);
                let lang = self.port().language();
                let labels = items
                    .iter()
                    .enumerate()
                    .map(|(row, item)| {
                        let marker = if playing_row == Some(row) {
                            "  ▶"
                        } else {
                            ""
                        };
                        let listing =
                            iptv_presentation::listings::listing_text(item.listing.clone(), lang);
                        // The number goes before it as the row is drawn
                        // ([`Self::row`]): it follows the setting.
                        format!("{}{marker} · {listing}", item.name)
                    })
                    .collect();
                let keys = items.into_iter().map(|i| i.key).collect();
                (labels, keys, playing_row.unwrap_or(0))
            }
            Kind::RemoveMissing => (Vec::new(), Vec::new(), 0),
            Kind::Leave => (
                vec![tr("No").to_owned(), tr("Yes").to_owned()],
                Vec::new(),
                0,
            ),
            Kind::AirPlay if untracked(|| (hooks.cast_state)(CastQuery::IsBusy)) => {
                (vec![tr("Cancel").to_owned()], Vec::new(), 0)
            }
            Kind::AirPlay => (
                vec![tr("This device").to_owned()],
                vec!["local".to_owned()],
                0,
            ),
            Kind::Cast | Kind::Presented(_) => (Vec::new(), Vec::new(), 0),
        }
    }

    pub(crate) fn is_open(&self, leave: bool) -> bool {
        self.open
            .with(|c| c.as_ref().is_some_and(|c| (c.kind == Kind::Leave) == leave))
    }

    pub(crate) fn is_any_open(&self) -> bool {
        self.open.with(Option::is_some)
    }

    pub(crate) fn is_any_open_untracked(&self) -> bool {
        self.open.with_untracked(Option::is_some)
    }

    pub(crate) fn open_kind(&self) -> Option<Kind> {
        self.open.with(|c| c.as_ref().map(|c| c.kind))
    }

    pub(crate) fn open_kind_untracked(&self) -> Option<Kind> {
        self.open.with_untracked(|c| c.as_ref().map(|c| c.kind))
    }

    pub(crate) fn count(&self, leave: bool) -> usize {
        if self.is_open(leave) {
            self.open.with(|c| c.as_ref().map_or(0, |c| c.list.len))
        } else {
            0
        }
    }

    pub(crate) fn focus(&self, leave: bool) -> Option<usize> {
        self.is_open(leave)
            .then(|| self.open.with(|c| c.as_ref().map(|c| c.list.focus)))
            .flatten()
    }

    pub(crate) fn kind_for(&self, leave: bool) -> Option<Kind> {
        self.is_open(leave)
            .then(|| self.open.with(|c| c.as_ref().map(|c| c.kind)))
            .flatten()
    }

    pub(crate) fn heading(&self) -> String {
        self.open.with(|c| {
            let Some(open) = c.as_ref() else {
                return String::new();
            };
            match open.kind {
                Kind::RemoveMissing => self
                    .remove_missing
                    .with(|rm| rm.as_ref().map(|(h, _)| h.clone()))
                    .unwrap_or_else(|| title(Kind::RemoveMissing).to_owned()),
                Kind::Presented(_) => open
                    .presented
                    .as_ref()
                    .map_or_else(String::new, |presented| presented.hooks.title()),
                kind => title(kind).to_owned(),
            }
        })
    }

    pub(crate) fn row_keys(&self, leave: bool) -> Vec<RowKey> {
        let len = self.count(leave);
        self.open.with(|c| row_keys_for(c.as_ref(), len))
    }

    pub(crate) fn row(&self, index: usize) -> Option<ChooserRow> {
        let hooks = self.hooks();
        self.open.with(|c| {
            let c = c.as_ref()?;
            if let Some(presented) = &c.presented {
                let row = presented.rows.get(index)?;
                return Some(ChooserRow {
                    label: (row.label)(),
                    checked: row
                        .checked
                        .as_ref()
                        .map_or(presented.checked == Some(index), |checked| checked()),
                    focused: c.list.focus == index,
                    disabled: false,
                    is_action: row.is_action,
                });
            }
            let label = match c.kind {
                // By key: a refresh may have moved, removed or restored the
                // channel. The catalog's version is read first, so that every
                // swap redraws the row, found or not.
                Kind::History => {
                    (hooks.observe_history)();
                    let key = c.values.get(index)?;
                    let (labels, keys, _) = self.entries(Kind::History);
                    let Some(label) = keys
                        .iter()
                        .position(|current| current == key)
                        .and_then(|row| labels.get(row))
                    else {
                        // Another window can clear history while this chooser
                        // stays open. Keep focus stable without naming the entry.
                        return Some(ChooserRow {
                            label: tr("Unavailable").to_owned(),
                            checked: false,
                            focused: c.list.focus == index,
                            disabled: true,
                            is_action: false,
                        });
                    };
                    crate::kit::listing_labels::numbered(
                        self.port()
                            .favorite_channel_of(key)
                            .and_then(|channel| (hooks.channel_number)(channel)),
                        label,
                    )
                }
                Kind::Cast | Kind::RemoveMissing => c.labels.get(index)?.clone(),
                _ => self.entries(c.kind).0.get(index)?.clone(),
            };
            let checked = match c.kind {
                Kind::Cast => c.values.get(index).is_some_and(|v| {
                    v != CAST_RETRY && (hooks.cast_state)(CastQuery::DestinationSelected(v.clone()))
                }),
                Kind::History
                | Kind::AirPlay
                | Kind::Presented(_)
                | Kind::Leave
                | Kind::RemoveMissing => false,
            };
            let is_action = matches!(
                c.kind,
                Kind::Cast | Kind::AirPlay | Kind::Presented(_) | Kind::Leave | Kind::RemoveMissing
            );
            Some(ChooserRow {
                label,
                checked,
                focused: c.list.focus == index,
                disabled: c.kind == Kind::Cast
                    && c.values.get(index).is_some_and(|v| v == CAST_RETRY)
                    && self.discovery.get() == Discovery::Looking,
                is_action,
            })
        })
    }

    pub(crate) fn open(&self, kind: Kind) {
        let (labels, values, selected) = self.entries(kind);
        if labels.is_empty() {
            return;
        }
        self.open.set(Some(Open {
            kind,
            list: Chooser::new(labels.len(), selected),
            labels,
            values,
            receivers: Vec::new(),
            presented: None,
        }));
    }

    pub(crate) fn open_presented(&self, key: &'static str, hooks: PresentedHooks) {
        if !self.owner.is_live() {
            return;
        }
        let PresentedFeed::Rows(entries) = (hooks.entries)(PresentedInput::Open) else {
            return;
        };
        if entries.rows.is_empty() {
            return;
        }
        let count = entries.rows.len();
        let focus = (hooks.initial_focus)(&entries);
        self.open.set(Some(Open {
            kind: Kind::Presented(key),
            list: Chooser::new(count, focus),
            labels: Vec::new(),
            values: Vec::new(),
            receivers: Vec::new(),
            presented: Some(Presented {
                hooks: Rc::new(hooks),
                rows: entries.rows,
                checked: entries.checked,
            }),
        }));
    }

    pub(crate) fn open_remove_missing(
        &self,
        heading: String,
        labels: Vec<String>,
        keys: Vec<(SourceId, String)>,
    ) {
        self.remove_missing.set(Some((heading, keys)));
        self.open.set(Some(Open {
            kind: Kind::RemoveMissing,
            list: Chooser::new(labels.len(), 0),
            labels,
            values: Vec::new(),
            receivers: Vec::new(),
            presented: None,
        }));
    }

    pub(crate) fn discovery_message(&self) -> Option<&'static str> {
        self.open.with(|open| {
            let open = open.as_ref().filter(|open| open.kind == Kind::Cast)?;
            match self.discovery.get() {
                Discovery::Looking if open.receivers.is_empty() => Some(tr("Looking for TVs…")),
                Discovery::Complete if open.receivers.is_empty() => Some(tr(
                    "No TVs found. Check that your TV is on and connected to the same network.",
                )),
                Discovery::Failed => Some(tr("Could not look for TVs.")),
                _ => None,
            }
        })
    }

    pub(crate) fn show_receivers(&self, mut receivers: Vec<Receiver>, discovery: Discovery) {
        if let Some(current) = self.port().active_cast_receiver()
            && !receivers.iter().any(|r| r.id == current.id)
        {
            receivers.push(current);
        }
        let mut labels = vec![tr("This device").to_owned()];
        let mut values = vec!["local".to_owned()];
        let mixed = receivers
            .iter()
            .any(|receiver| receiver.protocol == NetworkProtocol::AirPlay);
        labels.extend(receivers.iter().map(|receiver| match receiver.protocol {
            NetworkProtocol::AirPlay => {
                trf("{name} · AirPlay", &[("name", (&receiver.name).into())])
            }
            NetworkProtocol::GoogleCast if mixed => {
                trf("{name} · Chromecast", &[("name", (&receiver.name).into())])
            }
            NetworkProtocol::GoogleCast => receiver.name.clone(),
        }));
        values.extend(receivers.iter().map(|r| r.id.clone()));
        let list = self.open.with_untracked(|open| {
            let previous = open.as_ref().filter(|open| open.kind == Kind::Cast);
            let retry = match discovery {
                Discovery::Complete => receivers.is_empty(),
                Discovery::Failed => true,
                Discovery::Looking => {
                    previous.is_some_and(|open| open.values.iter().any(|v| v == CAST_RETRY))
                }
                Discovery::Idle => false,
            };
            if retry {
                labels.push(tr("Try again").to_owned());
                values.push(CAST_RETRY.to_owned());
            }
            if let Some(open) = previous {
                let mut list = open.list.clone();
                list.replace_actions(&open.values, &values);
                list
            } else {
                // Discovery updates preserve the session. Reopening the picker
                // invalidates every cached press, even for the same receiver.
                self.cast_session.with(|session| *session = Rc::new(()));
                Chooser::new(labels.len(), 0)
            }
        });
        batch(|| {
            self.discovery.set(discovery);
            self.open.set(Some(Open {
                kind: Kind::Cast,
                list,
                labels,
                values,
                receivers,
                presented: None,
            }));
        });
    }

    pub(crate) fn close(&self) {
        let hooks = self.hooks();
        if untracked(|| (hooks.cast_state)(CastQuery::IsBusy))
            && self
                .open
                .with_untracked(|open| open.as_ref().is_some_and(|open| open.kind == Kind::AirPlay))
        {
            (hooks.cast_action)(CastAction::Cancel);
        }
        self.open.set(None);
        self.remove_missing.set(None);
    }

    pub(crate) fn close_silent(&self) {
        self.open.set(None);
        self.remove_missing.set(None);
    }

    pub(crate) fn close_if_cast_or_airplay(&self) {
        if self.open.with_untracked(|open| {
            open.as_ref()
                .is_some_and(|open| matches!(open.kind, Kind::AirPlay | Kind::Cast))
        }) {
            self.close();
        }
    }

    pub(crate) fn move_focus(&self, step: isize) {
        self.open
            .update(|c| c.iter_mut().for_each(|c| c.list.move_focus(step)));
    }

    pub(crate) fn focus_leave(&self, yes: bool) {
        self.open.update(|open| {
            if let Some(open) = open.as_mut().filter(|open| open.kind == Kind::Leave) {
                open.list.focus = usize::from(yes);
            }
        });
    }

    pub(crate) fn pick_focused(&self) {
        if let Some(i) = self
            .open
            .with_untracked(|c| c.as_ref().map(|c| c.list.focus))
        {
            self.pick(i);
        }
    }

    pub(crate) fn presented_pick(&self, index: usize) -> Option<PresentedPick> {
        self.open.with(|open| {
            let open = open.as_ref()?;
            if open.kind == Kind::Cast {
                return Some(PresentedPick::Cast {
                    session: self.cast_session.with(|session| Rc::clone(session)),
                    value: open.values.get(index)?.clone(),
                });
            }
            let presented = open.presented.as_ref()?;
            let row = presented.rows.get(index)?;
            Some(PresentedPick::Action {
                hooks: Rc::clone(&presented.hooks),
                token: Rc::clone(&row.token),
                touch_zap: row.touch_zap,
            })
        })
    }

    pub(crate) fn press_row(
        &self,
        index: usize,
        presented: Option<PresentedPick>,
        notify_touch: impl FnOnce(),
    ) {
        if !self.owner.is_live() {
            return;
        }
        let stale = presented
            .as_ref()
            .is_some_and(|pick| !self.is_current_pick(pick));
        let pick = presented
            .filter(|_| !stale)
            .or_else(|| untracked(|| self.presented_pick(index)));
        if matches!(
            pick.as_ref(),
            Some(PresentedPick::Action {
                touch_zap: true,
                ..
            })
        ) {
            (self.hooks().touch_zap)();
        } else {
            notify_touch();
        }
        // A press from a replaced session is still a touch, but its action
        // cannot act on the new session.
        if !stale && self.owner.is_live() {
            self.owner.run(|| match pick {
                Some(pick) => self.choose_presented(pick),
                None => self.pick(index),
            });
        }
    }

    fn is_current_pick(&self, pick: &PresentedPick) -> bool {
        self.open.with_untracked(|open| match pick {
            PresentedPick::Action { hooks, .. } => open
                .as_ref()
                .and_then(|open| open.presented.as_ref())
                .is_some_and(|presented| Rc::ptr_eq(&presented.hooks, hooks)),
            PresentedPick::Cast { session, .. } => {
                open.as_ref().is_some_and(|open| open.kind == Kind::Cast)
                    && self
                        .cast_session
                        .with(|current| Rc::ptr_eq(current, session))
            }
        })
    }

    fn choose_presented(&self, pick: PresentedPick) {
        if !self.is_current_pick(&pick) {
            return;
        }
        match pick {
            PresentedPick::Action { hooks, token, .. } => {
                self.close();
                (hooks.pick)(token);
            }
            PresentedPick::Cast { value, .. } => {
                let row = self
                    .open
                    .with_untracked(|open| open.as_ref()?.values.iter().position(|v| *v == value));
                if let Some(row) = row {
                    self.pick_current(row);
                }
            }
        }
    }

    pub(crate) fn pick(&self, index: usize) {
        if let Some(pick) = untracked(|| self.presented_pick(index)) {
            self.choose_presented(pick);
        } else {
            self.pick_current(index);
        }
    }

    fn pick_current(&self, index: usize) {
        let Some(open) = self.open.get_untracked() else {
            return;
        };
        let remove_keys = self
            .remove_missing
            .get_untracked()
            .map(|(_, keys)| keys)
            .unwrap_or_default();
        let hooks = self.hooks();
        let port = self.port();
        let value = open.values.get(index).cloned().unwrap_or_default();
        if open.kind == Kind::History
            && untracked(|| self.row(index)).is_none_or(|row| row.disabled)
        {
            return;
        }
        if open.kind == Kind::Cast && value == CAST_RETRY {
            if self.discovery.get_untracked() != Discovery::Looking {
                (hooks.cast_action)(CastAction::Retry);
            }
            return;
        }
        if open.kind == Kind::Cast
            && value == "local"
            && untracked(|| (hooks.cast_state)(CastQuery::IsBusy))
        {
            (hooks.cast_action)(CastAction::PlayHere);
            return;
        }
        self.close();
        match open.kind {
            Kind::Presented(_) => {}
            Kind::Cast => {
                if value == "local" {
                    (hooks.cast_action)(CastAction::PlayHere);
                    return;
                }
                if let Some(receiver) = open
                    .receivers
                    .into_iter()
                    .find(|receiver| receiver.id == value)
                {
                    (hooks.cast_action)(CastAction::Select(receiver));
                }
            }
            Kind::AirPlay => {
                if !untracked(|| (hooks.cast_state)(CastQuery::IsBusy)) {
                    (hooks.cast_action)(CastAction::PlayHere);
                }
            }
            Kind::History => {
                if let Some(channel) = port.favorite_channel_of(&value) {
                    (hooks.play_recent)(channel);
                }
            }
            Kind::Leave => {
                if index == 1 {
                    port.leave_app();
                }
            }
            Kind::RemoveMissing => {
                if index == 1 && !remove_keys.is_empty() {
                    let task = port.remove_missing_favorites(remove_keys);
                    self.tasks().spawn(task);
                }
            }
        }
    }

    pub(crate) fn bind_presented(&self, width: Signal<Option<f32>>) {
        let store = *self;
        let session = computed(move || {
            store.open.with(|open| {
                open.as_ref()
                    .and_then(|open| open.presented.as_ref())
                    .map(|presented| Session(Rc::clone(&presented.hooks)))
            })
        });
        effect(move || {
            if let Some(Session(hooks)) = session.get() {
                let feed = (hooks.entries)(PresentedInput::Refresh(width));
                untracked(|| store.refresh_presented(feed));
            }
        });
    }

    fn refresh_presented(&self, feed: PresentedFeed) {
        let entries = match feed {
            PresentedFeed::Keep => return,
            PresentedFeed::Close => {
                self.close();
                return;
            }
            PresentedFeed::Rows(entries) => entries,
        };
        self.open.update(|open| {
            let Some(open) = open else { return };
            let Some(presented) = &mut open.presented else {
                return;
            };
            let keys = |rows: &[Rc<PresentedRow>]| {
                rows.iter().map(|row| row.key.clone()).collect::<Vec<_>>()
            };
            open.list.replace_choices(
                &keys(&presented.rows),
                &keys(&entries.rows),
                entries.checked.unwrap_or(open.list.focus),
            );
            presented.rows = entries.rows;
            presented.checked = entries.checked;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_presses_follow_the_id_only_in_the_original_picker() {
        use crate::stores::fakes::{NoTasks, chooser};
        use nsh_core::element::{Runtime, create_root};
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let selected = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (owner, store) = create_root(|| {
            let mut hooks = chooser::hooks();
            let events = Rc::clone(&selected);
            hooks.cast_action = Rc::new(move |action| events.borrow_mut().push(action));
            ChooserStore::new(chooser::FakeChooserPort::default(), NoTasks, hooks)
        });
        let show = |ids: &[&str]| {
            store.show_receivers(
                ids.iter()
                    .map(|id| Receiver {
                        id: (*id).into(),
                        name: (*id).into(),
                        protocol: NetworkProtocol::GoogleCast,
                    })
                    .collect(),
                Discovery::Complete,
            )
        };
        show(&["one", "two"]);
        store.press_row(1, None, || show(&["two", "one"]));
        assert!(matches!(selected.borrow().as_slice(), [CastAction::Select(r)] if r.id=="one"));
        selected.borrow_mut().clear();
        show(&["one", "two"]);
        let removed = store.presented_pick(1);
        show(&["two"]);
        store.press_row(1, removed, || {});
        assert!(store.is_any_open());
        let retired = store.presented_pick(1);
        store.close_silent();
        show(&["two"]);
        store.press_row(1, retired, || {});
        assert!(store.is_any_open() && selected.borrow().is_empty());
        show(&[]);
        store.pick_focused();
        assert!(matches!(
            selected.borrow().as_slice(),
            [CastAction::PlayHere]
        ));
        show(&[]);
        store.press_row(1, store.presented_pick(1), || {});
        assert!(matches!(
            selected.borrow().as_slice(),
            [CastAction::PlayHere, CastAction::Retry]
        ));
        owner.dispose();
    }

    #[test]
    fn inserting_a_discovered_route_preserves_the_existing_actions() {
        let cast_rows = |values: &[&str]| Open {
            kind: Kind::Cast,
            labels: Vec::new(),
            values: values.iter().map(|id| (*id).to_owned()).collect(),
            receivers: Vec::new(),
            presented: None,
            list: Chooser::new(values.len(), 0),
        };
        let before = cast_rows(&["local", "generated:known", "generated:other"]);
        let after = cast_rows(&[
            "local",
            "generated:new",
            "generated:known",
            "generated:other",
        ]);
        let before_keys = row_keys_for(Some(&before), before.list.len);
        let after_keys = row_keys_for(Some(&after), after.list.len);
        assert_eq!(
            before_keys,
            [
                after_keys[0].clone(),
                after_keys[2].clone(),
                after_keys[3].clone()
            ]
        );
        assert_ne!(before_keys[1], after_keys[1]);
        assert!(row_keys_for(Some(&after), 0).is_empty());
    }
}
