//! Live runtime and host adapter for [`RecordingsPort`].

use std::rc::Rc;

use iptv_core::guide::Airing;
use iptv_core::on_demand::Progress;
use iptv_core::recording::{AiringTarget, CaptureSelection, Job, JobId, Request, RetiredSchedule};
use iptv_library::SourceId;
use iptv_presentation::capabilities::{RecordNow, RecordingsLibrary};
use iptv_presentation::menu::Origin;
use iptv_runtime::Runtime;

use crate::kit::i18n::tr;
use crate::stores::ports::BoxFuture;
use crate::stores::recordings::{RecordingStart, RecordingsPort};

pub(crate) struct LiveRecordingsPort {
    runtime: Rc<Runtime>,
}

impl LiveRecordingsPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

fn error_message(error: &iptv_runtime::Error) -> Option<&'static str> {
    error
        .recording_request_refusal()
        .map(iptv_presentation::recording::request_refusal_message)
        .or_else(|| {
            error
                .recording_space_refusal()
                .map(iptv_presentation::recording::space_refusal_message)
        })
        .or_else(|| error.unavailable_reason())
}

fn translated_reason(message: &str) -> &str {
    if message.is_empty() {
        ""
    } else if iptv_presentation::i18n::is_cataloged(message) {
        tr(message)
    } else {
        tr("Recording action failed")
    }
}

impl RecordingsPort for LiveRecordingsPort {
    fn has_workers(&self) -> bool {
        crate::host::HAS_WORKERS
    }

    fn is_android(&self) -> bool {
        crate::host::ANDROID
    }

    fn is_ipad(&self) -> bool {
        crate::host::IPAD
    }

    fn performance_probe_enabled(&self) -> bool {
        #[cfg(feature = "test-support")]
        {
            crate::wiring::performance_probe::enabled()
        }
        #[cfg(not(feature = "test-support"))]
        {
            false
        }
    }

    fn record_now_capability(&self) -> RecordNow {
        crate::wiring::capabilities::record_now()
    }

    fn recordings_library_policy(&self) -> RecordingsLibrary {
        iptv_presentation::capabilities::recordings_library(crate::wiring::device::host())
    }

    fn start_recordings(&self) {
        self.runtime.start_recordings();
    }

    fn sync_recording_contexts(&self) {
        self.runtime.sync_recording_contexts();
    }

    fn recording_snapshot(&self) -> Vec<Job> {
        self.runtime.recording_snapshot()
    }

    fn recording_jobs(&self) -> BoxFuture<Result<Vec<Job>, ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.recording_jobs().await.map_err(|_| ()) })
    }

    fn recording_progress_points(&self) -> BoxFuture<Vec<(JobId, Progress)>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.recording_progress_points().await.unwrap_or_default() })
    }

    fn recording_progress(&self, id: JobId) -> BoxFuture<Progress> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.recording_progress(id).await.unwrap_or_default() })
    }

    fn retired_recording_schedules(&self) -> BoxFuture<Vec<RetiredSchedule>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.retired_recording_schedules().await.unwrap_or_default() })
    }

    fn announce_retired_recordings(&self) -> BoxFuture<bool> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.announce_retired_recordings().await.unwrap_or(false) })
    }

    fn dismiss_retired_recording_schedules(&self) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            rt.dismiss_retired_recording_schedules()
                .await
                .map_err(|error| {
                    log::warn!("iptv recordings: keeping the retired schedule list: {error:?}");
                })
        })
    }

    fn schedule_recording(
        &self,
        request: Request,
        selection: CaptureSelection,
    ) -> BoxFuture<Result<(), Option<&'static str>>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            rt.schedule_capture(request, selection)
                .await
                .map(|_| ())
                .map_err(|error| error_message(&error))
        })
    }

    fn prepare_recording(&self, id: JobId) -> BoxFuture<Result<RecordingStart, ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            let prepared = rt.prepare_recording(id).await.map_err(|_| ())?;
            let start: RecordingStart =
                Box::new(move || rt.activate_recording(prepared).map_err(|_| ()));
            Ok(start)
        })
    }

    fn delete_recording(&self, id: JobId) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.delete_recording(id).await.map_err(|_| ()) })
    }

    fn stop_recording(
        &self,
        id: JobId,
        intent: iptv_presentation::recording::PendingChange,
    ) -> BoxFuture<Result<(), ()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            use iptv_presentation::recording::PendingChange;
            match intent {
                PendingChange::Cancel => rt.cancel_recording(id).await,
                PendingChange::Stop => rt.stop_recording(id).await,
                PendingChange::Delete => return Err(()),
            }
            .map_err(|_| ())
        })
    }

    fn request_notification_permission(&self) -> BoxFuture<()> {
        Box::pin(crate::host::request_recording_notification_permission())
    }

    fn notify_start_notice(&self) {
        crate::kit::toast::notify(&crate::wiring::capture_limits::start_notice());
    }

    fn notify_reason(&self, reason: &str) {
        crate::kit::toast::notify(translated_reason(reason));
    }

    fn channel_owner(&self, channel: usize) -> Option<(SourceId, String)> {
        let schedule = self.runtime.schedule();
        schedule
            .channel_key(channel)
            .and_then(|key| iptv_runtime::data::combined::owner(&self.runtime, &key))
    }

    fn program_window(&self, start: i32, end: i32) -> (i64, i64) {
        let schedule = self.runtime.schedule();
        (
            iptv_core::guide::unix_of(&*schedule, start),
            iptv_core::guide::unix_of(&*schedule, end),
        )
    }

    fn origin_is_live(&self, origin: Origin, now_minute: i32) -> bool {
        let schedule = self.runtime.schedule();
        schedule
            .program_at(origin.channel, origin.program_start)
            .airing(now_minute)
            == Airing::Live
    }

    fn origin_request(&self, origin: Origin) -> Option<(CaptureSelection, i64)> {
        let schedule = self.runtime.schedule();
        let identity = iptv_guide::combined::live_identity(&*schedule, origin.channel)?;
        let program = schedule.program_at(origin.channel, origin.program_start);
        let program_start = iptv_core::guide::unix_of(&*schedule, program.start);
        let now = self.wall_unix();
        let channel_name = schedule.channel_name(origin.channel);
        let title = iptv_presentation::listings::listing_text(
            schedule.listing(origin.channel, program),
            crate::kit::i18n::language(),
        );
        Some((
            CaptureSelection::Channel {
                incarnation: identity.incarnation,
                original: Request {
                    source: identity.source,
                    channel: identity.channel,
                    channel_name,
                    title,
                    start: program_start.max(now),
                    end: iptv_core::guide::unix_of(&*schedule, program.end),
                },
            },
            program_start,
        ))
    }

    fn origin_airing(&self, origin: Origin) -> Option<AiringTarget> {
        let schedule = self.runtime.schedule();
        iptv_guide::combined::recording_target(
            &*schedule,
            origin.channel,
            origin.program_start,
            tr("No information"),
        )
    }

    fn wall_unix(&self) -> i64 {
        crate::host::since_epoch().map_or(0, |d| d.as_secs() as i64)
    }

    fn local_offset_minutes(&self, unix: i64) -> i32 {
        crate::host::offset_minutes(unix)
    }
}
