//! Synthetic catalog exercises direct-ID gates independently of shell menus.
use crate::common;
use crate::support;
use iptv_core::parental::{ContentKind, Pin, Target};
use iptv_runtime::{Ports, Runtime, commands};
use iptv_settings::Value;
use std::rc::Rc;

#[test]
fn channel_category_movie_settings_and_restart_enforce_authority() {
    let directory = tempfile::tempdir().unwrap();
    let key = iptv_runtime::model::DatabaseKey::from_bytes([0x79; 32]);
    let mut store =
        iptv_store_sqlite::Store::open_encrypted(directory.path().join("iptv.sqlite"), &key)
            .unwrap();
    let source = store
        .add_source(&common::m3u_source("Generated parental fixture"))
        .unwrap();
    let incarnation = store.source_incarnation(source).unwrap();
    let other = store
        .add_source(&common::m3u_source("Generated separate playlist"))
        .unwrap();
    let mut catalog = common::catalog(2, 2, common::XT_PASSWORD);
    catalog.groups[0].adult = true;
    catalog.groups.last_mut().unwrap().adult = true;
    catalog.vod[0].is_series = true;
    common::replace(&mut store, source, &catalog);
    common::replace(&mut store, other, &catalog);
    let custom = store
        .create_custom_group(source, "Generated protected collection")
        .unwrap();
    let destination = store
        .create_custom_group(source, "Generated destination")
        .unwrap();
    store
        .add_to_custom_group(custom, &catalog.channels[1].id)
        .unwrap();
    let custom_target = Target {
        source: source.0,
        kind: ContentKind::Group,
        id: format!("custom:{}", custom.0),
    };
    assert!(
        store
            .parental_ancestors(&Target::live(source.0, catalog.channels[1].id.as_str()))
            .unwrap()
            .contains(&custom_target)
    );
    assert!(
        store.parental_memberships().unwrap()
            [&Target::live(source.0, catalog.channels[1].id.as_str())]
            .contains(&custom_target)
    );
    drop(store);
    let owner = Rc::new(Runtime::new(Ports::new(
        directory.path().to_owned(),
        |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x79; 32])),
    )));
    owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
    owner.start_services();
    support::block_on(owner.parental_refresh()).unwrap();
    let recovery =
        support::block_on(owner.parental_change_pin(None, Pin::parse("2468").unwrap())).unwrap();
    assert_eq!(recovery.len(), 32);
    let disabled_future = commands::channel(&owner, source, catalog.channels[0].id.clone());
    owner
        .set_setting("parental.live_enabled", Value::Bool(true))
        .unwrap();
    owner
        .set_setting("parental.vod_enabled", Value::Bool(true))
        .unwrap();
    owner
        .set_setting(
            "parental.require_pin_for",
            Value::Enum("blocked_content_and_settings".into()),
        )
        .unwrap();
    let channel = Target::live(source.0, catalog.channels[0].id.as_str());
    let public = Target::live(source.0, catalog.channels[1].id.as_str());
    let movie = Target {
        source: source.0,
        kind: ContentKind::Movie,
        id: catalog.vod[0].id.as_str().into(),
    };
    support::block_on(owner.parental_set_blocked(movie.clone(), true)).unwrap();
    owner.parental_lock();
    assert!(
        support::block_on(disabled_future).unwrap().is_none(),
        "a command made with protection disabled cannot outlive a protection change"
    );
    assert!(support::block_on(owner.parental_check(&public)).is_ok());
    assert!(support::block_on(owner.parental_check(&channel)).is_err());
    assert!(support::block_on(owner.parental_check(&movie)).is_err());
    let legacy_series = Target {
        kind: ContentKind::Series,
        ..movie.clone()
    };
    assert!(
        support::block_on(owner.parental_check(&legacy_series)).is_err(),
        "Stalker series stored in vod inherit their adult category"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let request = iptv_core::recording::Request {
        source: source.0,
        channel: channel.id.clone(),
        channel_name: "Generated channel".into(),
        title: "Generated program".into(),
        start: now + 3600,
        end: now + 7200,
    };
    assert!(
        support::block_on(owner.schedule_recording(request)).is_err(),
        "direct recording admission must not bypass a locked channel"
    );
    assert!(
        support::block_on(commands::channel(
            &owner,
            source,
            catalog.channels[0].id.clone()
        ))
        .unwrap()
        .is_none()
    );
    assert!(
        owner
            .set_setting("parental.live_enabled", Value::Bool(false))
            .is_err()
    );
    assert!(
        owner
            .set_setting("general.clock", Value::Enum("24h".into()))
            .is_err()
    );
    support::block_on(owner.parental_authorize(channel.clone(), Pin::parse("2468").unwrap()))
        .unwrap();
    assert!(support::block_on(owner.parental_check(&channel)).is_ok());
    assert!(
        support::block_on(commands::channel(
            &owner,
            source,
            catalog.channels[0].id.clone()
        ))
        .unwrap()
        .is_some()
    );
    let pending = commands::channel(&owner, source, catalog.channels[0].id.clone());
    owner.parental_lock();
    assert!(
        support::block_on(pending).unwrap().is_none(),
        "locking revokes a previously constructed command future"
    );
    assert!(!owner.parental_allowed(&Target::live(other.0, catalog.channels[0].id.as_str())));
    assert!(!owner.parental_settings_allowed());
    owner.parental_unblocked_channel_played();
    assert!(support::block_on(owner.parental_check(&channel)).is_err());
    let group = Target {
        source: source.0,
        kind: ContentKind::Group,
        id: catalog.groups[0].id.as_str().into(),
    };
    support::block_on(commands::rename_channel(
        &owner,
        source,
        incarnation.clone(),
        public.id.clone(),
        "Generated alias".into(),
    ))
    .unwrap();
    support::block_on(commands::rename_organization_item(
        &owner,
        source,
        iptv_library::OrganizationScope::Groups,
        group.id.clone(),
        "Generated group name".into(),
        incarnation,
    ))
    .unwrap();
    support::block_on(iptv_runtime::data::rename(
        &owner,
        source,
        "Generated playlist name",
    ))
    .unwrap();
    assert!(!owner.parental_settings_allowed());
    support::block_on(owner.parental_authorize(Target::settings(), Pin::parse("2468").unwrap()))
        .unwrap();
    assert!(owner.parental_settings_allowed());
    support::block_on(owner.parental_set_blocked(group.clone(), false)).unwrap();
    owner.parental_lock();
    assert!(support::block_on(owner.parental_check(&channel)).is_ok());
    support::block_on(owner.parental_authorize(Target::settings(), Pin::parse("2468").unwrap()))
        .unwrap();
    support::block_on(owner.parental_set_blocked(group, true)).unwrap();
    support::block_on(owner.parental_set_blocked(custom_target.clone(), true)).unwrap();
    owner.parental_lock();
    let public_id = catalog.channels[1].id.clone();
    assert!(support::block_on(owner.parental_check(&public)).is_err());
    assert!(
        support::block_on(commands::remove_custom_members(
            &owner,
            custom,
            vec![public_id.clone()]
        ))
        .is_err()
    );
    assert!(support::block_on(commands::delete_custom_group(&owner, custom)).is_err());
    assert!(
        support::block_on(commands::transfer_custom_members(
            &owner,
            source,
            Some(custom),
            destination,
            vec![public_id.clone()],
            true
        ))
        .is_err()
    );
    support::block_on(owner.parental_authorize(Target::settings(), Pin::parse("2468").unwrap()))
        .unwrap();
    let stale_delete = commands::delete_custom_group(&owner, custom);
    owner.parental_lock();
    assert!(support::block_on(stale_delete).is_err());
    support::block_on(owner.parental_authorize(Target::settings(), Pin::parse("2468").unwrap()))
        .unwrap();
    support::block_on(commands::remove_custom_members(
        &owner,
        custom,
        vec![public_id],
    ))
    .unwrap();
    assert!(support::block_on(owner.parental_check(&public)).is_ok());
    support::block_on(commands::delete_custom_group(&owner, custom)).unwrap();
    support::block_on(owner.parental_refresh()).unwrap();
    assert!(!owner.parental_explicitly_blocked(&custom_target));
    owner.set_foreground(false);
    assert!(!owner.parental_settings_allowed());
    assert!(owner.flush_files(std::time::Duration::from_secs(2)));
    assert!(owner.drain_services());
    let second = Rc::new(Runtime::new(Ports::new(
        directory.path().to_owned(),
        |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x79; 32])),
    )));
    second.load_settings();
    second.start_services();
    support::block_on(second.parental_refresh()).unwrap();
    assert!(second.parental_has_pin());
    assert!(support::block_on(second.parental_check(&channel)).is_err());
    assert!(!second.parental_settings_allowed());
    assert!(second.drain_services());
}

#[cfg(feature = "test-support")]
#[test]
fn settings_only_relock_rejects_queued_blocked_custom_group_edits_at_writer() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;
    use std::time::Duration;

    let directory = tempfile::tempdir().unwrap();
    let key = iptv_runtime::model::DatabaseKey::from_bytes([0x7a; 32]);
    let mut store =
        iptv_store_sqlite::Store::open_encrypted(directory.path().join("iptv.sqlite"), &key)
            .unwrap();
    let source = store
        .add_source(&common::m3u_source("Generated custom group relock fixture"))
        .unwrap();
    let catalog = common::catalog(2, 2, common::XT_PASSWORD);
    common::replace(&mut store, source, &catalog);
    let blocked_group = store
        .create_custom_group(source, "Generated blocked collection")
        .unwrap();
    let unblocked_group = store
        .create_custom_group(source, "Generated open collection")
        .unwrap();
    let destination = store
        .create_custom_group(source, "Generated destination")
        .unwrap();
    let ch1 = catalog.channels[0].id.clone();
    let ch2 = catalog.channels[1].id.clone();
    store.add_to_custom_group(blocked_group, &ch1).unwrap();
    store.add_to_custom_group(unblocked_group, &ch2).unwrap();
    let blocked_target = Target {
        source: source.0,
        kind: ContentKind::Group,
        id: format!("custom:{}", blocked_group.0),
    };
    let unblocked_target = Target {
        source: source.0,
        kind: ContentKind::Group,
        id: format!("custom:{}", unblocked_group.0),
    };
    let dest_target = Target {
        source: source.0,
        kind: ContentKind::Group,
        id: format!("custom:{}", destination.0),
    };
    let ch1_target = Target::live(source.0, ch1.as_str());
    let ch2_target = Target::live(source.0, ch2.as_str());
    let initial_memberships = store.parental_memberships().unwrap();
    assert!(
        initial_memberships
            .get(&ch1_target)
            .is_some_and(|groups| groups.contains(&blocked_target)),
        "initial fixture must place ch1 in blocked_group"
    );
    assert!(
        initial_memberships
            .get(&ch2_target)
            .is_some_and(|groups| groups.contains(&unblocked_target)),
        "initial fixture must place ch2 in unblocked_group"
    );
    assert!(
        !initial_memberships
            .get(&ch1_target)
            .is_some_and(|groups| groups.contains(&dest_target)),
        "initial fixture must leave destination empty"
    );
    drop(store);

    let owner = Rc::new(Runtime::new(Ports::new(
        directory.path().to_owned(),
        |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x7a; 32])),
    )));
    owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
    owner.start_services();
    support::block_on(owner.parental_refresh()).unwrap();
    support::block_on(owner.parental_change_pin(None, Pin::parse("2468").unwrap())).unwrap();
    support::block_on(owner.parental_authorize(Target::settings(), Pin::parse("2468").unwrap()))
        .unwrap();
    support::block_on(owner.parental_set_blocked(blocked_target.clone(), true)).unwrap();

    // Hold the writer deterministically so all four edits are queued before
    // settings-only relock runs.
    let writer = owner.host_handle().hold_writer().unwrap();
    assert!(writer.wait_entered(Duration::from_secs(5)));

    let mut queued_remove = std::pin::pin!(commands::remove_custom_members(
        &owner,
        blocked_group,
        vec![ch1.clone()],
    ));
    let mut queued_transfer = std::pin::pin!(commands::transfer_custom_members(
        &owner,
        source,
        Some(blocked_group),
        destination,
        vec![ch1.clone()],
        true,
    ));
    let mut queued_delete = std::pin::pin!(commands::delete_custom_group(&owner, blocked_group));
    let mut queued_unblocked = std::pin::pin!(commands::remove_custom_members(
        &owner,
        unblocked_group,
        vec![ch2.clone()],
    ));
    support::block_on(poll_fn(|cx| {
        assert!(queued_remove.as_mut().poll(cx).is_pending());
        assert!(queued_transfer.as_mut().poll(cx).is_pending());
        assert!(queued_delete.as_mut().poll(cx).is_pending());
        assert!(queued_unblocked.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    }));

    // Settings-only relock bumps `settings_epoch` without bumping global `epoch`.
    owner.parental_lock_settings();
    assert!(!owner.parental_settings_allowed());
    writer.release();

    let remove_err = support::block_on(queued_remove).expect_err(
        "settings-only relock must reject queued remove_custom_members on a blocked custom group",
    );
    assert!(
        remove_err.settings_locked(),
        "expected settings_locked error for queued remove_custom_members, got: {remove_err}"
    );
    let transfer_err = support::block_on(queued_transfer)
        .expect_err("settings-only relock must reject queued moving transfer_custom_members from a blocked custom group");
    assert!(
        transfer_err.settings_locked(),
        "expected settings_locked error for queued moving transfer_custom_members, got: {transfer_err}"
    );
    let delete_err = support::block_on(queued_delete).expect_err(
        "settings-only relock must reject queued delete_custom_group on a blocked custom group",
    );
    assert!(
        delete_err.settings_locked(),
        "expected settings_locked error for queued delete_custom_group, got: {delete_err}"
    );
    support::block_on(queued_unblocked)
        .expect("settings-only relock must not block queued edits on an unblocked custom group");

    // Verify durable state: blocked group and its member are intact; destination is empty;
    // unblocked control persisted removal of ch2 from unblocked_group.
    let check_store =
        iptv_store_sqlite::Store::open_encrypted(directory.path().join("iptv.sqlite"), &key)
            .unwrap();
    assert!(
        check_store
            .parental_custom_group_blocked(blocked_group)
            .unwrap(),
        "blocked custom group must still exist and remain blocked"
    );
    let memberships = check_store.parental_memberships().unwrap();
    assert!(
        memberships
            .get(&ch1_target)
            .is_some_and(|groups| groups.contains(&blocked_target)),
        "ch1 must remain in the blocked custom group"
    );
    assert!(
        !memberships
            .get(&ch1_target)
            .is_some_and(|groups| groups.contains(&dest_target)),
        "ch1 must not have been moved to destination"
    );
    assert!(
        !memberships
            .get(&ch2_target)
            .is_some_and(|groups| groups.contains(&unblocked_target)),
        "ch2 must be persisted as removed from unblocked_group"
    );
    drop(check_store);

    // Positive control: a fresh settings grant succeeds for all three operations.
    support::block_on(owner.parental_authorize(Target::settings(), Pin::parse("2468").unwrap()))
        .unwrap();
    assert_eq!(
        support::block_on(commands::transfer_custom_members(
            &owner,
            source,
            Some(blocked_group),
            destination,
            vec![ch1.clone()],
            true,
        ))
        .unwrap(),
        1
    );
    // Re-add ch1 to test remove_custom_members, then delete_custom_group.
    assert_eq!(
        support::block_on(commands::transfer_custom_members(
            &owner,
            source,
            None,
            blocked_group,
            vec![ch1.clone()],
            false,
        ))
        .unwrap(),
        1
    );
    support::block_on(commands::remove_custom_members(
        &owner,
        blocked_group,
        vec![ch1],
    ))
    .unwrap();
    support::block_on(commands::delete_custom_group(&owner, blocked_group)).unwrap();
    assert!(owner.drain_services());
}

#[test]
fn custom_group_prompts_follow_explicit_source_blocks_and_settings_grants() {
    use iptv_library::CustomGroupId;
    use iptv_runtime::model::DatabaseKey;

    let directory = tempfile::tempdir().unwrap();
    let key = DatabaseKey::from_bytes([0x36; 32]);
    let mut store =
        iptv_store_sqlite::Store::open_encrypted(directory.path().join("iptv.sqlite"), &key)
            .unwrap();
    let mut add = |name| store.add_source(&common::m3u_source(name)).unwrap();
    let source = add("generated");
    let other = add("other");
    let legacy = add("legacy");
    let group = store
        .create_custom_group(source, "Generated collection")
        .unwrap();
    let exact = format!("custom:{}", group.0);
    for (source, kind, id) in [
        (source, ContentKind::Group, exact.clone()),
        (other, ContentKind::Group, "Generated provider".into()),
        (other, ContentKind::Live, exact),
        (legacy, ContentKind::Group, format!("custom:0{}", group.0)),
    ] {
        store
            .set_parental_blocked(
                &Target {
                    source: source.0,
                    kind,
                    id,
                },
                true,
            )
            .unwrap();
    }
    drop(store);
    let owner = Rc::new(Runtime::new(Ports::new(directory.path().into(), |_| {
        Ok(DatabaseKey::from_bytes([0x36; 32]))
    })));
    owner.start_services();
    let check = |required| {
        assert_eq!(owner.custom_groups_open_requires_pin(source), required);
        assert_eq!(
            owner.custom_group_edit_requires_pin(source, group),
            required
        );
        assert!(!owner.custom_group_edit_requires_pin(source, CustomGroupId(group.0 + 1)));
        assert!(!owner.custom_groups_open_requires_pin(other));
        assert!(!owner.custom_group_edit_requires_pin(other, group));
        // Prefix discovery is broader than an exact edit target.
        assert_eq!(owner.custom_groups_open_requires_pin(legacy), required);
        assert!(!owner.custom_group_edit_requires_pin(legacy, group));
    };
    support::block_on(async {
        check(false);
        owner.parental_refresh().await.unwrap();
        assert!(!owner.parental_has_pin());
        assert!(owner.parental_settings_allowed());
        let denied = commands::delete_custom_group(&owner, group)
            .await
            .unwrap_err();
        assert!(denied.settings_locked());
        check(true);
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        for scope in ["blocked_content", "blocked_content_and_settings"] {
            owner
                .set_setting("parental.require_pin_for", Value::choice(scope))
                .unwrap();
            assert_eq!(
                owner.parental_pin_scope()
                    == iptv_runtime::parental::SettingsPinScope::BlockedContentAndSettings,
                scope == "blocked_content_and_settings"
            );
            owner.parental_lock();
            check(true);
            owner
                .parental_authorize(Target::settings(), Pin::parse("2468").unwrap())
                .await
                .unwrap();
            check(false);
        }
        owner.parental_lock_settings();
        check(true);
        // Unlocking the content does not authorize editing its membership.
        owner
            .parental_authorize(
                Target::custom_group(source.0, group.0),
                Pin::parse("2468").unwrap(),
            )
            .await
            .unwrap();
        check(true);
    });
    assert!(owner.drain_services());
}
