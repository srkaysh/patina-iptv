//! The recordings screen.

use std::collections::HashMap;

use iptv_core::{
    on_demand::Progress,
    recording::{
        AiringTarget, Job, JobId, Request, RequestRefusal, RetiredSchedule, SpaceRefusal, Status,
    },
};

use crate::menu::Origin;

pub fn request_refusal_message(refusal: RequestRefusal) -> &'static str {
    match refusal {
        RequestRefusal::StaleAiring => "Saved guide channel is unavailable",
        RequestRefusal::UnavailableChannel => "Choose an available channel",
        RequestRefusal::NameTooLong => "Recording name is too long",
        RequestRefusal::InvalidDuration => {
            "Choose a recording duration between one second and 24 hours"
        }
        RequestRefusal::AlreadyEnded => "This recording would already have ended",
    }
}

pub fn space_refusal_message(refusal: SpaceRefusal) -> &'static str {
    match refusal {
        SpaceRefusal::LibraryFull => {
            "The recordings library is full. Delete recordings to record more."
        }
        SpaceRefusal::InsufficientFreeSpace => {
            "Not enough free space for this recording. Free some storage, then try again."
        }
    }
}

pub fn status_label(status: Status) -> &'static str {
    match status {
        Status::Scheduled => "Scheduled",
        Status::Recording => "Recording",
        Status::Completed => "Completed",
        Status::Partial => "Partial recording",
        Status::Failed => "Failed",
        Status::Canceled => "Canceled",
        Status::Missed => "Missed",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    pub open: bool,
    pub jobs: Vec<Job>,
    pub progress: Vec<(JobId, Progress)>,
    pub focus: Option<JobId>,
    pub actions: bool,
    pub action: usize,
    confirmation: Option<DeleteChoice>,
    pub delete_selected: bool,
    /// Immediate capture being admitted; separate from library presentation.
    pub starting: Option<Request>,
    pub error: Option<String>,
    /// Schedules the retirement of scheduled recording canceled, listed
    /// read-only until the viewer has seen them.
    pub retired: Vec<RetiredSchedule>,
    pending: HashMap<JobId, (WriteTicket, PendingChange)>,
    next_write: u64,
    prompt: u64,
    /// The recording awaiting a request to open its source.
    pub pending_play: Option<JobId>,
    read_generation: u64,
    /// The content selected when an action menu opened; catalog row indices
    /// may change while that menu remains visible.
    pub context: Option<(Origin, AiringTarget)>,
}

/// Typed action offered on a recording job row or action sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecordingAction {
    Cancel,
    Stop,
    Play,
    Resume,
    PlayFromBeginning,
    StopPlayback,
    Delete,
}

impl RecordingAction {
    pub fn label(self) -> &'static str {
        match self {
            RecordingAction::Cancel => "Cancel recording",
            RecordingAction::Stop => "Stop recording",
            RecordingAction::Play => "Play recording",
            RecordingAction::Resume => "Resume recording",
            RecordingAction::PlayFromBeginning => "Play from beginning",
            RecordingAction::StopPlayback => "Stop playback",
            RecordingAction::Delete => "Delete recording",
        }
    }

    pub fn row(job: &Job) -> Self {
        match job.status {
            Status::Scheduled => Self::Cancel,
            Status::Recording => Self::Stop,
            _ => Self::Delete,
        }
    }
}

/// Identifies one opening of a destructive prompt, even for the same job.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DeleteChoice(pub JobId, pub u64);

/// Identifies one admitted write. Completion requires the same ticket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteTicket(JobId, u64);

/// A write in progress for one recording.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PendingChange {
    Stop,
    Cancel,
    Delete,
}

impl Screen {
    /// Open the library with its last focused recording.
    pub fn open(&mut self) {
        self.open = true;
        self.error = None;
        self.actions = false;
        self.confirmation = None;
    }

    /// Close the library and its controls.
    pub fn close(&mut self) {
        self.open = false;
        self.actions = false;
        self.confirmation = None;
    }

    /// Dismiss the active confirmation, action menu, or library in order.
    pub fn back(&mut self) {
        self.error = None;
        if self.confirmation.is_some() {
            self.confirmation = None;
        } else if self.actions {
            self.actions = false;
        } else {
            self.open = false;
        }
    }

    /// Start a new reload, superseding older reads.
    pub fn begin_reload(&mut self) -> u64 {
        self.read_generation += 1;
        self.read_generation
    }

    /// Apply only the latest read, keeping the visible jobs if the read failed.
    pub fn finish_reload(
        &mut self,
        generation: u64,
        jobs: Result<Vec<Job>, &'static str>,
        progress: Vec<(JobId, Progress)>,
        retired: Vec<RetiredSchedule>,
    ) {
        if self.read_generation != generation {
            return;
        }
        self.retired = retired;
        match jobs {
            Ok(jobs) => {
                self.progress = progress;
                self.reload(jobs);
            }
            Err(error) => self.show_error(error),
        }
    }

    /// Dismiss the retired schedules currently shown by the library.
    pub fn dismiss_retired(&mut self) {
        self.retired.clear();
    }

    /// Remember the recording request captured by the now-open channel menu.
    pub fn remember_context(&mut self, origin: Origin, airing: Option<AiringTarget>) {
        self.context = airing.map(|airing| (origin, airing));
    }

    /// Discard a menu context whose catalog row is no longer valid.
    pub fn invalidate_context(&mut self, shifted: impl FnOnce(usize) -> bool) {
        if self
            .context
            .as_ref()
            .is_some_and(|(origin, _)| shifted(origin.channel))
        {
            self.context = None;
        }
    }

    /// Set a catalog message for the library to render.
    pub fn show_error(&mut self, message: &str) {
        self.error = Some(message.into());
    }

    /// A pending write keeps only its own row disabled.
    pub fn pending_change(&self, id: JobId) -> Option<PendingChange> {
        self.pending.get(&id).map(|(_, change)| *change)
    }

    /// Whether this recording already has an action in flight.
    pub fn row_busy(&self, id: JobId) -> bool {
        self.pending.contains_key(&id) || self.pending_play == Some(id)
    }

    /// Begin a write and dismiss the controls that submitted it.
    pub fn begin_change(&mut self, id: JobId, change: PendingChange) -> Option<WriteTicket> {
        if self.row_busy(id) {
            return None;
        }
        self.next_write += 1;
        let ticket = WriteTicket(id, self.next_write);
        self.pending.insert(id, (ticket, change));
        self.dismiss_row_controls(id);
        self.error = None;
        Some(ticket)
    }

    /// Dismiss controls belonging to this recording.
    pub fn dismiss_row_controls(&mut self, id: JobId) {
        if self.focus == Some(id) {
            self.confirmation = None;
            self.actions = false;
        }
    }

    /// Mark an immediate capture as awaiting admission.
    pub fn begin_start(&mut self, request: Request) {
        self.error = None;
        self.starting = Some(request);
    }

    /// Complete an immediate capture without dismissing the library's controls.
    pub fn finish_start(&mut self, jobs: Option<(u64, Vec<Job>)>, error: Option<&str>) {
        self.starting = None;
        self.apply_action_snapshot(jobs);
        if let Some(error) = error {
            self.show_error(error);
        }
    }

    /// Focus a recording before running a direct action on it.
    pub fn focus_for_action(&mut self, id: JobId) {
        self.focus = Some(id);
        self.confirmation = None;
    }

    /// Open the recording's action menu with its first command focused.
    pub fn select_job(&mut self, id: JobId) {
        if self.row_busy(id) || !self.jobs.iter().any(|job| job.id == id) {
            return;
        }
        self.focus_for_action(id);
        self.actions = true;
        self.action = 0;
        self.error = None;
    }

    /// Ask for confirmation before deleting this recording.
    pub fn request_delete(&mut self, id: JobId) {
        if self.row_busy(id) || !self.jobs.iter().any(|job| job.id == id) {
            return;
        }
        self.focus = Some(id);
        self.actions = false;
        self.prompt += 1;
        self.confirmation = Some(DeleteChoice(id, self.prompt));
        self.delete_selected = false;
        self.error = None;
    }

    pub fn delete_choice(&self) -> Option<DeleteChoice> {
        self.confirmation
    }

    pub fn confirmed_job(&self, choice: DeleteChoice) -> Option<&Job> {
        self.focused().filter(|job| {
            job.id == choice.0
                && self.delete_choice() == Some(choice)
                && !self.row_busy(job.id)
                && RecordingAction::row(job) == RecordingAction::Delete
        })
    }

    pub fn row_status(&self, job: &Job) -> &'static str {
        match self.pending_change(job.id) {
            Some(PendingChange::Stop) => "Stopping…",
            Some(PendingChange::Cancel) => "Canceling…",
            Some(PendingChange::Delete) => "Deleting…",
            None if self.pending_play == Some(job.id) => "Opening recording…",
            None if job.status == Status::Recording && job.bytes == 0 => "Starting recording",
            None => status_label(job.status),
        }
    }

    pub fn actions_for(&self, job: &Job, playing: Option<JobId>) -> Vec<RecordingAction> {
        use RecordingAction::*;
        if matches!(job.status, Status::Completed | Status::Partial) && job.bytes > 0 {
            let first = if playing == Some(job.id) {
                StopPlayback
            } else if self
                .progress
                .iter()
                .any(|(id, p)| *id == job.id && p.resume_ms() > 0)
            {
                Resume
            } else {
                Play
            };
            vec![first, PlayFromBeginning, Delete]
        } else {
            vec![RecordingAction::row(job)]
        }
    }

    /// Finish this recording's write and apply its snapshot if still current.
    pub fn finish_change(
        &mut self,
        ticket: WriteTicket,
        jobs: Option<(u64, Vec<Job>)>,
        error: Option<&str>,
    ) -> bool {
        let id = ticket.0;
        if self.pending.get(&id).map(|p| p.0) != Some(ticket) {
            return false;
        }
        let deleted =
            self.pending.remove(&id) == Some((ticket, PendingChange::Delete)) && error.is_none();
        self.apply_action_snapshot(jobs);
        if deleted && self.jobs.iter().any(|job| job.id == id) {
            let mut jobs = std::mem::take(&mut self.jobs);
            jobs.retain(|job| job.id != id);
            self.reload(jobs);
        }
        if deleted {
            self.progress.retain(|(job, _)| *job != id);
        }
        error.is_some_and(|message| self.action_failed(message))
    }

    fn apply_action_snapshot(&mut self, jobs: Option<(u64, Vec<Job>)>) {
        if let Some((generation, jobs)) = jobs
            && self.read_generation == generation
        {
            self.reload(jobs);
        }
    }

    /// Report a failed action, returning whether it needs a host notice.
    pub fn action_failed(&mut self, message: &str) -> bool {
        if !self.open {
            return true;
        }
        self.show_error(message);
        false
    }

    /// Change the focused confirmation choice.
    pub fn toggle_delete_choice(&mut self) {
        self.delete_selected = !self.delete_selected;
    }

    /// Move to the previous command in the action menu.
    pub fn previous_action(&mut self) {
        self.action = self.action.saturating_sub(1);
    }

    /// Move to the next available command in the action menu.
    pub fn next_action(&mut self, length: usize) {
        self.action = (self.action + 1).min(length.saturating_sub(1));
    }

    pub fn active_on(&self, source: i64, channel: &str, now: i64) -> Option<&Job> {
        self.jobs.iter().find(|j| {
            j.source_current
                && j.status.active()
                && j.request.source == source
                && j.request.channel == channel
                && j.request.start <= now
                && (j.status == Status::Recording || j.request.end > now)
        })
    }
    pub fn visible(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter()
    }
    pub fn focused(&self) -> Option<&Job> {
        self.visible().find(|j| Some(j.id) == self.focus)
    }
    pub fn reload(&mut self, jobs: Vec<Job>) {
        self.jobs = jobs;
        if self.focused().is_none() {
            let first = self.visible().next().map(|j| j.id);
            self.focus = first;
            self.actions = false;
            self.confirmation = None;
        }
    }
    pub fn move_focus(&mut self, step: isize) {
        let ids: Vec<_> = self.visible().map(|j| j.id).collect();
        let at = ids
            .iter()
            .position(|id| Some(*id) == self.focus)
            .unwrap_or(0);
        self.focus = ids
            .get(
                at.saturating_add_signed(step)
                    .min(ids.len().saturating_sub(1)),
            )
            .copied();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job(id: i64) -> Job {
        Job {
            id: JobId(id),
            source_current: true,
            series_start: None,
            request: Request {
                source: 1,
                channel: "synthetic".into(),
                channel_name: "Synthetic channel".into(),
                title: "Generated program".into(),
                start: 100,
                end: 200,
            },
            status: Status::Scheduled,
            bytes: 0,
            message: String::new(),
        }
    }
    #[test]
    fn menus_follow_playback_and_media_while_row_shortcuts_stay_stable() {
        use RecordingAction::*;
        let mut s = Screen::default();
        let mut j = job(5);
        assert_eq!(s.actions_for(&j, None), [Cancel]);
        j.status = Status::Recording;
        assert_eq!(s.actions_for(&j, None), [Stop]);
        assert_eq!(s.row_status(&j), "Starting recording");
        for status in [Status::Partial, Status::Completed] {
            j.status = status;
            j.bytes = 0;
            s.progress.clear();
            assert_eq!(s.actions_for(&j, None), [Delete]);
            j.bytes = 188;
            assert_eq!(s.actions_for(&j, None), [Play, PlayFromBeginning, Delete]);
            s.progress.push((
                j.id,
                iptv_core::on_demand::Progress::observed(9000, Some(60000), false),
            ));
            assert_eq!(s.actions_for(&j, None), [Resume, PlayFromBeginning, Delete]);
            assert_eq!(
                s.actions_for(&j, Some(j.id)),
                [StopPlayback, PlayFromBeginning, Delete]
            );
            assert_eq!(RecordingAction::row(&j), Delete);
        }
    }

    #[test]
    fn record_toggle_only_matches_the_current_channel_and_incarnation() {
        let mut s = Screen {
            jobs: vec![job(1)],
            ..Default::default()
        };
        assert!(s.active_on(1, "synthetic", 99).is_none());
        assert_eq!(s.active_on(1, "synthetic", 150).unwrap().id, JobId(1));
        assert!(s.active_on(2, "synthetic", 150).is_none());
        assert!(s.active_on(1, "other", 150).is_none());
        s.jobs[0].source_current = false;
        assert!(s.active_on(1, "synthetic", 150).is_none());
        s.jobs[0].source_current = true;
        s.jobs[0].status = Status::Recording;
        assert!(s.active_on(1, "synthetic", 201).is_some());
        s.jobs[0].status = Status::Completed;
        assert!(s.active_on(1, "synthetic", 150).is_none());
    }

    #[test]
    fn a_failed_latest_read_keeps_jobs_and_ignores_an_older_success() {
        let mut screen = Screen::default();
        screen.reload(vec![job(1)]);
        let older = screen.begin_reload();
        let latest = screen.begin_reload();
        screen.finish_reload(latest, Err("Failed"), Vec::new(), Vec::new());
        screen.finish_reload(older, Ok(vec![job(2)]), Vec::new(), Vec::new());
        assert_eq!(screen.focus, Some(JobId(1)));
        assert_eq!(screen.jobs, vec![job(1)]);
        assert_eq!(screen.error.as_deref(), Some("Failed"));
    }

    #[test]
    fn stale_choices_and_replies_cannot_consume_their_replacements() {
        let mut s = Screen::default();
        s.reload(vec![job(1), job(2)]);
        s.jobs[0].status = Status::Completed;
        let id = JobId(1);
        s.request_delete(id);
        let old = s.delete_choice().unwrap();
        s.back();
        s.request_delete(id);
        let new = s.delete_choice().unwrap();
        assert!(s.confirmed_job(old).is_none());
        assert_eq!(s.confirmed_job(new).unwrap().id, id);
        let first = s.begin_change(id, PendingChange::Delete).unwrap();
        assert!(s.confirmed_job(new).is_none());
        assert!(s.begin_change(id, PendingChange::Delete).is_none());
        s.finish_change(first, None, Some("Failed"));
        let second = s.begin_change(id, PendingChange::Delete).unwrap();
        s.select_job(JobId(2));
        s.finish_change(first, None, None);
        assert!(s.row_busy(id));
        assert_eq!(s.jobs.len(), 2);
        s.finish_change(second, None, None);
        assert!(s.actions);
        assert_eq!(s.focus, Some(JobId(2)));
        assert_eq!(s.jobs, [job(2)]);
    }

    #[test]
    fn library_navigation_works_while_a_change_is_pending() {
        let mut screen = Screen::default();
        screen.open();
        screen.reload(vec![job(1), job(2)]);
        screen.select_job(JobId(2));
        screen.next_action(2);
        screen.next_action(2);
        assert_eq!(screen.action, 1);
        screen.previous_action();
        assert_eq!(screen.action, 0);
        screen.request_delete(JobId(2));
        screen.toggle_delete_choice();
        let ticket = screen
            .begin_change(JobId(2), PendingChange::Delete)
            .unwrap();
        assert!(screen.delete_choice().is_none());
        screen.back();
        assert!(!screen.open);
        screen.open();
        assert!(screen.row_busy(JobId(2)));
        assert!(
            screen
                .begin_change(JobId(2), PendingChange::Delete)
                .is_none()
        );

        let older = screen.begin_reload();
        let latest = screen.begin_reload();
        screen.finish_reload(latest, Ok(vec![job(1), job(2)]), vec![], vec![]);
        screen.request_delete(JobId(1));
        assert!(!screen.finish_change(ticket, Some((older, vec![])), Some("Failed")));
        assert!(screen.delete_choice().is_some());
        assert_eq!(screen.focus, Some(JobId(1)));
        assert_eq!(screen.jobs, vec![job(1), job(2)]);
        assert_eq!(screen.error.as_deref(), Some("Failed"));
    }

    #[test]
    fn successful_delete_removes_the_row_even_if_its_snapshot_was_superseded() {
        let mut screen = Screen::default();
        screen.open();
        screen.reload(vec![job(1), job(2)]);
        let ticket = screen
            .begin_change(JobId(1), PendingChange::Delete)
            .unwrap();
        let action_read = screen.begin_reload();
        screen.begin_reload();
        screen.request_delete(JobId(2));

        assert!(!screen.finish_change(ticket, Some((action_read, vec![job(2)])), None));
        assert_eq!(screen.jobs, vec![job(2)]);
        assert_eq!(screen.focus, Some(JobId(2)));
        assert!(screen.delete_choice().is_some());
    }

    #[test]
    fn immediate_capture_completion_preserves_library_controls_and_context() {
        let mut screen = Screen::default();
        screen.open();
        let origin = Origin {
            channel: 3,
            program_start: 10,
        };
        let request = job(1).request;
        screen.remember_context(
            origin,
            Some(AiringTarget {
                original: request.clone(),
                incarnation: "generated-source".into(),
                listing: iptv_core::recording::AiringListing::Unlisted,
            }),
        );
        screen.invalidate_context(|channel| channel == 2);
        assert_eq!(
            screen.context.as_ref().map(|(origin, _)| origin.channel),
            Some(3)
        );
        screen.begin_start(request);
        screen.reload(vec![job(1)]);
        screen.select_job(JobId(1));
        screen.finish_start(None, None);
        assert!(screen.open && screen.actions);
        assert!(screen.starting.is_none());
        assert_eq!(screen.focus, Some(JobId(1)));
        screen.invalidate_context(|channel| channel == 3);
        assert!(screen.context.is_none());
    }

    #[test]
    fn refresh_restores_focus_by_job_identity_across_status_changes() {
        let mut s = Screen::default();
        s.reload(vec![job(1), job(2)]);
        s.move_focus(1);
        s.reload(vec![job(2), job(1)]);
        assert_eq!(s.focus, Some(JobId(2)));
        s.actions = true;
        s.reload(vec![job(1)]);
        assert_eq!(s.focus, Some(JobId(1)));
        assert!(!s.actions);
        let mut completed = job(1);
        completed.status = Status::Completed;
        s.reload(vec![completed, job(3)]);
        assert_eq!(s.focus, Some(JobId(1)));
        assert_eq!(s.visible().count(), 2);
    }
}
