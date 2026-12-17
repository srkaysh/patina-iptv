//! Fake `FavoritesEditorPort` and store tests for [`FavoritesEditorStore`].

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use iptv_core::guide::GroupName;
use iptv_nav::Action;
use iptv_presentation::lists::{ALL, ChannelList, ListId};
use nsh_core::element::{Runtime, create_root};

use crate::stores::favorites_editor::{
    FavoritesEditorHooks, FavoritesEditorPort, FavoritesEditorStore, FavoritesHeader, FavoritesRow,
};

#[derive(Default)]
pub(crate) struct FakeFavoritesEditorState {
    pub(crate) favorites: RefCell<BTreeSet<usize>>,
    pub(crate) fail_resolve: Cell<bool>,
    pub(crate) fail_edit: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
}

pub(crate) struct FakeFavoritesEditorPort {
    pub(crate) state: Rc<FakeFavoritesEditorState>,
}

impl FavoritesEditorPort for FakeFavoritesEditorPort {
    fn resolve_list(&self, list: &ListId) -> Option<usize> {
        self.state
            .calls
            .borrow_mut()
            .push("resolve_list".to_owned());
        if self.state.fail_resolve.get() {
            return None;
        }
        match list {
            ListId::All => Some(ALL),
            _ => None,
        }
    }

    fn build_channel_list(&self, group: usize) -> Rc<ChannelList> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("build_channel_list({group})"));
        Rc::new(ChannelList::new(group, vec![0, 1, 2]))
    }

    fn entry_name(&self, _group: usize) -> GroupName {
        GroupName::AllChannels
    }

    fn channel_name(&self, channel: usize) -> String {
        format!("Channel {channel}")
    }

    fn edit_favorites(&self, change: &mut dyn FnMut(&mut BTreeSet<usize>)) {
        self.state
            .calls
            .borrow_mut()
            .push("edit_favorites".to_owned());
        if !self.state.fail_edit.get() {
            change(&mut self.state.favorites.borrow_mut());
        }
    }
}

#[test]
fn favorites_editor_open_toggle_set_group_clear_and_close() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeFavoritesEditorState::default());
    let (owner, store) = create_root(|| {
        let s_fav = Rc::clone(&state);
        FavoritesEditorStore::new(
            FakeFavoritesEditorPort {
                state: Rc::clone(&state),
            },
            FavoritesEditorHooks {
                current_guide_list: Rc::new(|| Rc::new(ChannelList::new(ALL, vec![0, 1, 2]))),
                with_favorites: Rc::new(move |f| f(&s_fav.favorites.borrow())),
                score_privacy: Rc::new(crate::root::sports_watch::visible_privacy_for_tests),
            },
        )
    });

    assert!(!store.is_open());
    store.open(&ListId::All, Some(1));
    assert!(store.is_open());
    assert_eq!(store.len(), 3);
    assert_eq!(store.focus(), Some(1));
    assert!(store.row_focused(1));
    assert_eq!(
        store.header(),
        Some(FavoritesHeader {
            group: GroupName::AllChannels,
            starred: 0,
            total: 3,
        })
    );

    // Toggle focused row (channel 1) stars it via port::edit_favorites.
    store.toggle();
    assert_eq!(
        store.row(1),
        Some(FavoritesRow {
            name: "Channel 1".to_owned(),
            starred: true,
        })
    );

    // press_row(0) focuses row 0 and stars channel 0.
    store.press_row(0);
    assert_eq!(store.focus(), Some(0));
    assert!(state.favorites.borrow().contains(&0));
    assert!(state.favorites.borrow().contains(&1));

    // set_group stars all 3 channels.
    store.set_group();
    assert_eq!(state.favorites.borrow().len(), 3);

    // request_clear opens confirmation; resolve_clear(true) clears all favorites.
    store.request_clear();
    assert!(store.clear_confirmation().is_some());
    store.resolve_clear(true);
    assert!(store.clear_confirmation().is_none());
    assert!(state.favorites.borrow().is_empty());

    // Navigation and close.
    store.move_focus(1);
    store.key(Action::Back);
    assert!(!store.is_open());

    owner.dispose();
}

#[test]
fn favorites_editor_unresolved_list_does_not_open() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeFavoritesEditorState::default());
    state.fail_resolve.set(true);
    let (owner, store) = create_root(|| {
        let s_fav = Rc::clone(&state);
        FavoritesEditorStore::new(
            FakeFavoritesEditorPort {
                state: Rc::clone(&state),
            },
            FavoritesEditorHooks {
                current_guide_list: Rc::new(|| Rc::new(ChannelList::new(ALL, vec![0, 1, 2]))),
                with_favorites: Rc::new(move |f| f(&s_fav.favorites.borrow())),
                score_privacy: Rc::new(crate::root::sports_watch::visible_privacy_for_tests),
            },
        )
    });

    store.open(&ListId::All, Some(0));
    assert!(!store.is_open());
    assert_eq!(store.len(), 0);
    assert_eq!(store.header(), None);
    store.toggle();
    assert!(!state.calls.borrow().iter().any(|c| c == "edit_favorites"));

    owner.dispose();
}
