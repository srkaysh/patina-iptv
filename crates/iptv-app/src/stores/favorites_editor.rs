//! Feature store for the favorites editor overlay (`guide/fav_editor.rs`).

use std::collections::BTreeSet;
use std::rc::Rc;

use iptv_core::guide::GroupName;
use iptv_nav::Action;
use iptv_presentation::editor::FavoritesEditor;
use iptv_presentation::lists::{ChannelList, ListId};
use nsh_core::prelude::*;

/// Narrow runtime and catalog port for [`FavoritesEditorStore`].
pub(crate) trait FavoritesEditorPort {
    fn resolve_list(&self, list: &ListId) -> Option<usize>;
    fn build_channel_list(&self, group: usize) -> Rc<ChannelList>;
    fn entry_name(&self, group: usize) -> GroupName;
    fn channel_name(&self, channel: usize) -> String;
    fn edit_favorites(&self, change: &mut dyn FnMut(&mut BTreeSet<usize>));
}

/// Read-only callback into the shared favorites set.
pub(crate) type FavoritesReader = Rc<dyn Fn(&mut dyn FnMut(&BTreeSet<usize>))>;

/// Root-wired hooks for cross-owner state used by [`FavoritesEditorStore`].
#[derive(Clone)]
pub(crate) struct FavoritesEditorHooks {
    pub(crate) current_guide_list: Rc<dyn Fn() -> Rc<ChannelList>>,
    pub(crate) with_favorites: FavoritesReader,
    pub(crate) score_privacy: Rc<dyn Fn() -> crate::kit::listing_labels::ScorePrivacy>,
}

/// Snapshot of the favorites editor header title inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FavoritesHeader {
    pub(crate) group: GroupName,
    pub(crate) starred: usize,
    pub(crate) total: usize,
}

/// Snapshot of a single channel row in the favorites editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FavoritesRow {
    pub(crate) name: String,
    pub(crate) starred: bool,
}

/// Feature store owning the favorites editor overlay state.
#[derive(Clone, Copy)]
pub(crate) struct FavoritesEditorStore {
    editor: Signal<Option<FavoritesEditor>>,
    port: Stored<Rc<dyn FavoritesEditorPort>>,
    hooks: Stored<FavoritesEditorHooks>,
}

impl FavoritesEditorStore {
    pub(crate) fn new(
        port: impl FavoritesEditorPort + 'static,
        hooks: FavoritesEditorHooks,
    ) -> Self {
        Self {
            editor: signal(None),
            port: stored(Rc::new(port) as Rc<dyn FavoritesEditorPort>),
            hooks: stored(hooks),
        }
    }

    fn port(&self) -> Rc<dyn FavoritesEditorPort> {
        self.port.with(|p| Rc::clone(p))
    }

    fn hooks(&self) -> FavoritesEditorHooks {
        self.hooks.with(|h| h.clone())
    }

    pub(crate) fn is_open(&self) -> bool {
        self.editor.with(Option::is_some)
    }

    pub(crate) fn focus(&self) -> Option<usize> {
        self.editor.with(|e| e.as_ref().map(|e| e.focus))
    }

    pub(crate) fn len(&self) -> usize {
        self.editor
            .with(|e| e.as_ref().map_or(0, FavoritesEditor::len))
    }

    pub(crate) fn clear_confirmation(&self) -> Option<bool> {
        self.editor
            .with(|e| e.as_ref().and_then(|e| e.clear_confirmation))
    }

    pub(crate) fn focused_control(&self) -> Option<usize> {
        self.editor.with(|e| {
            e.as_ref()
                .filter(|e| e.clear_confirmation.is_none())
                .and_then(|e| e.control)
        })
    }

    pub(crate) fn row_focused(&self, index: usize) -> bool {
        self.editor.with(|e| {
            e.as_ref().is_some_and(|e| {
                e.focus == index && e.control.is_none() && e.clear_confirmation.is_none()
            })
        })
    }

    pub(crate) fn header(&self) -> Option<FavoritesHeader> {
        let port = self.port();
        let hooks = self.hooks();
        self.editor.with(|e| {
            e.as_ref().map(|e| {
                let mut starred = 0;
                (hooks.with_favorites)(&mut |f| starred = e.starred(f));
                FavoritesHeader {
                    group: port.entry_name(e.group),
                    starred,
                    total: e.len(),
                }
            })
        })
    }

    pub(crate) fn row(&self, index: usize) -> Option<FavoritesRow> {
        let port = self.port();
        let hooks = self.hooks();
        let (channel, group) = self.editor.with(|e| {
            let editor = e.as_ref()?;
            Some((editor.channel(index)?, editor.group))
        })?;
        let mut starred = false;
        (hooks.with_favorites)(&mut |f| starred = f.contains(&channel));
        let mut name = port.channel_name(channel);
        if group == iptv_presentation::lists::RECENT
            && let Some(label) = crate::kit::listing_labels::history_channel_label(
                &name,
                None,
                (hooks.score_privacy)(),
            )
        {
            name = label;
        }
        Some(FavoritesRow { name, starred })
    }

    /// Opens the editor on the list that owns the action, at its selected channel.
    pub(crate) fn open(&self, list: &ListId, channel: Option<usize>) {
        let port = self.port();
        let Some(group) = port.resolve_list(list) else {
            return;
        };
        let channels = (self.hooks().current_guide_list)();
        let channels = if channels.entry() == group {
            channels
        } else {
            port.build_channel_list(group)
        };
        let mut editor = FavoritesEditor::new(group, channels.channels().to_vec());
        editor.focus = channel.and_then(|ch| channels.row_of(ch)).unwrap_or(0);
        self.editor.set(Some(editor));
    }

    pub(crate) fn close(&self) {
        self.editor.set(None);
    }

    pub(crate) fn move_focus(&self, step: isize) {
        self.editor
            .update(|e| e.iter_mut().for_each(|e| e.move_focus(step)));
    }

    pub(crate) fn toggle(&self) {
        if let Some(editor) = self.editor.get() {
            self.port().edit_favorites(&mut |fav| editor.toggle(fav));
        }
    }

    pub(crate) fn press_row(&self, index: usize) {
        self.editor.update(|e| {
            e.iter_mut().for_each(|e| {
                e.focus = index;
                e.control = None;
            })
        });
        self.toggle();
    }

    pub(crate) fn set_group(&self) {
        if let Some(editor) = self.editor.get() {
            self.port().edit_favorites(&mut |fav| editor.set_group(fav));
        }
    }

    pub(crate) fn request_clear(&self) {
        self.editor.update(|editor| {
            if let Some(editor) = editor {
                editor.request_clear();
            }
        });
    }

    pub(crate) fn resolve_clear(&self, confirmed: bool) {
        if let Some(mut editor) = self.editor.get_untracked() {
            if confirmed {
                self.port()
                    .edit_favorites(&mut |fav| editor.resolve_clear(fav, true));
            } else {
                editor.clear_confirmation = None;
            }
            self.editor.set(Some(editor));
        }
    }

    pub(crate) fn key(&self, action: Action) {
        let Some(editor) = self.editor.get_untracked() else {
            return;
        };
        if let Some(remove) = editor.clear_confirmation {
            match action {
                Action::MoveUp | Action::MoveDown | Action::MoveLeft | Action::MoveRight => {
                    self.editor
                        .update(|e| e.as_mut().unwrap().clear_confirmation = Some(!remove));
                }
                Action::Select => self.resolve_clear(remove),
                Action::Back => self.resolve_clear(false),
                _ => {}
            }
        } else if let Some(control) = editor.control {
            match action {
                Action::MoveLeft | Action::MoveRight => {
                    let next = if action == Action::MoveLeft {
                        control.saturating_sub(1)
                    } else {
                        (control + 1).min(2)
                    };
                    self.editor
                        .update(|e| e.as_mut().unwrap().control = Some(next));
                }
                Action::MoveDown => self.editor.update(|e| e.as_mut().unwrap().control = None),
                Action::Select => match control {
                    0 => self.set_group(),
                    1 => self.request_clear(),
                    _ => self.close(),
                },
                Action::Back => self.close(),
                _ => {}
            }
        } else {
            match action {
                Action::MoveUp if editor.focus == 0 => {
                    self.editor
                        .update(|e| e.as_mut().unwrap().control = Some(0));
                }
                Action::MoveUp => self.move_focus(-1),
                Action::MoveDown => self.move_focus(1),
                Action::Select => self.toggle(),
                Action::MoveRight => self.set_group(),
                Action::Back => self.close(),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;
    use std::cell::RefCell;

    struct FakePort {
        resolved_group: Option<usize>,
        channels: Vec<usize>,
        favorites: Rc<RefCell<BTreeSet<usize>>>,
    }

    impl FavoritesEditorPort for FakePort {
        fn resolve_list(&self, _list: &ListId) -> Option<usize> {
            self.resolved_group
        }

        fn build_channel_list(&self, group: usize) -> Rc<ChannelList> {
            Rc::new(ChannelList::new(group, self.channels.clone()))
        }

        fn entry_name(&self, group: usize) -> GroupName {
            GroupName::Named(format!("Group {group}"))
        }

        fn channel_name(&self, channel: usize) -> String {
            format!("Channel {channel}")
        }

        fn edit_favorites(&self, change: &mut dyn FnMut(&mut BTreeSet<usize>)) {
            change(&mut self.favorites.borrow_mut());
        }
    }

    fn make_store(
        resolved_group: Option<usize>,
        channels: Vec<usize>,
    ) -> (FavoritesEditorStore, Rc<RefCell<BTreeSet<usize>>>) {
        let favorites = Rc::new(RefCell::new(BTreeSet::new()));
        let fav_read = Rc::clone(&favorites);
        let guide_list = Rc::new(ChannelList::new(99, vec![]));
        let port = FakePort {
            resolved_group,
            channels,
            favorites: Rc::clone(&favorites),
        };
        let hooks = FavoritesEditorHooks {
            current_guide_list: Rc::new(move || Rc::clone(&guide_list)),
            with_favorites: Rc::new(move |f| f(&fav_read.borrow())),
            score_privacy: Rc::new(crate::root::sports_watch::visible_privacy_for_tests),
        };
        (FavoritesEditorStore::new(port, hooks), favorites)
    }

    #[test]
    fn open_toggle_add_all_and_confirm_clear() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let (store, favorites) = make_store(Some(2), vec![10, 20, 30]);
            assert!(!store.is_open());

            store.open(&ListId::Group("News".into()), Some(20));
            assert!(store.is_open());
            assert_eq!(store.focus(), Some(1));
            assert_eq!(store.len(), 3);
            assert_eq!(
                store.header(),
                Some(FavoritesHeader {
                    group: GroupName::Named("Group 2".into()),
                    starred: 0,
                    total: 3,
                })
            );

            // OK toggles channel 20.
            store.key(Action::Select);
            assert!(favorites.borrow().contains(&20));
            assert_eq!(
                store.row(1),
                Some(FavoritesRow {
                    name: "Channel 20".into(),
                    starred: true,
                })
            );

            // Right adds the whole group.
            store.key(Action::MoveRight);
            assert_eq!(*favorites.borrow(), BTreeSet::from([10, 20, 30]));

            // Move to first row, then Up to toolbar, Right to Remove all, Select opens confirmation.
            store.key(Action::MoveUp);
            assert_eq!(store.focus(), Some(0));
            store.key(Action::MoveUp);
            assert_eq!(store.focused_control(), Some(0));
            store.key(Action::MoveRight);
            assert_eq!(store.focused_control(), Some(1));
            store.key(Action::Select);
            assert_eq!(store.clear_confirmation(), Some(false));

            // Cancel preserves favorites.
            store.key(Action::Select);
            assert_eq!(store.clear_confirmation(), None);
            assert_eq!(favorites.borrow().len(), 3);

            // Re-request, move to Remove all, confirm clears favorites.
            store.request_clear();
            store.key(Action::MoveRight);
            assert_eq!(store.clear_confirmation(), Some(true));
            store.key(Action::Select);
            assert!(favorites.borrow().is_empty());

            // Back closes editor.
            store.key(Action::Back);
            assert!(!store.is_open());
        });
        owner.dispose();
    }
}
