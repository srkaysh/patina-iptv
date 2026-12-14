//! Live [`GuideRepairPort`] implementation backed by `iptv_runtime`.

use std::rc::Rc;
use std::time::Duration;

use iptv_import::CancelToken;
use iptv_library::{SourceId, guide_repair as model, inspection::*};
use iptv_runtime::Runtime;
use iptv_runtime::model::InspectionControl;

use crate::stores::guide_repair::GuideRepairPort;
use crate::stores::ports::BoxFuture;

pub(crate) struct LiveGuideRepairPort {
    runtime: Rc<Runtime>,
}

impl LiveGuideRepairPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }

    fn control(cancel: CancelToken) -> InspectionControl {
        InspectionControl {
            cancel,
            timeout: Duration::from_secs(15),
        }
    }
}

impl GuideRepairPort for LiveGuideRepairPort {
    fn now_unix(&self) -> i64 {
        crate::time::wall_unix()
    }

    fn local_offset_minutes(&self, unix: i64) -> i32 {
        crate::host::offset_minutes(unix)
    }

    fn settings_pin_required(&self) -> bool {
        self.runtime.settings().choice(
            iptv_settings::keys::PARENTAL_REQUIRE_PIN_FOR,
            &iptv_settings::Target::Global,
        ) == "blocked_content_and_settings"
            && !self.runtime.parental_settings_allowed()
    }

    fn inspect_channel(
        &self,
        channel: ChannelRef,
        cancel: CancelToken,
    ) -> BoxFuture<InspectionResult<ChannelInfo>> {
        let rt = Rc::clone(&self.runtime);
        let control = InspectionControl {
            cancel,
            ..Default::default()
        };
        Box::pin(async move { rt.inspect_channel(channel, control).await })
    }

    fn recent_repairs(
        &self,
        source: SourceId,
        limit: u32,
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<Vec<model::Commit>>> {
        let rt = Rc::clone(&self.runtime);
        let control = Self::control(cancel);
        Box::pin(async move { rt.recent_guide_repairs(source, limit, control).await })
    }

    fn release_plan(&self, id: &str, digest: [u8; 32]) {
        let _ = self.runtime.release_guide_repair_plan(id, digest);
    }

    fn preview_repair(
        &self,
        request: model::Request,
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Preview>> {
        let rt = Rc::clone(&self.runtime);
        let control = Self::control(cancel);
        Box::pin(async move { rt.preview_guide_repair(request, control).await })
    }

    fn apply_repair(
        &self,
        id: String,
        digest: [u8; 32],
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Outcome>> {
        Box::pin(
            self.runtime
                .apply_guide_repair(id, digest, Self::control(cancel)),
        )
    }

    fn operation_status(&self, id: String) -> BoxFuture<model::Result<model::Operation>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.guide_repair_operation(id).await })
    }

    fn verify_repair(
        &self,
        id: String,
        window: TimeWindow,
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Verification>> {
        let rt = Rc::clone(&self.runtime);
        let control = Self::control(cancel);
        Box::pin(async move { rt.verify_guide_repair(id, window, control).await })
    }

    fn undo_repair(
        &self,
        id: String,
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Outcome>> {
        Box::pin(self.runtime.undo_guide_repair(id, Self::control(cancel)))
    }

    fn plan_page(
        &self,
        id: &str,
        digest: [u8; 32],
        mapping: usize,
        indirect: usize,
        limit: usize,
    ) -> model::Result<model::Preview> {
        self.runtime
            .guide_repair_plan(id, digest, mapping, indirect, limit)
    }

    fn cancel_operation(&self, id: &str) -> model::Result<()> {
        self.runtime.cancel_guide_repair_operation(id)
    }
}
