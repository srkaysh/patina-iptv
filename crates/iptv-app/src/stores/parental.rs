//! Parental prompt store: owns per-window modal state, gate tickets, and PIN
//! verification/credential-change orchestration through narrow ports.
//!
//! All reactive signals stay private to this store. Views read fact projections
//! and dispatch typed commands; cross-feature coordination (live tuning,
//! playback enforcement) lives in `crate::root`.

use std::{cell::RefCell, rc::Rc};

use iptv_core::parental::{Pin, Target};
use iptv_presentation::parental::{
    Effect, FailureKind, Handoff, Outcome, Phase, PromptState, Reply, RequestId,
};
use iptv_runtime::parental::{CommittedCredential, Error, VerifiedGrant};
use nsh_core::prelude::*;

use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};

/// Narrow runtime port for parental queries, verification, and policy updates.
pub(crate) trait ParentalPort {
    fn has_pin(&self) -> bool;
    fn blocked_targets(&self) -> Vec<Target>;
    fn target_name(&self, target: &Target) -> Option<String>;
    fn lock(&self);
    fn lock_settings(&self);
    fn grant(&self, grant: VerifiedGrant) -> Result<(), Error>;
    fn enable_protection(&self, target: &Target) -> Result<(), ()>;
    fn refresh(&self) -> BoxFuture<Result<(), Error>>;
    fn check(&self, target: Target) -> BoxFuture<Result<(), Error>>;
    fn verify_pin(&self, target: Target, pin: Pin) -> BoxFuture<Result<VerifiedGrant, Error>>;
    #[cfg(feature = "test-support")]
    fn verification_discarded(&self) -> BoxFuture<()> {
        Box::pin(std::future::ready(()))
    }
    fn commit_change_pin(
        &self,
        old: Option<Pin>,
        new: Pin,
    ) -> BoxFuture<Result<CommittedCredential, Error>>;
    fn commit_recover_pin(
        &self,
        code: zeroize::Zeroizing<String>,
        new: Pin,
    ) -> BoxFuture<Result<CommittedCredential, Error>>;
    fn set_blocked(&self, target: Target, blocked: bool) -> BoxFuture<Result<(), Error>>;
}

/// Cross-feature callbacks wired by the composition root so the store never
/// depends on playback, casting, or settings views directly.
#[derive(Clone, Default)]
pub(crate) struct ParentalHooks {
    pub(crate) on_abort: Option<Rc<dyn Fn()>>,
    pub(crate) on_policy_changed: Option<Rc<dyn Fn()>>,
    pub(crate) on_settings_changed: Option<Rc<dyn Fn()>>,
}

/// Opaque ticket identifying one asynchronous parental gate check in a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GateTicket(u64);

#[derive(Default)]
struct Gate {
    epoch: u64,
    // Only while the check is pending. If locked, the prompt takes ownership.
    cancel: Option<Box<dyn FnOnce()>>,
}

enum Completion {
    Granted(Box<dyn FnOnce()>),
    Handoff {
        grant: Box<dyn FnOnce(Option<VerifiedGrant>)>,
        cancel: Option<Box<dyn FnOnce()>>,
    },
}

impl Completion {
    fn take_cancel(&mut self) -> Option<Box<dyn FnOnce()>> {
        match self {
            Self::Granted(_) => None,
            Self::Handoff { cancel, .. } => cancel.take(),
        }
    }

    fn finish(self, grant: Option<VerifiedGrant>) {
        match self {
            Self::Granted(done) => done(),
            Self::Handoff { grant: done, .. } => done(grant),
        }
    }
}

type UnlockSlot = RefCell<Option<Completion>>;
type AfterUnlock = Rc<UnlockSlot>;

/// Which prompt is open: equal for as long as it shows, unequal for any
/// later one (the handle keeps its allocation, so no address is reused).
#[derive(Clone)]
pub(crate) struct Prompt(std::rc::Weak<UnlockSlot>);

impl PartialEq for Prompt {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

/// Typed heading fact for the open parental modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptHeading {
    BlockedContent,
    Unlock,
    OldPin,
    NewPin,
    ConfirmPin,
    RecoverPin,
    SaveRecoveryCode,
}

/// Typed row fact for the blocked-content manager list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ManageRowFact {
    Unblock { name: Option<String> },
    LockNow,
}

/// Typed status fact for the credential prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StatusFact {
    Checking,
    Message(String),
}

#[derive(Clone)]
struct Open {
    state: PromptState,
    done: AfterUnlock,
    current: Rc<dyn Fn() -> bool>,
}

impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state && Rc::ptr_eq(&self.done, &other.done)
    }
}

impl Open {
    /// What this prompt's completion is: read when a reply arrives.
    fn handoff(&self) -> Handoff {
        match &*self.done.borrow() {
            Some(Completion::Handoff {
                cancel: Some(_), ..
            }) => Handoff::Cancellable,
            Some(Completion::Handoff { .. }) => Handoff::Plain,
            _ => Handoff::None,
        }
    }
}

/// Take the displaced prompt's continuation before invoking any caller code.
/// A settings prompt has no grant handoff to cancel.
fn replace_prompt(slot: Signal<Option<Open>>, next: Option<Open>) {
    let mut displaced = None;
    slot.update(|open| {
        displaced = std::mem::replace(open, next).and_then(|o| o.done.borrow_mut().take());
    });
    if let Some(cancel) = displaced.as_mut().and_then(Completion::take_cancel) {
        cancel();
    }
}

struct Deps {
    port: Rc<dyn ParentalPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    keyboard: Rc<dyn KeyboardPort>,
    hooks: ParentalHooks,
}

/// Per-window parental modal store.
///
/// Created under the requesting window's [`Owner`], so closing a secondary
/// window immediately invalidates [`Self::is_live`] and retires any in-flight
/// check or PIN verification without affecting other windows.
#[derive(Clone, Copy)]
pub(crate) struct ParentalStore {
    owner: Owner,
    open: Signal<Option<Open>>,
    recovery_focus_req: Signal<u64>,
    gate: Stored<Gate>,
    deps: Stored<Rc<Deps>>,
    fallback: Option<(Owner, Signal<Option<Open>>)>,
}

impl ParentalStore {
    pub(crate) fn new(
        port: impl ParentalPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        keyboard: impl KeyboardPort + 'static,
        hooks: ParentalHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            open: signal(None),
            recovery_focus_req: signal(0),
            gate: stored(Gate::default()),
            deps: stored(Rc::new(Deps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                keyboard: Rc::new(keyboard),
                hooks,
            })),
            fallback: None,
        }
    }

    pub(crate) fn with_fallback(mut self, main: Self) -> Self {
        self.fallback = Some((main.owner, main.open));
        self
    }

    pub(crate) fn is_live(self) -> bool {
        self.owner.is_live()
    }

    fn deps(self) -> Option<Rc<Deps>> {
        self.deps.try_with(|d| Rc::clone(d))
    }

    fn begin_gate(self, cancel: Option<Box<dyn FnOnce()>>) -> GateTicket {
        if !self.is_live() {
            return GateTicket(0);
        }
        let (next, previous) = self
            .gate
            .try_with(|gate| {
                gate.epoch = gate.epoch.wrapping_add(1).max(1);
                (gate.epoch, std::mem::replace(&mut gate.cancel, cancel))
            })
            .unwrap_or_default();
        if let Some(previous) = previous {
            previous();
        }
        GateTicket(next)
    }

    pub(crate) fn retire_gate(self) {
        self.begin_gate(None);
    }

    fn is_gate_current(self, ticket: GateTicket) -> bool {
        ticket.0 != 0 && self.is_live() && self.gate.try_with(|gate| gate.epoch) == Some(ticket.0)
    }

    fn deliver_held_notice_to_fallback(self, code: zeroize::Zeroizing<String>) {
        let Some((owner, open)) = self.fallback else {
            return;
        };
        if !owner.is_live() {
            return;
        }
        replace_prompt(
            open,
            Some(Open {
                state: PromptState::with_held_notice(Target::settings(), code),
                done: Rc::new(RefCell::new(None)),
                current: Rc::new(|| true),
            }),
        );
    }

    // --- Tracked view projections ---

    pub(crate) fn is_open(self) -> bool {
        self.open.with(Option::is_some)
    }

    pub(crate) fn prompt(self) -> Option<Prompt> {
        self.open
            .with(|o| o.as_ref().map(|o| Prompt(Rc::downgrade(&o.done))))
    }

    pub(crate) fn phase(self) -> Option<Phase> {
        self.open.with(|o| o.as_ref().map(|o| o.state.phase()))
    }

    pub(crate) fn managing(self) -> bool {
        self.open
            .with(|o| o.as_ref().is_some_and(|o| o.state.is_managing()))
    }

    pub(crate) fn busy(self) -> bool {
        self.open
            .with(|o| o.as_ref().is_some_and(|o| o.state.busy()))
    }

    pub(crate) fn committing(self) -> bool {
        self.busy() && self.phase() == Some(Phase::Confirm)
    }

    pub(crate) fn heading(self) -> Option<PromptHeading> {
        self.open.with(|o| {
            o.as_ref().map(|o| {
                if o.state.is_managing() {
                    return PromptHeading::BlockedContent;
                }
                match o.state.phase() {
                    Phase::Unlock => PromptHeading::Unlock,
                    Phase::Old => PromptHeading::OldPin,
                    Phase::New => PromptHeading::NewPin,
                    Phase::Confirm => PromptHeading::ConfirmPin,
                    Phase::Recovery => PromptHeading::RecoverPin,
                    Phase::RecoveryNotice => PromptHeading::SaveRecoveryCode,
                }
            })
        })
    }

    pub(crate) fn focused(self, index: usize) -> bool {
        self.open
            .with(|o| o.as_ref().is_some_and(|o| o.state.focus() == index))
    }

    pub(crate) fn focus_index(self) -> Option<usize> {
        self.open.with(|o| o.as_ref().map(|o| o.state.focus()))
    }

    pub(crate) fn cancel_focused(self) -> bool {
        self.open
            .with(|o| o.as_ref().is_some_and(|o| o.state.cancel_focused()))
    }

    pub(crate) fn masked_input(self) -> String {
        self.open
            .with(|o| o.as_ref().map_or(String::new(), |o| o.state.masked_input()))
    }

    pub(crate) fn recovery_code(self) -> String {
        self.open.with(|o| {
            o.as_ref()
                .map_or(String::new(), |o| o.state.recovery_code().to_owned())
        })
    }

    pub(crate) fn status_fact(self) -> Option<StatusFact> {
        self.open.with(|o| {
            o.as_ref().map(|o| {
                if o.state.busy() {
                    StatusFact::Checking
                } else {
                    StatusFact::Message(o.state.message().to_owned())
                }
            })
        })
    }

    pub(crate) fn manage_count(self) -> usize {
        self.open.with(|o| {
            o.as_ref()
                .and_then(|o| o.state.blocks())
                .map_or(1, |b| b.len() + 1)
        })
    }

    pub(crate) fn manage_row(self, index: usize) -> ManageRowFact {
        let target = self.open.with(|o| {
            o.as_ref()
                .and_then(|o| o.state.blocks())
                .and_then(|blocks| blocks.get(index))
                .cloned()
        });
        match target {
            Some(target) => {
                let name = self.deps().and_then(|d| d.port.target_name(&target));
                ManageRowFact::Unblock { name }
            }
            None => ManageRowFact::LockNow,
        }
    }

    pub(crate) fn recovery_focus_request(self) -> u64 {
        self.recovery_focus_req.get()
    }

    pub(crate) fn has_pin(self) -> bool {
        self.deps().is_some_and(|d| d.port.has_pin())
    }

    // --- Lifecycle & modal commands ---

    pub(crate) fn close(self) {
        // A visible prompt's check has already completed. Even a repeated
        // dismissal must leave a newer request's access check alone.
        if self.is_live() && self.open.with_untracked(Option::is_some) && !self.committing() {
            self.dismiss();
        }
    }

    /// Lifecycle teardown must invalidate an in-flight authorization even when
    /// user dismissal is temporarily disabled during a credential write.
    pub(crate) fn abort(self) {
        self.retire_gate();
        self.dismiss();
    }

    fn dismiss(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        if !self.is_live() {
            deps.keyboard.dismiss_keyboard();
            return;
        }
        if let Some(on_abort) = &deps.hooks.on_abort {
            on_abort();
        }
        let revoke_settings = self.open.with_untracked(|open| {
            open.as_ref().is_some_and(|open| {
                open.state.is_managing() || open.state.phase() == Phase::RecoveryNotice
            })
        });
        self.recovery_focus_req.set(0);
        replace_prompt(self.open, None);
        if revoke_settings {
            deps.port.lock_settings();
        }
        deps.keyboard.dismiss_keyboard();
    }

    /// Hiding for background recordings retires verification immediately. A
    /// credential write/notice keeps only its result dialog until the window returns.
    pub(crate) fn hidden(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        if !self.is_live() {
            deps.keyboard.dismiss_keyboard();
            return;
        }
        self.retire_gate();
        let keep = self.committing()
            || self.phase() == Some(Phase::RecoveryNotice)
            || self
                .open
                .with_untracked(|o| o.as_ref().is_some_and(|o| o.state.has_held_notice()));
        if keep {
            self.open.update(|open| {
                if let Some(open) = open {
                    open.state.hide();
                }
            });
            deps.port.lock_settings();
            deps.keyboard.dismiss_keyboard();
        } else {
            self.abort();
            deps.port.lock_settings();
        }
    }

    pub(crate) fn finish(self) {
        self.finish_with_grant(None);
    }

    fn finish_with_grant(self, grant: Option<VerifiedGrant>) {
        if !self.is_live() {
            return;
        }
        let mut done = None;
        self.open.update(|open| {
            done = open.take().and_then(|o| o.done.borrow_mut().take());
        });
        if let Some(deps) = self.deps() {
            deps.keyboard.dismiss_keyboard();
        }
        if let Some(done) = done {
            done.finish(grant);
        }
    }

    fn show_completion(
        self,
        target: Target,
        phase: Phase,
        current: Rc<dyn Fn() -> bool>,
        done: Completion,
    ) {
        if !self.is_live() || !current() {
            return;
        }
        self.recovery_focus_req.set(0);
        replace_prompt(
            self.open,
            Some(Open {
                state: PromptState::new(phase, target, None),
                done: Rc::new(RefCell::new(Some(done))),
                current,
            }),
        );
    }

    pub(crate) fn show(self, target: Target, phase: Phase, done: impl FnOnce() + 'static) {
        self.show_if(target, phase, Rc::new(|| true), done);
    }

    fn show_if(
        self,
        target: Target,
        phase: Phase,
        current: Rc<dyn Fn() -> bool>,
        done: impl FnOnce() + 'static,
    ) {
        self.show_completion(target, phase, current, Completion::Granted(Box::new(done)));
    }

    /// Always re-resolve durable ancestry before executing a content action.
    pub(crate) fn request(self, target: Target, done: impl FnOnce() + 'static) {
        self.request_if(target, || true, done);
    }

    /// A superseded content choice must not open a late PIN prompt or resume it.
    pub(crate) fn request_if(
        self,
        target: Target,
        current: impl Fn() -> bool + 'static,
        done: impl FnOnce() + 'static,
    ) {
        let current: Rc<dyn Fn() -> bool> = Rc::new(current);
        let check = Rc::clone(&current);
        let done = move || {
            if self.is_live() && check() {
                done();
            }
        };
        self.check_access(target, current, Completion::Granted(Box::new(done)));
    }

    /// Like [`Self::request_if`], but on PIN verification hands the unconsumed
    /// [`VerifiedGrant`] to `on_grant` instead of activating it immediately.
    ///
    /// Used by `root::live_tune` so the single runtime admission-and-reservation
    /// operation can atomically consume the grant only when capacity succeeds.
    pub(crate) fn request_grant_if(
        self,
        target: Target,
        current: impl Fn() -> bool + 'static,
        on_grant: impl FnOnce(Option<VerifiedGrant>) + 'static,
    ) {
        self.request_grant(target, Rc::new(current), on_grant, None);
    }

    /// An allowed check can complete without a PIN or grant. Only dismissal,
    /// replacement or a terminal error cancels a still-current request.
    pub(crate) fn request_grant_if_with_cancel(
        self,
        target: Target,
        current: impl Fn() -> bool + 'static,
        on_grant: impl FnOnce(Option<VerifiedGrant>) + 'static,
        on_cancel: impl FnOnce() + 'static,
    ) {
        let current: Rc<dyn Fn() -> bool> = Rc::new(current);
        let check = Rc::clone(&current);
        let cancel = move || {
            if self.is_live() && check() {
                on_cancel();
            }
        };
        self.request_grant(target, current, on_grant, Some(Box::new(cancel)));
    }

    fn request_grant(
        self,
        target: Target,
        current: Rc<dyn Fn() -> bool>,
        on_grant: impl FnOnce(Option<VerifiedGrant>) + 'static,
        cancel: Option<Box<dyn FnOnce()>>,
    ) {
        let check = Rc::clone(&current);
        let grant = move |grant| {
            if self.is_live() && check() {
                on_grant(grant);
            }
        };
        self.check_access(
            target,
            current,
            Completion::Handoff {
                grant: Box::new(grant),
                cancel,
            },
        );
    }

    fn check_access(self, target: Target, current: Rc<dyn Fn() -> bool>, mut done: Completion) {
        let Some(deps) = self.deps() else {
            return;
        };
        // Only the gate owns cancellation while the check is in flight.
        let ticket = self.begin_gate(done.take_cancel());
        let tasks = Rc::clone(&deps.tasks);
        tasks.spawn(Box::pin(async move {
            let result = deps.port.check(target.clone()).await;
            let active = self.is_gate_current(ticket);
            if active && let Completion::Handoff { cancel, .. } = &mut done {
                *cancel = self.gate.try_with(|gate| gate.cancel.take()).flatten();
            }
            if !active || !current() {
                #[cfg(feature = "test-support")]
                if matches!(done, Completion::Granted(_)) {
                    iptv_runtime::parental::check_discarded().await;
                }
                return;
            }
            match result {
                Ok(()) => done.finish(None),
                Err(Error::Locked) => {
                    let phase = if deps.port.has_pin() {
                        Phase::Unlock
                    } else {
                        Phase::New
                    };
                    self.show_completion(target, phase, current, done);
                }
                Err(_) => {
                    if let Some(cancel) = done.take_cancel() {
                        cancel();
                    }
                    deps.notices.notify(StoreNotice::ParentalUnavailable);
                }
            }
        }));
    }

    pub(crate) fn protected_settings(self, done: impl FnOnce() + 'static) {
        self.protected_settings_if(|| true, done);
    }

    pub(crate) fn protected_settings_if(
        self,
        current: impl Fn() -> bool + 'static,
        done: impl FnOnce() + 'static,
    ) {
        let current: Rc<dyn Fn() -> bool> = Rc::new(current);
        let check = Rc::clone(&current);
        self.request_if(
            Target::settings(),
            move || check(),
            move || {
                if self.has_pin() {
                    done();
                } else {
                    let check = Rc::clone(&current);
                    let done = move || {
                        if self.is_live() && check() {
                            done();
                        }
                    };
                    self.show_if(Target::settings(), Phase::New, current, done);
                }
            },
        );
    }

    pub(crate) fn change_pin(
        self,
        is_settings_open: impl Fn() -> bool + 'static,
        on_done: impl FnOnce() + 'static,
    ) {
        let Some(deps) = self.deps() else {
            return;
        };
        let ticket = self.begin_gate(None);
        let is_open: Rc<dyn Fn() -> bool> = Rc::new(is_settings_open);
        let tasks = Rc::clone(&deps.tasks);
        tasks.spawn(Box::pin(async move {
            if deps.port.refresh().await.is_err() {
                if self.is_gate_current(ticket) {
                    deps.notices.notify(StoreNotice::ParentalUnavailable);
                }
                return;
            }
            if !self.is_gate_current(ticket) || !is_open() {
                return;
            }
            let phase = if deps.port.has_pin() {
                Phase::Old
            } else {
                Phase::New
            };
            self.show_if(Target::settings(), phase, is_open, on_done);
        }));
    }

    pub(crate) fn block(self, target: Target, blocked: bool) {
        self.request(Target::settings(), move || {
            let Some(deps) = self.deps() else {
                return;
            };
            if !deps.port.has_pin() {
                self.show(Target::settings(), Phase::New, move || {
                    self.block(target, blocked)
                });
                return;
            }
            let tasks = Rc::clone(&deps.tasks);
            tasks.spawn(Box::pin(async move {
                if blocked && deps.port.enable_protection(&target).is_err() {
                    deps.notices
                        .notify(StoreNotice::ParentalUnlockSettingsFirst);
                    return;
                }
                match deps.port.set_blocked(target, blocked).await {
                    Ok(()) => {
                        if let Some(on_settings) = &deps.hooks.on_settings_changed {
                            on_settings();
                        }
                        deps.notices.notify(if blocked {
                            StoreNotice::ParentalBlocked
                        } else {
                            StoreNotice::ParentalUnblocked
                        });
                        if self.is_live()
                            && let Some(on_policy) = &deps.hooks.on_policy_changed
                        {
                            on_policy();
                        }
                    }
                    Err(_) => deps.notices.notify(StoreNotice::ParentalBlockFailed),
                }
            }));
        });
    }

    pub(crate) fn manage(self) {
        self.request(Target::settings(), move || {
            if !self.is_live() {
                return;
            }
            let Some(deps) = self.deps() else {
                return;
            };
            let blocks = deps.port.blocked_targets();
            replace_prompt(
                self.open,
                Some(Open {
                    state: PromptState::new(Phase::Unlock, Target::settings(), Some(blocks)),
                    done: Rc::new(RefCell::new(None)),
                    current: Rc::new(|| true),
                }),
            );
        });
    }

    pub(crate) fn manage_pick(self, index: usize) {
        if !self.is_live() {
            return;
        }
        if self.open.with_untracked(|o| {
            o.as_ref()
                .and_then(|o| o.state.blocks())
                .is_some_and(|blocks| index == blocks.len() + 1)
        }) {
            self.close();
            return;
        }
        let target = self
            .open
            .with_untracked(|o| o.as_ref()?.state.blocks()?.get(index).cloned());
        if let Some(target) = target {
            self.finish();
            self.block(target, false);
        } else if let Some(deps) = self.deps() {
            deps.port.lock();
            self.retire_gate();
            self.close();
            if let Some(on_policy) = &deps.hooks.on_policy_changed {
                on_policy();
            }
            deps.notices.notify(StoreNotice::ParentalLocked);
        }
    }

    // --- Input & submission commands ---

    pub(crate) fn key(self, action: iptv_nav::Action) {
        if !self.is_live() {
            return;
        }
        use iptv_nav::Action;
        match action {
            Action::Back => self.close(),
            Action::MoveUp => self.move_focus(-self.vertical_step()),
            Action::MoveDown => self.move_focus(self.vertical_step()),
            Action::MoveLeft => self.move_focus(-1),
            Action::MoveRight => self.move_focus(1),
            Action::Select => {
                let at = self
                    .open
                    .with_untracked(|o| o.as_ref().map_or(0, |o| o.state.focus()));
                self.activate(at);
            }
            _ => {}
        }
    }

    pub(crate) fn remote(self, key: iptv_nav::RemoteKey) {
        if !self.is_live() {
            return;
        }
        use iptv_nav::{Action, RemoteKey};
        if self.committing() && key != RemoteKey::Back {
            return;
        }
        if self
            .open
            .with_untracked(|o| o.as_ref().is_some_and(|o| o.state.is_managing()))
        {
            match key {
                RemoteKey::Up => self.move_focus(-1),
                RemoteKey::Down => self.move_focus(1),
                RemoteKey::Ok => {
                    let at = self
                        .open
                        .with_untracked(|o| o.as_ref().map_or(0, |o| o.state.focus()));
                    self.manage_pick(at);
                }
                RemoteKey::Back => self.close(),
                _ => {}
            }
            return;
        }
        match key {
            RemoteKey::Digit(d) => self.open.update(|o| {
                if let Some(o) = o {
                    o.state.key_digit(d);
                }
            }),
            RemoteKey::Up => self.key(Action::MoveUp),
            RemoteKey::Down => self.key(Action::MoveDown),
            RemoteKey::Left => self.key(Action::MoveLeft),
            RemoteKey::Right => self.key(Action::MoveRight),
            RemoteKey::Ok => {
                if self.cancel_focused() {
                    self.close();
                } else if self
                    .phase()
                    .is_some_and(|p| matches!(p, Phase::Recovery | Phase::RecoveryNotice))
                {
                    let at = self
                        .open
                        .with_untracked(|o| o.as_ref().map_or(0, |o| o.state.focus()));
                    self.activate(at);
                } else if self
                    .open
                    .with_untracked(|o| o.as_ref().is_some_and(|o| o.state.ok_submits_at_focus()))
                {
                    self.submit();
                } else {
                    let at = self
                        .open
                        .with_untracked(|o| o.as_ref().map_or(0, |o| o.state.focus()));
                    self.activate(at);
                }
            }
            RemoteKey::Back => self.close(),
            _ => {}
        }
    }

    pub(crate) fn set_recovery_focus(self) {
        if !self.is_live() {
            return;
        }
        self.open.update(|o| {
            if let Some(o) = o {
                o.state.focus_first();
            }
        });
    }

    pub(crate) fn set_recovery_text(self, text: &str) {
        if !self.is_live() {
            return;
        }
        self.open.update(|o| {
            if let Some(o) = o {
                o.state.set_recovery_text(text);
            }
        });
    }

    pub(crate) fn submit_recovery_input(self) {
        if !self.is_live() {
            return;
        }
        self.submit();
        if let Some(deps) = self.deps() {
            deps.keyboard.dismiss_keyboard();
        }
    }

    fn vertical_step(self) -> isize {
        if self.managing()
            || self
                .phase()
                .is_some_and(|p| matches!(p, Phase::Recovery | Phase::RecoveryNotice))
        {
            1
        } else {
            3
        }
    }

    fn move_focus(self, step: isize) {
        self.open.update(|o| {
            if let Some(o) = o {
                o.state.move_focus(step);
            }
        });
        if self.phase() == Some(Phase::Recovery)
            && !self.focused(0)
            && let Some(deps) = self.deps()
        {
            deps.keyboard.dismiss_keyboard();
        }
    }

    pub(crate) fn activate(self, index: usize) {
        if !self.is_live() {
            return;
        }
        if self.busy() {
            if self.cancel_focused() {
                self.close();
            }
            return;
        }
        if self
            .open
            .with_untracked(|o| o.as_ref().is_some_and(|o| o.state.is_managing()))
        {
            self.manage_pick(index);
            return;
        }
        if self
            .phase()
            .is_some_and(|phase| matches!(phase, Phase::Recovery | Phase::RecoveryNotice))
        {
            if self.phase() == Some(Phase::Recovery) && index == 0 {
                self.recovery_focus_req
                    .update(|n| *n = n.wrapping_add(1).max(1));
            } else if self.cancel_focused() {
                self.close();
            } else {
                self.submit();
            }
            return;
        }
        match index {
            0..=8 => self.open.update(|o| {
                if let Some(o) = o {
                    o.state.digit(index as u8 + 1);
                }
            }),
            9 => self.open.update(|o| {
                if let Some(o) = o {
                    o.state.erase();
                }
            }),
            10 => self.open.update(|o| {
                if let Some(o) = o {
                    o.state.digit(0);
                }
            }),
            11 => self.submit(),
            12 => self.open.update(|o| {
                if let Some(o) = o {
                    o.state.recover();
                }
            }),
            _ => self.close(),
        }
    }

    pub(crate) fn submit(self) {
        if !self.is_live() {
            return;
        }
        let Some(deps) = self.deps() else {
            return;
        };
        let mut effect = Effect::None;
        self.open.update(|o| {
            if let Some(o) = o {
                effect = o.state.submit();
            }
        });
        let tasks = Rc::clone(&deps.tasks);
        match effect {
            Effect::Verify {
                request,
                target,
                pin,
            } => tasks.spawn(Box::pin(async move {
                let result = deps.port.verify_pin(target, pin).await;
                self.reply(deps, request, true, result.map(Granted::Verified))
                    .await;
            })),
            Effect::Change { request, old, new } => tasks.spawn(Box::pin(async move {
                let result = deps.port.commit_change_pin(old, new).await;
                self.reply(deps, request, false, result.map(Granted::Committed))
                    .await;
            })),
            Effect::Recover { request, code, new } => tasks.spawn(Box::pin(async move {
                let result = deps.port.commit_recover_pin(code, new).await;
                self.reply(deps, request, false, result.map(Granted::Committed))
                    .await;
            })),
            effect => self.run(&deps, effect, None),
        }
    }

    /// A request's answer arrived: the owner judges nothing itself. The
    /// window must still exist; the facts the flow needs are read now; the
    /// machine decides; the effect it names runs.
    async fn reply(
        self,
        deps: Rc<Deps>,
        request: RequestId,
        verifying: bool,
        result: Result<Granted, Error>,
    ) {
        if !self.is_live() {
            if let Ok(Granted::Committed(committed)) = result {
                let (code, _grant) = committed.into_parts();
                self.deliver_held_notice_to_fallback(code);
            }
            self.discarded(&deps, verifying).await;
            return;
        }
        let (outcome, grant) = match result {
            Ok(Granted::Verified(grant)) => (Outcome::Verified, Some(grant)),
            Ok(Granted::Committed(committed)) => {
                let (code, grant) = committed.into_parts();
                (Outcome::Committed(code), Some(grant))
            }
            Err(error) => (
                Outcome::Failed {
                    kind: match error {
                        Error::NoPin | Error::Storage | Error::OwnerClosed => {
                            FailureKind::Unavailable
                        }
                        _ => FailureKind::Retry,
                    },
                    message: error.to_string(),
                },
                None,
            ),
        };
        let facts = self
            .open
            .with_untracked(|o| o.as_ref().map(|o| (Rc::clone(&o.current), o.handoff())));
        let Some((current, handoff)) = facts else {
            self.discarded(&deps, verifying).await;
            return;
        };
        let current = current();
        let mut effect = Effect::Discard;
        self.open.update(|o| {
            if let Some(o) = o {
                effect = o.state.reply(Reply {
                    request,
                    outcome,
                    current,
                    handoff,
                });
            }
        });
        if matches!(effect, Effect::Discard) {
            self.discarded(&deps, verifying).await;
        } else {
            self.run(&deps, effect, grant);
        }
    }

    async fn discarded(self, deps: &Deps, verifying: bool) {
        #[cfg(feature = "test-support")]
        if verifying {
            deps.port.verification_discarded().await;
        }
        #[cfg(not(feature = "test-support"))]
        let _ = (deps, verifying);
    }

    /// Runs an effect the machine named. `grant` is the proof the owner
    /// holds for the reply being applied; only the runtime can build one.
    fn run(self, deps: &Deps, mut effect: Effect, mut grant: Option<VerifiedGrant>) {
        loop {
            match effect {
                Effect::None | Effect::Discard => return,
                Effect::Finish => return self.finish(),
                Effect::HandOffGrant => return self.finish_with_grant(grant),
                Effect::CloseQuietly => {
                    self.open.set(None);
                    deps.keyboard.dismiss_keyboard();
                    return;
                }
                Effect::CloseCancelling { notify } => {
                    replace_prompt(self.open, None);
                    deps.keyboard.dismiss_keyboard();
                    if notify {
                        deps.notices.notify(StoreNotice::ParentalUnavailable);
                    }
                    return;
                }
                Effect::ApplyGrant { request } => {
                    let applied = match grant.take() {
                        Some(grant) => deps.port.grant(grant).map_err(|error| error.to_string()),
                        None => return,
                    };
                    let mut next = Effect::Discard;
                    self.open.update(|o| {
                        if let Some(o) = o {
                            next = o.state.grant_applied(request, applied);
                        }
                    });
                    effect = next;
                }
                // Requests are started by `submit`.
                Effect::Verify { .. } | Effect::Change { .. } | Effect::Recover { .. } => return,
            }
        }
    }
}

/// What a request's answer carries that only the runtime can build.
enum Granted {
    Verified(VerifiedGrant),
    Committed(CommittedCredential),
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;
    use std::cell::Cell;
    use std::task::{Context, Poll, Waker};

    #[derive(Default)]
    struct TestQueue {
        tasks: RefCell<Vec<BoxFuture<()>>>,
    }

    impl TestQueue {
        fn pump(&self) {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            loop {
                let pending: Vec<_> = self.tasks.borrow_mut().drain(..).collect();
                if pending.is_empty() {
                    break;
                }
                let mut progressed = false;
                let mut remaining = Vec::new();
                for mut fut in pending {
                    match fut.as_mut().poll(&mut cx) {
                        Poll::Ready(()) => progressed = true,
                        Poll::Pending => remaining.push(fut),
                    }
                }
                self.tasks.borrow_mut().extend(remaining);
                if !progressed {
                    break;
                }
            }
        }
    }

    #[derive(Clone)]
    struct QueuePort(Rc<TestQueue>);
    impl TaskPort for QueuePort {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.tasks.borrow_mut().push(task);
        }
    }

    #[derive(Clone, Default)]
    struct FakeNotices(Rc<RefCell<Vec<StoreNotice>>>);
    impl NoticePort for FakeNotices {
        fn notify(&self, notice: StoreNotice) {
            self.0.borrow_mut().push(notice);
        }
    }

    #[derive(Clone, Default)]
    struct FakeKeyboard(Rc<Cell<usize>>);
    impl KeyboardPort for FakeKeyboard {
        fn dismiss_keyboard(&self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[derive(Default)]
    struct FakeState {
        has_pin: bool,
        check_error: Option<Error>,
        verify_error: Option<Error>,
        /// A correct PIN: `verify_pin` answers with a grant (when there is
        /// no `verify_error`).
        verify_ok: bool,
        /// The recovery code a credential write answers with (when set).
        commit_code: Option<&'static str>,
        grant_error: Option<Error>,
        locks: usize,
        settings_locks: usize,
        grants: usize,
        blocks: Vec<Target>,
    }

    #[derive(Clone)]
    struct FakeParental(Rc<RefCell<FakeState>>);
    impl FakeParental {
        fn committed(&self) -> Result<CommittedCredential, Error> {
            let state = self.0.borrow();
            match (state.verify_error, state.commit_code) {
                (Some(error), _) => Err(error),
                (None, Some(code)) => Ok(CommittedCredential::for_test(
                    zeroize::Zeroizing::new(code.into()),
                    Target::settings(),
                )),
                (None, None) => Err(Error::Locked),
            }
        }
    }
    impl ParentalPort for FakeParental {
        fn has_pin(&self) -> bool {
            self.0.borrow().has_pin
        }
        fn blocked_targets(&self) -> Vec<Target> {
            self.0.borrow().blocks.clone()
        }
        fn target_name(&self, target: &Target) -> Option<String> {
            Some(format!("name:{}", target.id))
        }
        fn lock(&self) {
            self.0.borrow_mut().locks += 1;
        }
        fn lock_settings(&self) {
            self.0.borrow_mut().settings_locks += 1;
        }
        fn grant(&self, _grant: VerifiedGrant) -> Result<(), Error> {
            let mut state = self.0.borrow_mut();
            state.grants += 1;
            state.grant_error.map_or(Ok(()), Err)
        }
        fn enable_protection(&self, _target: &Target) -> Result<(), ()> {
            Ok(())
        }
        fn refresh(&self) -> BoxFuture<Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
        fn check(&self, _target: Target) -> BoxFuture<Result<(), Error>> {
            let error = self.0.borrow().check_error;
            Box::pin(async move { error.map_or(Ok(()), Err) })
        }
        fn verify_pin(&self, target: Target, _pin: Pin) -> BoxFuture<Result<VerifiedGrant, Error>> {
            let state = self.0.borrow();
            let result = match (state.verify_error, state.verify_ok) {
                (Some(error), _) => Err(error),
                (None, true) => Ok(VerifiedGrant::for_test(target)),
                (None, false) => Err(Error::Locked),
            };
            Box::pin(async move { result })
        }
        fn commit_change_pin(
            &self,
            _old: Option<Pin>,
            _new: Pin,
        ) -> BoxFuture<Result<CommittedCredential, Error>> {
            Box::pin(std::future::ready(self.committed()))
        }
        fn commit_recover_pin(
            &self,
            _code: zeroize::Zeroizing<String>,
            _new: Pin,
        ) -> BoxFuture<Result<CommittedCredential, Error>> {
            Box::pin(std::future::ready(self.committed()))
        }
        fn set_blocked(&self, _target: Target, _blocked: bool) -> BoxFuture<Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn with_grant_store(
        test: impl FnOnce(ParentalStore, &TestQueue, &RefCell<FakeState>, &FakeNotices),
    ) {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let notices = FakeNotices::default();
        let state = Rc::new(RefCell::new(FakeState {
            has_pin: true,
            check_error: Some(Error::Locked),
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            ParentalStore::new(
                FakeParental(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                notices.clone(),
                FakeKeyboard::default(),
                ParentalHooks::default(),
            )
        });
        test(store, &queue, &state, &notices);
        owner.dispose();
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Reply {
        Pending,
        Allowed,
        Cancelled,
    }

    fn request_grant(
        store: ParentalStore,
        current: impl Fn() -> bool + 'static,
    ) -> Rc<Cell<Reply>> {
        let reply = Rc::new(Cell::new(Reply::Pending));
        let granted = Rc::clone(&reply);
        let cancelled = Rc::clone(&reply);
        store.request_grant_if_with_cancel(
            Target::live(1, "ch-1"),
            current,
            move |grant| {
                assert!(grant.is_none());
                assert_eq!(granted.replace(Reply::Allowed), Reply::Pending);
            },
            move || assert_eq!(cancelled.replace(Reply::Cancelled), Reply::Pending),
        );
        reply
    }

    fn submit_pin(store: ParentalStore) {
        for digit in 1..=4 {
            store.remote(iptv_nav::RemoteKey::Digit(digit));
        }
        store.submit();
        assert!(store.busy());
    }

    #[test]
    fn mixed_requests_supersede_only_the_pending_check() {
        with_grant_store(|store, queue, state, notices| {
            let grant = request_grant(store, || true);
            state.borrow_mut().check_error = None;
            let ran = Rc::new(Cell::new(false));
            store.request(Target::live(1, "ch-2"), {
                let ran = Rc::clone(&ran);
                move || assert!(!ran.replace(true))
            });
            assert_eq!(grant.get(), Reply::Cancelled);
            queue.pump();
            assert!(ran.get());
            assert!(!store.is_open());

            store.request(Target::live(1, "ch-2"), || panic!("superseded"));
            state.borrow_mut().check_error = Some(Error::Locked);
            let grant = request_grant(store, || true);
            queue.pump();
            assert_eq!(store.phase(), Some(Phase::Unlock));
            assert_eq!(grant.get(), Reply::Pending);
            store.close();
            assert_eq!(grant.get(), Reply::Cancelled);
            assert!(notices.0.borrow().is_empty());
        });
    }

    #[test]
    fn a_discarded_check_cannot_cancel_a_later_request() {
        with_grant_store(|store, queue, state, _| {
            let current = Rc::new(Cell::new(false));
            let stale = request_grant(store, {
                let current = Rc::clone(&current);
                move || current.get()
            });
            queue.pump();
            assert!(!store.is_open());
            // The user returns to the same channel. A new gate must not find
            // the discarded check's cancellation callback still installed.
            current.set(true);
            state.borrow_mut().check_error = None;
            let next = request_grant(store, || true);
            queue.pump();
            assert_eq!(stale.get(), Reply::Pending);
            assert_eq!(next.get(), Reply::Allowed);
        });
    }

    #[test]
    fn dismissing_a_superseded_prompt_keeps_the_new_grant_check() {
        with_grant_store(|store, queue, state, notices| {
            let current = Rc::new(Cell::new(true));
            let old = request_grant(store, {
                let current = Rc::clone(&current);
                move || current.get()
            });
            queue.pump();
            submit_pin(store);
            current.set(false);
            state.borrow_mut().check_error = None;
            let new = request_grant(store, || true);
            store.close();
            store.close(); // A second dismissal arrives before the new check completes.
            queue.pump();
            assert_eq!(old.get(), Reply::Pending, "stale callback must not run");
            assert_eq!(new.get(), Reply::Allowed, "no PIN needed");
            assert!(!store.is_open());
            assert!(notices.0.borrow().is_empty());
        });
    }

    #[test]
    fn settings_dismissal_cannot_cancel_a_pending_grant_check() {
        with_grant_store(|store, queue, _, _| {
            store.protected_settings(|| panic!("settings were dismissed"));
            queue.pump();
            assert!(store.is_open());
            let grant = request_grant(store, || true);
            store.close();
            queue.pump();
            assert_eq!(grant.get(), Reply::Pending);
            assert_eq!(store.phase(), Some(Phase::Unlock));
            store.close();
            assert_eq!(grant.get(), Reply::Cancelled);
        });
    }

    #[test]
    fn replacing_or_aborting_a_grant_cancels_it_once() {
        with_grant_store(|store, queue, _, _| {
            let first = request_grant(store, || true);
            queue.pump();
            submit_pin(store);
            store.show(Target::settings(), Phase::Unlock, || panic!("not granted"));
            assert_eq!(first.get(), Reply::Cancelled);
            queue.pump();
            assert!(store.is_open(), "late verification must spare settings");
            store.close();
            let second = request_grant(store, || true);
            store.abort();
            assert_eq!(second.get(), Reply::Cancelled);
            queue.pump();
            assert!(!store.is_open());
        });
    }

    #[test]
    fn grant_errors_cancel_only_when_terminal() {
        with_grant_store(|store, queue, state, notices| {
            state.borrow_mut().check_error = Some(Error::Storage);
            let refused = request_grant(store, || true);
            queue.pump();
            assert_eq!(refused.get(), Reply::Cancelled);
            state.borrow_mut().check_error = Some(Error::Locked);
            let grant = request_grant(store, || true);
            queue.pump();
            for error in [
                Error::Incorrect,
                Error::InvalidPin,
                Error::RetryAfter(1),
                Error::Locked,
            ] {
                state.borrow_mut().verify_error = Some(error);
                submit_pin(store);
                queue.pump();
                assert_eq!(
                    store.status_fact(),
                    Some(StatusFact::Message(error.to_string()))
                );
                assert_eq!(grant.get(), Reply::Pending);
            }
            state.borrow_mut().verify_error = Some(Error::Storage);
            submit_pin(store);
            queue.pump();
            assert_eq!(grant.get(), Reply::Cancelled);
            assert!(!store.is_open());
            assert_eq!(
                *notices.0.borrow(),
                vec![StoreNotice::ParentalUnavailable; 2]
            );
        });
    }

    // Characterization of what each PIN reply does today (logic plan, pilot
    // 1). The fake port cannot build a grant, so these pin the `Err` replies
    // and the replies that must be dropped; the `Ok` replies are pinned by
    // the scenarios in `tests/app/parental.rs` and
    // `tests/app/window_store_workflows.rs`.

    /// A prompt open for a handed-off grant, its reply cell, and the store.
    fn open_handoff(
        store: ParentalStore,
        queue: &TestQueue,
        current: impl Fn() -> bool + 'static,
    ) -> Rc<Cell<Reply>> {
        let grant = request_grant(store, current);
        queue.pump();
        assert_eq!(store.phase(), Some(Phase::Unlock));
        grant
    }

    #[test]
    fn a_pin_reply_arriving_after_the_prompt_closed_is_dropped() {
        with_grant_store(|store, queue, state, notices| {
            let grant = open_handoff(store, queue, || true);
            state.borrow_mut().verify_error = Some(Error::Storage);
            submit_pin(store);
            store.close();
            assert_eq!(grant.get(), Reply::Cancelled);
            queue.pump();
            assert!(!store.is_open());
            assert!(
                notices.0.borrow().is_empty(),
                "a dropped reply neither notifies nor cancels twice"
            );
        });
    }

    #[test]
    fn a_pin_reply_for_a_replaced_prompt_leaves_the_new_prompt_alone() {
        with_grant_store(|store, queue, state, notices| {
            let grant = open_handoff(store, queue, || true);
            state.borrow_mut().verify_error = Some(Error::Incorrect);
            submit_pin(store);
            // A settings prompt displaces the one being verified.
            store.show(Target::settings(), Phase::New, || {});
            assert_eq!(grant.get(), Reply::Cancelled);
            queue.pump();
            assert_eq!(store.phase(), Some(Phase::New));
            assert!(!store.busy());
            assert_eq!(
                store.status_fact(),
                Some(StatusFact::Message(String::new())),
                "the stale error is not shown on the new prompt"
            );
            assert!(notices.0.borrow().is_empty());
        });
    }

    #[test]
    fn terminal_pin_errors_end_a_cancellable_handoff_only() {
        for error in [Error::NoPin, Error::Storage, Error::OwnerClosed] {
            // Current request: the prompt closes, the request is cancelled
            // and the viewer is told once.
            with_grant_store(|store, queue, state, notices| {
                let grant = open_handoff(store, queue, || true);
                state.borrow_mut().verify_error = Some(error);
                submit_pin(store);
                queue.pump();
                assert_eq!(grant.get(), Reply::Cancelled, "{error:?}");
                assert!(!store.is_open(), "{error:?}");
                assert_eq!(
                    *notices.0.borrow(),
                    vec![StoreNotice::ParentalUnavailable],
                    "{error:?}"
                );
            });
            // A request that is no longer current closes silently.
            with_grant_store(|store, queue, state, notices| {
                let current = Rc::new(Cell::new(true));
                let flag = Rc::clone(&current);
                let grant = open_handoff(store, queue, move || flag.get());
                state.borrow_mut().verify_error = Some(error);
                submit_pin(store);
                current.set(false);
                queue.pump();
                assert_eq!(grant.get(), Reply::Pending, "{error:?}: not current");
                assert!(!store.is_open(), "{error:?}");
                assert!(notices.0.borrow().is_empty(), "{error:?}");
            });
            // A plain prompt (no handoff to cancel) keeps the prompt and
            // shows the error for a retry.
            with_grant_store(|store, queue, state, notices| {
                state.borrow_mut().check_error = Some(Error::Locked);
                store.request(Target::live(1, "ch-1"), || panic!("not granted"));
                queue.pump();
                assert_eq!(store.phase(), Some(Phase::Unlock));
                state.borrow_mut().verify_error = Some(error);
                submit_pin(store);
                queue.pump();
                assert!(store.is_open(), "{error:?}");
                assert!(!store.busy(), "{error:?}");
                assert_eq!(
                    store.status_fact(),
                    Some(StatusFact::Message(error.to_string())),
                    "{error:?}"
                );
                assert!(notices.0.borrow().is_empty(), "{error:?}");
            });
        }
    }

    #[test]
    fn a_wrong_pin_resets_the_entry_for_a_retry_whether_or_not_the_request_is_current() {
        for still_current in [true, false] {
            with_grant_store(|store, queue, state, notices| {
                let current = Rc::new(Cell::new(true));
                let flag = Rc::clone(&current);
                let grant = open_handoff(store, queue, move || flag.get());
                state.borrow_mut().verify_error = Some(Error::Incorrect);
                submit_pin(store);
                current.set(still_current);
                queue.pump();
                assert!(store.is_open());
                assert!(!store.busy());
                assert_eq!(store.phase(), Some(Phase::Unlock));
                assert_eq!(store.masked_input(), "", "the entry is cleared");
                assert_eq!(store.focus_index(), Some(0));
                assert_eq!(
                    store.status_fact(),
                    Some(StatusFact::Message(Error::Incorrect.to_string()))
                );
                assert_eq!(grant.get(), Reply::Pending, "a wrong PIN is not terminal");
                assert!(notices.0.borrow().is_empty());
            });
        }
    }

    #[test]
    fn a_pin_reply_after_the_window_closed_does_nothing() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let notices = FakeNotices::default();
        let state = Rc::new(RefCell::new(FakeState {
            has_pin: true,
            check_error: Some(Error::Locked),
            verify_error: Some(Error::Storage),
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            ParentalStore::new(
                FakeParental(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                notices.clone(),
                FakeKeyboard::default(),
                ParentalHooks::default(),
            )
        });
        let grant = request_grant(store, || true);
        queue.pump();
        submit_pin(store);
        owner.dispose();
        queue.pump();
        assert_eq!(
            grant.get(),
            Reply::Pending,
            "nothing runs for a closed window"
        );
        assert!(notices.0.borrow().is_empty());
    }

    // The `Ok` replies, through a fake port that can build grants
    // (`VerifiedGrant::for_test`, test-support only).

    fn enter(store: ParentalStore, digits: &str) {
        for digit in digits.bytes() {
            store.remote(iptv_nav::RemoteKey::Digit(digit - b'0'));
        }
        store.submit();
    }

    #[test]
    fn a_verified_pin_goes_to_the_caller_that_asked_for_it_unapplied() {
        with_grant_store(|store, queue, state, notices| {
            state.borrow_mut().verify_ok = true;
            let got: Rc<RefCell<Option<Option<Target>>>> = Rc::default();
            let slot = Rc::clone(&got);
            store.request_grant_if(
                Target::live(1, "ch-1"),
                || true,
                move |grant| *slot.borrow_mut() = Some(grant.map(|g| g.target().clone())),
            );
            queue.pump();
            submit_pin(store);
            queue.pump();
            assert_eq!(*got.borrow(), Some(Some(Target::live(1, "ch-1"))));
            assert!(!store.is_open());
            assert_eq!(
                state.borrow().grants,
                0,
                "the caller applies it, not the store"
            );
            assert!(notices.0.borrow().is_empty());
        });
    }

    #[test]
    fn a_verified_pin_on_a_plain_prompt_applies_its_grant_then_continues() {
        with_grant_store(|store, queue, state, _| {
            state.borrow_mut().verify_ok = true;
            let ran = Rc::new(Cell::new(false));
            store.request(Target::live(1, "ch-1"), {
                let ran = Rc::clone(&ran);
                move || ran.set(true)
            });
            queue.pump();
            submit_pin(store);
            assert!(!ran.get(), "nothing runs before the reply");
            queue.pump();
            assert!(ran.get());
            assert!(!store.is_open());
            assert_eq!(state.borrow().grants, 1);
        });
    }

    #[test]
    fn a_grant_the_runtime_refuses_shows_its_error_and_keeps_the_prompt() {
        with_grant_store(|store, queue, state, _| {
            {
                let mut state = state.borrow_mut();
                state.verify_ok = true;
                state.grant_error = Some(Error::Storage);
            }
            store.request(Target::live(1, "ch-1"), || panic!("not granted"));
            queue.pump();
            submit_pin(store);
            queue.pump();
            assert!(store.is_open());
            assert!(!store.busy());
            assert_eq!(
                store.status_fact(),
                Some(StatusFact::Message(Error::Storage.to_string()))
            );
            assert_eq!(state.borrow().grants, 1);
        });
    }

    #[test]
    fn a_verified_pin_for_a_request_that_is_no_longer_wanted_closes_without_applying() {
        with_grant_store(|store, queue, state, notices| {
            state.borrow_mut().verify_ok = true;
            let current = Rc::new(Cell::new(true));
            let flag = Rc::clone(&current);
            let got = Rc::new(Cell::new(false));
            let slot = Rc::clone(&got);
            store.request_grant_if(
                Target::live(1, "ch-1"),
                move || flag.get(),
                move |_| slot.set(true),
            );
            queue.pump();
            submit_pin(store);
            current.set(false);
            queue.pump();
            assert!(!store.is_open());
            assert!(!got.get(), "the caller is not told");
            assert_eq!(state.borrow().grants, 0);
            assert!(notices.0.borrow().is_empty());
        });
    }

    #[test]
    fn a_committed_pin_shows_its_recovery_code_after_its_grant_is_applied() {
        with_grant_store(|store, queue, state, _| {
            state.borrow_mut().commit_code = Some("0123456789abcdef0123456789abcdef");
            store.show(Target::settings(), Phase::New, || {});
            enter(store, "2468");
            assert_eq!(store.phase(), Some(Phase::Confirm));
            enter(store, "2468");
            assert!(store.committing());
            queue.pump();
            assert_eq!(store.phase(), Some(Phase::RecoveryNotice));
            assert_eq!(store.recovery_code(), "0123456789abcdef0123456789abcdef");
            assert_eq!(state.borrow().grants, 1);
        });
    }

    #[test]
    fn a_pin_committed_while_the_window_was_hidden_waits_for_the_pin() {
        with_grant_store(|store, queue, state, _| {
            state.borrow_mut().commit_code = Some("0123456789abcdef0123456789abcdef");
            store.show(Target::settings(), Phase::New, || {});
            enter(store, "2468");
            enter(store, "2468");
            assert!(store.committing());
            store.hidden();
            queue.pump();
            assert_eq!(store.phase(), Some(Phase::Unlock));
            assert_eq!(store.recovery_code(), "", "private while hidden");
            assert_eq!(state.borrow().grants, 0, "no grant is applied for it");
            // Back on screen, the PIN is verified again and the code shows.
            state.borrow_mut().verify_ok = true;
            enter(store, "1234");
            queue.pump();
            assert_eq!(store.phase(), Some(Phase::RecoveryNotice));
            assert_eq!(store.recovery_code(), "0123456789abcdef0123456789abcdef");
            assert_eq!(state.borrow().grants, 1);
        });
    }

    #[test]
    fn a_code_committed_for_a_closed_window_shows_in_the_main_window_after_its_pin() {
        // The recovery code must not be lost with the window that asked for
        // the change: the main window holds it as a notice, behind the PIN.
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let notices = FakeNotices::default();
        let state = Rc::new(RefCell::new(FakeState {
            has_pin: true,
            check_error: Some(Error::Locked),
            commit_code: Some("0123456789abcdef0123456789abcdef"),
            ..Default::default()
        }));
        let make = || {
            ParentalStore::new(
                FakeParental(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                notices.clone(),
                FakeKeyboard::default(),
                ParentalHooks::default(),
            )
        };
        let (main_owner, main) = create_root(make);
        let (owner, store) = create_root(|| make().with_fallback(main));
        store.show(Target::settings(), Phase::New, || {});
        enter(store, "2468");
        enter(store, "2468");
        assert!(store.committing());
        owner.dispose();
        queue.pump();
        assert_eq!(
            main.phase(),
            Some(Phase::Unlock),
            "the main window holds the notice behind the PIN"
        );
        assert_eq!(
            main.recovery_code(),
            "",
            "private until the PIN is verified"
        );
        assert_eq!(state.borrow().grants, 0, "no grant is applied for it");
        state.borrow_mut().verify_ok = true;
        enter(main, "1234");
        queue.pump();
        assert_eq!(main.phase(), Some(Phase::RecoveryNotice));
        assert_eq!(main.recovery_code(), "0123456789abcdef0123456789abcdef");
        main_owner.dispose();
    }

    #[test]
    fn lock_now_retires_in_flight_grant_check() {
        with_grant_store(|store, queue, state, notices| {
            // Open the manage modal (0 blocks => index 0 is "Lock now").
            state.borrow_mut().check_error = None;
            store.manage();
            queue.pump();
            assert!(store.is_open());

            // Start an in-flight grant check that would succeed if not retired.
            let grant = request_grant(store, || true);
            assert_eq!(grant.get(), Reply::Pending);

            // Lock now must retire the in-flight check so its completion cannot grant.
            store.manage_pick(0);
            assert!(!store.is_open());
            queue.pump();
            assert_eq!(grant.get(), Reply::Cancelled);
            assert!(!store.is_open());
            assert_eq!(*notices.0.borrow(), vec![StoreNotice::ParentalLocked]);
        });
    }

    #[test]
    fn request_opens_unlock_prompt_and_abort_revokes_only_settings_when_applicable() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let notices = FakeNotices::default();
        let keyboard = FakeKeyboard::default();
        let state = Rc::new(RefCell::new(FakeState {
            has_pin: true,
            check_error: Some(Error::Locked),
            ..Default::default()
        }));
        let aborts = Rc::new(Cell::new(0usize));

        let (owner, store) = create_root(|| {
            ParentalStore::new(
                FakeParental(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                notices.clone(),
                keyboard.clone(),
                ParentalHooks {
                    on_abort: Some(Rc::new({
                        let aborts = Rc::clone(&aborts);
                        move || aborts.set(aborts.get() + 1)
                    })),
                    ..Default::default()
                },
            )
        });

        let ran = Rc::new(Cell::new(false));
        store.request(Target::live(1, "ch-1"), {
            let ran = Rc::clone(&ran);
            move || ran.set(true)
        });
        queue.pump();

        assert!(store.is_open());
        assert_eq!(store.heading(), Some(PromptHeading::Unlock));
        assert!(!ran.get());

        // Cancelling a content prompt must NOT revoke settings access.
        store.close();
        assert!(!store.is_open());
        assert_eq!(aborts.get(), 1);
        assert_eq!(state.borrow().settings_locks, 0);
        assert_eq!(keyboard.0.get(), 1);

        // Cancelling a blocked-content manager MUST revoke settings access.
        state.borrow_mut().check_error = None;
        store.manage();
        queue.pump();
        assert!(store.managing());
        store.close();
        assert_eq!(state.borrow().settings_locks, 1);

        owner.dispose();
        // Post-disposal calls are safe no-ops.
        store.close();
        store.key(iptv_nav::Action::Back);
        store.remote(iptv_nav::RemoteKey::Back);
        store.activate(0);
    }

    #[test]
    fn superseded_request_does_not_open_late_prompt() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let state = Rc::new(RefCell::new(FakeState {
            has_pin: true,
            check_error: Some(Error::Locked),
            ..Default::default()
        }));

        let (owner, store) = create_root(|| {
            ParentalStore::new(
                FakeParental(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                FakeNotices::default(),
                FakeKeyboard::default(),
                ParentalHooks::default(),
            )
        });

        let still_current = Rc::new(Cell::new(true));
        store.request_if(
            Target::live(1, "ch-old"),
            {
                let still_current = Rc::clone(&still_current);
                move || still_current.get()
            },
            || {},
        );
        // Supersede before the async check completes.
        still_current.set(false);
        queue.pump();
        assert!(!store.is_open());

        owner.dispose();
    }

    #[test]
    fn manage_projects_facts_and_lock_now_triggers_policy_hook() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let notices = FakeNotices::default();
        let state = Rc::new(RefCell::new(FakeState {
            has_pin: true,
            check_error: None,
            blocks: vec![Target::live(1, "ch-blocked")],
            ..Default::default()
        }));
        let enforced = Rc::new(Cell::new(0usize));

        let (owner, store) = create_root(|| {
            ParentalStore::new(
                FakeParental(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                notices.clone(),
                FakeKeyboard::default(),
                ParentalHooks {
                    on_policy_changed: Some(Rc::new({
                        let enforced = Rc::clone(&enforced);
                        move || enforced.set(enforced.get() + 1)
                    })),
                    ..Default::default()
                },
            )
        });

        store.manage();
        queue.pump();

        assert!(store.managing());
        assert_eq!(store.heading(), Some(PromptHeading::BlockedContent));
        assert_eq!(store.manage_count(), 2);
        assert_eq!(
            store.manage_row(0),
            ManageRowFact::Unblock {
                name: Some("name:ch-blocked".into())
            }
        );
        assert_eq!(store.manage_row(1), ManageRowFact::LockNow);

        // Pick "Lock now".
        store.manage_pick(1);
        assert!(!store.is_open());
        assert_eq!(state.borrow().locks, 1);
        assert_eq!(enforced.get(), 1);
        assert_eq!(*notices.0.borrow(), vec![StoreNotice::ParentalLocked]);

        owner.dispose();
    }
}
