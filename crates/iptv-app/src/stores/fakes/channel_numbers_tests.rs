//! Lines that name a channel put its number before the name only while
//! channels show their numbers (`guide.show_channel_numbers`), also when
//! the setting changes while they are on screen (#773).
use std::rc::Rc;

use iptv_presentation::chooser::Kind;
use iptv_search::ChannelId;
use nsh_core::element::{Runtime, create_root};
use nsh_core::prelude::*;

use super::{NoTasks, chooser, search};
use crate::stores::{
    chooser::{ChooserStore, HistoryItem},
    ports::{KeyboardPort, NoticePort, StoreNotice},
    search::{SearchRegistry, SearchStore},
};

struct NoUi;

impl NoticePort for NoUi {
    fn notify(&self, notice: StoreNotice) {
        panic!("unexpected store notice: {notice:?}");
    }
}

impl KeyboardPort for NoUi {
    fn dismiss_keyboard(&self) {}
}

#[test]
fn an_open_history_drops_its_numbers_when_they_are_turned_off() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (store, shown)) = create_root(|| {
        let shown = signal(true);
        let mut hooks = chooser::hooks();
        hooks.channel_number = Rc::new(move |channel| shown.get().then_some(channel as u32 + 1));
        let port = history_of_local_e();
        let store = ChooserStore::new(port, NoTasks, hooks);
        store.open(Kind::History);
        (store, shown)
    });
    let label = || store.row(0).unwrap().label;
    assert!(label().starts_with("5  Local E · "), "{}", label());
    shown.set(false);
    assert!(label().starts_with("Local E · "), "{}", label());
    owner.dispose();
}

#[test]
fn an_evicted_history_row_does_not_reuse_a_previously_shown_score() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (store, cleared)) = create_root(|| {
        let mut port = history_of_local_e();
        port.history[0].name = "Local E 2:1".into();
        let cleared = Rc::clone(&port.cleared);
        let mut hooks = chooser::hooks();
        hooks.channel_number = Rc::new(|index| Some(index as u32 + 1));
        hooks.play_recent = Rc::new(|_| panic!("cannot play a cleared entry"));
        let store = ChooserStore::new(port, NoTasks, hooks);
        store.open(Kind::History);
        (store, cleared)
    });
    assert!(store.row(0).unwrap().label.contains("Local E 2:1"));
    // The owner no longer returns a row for this key. Its cached label
    // came from an earlier privacy decision and can contain results.
    cleared.set(true);
    assert!(!store.row(0).unwrap().label.contains("2:1"));
    store.pick(0);
    let row = store.row(0).expect("cleared placeholder");
    assert!(row.disabled);
    assert!(!row.label.contains('5'));
    owner.dispose();
}

/// A History of Local E, channel 4 of the catalog by its key.
fn history_of_local_e() -> chooser::FakeChooserPort {
    let port = chooser::FakeChooserPort {
        history: vec![HistoryItem {
            name: "Local E".into(),
            listing: None,
            key: "e".into(),
        }],
        ..Default::default()
    };
    port.channels.borrow_mut().insert("e".into(), 4);
    port
}

/// Refreshes while the History is open, as drawn: each catalog swap
/// redraws the row with the channel's number in the catalog now, none
/// while it is gone, and its number again once a refresh restores it.
#[test]
fn an_open_history_numbers_its_channels_in_the_current_catalog() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let port = history_of_local_e();
    let channels = Rc::clone(&port.channels);
    let (owner, (label, catalog)) = create_root(|| {
        let catalog = signal(0u64);
        let mut hooks = chooser::hooks();
        hooks.channel_number = Rc::new(|channel| Some(channel as u32 + 1));
        hooks.observe_history = Rc::new(move || {
            catalog.get();
        });
        let store = ChooserStore::new(port, NoTasks, hooks);
        store.open(Kind::History);
        // The row's label as its view draws it: recomputed only when what
        // it read changes.
        let label = computed(move || store.row(0).map(|row| row.label));
        (label, catalog)
    });
    let refresh = |channel: Option<usize>| {
        match channel {
            Some(channel) => channels.borrow_mut().insert("e".into(), channel),
            None => channels.borrow_mut().remove("e"),
        };
        catalog.update(|v| *v += 1);
        label.get().unwrap()
    };
    assert!(label.get().unwrap().starts_with("5  Local E · "));
    let moved = refresh(Some(7));
    assert!(moved.starts_with("8  Local E · "), "{moved}");
    let removed = refresh(None);
    assert!(removed.starts_with("Local E · "), "{removed}");
    let restored = refresh(Some(2));
    assert!(restored.starts_with("3  Local E · "), "{restored}");
    owner.dispose();
}

#[test]
fn a_channel_search_result_drops_its_number_when_numbers_are_turned_off() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (store, shown)) = create_root(|| {
        let shown = signal(true);
        let mut hooks = search::hooks();
        hooks.channel_numbers_shown = Rc::new(move || shown.get());
        let mut port = search::FakeSearchPort::default();
        port.channel = Some((4, 5, "Local E".into()));
        let store = SearchStore::new(
            1,
            SearchRegistry::new(),
            port,
            NoTasks,
            NoUi,
            NoUi,
            crate::stores::surfaces::SurfacesStore::new(),
            hooks,
        );
        (store, shown)
    });
    let line = || {
        store
            .channel_row_info(&ChannelId::new(None, "e"))
            .unwrap()
            .0
    };
    assert_eq!(line(), "5   Local E");
    shown.set(false);
    assert_eq!(line(), "Local E");
    owner.dispose();
}

#[test]
fn mounted_history_updates_when_another_window_clears_recent_channels() {
    use super::playback_controllers_tests::{
        FixtureStores,
        seeded::{SeedOptions, run_seeded_async},
    };
    use crate::stores::shared::SharedCommand;
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            let key = env.runtime.schedule().channel_key(0).unwrap();
            env.runtime.record_played(&key);
            let label = ui.run(|| {
                let chooser =
                    crate::root::chooser::build_chooser_store(ui, Rc::clone(&env.runtime));
                chooser.open(Kind::History);
                computed(move || chooser.row(0).unwrap().label)
            });
            let shown = label.get();
            assert!(env.runtime.clear_recent_channels().await);
            assert!(env.runtime.recent_channels().is_empty());
            crate::root::shared::apply(ui, SharedCommand::BumpListVersion);
            assert_ne!(label.get(), shown);
            fx.dispose();
        })
    });
}
