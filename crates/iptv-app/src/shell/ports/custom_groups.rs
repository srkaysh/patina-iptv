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
