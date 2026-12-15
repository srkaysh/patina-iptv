//! Live runtime adapter for [`CustomGroupsPort`].
//!
//! Holds only `Rc<Runtime>` — no `Ui`, no ambient calls, and no sibling
//! feature imports.

use std::rc::Rc;

use iptv_core::membership::Member;
use iptv_core::parental::{ContentKind, Target};
use iptv_library::{ChannelScope, CustomGroup, CustomGroupId, SourceId};
use iptv_providers::ContentId;
use iptv_runtime::Runtime;

use crate::stores::custom_groups::CustomGroupsPort;
use crate::stores::ports::BoxFuture;

pub(crate) struct LiveCustomGroupsPort {
    runtime: Rc<Runtime>,
}

impl LiveCustomGroupsPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }

    fn settings_grant_missing(&self) -> bool {
        !self.runtime.parental_has_pin() || !self.runtime.parental_settings_allowed()
    }
}

impl CustomGroupsPort for LiveCustomGroupsPort {
    fn custom_groups(&self, source: SourceId) -> BoxFuture<Result<Vec<CustomGroup>, ()>> {
        let fut = iptv_runtime::commands::custom_groups(&self.runtime, source);
        Box::pin(async move {
            fut.await.map_err(|error| {
                log::warn!("iptv custom groups: {error}");
            })
        })
    }

    fn members(&self, source: SourceId, scope: ChannelScope) -> BoxFuture<Result<Vec<Member>, ()>> {
        let fut = iptv_runtime::commands::members(&self.runtime, source, scope);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn group_members(
        &self,
        source: SourceId,
        scope: ChannelScope,
    ) -> BoxFuture<Result<(Vec<CustomGroup>, Vec<Member>), ()>> {
        let fut = iptv_runtime::commands::group_members(&self.runtime, source, scope);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn save_custom_group(
        &self,
        source: SourceId,
        rename: Option<CustomGroupId>,
        name: String,
    ) -> BoxFuture<Result<(), ()>> {
        let fut = iptv_runtime::commands::save_custom_group(&self.runtime, source, rename, name);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn remove_custom_members(
        &self,
        group: CustomGroupId,
        ids: Vec<ContentId>,
    ) -> BoxFuture<Result<(), ()>> {
        let fut = iptv_runtime::commands::remove_custom_members(&self.runtime, group, ids);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn transfer_custom_members(
        &self,
        source: SourceId,
        from: Option<CustomGroupId>,
        to: CustomGroupId,
        ids: Vec<ContentId>,
        moving: bool,
    ) -> BoxFuture<Result<usize, ()>> {
        let fut = iptv_runtime::commands::transfer_custom_members(
            &self.runtime,
            source,
            from,
            to,
            ids,
            moving,
        );
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn delete_custom_group(&self, group: CustomGroupId) -> BoxFuture<Result<(), ()>> {
        let fut = iptv_runtime::commands::delete_custom_group(&self.runtime, group);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn notify_organization_changed(&self, source: SourceId) {
        iptv_runtime::data::organization_changed(&self.runtime, source);
    }

    fn needs_parental_for_source(&self, source: SourceId) -> bool {
        self.settings_grant_missing()
            && self.runtime.parental_blocked_targets().iter().any(|t| {
                t.source == source.0 && t.kind == ContentKind::Group && t.id.starts_with("custom:")
            })
    }

    fn needs_parental_for_group(&self, source: SourceId, group: CustomGroupId) -> bool {
        let target = Target {
            source: source.0,
            kind: ContentKind::Group,
            id: format!("custom:{}", group.0),
        };
        self.runtime.parental_explicitly_blocked(&target) && self.settings_grant_missing()
    }
}

#[cfg(test)]
#[test]
fn custom_group_prompts_follow_explicit_source_blocks_and_settings_grants() {
    use iptv_core::parental::Pin;
    use iptv_providers::model::{M3uSourceConfig, Source, SourceConfig};
    use iptv_runtime::model::DatabaseKey;

    let directory = tempfile::tempdir().unwrap();
    let key = DatabaseKey::from_bytes([0x36; 32]);
    let mut store =
        iptv_store_sqlite::Store::open_encrypted(directory.path().join("iptv.sqlite"), &key)
            .unwrap();
    let mut add = |name: &str| {
        store
            .add_source(&Source {
                name: name.into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: iptv_providers::SecretUrl::new(format!(
                        "https://example.test/{name}.m3u"
                    )),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap()
    };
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
    let owner = Rc::new(Runtime::new(iptv_runtime::Ports::new(
        directory.path().into(),
        |_| Ok(DatabaseKey::from_bytes([0x36; 32])),
    )));
    owner.start_services();
    let port = LiveCustomGroupsPort::new(owner.clone());
    let check = |required| {
        assert_eq!(port.needs_parental_for_source(source), required);
        assert_eq!(port.needs_parental_for_group(source, group), required);
        assert!(!port.needs_parental_for_group(source, CustomGroupId(group.0 + 1)));
        assert!(!port.needs_parental_for_source(other));
        assert!(!port.needs_parental_for_group(other, group));
        // Prefix discovery is broader than an exact edit target.
        assert_eq!(port.needs_parental_for_source(legacy), required);
        assert!(!port.needs_parental_for_group(legacy, group));
    };
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        check(false);
        owner.parental_refresh().await.unwrap();
        assert!(!owner.parental_has_pin());
        assert!(owner.parental_settings_allowed());
        check(true);
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        for scope in ["blocked_content", "blocked_content_and_settings"] {
            owner
                .set_setting(
                    "parental.require_pin_for",
                    iptv_settings::Value::choice(scope),
                )
                .unwrap();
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
    });
    assert!(owner.drain_services());
}
