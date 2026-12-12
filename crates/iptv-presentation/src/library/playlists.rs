//! The playlists screen's state: the stored playlists, "Refresh all" and
//! "Add playlist" rows, a sheet of actions for one playlist, its provider
//! details form (`details.rs`), a delete confirmation, and text entry
//! (rename, User-Agent, a detail). Focus is kept by identity (a
//! playlist's id), never by list position. Pure: the view feeds it remote
//! keys and taps and carries out the [`Effect`]s it returns.
//!
//! Opened for one task from elsewhere (a playlist's actions from the
//! settings, or a shortcut from the groups column's menu:
//! [`Only`]), the screen is [`Screen::finished`] once that task ends,
//! instead of falling back to its list.

use iptv_library::SourceId;
use iptv_providers::model::{Source, SourceKind};

use super::details::{Form, Param};
use iptv_library::Playlist;

/// A focusable row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Playlist(SourceId),
    /// Shown with two playlists or more.
    RefreshAll,
    AllPlaylists,
    Add,
}

/// What can be done to one playlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Show,
    /// Browse every enabled playlist together (with two or more).
    AllPlaylists,
    Hide,
    Reorder,
    PlaylistOrder,
    ReorderGroups,
    GroupOrder,
    RefreshInterval,
    RefreshOnStart,
    /// Its movie and series import, on or off (not offered for M3U, which
    /// has none).
    OnDemand,
    Channels,
    Groups,
    CustomGroups,
    Refresh,
    Rename,
    /// Link, server and login, or portal and MAC address.
    Details,
    /// A file playlist's file: pick it again (located, changed or
    /// replaced), in place of the link a file has not got (#551).
    ChooseFile,
    UserAgent,
    /// Its guide sources (the guide sources screen).
    Guides,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyEdit {
    Hide,
    ToggleOnStart,
    NextInterval,
}

impl PolicyEdit {
    pub fn apply(self, policy: &mut iptv_library::SourcePolicy) {
        match self {
            Self::Hide => policy.enabled = false,
            Self::ToggleOnStart => policy.refresh_on_start = !policy.refresh_on_start,
            Self::NextInterval => {
                let intervals = [0, 3600, 21600, 43200, 86400];
                let index = intervals
                    .iter()
                    .position(|&n| n == policy.refresh_seconds)
                    .unwrap_or(0);
                policy.refresh_seconds = intervals[(index + 1) % intervals.len()];
            }
        }
    }
}

/// The one task the screen was opened for, if not its list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Only {
    /// One playlist's actions (the settings' playlist rows).
    Actions { manual_order: bool },
    /// The context menu on a playlist heading in the guide.
    GuideActions,
    /// Full source management after choosing a playlist in Settings.
    Management,
    /// Renaming one playlist.
    Rename,
    /// Confirming deletion of one playlist from its guide heading.
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    List,
    Actions {
        id: SourceId,
        focus: Act,
    },
    /// Delete `id`? Keeping it is focused first.
    Confirm {
        id: SourceId,
        delete: bool,
    },
    /// The provider details form of `id` ([`Screen::details`]).
    Details {
        id: SourceId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Rename,
    UserAgent,
    Param(Param),
}

/// Text entry over the actions sheet.
#[derive(Clone, PartialEq, Eq)]
pub struct Editing {
    pub id: SourceId,
    pub kind: EditKind,
    pub text: String,
    /// The text started as the current value. A detail carrying
    /// credentials starts empty instead (it is never shown).
    pub prefilled: bool,
}

/// Why the last entry changed nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    NameEmpty,
    /// "Check and save" with nothing edited.
    Unchanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Menu,
}

/// What the screen asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Reorder(SourceId),
    PlaylistOrder(SourceId),
    ReorderGroups(SourceId),
    GroupOrder(SourceId),
    /// Open the add-playlist wizard.
    Add,
    Show(SourceId),
    Policy(SourceId, PolicyEdit),
    /// Switch the movie and series import of `id` (its own setting).
    ToggleOnDemand(SourceId),
    Organize(SourceId, bool),
    CustomGroups(SourceId),
    Refresh(SourceId),
    /// Pick the file of file playlist `id` again; it replaces the stored
    /// one if it imports.
    ChooseFile(SourceId),
    Rename(SourceId, String),
    /// Open the guide sources screen of `id`.
    Guides(SourceId),
    Delete(SourceId),
    RefreshAll,
    AllPlaylists,
    /// Load the stored details of `id` for [`Screen::open_details`].
    OpenDetails(SourceId),
    /// Import these new details; they replace the stored ones if they work.
    TryDetails(SourceId, Box<Source>),
    SetUserAgent(SourceId, Option<String>),
    Close,
}

/// Whether `link` can be shown as it is: no user info, no query (where
/// accounts and tokens go).
pub fn plain_link(link: &str) -> bool {
    let rest = link.split_once("://").map_or(link, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.contains('@') && !link.contains('?')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Library,
    SettingsPicker,
    Task(Only),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    rows: Vec<Playlist>,
    focus: Item,
    layer: Layer,
    editing: Option<Editing>,
    notice: Option<Notice>,
    details: Option<Form>,
    origin: Origin,
    /// Whether this device can pick a playlist file (#561): a TV without a
    /// document picker cannot, and offers no file action.
    files: bool,
}

impl Screen {
    /// The list with the playlist on screen (`shown`) focused.
    pub fn new(rows: Vec<Playlist>, shown: Option<SourceId>) -> Self {
        let focus = shown
            .filter(|id| rows.iter().any(|r| r.id == *id))
            .or_else(|| rows.first().map(|r| r.id))
            .map_or(Item::Add, Item::Playlist);
        Self {
            rows,
            focus,
            layer: Layer::List,
            editing: None,
            notice: None,
            details: None,
            origin: Origin::Library,
            files: true,
        }
    }

    /// The device gained or lost its document picker: file actions follow,
    /// and the focus leaves one that is gone.
    pub fn set_files(&mut self, available: bool) {
        self.files = available;
        self.keep_act_focus();
    }

    /// Settings chooses a source for management and returns there when editing ends.
    pub fn settings_picker(rows: Vec<Playlist>) -> Self {
        Self {
            origin: Origin::SettingsPicker,
            ..Self::new(rows, None)
        }
    }

    /// The screen opened for one task ([`Only`]), focused on `id`.
    /// Returns `None` when the task is unavailable for the current rows.
    pub fn only(rows: Vec<Playlist>, id: SourceId, only: Only) -> Option<Self> {
        let mut screen = Self::new(rows, Some(id));
        screen.origin = Origin::Task(only);
        let opened = match only {
            Only::Actions { .. } | Only::GuideActions => screen.open_actions(id, Act::Rename),
            Only::Management => screen.open_actions(id, Act::Show),
            Only::Rename => {
                let opened = screen.open_actions(id, Act::Rename);
                if opened {
                    screen.act(id, Act::Rename);
                }
                opened
            }
            Only::Delete => {
                screen.row(id)?;
                screen.act(id, Act::Delete);
                true
            }
        };
        opened.then_some(screen)
    }

    /// What the screen was opened for, if not its list.
    pub fn opened_for(&self) -> Option<Only> {
        match self.origin {
            Origin::Task(only) => Some(only),
            _ => None,
        }
    }

    /// Opened for one task ([`Screen::only`]) and that task is over: the
    /// app closes the screen.
    pub fn finished(&self) -> bool {
        let Some(only) = self.opened_for() else {
            return self.origin == Origin::SettingsPicker && self.rows.is_empty();
        };
        if self.editing.is_some() || self.notice.is_some() {
            return false;
        }
        self.layer == Layer::List || (only == Only::Rename && self.details.is_none())
    }

    /// Opens the actions of `id` with `act` focused (from another screen,
    /// such as an empty Movies screen's playlist settings). Whether it could.
    pub fn open_actions(&mut self, id: SourceId, act: Act) -> bool {
        let acts = self.acts(id);
        if acts.is_empty() {
            return false;
        }
        let focus = if acts.contains(&act) { act } else { acts[0] };
        self.focus = Item::Playlist(id);
        self.layer = Layer::Actions { id, focus };
        true
    }

    pub fn focus_all(&mut self) {
        if self.items().contains(&Item::AllPlaylists) {
            self.focus = Item::AllPlaylists;
        }
    }

    pub fn rows(&self) -> &[Playlist] {
        &self.rows
    }

    pub fn row(&self, id: SourceId) -> Option<&Playlist> {
        self.rows.iter().find(|r| r.id == id)
    }

    pub fn focus(&self) -> Item {
        self.focus
    }

    pub fn layer(&self) -> Layer {
        self.layer
    }

    pub fn editing(&self) -> Option<&Editing> {
        self.editing.as_ref()
    }

    pub fn notice(&self) -> Option<Notice> {
        self.notice
    }

    pub fn details(&self) -> Option<&Form> {
        self.details.as_ref()
    }

    /// The list's rows in order: the playlists, "Refresh all" (with two or
    /// more), then "Add playlist".
    pub fn items(&self) -> Vec<Item> {
        let mut items: Vec<Item> = self.rows.iter().map(|r| Item::Playlist(r.id)).collect();
        if self.origin == Origin::SettingsPicker {
            return items;
        }
        if !self.rows.is_empty() {
            items.push(Item::AllPlaylists);
        }
        if self.rows.len() > 1 {
            items.push(Item::RefreshAll);
        }
        items.push(Item::Add);
        items
    }

    /// The actions offered for `id`.
    pub fn acts(&self, id: SourceId) -> Vec<Act> {
        let Some(row) = self.row(id) else {
            return Vec::new();
        };
        if self.opened_for() == Some(Only::GuideActions) {
            let mut acts = vec![Act::Rename, Act::Delete];
            if row.policy.enabled {
                acts.push(Act::Hide);
            }
            acts.extend([
                Act::Refresh,
                Act::RefreshInterval,
                Act::RefreshOnStart,
                Act::Reorder,
                Act::PlaylistOrder,
                Act::ReorderGroups,
                Act::GroupOrder,
            ]);
            return acts;
        }
        // A file's own action, where this device can pick one: link a
        // saved copy, or change a linked file.
        let choose_file = row.from_file && self.files;
        if let Some(Only::Actions { manual_order }) = self.opened_for() {
            let mut acts = vec![Act::Rename, Act::Delete, Act::Refresh];
            if choose_file {
                acts.push(Act::ChooseFile);
            }
            if row.policy.enabled {
                acts.push(Act::Hide);
            }
            acts.extend([Act::RefreshInterval, Act::RefreshOnStart]);
            if manual_order && self.rows.len() > 1 {
                acts.push(Act::Reorder);
            }
            return acts;
        }
        let mut acts = Vec::new();
        if row.policy.enabled && row.kind != SourceKind::Emby {
            acts.push(Act::Show);
            if self.rows.iter().filter(|r| r.policy.enabled).count() > 1 {
                acts.push(Act::AllPlaylists);
            }
        }
        // A saved copy's refresh reads the copy again, not the user's file
        // (#551): locating that file comes first.
        let saved_copy = row.from_file && !row.linked;
        if saved_copy && choose_file {
            acts.push(Act::ChooseFile);
        }
        acts.extend([Act::Refresh, Act::Rename]);
        if row.policy.enabled {
            acts.push(Act::Hide);
        }
        acts.extend([Act::RefreshInterval, Act::RefreshOnStart]);
        if matches!(row.kind, SourceKind::Xtream | SourceKind::Stalker) {
            acts.push(Act::OnDemand);
        }
        if row.kind != SourceKind::Emby {
            acts.extend([Act::Channels, Act::Groups]);
        }
        // A file has no link to change: its file is picked again instead.
        if !row.from_file {
            acts.push(Act::Details);
        } else if !saved_copy && choose_file {
            acts.push(Act::ChooseFile);
        }
        if matches!(row.kind, SourceKind::M3u | SourceKind::Xtream) {
            acts.push(Act::UserAgent);
        }
        if row.kind != SourceKind::Emby {
            acts.extend([Act::Guides, Act::CustomGroups]);
        }
        acts.push(Act::Delete);
        acts
    }

    /// New rows from the store: focus stays on the same playlist; when it
    /// is gone, on the playlist that took its place (else the one before
    /// it, else "Add playlist").
    pub fn set_rows(&mut self, rows: Vec<Playlist>) {
        let at = self.items().iter().position(|i| *i == self.focus);
        let previous = match self.layer {
            Layer::Actions { id, .. } | Layer::Confirm { id, .. } | Layer::Details { id } => {
                self.row(id).map(|row| row.incarnation.clone())
            }
            Layer::List => None,
        };
        self.rows = rows;
        if !self.items().contains(&self.focus) {
            self.focus = match (self.focus, self.rows.len()) {
                (Item::Playlist(_), n) if n > 0 => {
                    Item::Playlist(self.rows[at.unwrap_or(0).min(n - 1)].id)
                }
                _ => Item::Add,
            };
        }
        let gone = |id| {
            self.row(id)
                .is_none_or(|row| Some(&row.incarnation) != previous.as_ref())
        };
        match self.layer {
            Layer::Actions { id, .. } | Layer::Confirm { id, .. } | Layer::Details { id }
                if gone(id) =>
            {
                self.layer = Layer::List;
                self.editing = None;
                self.details = None;
                self.notice = None;
            }
            _ => self.keep_act_focus(),
        }
    }

    /// An action that went away takes the focus to the first one left.
    fn keep_act_focus(&mut self) {
        if let Layer::Actions { id, focus } = self.layer
            && !self.acts(id).contains(&focus)
        {
            self.layer = Layer::Actions {
                id,
                focus: self.acts(id).first().copied().unwrap_or(Act::Rename),
            };
        }
    }

    pub fn key(&mut self, key: Key) -> Option<Effect> {
        self.notice = None;
        if self.editing.is_some() {
            return matches!(key, Key::Ok | Key::Back)
                .then(|| self.commit())
                .flatten();
        }
        match self.layer {
            Layer::List => self.list_key(key),
            Layer::Actions { id, focus } => self.actions_key(id, focus, key),
            Layer::Confirm { id, delete } => match key {
                Key::Up | Key::Down => {
                    self.layer = Layer::Confirm {
                        id,
                        delete: !delete,
                    };
                    None
                }
                Key::Ok => self.confirm(id, delete),
                Key::Back | Key::Menu => self.confirm(id, false),
                Key::Left | Key::Right => None,
            },
            Layer::Details { id } => self.details_key(id, key),
        }
    }

    fn list_key(&mut self, key: Key) -> Option<Effect> {
        let items = self.items();
        if items.is_empty() {
            return Some(Effect::Close);
        }
        let at = items.iter().position(|i| *i == self.focus).unwrap_or(0);
        match (key, self.focus) {
            (Key::Up, _) => self.focus = items[at.saturating_sub(1)],
            (Key::Down, _) => self.focus = items[(at + 1).min(items.len() - 1)],
            (Key::Ok, Item::Add) => return Some(Effect::Add),
            (Key::Ok, Item::RefreshAll) => return Some(Effect::RefreshAll),
            (Key::Ok, Item::AllPlaylists) => return Some(Effect::AllPlaylists),
            (Key::Ok | Key::Menu, Item::Playlist(id)) => {
                if self.origin == Origin::SettingsPicker {
                    self.origin = Origin::Task(Only::Management);
                }
                self.layer = Layer::Actions {
                    id,
                    focus: self.acts(id).first().copied().unwrap_or(Act::Rename),
                };
            }
            (Key::Back, _) => return Some(Effect::Close),
            (Key::Menu | Key::Left | Key::Right, _) => {}
        }
        None
    }

    fn actions_key(&mut self, id: SourceId, focus: Act, key: Key) -> Option<Effect> {
        let acts = self.acts(id);
        let at = acts.iter().position(|a| *a == focus).unwrap_or(0);
        let to = match key {
            Key::Up => acts[at.saturating_sub(1)],
            Key::Down => acts[(at + 1).min(acts.len() - 1)],
            Key::Ok => return self.act(id, focus),
            Key::Back | Key::Menu => {
                self.layer = Layer::List;
                return None;
            }
            Key::Left | Key::Right => return None,
        };
        self.layer = Layer::Actions { id, focus: to };
        None
    }

    /// OK (or a tap) on `act` of playlist `id`.
    pub fn act(&mut self, id: SourceId, act: Act) -> Option<Effect> {
        let row = self.row(id)?.clone();
        if !self.acts(id).contains(&act) {
            return None;
        }
        self.notice = None;
        self.layer = Layer::Actions { id, focus: act };
        let to_list = |s: &mut Self, effect| {
            s.layer = Layer::List;
            s.focus = Item::Playlist(id);
            Some(effect)
        };
        match act {
            Act::Hide | Act::RefreshInterval | Act::RefreshOnStart => {
                let edit = match act {
                    Act::Hide => PolicyEdit::Hide,
                    Act::RefreshOnStart => PolicyEdit::ToggleOnStart,
                    _ => PolicyEdit::NextInterval,
                };
                Some(Effect::Policy(id, edit))
            }
            Act::OnDemand => Some(Effect::ToggleOnDemand(id)),
            Act::CustomGroups => Some(Effect::CustomGroups(id)),
            Act::Channels | Act::Groups => Some(Effect::Organize(id, act == Act::Groups)),
            Act::Reorder => to_list(self, Effect::Reorder(id)),
            Act::PlaylistOrder => to_list(self, Effect::PlaylistOrder(id)),
            Act::ReorderGroups => to_list(self, Effect::ReorderGroups(id)),
            Act::GroupOrder => to_list(self, Effect::GroupOrder(id)),
            Act::Show => to_list(self, Effect::Show(id)),
            Act::AllPlaylists => to_list(self, Effect::AllPlaylists),
            Act::Refresh => to_list(self, Effect::Refresh(id)),
            Act::ChooseFile => to_list(self, Effect::ChooseFile(id)),
            // The guide sources screen opens over the actions.
            Act::Guides => Some(Effect::Guides(id)),
            Act::Rename => {
                self.editing = Some(Editing {
                    id,
                    kind: EditKind::Rename,
                    text: row.name,
                    prefilled: true,
                });
                None
            }
            Act::Delete => {
                self.layer = Layer::Confirm { id, delete: false };
                None
            }
            Act::Details => Some(Effect::OpenDetails(id)),
            Act::UserAgent => {
                self.editing = Some(Editing {
                    id,
                    kind: EditKind::UserAgent,
                    text: row.user_agent.unwrap_or_default(),
                    prefilled: true,
                });
                None
            }
        }
    }

    /// The stored details of the playlist whose actions are open, loaded:
    /// the form opens on them.
    pub fn open_details(&mut self, source: Source) {
        if let Layer::Actions { id, .. } = self.layer {
            self.details = Some(Form::new(id, source));
            self.layer = Layer::Details { id };
        }
    }

    fn details_key(&mut self, id: SourceId, key: Key) -> Option<Effect> {
        match key {
            Key::Up | Key::Down => {
                let step = if key == Key::Up { -1 } else { 1 };
                self.details.iter_mut().for_each(|f| f.move_focus(step));
                None
            }
            Key::Ok => match self.details.as_ref()?.focus {
                Some(p) => self.edit_param(p),
                None => self.check(),
            },
            Key::Back | Key::Menu => {
                self.details = None;
                self.layer = Layer::Actions {
                    id,
                    focus: Act::Details,
                };
                None
            }
            Key::Left | Key::Right => None,
        }
    }

    /// Text entry for detail `p`: started with its value when it can be
    /// shown, else empty (left empty, the value stays).
    pub fn edit_param(&mut self, p: Param) -> Option<Effect> {
        let form = self.details.as_mut()?;
        if form.checking {
            return None;
        }
        form.focus = Some(p);
        let prefill = form.prefill(p);
        self.editing = Some(Editing {
            id: form.id,
            kind: EditKind::Param(p),
            prefilled: prefill.is_some(),
            text: prefill.unwrap_or_default(),
        });
        None
    }

    /// "Check and save": imports the edited details (once at a time).
    pub fn check(&mut self) -> Option<Effect> {
        let form = self.details.as_mut()?;
        form.focus = None;
        if form.checking {
            return None;
        }
        if !form.changed() {
            self.notice = Some(Notice::Unchanged);
            return None;
        }
        form.checking = true;
        Some(Effect::TryDetails(form.id, Box::new(form.edited().clone())))
    }

    /// The check of `id`'s new details ended: saved, the form closes;
    /// refused, it stays with the edits for another try.
    pub fn details_checked(&mut self, id: SourceId, saved: bool) {
        let Some(form) = self.details.as_mut().filter(|f| f.id == id && f.checking) else {
            return;
        };
        form.checking = false;
        if saved {
            self.details = None;
            self.layer = Layer::List;
            self.focus = Item::Playlist(id);
        }
    }

    /// Resolves the current confirmation for `id`.
    pub fn confirm(&mut self, id: SourceId, delete: bool) -> Option<Effect> {
        if !matches!(self.layer, Layer::Confirm { id: current, .. } if current == id) {
            return None;
        }
        if self.opened_for() == Some(Only::Delete)
            || (delete
                && !matches!(
                    self.opened_for(),
                    Some(Only::Actions { .. } | Only::GuideActions | Only::Management)
                ))
        {
            self.layer = Layer::List;
            self.focus = Item::Playlist(id);
            return delete.then_some(Effect::Delete(id));
        }
        self.layer = Layer::Actions {
            id,
            focus: Act::Delete,
        };
        delete.then_some(Effect::Delete(id))
    }

    /// A tap on a list row: focus it and OK.
    pub fn tap(&mut self, item: Item) -> Option<Effect> {
        self.notice = None;
        self.editing = None;
        self.layer = Layer::List;
        self.focus = item;
        self.list_key(Key::Ok)
    }

    /// A tap beside an open sheet: as Back (the details form stays: its
    /// edits would be lost).
    pub fn dismiss(&mut self) -> Option<Effect> {
        if matches!(self.layer, Layer::Details { .. }) {
            return None;
        }
        match self.layer {
            Layer::List => None,
            _ => self.key(Key::Back),
        }
    }

    pub fn set_text(&mut self, text: &str) {
        if let Some(e) = &mut self.editing {
            e.text = text.to_owned();
        }
    }

    pub fn cancel_edit(&mut self) {
        self.editing = None;
    }

    /// Ends text entry and decides what the text changes.
    pub fn commit(&mut self) -> Option<Effect> {
        let editing = self.editing.take()?;
        let id = editing.id;
        let row = self.row(id)?.clone();
        let text = editing.text.trim();
        let effect = match editing.kind {
            // Left empty when it started empty: the value stays.
            EditKind::Param(p)
                if text.is_empty()
                    && !editing.prefilled
                    && !(p == Param::Password && row.kind == SourceKind::Emby) =>
            {
                None
            }
            EditKind::Param(p) => {
                if let Some(form) = &mut self.details {
                    // An error stays in the form, beside the detail.
                    let _ = form.set(p, &editing.text);
                }
                return None;
            }
            EditKind::UserAgent => {
                let agent = (!text.is_empty()).then(|| text.to_owned());
                (agent != row.user_agent).then_some(Effect::SetUserAgent(id, agent))
            }
            EditKind::Rename if text.is_empty() => {
                self.notice = Some(Notice::NameEmpty);
                None
            }
            EditKind::Rename if text == row.name => None,
            EditKind::Rename => Some(Effect::Rename(id, text.to_owned())),
        };
        if effect.is_some() {
            self.layer = Layer::List;
            self.focus = Item::Playlist(id);
        }
        effect
    }
}

#[cfg(test)]
mod tests {
    use iptv_providers::model::SourceKind;

    use super::*;

    const A: SourceId = SourceId(1);
    const B: SourceId = SourceId(2);
    const C: SourceId = SourceId(3);

    fn row(id: SourceId, name: &str) -> Playlist {
        Playlist {
            incarnation: "generated".into(),
            id,
            name: name.to_owned(),
            kind: SourceKind::M3u,
            channels: 10,
            has_movies: false,
            has_series: false,
            movies_failed: None,
            series_failed: None,
            updated_at: Some(1_800_000_000),
            failed: None,
            guides: Vec::new(),
            guide_failed: false,
            user_agent: None,
            from_file: false,
            linked: false,
            policy: Default::default(),
        }
    }

    fn rows() -> Vec<Playlist> {
        vec![row(A, "First"), row(B, "Second"), row(C, "Third")]
    }

    #[test]
    fn a_reused_playlist_id_cannot_inherit_rename_or_delete() {
        for action in [Act::Rename, Act::Delete] {
            let mut screen = Screen::new(rows(), Some(B));
            screen.act(B, action);
            let layer = screen.layer();
            let mut changed = rows();
            changed.rotate_left(1);
            screen.set_rows(changed.clone());
            assert_eq!(screen.layer(), layer);
            assert_ne!(layer, Layer::List);
            assert_eq!(screen.editing().is_some(), action == Act::Rename);
            changed
                .iter_mut()
                .find(|row| row.id == B)
                .unwrap()
                .incarnation = "replacement".into();
            screen.set_rows(changed);
            assert_eq!(screen.layer(), Layer::List);
            assert!(screen.editing().is_none());
            assert_eq!(screen.confirm(B, true), None);
            assert_eq!(screen.commit(), None);
        }
    }

    #[test]
    fn opens_on_the_shown_playlist_and_moves_by_identity() {
        let mut s = Screen::new(rows(), Some(B));
        assert_eq!(s.focus(), Item::Playlist(B));
        s.key(Key::Down);
        s.key(Key::Down);
        assert_eq!(s.focus(), Item::AllPlaylists);
        assert_eq!(s.key(Key::Ok), Some(Effect::AllPlaylists));
        s.key(Key::Down);
        assert_eq!(s.focus(), Item::RefreshAll);
        assert_eq!(s.key(Key::Ok), Some(Effect::RefreshAll));
        s.key(Key::Down);
        assert_eq!(s.focus(), Item::Add);
        s.key(Key::Down);
        assert_eq!(s.focus(), Item::Add, "no wrap");
        assert_eq!(s.key(Key::Ok), Some(Effect::Add));
        assert_eq!(Screen::new(vec![], None).focus(), Item::Add);
        assert_eq!(
            Screen::new(rows(), Some(SourceId(9))).focus(),
            Item::Playlist(A)
        );
        assert_eq!(s.key(Key::Back), Some(Effect::Close));
    }

    #[test]
    fn new_rows_keep_the_focused_playlist() {
        let mut s = Screen::new(rows(), Some(C));
        // B deleted elsewhere: C keeps the focus though its index moved.
        s.set_rows(vec![row(A, "First"), row(C, "Third")]);
        assert_eq!(s.focus(), Item::Playlist(C));
        // The focused playlist is deleted: the row that took its place.
        let mut s = Screen::new(rows(), Some(B));
        s.set_rows(vec![row(A, "First"), row(C, "Third")]);
        assert_eq!(s.focus(), Item::Playlist(C));
        let mut s = Screen::new(rows(), Some(C));
        s.set_rows(vec![row(A, "First"), row(B, "Second")]);
        assert_eq!(s.focus(), Item::Playlist(B), "the one before the last");
        s.set_rows(vec![]);
        assert_eq!(s.focus(), Item::Add);
        // One playlist left: no "Refresh all" row.
        assert_eq!(
            Screen::new(vec![row(A, "First")], None).items(),
            [Item::Playlist(A), Item::AllPlaylists, Item::Add]
        );
    }

    #[test]
    fn ok_opens_the_actions_and_show_closes_them() {
        let mut s = Screen::new(rows(), Some(A));
        s.key(Key::Down);
        assert_eq!(s.key(Key::Ok), None);
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: B,
                focus: Act::Show
            }
        );
        assert_eq!(
            s.acts(B),
            [
                Act::Show,
                Act::AllPlaylists,
                Act::Refresh,
                Act::Rename,
                Act::Hide,
                Act::RefreshInterval,
                Act::RefreshOnStart,
                Act::Channels,
                Act::Groups,
                Act::Details,
                Act::UserAgent,
                Act::Guides,
                Act::CustomGroups,
                Act::Delete
            ]
        );
        assert_eq!(s.key(Key::Ok), Some(Effect::Show(B)));
        assert_eq!(s.layer(), Layer::List);
        // Menu opens them too; Back closes them, keeping the focus.
        s.key(Key::Menu);
        s.key(Key::Down);
        s.key(Key::Down);
        assert_eq!(s.key(Key::Ok), Some(Effect::Refresh(B)));
        s.key(Key::Ok);
        s.key(Key::Back);
        assert_eq!((s.layer(), s.focus()), (Layer::List, Item::Playlist(B)));
    }

    #[test]
    fn delete_asks_first_and_keeping_is_the_default() {
        let mut s = Screen::new(rows(), Some(A));
        s.key(Key::Ok);
        for _ in 0..100 {
            s.key(Key::Down);
        }
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: A,
                focus: Act::Delete
            }
        );
        s.key(Key::Ok);
        assert_eq!(
            s.layer(),
            Layer::Confirm {
                id: A,
                delete: false
            }
        );
        // OK on the default keeps it; Back too.
        assert_eq!(s.key(Key::Ok), None);
        s.key(Key::Ok);
        assert_eq!(s.key(Key::Back), None);
        assert!(matches!(s.layer(), Layer::Actions { .. }));
        s.key(Key::Ok);
        s.key(Key::Down);
        assert_eq!(s.key(Key::Ok), Some(Effect::Delete(A)));
        assert_eq!(s.layer(), Layer::List);
    }

    #[test]
    fn management_keeps_delete_available_until_the_source_is_removed() {
        let mut screen = Screen::only(rows(), B, Only::Management).unwrap();
        screen.act(B, Act::Delete);
        assert_eq!(screen.confirm(B, true), Some(Effect::Delete(B)));
        assert!(!screen.finished());
        assert_eq!(
            screen.layer(),
            Layer::Actions {
                id: B,
                focus: Act::Delete,
            },
        );

        screen.key(Key::Ok);
        assert_eq!(screen.confirm(B, true), Some(Effect::Delete(B)));
        screen.set_rows(vec![row(A, "First")]);
        assert!(screen.finished());
    }

    #[test]
    fn standalone_delete_returns_to_the_guide_and_ignores_stale_answers() {
        assert!(Screen::only(rows(), SourceId(999), Only::Delete).is_none());
        for cancel in [Key::Ok, Key::Back, Key::Menu] {
            let mut screen = Screen::only(rows(), B, Only::Delete).unwrap();
            assert!(!screen.finished());
            assert_eq!(
                screen.layer(),
                Layer::Confirm {
                    id: B,
                    delete: false
                }
            );
            assert_eq!(screen.confirm(A, true), None);
            assert_eq!(screen.key(cancel), None);
            assert!(screen.finished());
            assert_eq!(screen.confirm(B, true), None);
        }

        let mut screen = Screen::only(rows(), B, Only::Delete).unwrap();
        screen.key(Key::Down);
        assert_eq!(screen.key(Key::Ok), Some(Effect::Delete(B)));
        assert!(screen.finished());

        let mut screen = Screen::only(rows(), B, Only::Delete).unwrap();
        screen.set_rows(vec![row(A, "First")]);
        assert!(screen.finished());
        assert_eq!(screen.confirm(B, true), None);
    }

    #[test]
    fn rename_ignores_an_empty_or_unchanged_name() {
        let mut s = Screen::new(rows(), Some(A));
        s.act(A, Act::Rename);
        assert_eq!(s.editing().map(|e| e.text.as_str()), Some("First"));
        s.set_text("  ");
        assert_eq!(s.key(Key::Ok), None);
        assert_eq!(s.notice(), Some(Notice::NameEmpty));
        assert!(matches!(s.layer(), Layer::Actions { .. }));
        s.act(A, Act::Rename);
        assert_eq!(s.commit(), None, "unchanged");
        s.act(A, Act::Rename);
        s.set_text(" Evening ");
        assert_eq!(s.key(Key::Back), Some(Effect::Rename(A, "Evening".into())));
        assert_eq!(s.editing(), None);
        // Cancel changes nothing.
        s.act(A, Act::Rename);
        s.set_text("Other");
        s.cancel_edit();
        assert_eq!(s.editing(), None);
    }

    #[test]
    fn guide_sources_open_their_screen() {
        let mut s = Screen::new(rows(), Some(B));
        s.key(Key::Ok);
        assert_eq!(s.act(B, Act::Guides), Some(Effect::Guides(B)));
        // The actions stay under the screen: Back returns to them.
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: B,
                focus: Act::Guides
            }
        );
        assert!(plain_link("https://guide.example.test/a.xml.gz"));
        assert!(!plain_link("http://user:pass@guide.example.test/a.xml"));
        assert!(!plain_link("http://guide.example.test/a?token=x"));
    }

    #[test]
    fn taps_and_dismissals() {
        let mut s = Screen::new(rows(), Some(A));
        assert_eq!(s.tap(Item::Add), Some(Effect::Add));
        assert_eq!(s.tap(Item::Playlist(C)), None);
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: C,
                focus: Act::Show
            }
        );
        assert_eq!(s.dismiss(), None);
        assert_eq!((s.layer(), s.focus()), (Layer::List, Item::Playlist(C)));
        assert_eq!(s.dismiss(), None, "nothing to dismiss");
        // The playlist of an open sheet was deleted elsewhere.
        s.act(C, Act::Delete);
        s.set_rows(vec![row(A, "First")]);
        assert_eq!((s.layer(), s.focus()), (Layer::List, Item::Playlist(A)));
    }

    fn xtream_source() -> Source {
        use iptv_providers::Secret;
        use iptv_providers::model::{SourceConfig, XtreamCredentials};
        Source {
            name: "Second".into(),
            config: SourceConfig::Xtream(XtreamCredentials {
                server_url: "http://panel.example.test".into(),
                username: Secret::new("synthetic-user"),
                password: Secret::new("synthetic-pass"),
                user_agent: None,
            }),
        }
    }

    #[test]
    fn provider_details_are_checked_before_they_replace_the_stored_ones() {
        let mut rows = rows();
        rows[1].kind = SourceKind::Xtream;
        let mut s = Screen::new(rows, Some(B));
        s.key(Key::Ok);
        assert_eq!(s.act(B, Act::Details), Some(Effect::OpenDetails(B)));
        s.open_details(xtream_source());
        assert_eq!(s.layer(), Layer::Details { id: B });
        // Nothing changed: nothing to check.
        assert_eq!(s.check(), None);
        assert_eq!(s.notice(), Some(Notice::Unchanged));
        // The check button is last; above it, the password, which starts
        // empty; left empty, it stays.
        assert_eq!(s.details().unwrap().focus, None);
        s.key(Key::Up);
        s.key(Key::Ok);
        let e = s.editing().unwrap();
        assert_eq!((e.text.as_str(), e.prefilled), ("", false));
        assert_eq!(s.commit(), None);
        assert!(!s.details().unwrap().changed());
        s.edit_param(Param::Password);
        s.set_text("another-pass");
        s.key(Key::Ok);
        assert!(s.details().unwrap().changed());
        s.key(Key::Down);
        let Some(Effect::TryDetails(id, tried)) = s.key(Key::Ok) else {
            panic!("no check");
        };
        assert_eq!(id, B);
        assert_ne!(*tried, xtream_source());
        // While it is checked, a second check does nothing.
        assert_eq!(s.check(), None);
        // Refused: the form stays with the edits; saved: it closes.
        s.details_checked(B, false);
        assert!(s.details().unwrap().changed());
        assert!(s.check().is_some());
        s.details_checked(B, true);
        assert_eq!((s.layer(), s.details()), (Layer::List, None));
        // Back leaves the form without trying anything.
        s.act(B, Act::Details);
        s.open_details(xtream_source());
        assert_eq!(s.dismiss(), None, "a tap beside it keeps the edits");
        assert_eq!(s.key(Key::Back), None);
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: B,
                focus: Act::Details
            }
        );
    }

    #[test]
    fn a_linked_file_refreshes_and_a_saved_copy_offers_its_file_first() {
        let mut rows = rows();
        rows[0].from_file = true;
        rows[0].linked = true;
        rows[1].from_file = true;
        let mut s = Screen::new(rows, Some(A));
        let linked = s.acts(A);
        for act in [
            Act::Refresh,
            Act::RefreshInterval,
            Act::RefreshOnStart,
            Act::ChooseFile,
        ] {
            assert!(linked.contains(&act), "{act:?}");
        }
        assert!(!linked.contains(&Act::Details));
        let copy = s.acts(B);
        for act in [Act::Refresh, Act::RefreshInterval, Act::RefreshOnStart] {
            assert!(copy.contains(&act), "a saved copy still can {act:?}");
        }
        assert!(
            copy.iter().position(|act| *act == Act::ChooseFile)
                < copy.iter().position(|act| *act == Act::Refresh),
            "locating the file comes before refreshing the copy"
        );
        assert_eq!(
            copy.iter().filter(|act| **act == Act::ChooseFile).count(),
            1
        );
        assert_eq!(s.act(B, Act::ChooseFile), Some(Effect::ChooseFile(B)));
        assert_eq!(s.act(C, Act::ChooseFile), None, "a link has no file");
    }

    #[test]
    fn the_quick_menu_offers_a_files_action_next_to_refresh() {
        let mut rows = rows();
        rows[0].from_file = true;
        rows[0].linked = true;
        rows[1].from_file = true;
        for id in [A, B] {
            let s = Screen::only(
                rows.clone(),
                id,
                Only::Actions {
                    manual_order: false,
                },
            )
            .unwrap();
            let acts = s.acts(id);
            let refresh = acts.iter().position(|act| *act == Act::Refresh).unwrap();
            assert_eq!(acts.get(refresh + 1), Some(&Act::ChooseFile), "{acts:?}");
        }
        let s = Screen::only(
            rows,
            C,
            Only::Actions {
                manual_order: false,
            },
        )
        .unwrap();
        assert!(!s.acts(C).contains(&Act::ChooseFile), "a link has no file");
    }

    #[test]
    fn a_device_without_a_file_picker_offers_no_file_action() {
        let mut rows = rows();
        rows[0].from_file = true;
        rows[0].linked = true;
        rows[1].from_file = true;
        let mut s = Screen::new(rows.clone(), Some(B));
        assert!(s.open_actions(B, Act::ChooseFile));
        s.set_files(false);
        for id in [A, B] {
            let acts = s.acts(id);
            assert!(!acts.contains(&Act::ChooseFile), "{acts:?}");
            assert!(acts.contains(&Act::Refresh), "{acts:?}");
            assert!(!acts.contains(&Act::Details), "a file still has no link");
        }
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: B,
                focus: s.acts(B)[0]
            },
            "the focus leaves the action that went away"
        );
        assert_eq!(s.act(B, Act::ChooseFile), None);
        let mut quick = Screen::only(
            rows,
            A,
            Only::Actions {
                manual_order: false,
            },
        )
        .unwrap();
        quick.set_files(false);
        assert!(!quick.acts(A).contains(&Act::ChooseFile));
        quick.set_files(true);
        assert!(quick.acts(A).contains(&Act::ChooseFile));
    }

    #[test]
    fn user_agent_and_which_actions_a_playlist_has() {
        let mut rows = rows();
        rows[0].from_file = true;
        rows[1].kind = SourceKind::Stalker;
        rows[2].user_agent = Some("Synthetic/1".into());
        let mut s = Screen::new(rows, Some(A));
        assert!(!s.acts(A).contains(&Act::Details), "a file has no link");
        assert!(!s.acts(B).contains(&Act::UserAgent), "portals send none");
        s.act(C, Act::UserAgent);
        assert_eq!(s.editing().map(|e| e.text.as_str()), Some("Synthetic/1"));
        assert_eq!(s.commit(), None, "unchanged");
        s.act(C, Act::UserAgent);
        s.set_text(" ");
        assert_eq!(s.commit(), Some(Effect::SetUserAgent(C, None)));
        s.act(A, Act::UserAgent);
        s.set_text("Other/2");
        assert_eq!(
            s.commit(),
            Some(Effect::SetUserAgent(A, Some("Other/2".into())))
        );
    }

    #[test]
    fn only_playlists_with_movies_and_series_offer_their_import_switch() {
        let mut rows = rows();
        rows[1].kind = SourceKind::Xtream;
        rows[2].kind = SourceKind::Stalker;
        let mut s = Screen::new(rows, Some(A));
        assert!(!s.acts(A).contains(&Act::OnDemand), "M3U has none");
        assert!(s.acts(B).contains(&Act::OnDemand));
        assert!(s.acts(C).contains(&Act::OnDemand));
        assert_eq!(s.act(B, Act::OnDemand), Some(Effect::ToggleOnDemand(B)));
        // Another screen opens the actions at it; the actions stay open.
        let mut s = Screen::new(s.rows().to_vec(), Some(A));
        assert!(s.open_actions(C, Act::OnDemand));
        assert_eq!(s.focus(), Item::Playlist(C));
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: C,
                focus: Act::OnDemand
            }
        );
        assert_eq!(s.key(Key::Ok), Some(Effect::ToggleOnDemand(C)));
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: C,
                focus: Act::OnDemand
            }
        );
        // An act a playlist lacks focuses its first; a gone playlist, nothing.
        assert!(s.open_actions(A, Act::OnDemand));
        assert_eq!(
            s.layer(),
            Layer::Actions {
                id: A,
                focus: Act::Show
            }
        );
        assert!(!s.open_actions(SourceId(9), Act::OnDemand));
    }
    #[test]
    fn all_playlists_is_offered_with_another_enabled_one() {
        let mut s = Screen::new(rows(), Some(A));
        assert!(s.acts(A).contains(&Act::AllPlaylists));
        assert_eq!(s.act(A, Act::AllPlaylists), Some(Effect::AllPlaylists));
        assert_eq!(s.layer(), Layer::List);
        let s = Screen::new(vec![row(A, "First")], Some(A));
        assert!(!s.acts(A).contains(&Act::AllPlaylists));
    }

    #[test]
    fn individual_menu_targets_one_playlist_and_cycles_its_refresh_policy() {
        let mut screen = Screen::only(rows(), B, Only::Actions { manual_order: true }).unwrap();
        assert_eq!(
            screen.layer(),
            Layer::Actions {
                id: B,
                focus: Act::Rename
            }
        );
        let ordered = [
            Act::Rename,
            Act::Delete,
            Act::Refresh,
            Act::Hide,
            Act::RefreshInterval,
            Act::RefreshOnStart,
            Act::Reorder,
        ];
        assert_eq!(screen.acts(B), ordered);
        for expected in &ordered[1..] {
            screen.key(Key::Down);
            assert_eq!(
                screen.layer(),
                Layer::Actions {
                    id: B,
                    focus: *expected
                }
            );
        }
        for expected in ordered.iter().rev().skip(1) {
            screen.key(Key::Up);
            assert_eq!(
                screen.layer(),
                Layer::Actions {
                    id: B,
                    focus: *expected
                }
            );
        }
        let mut policy = iptv_library::SourcePolicy::default();
        for seconds in [3600, 21600, 43200, 86400, 0] {
            let Some(Effect::Policy(B, edit)) = screen.act(B, Act::RefreshInterval) else {
                panic!("missing interval edit")
            };
            edit.apply(&mut policy);
            assert_eq!(policy.refresh_seconds, seconds);
        }
        let Some(Effect::Policy(B, startup)) = screen.act(B, Act::RefreshOnStart) else {
            panic!("missing startup edit")
        };
        startup.apply(&mut policy);
        assert!(!policy.refresh_on_start);
        assert!(policy.enabled);
        let sorted = Screen::only(
            rows(),
            B,
            Only::Actions {
                manual_order: false,
            },
        )
        .unwrap();
        assert!(!sorted.acts(B).contains(&Act::Reorder));
        screen.set_rows(vec![row(B, "Remaining")]);
        assert!(!screen.acts(B).contains(&Act::Reorder));
        let mut hidden = row(B, "Hidden");
        hidden.policy.enabled = false;
        screen.set_rows(vec![hidden]);
        assert_eq!(
            screen.acts(B),
            [
                Act::Rename,
                Act::Delete,
                Act::Refresh,
                Act::RefreshInterval,
                Act::RefreshOnStart,
            ]
        );
        assert_eq!(screen.act(B, Act::Hide), None);
    }

    #[test]
    fn settings_picker_returns_to_settings_after_managing_the_selected_source() {
        let mut picker = Screen::settings_picker(rows());
        assert_eq!(
            picker.items(),
            [Item::Playlist(A), Item::Playlist(B), Item::Playlist(C)]
        );
        assert!(!picker.finished());
        picker.tap(Item::Playlist(B));
        assert_eq!(picker.opened_for(), Some(Only::Management));
        assert!(picker.acts(B).contains(&Act::Guides));
        picker.key(Key::Back);
        assert!(picker.finished());
        assert!(Screen::settings_picker(vec![]).finished());
    }

    #[test]
    fn a_screen_opened_for_one_task_finishes_with_it() {
        // Actions from the settings: Back ends them.
        let mut s = Screen::only(rows(), B, Only::Actions { manual_order: true }).unwrap();
        assert!(matches!(s.layer(), Layer::Actions { id: B, .. }));
        assert!(!s.finished());
        s.key(Key::Back);
        assert!(s.finished());
        // Rename: the entry is open at once; keeping a new name ends it.
        let mut s = Screen::only(rows(), B, Only::Rename).unwrap();
        assert_eq!(s.editing().map(|e| e.kind), Some(EditKind::Rename));
        s.set_text("Renamed");
        assert_eq!(s.commit(), Some(Effect::Rename(B, "Renamed".into())));
        assert!(s.finished());
        // An empty name says why and stays.
        let mut s = Screen::only(rows(), B, Only::Rename).unwrap();
        s.set_text("  ");
        assert_eq!(s.commit(), None);
        assert!(!s.finished());
        // The full screen never finishes on its own.
        let mut s = Screen::new(rows(), Some(A));
        s.key(Key::Ok);
        s.key(Key::Back);
        assert!(!s.finished());
    }
}

impl std::fmt::Debug for Editing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Editing")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("text", &"[redacted]")
            .field("prefilled", &self.prefilled)
            .finish()
    }
}

#[cfg(test)]
mod editing_diagnostic_regression {
    use super::*;
    #[test]
    fn raw_edit_text_is_redacted() {
        let editing = Editing {
            id: SourceId(1),
            kind: EditKind::Rename,
            text: "synthetic-private-marker".into(),
            prefilled: false,
        };
        assert!(!format!("{editing:?}").contains("synthetic-private-marker"));
    }
}
