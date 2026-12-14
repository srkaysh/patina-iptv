//! Public commands preserve source ownership and committed user edits across restart.
use crate::common;
use crate::support;

use iptv_core::organization::Edit;
use iptv_library::{OrganizationScope, SourceId};
use iptv_providers::ContentId;
use iptv_runtime::{Ports, Runtime, commands, model::DatabaseKey};
use iptv_store_sqlite::{ChannelScope, Store};
use std::{path::Path, rc::Rc};
use support::block_on;

fn seeded() -> (
    tempfile::TempDir,
    DatabaseKey,
    SourceId,
    SourceId,
    Vec<ContentId>,
) {
    let dir = tempfile::tempdir().unwrap();
    let key = DatabaseKey::from_bytes([0x74; 32]);
    let mut store = Store::open_encrypted(dir.path().join("iptv.sqlite"), &key).unwrap();
    let first = store
        .add_source(&common::m3u_source("Generated first"))
        .unwrap();
    let second = store
        .add_source(&common::m3u_source("Generated second"))
        .unwrap();
    let catalog = common::catalog(4, 2, common::XT_PASSWORD);
    common::replace(&mut store, first, &catalog);
    common::replace(&mut store, second, &catalog);
    let keys = catalog.channels.iter().map(|c| c.id.clone()).collect();
    (dir, key, first, second, keys)
}

fn owner(path: &Path, key: &DatabaseKey) -> Rc<Runtime> {
    let key = key.clone();
    let owner = Rc::new(Runtime::new(Ports::new(path.to_owned(), move |_| {
        Ok(key.clone())
    })));
    owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
    owner.start_services();
    owner
}

#[test]
fn custom_membership_move_rejects_foreign_sources_and_survives_restart() {
    let (dir, key, first, second, keys) = seeded();
    let runtime = owner(dir.path(), &key);
    for (source, name) in [
        (first, "Generated A"),
        (first, "Generated B"),
        (second, "Foreign"),
    ] {
        block_on(commands::save_custom_group(
            &runtime,
            source,
            None,
            name.into(),
        ))
        .unwrap();
    }
    let groups = block_on(commands::custom_groups(&runtime, first)).unwrap();
    let a = groups.iter().find(|g| g.name == "Generated A").unwrap().id;
    let b = groups.iter().find(|g| g.name == "Generated B").unwrap().id;
    let foreign = block_on(commands::custom_groups(&runtime, second)).unwrap()[0].id;
    assert_eq!(
        block_on(commands::transfer_custom_members(
            &runtime,
            first,
            None,
            a,
            keys[..3].to_vec(),
            false,
        ))
        .unwrap(),
        3
    );
    assert!(
        block_on(commands::transfer_custom_members(
            &runtime,
            first,
            Some(a),
            foreign,
            keys[..2].to_vec(),
            true,
        ))
        .is_err()
    );
    assert_eq!(
        block_on(commands::members(&runtime, first, ChannelScope::Custom(a)))
            .unwrap()
            .len(),
        3
    );
    assert!(
        block_on(commands::members(
            &runtime,
            second,
            ChannelScope::Custom(foreign)
        ))
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        block_on(commands::transfer_custom_members(
            &runtime,
            first,
            Some(a),
            b,
            keys[..2].to_vec(),
            true,
        ))
        .unwrap(),
        2
    );
    block_on(commands::remove_custom_members(
        &runtime,
        b,
        vec![keys[0].clone()],
    ))
    .unwrap();
    block_on(commands::save_custom_group(
        &runtime,
        first,
        Some(b),
        "Renamed generated".into(),
    ))
    .unwrap();
    assert!(runtime.drain_services());
    drop(runtime);

    let runtime = owner(dir.path(), &key);
    let (groups, members) = block_on(commands::group_members(
        &runtime,
        first,
        ChannelScope::Custom(b),
    ))
    .unwrap();
    assert!(
        groups
            .iter()
            .any(|g| g.id == b && g.name == "Renamed generated" && g.channel_count == 1)
    );
    assert_eq!(
        members.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        [keys[1].as_str()]
    );
    assert_eq!(
        block_on(commands::members(&runtime, first, ChannelScope::Custom(a))).unwrap()[0].id,
        keys[2].as_str()
    );
    block_on(commands::delete_custom_group(&runtime, b)).unwrap();
    assert!(
        block_on(commands::custom_groups(&runtime, first))
            .unwrap()
            .iter()
            .all(|g| g.id != b)
    );
    // Deleting a user group must not delete either provider's channels.
    assert_eq!(
        block_on(commands::members(&runtime, first, ChannelScope::All))
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        block_on(commands::members(&runtime, second, ChannelScope::All))
            .unwrap()
            .len(),
        4
    );
    assert!(runtime.drain_services());
}

#[test]
fn organization_edits_preserve_provider_identity_and_the_other_source() {
    let (dir, key, first, second, keys) = seeded();
    let incarnation = Store::open_encrypted(dir.path().join("iptv.sqlite"), &key)
        .unwrap()
        .source_incarnation(first)
        .unwrap();
    let runtime = owner(dir.path(), &key);
    let stored_name = || {
        block_on(commands::organization_items(
            &runtime,
            first,
            OrganizationScope::Channels,
            vec![],
        ))
        .unwrap()
        .into_iter()
        .find(|item| item.id == keys[0].as_str())
        .unwrap()
        .name
    };
    let provider_name = stored_name();
    assert!(
        block_on(commands::rename_channel(
            &runtime,
            first,
            "previous-generated-incarnation".into(),
            keys[0].to_string(),
            "Stale editor name".into(),
        ))
        .is_err()
    );
    assert_eq!(stored_name(), provider_name);
    block_on(commands::rename_channel(
        &runtime,
        first,
        incarnation.clone(),
        keys[0].to_string(),
        " Generated alias ".into(),
    ))
    .unwrap();
    assert!(
        block_on(commands::rename_channel(
            &runtime,
            first,
            "previous-generated-incarnation".into(),
            keys[0].to_string(),
            String::new(),
        ))
        .is_err(),
        "restore must reject the same stale playlist as rename"
    );
    assert!(
        block_on(commands::rename_organization_item(
            &runtime,
            first,
            OrganizationScope::Channels,
            keys[0].to_string(),
            "Stale org name".into(),
            "previous-generated-incarnation".into(),
        ))
        .is_err(),
        "ordinary organization rename must reject a stale playlist incarnation"
    );
    assert_eq!(stored_name(), "Generated alias");
    block_on(commands::rename_organization_item(
        &runtime,
        first,
        OrganizationScope::Channels,
        keys[0].to_string(),
        "Generated org alias".into(),
        incarnation.clone(),
    ))
    .unwrap();
    assert_eq!(stored_name(), "Generated org alias");
    let groups = block_on(commands::organization_items(
        &runtime,
        first,
        OrganizationScope::Groups,
        vec![],
    ))
    .unwrap();
    let group_id = groups[0].id.clone();
    let provider_group_name = groups[0].name.clone();
    let stored_group_name = || {
        block_on(commands::organization_items(
            &runtime,
            first,
            OrganizationScope::Groups,
            vec![],
        ))
        .unwrap()
        .into_iter()
        .find(|item| item.id == group_id)
        .unwrap()
        .name
    };
    assert!(
        block_on(commands::rename_organization_item(
            &runtime,
            first,
            OrganizationScope::Groups,
            group_id.clone(),
            "Stale group name".into(),
            "previous-generated-incarnation".into(),
        ))
        .is_err(),
        "ordinary group rename must reject a stale playlist incarnation"
    );
    assert_eq!(stored_group_name(), provider_group_name);
    block_on(commands::rename_organization_item(
        &runtime,
        first,
        OrganizationScope::Groups,
        group_id.clone(),
        "Generated group alias".into(),
        incarnation,
    ))
    .unwrap();
    assert_eq!(stored_group_name(), "Generated group alias");
    block_on(commands::hide_channel(&runtime, first, keys[0].to_string())).unwrap();
    let items = block_on(commands::organization_items(
        &runtime,
        first,
        OrganizationScope::Channels,
        vec![],
    ))
    .unwrap();
    let changed = items.iter().find(|i| i.id == keys[0].as_str()).unwrap();
    assert_eq!(changed.name, "Generated org alias");
    assert!(changed.hidden);
    block_on(commands::edit_organization(
        &runtime,
        first,
        OrganizationScope::Channels,
        items.clone(),
        changed.clone(),
        Edit::Last,
        Default::default(),
    ))
    .unwrap();
    assert_eq!(
        block_on(commands::organization_items(
            &runtime,
            first,
            OrganizationScope::Channels,
            vec![]
        ))
        .unwrap()
        .last()
        .unwrap()
        .id,
        keys[0].as_str()
    );
    // Favorites' provider reset is independent of the customized all-channel order.
    assert_eq!(
        block_on(commands::favorite_provider_order(
            &runtime,
            first,
            vec![keys[3].to_string(), keys[0].to_string()],
        ))
        .unwrap(),
        [keys[0].to_string(), keys[3].to_string()]
    );
    assert!(runtime.drain_services());
    drop(runtime);

    let runtime = owner(dir.path(), &key);
    let foreign = block_on(commands::organization_items(
        &runtime,
        second,
        OrganizationScope::Channels,
        vec![],
    ))
    .unwrap();
    assert!(
        foreign
            .iter()
            .all(|i| !i.hidden && i.name != "Generated org alias" && i.name != "Generated alias")
    );
    let current = block_on(commands::organization_items(
        &runtime,
        first,
        OrganizationScope::Channels,
        vec![],
    ))
    .unwrap();
    assert_eq!(current.last().unwrap().id, keys[0].as_str());
    assert_eq!(current.last().unwrap().name, "Generated org alias");
    let channel = block_on(commands::channel(&runtime, first, keys[0].clone()))
        .unwrap()
        .unwrap();
    assert_eq!(channel.channel.id, keys[0]);
    let edited = current.last().unwrap().clone();
    block_on(commands::edit_organization(
        &runtime,
        first,
        OrganizationScope::Channels,
        current,
        edited,
        Edit::ResetName,
        Default::default(),
    ))
    .unwrap();
    assert_eq!(
        block_on(commands::organization_items(
            &runtime,
            first,
            OrganizationScope::Channels,
            vec![]
        ))
        .unwrap()
        .last()
        .unwrap()
        .name,
        provider_name
    );
    assert!(runtime.drain_services());
}

#[test]
fn legacy_history_is_consumed_once_and_cannot_replace_newer_committed_history() {
    let (dir, key, _, _, _) = seeded();
    let legacy = dir.path().join("generated-history.json");
    std::fs::write(&legacy, br#"["Generated old search"]"#).unwrap();
    let runtime = owner(dir.path(), &key);
    assert_eq!(
        block_on(commands::load_search_history(&runtime, legacy.clone())).unwrap(),
        ["Generated old search"]
    );
    assert!(!legacy.exists());
    block_on(commands::save_search_history(
        &runtime,
        vec!["Generated newer search".into()],
    ))
    .unwrap();
    std::fs::write(&legacy, br#"["Generated stale search"]"#).unwrap();
    assert_eq!(
        block_on(commands::load_search_history(&runtime, legacy.clone())).unwrap(),
        ["Generated newer search"]
    );
    assert!(!legacy.exists());
    assert!(runtime.drain_services());
    drop(runtime);
    let runtime = owner(dir.path(), &key);
    std::fs::write(&legacy, b"generated malformed JSON").unwrap();
    assert_eq!(
        block_on(commands::load_search_history(&runtime, legacy.clone())).unwrap(),
        ["Generated newer search"]
    );
    assert!(!legacy.exists());
    assert!(runtime.drain_services());
}

#[test]
fn privacy_clears_remove_durable_watch_and_search_history() {
    let (dir, key, first, _, keys) = seeded();
    {
        let mut store = Store::open_encrypted(dir.path().join("iptv.sqlite"), &key).unwrap();
        store
            .record_watch(
                first,
                &keys[0],
                iptv_providers::model::ContentKind::Live,
                1,
                None,
            )
            .unwrap();
        store
            .set_search_history(&["Generated private query".into()])
            .unwrap();
    }
    let runtime = owner(dir.path(), &key);
    assert!(block_on(runtime.clear_watch_history()));
    block_on(commands::save_search_history(&runtime, Vec::new())).unwrap();
    assert!(runtime.drain_services());
    drop(runtime);
    let store = Store::open_encrypted(dir.path().join("iptv.sqlite"), &key).unwrap();
    assert!(store.recent(None, None, 20).unwrap().is_empty());
    assert!(store.search_history().unwrap().is_empty());
}

#[test]
fn a_guide_preference_is_persisted_after_its_reply_is_dropped() {
    let (dir, key, source, _, channels) = seeded();
    let runtime = owner(dir.path(), &key);
    let channel = channels[0].as_str();
    drop(commands::set_guide_block(
        &runtime,
        source,
        iptv_core::organization::BlockKind::Channel,
        channel.to_owned(),
        true,
    ));
    block_on(commands::save_search_history(&runtime, Vec::new())).unwrap();
    assert!(
        block_on(commands::guide_channel_blocked(
            &runtime,
            source,
            channel.into()
        ))
        .unwrap()
    );
    assert!(runtime.drain_services());
}

#[test]
fn search_history_clear_orders_unpolled_saves_and_consumes_legacy_input() {
    let (dir, key, _, _, _) = seeded();
    let legacy = dir.path().join("generated-history.json");
    std::fs::write(&legacy, br#"["Generated legacy search"]"#).unwrap();
    let runtime = owner(dir.path(), &key);
    let startup = commands::load_search_history(&runtime, legacy.clone());
    let older = commands::save_search_history(&runtime, vec!["Generated older search".into()]);
    let cleared = commands::clear_search_history(&runtime, legacy.clone());
    block_on(cleared).unwrap();
    // Replies may be polled in any order: invocation determines writer order.
    block_on(older).unwrap();
    block_on(startup).unwrap();
    assert!(
        block_on(commands::load_search_history(&runtime, legacy.clone()))
            .unwrap()
            .is_empty()
    );
    assert!(!legacy.exists());

    // Clearing also consumes a legacy file when startup has not loaded it yet.
    std::fs::write(&legacy, br#"["Generated legacy search"]"#).unwrap();
    let cleared = commands::clear_search_history(&runtime, legacy.clone());
    let loaded = commands::load_search_history(&runtime, legacy.clone());
    assert!(block_on(loaded).unwrap().is_empty());
    block_on(cleared).unwrap();
    assert!(!legacy.exists());
    assert!(runtime.drain_services());
    drop(runtime);
    assert!(
        Store::open_encrypted(dir.path().join("iptv.sqlite"), &key)
            .unwrap()
            .search_history()
            .unwrap()
            .is_empty()
    );
}

fn queries(entries: &[&str]) -> iptv_search::SearchHistory {
    iptv_search::SearchHistory::from_list(entries, iptv_search::SearchHistory::DEFAULT_CAPACITY)
}

#[test]
fn search_history_recovery_keeps_unapplied_queries_unless_cleared() {
    for clear in [false, true] {
        let (dir, key, _, _, _) = seeded();
        let legacy = dir.path().join("search-history.json");
        // A directory cannot be read as a file, even with elevated privileges.
        std::fs::create_dir(&legacy).unwrap();
        let runtime = owner(dir.path(), &key);
        for query in ["first", "second"] {
            let failed = block_on(runtime.merge_search_history(queries(&[query]))).unwrap_err();
            assert!(!failed.recovered);
            assert!(!runtime.search_history_loaded());
        }
        let db = dir.path().join("iptv.sqlite");
        assert!(
            Store::open_encrypted(&db, &key)
                .unwrap()
                .search_history()
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir(&legacy).unwrap();
        std::fs::write(&legacy, br#"["older"]"#).unwrap();
        if clear {
            block_on(runtime.clear_search_history()).unwrap();
        }
        assert!(block_on(runtime.refresh_search_history()).unwrap());
        let expected = if clear {
            vec![]
        } else {
            vec!["second", "first", "older"]
        };
        assert_eq!(runtime.search_history(), expected);
        assert!(!legacy.exists());
        assert!(runtime.drain_services());
        drop(runtime);
        assert_eq!(
            Store::open_encrypted(&db, &key)
                .unwrap()
                .search_history()
                .unwrap(),
            expected
        );
    }
}

#[test]
fn search_history_replies_cannot_replay_edits_or_hide_a_failed_clear() {
    let (dir, key, _, _, _) = seeded();
    let legacy = dir.path().join("search-history.json");
    let runtime = owner(dir.path(), &key);
    let old = runtime.merge_search_history(queries(&["older"]));
    let newer = runtime.merge_search_history(queries(&["newer"]));
    assert!(block_on(newer).unwrap());
    assert!(!block_on(old).unwrap());
    assert_eq!(runtime.search_history(), ["newer", "older"]);

    // The SQLite clear commits, but legacy removal fails. A later successful
    // save must not make the failure disappear or have its cache invalidated.
    std::fs::create_dir(&legacy).unwrap();
    let failed = runtime.clear_search_history();
    // FIFO barrier without attempting legacy migration at this path.
    let other = dir.path().join("absent.json");
    assert!(
        block_on(commands::load_search_history(&runtime, other))
            .unwrap()
            .is_empty()
    );
    std::fs::remove_dir(&legacy).unwrap();
    assert!(block_on(runtime.merge_search_history(queries(&["latest"]))).unwrap());
    assert!(block_on(failed).is_err());
    assert_eq!(runtime.search_history(), ["latest"]);
    assert!(runtime.drain_services());
    drop(runtime);
    assert_eq!(
        Store::open_encrypted(dir.path().join("iptv.sqlite"), &key)
            .unwrap()
            .search_history()
            .unwrap(),
        ["latest"]
    );
}

#[test]
fn search_history_on_a_restarted_service_rejects_old_edits_and_replies() {
    let (dir, key, _, _, _) = seeded();
    let runtime = owner(dir.path(), &key);
    let legacy = dir.path().join("search-history.json");
    let stale_read = runtime.refresh_search_history();
    // Finish the writer read, retaining its reply until after the restart.
    assert!(
        block_on(commands::load_search_history(&runtime, legacy.clone()))
            .unwrap()
            .is_empty()
    );
    std::fs::create_dir(&legacy).unwrap();
    assert!(block_on(runtime.merge_search_history(queries(&["abandoned"]))).is_err());
    std::fs::remove_dir(&legacy).unwrap();
    let previous = runtime.search_history_epoch();
    runtime.start_services();
    assert_ne!(runtime.search_history_epoch(), previous);
    assert!(block_on(runtime.merge_search_history(queries(&["current"]))).unwrap());
    assert!(!block_on(stale_read).unwrap());
    assert_eq!(runtime.search_history(), ["current"]);
    assert_eq!(
        block_on(commands::load_search_history(&runtime, legacy)).unwrap(),
        ["current"]
    );
    assert!(runtime.drain_services());
}

#[test]
fn search_history_reconciles_rejected_sqlite_writes_without_replaying_them() {
    for operation in ["DELETE", "INSERT"] {
        let (dir, key, _, _, _) = seeded();
        let db = dir.path().join("iptv.sqlite");
        let runtime = owner(dir.path(), &key);
        assert!(block_on(runtime.merge_search_history(queries(&["original"]))).unwrap());
        let raw = rusqlite::Connection::open(&db).unwrap();
        let hex = "74".repeat(32);
        raw.pragma_update(None, "key", format!("x'{hex}'")).unwrap();
        raw.execute_batch(&format!(
            "CREATE TRIGGER generated_history_failure BEFORE {operation} ON search_history
             BEGIN SELECT RAISE(ABORT, 'synthetic history failure'); END;"
        ))
        .unwrap();

        if operation == "DELETE" {
            assert!(block_on(runtime.clear_search_history()).is_err());
        } else {
            let failed =
                block_on(runtime.merge_search_history(queries(&["rejected"]))).unwrap_err();
            assert!(failed.recovered);
        }
        assert_eq!(runtime.search_history(), ["original"], "{operation}");
        raw.execute_batch("DROP TRIGGER generated_history_failure")
            .unwrap();
        drop(raw);
        assert!(block_on(runtime.merge_search_history(queries(&["latest"]))).unwrap());
        assert_eq!(
            runtime.search_history(),
            ["latest", "original"],
            "{operation}"
        );
        assert!(runtime.drain_services());
        drop(runtime);
        assert_eq!(
            Store::open_encrypted(&db, &key)
                .unwrap()
                .search_history()
                .unwrap(),
            ["latest", "original"],
            "{operation}"
        );
    }
}

#[test]
fn a_failed_search_history_merge_cannot_publish_after_clear_or_restart() {
    for restart in [false, true] {
        let (dir, key, _, _, _) = seeded();
        let runtime = owner(dir.path(), &key);
        let legacy = dir.path().join("search-history.json");
        std::fs::create_dir(&legacy).unwrap();
        let failed = runtime.merge_search_history(queries(&["discarded"]));
        // Ensure the write failed while the legacy path was unreadable.
        assert!(block_on(commands::load_search_history(&runtime, legacy.clone())).is_err());
        std::fs::remove_dir(&legacy).unwrap();
        if restart {
            runtime.start_services();
        } else {
            block_on(runtime.clear_search_history()).unwrap();
        }
        assert!(block_on(runtime.merge_search_history(queries(&["current"]))).unwrap());
        assert!(!block_on(failed).unwrap_err().recovered);
        assert_eq!(runtime.search_history(), ["current"]);
        assert_eq!(
            block_on(commands::load_search_history(&runtime, legacy)).unwrap(),
            ["current"]
        );
        assert!(runtime.drain_services());
    }
}
