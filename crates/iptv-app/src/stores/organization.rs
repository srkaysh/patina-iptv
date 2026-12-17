//! Feature store for channel, group, favorite, and playlist organization.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use iptv_core::organization::{
    Block, BlockKind, BlockReading, BlockToggle, Blocks, Edit as CoreEdit, Item, Sort,
};
use iptv_core::reorder::MoveTarget;
use iptv_library::{OrganizationScope as Kind, Playlist, SourceId};
use iptv_nav::Action;
use iptv_presentation::lists::ListId;
use iptv_presentation::organization::{
    Action as Edit, Editor, Items, LEAVE_CHOICES, Mode, Open, OrderSave, Placement, Scope,
    step_choice,
};
use iptv_presentation::reorder::{Key, LeaveChoice, Outcome};
use nsh_core::prelude::*;

use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};

/// Narrow save error for playlist sort/reorder operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OrgSaveError {
    ParentalLocked,
    Storage,
    Durability,
    Invalid(String),
    Other,
}

/// View-level metadata bundled into one read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OrgViewMeta {
    pub(crate) drag_editing: bool,
    pub(crate) is_desktop: bool,
    pub(crate) is_top_overlay: bool,
    pub(crate) panel_scope_name: String,
}

/// Narrow runtime/host/settings port for [`OrganizationStore`].
pub(crate) trait OrganizationPort {
    fn load_items(
        &self,
        source: SourceId,
        kind: Kind,
        favorites: Vec<String>,
        order: Option<Sort>,
    ) -> BoxFuture<Result<Items, ()>>;
    fn playlists(&self) -> Result<Vec<Playlist>, ()>;
    fn playlists_by_hand(&self) -> bool;
    fn check_playlist_sort_write(&self) -> Result<(), OrgSaveError>;
    fn set_playlist_sort_manual(&self) -> BoxFuture<Result<(), OrgSaveError>>;
    fn reorder_playlists(&self, ids: Vec<SourceId>) -> BoxFuture<Result<(), OrgSaveError>>;
    fn save_favorite_order(
        &self,
        playlist: Option<SourceId>,
        order: Vec<String>,
    ) -> BoxFuture<Result<(), ()>>;
    fn reset_favorite_order(&self, source: SourceId) -> BoxFuture<Result<(), ()>>;
    fn rebased_favorite_order(&self, draft: &[String]) -> Vec<String>;
    #[allow(clippy::too_many_arguments)]
    fn save_organization_order(
        &self,
        source: SourceId,
        kind: Kind,
        original: Vec<String>,
        order: Vec<String>,
        expected_sort: Sort,
        from_custom: bool,
    ) -> BoxFuture<Result<(), ()>>;
    #[allow(clippy::too_many_arguments)]
    fn edit_organization(
        &self,
        source: SourceId,
        kind: Kind,
        items: Vec<Item>,
        item: Item,
        edit: CoreEdit,
        selected: BTreeSet<String>,
    ) -> BoxFuture<Result<(), ()>>;
    fn set_organization_sort(
        &self,
        source: SourceId,
        kind: Kind,
        sort: Sort,
    ) -> BoxFuture<Result<(), ()>>;
    fn rename_organization_item(
        &self,
        source: SourceId,
        kind: Kind,
        id: String,
        name: String,
        incarnation: String,
    ) -> BoxFuture<Result<(), ()>>;
    fn set_guide_block(
        &self,
        source: SourceId,
        kind: BlockKind,
        id: String,
        blocked: bool,
    ) -> BoxFuture<Result<(), ()>>;
    fn guide_blocks(&self, source: SourceId) -> BoxFuture<Result<Blocks, ()>>;
    fn organization_changed(&self, source: SourceId);
    fn notify_save_error(&self, error: OrgSaveError, playlist_sort_fallback: bool);
    fn drag_editing(&self) -> bool;
    fn is_desktop(&self) -> bool;
    fn channel_name(&self, channel: usize) -> String;
    fn channel_playlist(&self, channel: usize) -> Option<String>;
    fn favorites_ordered_keys(&self) -> Vec<String>;
}

/// Cross-feature hooks needed by [`OrganizationStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct OrganizationHooks {
    pub(crate) settings_guarded: Rc<dyn Fn(Box<dyn FnOnce()>)>,
    pub(crate) reorder_favorite: Rc<dyn Fn(&str, usize)>,
    pub(crate) prepare_playlist_reorder: Rc<dyn Fn()>,
    pub(crate) prepare_group_reorder: Rc<dyn Fn(&ListId)>,
    pub(crate) prepare_context_reorder:
        Rc<dyn Fn(&Scope, &ListId, Option<&str>) -> (Placement, HashMap<String, usize>)>,
    pub(crate) guide_order_keys: Rc<dyn Fn(&Scope, &ListId) -> HashMap<String, usize>>,
    pub(crate) reorder_placement: Rc<dyn Fn(&Kind, ListId) -> Placement>,
    pub(crate) open_groups_on_close: Rc<dyn Fn()>,
    pub(crate) entry_name: Rc<dyn Fn(&ListId) -> String>,
    pub(crate) is_top_overlay: Rc<dyn Fn() -> bool>,
}

struct OrganizationDeps {
    port: Rc<dyn OrganizationPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    keyboard: Rc<dyn KeyboardPort>,
    hooks: OrganizationHooks,
}

/// Store for channel, group, favorite, and playlist organization.
#[derive(Clone, Copy)]
pub(crate) struct OrganizationStore {
    owner: Owner,
    open: Signal<Option<Open>>,
    epoch: Stored<u64>,
    source_incarnation: Stored<Option<String>>,
    settings_revision: Signal<u64>,
    deps: Stored<OrganizationDeps>,
}

pub(crate) fn block_kind(kind: &Kind) -> BlockKind {
    if *kind == Kind::Groups {
        BlockKind::Group
    } else {
        BlockKind::Channel
    }
}

pub(crate) fn block_state(state: &Open, id: &str) -> Block {
    let Some(kind) = state.kind() else {
        return Block::None;
    };
    match block_kind(kind) {
        BlockKind::Group if state.blocks.groups.contains(id) => Block::Group,
        BlockKind::Group => Block::None,
        BlockKind::Channel => state.blocks.channel(id),
    }
}

/// How the block of row `id` of the open list reads: the one place the
/// editor's block inputs (the list's kind and the loaded blocks) are read.
pub(crate) fn block_reading(state: &Open, id: &str) -> BlockReading {
    state.kind().map_or(BlockReading::Unblocked, |kind| {
        BlockReading::of(block_kind(kind), block_state(state, id))
    })
}

pub(crate) fn is_contents_hidden(screen: &Open) -> bool {
    screen.bulk_visibility.is_some()
        || screen.editor.action.is_some()
        || screen.editor.text.is_some()
        || screen.editor.sort_focus.is_some()
        || screen
            .editor
            .reorder
            .as_ref()
            .is_some_and(|order| order.is_confirming())
}

impl OrganizationStore {
    pub(crate) fn new(
        port: impl OrganizationPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        keyboard: impl KeyboardPort + 'static,
        hooks: OrganizationHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            open: signal(None),
            epoch: stored(0),
            source_incarnation: stored(None),
            settings_revision: signal(0),
            deps: stored(OrganizationDeps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                keyboard: Rc::new(keyboard),
                hooks,
            }),
        }
    }

    fn port(&self) -> Rc<dyn OrganizationPort> {
        self.deps.with(|d| Rc::clone(&d.port))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.deps.with(|d| Rc::clone(&d.tasks))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.deps.with(|d| Rc::clone(&d.notices))
    }

    fn keyboard(&self) -> Rc<dyn KeyboardPort> {
        self.deps.with(|d| Rc::clone(&d.keyboard))
    }

    fn hooks(&self) -> OrganizationHooks {
        self.deps.with(|d| d.hooks.clone())
    }

    fn state<R>(&self, f: impl FnOnce(&Open) -> R) -> Option<R> {
        self.open.with(|s| s.as_ref().map(f))
    }

    fn update(&self, f: impl FnOnce(&mut Open)) {
        self.open.update(|s| {
            if let Some(s) = s {
                f(s);
            }
        });
    }

    fn open_state(&self, next: Open) -> u64 {
        let generation = self.epoch.with(|e| {
            *e += 1;
            *e
        });
        self.source_incarnation.with(|slot| *slot = None);
        self.open.set(Some(next));
        generation
    }

    fn current_epoch(&self) -> u64 {
        self.epoch.try_with(|e| *e).unwrap_or(0)
    }

    fn still_open(&self, generation: u64) -> bool {
        self.owner.is_live()
            && self.epoch.try_with(|e| *e) == Some(generation)
            && self.open.with_untracked(Option::is_some)
    }

    fn placement(&self) -> Placement {
        self.state(|s| s.placement.clone()).unwrap_or_default()
    }

    fn reordering(&self) -> bool {
        self.state(|s| s.editor.reorder.is_some()).unwrap_or(false)
    }

    fn confirming_order(&self) -> bool {
        self.state(|s| {
            s.editor
                .reorder
                .as_ref()
                .is_some_and(|order| order.is_confirming())
        })
        .unwrap_or(false)
    }

    pub(crate) fn open(&self, source: SourceId, kind: Kind, focus: Option<String>) {
        self.open_with(source, kind, focus, Mode::Options, None, Placement::Screen);
    }

    pub(crate) fn open_mode(
        &self,
        source: SourceId,
        kind: Kind,
        focus: Option<String>,
        mode: Mode,
    ) {
        let initial = (mode == Mode::Options).then_some(Edit::Visibility);
        self.open_with(source, kind, focus, mode, initial, Placement::Screen);
    }

    pub(crate) fn rename_group(&self, source: SourceId, incarnation: String, id: String) {
        let restore_name = matches!(Kind::group_channels(&id), Kind::GroupChannels(_));
        self.open_with_incarnation(
            source,
            Kind::Groups,
            Some(id),
            Mode::Options,
            Some(Edit::Rename),
            Placement::RenameGroup { restore_name },
            Some(incarnation),
        );
    }

    pub(crate) fn rename_channel(&self, channel: iptv_search::ChannelId, name: String) {
        let (Some(source), Some(incarnation)) = (channel.source, channel.incarnation()) else {
            return;
        };
        let placement = Placement::RenameChannel {
            incarnation: incarnation.to_owned(),
            edited: false,
        };
        let id = channel.content;
        let mut editor = Editor::new(
            vec![Item {
                id: id.clone(),
                name: name.clone(),
                hidden: false,
            }],
            Some(id),
        );
        editor.text = Some(name);
        self.open_state(Open::with_editor(
            Some(Scope::Playlist(SourceId(source), Kind::Channels)),
            editor,
            placement,
        ));
    }

    pub(crate) fn open_playlist_reorder(&self, preferred: Option<SourceId>) {
        let Ok(playlists) = self.port().playlists() else {
            return;
        };
        if playlists.is_empty()
            || (preferred.is_none() && (playlists.len() < 2 || !self.port().playlists_by_hand()))
        {
            return;
        }
        let rows = playlists
            .into_iter()
            .map(|p| Item {
                id: p.id.0.to_string(),
                name: p.name,
                hidden: !p.policy.enabled,
            })
            .collect();
        let mut editor = Editor::new(rows, preferred.map(|id| id.0.to_string()));
        editor.start_reorder(|_| true);
        let hooks = self.hooks();
        let store = *self;
        batch(|| {
            (hooks.prepare_playlist_reorder)();
            store.open_state(Open::with_editor(None, editor, Placement::Groups));
        });
    }

    pub(crate) fn open_group_reorder(&self, source: SourceId, focus: Option<String>, list: ListId) {
        let hooks = self.hooks();
        let store = *self;
        batch(|| {
            (hooks.prepare_group_reorder)(&list);
            store.open_with(
                source,
                Kind::Groups,
                focus,
                Mode::Reorder,
                None,
                Placement::Groups,
            );
        });
    }

    pub(crate) fn open_context_reorder(&self, scope: Scope, focus: Option<String>, list: ListId) {
        let hooks = self.hooks();
        let port = self.port();
        let store = *self;
        batch(|| {
            let (placement, keys) =
                (hooks.prepare_context_reorder)(&scope, &list, focus.as_deref());
            let Scope::Playlist(source, kind) = scope else {
                let rows = port
                    .favorites_ordered_keys()
                    .into_iter()
                    .filter_map(|id| {
                        let name = port.channel_name(*keys.get(&id)?);
                        Some(Item {
                            id,
                            name,
                            hidden: false,
                        })
                    })
                    .collect();
                store.open_state(Open::all_favorites(Mode::Reorder, placement));
                store.update(|state| {
                    state.load(
                        Items {
                            rows,
                            sort: Sort::Manual,
                            blocks: Default::default(),
                        },
                        focus,
                        Mode::Reorder,
                        None,
                        Some(&keys),
                    );
                });
                return;
            };
            store.open_with(source, kind, focus, Mode::Reorder, None, placement);
        });
    }

    pub(crate) fn open_sort(&self, source: SourceId, kind: Kind, list: Option<ListId>) {
        self.open_with(
            source,
            kind,
            None,
            Mode::Options,
            Some(Edit::SortOptions),
            list.map_or(Placement::Screen, Placement::Sort),
        );
    }

    fn open_with(
        &self,
        source: SourceId,
        kind: Kind,
        focus: Option<String>,
        mode: Mode,
        initial: Option<Edit>,
        placement: Placement,
    ) {
        self.open_with_incarnation(source, kind, focus, mode, initial, placement, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn open_with_incarnation(
        &self,
        source: SourceId,
        kind: Kind,
        focus: Option<String>,
        mode: Mode,
        initial: Option<Edit>,
        placement: Placement,
        captured_incarnation: Option<String>,
    ) {
        let generation = self.open_state(Open::new(source, kind.clone(), mode, placement));
        let store = *self;
        let port = self.port();
        let incarnation = captured_incarnation.or_else(|| {
            port.playlists().ok().and_then(|rows| {
                rows.into_iter()
                    .find(|playlist| playlist.id == source)
                    .map(|playlist| playlist.incarnation)
            })
        });
        self.source_incarnation.with(|slot| *slot = incarnation);
        let hooks = self.hooks();
        let favorites = port.favorites_ordered_keys();
        self.tasks().spawn(Box::pin(async move {
            let custom = initial == Some(Edit::Sort(Sort::Manual));
            let loaded = port
                .load_items(
                    source,
                    kind.clone(),
                    favorites,
                    custom.then_some(Sort::Manual),
                )
                .await;
            if !store.still_open(generation) {
                return;
            }
            match loaded {
                Ok(loaded) => {
                    if initial == Some(Edit::Rename)
                        && !loaded
                            .rows
                            .iter()
                            .any(|item| Some(&item.id) == focus.as_ref())
                    {
                        store.close();
                        return;
                    }
                    store.update(|state| {
                        let guide_keys = match &state.placement {
                            Placement::Guide { list, .. } if mode == Mode::Reorder => Some((hooks
                                .guide_order_keys)(
                                &Scope::Playlist(source, kind.clone()),
                                list,
                            )),
                            _ => None,
                        };
                        state.load(loaded, focus, mode, initial, guide_keys.as_ref());
                    });
                }
                Err(()) => {
                    store.close();
                }
            }
        }));
    }

    pub(crate) fn set_block(&self, source: SourceId, kind: BlockKind, id: String, blocked: bool) {
        let generation = self.current_epoch();
        let store = *self;
        let port = self.port();
        let notices = self.notices();
        self.tasks().spawn(Box::pin(async move {
            if port
                .set_guide_block(source, kind, id, blocked)
                .await
                .is_err()
            {
                notices.notify(StoreNotice::ChangeSaveFailed);
                if store.still_open(generation) {
                    store.update(Open::finish_save);
                }
                return;
            }
            notices.notify(if blocked {
                StoreNotice::ParentalBlocked
            } else {
                StoreNotice::ParentalUnblocked
            });
            port.organization_changed(source);
            if !store.still_open(generation) {
                return;
            }
            let blocks = port.guide_blocks(source).await;
            if !store.still_open(generation) {
                return;
            }
            match blocks {
                Ok(blocks) => store.update(|state| state.finish_block(blocks)),
                Err(()) => {
                    store.close();
                    notices.notify(StoreNotice::ListReloadFailed);
                }
            }
        }));
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.with(Option::is_some)
    }

    fn close(&self) {
        if self.state(|s| {
            matches!(
                s.placement,
                Placement::Guide {
                    return_to_groups: true,
                    ..
                }
            )
        }) == Some(true)
        {
            (self.hooks().open_groups_on_close)();
        }
        self.epoch.with(|e| *e += 1);
        self.open.set(None);
        self.keyboard().dismiss_keyboard();
    }

    pub(crate) fn back(&self) -> bool {
        if self.state(|s| s.saving).unwrap_or(false) {
            return true;
        }
        if self.state(|s| s.bulk_visibility.is_some()) == Some(true) {
            self.update(|s| {
                s.dismiss_bulk_visibility();
            });
            return true;
        }
        if matches!(
            self.placement(),
            Placement::Sort(_) | Placement::RenameGroup { .. } | Placement::RenameChannel { .. }
        ) {
            self.close();
            return true;
        }
        if self.reordering() {
            self.reorder_key(Key::Back);
            return true;
        }
        let mut should_close = false;
        self.update(|s| should_close = !s.editor.back());
        self.keyboard().dismiss_keyboard();
        if should_close {
            self.close();
        }
        true
    }

    pub(crate) fn key(&self, action: Action) {
        if self.state(|s| s.saving).unwrap_or(false) {
            return;
        }
        if let Some((_, focus_confirm)) = self.state(|s| s.bulk_visibility).flatten() {
            match action {
                Action::MoveUp | Action::MoveDown => {
                    self.update(|s| s.focus_bulk_visibility(action == Action::MoveDown));
                }
                Action::Select => self.resolve_bulk_visibility(focus_confirm),
                Action::Back => self.resolve_bulk_visibility(false),
                _ => {}
            }
            return;
        }
        if self.reordering() {
            if self.confirming_order() {
                match action {
                    Action::MoveUp | Action::MoveDown => self.update(|s| {
                        let by = if action == Action::MoveUp { -1 } else { 1 };
                        s.editor.leave_choice =
                            step_choice(&LEAVE_CHOICES, s.editor.leave_choice, by);
                    }),
                    Action::Select => {
                        if let Some(choice) = self.state(|s| s.editor.leave_choice) {
                            self.resolve_order(choice);
                        }
                    }
                    Action::Back => self.resolve_order(LeaveChoice::Stay),
                    _ => {}
                }
            } else if let Some(key) = match action {
                Action::MoveUp => Some(Key::Up),
                Action::MoveDown => Some(Key::Down),
                Action::MoveLeft => Some(Key::Left),
                Action::MoveRight => Some(Key::Right),
                Action::Select => Some(Key::Ok),
                Action::Back => Some(Key::Back),
                _ => None,
            } {
                self.reorder_key(key);
            }
            return;
        }
        match action {
            Action::MoveUp => self.update(|s| s.editor.step(-1)),
            Action::MoveDown => self.update(|s| s.editor.step(1)),
            Action::Back => {
                self.back();
            }
            Action::Select => {
                if let Some(sort) = self.state(|s| s.editor.sort_focus).flatten() {
                    self.perform(Edit::Sort(sort));
                    return;
                }
                match self.state(|s| s.editor.mode) {
                    Some(Mode::Visibility) => return self.perform(Edit::Visibility),
                    Some(Mode::Blocking) => return self.perform(Edit::Blocking),
                    _ => {}
                }
                if self.state(|s| s.editor.text.is_some()).unwrap_or(false) {
                    self.commit_text();
                    return;
                }
                if let Some(edit) = self.state(|s| s.editor.action).flatten() {
                    self.perform(edit);
                } else {
                    self.update(|s| {
                        if let Some(id) = s.editor.focus.clone() {
                            s.editor.open_actions(id);
                        }
                    });
                }
            }
            _ => {}
        }
    }

    fn reorder_key(&self, key: Key) {
        if self.state(|s| s.dragging) == Some(true) {
            return;
        }
        if self.confirming_order() && key == Key::Back {
            self.resolve_order(LeaveChoice::Stay);
            return;
        }
        let drag_editing = self.port().drag_editing();
        let mut outcome = Outcome::Ignored;
        self.update(|s| outcome = s.reorder_key(key, key == Key::Back && drag_editing));
        if matches!(outcome, Outcome::Done(_)) {
            self.close();
        }
    }

    pub(crate) fn resolve_order(&self, choice: LeaveChoice) {
        if choice == LeaveChoice::Save {
            self.save_order();
            return;
        }
        let mut outcome = Outcome::Ignored;
        self.update(|s| outcome = s.resolve_order(choice));
        if matches!(outcome, Outcome::Done(_)) {
            self.close();
        }
    }

    pub(crate) fn save_order(&self) {
        if self.state(|s| s.scope.is_none()) == Some(true) {
            let generation = self.current_epoch();
            let store = *self;
            (self.hooks().settings_guarded)(Box::new(move || {
                if !store.still_open(generation) {
                    return;
                }
                if !store.port().playlists_by_hand()
                    && let Err(error) = store.port().check_playlist_sort_write()
                {
                    store.port().notify_save_error(error, false);
                    return;
                }
                store.persist_order();
            }));
        } else {
            self.persist_order();
        }
    }

    fn check_playlist_order_catalog(&self) -> bool {
        let valid = self.port().playlists().is_ok_and(|rows| {
            untracked(|| {
                self.state(|s| {
                    if let Some(saved) = &s.saved_playlist_positions {
                        let saved: HashSet<_> = saved.iter().copied().collect();
                        rows.len() == saved.len() && rows.iter().all(|p| saved.contains(&p.id))
                    } else {
                        rows.iter().map(|p| p.id.0.to_string()).eq(s
                            .editor
                            .items
                            .iter()
                            .map(|item| item.id.clone()))
                    }
                })
            }) == Some(true)
        });
        if !valid {
            untracked(|| self.close());
            self.notices().notify(StoreNotice::ListReloadFailed);
        }
        valid
    }

    fn persist_order(&self) {
        let mut draft = None;
        self.update(|s| draft = s.begin_order_save());
        let Some(draft) = draft else { return };
        if matches!(draft, OrderSave::Unchanged) {
            self.close();
            return;
        }
        let playlists = matches!(&draft, OrderSave::Playlists { .. });
        if playlists && !self.check_playlist_order_catalog() {
            return;
        }
        let generation = self.current_epoch();
        let store = *self;
        let port = self.port();
        let notices = self.notices();
        self.tasks().spawn(Box::pin(async move {
            let mut saved_positions = None;
            let result = match draft {
                OrderSave::Playlists {
                    already_saved: true,
                    ..
                } => Ok(()),
                OrderSave::Playlists {
                    ids,
                    already_saved: false,
                } => {
                    let res = port.reorder_playlists(ids.clone()).await;
                    if res.is_ok() {
                        saved_positions = Some(ids);
                    }
                    res
                }
                OrderSave::Favorites { playlist, order } => port
                    .save_favorite_order(playlist, order)
                    .await
                    .map_err(|()| OrgSaveError::Other),
                OrderSave::Pending {
                    source,
                    kind,
                    original,
                    order,
                    expected_sort,
                    from_custom,
                } => {
                    let res = port
                        .save_organization_order(
                            source,
                            kind,
                            original,
                            order,
                            expected_sort,
                            from_custom,
                        )
                        .await;
                    if res.is_ok() {
                        port.organization_changed(source);
                    }
                    res.map_err(|()| OrgSaveError::Other)
                }
                OrderSave::Unchanged => return,
            };
            if result.is_ok()
                && playlists
                && !port.playlists_by_hand()
                && let Err(error) = port.set_playlist_sort_manual().await
            {
                if !store.still_open(generation) {
                    return;
                }
                match error {
                    OrgSaveError::Durability => {
                        port.notify_save_error(OrgSaveError::Durability, false);
                    }
                    other => {
                        store.update(|s| {
                            if let Some(positions) = saved_positions {
                                s.saved_playlist_positions = Some(positions);
                                if let Some(order) = &mut s.editor.reorder {
                                    order.mark_saved();
                                }
                            }
                            s.finish_save();
                        });
                        if !store.check_playlist_order_catalog() {
                            return;
                        }
                        port.notify_save_error(other, true);
                        return;
                    }
                }
            }
            if !store.still_open(generation) {
                return;
            }
            match result {
                Ok(()) => store.close(),
                Err(error) => {
                    store.update(Open::finish_save);
                    if playlists && matches!(error, OrgSaveError::ParentalLocked) {
                        port.notify_save_error(OrgSaveError::ParentalLocked, false);
                    } else {
                        notices.notify(StoreNotice::ChangeSaveFailed);
                    }
                }
            }
        }));
    }

    pub(crate) fn perform(&self, edit: Edit) {
        if matches!(edit, Edit::HideAll | Edit::ShowAll) {
            self.update(|s| s.request_bulk_visibility(edit));
            return;
        }
        self.apply_edit(edit);
    }

    pub(crate) fn resolve_bulk_visibility(&self, confirm: bool) {
        let mut requested = None;
        self.update(|s| requested = s.dismiss_bulk_visibility());
        if let Some(edit) = requested.filter(|_| confirm) {
            self.apply_edit(edit);
        }
    }

    pub(crate) fn activate_row(&self, id: String) {
        let mut edit = None;
        self.update(|s| edit = s.activate_row(id));
        if let Some(edit) = edit {
            self.perform(edit);
        }
    }

    fn apply_edit(&self, edit: Edit) {
        let generation = self.current_epoch();
        let Some(s) = self.state(|s| (!s.saving).then(|| s.clone())).flatten() else {
            return;
        };
        let step = edit.edit().and_then(MoveTarget::of);
        if s.favorites()
            && let Some(step) = step
        {
            let Some(item) = s.editor.focused().cloned() else {
                return;
            };
            let keys = self.port().favorites_ordered_keys();
            let Some(at) = keys.iter().position(|key| key == &item.id) else {
                return;
            };
            let to = step.resolve(at, keys.len());
            // An edge move changes nothing: no write (every list alike).
            if to == at {
                return;
            }
            (self.hooks().reorder_favorite)(&item.id, to);
            self.finish(
                &s,
                generation,
                Ok(()),
                self.port(),
                self.notices(),
                self.tasks(),
            );
            return;
        }
        let Some((source, scope_kind)) = s.playlist() else {
            return;
        };
        if let Edit::Sort(sort) = edit {
            if sort == Sort::Manual {
                let placement = match s.placement {
                    Placement::Sort(list) => (self.hooks().reorder_placement)(&scope_kind, list),
                    _ => Placement::Screen,
                };
                self.open_with(
                    source,
                    scope_kind,
                    s.editor.focus,
                    Mode::Reorder,
                    Some(Edit::Sort(Sort::Manual)),
                    placement,
                );
            } else {
                self.store_sort(&s, generation, sort);
            }
            return;
        }
        let Some(item) = s.editor.focused().cloned() else {
            return;
        };
        match edit {
            Edit::Blocking => {
                let kind = block_kind(&scope_kind);
                let BlockToggle::Set { blocked } = block_reading(&s, &item.id).toggle() else {
                    self.notices().notify(StoreNotice::ChannelBlockedByGroup);
                    return;
                };
                self.update(Open::begin_block);
                self.set_block(source, kind, item.id, blocked);
                return;
            }
            Edit::Channels => {
                let kind = Kind::group_channels(&item.id);
                self.open(source, kind, None);
                return;
            }
            Edit::SortChannels => {
                self.open_sort(source, Kind::group_channels(&item.id), None);
                return;
            }
            Edit::Reorder => {
                self.update(|s| s.editor.start_reorder(|_| true));
                return;
            }
            Edit::SortOptions => {
                self.update(|s| s.editor.sort_focus = Some(s.editor.sort));
                return;
            }
            _ => {}
        }
        if edit == Edit::Rename {
            self.update(|s| s.editor.text = Some(item.name));
            return;
        }
        if edit == Edit::Select {
            self.update(|s| s.editor.toggle_selection());
            return;
        }
        // An edge move (the first row up, the last row down) changes nothing,
        // so it is a no-op with no write in every list.
        if let Some(step) = step {
            let Some(at) = s.editor.focus_index() else {
                return;
            };
            if step.resolve(at, s.editor.items.len()) == at {
                return;
            }
        }
        let store = *self;
        let port = self.port();
        let notices = self.notices();
        let tasks = self.tasks();
        if scope_kind == Kind::Favorites && edit == Edit::ResetOrder {
            let reset = port.reset_favorite_order(source);
            self.update(Open::begin_save);
            self.tasks().spawn(Box::pin(async move {
                let result = reset.await;
                if store.still_open(generation) {
                    store.finish(&s, generation, result, port, notices, tasks);
                } else if result.is_err() {
                    notices.notify(StoreNotice::ChangeSaveFailed);
                }
            }));
            return;
        }
        if (s.editor.sort != Sort::Manual || scope_kind == Kind::Groups)
            && let Some(step) = step
        {
            let original: Vec<_> = s.editor.items.iter().map(|item| item.id.clone()).collect();
            let mut order = original.clone();
            let Some(at) = s.editor.focus_index() else {
                return;
            };
            let to = step.resolve(at, order.len());
            let id = order.remove(at);
            order.insert(to, id);
            self.update(Open::begin_save);
            self.tasks().spawn(Box::pin(async move {
                let result = port
                    .save_organization_order(
                        source,
                        scope_kind,
                        original,
                        order,
                        s.editor.sort,
                        false,
                    )
                    .await;
                store.finish(&s, generation, result, port, notices, tasks);
            }));
            return;
        }
        if s.editor.sort != Sort::Manual && edit == Edit::ResetOrder {
            self.store_sort(&s, generation, Sort::Provider);
            return;
        }
        if edit == Edit::ResetName {
            let Some(incarnation) = self.source_incarnation.with(|inc| inc.clone()) else {
                self.finish(&s, generation, Err(()), port, notices, tasks);
                return;
            };
            self.update(Open::begin_save);
            self.tasks().spawn(Box::pin(async move {
                let result = port
                    .rename_organization_item(
                        source,
                        scope_kind,
                        item.id,
                        String::new(),
                        incarnation,
                    )
                    .await;
                store.finish(&s, generation, result, port, notices, tasks);
            }));
            return;
        }
        let Some(core_edit) = edit.edit() else {
            return;
        };
        self.update(Open::begin_save);
        let finished = s.clone();
        self.tasks().spawn(Box::pin(async move {
            let result = port
                .edit_organization(
                    source,
                    scope_kind,
                    s.editor.items,
                    item,
                    core_edit,
                    s.editor.selected,
                )
                .await;
            store.finish(&finished, generation, result, port, notices, tasks);
        }));
    }

    fn store_sort(&self, s: &Open, generation: u64, sort: Sort) {
        let Some((source, kind)) = s.playlist() else {
            return;
        };
        let expected = s.clone();
        self.update(Open::begin_save);
        let store = *self;
        let port = self.port();
        let notices = self.notices();
        let tasks = self.tasks();
        self.tasks().spawn(Box::pin(async move {
            let result = port.set_organization_sort(source, kind, sort).await;
            if store.still_open(generation) && result.is_ok() {
                if matches!(expected.placement, Placement::Sort(_)) {
                    store.close();
                    port.organization_changed(source);
                    return;
                }
                store.update(|s| s.editor.sort_focus = None);
            }
            store.finish(&expected, generation, result, port, notices, tasks);
        }));
    }

    fn finish(
        &self,
        s: &Open,
        generation: u64,
        result: Result<(), ()>,
        port: Rc<dyn OrganizationPort>,
        notices: Rc<dyn NoticePort>,
        tasks: Rc<dyn TaskPort>,
    ) {
        if result.is_err() {
            if self.still_open(generation) {
                self.update(Open::finish_save);
            }
            notices.notify(StoreNotice::ChangeSaveFailed);
            return;
        }
        let Some((source, kind)) = s.playlist() else {
            return;
        };
        if matches!(
            s.placement,
            Placement::RenameGroup { .. } | Placement::RenameChannel { .. }
        ) {
            if self.still_open(generation) {
                self.close();
            }
            port.organization_changed(source);
            return;
        }
        if !self.still_open(generation) {
            port.organization_changed(source);
            return;
        }
        let expected = s.clone();
        let store = *self;
        let favorites = port.favorites_ordered_keys();
        tasks.spawn(Box::pin(async move {
            let loaded = port.load_items(source, kind, favorites, None).await;
            if store.still_open(generation) {
                store.update(|s| s.finish_edit(&expected, loaded.ok()));
            }
            port.organization_changed(source);
        }));
    }

    pub(crate) fn set_text(&self, text: &str) {
        self.update(|s| {
            s.editor.text = Some(text.to_owned());
            if let Placement::RenameChannel { edited, .. } = &mut s.placement {
                *edited = true;
            }
        });
    }

    pub(crate) fn commit_text(&self) {
        let generation = self.current_epoch();
        let Some(s) = self.state(|s| (!s.saving).then(|| s.clone())).flatten() else {
            return;
        };
        let Some(item) = s.editor.focused().cloned() else {
            return;
        };
        let Some(text) = s.editor.text.clone() else {
            return;
        };
        // A history editor can start with a score-safe label. Never save it as an override
        // unless the user explicitly edited the field.
        if matches!(s.placement, Placement::RenameChannel { edited: false, .. })
            && text == item.name
        {
            self.close();
            return;
        }
        if matches!(
            s.placement,
            Placement::RenameGroup {
                restore_name: false
            }
        ) && text.trim().is_empty()
        {
            self.notices().notify(StoreNotice::EnterGroupName);
            return;
        }
        let Some((source, kind)) = s.playlist() else {
            return;
        };
        let Some(incarnation) = (match &s.placement {
            Placement::RenameChannel { incarnation, .. } => Some(incarnation.clone()),
            _ => self.source_incarnation.with(|inc| inc.clone()),
        }) else {
            self.keyboard().dismiss_keyboard();
            self.finish(
                &s,
                generation,
                Err(()),
                self.port(),
                self.notices(),
                self.tasks(),
            );
            return;
        };
        self.keyboard().dismiss_keyboard();
        self.update(Open::begin_save);
        let store = *self;
        let port = self.port();
        let notices = self.notices();
        let tasks = self.tasks();
        self.tasks().spawn(Box::pin(async move {
            let result = port
                .rename_organization_item(source, kind, item.id, text, incarnation)
                .await;
            store.finish(&s, generation, result, port, notices, tasks);
        }));
    }

    pub(crate) fn cancel_text(&self) {
        if matches!(
            self.placement(),
            Placement::RenameGroup { .. } | Placement::RenameChannel { .. }
        ) {
            self.close();
            return;
        }
        self.update(|s| s.editor.text = None);
        self.keyboard().dismiss_keyboard();
    }

    /// Reloads open items when library/settings change.
    pub(crate) fn reload(&self) {
        self.settings_revision.update(|v| *v += 1);
        if untracked(|| self.state(|s| s.scope.is_none() && !s.saving)) == Some(true) {
            self.check_playlist_order_catalog();
            return;
        }
        if let Some((source, kind)) = untracked(|| {
            self.state(|s| {
                s.playlist().filter(|_| {
                    !matches!(s.placement, Placement::RenameChannel { .. })
                        && !s.saving
                        // Reorder mode starts before its draft arrives. A plain
                        // reload would make hidden row actions respond to OK.
                        && s.editor.mode != Mode::Reorder
                })
            })
            .flatten()
        }) {
            let generation = self.current_epoch();
            let store = *self;
            let port = self.port();
            let favorites = port.favorites_ordered_keys();
            self.tasks().spawn(Box::pin(async move {
                if let Ok(loaded) = port.load_items(source, kind, favorites, None).await
                    && store.still_open(generation)
                {
                    store.update(|s| s.refresh(loaded));
                }
            }));
        }
    }

    pub(crate) fn guide_order_keys(&self, scope: &Scope, list: &ListId) -> HashMap<String, usize> {
        (self.hooks().guide_order_keys)(scope, list)
    }

    pub(crate) fn guide_order(&self, keys: &HashMap<String, usize>) -> Option<Vec<usize>> {
        self.state(|s| {
            if !matches!(s.placement, Placement::Guide { .. }) {
                return None;
            }
            let order = s.editor.reorder.as_ref()?;
            order
                .items()
                .iter()
                .map(|item| keys.get(&item.id).copied())
                .collect()
        })
        .flatten()
    }

    pub(crate) fn invalidate_changed_guide_order(&self, keys: &HashMap<String, usize>) {
        let favorites = self.state(|s| s.favorites()) == Some(true);
        let stale = self.state(|s| {
            matches!(s.placement, Placement::Guide { .. })
                && !s.saving
                && s.editor.reorder.as_ref().is_some_and(|order| {
                    order.items().len() != keys.len()
                        || order
                            .items()
                            .iter()
                            .any(|item| !keys.contains_key(&item.id))
                })
        }) == Some(true);
        if stale && favorites && self.rebase_favorites_order(keys) {
            return;
        }
        if stale && favorites {
            self.close();
        } else if stale {
            self.close();
            self.notices().notify(StoreNotice::ListReloadFailed);
        }
    }

    fn rebase_favorites_order(&self, keys: &HashMap<String, usize>) -> bool {
        let port = self.port();
        let known: HashMap<String, Item> = self
            .state(|s| {
                s.editor
                    .items
                    .iter()
                    .chain(s.editor.reorder.iter().flat_map(|order| order.items()))
                    .map(|item| (item.id.clone(), item.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let item = |id: String| {
            if let Some(item) = known.get(&id) {
                return item.clone();
            }
            let name = keys
                .get(&id)
                .map(|&ch| port.channel_name(ch))
                .unwrap_or_default();
            Item {
                id,
                name,
                hidden: false,
            }
        };
        let Some(draft) = self
            .state(|s| {
                s.editor.reorder.as_ref().map(|order| {
                    order
                        .items()
                        .iter()
                        .map(|item| item.id.clone())
                        .collect::<Vec<_>>()
                })
            })
            .flatten()
        else {
            return true;
        };
        let shown = |ids: Vec<String>| -> Vec<Item> {
            ids.into_iter()
                .filter(|id| keys.contains_key(id))
                .map(item)
                .collect()
        };
        let rebased = shown(port.rebased_favorite_order(&draft));
        let live = shown(port.favorites_ordered_keys());
        if rebased.len() < 2 {
            return false;
        }
        self.update(|s| s.editor.rebase_reorder(live, rebased));
        true
    }

    pub(crate) fn draft_playlist(&self, channel: usize) -> Option<String> {
        let all_favorites = self.state(|s| {
            s.scope == Some(Scope::AllFavorites) && matches!(s.placement, Placement::Guide { .. })
        });
        if all_favorites != Some(true) {
            return None;
        }
        self.port().channel_playlist(channel)
    }

    pub(crate) fn drag_start(&self, from: usize) -> Option<(String, String)> {
        let mut grabbed = None;
        self.update(|screen| {
            if screen.saving {
                return;
            }
            let Some(order) = screen.editor.reorder.as_mut() else {
                return;
            };
            let Some(item) = order.items().get(from).cloned() else {
                return;
            };
            if order.selected().is_some() {
                order.toggle_selection();
            }
            order.focus_on(&item);
            order.toggle_selection();
            screen.dragging = true;
            grabbed = Some((item.id, item.name));
        });
        grabbed
    }

    pub(crate) fn drag_move(&self, id: &str, to: usize) {
        self.update(|screen| {
            if !screen.saving
                && let Some(order) = screen.editor.reorder.as_mut()
                && order.selected().is_some_and(|item| item.id == id)
            {
                order.move_selected_to(to);
            }
        });
    }

    pub(crate) fn drag_finish(&self, id: &str, from: usize, canceled: bool) {
        self.update(|screen| {
            screen.dragging = false;
            if let Some(order) = screen.editor.reorder.as_mut()
                && order.selected().is_some_and(|item| item.id == id)
            {
                if canceled {
                    order.move_selected_to(from);
                }
                order.toggle_selection();
            }
        });
    }

    pub(crate) fn read_screen<R>(&self, f: impl FnOnce(&Open) -> R) -> Option<R> {
        self.state(f)
    }

    pub(crate) fn view_meta(&self) -> OrgViewMeta {
        self.settings_revision.get();
        let port = self.port();
        let hooks = self.hooks();
        let panel_scope_name = self
            .state(|s| {
                let Placement::Panel(list) = &s.placement else {
                    return String::new();
                };
                if s.kind() == Some(&Kind::Groups) {
                    return String::new();
                }
                (hooks.entry_name)(list)
            })
            .unwrap_or_default();
        OrgViewMeta {
            drag_editing: port.drag_editing(),
            is_desktop: port.is_desktop(),
            is_top_overlay: (hooks.is_top_overlay)(),
            panel_scope_name,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::task::{Context, Poll, Waker};

    use iptv_providers::model::SourceKind;
    use nsh_core::element::create_root;

    use super::*;

    /// A saved order: the list's kind, its ids before and after.
    type SavedOrder = (Kind, Vec<String>, Vec<String>);

    #[derive(Default)]
    struct FakeState {
        playlists: RefCell<Vec<Playlist>>,
        loaded: RefCell<Option<Items>>,
        notices: RefCell<Vec<StoreNotice>>,
        reordered_playlists: RefCell<Vec<Vec<SourceId>>>,
        tasks: RefCell<Vec<BoxFuture<()>>>,
        prepared_playlist_reorder: Cell<usize>,
        change_sort: Cell<bool>,
        flip_sort_on_reorder: Cell<bool>,
        sort_check_error: Cell<Option<OrgSaveError>>,
        sort_write_checks: Cell<usize>,
        sort_error: Cell<Option<OrgSaveError>>,
        sort_writes: Cell<usize>,
        save_errors: RefCell<Vec<(OrgSaveError, bool)>>,
        favorite_keys: RefCell<Vec<String>>,
        rebased_favorites: RefCell<Vec<String>>,
        rebase_requests: RefCell<Vec<Vec<String>>>,
        favorite_writes: RefCell<Vec<Vec<String>>>,
        renamed: RefCell<Vec<(SourceId, Kind, String, String)>>,
        renamed_incarnations: RefCell<Vec<String>>,
        moved_favorites: RefCell<Vec<(String, usize)>>,
        saved_orders: RefCell<Vec<SavedOrder>>,
        stored_edits: RefCell<Vec<CoreEdit>>,
        set_blocks: RefCell<Vec<(BlockKind, String, bool)>>,
    }

    impl FakeState {
        fn drain(&self) {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            loop {
                let next = self.tasks.borrow_mut().pop();
                let Some(mut fut) = next else { break };
                assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Ready(())));
            }
        }
    }

    struct FakePort(Rc<FakeState>);

    impl OrganizationPort for FakePort {
        fn load_items(
            &self,
            _source: SourceId,
            _kind: Kind,
            _favorites: Vec<String>,
            _order: Option<Sort>,
        ) -> BoxFuture<Result<Items, ()>> {
            let loaded = self.0.loaded.borrow_mut().take();
            Box::pin(async move { loaded.ok_or(()) })
        }
        fn playlists(&self) -> Result<Vec<Playlist>, ()> {
            Ok(self.0.playlists.borrow().clone())
        }
        fn playlists_by_hand(&self) -> bool {
            !self.0.change_sort.get()
        }
        fn check_playlist_sort_write(&self) -> Result<(), OrgSaveError> {
            self.0
                .sort_write_checks
                .set(self.0.sort_write_checks.get() + 1);
            self.0.sort_check_error.take().map_or(Ok(()), Err)
        }
        fn set_playlist_sort_manual(&self) -> BoxFuture<Result<(), OrgSaveError>> {
            self.0.sort_writes.set(self.0.sort_writes.get() + 1);
            let error = self.0.sort_error.take();
            Box::pin(async move { error.map_or(Ok(()), Err) })
        }
        fn reorder_playlists(&self, ids: Vec<SourceId>) -> BoxFuture<Result<(), OrgSaveError>> {
            let state = Rc::clone(&self.0);
            Box::pin(async move {
                state.reordered_playlists.borrow_mut().push(ids);
                if state.flip_sort_on_reorder.take() {
                    state.change_sort.set(!state.change_sort.get());
                }
                Ok(())
            })
        }
        fn save_favorite_order(
            &self,
            _playlist: Option<SourceId>,
            order: Vec<String>,
        ) -> BoxFuture<Result<(), ()>> {
            self.0.favorite_writes.borrow_mut().push(order);
            Box::pin(async { Ok(()) })
        }
        fn reset_favorite_order(&self, source: SourceId) -> BoxFuture<Result<(), ()>> {
            self.save_favorite_order(Some(source), self.favorites_ordered_keys())
        }
        fn rebased_favorite_order(&self, draft: &[String]) -> Vec<String> {
            self.0.rebase_requests.borrow_mut().push(draft.to_vec());
            self.0.rebased_favorites.borrow().clone()
        }
        fn save_organization_order(
            &self,
            _source: SourceId,
            kind: Kind,
            original: Vec<String>,
            order: Vec<String>,
            _expected_sort: Sort,
            _from_custom: bool,
        ) -> BoxFuture<Result<(), ()>> {
            self.0
                .saved_orders
                .borrow_mut()
                .push((kind, original, order));
            Box::pin(async { Ok(()) })
        }
        fn edit_organization(
            &self,
            _source: SourceId,
            _kind: Kind,
            _items: Vec<Item>,
            _item: Item,
            edit: CoreEdit,
            _selected: BTreeSet<String>,
        ) -> BoxFuture<Result<(), ()>> {
            self.0.stored_edits.borrow_mut().push(edit);
            Box::pin(async { Ok(()) })
        }
        fn set_organization_sort(
            &self,
            _source: SourceId,
            _kind: Kind,
            _sort: Sort,
        ) -> BoxFuture<Result<(), ()>> {
            Box::pin(async { Ok(()) })
        }
        fn rename_organization_item(
            &self,
            source: SourceId,
            kind: Kind,
            id: String,
            name: String,
            incarnation: String,
        ) -> BoxFuture<Result<(), ()>> {
            self.0.renamed.borrow_mut().push((source, kind, id, name));
            self.0.renamed_incarnations.borrow_mut().push(incarnation);
            Box::pin(async { Ok(()) })
        }
        fn set_guide_block(
            &self,
            _source: SourceId,
            kind: BlockKind,
            id: String,
            blocked: bool,
        ) -> BoxFuture<Result<(), ()>> {
            self.0.set_blocks.borrow_mut().push((kind, id, blocked));
            Box::pin(async { Ok(()) })
        }
        fn guide_blocks(&self, _source: SourceId) -> BoxFuture<Result<Blocks, ()>> {
            Box::pin(async { Ok(Blocks::default()) })
        }
        fn organization_changed(&self, _source: SourceId) {}
        fn notify_save_error(&self, error: OrgSaveError, playlist_sort_fallback: bool) {
            self.0
                .save_errors
                .borrow_mut()
                .push((error, playlist_sort_fallback));
        }
        fn drag_editing(&self) -> bool {
            true
        }
        fn is_desktop(&self) -> bool {
            true
        }
        fn channel_name(&self, channel: usize) -> String {
            format!("Generated channel {channel}")
        }
        fn channel_playlist(&self, _channel: usize) -> Option<String> {
            None
        }
        fn favorites_ordered_keys(&self) -> Vec<String> {
            self.0.favorite_keys.borrow().clone()
        }
    }

    impl TaskPort for FakePort {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.tasks.borrow_mut().push(task);
        }
    }

    impl NoticePort for FakePort {
        fn notify(&self, notice: StoreNotice) {
            self.0.notices.borrow_mut().push(notice);
        }
    }

    impl KeyboardPort for FakePort {
        fn dismiss_keyboard(&self) {}
    }

    fn sample_playlist(id: i64, name: &str) -> Playlist {
        Playlist {
            incarnation: "generated".into(),
            id: SourceId(id),
            name: name.into(),
            kind: SourceKind::M3u,
            channels: 1,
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

    fn editor(state: &Rc<FakeState>) -> OrganizationStore {
        let s1 = Rc::clone(state);
        let moved = Rc::clone(state);
        OrganizationStore::new(
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            OrganizationHooks {
                settings_guarded: Rc::new(|done| done()),
                reorder_favorite: Rc::new(move |id, to| {
                    moved.moved_favorites.borrow_mut().push((id.to_owned(), to));
                }),
                prepare_playlist_reorder: Rc::new(move || {
                    s1.prepared_playlist_reorder
                        .set(s1.prepared_playlist_reorder.get() + 1);
                }),
                prepare_group_reorder: Rc::new(|_| {}),
                prepare_context_reorder: Rc::new(|_, list, _| {
                    (
                        Placement::Guide {
                            list: list.clone(),
                            return_to_groups: false,
                        },
                        HashMap::from([("a".into(), 0), ("b".into(), 1), ("c".into(), 2)]),
                    )
                }),
                guide_order_keys: Rc::new(|_, _| HashMap::new()),
                reorder_placement: Rc::new(|_, _| Placement::Screen),
                open_groups_on_close: Rc::new(|| {}),
                entry_name: Rc::new(|_| String::new()),
                is_top_overlay: Rc::new(|| true),
            },
        )
    }

    #[test]
    fn a_library_reload_cannot_give_a_loading_order_hidden_row_actions() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            let store = editor(&state);
            let source = SourceId(1);
            let rows = || Items {
                rows: ["a", "b"]
                    .map(|id| Item {
                        id: id.into(),
                        name: id.into(),
                        hidden: false,
                    })
                    .to_vec(),
                sort: Sort::Manual,
                blocks: Blocks::default(),
            };
            store.open_context_reorder(
                Scope::Playlist(source, Kind::Favorites),
                Some("a".into()),
                ListId::Favorites,
            );
            // Keep the initial draft pending while the library change runs.
            let _initial = state.tasks.borrow_mut().pop().expect("initial draft");
            state.loaded.replace(Some(rows()));
            store.reload();
            state.drain();
            store.key(Action::MoveDown);
            store.key(Action::Select);
            store.back();
            assert!(!store.is_open(), "Back closes the loading draft");

            // The same notification still updates a normal editor.
            state.loaded.replace(Some(Items {
                rows: Vec::new(),
                ..rows()
            }));
            store.open(source, Kind::Favorites, None);
            state.drain();
            state.loaded.replace(Some(rows()));
            store.reload();
            state.drain();
            assert_eq!(store.state(|s| s.editor.items.len()), Some(2));
        });
    }

    #[test]
    fn playlist_reorder_drag_and_save_persists_new_order() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            *state.playlists.borrow_mut() =
                vec![sample_playlist(1, "One"), sample_playlist(2, "Two")];
            let store = editor(&state);

            store.open_playlist_reorder(None);
            assert!(store.is_open());
            assert_eq!(state.prepared_playlist_reorder.get(), 1);

            let (id, name) = store.drag_start(0).expect("grabbed");
            assert_eq!(id, "1");
            assert_eq!(name, "One");
            store.drag_move("1", 1);
            store.drag_finish("1", 0, false);

            store.save_order();
            state.drain();
            assert!(!store.is_open());
            assert_eq!(
                *state.reordered_playlists.borrow(),
                vec![vec![SourceId(2), SourceId(1)]]
            );
        });
    }

    #[test]
    fn disposing_window_owner_during_in_flight_save_does_not_panic() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = Rc::new(FakeState::default());
        *state.playlists.borrow_mut() = vec![sample_playlist(1, "One"), sample_playlist(2, "Two")];
        let (root, ()) = create_root(|| {
            let store = editor(&state);
            store.open_playlist_reorder(None);
            let _ = store.drag_start(0);
            store.drag_move("1", 1);
            store.drag_finish("1", 0, false);
            store.save_order();
        });
        // Simulate closing a secondary player window before the async save finishes.
        root.dispose();
        state.drain();
        assert_eq!(
            *state.reordered_playlists.borrow(),
            vec![vec![SourceId(2), SourceId(1)]]
        );
    }

    #[test]
    fn retry_after_a_sort_setting_failure_does_not_repeat_the_order_write() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            let one = sample_playlist(1, "Generated One");
            let two = sample_playlist(2, "Generated Two");
            state.playlists.replace(vec![one.clone(), two.clone()]);
            state.change_sort.set(true);
            state.sort_error.set(Some(OrgSaveError::Storage));
            let store = editor(&state);

            store.open_playlist_reorder(Some(SourceId(1)));
            let (grabbed, _) = store.drag_start(0).expect("first playlist can be grabbed");
            store.drag_move(&grabbed, 1);
            store.drag_finish(&grabbed, 0, false);
            store.save_order();
            state.drain();
            assert!(store.is_open(), "the sort preference can still be retried");
            assert_eq!(*state.save_errors.borrow(), [(OrgSaveError::Storage, true)]);
            assert_eq!(
                *state.reordered_playlists.borrow(),
                [vec![SourceId(2), SourceId(1)]]
            );
            assert_eq!(state.sort_writes.get(), 1);

            // The positions reached storage before the settings file failed.
            state.playlists.replace(vec![two, one]);
            store.save_order();
            state.drain();
            assert!(!store.is_open());
            assert_eq!(state.sort_writes.get(), 2);
            assert_eq!(
                *state.reordered_playlists.borrow(),
                [vec![SourceId(2), SourceId(1)]]
            );
        });
        root.dispose();
    }

    #[test]
    fn a_playlist_added_while_editing_closes_the_draft_without_overwriting_the_catalog() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            state.playlists.replace(vec![
                sample_playlist(1, "Generated One"),
                sample_playlist(2, "Generated Two"),
            ]);
            let store = editor(&state);
            store.open_playlist_reorder(None);
            let (grabbed, _) = store.drag_start(0).expect("first playlist can be grabbed");
            store.drag_move(&grabbed, 1);
            store.drag_finish(&grabbed, 0, false);

            state
                .playlists
                .borrow_mut()
                .push(sample_playlist(3, "Generated Three"));
            store.save_order();
            state.drain();
            assert!(!store.is_open());
            assert!(state.reordered_playlists.borrow().is_empty());
            assert_eq!(*state.notices.borrow(), [StoreNotice::ListReloadFailed]);
        });
        root.dispose();
    }

    #[test]
    fn an_open_favorites_draft_rebases_to_live_membership_before_saving() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            state
                .favorite_keys
                .replace(["a", "b", "c"].map(str::to_owned).to_vec());
            let store = editor(&state);
            store.open_context_reorder(Scope::AllFavorites, Some("c".into()), ListId::Favorites);
            let (grabbed, _) = store.drag_start(2).expect("third favorite can be grabbed");
            store.drag_move(&grabbed, 0);
            store.drag_finish(&grabbed, 2, false);
            assert_eq!(
                store.guide_order(&HashMap::from([
                    ("a".into(), 0),
                    ("b".into(), 1),
                    ("c".into(), 2)
                ])),
                Some(vec![2, 0, 1])
            );

            // B left and D joined. The runtime supplies its new persisted order and
            // rebases the still-visible rows from the original draft into that order.
            let live = HashMap::from([("a".into(), 0), ("c".into(), 2), ("d".into(), 3)]);
            state
                .favorite_keys
                .replace(["a", "d", "c"].map(str::to_owned).to_vec());
            let rebased = ["c", "d", "a"].map(str::to_owned).to_vec();
            state.rebased_favorites.replace(rebased.clone());
            store.invalidate_changed_guide_order(&live);
            assert_eq!(*state.rebase_requests.borrow(), [vec!["c", "a", "b"]]);
            assert!(store.is_open());
            assert_eq!(store.guide_order(&live), Some(vec![2, 3, 0]));
            store.save_order();
            state.drain();
            assert!(!store.is_open());
            assert_eq!(*state.favorite_writes.borrow(), [rebased]);
        });
        root.dispose();
    }

    #[test]
    fn rename_channel_saves_explicit_edit_to_masked_label_but_skips_untouched_default() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            let store = editor(&state);
            let channel = iptv_search::ChannelId::in_source(1, "inc-1", "ch-1");

            // Untouched masked initial label closes without saving.
            store.rename_channel(channel.clone(), "Channel".into());
            store.commit_text();
            state.drain();
            assert!(!store.is_open());
            assert!(state.renamed.borrow().is_empty());

            // Explicit edit to the same text saves the chosen name.
            store.rename_channel(channel, "Channel".into());
            store.set_text("Channel");
            store.commit_text();
            state.drain();
            assert!(!store.is_open());
            assert_eq!(
                *state.renamed.borrow(),
                [(SourceId(1), Kind::Channels, "ch-1".into(), "Channel".into())]
            );
            assert_eq!(*state.renamed_incarnations.borrow(), ["inc-1".to_owned()]);
        });
        root.dispose();
    }

    #[test]
    fn ordinary_organization_rename_carries_the_opened_playlist_incarnation() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            let mut playlist = sample_playlist(1, "Alpha");
            playlist.incarnation = "inc-alpha-1".into();
            state.playlists.borrow_mut().push(playlist);
            state.loaded.replace(Some(Items {
                rows: vec![Item {
                    id: "g-news".into(),
                    name: "News".into(),
                    hidden: false,
                }],
                sort: Sort::Provider,
                blocks: Default::default(),
            }));
            let store = editor(&state);

            store.rename_group(SourceId(1), "inc-menu-original".into(), "g-news".into());
            state.drain();
            store.set_text("World News");
            store.commit_text();
            state.drain();

            assert_eq!(
                *state.renamed.borrow(),
                [(
                    SourceId(1),
                    Kind::Groups,
                    "g-news".into(),
                    "World News".into()
                )]
            );
            assert_eq!(
                *state.renamed_incarnations.borrow(),
                ["inc-menu-original".to_owned()]
            );
        });
        root.dispose();
    }

    #[test]
    fn ordinary_organization_rename_fails_closed_when_playlist_incarnation_is_unresolved() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            // playlists is empty: source incarnation cannot be resolved.
            state.loaded.replace(Some(Items {
                rows: vec![Item {
                    id: "g-news".into(),
                    name: "News".into(),
                    hidden: false,
                }],
                sort: Sort::Provider,
                blocks: Default::default(),
            }));
            let store = editor(&state);

            store.open(SourceId(1), Kind::Groups, Some("g-news".into()));
            state.drain();
            store.apply_edit(Edit::Rename);
            store.set_text("World News");
            store.commit_text();
            state.drain();

            assert!(state.renamed.borrow().is_empty());
            assert_eq!(*state.notices.borrow(), [StoreNotice::ChangeSaveFailed]);
        });
        root.dispose();
    }

    #[test]
    fn reset_name_in_organization_editor_requires_and_forwards_playlist_incarnation() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            let mut playlist = sample_playlist(1, "Alpha");
            playlist.incarnation = "inc-alpha-2".into();
            state.playlists.borrow_mut().push(playlist);
            state.loaded.replace(Some(Items {
                rows: vec![Item {
                    id: "g-news".into(),
                    name: "Custom News".into(),
                    hidden: false,
                }],
                sort: Sort::Provider,
                blocks: Default::default(),
            }));
            let store = editor(&state);

            store.open(SourceId(1), Kind::Groups, Some("g-news".into()));
            state.drain();
            store.apply_edit(Edit::ResetName);
            state.drain();

            assert_eq!(
                *state.renamed.borrow(),
                [(SourceId(1), Kind::Groups, "g-news".into(), String::new())]
            );
            assert_eq!(
                *state.renamed_incarnations.borrow(),
                ["inc-alpha-2".to_owned()]
            );

            // Without a resolved playlist incarnation, ResetName fails closed.
            state.playlists.borrow_mut().clear();
            state.renamed.borrow_mut().clear();
            state.notices.borrow_mut().clear();
            state.loaded.replace(Some(Items {
                rows: vec![Item {
                    id: "g-news".into(),
                    name: "Custom News".into(),
                    hidden: false,
                }],
                sort: Sort::Provider,
                blocks: Default::default(),
            }));
            store.open(SourceId(1), Kind::Groups, Some("g-news".into()));
            state.drain();
            store.apply_edit(Edit::ResetName);
            state.drain();

            assert!(state.renamed.borrow().is_empty());
            assert_eq!(*state.notices.borrow(), [StoreNotice::ChangeSaveFailed]);
        });
        root.dispose();
    }

    #[test]
    fn playlist_sort_changed_while_editor_is_open_rechecks_at_open_save_and_persistence() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            state.playlists.replace(vec![
                sample_playlist(1, "Generated One"),
                sample_playlist(2, "Generated Two"),
            ]);
            let store = editor(&state);

            // Recheck at open: non-manual order refuses settings-initiated reorder (preferred = None).
            state.change_sort.set(true);
            store.open_playlist_reorder(None);
            assert!(!store.is_open());

            // Switching to manual allows opening.
            state.change_sort.set(false);
            store.open_playlist_reorder(None);
            assert!(store.is_open());

            let (grabbed, _) = store.drag_start(0).expect("first playlist can be grabbed");
            store.drag_move(&grabbed, 1);
            store.drag_finish(&grabbed, 0, false);

            // Settings flip away from manual while the editor is open: save rechecks write authorization.
            state.change_sort.set(true);
            state.sort_check_error.set(Some(OrgSaveError::Storage));
            store.save_order();
            state.drain();
            assert!(store.is_open());
            assert_eq!(state.sort_write_checks.get(), 1);
            assert_eq!(state.sort_writes.get(), 0);
            assert!(state.reordered_playlists.borrow().is_empty());
            assert_eq!(
                *state.save_errors.borrow(),
                [(OrgSaveError::Storage, false)]
            );

            // Once write authorization succeeds, persistence rechecks and switches sort back to manual.
            store.save_order();
            state.drain();
            assert!(!store.is_open());
            assert_eq!(state.sort_write_checks.get(), 2);
            assert_eq!(state.sort_writes.get(), 1);
            assert_eq!(
                *state.reordered_playlists.borrow(),
                [vec![SourceId(2), SourceId(1)]]
            );

            // Flip the sort inside the order write. Preflight sees the earlier choice,
            // while the decision to persist manual order must see the new one.
            for manual_before_save in [true, false] {
                state.reordered_playlists.borrow_mut().clear();
                state.sort_write_checks.set(0);
                state.sort_writes.set(0);
                state.change_sort.set(true);
                store.open_playlist_reorder(Some(SourceId(1)));
                assert!(store.is_open());
                let (grabbed, _) = store.drag_start(0).expect("first playlist can be grabbed");
                store.drag_move(&grabbed, 1);
                store.drag_finish(&grabbed, 0, false);

                state.change_sort.set(!manual_before_save);
                state.flip_sort_on_reorder.set(true);
                store.save_order();
                assert_eq!(
                    state.sort_write_checks.get(),
                    usize::from(!manual_before_save)
                );
                assert!(state.reordered_playlists.borrow().is_empty());
                state.drain();
                assert!(!store.is_open());
                assert_eq!(state.sort_writes.get(), usize::from(manual_before_save));
                assert_eq!(
                    *state.reordered_playlists.borrow(),
                    [vec![SourceId(2), SourceId(1)]]
                );
            }
        });
        root.dispose();
    }

    // ---- What each edit does, per copy (characterization before the routing
    // moves into one function). ----

    /// Four generated rows `a`..`d`, the editor open on `kind` with `focus`.
    fn open_rows(
        state: &Rc<FakeState>,
        kind: Kind,
        sort: Sort,
        blocks: Blocks,
        focus: &str,
    ) -> OrganizationStore {
        state.loaded.replace(Some(Items {
            rows: ["a", "b", "c", "d"]
                .map(|id| Item {
                    id: id.into(),
                    name: id.into(),
                    hidden: false,
                })
                .to_vec(),
            sort,
            blocks,
        }));
        let store = editor(state);
        store.open(SourceId(1), kind, Some(focus.into()));
        state.drain();
        store
    }

    fn keys(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn a_favorite_move_asks_the_favorites_writer_for_the_target_position() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            let cases = [
                ("b", Edit::Earlier, 0),
                ("c", Edit::Earlier, 1),
                ("b", Edit::Later, 2),
                ("c", Edit::First, 0),
                ("b", Edit::Last, 3),
            ];
            for (focus, edit, to) in cases {
                let state = Rc::new(FakeState::default());
                state.favorite_keys.replace(keys(&["a", "b", "c", "d"]));
                let store = open_rows(
                    &state,
                    Kind::Favorites,
                    Sort::Manual,
                    Blocks::default(),
                    focus,
                );
                store.perform(edit);
                state.drain();
                assert_eq!(
                    *state.moved_favorites.borrow(),
                    [(focus.to_owned(), to)],
                    "{focus} {edit:?}"
                );
                assert!(state.saved_orders.borrow().is_empty());
                assert!(state.stored_edits.borrow().is_empty());
            }
        });
    }

    #[test]
    fn a_move_in_an_ordered_list_saves_the_whole_order_and_does_nothing_at_the_edge() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            // Groups are always saved as an order; channels are too once the
            // list is sorted by something other than hand.
            let lists = [(Kind::Groups, Sort::Manual), (Kind::Channels, Sort::Name)];
            let cases: [(&str, Edit, Option<&[&str]>); 9] = [
                ("b", Edit::Earlier, Some(&["b", "a", "c", "d"])),
                ("c", Edit::Later, Some(&["a", "b", "d", "c"])),
                ("c", Edit::First, Some(&["c", "a", "b", "d"])),
                ("b", Edit::Last, Some(&["a", "c", "d", "b"])),
                ("a", Edit::Earlier, None),
                ("d", Edit::Later, None),
                ("a", Edit::First, None),
                ("d", Edit::Last, None),
                ("c", Edit::Earlier, Some(&["a", "c", "b", "d"])),
            ];
            for (kind, sort) in lists {
                for (focus, edit, saved) in cases {
                    let state = Rc::new(FakeState::default());
                    let store = open_rows(&state, kind.clone(), sort, Blocks::default(), focus);
                    store.perform(edit);
                    state.drain();
                    let expected: Vec<_> = saved
                        .map(|order| (kind.clone(), keys(&["a", "b", "c", "d"]), keys(order)))
                        .into_iter()
                        .collect();
                    assert_eq!(
                        *state.saved_orders.borrow(),
                        expected,
                        "{kind:?} {sort:?} {focus} {edit:?}"
                    );
                    assert!(state.moved_favorites.borrow().is_empty());
                    assert!(state.stored_edits.borrow().is_empty());
                }
            }
        });
    }

    #[test]
    fn an_edge_move_is_a_no_op_with_no_write_in_every_list() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            // Favorites, a hand-ordered channel list, and the two ordered
            // lists: the first row up (or to the top) and the last row down
            // (or to the bottom) ask nothing of any writer.
            let lists = [
                (Kind::Favorites, Sort::Manual),
                (Kind::Channels, Sort::Manual),
                (Kind::Groups, Sort::Manual),
                (Kind::Channels, Sort::Name),
            ];
            let edges = [
                ("a", Edit::Earlier),
                ("a", Edit::First),
                ("d", Edit::Later),
                ("d", Edit::Last),
            ];
            for (kind, sort) in lists {
                for (focus, edit) in edges {
                    let state = Rc::new(FakeState::default());
                    state.favorite_keys.replace(keys(&["a", "b", "c", "d"]));
                    let store = open_rows(&state, kind.clone(), sort, Blocks::default(), focus);
                    store.perform(edit);
                    state.drain();
                    let said = format!("{kind:?} {sort:?} {focus} {edit:?}");
                    assert!(state.moved_favorites.borrow().is_empty(), "{said}");
                    assert!(state.saved_orders.borrow().is_empty(), "{said}");
                    assert!(state.stored_edits.borrow().is_empty(), "{said}");
                    assert_eq!(store.state(|s| s.saving), Some(false), "{said}");
                }
            }
        });
    }

    #[test]
    fn a_move_in_a_hand_ordered_channel_list_is_left_to_the_writer_to_place() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            for (focus, edit, core) in [
                ("b", Edit::Earlier, CoreEdit::Earlier),
                ("b", Edit::Later, CoreEdit::Later),
                ("b", Edit::First, CoreEdit::First),
                ("b", Edit::Last, CoreEdit::Last),
            ] {
                let state = Rc::new(FakeState::default());
                let store = open_rows(
                    &state,
                    Kind::Channels,
                    Sort::Manual,
                    Blocks::default(),
                    focus,
                );
                store.perform(edit);
                state.drain();
                assert_eq!(*state.stored_edits.borrow(), [core], "{focus} {edit:?}");
                assert!(state.saved_orders.borrow().is_empty());
                assert!(state.moved_favorites.borrow().is_empty());
            }
        });
    }

    #[test]
    fn blocking_toggles_a_direct_block_and_refuses_a_channel_blocked_by_its_group() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = create_root(|| {
            let channel_blocks = Blocks {
                channels: HashSet::from(["a".to_owned()]),
                members: HashSet::from(["b".to_owned()]),
                ..Blocks::default()
            };
            // (focus, what it does, what it says): a is blocked itself, b
            // only by its group, c not at all.
            for (focus, expected, notice) in [
                (
                    "a",
                    Some((BlockKind::Channel, "a", false)),
                    StoreNotice::ParentalUnblocked,
                ),
                ("b", None, StoreNotice::ChannelBlockedByGroup),
                (
                    "c",
                    Some((BlockKind::Channel, "c", true)),
                    StoreNotice::ParentalBlocked,
                ),
            ] {
                let state = Rc::new(FakeState::default());
                let store = open_rows(
                    &state,
                    Kind::Channels,
                    Sort::Manual,
                    channel_blocks.clone(),
                    focus,
                );
                store.perform(Edit::Blocking);
                state.drain();
                let set: Vec<_> = expected
                    .map(|(kind, id, blocked)| (kind, id.to_owned(), blocked))
                    .into_iter()
                    .collect();
                assert_eq!(*state.set_blocks.borrow(), set, "{focus}");
                assert_eq!(*state.notices.borrow(), [notice], "{focus}");
            }
            // A group is blocked or not, never "by a group".
            let group_blocks = Blocks {
                groups: HashSet::from(["a".to_owned()]),
                ..Blocks::default()
            };
            for (focus, blocked, notice) in [
                ("a", false, StoreNotice::ParentalUnblocked),
                ("b", true, StoreNotice::ParentalBlocked),
            ] {
                let state = Rc::new(FakeState::default());
                let store = open_rows(
                    &state,
                    Kind::Groups,
                    Sort::Manual,
                    group_blocks.clone(),
                    focus,
                );
                store.perform(Edit::Blocking);
                state.drain();
                assert_eq!(
                    *state.set_blocks.borrow(),
                    [(BlockKind::Group, focus.to_owned(), blocked)],
                    "{focus}"
                );
                assert_eq!(*state.notices.borrow(), [notice], "{focus}");
            }
        });
    }
}
