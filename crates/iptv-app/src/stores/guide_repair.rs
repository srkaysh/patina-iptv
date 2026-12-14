//! Feature store for batch guide repair inside the guide inspection workflow.

use std::rc::Rc;

use iptv_import::CancelToken;
use iptv_library::{SourceId, guide_repair as model, inspection::*};
use iptv_nav::Action;
use iptv_presentation::library::guide_repair_screen::{Reply, Row, Screen};
use nsh_core::prelude::*;

use crate::stores::ports::{BoxFuture, NoticePort, StoreNotice, TaskPort};

/// Narrow runtime/host port for batch guide repair.
pub(crate) trait GuideRepairPort {
    fn now_unix(&self) -> i64;
    fn local_offset_minutes(&self, unix: i64) -> i32;
    fn settings_pin_required(&self) -> bool;
    fn inspect_channel(
        &self,
        channel: ChannelRef,
        cancel: CancelToken,
    ) -> BoxFuture<InspectionResult<ChannelInfo>>;
    fn recent_repairs(
        &self,
        source: SourceId,
        limit: u32,
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<Vec<model::Commit>>>;
    fn release_plan(&self, id: &str, digest: [u8; 32]);
    fn preview_repair(
        &self,
        request: model::Request,
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Preview>>;
    fn apply_repair(
        &self,
        id: String,
        digest: [u8; 32],
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Outcome>>;
    fn operation_status(&self, id: String) -> BoxFuture<model::Result<model::Operation>>;
    fn verify_repair(
        &self,
        id: String,
        window: TimeWindow,
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Verification>>;
    fn undo_repair(
        &self,
        id: String,
        cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Outcome>>;
    fn plan_page(
        &self,
        id: &str,
        digest: [u8; 32],
        mapping: usize,
        indirect: usize,
        limit: usize,
    ) -> model::Result<model::Preview>;
    fn cancel_operation(&self, id: &str) -> model::Result<()>;
}

/// Cross-feature hooks needed by [`GuideRepairStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct GuideRepairHooks {
    pub(crate) protected_settings_if: Rc<dyn Fn(Box<dyn Fn() -> bool>, Box<dyn FnOnce()>)>,
    pub(crate) dismiss_inspection_input: Rc<dyn Fn()>,
    pub(crate) inspection_cancel_token: Rc<dyn Fn() -> Option<CancelToken>>,
}

struct GuideRepairDeps {
    port: Rc<dyn GuideRepairPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    hooks: GuideRepairHooks,
}

#[derive(PartialEq, Eq)]
struct PinContext {
    source: SourceId,
    generation: u64,
    preview: Option<(String, [u8; 32])>,
    commit: Option<String>,
}

/// Store for the batch guide repair screen.
#[derive(Clone, Copy)]
pub(crate) struct GuideRepairStore {
    owner: Owner,
    screen: Signal<Option<Screen>>,
    cancel: Stored<Option<CancelToken>>,
    deps: Stored<GuideRepairDeps>,
}

fn accepts(screen: &Screen, generation: u64, cancel: &CancelToken) -> bool {
    !cancel.is_canceled() && screen.accepts(generation)
}

fn finish_screen(
    screen: &mut Screen,
    generation: u64,
    cancel: &CancelToken,
    result: model::Result<Reply>,
) {
    if !cancel.is_canceled() {
        screen.finish(generation, result);
    }
}

impl GuideRepairStore {
    pub(crate) fn new(
        port: impl GuideRepairPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        hooks: GuideRepairHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            screen: signal(None),
            cancel: stored(None),
            deps: stored(GuideRepairDeps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                hooks,
            }),
        }
    }

    fn port(&self) -> Rc<dyn GuideRepairPort> {
        self.deps.with(|d| Rc::clone(&d.port))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.deps.with(|d| Rc::clone(&d.tasks))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.deps.with(|d| Rc::clone(&d.notices))
    }

    fn hooks(&self) -> GuideRepairHooks {
        self.deps.with(|d| d.hooks.clone())
    }

    fn state<R>(&self, f: impl FnOnce(&Screen) -> R) -> Option<R> {
        self.screen.with(|s| s.as_ref().map(f))
    }

    fn update(&self, f: impl FnOnce(&mut Screen)) {
        self.screen.update(|s| {
            if let Some(s) = s {
                f(s);
            }
        });
    }

    /// Tracked count of pending unapplied guide repair mappings.
    pub(crate) fn pending_repairs(&self) -> usize {
        self.state(|s| {
            if s.outcome.is_none() {
                s.request.mappings.len()
            } else {
                0
            }
        })
        .unwrap_or(0)
    }

    fn cancel_in_flight(&self) {
        self.cancel.with(|token| {
            if let Some(token) = token.take() {
                token.cancel();
            }
        });
    }

    fn begin(&self) -> Option<(Screen, u64, CancelToken)> {
        self.cancel_in_flight();
        let cancel = CancelToken::new();
        let mut accepted = None;
        self.update(|s| {
            let generation = s.begin();
            accepted = Some((s.clone(), generation, cancel.clone()));
        });
        self.cancel.with(|slot| *slot = Some(cancel));
        accepted
    }

    fn finish(&self, generation: u64, cancel: &CancelToken, result: model::Result<Reply>) {
        if !self.owner.is_live() {
            return;
        }
        self.update(|s| finish_screen(s, generation, cancel, result));
    }

    fn release(&self, preview: Option<model::Preview>) {
        if let Some(p) = preview {
            self.port().release_plan(&p.id, p.digest);
        }
    }

    fn invalidate(&self) {
        let mut old = None;
        self.update(|s| old = s.invalidate());
        self.release(old);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.state(|s| s.open).unwrap_or(false)
    }

    pub(crate) fn close(&self) {
        self.cancel_in_flight();
        let mut old = None;
        self.update(|s| old = s.close());
        self.release(old);
    }

    pub(crate) fn back(&self) -> bool {
        self.close();
        true
    }

    pub(crate) fn reopen(&self) {
        (self.hooks().dismiss_inspection_input)();
        self.update(Screen::reopen);
    }

    pub(crate) fn add(&self, channel: ChannelRef, target: model::Target, window: TimeWindow) {
        (self.hooks().dismiss_inspection_input)();
        if self.state(|s| s.busy).unwrap_or(false) {
            self.cancel_in_flight();
        }
        // Concurrent selections share the current screen lifetime. Closing,
        // clearing, or starting a new operation cancels every old selection.
        let cancel = self
            .cancel
            .with(|token| token.get_or_insert_with(CancelToken::new).clone());
        let inspection = (self.hooks().inspection_cancel_token)();
        let store = *self;
        let port = self.port();
        self.tasks().spawn(Box::pin(async move {
            let result = port.inspect_channel(channel.clone(), cancel.clone()).await;
            if !store.owner.is_live()
                || cancel.is_canceled()
                || inspection.as_ref().is_some_and(CancelToken::is_canceled)
            {
                return;
            }
            let info = match result {
                Ok(info) => info,
                Err(_) => {
                    store.notices().notify(StoreNotice::GuideChangesSaveFailed);
                    return;
                }
            };
            if store
                .state(|s| {
                    s.request.source != channel.source
                        && s.outcome.is_none()
                        && !s.request.mappings.is_empty()
                })
                .unwrap_or(false)
            {
                store
                    .notices()
                    .notify(StoreNotice::FinishCurrentGuideChangesFirst);
                return;
            }
            if store
                .state(|s| s.request.source != channel.source || s.outcome.is_some())
                .unwrap_or(true)
            {
                store.screen.set(Some(Screen::new(channel.source, window)));
            }
            store.invalidate();
            store.update(|s| {
                s.add(info, target);
            });
        }));
    }

    pub(crate) fn history(&self, source: SourceId, window: TimeWindow) {
        (self.hooks().dismiss_inspection_input)();
        if self
            .state(|s| s.outcome.is_none() && !s.request.mappings.is_empty())
            .unwrap_or(false)
        {
            self.reopen();
            return;
        }
        self.screen.set(Some(Screen::new(source, window)));
        let Some((_, generation, cancel)) = self.begin() else {
            return;
        };
        let store = *self;
        let port = self.port();
        self.tasks().spawn(Box::pin(async move {
            let result = port.recent_repairs(source, 20, cancel.clone()).await;
            store.finish(generation, &cancel, result.map(Reply::History));
        }));
    }

    fn preview(&self) {
        let Some((screen, generation, cancel)) = self.begin() else {
            return;
        };
        let store = *self;
        let port = self.port();
        if let Some(preview) = screen.preview {
            port.release_plan(&preview.id, preview.digest);
        }
        self.tasks().spawn(Box::pin(async move {
            match port.preview_repair(screen.request, cancel.clone()).await {
                Ok(preview) => {
                    if store.owner.is_live()
                        && store
                            .state(|s| accepts(s, generation, &cancel))
                            .unwrap_or(false)
                    {
                        store.finish(generation, &cancel, Ok(Reply::Preview(preview)));
                    } else {
                        port.release_plan(&preview.id, preview.digest);
                    }
                }
                Err(error) => store.finish(generation, &cancel, Err(error)),
            }
        }));
    }

    fn pin_context(&self) -> Option<PinContext> {
        self.state(|s| {
            s.open.then(|| PinContext {
                source: s.request.source,
                generation: s.generation,
                preview: s.preview.as_ref().map(|p| (p.id.clone(), p.digest)),
                commit: s.commit_id(),
            })
        })
        .flatten()
    }

    // Read-only previews and history entries carry no settings authorization.
    // Check again at mutation admission, including before opening/granting the
    // PIN prompt and after the PIN prompt resumes.
    fn request_settings_pin(&self, retry: fn(GuideRepairStore)) -> bool {
        let Some(expected) = self.pin_context() else {
            return true;
        };
        let required = self.port().settings_pin_required();
        if required {
            let store = *self;
            let cancel = self
                .cancel
                .with(|token| token.get_or_insert_with(CancelToken::new).clone());
            let is_current: Rc<dyn Fn() -> bool> = Rc::new(move || {
                store.owner.is_live()
                    && !cancel.is_canceled()
                    && store.pin_context().as_ref() == Some(&expected)
            });
            let gate = Rc::clone(&is_current);
            (self.hooks().protected_settings_if)(
                Box::new(move || gate()),
                Box::new(move || {
                    if is_current() {
                        retry(store);
                    }
                }),
            );
        }
        required
    }

    fn apply(&self) {
        if self.request_settings_pin(|s| s.apply()) {
            return;
        }
        let Some((screen, generation, cancel)) = self.begin() else {
            return;
        };
        let Some(preview) = screen.preview else {
            self.finish(generation, &cancel, Err(model::Error::PlanMissing));
            return;
        };
        let store = *self;
        let request = self
            .port()
            .apply_repair(preview.id.clone(), preview.digest, cancel.clone());
        self.tasks().spawn(Box::pin(async move {
            let result = request.await;
            let result = match result {
                Ok(outcome) => Ok(Reply::Applied(outcome)),
                Err(model::Error::CompletionUnknown { operation }) => {
                    Ok(Reply::CompletionUnknown(operation))
                }
                Err(error) => Err(error),
            };
            store.finish(generation, &cancel, result);
        }));
    }

    fn status(&self, id: Option<String>) {
        let Some((screen, generation, cancel)) = self.begin() else {
            return;
        };
        let Some(id) = id.or_else(|| screen.commit_id()) else {
            self.finish(generation, &cancel, Err(model::Error::CommitMissing));
            return;
        };
        let store = *self;
        let port = self.port();
        self.tasks().spawn(Box::pin(async move {
            let result = port.operation_status(id).await;
            store.finish(generation, &cancel, result.map(Reply::Status));
        }));
    }

    fn verify(&self) {
        let Some((screen, generation, cancel)) = self.begin() else {
            return;
        };
        let Some(id) = screen.commit_id() else {
            self.finish(generation, &cancel, Err(model::Error::CommitMissing));
            return;
        };
        let store = *self;
        let port = self.port();
        self.tasks().spawn(Box::pin(async move {
            let result = port
                .verify_repair(id, screen.request.window, cancel.clone())
                .await;
            store.finish(generation, &cancel, result.map(Reply::Verified));
        }));
    }

    fn undo(&self) {
        if self.request_settings_pin(|s| s.undo()) {
            return;
        }
        let Some((screen, generation, cancel)) = self.begin() else {
            return;
        };
        let Some(id) = screen.commit_id() else {
            self.finish(generation, &cancel, Err(model::Error::CommitMissing));
            return;
        };
        let store = *self;
        let request = self.port().undo_repair(id, cancel.clone());
        self.tasks().spawn(Box::pin(async move {
            let result = request.await;
            store.finish(generation, &cancel, result.map(Reply::Undone));
        }));
    }

    fn page(&self, indirect: bool) {
        let Some(screen) = self.state(Clone::clone) else {
            return;
        };
        let Some(preview) = screen.preview else {
            return;
        };
        let mapping = if indirect {
            screen.mapping_offset
        } else {
            preview.next_mapping.unwrap_or(0)
        };
        let effects = if indirect {
            preview.next_indirect.unwrap_or(0)
        } else {
            screen.indirect_offset
        };
        match self.port().plan_page(
            &preview.id,
            preview.digest,
            mapping,
            effects,
            model::MAX_PREVIEW_PAGE,
        ) {
            Ok(preview) => self.update(|s| s.set_page(preview, mapping, effects)),
            Err(error) => self.update(|s| s.report_error(Some(error))),
        }
    }

    pub(crate) fn activate(&self, row: Row) {
        if self.state(|s| s.busy).unwrap_or(true) && row != Row::Back {
            return;
        }
        self.update(|s| s.focus_row(row.clone()));
        match row {
            Row::Mapping(key) => {
                self.invalidate();
                self.update(|s| s.toggle_replacement(&key));
            }
            Row::Remove(key) => {
                self.invalidate();
                self.update(|s| {
                    s.remove(&key);
                });
            }
            Row::Preview => self.preview(),
            Row::Apply => self.apply(),
            Row::Verify => self.verify(),
            Row::Undo => self.undo(),
            Row::Status => self.status(None),
            Row::History(id) => self.status(Some(id)),
            Row::MoreMappings => self.page(false),
            Row::MoreIndirect => self.page(true),
            Row::SelectMore | Row::Back => self.close(),
            Row::Clear => {
                self.cancel_in_flight();
                self.invalidate();
                self.update(Screen::clear);
            }
            Row::Cancel => {
                if let Some(id) = self.state(Screen::commit_id).flatten() {
                    let result = self.port().cancel_operation(&id);
                    self.update(|s| s.report_error(result.err()));
                    self.status(Some(id));
                }
            }
        }
    }

    pub(crate) fn key(&self, action: Action) {
        match action {
            Action::MoveUp => self.update(|s| s.move_focus(-1)),
            Action::MoveDown => self.update(|s| s.move_focus(1)),
            Action::PageUp => self.update(|s| s.move_focus(-8)),
            Action::PageDown => self.update(|s| s.move_focus(8)),
            Action::Select => {
                if let Some(row) = self.state(|s| s.focus.clone()) {
                    self.activate(row);
                }
            }
            Action::Back | Action::ShowMenu => self.close(),
            _ => {}
        }
    }

    pub(crate) fn now_unix(&self) -> i64 {
        self.port().now_unix()
    }

    pub(crate) fn local_offset_minutes(&self, unix: i64) -> i32 {
        self.port().local_offset_minutes(unix)
    }

    pub(crate) fn focused_index(&self) -> Option<usize> {
        self.state(|s| s.rows().iter().position(|r| *r == s.focus))
            .flatten()
    }

    pub(crate) fn read_screen<R>(&self, f: impl FnOnce(&Screen) -> R) -> Option<R> {
        self.state(f)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::task::{Context, Poll, Waker};

    use nsh_core::element::create_root;

    use super::*;

    #[test]
    fn a_canceled_callback_cannot_finish_a_reopened_screen_at_the_same_generation() {
        let window = TimeWindow {
            from: 1_800_000_000,
            to: 1_800_003_600,
        };
        let mut old = Screen::new(SourceId(1), window);
        let generation = old.begin();
        let old_control = CancelToken::new();
        assert!(accepts(&old, generation, &old_control));
        old_control.cancel();
        let mut replacement = Screen::new(SourceId(2), window);
        assert_eq!(
            replacement.begin(),
            generation,
            "generation alone has an ABA collision"
        );
        assert!(!accepts(&replacement, generation, &old_control));
        finish_screen(
            &mut replacement,
            generation,
            &old_control,
            Err(model::Error::PlanMissing),
        );
        assert!(
            replacement.busy,
            "old completion must not finish the replacement operation"
        );
        assert!(replacement.error.is_none());
        let new_control = CancelToken::new();
        assert!(accepts(&replacement, generation, &new_control));
        replacement.close();
        assert!(!accepts(&replacement, generation, &new_control));
    }

    type PreviewReply = futures_channel::oneshot::Receiver<model::Result<model::Preview>>;

    #[derive(Debug, PartialEq, Eq)]
    struct PageRequest {
        id: String,
        digest: [u8; 32],
        mappings: usize,
        indirect: usize,
        limit: usize,
    }

    type PendingPin = (Box<dyn Fn() -> bool>, Box<dyn FnOnce()>);

    #[derive(Default)]
    struct FakeState {
        pin_required: Cell<bool>,
        pending_pin: RefCell<Option<PendingPin>>,
        dismissed: Cell<usize>,
        notices: RefCell<Vec<StoreNotice>>,
        tasks: RefCell<Vec<BoxFuture<()>>>,
        preview_reply: RefCell<Option<PreviewReply>>,
        preview_result: RefCell<Option<model::Preview>>,
        released: RefCell<Vec<(String, [u8; 32])>>,
        page_requests: RefCell<Vec<PageRequest>>,
        page_result: RefCell<Option<model::Result<model::Preview>>>,
        apply_calls: RefCell<Vec<(String, [u8; 32])>>,
        undo_calls: RefCell<Vec<String>>,
        operation: RefCell<Option<model::Operation>>,
        status_calls: RefCell<Vec<String>>,
        cancel_calls: RefCell<Vec<String>>,
    }

    impl FakeState {
        fn drain(&self) {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            while let Some(mut fut) = self.tasks.borrow_mut().pop() {
                assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Ready(())));
            }
        }
    }

    struct FakePort(Rc<FakeState>);

    impl GuideRepairPort for FakePort {
        fn now_unix(&self) -> i64 {
            1_800_000_000
        }
        fn local_offset_minutes(&self, _unix: i64) -> i32 {
            0
        }
        fn settings_pin_required(&self) -> bool {
            self.0.pin_required.get()
        }
        fn inspect_channel(
            &self,
            channel: ChannelRef,
            _cancel: CancelToken,
        ) -> BoxFuture<InspectionResult<ChannelInfo>> {
            Box::pin(async move {
                Ok(ChannelInfo {
                    key: channel,
                    name: "Generated Channel".into(),
                    number: None,
                    hidden: false,
                    blocked: false,
                    epg_id: None,
                    epg_name: None,
                    choice: iptv_library::Choice::NoGuide,
                })
            })
        }
        fn recent_repairs(
            &self,
            _source: SourceId,
            _limit: u32,
            _cancel: CancelToken,
        ) -> BoxFuture<model::Result<Vec<model::Commit>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn release_plan(&self, id: &str, digest: [u8; 32]) {
            self.0.released.borrow_mut().push((id.into(), digest));
        }
        fn preview_repair(
            &self,
            _request: model::Request,
            _cancel: CancelToken,
        ) -> BoxFuture<model::Result<model::Preview>> {
            let reply = self.0.preview_reply.borrow_mut().take();
            let result = self.0.preview_result.borrow_mut().take();
            Box::pin(async move {
                match reply {
                    Some(reply) => reply.await.expect("preview worker received a reply"),
                    None => result.ok_or(model::Error::PlanMissing),
                }
            })
        }
        fn apply_repair(
            &self,
            id: String,
            digest: [u8; 32],
            _cancel: CancelToken,
        ) -> BoxFuture<model::Result<model::Outcome>> {
            self.0.apply_calls.borrow_mut().push((id, digest));
            Box::pin(async {
                Err(model::Error::CompletionUnknown {
                    operation: "generated-operation".into(),
                })
            })
        }
        fn operation_status(&self, id: String) -> BoxFuture<model::Result<model::Operation>> {
            self.0.status_calls.borrow_mut().push(id);
            let result = self.0.operation.borrow().clone();
            Box::pin(async move { result.ok_or(model::Error::CommitMissing) })
        }
        fn verify_repair(
            &self,
            _id: String,
            _window: TimeWindow,
            _cancel: CancelToken,
        ) -> BoxFuture<model::Result<model::Verification>> {
            Box::pin(async { Err(model::Error::CommitMissing) })
        }
        fn undo_repair(
            &self,
            id: String,
            _cancel: CancelToken,
        ) -> BoxFuture<model::Result<model::Outcome>> {
            self.0.undo_calls.borrow_mut().push(id);
            Box::pin(async { Err(model::Error::CommitMissing) })
        }
        fn plan_page(
            &self,
            id: &str,
            digest: [u8; 32],
            mappings: usize,
            indirect: usize,
            limit: usize,
        ) -> model::Result<model::Preview> {
            self.0.page_requests.borrow_mut().push(PageRequest {
                id: id.into(),
                digest,
                mappings,
                indirect,
                limit,
            });
            self.0
                .page_result
                .borrow_mut()
                .take()
                .unwrap_or(Err(model::Error::PlanMissing))
        }
        fn cancel_operation(&self, id: &str) -> model::Result<()> {
            self.0.cancel_calls.borrow_mut().push(id.into());
            Ok(())
        }
    }

    impl TaskPort for FakePort {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.tasks.borrow_mut().push(task);
        }
    }

    impl NoticePort for FakePort {
        fn notify(&self, notice: StoreNotice) {
            self.0.notices.borrow_mut().push(notice);
        }
    }

    #[test]
    fn history_opens_dismisses_inspection_input_and_apply_checks_pin() {
        with_store(|store, state| {
            store.history(SourceId(1), WINDOW);
            assert!(store.is_open());
            assert_eq!(state.dismissed.get(), 1);
            state.drain();

            state.pin_required.set(true);
            store.activate(Row::Apply);
            assert!(state.pending_pin.borrow().is_some());

            store.close();
            assert!(!store.is_open());
        });
    }

    const WINDOW: TimeWindow = TimeWindow {
        from: 1_800_000_000,
        to: 1_800_003_600,
    };

    fn with_store(exercise: impl FnOnce(GuideRepairStore, Rc<FakeState>)) {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            let s1 = Rc::clone(&state);
            let s3 = Rc::clone(&state);
            let store = GuideRepairStore::new(
                FakePort(Rc::clone(&state)),
                FakePort(Rc::clone(&state)),
                FakePort(Rc::clone(&state)),
                GuideRepairHooks {
                    protected_settings_if: Rc::new(move |current, done| {
                        *s1.pending_pin.borrow_mut() = Some((current, done));
                    }),
                    dismiss_inspection_input: Rc::new(move || {
                        s3.dismissed.set(s3.dismissed.get() + 1);
                    }),
                    inspection_cancel_token: Rc::new(|| None),
                },
            );
            exercise(store, state);
        });
        root.dispose();
    }

    fn channel(source: i64, id: &str) -> ChannelRef {
        ChannelRef {
            source: SourceId(source),
            content: iptv_providers::ContentId::from_stored(id),
        }
    }

    fn plan(id: &str) -> model::Preview {
        model::Preview {
            id: id.into(),
            digest: [7; 32],
            source: SourceId(1),
            created_at: WINDOW.from,
            expires_at: WINDOW.to,
            mapping_count: 220,
            indirect_count: 240,
            indirect_complete: true,
            mappings: Vec::new(),
            feeds: Vec::new(),
            indirect: Vec::new(),
            next_mapping: Some(200),
            next_indirect: Some(200),
            expires_on_owner_close: true,
        }
    }

    #[test]
    fn a_preview_returning_after_back_is_released_and_cannot_restore_the_dialog() {
        with_store(|store, state| {
            store.add(channel(1, "channel-a"), model::Target::Automatic, WINDOW);
            state.drain();
            assert_eq!(store.pending_repairs(), 1);

            let (complete, pending) = futures_channel::oneshot::channel();
            state.preview_reply.replace(Some(pending));
            store.activate(Row::Preview);
            let mut task = state.tasks.borrow_mut().pop().expect("preview task");
            let mut context = Context::from_waker(Waker::noop());
            assert_eq!(task.as_mut().poll(&mut context), Poll::Pending);
            store.activate(Row::Clear);
            assert_eq!(store.pending_repairs(), 1, "busy editor keeps its draft");
            store.activate(Row::Back);
            assert!(!store.is_open());

            let late = plan("late-plan");
            complete.send(Ok(late.clone())).expect("preview is pending");
            assert_eq!(task.as_mut().poll(&mut context), Poll::Ready(()));
            assert!(!store.is_open());
            assert_eq!(*state.released.borrow(), [(late.id, late.digest)]);
            store.history(SourceId(1), WINDOW);
            assert!(store.is_open());
            assert_eq!(store.pending_repairs(), 1);
            assert_eq!(
                store.read_screen(|screen| screen.preview.is_none()),
                Some(true)
            );
        });
    }

    #[test]
    fn changing_the_draft_releases_its_plan_and_rejects_another_playlist() {
        with_store(|store, state| {
            let first = channel(1, "channel-a");
            let second = channel(1, "channel-b");
            store.add(first.clone(), model::Target::Automatic, WINDOW);
            store.add(second.clone(), model::Target::Automatic, WINDOW);
            state.drain();
            assert_eq!(store.pending_repairs(), 2);

            store.add(channel(2, "channel-other"), model::Target::NoGuide, WINDOW);
            state.drain();
            assert_eq!(
                *state.notices.borrow(),
                [StoreNotice::FinishCurrentGuideChangesFirst]
            );
            assert_eq!(store.pending_repairs(), 2);

            let accepted = model::Preview {
                mapping_count: 2,
                indirect_count: 0,
                mappings: [first.clone(), second.clone()]
                    .map(|channel| model::MappingPreview {
                        channel,
                        name: "Generated Channel".into(),
                        before: iptv_library::Choice::NoGuide,
                        after: model::Target::Automatic,
                        explicit_replacement: false,
                    })
                    .to_vec(),
                next_mapping: None,
                next_indirect: None,
                ..plan("editable-plan")
            };
            state.preview_result.replace(Some(accepted.clone()));
            store.activate(Row::Preview);
            state.drain();
            let mapping = Row::Mapping(first);
            assert_eq!(
                store.read_screen(|screen| screen.rows().contains(&mapping)),
                Some(true)
            );
            store.activate(mapping);
            assert_eq!(
                store.read_screen(|screen| screen
                    .request
                    .mappings
                    .iter()
                    .filter(|m| m.replace_explicit)
                    .count()),
                Some(1)
            );
            assert_eq!(*state.released.borrow(), [(accepted.id, accepted.digest)]);
            store.activate(Row::Remove(second));
            assert_eq!(store.pending_repairs(), 1);
            store.activate(Row::Clear);
            assert_eq!(store.pending_repairs(), 0);
            assert_eq!(
                store.read_screen(|screen| screen.preview.is_none()),
                Some(true)
            );
        });
    }

    #[test]
    fn paging_tracks_both_axes_and_keeps_the_last_page_if_loading_fails() {
        with_store(|store, state| {
            store.add(channel(1, "channel-a"), model::Target::Automatic, WINDOW);
            state.drain();
            let initial = plan("paged-plan");
            state.preview_result.replace(Some(initial.clone()));
            store.activate(Row::Preview);
            state.drain();

            let mut next = initial.clone();
            next.next_mapping = None;
            state.page_result.replace(Some(Ok(next.clone())));
            store.activate(Row::MoreMappings);
            assert_eq!(
                store.read_screen(|screen| (screen.mapping_offset, screen.indirect_offset)),
                Some((200, 0))
            );

            state
                .page_result
                .replace(Some(Err(model::Error::PlanExpired)));
            store.activate(Row::MoreIndirect);
            assert_eq!(
                store.read_screen(|screen| screen.preview.clone()).flatten(),
                Some(next.clone())
            );
            assert_eq!(
                store.read_screen(|screen| screen.error.clone()).flatten(),
                Some(model::Error::PlanExpired)
            );

            next.next_indirect = None;
            state.page_result.replace(Some(Ok(next)));
            store.activate(Row::MoreIndirect);
            assert_eq!(
                store.read_screen(|screen| (screen.mapping_offset, screen.indirect_offset)),
                Some((200, 200))
            );
            assert_eq!(
                *state.page_requests.borrow(),
                [(200, 0), (200, 200), (200, 200)].map(|(mappings, indirect)| PageRequest {
                    id: initial.id.clone(),
                    digest: initial.digest,
                    mappings,
                    indirect,
                    limit: model::MAX_PREVIEW_PAGE,
                })
            );
        });
    }

    #[test]
    fn uncertain_commit_is_looked_up_by_operation_id_before_any_second_mutation() {
        with_store(|store, state| {
            store.add(channel(1, "channel-a"), model::Target::Automatic, WINDOW);
            state.drain();
            let initial = plan("apply-once");
            state.preview_result.replace(Some(initial.clone()));
            store.activate(Row::Preview);
            state.drain();
            store.activate(Row::Apply);
            state.drain();

            let operation = "generated-operation".to_owned();
            assert_eq!(
                store.read_screen(|screen| screen.error.clone()).flatten(),
                Some(model::Error::CompletionUnknown {
                    operation: operation.clone()
                })
            );
            assert_eq!(
                store.read_screen(|screen| screen.focus.clone()),
                Some(Row::Status)
            );
            let persisted = model::Operation {
                id: operation.clone(),
                commit: model::Commit {
                    id: "generated-commit".into(),
                    source: SourceId(1),
                    created_at: WINDOW.from,
                    undo_expires_at: WINDOW.to,
                    undone: false,
                    revisions: model::Revisions {
                        mapping: 2,
                        configuration: 3,
                    },
                    added_feeds: Vec::new(),
                },
                phase: model::OperationPhase::Refreshing,
                effective: model::Effective::Pending,
                verification: None,
            };
            state.operation.replace(Some(persisted.clone()));
            store.key(Action::Select);
            state.drain();
            assert_eq!(*state.status_calls.borrow(), [operation]);
            assert_eq!(*state.apply_calls.borrow(), [(initial.id, initial.digest)]);
            assert_eq!(
                store.read_screen(|screen| screen.uncertain.is_none()),
                Some(true)
            );
            assert_eq!(
                store
                    .read_screen(|screen| screen.operation.clone())
                    .flatten(),
                Some(persisted.clone())
            );

            let mut canceled = persisted;
            canceled.phase = model::OperationPhase::Canceled;
            state.operation.replace(Some(canceled.clone()));
            store.activate(Row::Cancel);
            state.drain();
            assert_eq!(*state.cancel_calls.borrow(), [canceled.commit.id.clone()]);
            assert_eq!(
                store
                    .read_screen(|screen| screen.operation.clone())
                    .flatten(),
                Some(canceled)
            );
        });
    }

    fn operation(id: &str) -> model::Operation {
        model::Operation {
            id: id.into(),
            commit: model::Commit {
                id: id.into(),
                source: SourceId(1),
                created_at: WINDOW.from,
                undo_expires_at: WINDOW.to,
                undone: false,
                revisions: model::Revisions {
                    mapping: 2,
                    configuration: 3,
                },
                added_feeds: Vec::new(),
            },
            phase: model::OperationPhase::ReadyToVerify,
            effective: model::Effective::Installed,
            verification: None,
        }
    }

    #[test]
    fn delayed_pin_callback_ignores_closed_changed_or_reopened_screen() {
        with_store(|store, state| {
            // 1. Apply: close while PIN prompt is pending -> callback must not apply.
            store.add(channel(1, "channel-a"), model::Target::Automatic, WINDOW);
            state.drain();
            let first_plan = plan("plan-one");
            state.preview_result.replace(Some(first_plan.clone()));
            store.activate(Row::Preview);
            state.drain();

            state.pin_required.set(true);
            store.activate(Row::Apply);
            let (is_current_closed, pending_closed) = state
                .pending_pin
                .borrow_mut()
                .take()
                .expect("apply pin callback");
            assert!(is_current_closed());
            store.close();
            assert!(!is_current_closed());
            state.pin_required.set(false);
            pending_closed();
            state.drain();
            assert!(state.apply_calls.borrow().is_empty());

            // 2. Apply: close and reopen while PIN prompt is pending -> gate and callback both reject.
            store.reopen();
            state.preview_result.replace(Some(first_plan.clone()));
            store.activate(Row::Preview);
            state.drain();
            state.pin_required.set(true);
            store.activate(Row::Apply);
            let (is_current_reopened, pending_reopened) = state
                .pending_pin
                .borrow_mut()
                .take()
                .expect("reopen apply pin callback");
            assert!(is_current_reopened());
            store.close();
            store.reopen();
            assert!(!is_current_reopened());
            state.pin_required.set(false);
            pending_reopened();
            state.drain();
            assert!(state.apply_calls.borrow().is_empty());

            // 3. Apply: change to a different preview while PIN prompt is pending -> gate and callback both reject.
            state.preview_result.replace(Some(first_plan.clone()));
            store.activate(Row::Preview);
            state.drain();
            state.pin_required.set(true);
            store.activate(Row::Apply);
            let (is_current_changed, pending_changed) = state
                .pending_pin
                .borrow_mut()
                .take()
                .expect("changed apply pin callback");
            assert!(is_current_changed());
            let mut second_plan = plan("plan-two");
            second_plan.digest = [9; 32];
            state.preview_result.replace(Some(second_plan.clone()));
            store.activate(Row::Preview);
            state.drain();
            assert!(!is_current_changed());
            state.pin_required.set(false);
            pending_changed();
            state.drain();
            assert!(state.apply_calls.borrow().is_empty());

            // 4. Apply: unchanged open screen -> gate stays current and callback DOES trigger apply.
            state.pin_required.set(true);
            store.activate(Row::Apply);
            let (is_current_valid, pending_valid) = state
                .pending_pin
                .borrow_mut()
                .take()
                .expect("valid apply pin callback");
            assert!(is_current_valid());
            state.pin_required.set(false);
            pending_valid();
            state.drain();
            assert_eq!(
                *state.apply_calls.borrow(),
                [(second_plan.id.clone(), second_plan.digest)]
            );

            // 5. Undo: close, reopen, or switch commit while PIN prompt is pending -> gate and callback both reject.
            let commit_a = operation("commit-a");
            state.operation.replace(Some(commit_a.clone()));
            store.activate(Row::History(commit_a.id.clone()));
            state.drain();

            state.pin_required.set(true);
            store.activate(Row::Undo);
            let (undo_current_closed, undo_closed) = state
                .pending_pin
                .borrow_mut()
                .take()
                .expect("undo close pin callback");
            assert!(undo_current_closed());
            store.close();
            assert!(!undo_current_closed());
            state.pin_required.set(false);
            undo_closed();
            state.drain();
            assert!(state.undo_calls.borrow().is_empty());

            store.reopen();
            state.operation.replace(Some(commit_a.clone()));
            store.activate(Row::History(commit_a.id.clone()));
            state.drain();
            state.pin_required.set(true);
            store.activate(Row::Undo);
            let (undo_current_reopened, undo_reopened) = state
                .pending_pin
                .borrow_mut()
                .take()
                .expect("undo reopen pin callback");
            assert!(undo_current_reopened());
            store.close();
            store.reopen();
            assert!(!undo_current_reopened());
            state.pin_required.set(false);
            undo_reopened();
            state.drain();
            assert!(state.undo_calls.borrow().is_empty());

            state.pin_required.set(true);
            store.activate(Row::Undo);
            let (undo_current_changed, undo_changed) = state
                .pending_pin
                .borrow_mut()
                .take()
                .expect("undo changed commit pin callback");
            assert!(undo_current_changed());
            let commit_b = operation("commit-b");
            state.operation.replace(Some(commit_b.clone()));
            store.activate(Row::History(commit_b.id.clone()));
            state.drain();
            assert!(!undo_current_changed());
            state.pin_required.set(false);
            undo_changed();
            state.drain();
            assert!(state.undo_calls.borrow().is_empty());

            // 6. Undo: unchanged open screen -> gate stays current and callback DOES trigger undo for commit-b.
            state.pin_required.set(true);
            store.activate(Row::Undo);
            let (undo_current_valid, undo_valid) = state
                .pending_pin
                .borrow_mut()
                .take()
                .expect("valid undo pin callback");
            assert!(undo_current_valid());
            state.pin_required.set(false);
            undo_valid();
            state.drain();
            assert_eq!(*state.undo_calls.borrow(), [commit_b.id]);
        });
    }
}
