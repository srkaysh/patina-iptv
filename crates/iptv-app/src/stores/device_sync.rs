//! Feature store for sharing this device's library with another one and
//! importing another's (`library_ui/device_sync.rs`).
//!
//! The user picks the direction before the screen opens, so it starts at
//! once: Share shows its code and is visible nearby, Import looks for a code
//! and for devices nearby. Nothing on either side needs a further press except
//! choosing a nearby device and approving it on the other side.
//!
//! A device without a camera shows a code and a number on Import, too. One that
//! has the library scans the code from its Share screen, or finds the device
//! there and takes its number; either way the library goes without a question.

use std::rc::Rc;

use iptv_core::capabilities::{FormFactor, Platform};
use iptv_nav::Action;
pub(crate) use iptv_runtime::model::{
    SyncCounts, SyncDevice, SyncFailure, SyncPhase, SyncScope, SyncStatus,
};
use nsh_core::prelude::*;

mod live;
use crate::host::qr_scan::{CameraKind, PhotoScan, ScannerEvent};
use crate::kit::i18n::tr;
use crate::stores::ports::BoxFuture;

/// What this device does with the other one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncRole {
    /// Hand this library to another device.
    Share,
    /// Bring another device's library here.
    Import,
}

/// What a share can leave out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncCategory {
    Playlists,
    Favorites,
    History,
    Guide,
    Profile,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Extras {
    guide: bool,
    profile: bool,
}

pub(crate) enum SetupTarget {
    Ticket(zeroize::Zeroizing<String>),
    Nearby {
        id: String,
        name: String,
        number: String,
    },
}

impl Extras {
    fn any(self) -> bool {
        self.guide || self.profile
    }
}

impl SyncCategory {
    pub(crate) const ALL: [Self; 5] = [
        Self::Playlists,
        Self::Favorites,
        Self::History,
        Self::Guide,
        Self::Profile,
    ];

    pub(crate) const VISIBLE: &'static [Self] = if crate::host::vpn::PROFILE_SHARING {
        &Self::ALL
    } else {
        &[Self::Playlists, Self::Favorites, Self::History, Self::Guide]
    };

    fn included(self, scope: SyncScope, extras: Extras) -> bool {
        match self {
            Self::Playlists => scope.playlists,
            Self::Favorites => scope.favorites_and_organization,
            Self::History => scope.watch_history,
            Self::Guide => extras.guide,
            Self::Profile => extras.profile,
        }
    }

    fn toggled(self, mut scope: SyncScope, extras: &mut Extras) -> SyncScope {
        let included = match self {
            Self::Playlists => &mut scope.playlists,
            Self::Favorites => &mut scope.favorites_and_organization,
            Self::History => &mut scope.watch_history,
            Self::Guide => &mut extras.guide,
            Self::Profile => &mut extras.profile,
        };
        *included = !*included;
        scope
    }
}

/// The camera, on Import and for scanning on Share.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SyncCamera {
    /// None, or none that can read a code.
    #[default]
    Unavailable,
    /// The viewfinder is on screen and reads codes by itself.
    Live,
    /// The viewfinder needs a permission the user has not given.
    Denied,
    /// Only the system's camera screen is available: it takes a photo.
    Photo,
}

/// What the screen shows besides its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncStage {
    /// Share: the code is on its way.
    Starting,
    Setup,
    /// Share: the code is on screen.
    Code,
    /// Share: a nearby device waits for the user's answer.
    Asked(u64),
    /// Share: the camera looks for the other device's code.
    Scan,
    /// Share: the user types the number the chosen device shows.
    Number,
    Sending,
    Shared,
    /// Import: camera or own code, nearby devices.
    Finder,
    Importing,
    Imported {
        /// The library's channels are still on their way.
        loading: bool,
    },
    Failed(SyncFailure),
}

/// The code this device shows, on either side.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum SyncCode {
    None,
    Preparing,
    Shown {
        /// The code, as SVG markup.
        qr_svg: String,
        /// The name nearby devices list this one under; empty when Share's is
        /// not listed anywhere.
        device_name: String,
        /// Import: what a device without a camera types, in two groups.
        number: Option<String>,
    },
}

/// What is known of the other device.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct SyncPeer {
    pub(crate) name: String,
    /// The number both screens show while the user decides, or as far as it is
    /// typed, in two groups.
    pub(crate) number: Option<String>,
    /// What was shared or imported.
    pub(crate) counts: SyncCounts,
}

/// Handing the code over as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendCode {
    /// Not on a TV: a remote has nowhere to take a text to or from.
    Unavailable,
    /// Through the system's share sheet.
    ShareSheet,
    Copy,
    Copied,
}

/// Feedback on a press that did not start anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncNotice {
    CopyFailed,
    WrongNumber,
    ClipboardEmpty,
    NoCodeInPhoto,
    CameraDenied,
    CameraFailed,
}

/// The focused control. A nearby device is named by its id, so the list
/// changing never moves the focus to another device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SyncFocus {
    Toggle(SyncCategory),
    Decline(u64),
    Approve(u64),
    /// Hand the code over as text.
    SendCode,
    /// Start this side again: a new code, or looking for a device.
    Again,
    Device(String),
    /// The number pad: a digit, or taking the last one back.
    Pad(Option<u8>),
    AllowCamera,
    /// Open the camera on the other device's code.
    ScanCode,
    PasteCode,
    /// Give up the import, or the camera or the number on Share.
    Cancel,
    Close,
}

type CancelSetup = Box<dyn FnOnce()>;

/// The runtime and host operations behind the screen.
pub(crate) trait DeviceSyncPort {
    fn current_status(&self) -> SyncStatus;
    fn set_scope(&self, scope: SyncScope);
    /// Shows this side's code: to get this library, or to bring one here.
    fn show_code(&self, role: SyncRole);
    fn answer(&self, id: u64, approve: bool);
    /// Looks for the devices `role` can deal with.
    fn find_devices(&self, role: SyncRole);
    /// Sends to the device showing `code` on Share, imports from it on Import.
    fn use_code(&self, role: SyncRole, code: &str);
    fn send_setup(&self, target: SetupTarget, extras: Extras) -> CancelSetup;
    /// Imports from a nearby device, or sends to the one that shows `number`.
    fn connect(&self, id: &str, number: Option<String>);
    /// Ends the running share or import.
    fn cancel(&self);
    /// Also ends the search for nearby devices.
    fn leave(&self);
    /// Whether codes can come and go as text here.
    fn has_text(&self) -> bool;
    fn camera(&self) -> BoxFuture<CameraKind>;
    fn take_photo(&self) -> BoxFuture<PhotoScan>;
    fn can_share_text(&self) -> BoxFuture<bool>;
    fn share_text(&self, text: String) -> BoxFuture<bool>;
    fn copy_text(&self, text: String) -> BoxFuture<bool>;
    fn copied_text(&self) -> BoxFuture<String>;
    fn spawn(&self, task: BoxFuture<()>);
}

pub(crate) struct LiveDeviceSyncPort {
    runtime: Rc<iptv_runtime::Runtime>,
}

impl LiveDeviceSyncPort {
    pub(crate) fn new(runtime: Rc<iptv_runtime::Runtime>) -> Self {
        Self { runtime }
    }
}

/// Reactive state of the Share and Import screens.
#[derive(Clone, Copy)]
pub(crate) struct DeviceSyncStore {
    owner: Owner,
    port: Stored<Rc<dyn DeviceSyncPort>>,
    role: Signal<Option<SyncRole>>,
    /// Counts openings: an answer to an earlier one is dropped.
    opening: Signal<u64>,
    /// A photo, paste or copy can outlive the choice within the same screen.
    choice: Signal<u64>,
    cancel_setup: Stored<Option<CancelSetup>>,
    scope: Signal<SyncScope>,
    extras: Signal<Extras>,
    phase: Signal<SyncPhase>,
    nearby: Signal<Vec<SyncDevice>>,
    searching: Signal<bool>,
    loading: Signal<bool>,
    camera: Signal<SyncCamera>,
    /// Share: the camera takes the place of the code.
    scanning: Signal<bool>,
    /// Share: the device whose number is typed, and its digits so far.
    pairing: Signal<Option<SyncDevice>>,
    typed: Signal<String>,
    /// Bumped to have the viewfinder ask for its permission again.
    camera_asks: Signal<u64>,
    has_text: Signal<bool>,
    can_share_text: Signal<bool>,
    copied: Signal<bool>,
    notice: Signal<Option<SyncNotice>>,
    focus: Signal<SyncFocus>,
    reveal: Signal<bool>,
}

impl DeviceSyncStore {
    pub(crate) fn new(port: Rc<dyn DeviceSyncPort>) -> Self {
        let initial = port.current_status();
        Self {
            owner: Owner::current(),
            port: stored(port),
            role: signal(None),
            opening: signal(0),
            choice: signal(0),
            cancel_setup: stored(None),
            scope: signal(initial.scope),
            extras: signal(Extras::default()),
            phase: signal(initial.phase),
            nearby: signal(initial.nearby),
            searching: signal(initial.searching),
            loading: signal(false),
            camera: signal(SyncCamera::Unavailable),
            scanning: signal(false),
            pairing: signal(None),
            typed: signal(String::new()),
            camera_asks: signal(0),
            has_text: signal(true),
            can_share_text: signal(false),
            copied: signal(false),
            notice: signal(None),
            focus: signal(SyncFocus::Close),
            reveal: signal(false),
        }
    }

    fn port(self) -> Rc<dyn DeviceSyncPort> {
        self.port.with(|p| Rc::clone(p))
    }

    // ---- What the view reads -------------------------------------------

    pub(crate) fn is_open(self) -> bool {
        self.owner.is_live() && self.role.with(Option::is_some)
    }

    /// The open screen's side; Share when none is open.
    pub(crate) fn role(self) -> SyncRole {
        self.role.get().unwrap_or(SyncRole::Share)
    }

    /// What a share can take along, and whether it does.
    pub(crate) fn categories(self) -> [(SyncCategory, bool); 5] {
        let scope = self.scope.get();
        SyncCategory::ALL.map(|category| (category, category.included(scope, self.extras.get())))
    }

    pub(crate) fn stage(self) -> SyncStage {
        let role = self.role();
        let loading = self.loading.get();
        let stage = self.phase.with(|phase| stage(role, phase, loading));
        if role == SyncRole::Import {
            return stage;
        }
        if self.extras.get().any() && matches!(stage, SyncStage::Starting | SyncStage::Code) {
            return if self.pairing.with(Option::is_some) {
                SyncStage::Number
            } else if self.scanning.get() {
                SyncStage::Scan
            } else {
                SyncStage::Setup
            };
        }
        match stage {
            // A wrong number is corrected where it was typed, and this side's
            // own code is not in use while the other's is entered.
            SyncStage::Starting
            | SyncStage::Code
            | SyncStage::Failed(SyncFailure::WrongNumber | SyncFailure::Expired)
                if self.pairing.with(Option::is_some) =>
            {
                SyncStage::Number
            }
            SyncStage::Starting | SyncStage::Code | SyncStage::Failed(SyncFailure::Expired)
                if self.scanning.get() =>
            {
                SyncStage::Scan
            }
            stage => stage,
        }
    }

    /// The code to show for the other device to scan.
    pub(crate) fn code(self) -> SyncCode {
        let shown = |ticket: &str, device_name: &str, number: Option<&str>| SyncCode::Shown {
            qr_svg: iptv_sync::qr::encode_qr_svg(ticket).unwrap_or_default(),
            device_name: device_name.to_owned(),
            number: number.map(grouped),
        };
        self.phase.with(|phase| match phase {
            SyncPhase::StartingShare | SyncPhase::StartingReceive => SyncCode::Preparing,
            SyncPhase::Sharing {
                ticket,
                device_name,
                ..
            } => shown(ticket, device_name.as_deref().unwrap_or_default(), None),
            SyncPhase::Receiving {
                ticket,
                device_name,
                number,
            } => shown(ticket, device_name, number.as_deref()),
            _ => SyncCode::None,
        })
    }

    /// The other device, once there is one.
    pub(crate) fn peer(self) -> SyncPeer {
        if self.stage() == SyncStage::Number {
            return SyncPeer {
                name: self
                    .pairing
                    .get()
                    .map_or_else(String::new, |d| d.device_name),
                number: Some(self.typed.with(|typed| grouped(&format!("{typed:–<6}")))),
                ..SyncPeer::default()
            };
        }
        self.phase.with(|phase| match phase {
            SyncPhase::Sharing {
                request: Some(request),
                ..
            } => SyncPeer {
                name: request.device_name.clone(),
                number: Some(grouped(&request.code)),
                ..SyncPeer::default()
            },
            SyncPhase::Importing { device_name, code } => SyncPeer {
                name: device_name.clone(),
                number: code.as_deref().map(grouped),
                ..SyncPeer::default()
            },
            SyncPhase::Sending { device_name } => SyncPeer {
                name: device_name.clone(),
                ..SyncPeer::default()
            },
            SyncPhase::Shared {
                device_name,
                counts,
            }
            | SyncPhase::Imported {
                device_name,
                counts,
            } => SyncPeer {
                name: device_name.clone(),
                counts: *counts,
                ..SyncPeer::default()
            },
            _ => SyncPeer::default(),
        })
    }

    /// The devices found; `None` where this one cannot look for any.
    pub(crate) fn nearby(self) -> Option<Vec<SyncDevice>> {
        self.searching.get().then(|| self.nearby.get())
    }

    pub(crate) fn camera(self) -> SyncCamera {
        self.camera.get()
    }

    pub(crate) fn camera_asks(self) -> u64 {
        self.camera_asks.get()
    }

    /// What handing the code over as text does.
    pub(crate) fn send_code_state(self) -> SendCode {
        if !self.has_text.get() {
            SendCode::Unavailable
        } else if self.can_share_text.get() {
            SendCode::ShareSheet
        } else if self.copied.get() {
            SendCode::Copied
        } else {
            SendCode::Copy
        }
    }

    pub(crate) fn notice(self) -> Option<SyncNotice> {
        self.notice.get()
    }

    pub(crate) fn focus(self) -> SyncFocus {
        self.focus.get()
    }

    pub(crate) fn reveal(self) -> bool {
        self.reveal.get()
    }

    // ---- Opening, closing, runtime and camera reports --------------------

    pub(crate) fn open_share(self) {
        self.open(SyncRole::Share);
    }

    pub(crate) fn open_import(self) {
        self.open(SyncRole::Import);
    }

    fn open(self, role: SyncRole) {
        if !self.owner.is_live() {
            return;
        }
        let opening = self.opening.get_untracked().wrapping_add(1);
        self.opening.set(opening);
        self.end_choice();
        self.loading.set(false);
        self.camera.set(SyncCamera::Unavailable);
        self.forget_entry();
        self.copied.set(false);
        self.notice.set(None);
        self.reveal.set(false);
        self.extras.set(Extras::default());
        self.role.set(Some(role));
        let port = self.port();
        self.has_text.set(port.has_text());
        match role {
            SyncRole::Share => {
                port.show_code(SyncRole::Share);
                self.later(self.opening, port.can_share_text(), move |can| {
                    self.can_share_text.set(can);
                });
            }
            SyncRole::Import => {
                // Nothing of an earlier session may still show.
                port.cancel();
            }
        }
        port.find_devices(role);
        self.later(self.opening, port.camera(), move |camera| {
            self.set_camera(match camera {
                CameraKind::None => SyncCamera::Unavailable,
                CameraKind::Viewfinder => SyncCamera::Live,
                CameraKind::Photo => SyncCamera::Photo,
            });
            self.rest_focus();
        });
        self.focus.set(self.resting_focus());
    }

    /// Without a camera, Import shows a code and Share goes back to its own.
    fn set_camera(self, camera: SyncCamera) {
        self.camera.set(camera);
        if camera != SyncCamera::Unavailable {
            return;
        }
        self.scanning.set(false);
        if untracked(|| self.stage()) == SyncStage::Finder {
            self.look_again();
        }
    }

    /// Import: ends what runs and waits for another device.
    fn look_again(self) {
        if self.camera.get_untracked() == SyncCamera::Unavailable {
            self.port().show_code(SyncRole::Import);
        } else {
            self.port().cancel();
        }
    }

    /// A code the camera read or the user pasted.
    fn use_code(self, code: &str) {
        if let Some(role) = self.role.get_untracked() {
            let extras = self.extras.get_untracked();
            if role == SyncRole::Share && extras.any() {
                self.send_setup(
                    SetupTarget::Ticket(zeroize::Zeroizing::new(code.to_owned())),
                    extras,
                );
            } else {
                self.port().use_code(role, code);
            }
        }
    }

    pub(crate) fn close(self) {
        if !self.owner.is_live() {
            return;
        }
        self.opening.update(|n| *n = n.wrapping_add(1));
        self.end_choice();
        self.role.set(None);
        self.port().leave();
    }

    /// Back: takes a digit back, gives up an import, the camera or the number,
    /// then closes.
    pub(crate) fn back(self) -> bool {
        if !self.is_open() {
            return false;
        }
        match untracked(|| self.stage()) {
            SyncStage::Number if self.typed.with_untracked(|typed| !typed.is_empty()) => {
                self.type_number(None);
            }
            SyncStage::Importing | SyncStage::Scan | SyncStage::Number => {
                self.press(&SyncFocus::Cancel)
            }
            _ => self.close(),
        }
        true
    }

    pub(crate) fn on_runtime_status(self, status: SyncStatus) {
        if !self.owner.is_live() {
            return;
        }
        if self.scope.get_untracked() != status.scope {
            self.scope.set(status.scope);
        }
        let mut changed = false;
        if self.phase.with_untracked(|phase| *phase != status.phase) {
            let before = untracked(|| self.stage());
            // A new ticket can replace an existing code without leaving
            // the Code stage. Likewise a new request must rest on Decline.
            let rotated = self.phase.with_untracked(|phase| {
                matches!((phase, &status.phase), (
                    SyncPhase::Sharing { ticket: old, .. },
                    SyncPhase::Sharing { ticket: new, .. }
                ) if old != new)
            });
            self.phase.set(status.phase);
            let now = untracked(|| self.stage());
            if now != before || rotated {
                self.end_choice();
                self.copied.set(false);
                self.notice.set(None);
                // A new offer leaves the controls, and the focus, in place.
                let chose = self
                    .focus
                    .with_untracked(|focus| *focus != SyncFocus::Close);
                changed = !(chose && offers(&before) && offers(&now));
            }
            match now {
                SyncStage::Shared => {
                    self.extras.set(Extras::default());
                    self.forget_entry();
                }
                // Not a wrong number: that stays in the entry.
                SyncStage::Failed(_) => {
                    self.pairing.set(None);
                    self.typed.set(String::new());
                }
                _ => {}
            }
            if self.phase.get_untracked() == SyncPhase::Failed(SyncFailure::WrongNumber) {
                self.typed.set(String::new());
                self.notice.set(Some(SyncNotice::WrongNumber));
            }
        }
        if self
            .nearby
            .with_untracked(|nearby| *nearby != status.nearby)
        {
            self.nearby.set(status.nearby);
        }
        if self.searching.get_untracked() != status.searching {
            self.searching.set(status.searching);
        }
        if changed {
            self.focus.set(self.resting_focus());
        } else {
            self.rest_focus();
        }
    }

    /// A first library is stored; the screen stays until it can be watched.
    pub(crate) fn wait_for_channels(self) {
        self.loading.set(true);
    }

    pub(crate) fn on_scanner(self, event: ScannerEvent) {
        let looking = matches!(
            untracked(|| self.stage()),
            SyncStage::Finder | SyncStage::Scan
        );
        if !self.owner.is_live() || !looking {
            return;
        }
        match event {
            ScannerEvent::Code(code) => {
                self.end_choice();
                self.use_code(&code);
            }
            ScannerEvent::Live => self.camera.set(SyncCamera::Live),
            ScannerEvent::Denied => self.camera.set(SyncCamera::Denied),
            ScannerEvent::Unavailable => self.set_camera(SyncCamera::Unavailable),
        }
        self.rest_focus();
    }

    fn end_choice(self) {
        if let Some(cancel) = self.cancel_setup.with(Option::take) {
            cancel();
        }
        self.choice.update(|n| *n = n.wrapping_add(1));
    }

    /// Camera and sharing capabilities belong to the screen opening. User
    /// actions expire sooner, even when the next choice uses the same control.
    fn later<T: 'static>(
        self,
        generation: Signal<u64>,
        work: BoxFuture<T>,
        done: impl FnOnce(T) + 'static,
    ) {
        let ticket = generation.get_untracked();
        self.port().spawn(Box::pin(async move {
            let current = || self.owner.is_live() && generation.get_untracked() == ticket;
            if !current() {
                return;
            }
            let output = work.await;
            if current() {
                done(output);
            }
        }));
    }

    // ---- Presses ---------------------------------------------------------

    pub(crate) fn press(self, target: &SyncFocus) {
        if !self.owner.is_live() || self.role.get_untracked().is_none() {
            return;
        }
        if let SyncFocus::Approve(id) | SyncFocus::Decline(id) = target
            && untracked(|| self.stage()) != SyncStage::Asked(*id)
        {
            return;
        }
        self.end_choice();
        self.notice.set(None);
        let port = self.port();
        match target {
            SyncFocus::Toggle(category) => {
                let mut extras = self.extras.get_untracked();
                let scope = category.toggled(self.scope.get_untracked(), &mut extras);
                self.extras.set(extras);
                // Ends the session, so the old code stops working at once.
                port.set_scope(scope);
                // Only an outgoing transfer to a receiving ticket may carry extras.
                if !extras.any() {
                    port.show_code(SyncRole::Share);
                }
                self.rest_focus();
            }
            SyncFocus::Decline(id) => port.answer(*id, false),
            SyncFocus::Approve(id) => port.answer(*id, true),
            SyncFocus::SendCode => self.send_code(),
            SyncFocus::Again => match self.role.get_untracked() {
                Some(SyncRole::Share) if self.extras.get_untracked().any() => port.cancel(),
                Some(SyncRole::Share) => port.show_code(SyncRole::Share),
                _ => self.look_again(),
            },
            // The system's camera screen needs no place on this one.
            SyncFocus::ScanCode if self.camera.get_untracked() == SyncCamera::Photo => {
                self.take_photo();
            }
            SyncFocus::ScanCode => {
                self.scanning.set(true);
                self.focus.set(self.resting_focus());
            }
            SyncFocus::Device(id) if self.role.get_untracked() == Some(SyncRole::Share) => {
                let device = self
                    .nearby
                    .with_untracked(|nearby| nearby.iter().find(|d| d.id == *id).cloned());
                self.typed.set(String::new());
                self.pairing.set(device);
                self.focus.set(self.resting_focus());
            }
            SyncFocus::Device(id) => port.connect(id, None),
            SyncFocus::Pad(digit) => self.type_number(*digit),
            SyncFocus::AllowCamera => self.camera_asks.update(|n| *n += 1),
            SyncFocus::PasteCode => self.later(self.choice, port.copied_text(), move |text| {
                if text.trim().is_empty() {
                    self.notice.set(Some(SyncNotice::ClipboardEmpty));
                } else {
                    self.use_code(&text);
                }
            }),
            SyncFocus::Cancel if self.role.get_untracked() == Some(SyncRole::Share) => {
                self.forget_entry();
                // A try with the number, or time, ended this side's own code.
                if matches!(self.phase.get_untracked(), SyncPhase::Failed(_)) {
                    if self.extras.get_untracked().any() {
                        port.cancel();
                    } else {
                        port.show_code(SyncRole::Share);
                    }
                }
                self.focus.set(self.resting_focus());
            }
            SyncFocus::Cancel => self.look_again(),
            SyncFocus::Close => self.close(),
        }
    }

    /// Adds a digit to the number or takes the last one back. The sixth sends.
    fn type_number(self, digit: Option<u8>) {
        if untracked(|| self.stage()) != SyncStage::Number {
            return;
        }
        self.notice.set(None);
        self.typed.update(|typed| match digit {
            Some(digit) if typed.len() < 6 => typed.push(char::from(b'0' + digit % 10)),
            Some(_) => {}
            None => drop(typed.pop()),
        });
        let number = self.typed.get_untracked();
        let Some(device) = self.pairing.get_untracked() else {
            return;
        };
        if digit.is_none() || number.len() < 6 {
            return;
        }
        // With a new number, the device has a new id, too. The name finds it
        // again; that it is the right one, the number shows.
        let id = self.nearby.with_untracked(|nearby| {
            let same = nearby.iter().find(|d| d.id == device.id);
            let renewed = || nearby.iter().find(|d| d.device_name == device.device_name);
            same.or_else(renewed).map(|d| d.id.clone())
        });
        let id = id.unwrap_or(device.id);
        let extras = self.extras.get_untracked();
        if extras.any() {
            self.send_setup(
                SetupTarget::Nearby {
                    id,
                    name: device.device_name,
                    number,
                },
                extras,
            );
        } else {
            self.port().connect(&id, Some(number));
        }
    }

    fn send_setup(self, target: SetupTarget, extras: Extras) {
        self.forget_entry();
        // The profile chooser must outlive the scanner or number pad we just closed.
        let cancel = self.owner.run(|| self.port().send_setup(target, extras));
        self.cancel_setup.with(|slot| *slot = Some(cancel));
    }

    fn take_photo(self) {
        self.later(
            self.choice,
            self.port().take_photo(),
            move |scan| match scan {
                PhotoScan::Code(code) => self.use_code(&code),
                PhotoScan::Canceled => {}
                PhotoScan::NoCode => self.notice.set(Some(SyncNotice::NoCodeInPhoto)),
                PhotoScan::Denied => self.notice.set(Some(SyncNotice::CameraDenied)),
                PhotoScan::Failed => self.notice.set(Some(SyncNotice::CameraFailed)),
            },
        );
    }

    /// Share: back from the other device's code or number to the own code.
    fn forget_entry(self) {
        self.scanning.set(false);
        self.pairing.set(None);
        self.typed.set(String::new());
    }

    fn send_code(self) {
        let ticket = self.phase.with_untracked(|phase| match phase {
            SyncPhase::Sharing { ticket, .. } => Some(ticket.clone()),
            _ => None,
        });
        let Some(ticket) = ticket else {
            return;
        };
        let port = self.port();
        if self.can_share_text.get_untracked() {
            self.later(self.choice, port.share_text(ticket), |_| {});
        } else {
            self.later(self.choice, port.copy_text(ticket), move |copied| {
                self.copied.set(copied);
                self.notice.set((!copied).then_some(SyncNotice::CopyFailed));
            });
        }
    }

    // ---- Keys ------------------------------------------------------------

    /// The controls on screen, in reading order.
    fn order(self) -> Vec<SyncFocus> {
        let toggles = SyncCategory::VISIBLE.iter().copied().map(SyncFocus::Toggle);
        let text = self.has_text.get_untracked();
        let can_scan = self.camera.get_untracked() != SyncCamera::Unavailable;
        let mut order = Vec::new();
        // Only the devices the screen draws: none once the search is over.
        let devices = untracked(|| self.nearby())
            .unwrap_or_default()
            .into_iter()
            .map(|device| SyncFocus::Device(device.id))
            .collect::<Vec<_>>();
        match untracked(|| self.stage()) {
            SyncStage::Starting => {
                order.extend(devices);
                order.extend(toggles);
            }
            SyncStage::Number => {
                order.extend((1..=9).map(|digit| SyncFocus::Pad(Some(digit))));
                order.extend([
                    SyncFocus::Pad(None),
                    SyncFocus::Pad(Some(0)),
                    SyncFocus::Cancel,
                ]);
                return order;
            }
            SyncStage::Setup => {
                order.extend(devices);
                order.extend(toggles);
                order.extend(can_scan.then_some(SyncFocus::ScanCode));
                order.extend(text.then_some(SyncFocus::PasteCode));
            }
            SyncStage::Code => {
                order.extend(devices);
                order.extend(toggles);
                order.extend(can_scan.then_some(SyncFocus::ScanCode));
                order.extend(text.then_some(SyncFocus::SendCode));
            }
            SyncStage::Scan => {
                order.extend(toggles);
                if self.camera.get_untracked() == SyncCamera::Denied {
                    order.push(SyncFocus::AllowCamera);
                }
                order.push(SyncFocus::Cancel);
            }
            SyncStage::Asked(id) => return vec![SyncFocus::Decline(id), SyncFocus::Approve(id)],
            SyncStage::Importing => return vec![SyncFocus::Cancel],
            SyncStage::Finder => {
                order.extend(devices);
                match self.camera.get_untracked() {
                    SyncCamera::Denied => order.push(SyncFocus::AllowCamera),
                    SyncCamera::Photo => order.push(SyncFocus::ScanCode),
                    SyncCamera::Live | SyncCamera::Unavailable => {}
                }
                order.extend(text.then_some(SyncFocus::PasteCode));
            }
            SyncStage::Shared => order.push(SyncFocus::Again),
            SyncStage::Failed(_) => {
                if self.role.get_untracked() == Some(SyncRole::Share) {
                    order.extend(toggles);
                }
                order.push(SyncFocus::Again);
            }
            SyncStage::Sending | SyncStage::Imported { .. } => {}
        }
        order.push(SyncFocus::Close);
        order
    }

    /// Where the focus goes when the stage changes: the likely next press,
    /// but never onto Approve, which a press meant for another control would
    /// trigger.
    fn resting_focus(self) -> SyncFocus {
        match untracked(|| self.stage()) {
            SyncStage::Asked(id) => SyncFocus::Decline(id),
            SyncStage::Importing => SyncFocus::Cancel,
            SyncStage::Setup | SyncStage::Failed(SyncFailure::EmptyScope) => {
                SyncFocus::Toggle(SyncCategory::Playlists)
            }
            SyncStage::Failed(_) => SyncFocus::Again,
            SyncStage::Finder => self.order().remove(0),
            SyncStage::Scan if self.camera.get_untracked() == SyncCamera::Denied => {
                SyncFocus::AllowCamera
            }
            SyncStage::Scan => SyncFocus::Cancel,
            SyncStage::Number => SyncFocus::Pad(Some(1)),
            SyncStage::Starting
            | SyncStage::Code
            | SyncStage::Sending
            | SyncStage::Shared
            | SyncStage::Imported { .. } => SyncFocus::Close,
        }
    }

    /// Moves the focus only when its control is gone, or when it waits on a
    /// fallback and the first device turned up.
    fn rest_focus(self) {
        let order = self.order();
        let waits = !self.reveal.get_untracked()
            && untracked(|| self.stage()) == SyncStage::Finder
            && self
                .focus
                .with_untracked(|focus| !matches!(focus, SyncFocus::Device(_)));
        if waits || !self.focus.with_untracked(|focus| order.contains(focus)) {
            self.focus.set(self.resting_focus());
        }
    }

    pub(crate) fn key(self, action: Action) {
        if !self.is_open() {
            return;
        }
        let pad = untracked(|| self.stage()) == SyncStage::Number;
        match action {
            Action::Digit(digit) => self.type_number(Some(digit)),
            Action::MoveUp if pad => self.step(-3),
            Action::MoveDown if pad => self.step(3),
            Action::MoveUp | Action::MoveLeft => self.step(-1),
            Action::MoveDown | Action::MoveRight => self.step(1),
            Action::Select => {
                let target = self.focus.get_untracked();
                self.press(&target);
            }
            Action::Back => {
                self.back();
            }
            _ => {}
        }
    }

    fn step(self, by: isize) {
        // A key already moved on from the resting place the user never saw.
        self.reveal.set(true);
        let order = self.order();
        let at = self
            .focus
            .with_untracked(|focus| order.iter().position(|f| f == focus))
            .unwrap_or(0);
        let next = match at.checked_add_signed(by) {
            Some(next) if next < order.len() => next,
            // Off the number pad's edge, the focus stays in its column.
            _ if by.abs() > 1 => at,
            next => next.map_or(0, |_| order.len() - 1),
        };
        self.focus.set(order[next].clone());
    }
}

fn stage(role: SyncRole, phase: &SyncPhase, loading: bool) -> SyncStage {
    match phase {
        SyncPhase::Failed(reason) => SyncStage::Failed(*reason),
        SyncPhase::Idle => match role {
            SyncRole::Share => SyncStage::Starting,
            SyncRole::Import => SyncStage::Finder,
        },
        SyncPhase::StartingShare => SyncStage::Starting,
        SyncPhase::StartingReceive | SyncPhase::Receiving { .. } => SyncStage::Finder,
        SyncPhase::Sharing { request: None, .. } => SyncStage::Code,
        SyncPhase::Sharing {
            request: Some(request),
            ..
        } => SyncStage::Asked(request.id),
        SyncPhase::Sending { .. } => SyncStage::Sending,
        SyncPhase::Shared { .. } => SyncStage::Shared,
        SyncPhase::Importing { .. } => SyncStage::Importing,
        SyncPhase::Imported { .. } => SyncStage::Imported { loading },
    }
}

/// Whether Share makes or shows its own code, or has nothing to offer.
fn offers(stage: &SyncStage) -> bool {
    matches!(
        stage,
        SyncStage::Starting | SyncStage::Code | SyncStage::Failed(SyncFailure::EmptyScope)
    )
}

/// `482913` as `482 913`.
fn grouped(code: &str) -> String {
    let (first, rest): (Vec<_>, Vec<_>) = code.chars().enumerate().partition(|(at, _)| *at < 3);
    let text = |part: Vec<(usize, char)>| part.into_iter().map(|(_, c)| c).collect::<String>();
    format!("{} {}", text(first), text(rest))
}

/// What the other device calls this one: the name its user gave it, else what
/// kind of device it is.
fn device_name() -> String {
    if let Some(name) = crate::wiring::device::name().or_else(crate::host::device_name) {
        return name;
    }
    let form_factor = crate::wiring::device::host().form_factor;
    let label = match (crate::host::PLATFORM, form_factor) {
        (Platform::Android, FormFactor::Tv) => tr("Android TV"),
        (Platform::Android, FormFactor::Tablet) => tr("Android tablet"),
        (Platform::Android, FormFactor::Phone) => tr("Android phone"),
        (Platform::Android, _) => tr("Android device"),
        (Platform::Ipad, _) => tr("iPad"),
        (Platform::Macos, _) => tr("Mac"),
        (Platform::Windows, _) => tr("Windows PC"),
        (Platform::Linux, _) => tr("Linux PC"),
        (Platform::Unknown, _) => tr("Patina device"),
    };
    label.to_owned()
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::task::{Context, Waker};

    use iptv_runtime::model::SyncRequest;
    use nsh_core::element::create_root;

    use super::*;

    struct FakePort {
        setup_owner: Cell<Option<Owner>>,
        canceled: Rc<Cell<bool>>,
        calls: RefCell<Vec<String>>,
        camera: Cell<CameraKind>,
        photo: RefCell<PhotoScan>,
        photo_ready: RefCell<Option<futures_channel::oneshot::Receiver<()>>>,
        copied: RefCell<String>,
        can_copy: Cell<bool>,
        share_sheet: Cell<bool>,
        tv: Cell<bool>,
        tasks: RefCell<Vec<BoxFuture<()>>>,
    }

    impl Default for FakePort {
        fn default() -> Self {
            Self {
                setup_owner: Cell::new(None),
                canceled: Rc::default(),
                calls: RefCell::default(),
                camera: Cell::new(CameraKind::None),
                tv: Cell::new(false),
                photo: RefCell::new(PhotoScan::Canceled),
                photo_ready: RefCell::default(),
                copied: RefCell::default(),
                can_copy: Cell::new(true),
                share_sheet: Cell::new(false),
                tasks: RefCell::default(),
            }
        }
    }

    impl FakePort {
        fn note(&self, call: impl Into<String>) {
            self.calls.borrow_mut().push(call.into());
        }

        /// The calls since the last time.
        fn calls(&self) -> Vec<String> {
            self.calls.take()
        }

        fn run_tasks(&self) {
            let mut cx = Context::from_waker(Waker::noop());
            for mut task in self.tasks.take() {
                assert!(task.as_mut().poll(&mut cx).is_ready());
            }
        }
    }

    impl DeviceSyncPort for FakePort {
        fn current_status(&self) -> SyncStatus {
            SyncStatus::default()
        }
        fn set_scope(&self, scope: SyncScope) {
            self.note(format!(
                "scope {} {} {}",
                scope.playlists, scope.favorites_and_organization, scope.watch_history
            ));
        }
        fn show_code(&self, role: SyncRole) {
            self.note(match role {
                SyncRole::Share => "share",
                SyncRole::Import => "receive",
            });
        }
        fn answer(&self, id: u64, approve: bool) {
            self.note(format!("answer {id} {approve}"));
        }
        fn find_devices(&self, _role: SyncRole) {
            self.note("find");
        }
        fn send_setup(&self, _target: SetupTarget, extras: Extras) -> CancelSetup {
            self.setup_owner.set(Some(Owner::current()));
            self.note(format!("setup {} {}", extras.guide, extras.profile));
            let canceled = Rc::clone(&self.canceled);
            canceled.set(false);
            Box::new(move || canceled.set(true))
        }
        fn use_code(&self, role: SyncRole, code: &str) {
            let sent = if role == SyncRole::Share {
                "send to "
            } else {
                ""
            };
            self.note(format!("{sent}code {code}"));
        }
        fn connect(&self, id: &str, number: Option<String>) {
            let number = number.map(|n| format!(" {n}")).unwrap_or_default();
            self.note(format!("device {id}{number}"));
        }
        fn cancel(&self) {
            self.note("cancel");
        }
        fn leave(&self) {
            self.note("leave");
        }
        fn has_text(&self) -> bool {
            !self.tv.get()
        }
        fn camera(&self) -> BoxFuture<CameraKind> {
            let camera = self.camera.get();
            Box::pin(async move { camera })
        }
        fn take_photo(&self) -> BoxFuture<PhotoScan> {
            let photo = self.photo.borrow().clone();
            let ready = self.photo_ready.take();
            Box::pin(async move {
                if let Some(ready) = ready {
                    ready.await.unwrap();
                }
                photo
            })
        }
        fn can_share_text(&self) -> BoxFuture<bool> {
            let can = self.share_sheet.get();
            Box::pin(async move { can })
        }
        fn share_text(&self, text: String) -> BoxFuture<bool> {
            self.note(format!("sheet {text}"));
            Box::pin(async { true })
        }
        fn copy_text(&self, text: String) -> BoxFuture<bool> {
            self.note(format!("copy {text}"));
            let can = self.can_copy.get();
            Box::pin(async move { can })
        }
        fn copied_text(&self) -> BoxFuture<String> {
            let text = self.copied.borrow().clone();
            Box::pin(async move { text })
        }
        fn spawn(&self, task: BoxFuture<()>) {
            self.tasks.borrow_mut().push(task);
        }
    }

    fn with_store(camera: CameraKind, test: impl FnOnce(DeviceSyncStore, &FakePort)) {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            port.camera.set(camera);
            test(DeviceSyncStore::new(port.clone()), &port);
        });
        owner.dispose();
    }

    fn report(store: DeviceSyncStore, phase: SyncPhase) {
        store.on_runtime_status(SyncStatus {
            phase,
            ..SyncStatus::default()
        });
    }

    fn sharing(request: Option<(u64, &str)>) -> SyncPhase {
        SyncPhase::Sharing {
            ticket: "PATINA-SYNC:2:ABC".to_owned(),
            device_name: Some("Study PC".to_owned()),
            request: request.map(|(id, name)| SyncRequest {
                id,
                device_name: name.to_owned(),
                code: "482913".to_owned(),
            }),
        }
    }

    fn found(ids: &[&str]) -> SyncStatus {
        let nearby = ids.iter().map(|id| SyncDevice {
            id: (*id).to_owned(),
            device_name: format!("Device {id}"),
        });
        SyncStatus {
            nearby: nearby.collect(),
            searching: true,
            ..SyncStatus::default()
        }
    }

    #[test]
    fn opening_share_shows_the_code_without_another_press() {
        with_store(CameraKind::None, |store, port| {
            store.open_share();
            assert_eq!(port.calls(), ["share", "find"]);
            assert_eq!(store.stage(), SyncStage::Starting);
            report(store, sharing(None));
            assert_eq!(store.stage(), SyncStage::Code);
            let SyncCode::Shown {
                qr_svg,
                device_name,
                number,
            } = store.code()
            else {
                panic!("the code is on screen")
            };
            assert!(qr_svg.starts_with("<svg"));
            assert_eq!(device_name, "Study PC");
            assert_eq!(number, None);
            store.close();
            assert_eq!(port.calls(), ["leave"]);
        });
    }

    #[test]
    fn a_code_the_camera_sees_imports_without_another_press() {
        with_store(CameraKind::Viewfinder, |store, port| {
            store.open_import();
            port.run_tasks();
            assert_eq!(store.camera(), SyncCamera::Live);
            assert_eq!(port.calls(), ["cancel", "find"]);
            store.on_scanner(ScannerEvent::Code("seen".to_owned()));
            assert_eq!(port.calls(), ["code seen"]);
            // A late frame must not start a second import.
            report(
                store,
                SyncPhase::Importing {
                    device_name: "Study PC".to_owned(),
                    code: None,
                },
            );
            store.on_scanner(ScannerEvent::Code("seen".to_owned()));
            assert!(port.calls().is_empty());
        });
    }

    #[test]
    fn setup_is_opt_in_and_resets_when_share_reopens() {
        with_store(CameraKind::Viewfinder, |store, port| {
            store.open_share();
            port.run_tasks();
            report(store, sharing(None));
            assert!(!store.extras.get().any());
            port.calls();
            store.press(&SyncFocus::Toggle(SyncCategory::Profile));
            store.press(&SyncFocus::Toggle(SyncCategory::Guide));
            assert_eq!(store.stage(), SyncStage::Setup);
            assert!(!port.calls().contains(&"share".to_owned()));
            store.press(&SyncFocus::ScanCode);
            let (scanner, ()) = create_root(|| {
                store.on_scanner(ScannerEvent::Code("synthetic".to_owned()));
            });
            scanner.dispose();
            assert!(port.setup_owner.take().unwrap().is_live());
            store.on_scanner(ScannerEvent::Code("late".to_owned()));
            assert_eq!(port.calls(), ["setup true true"]);
            assert!(!port.canceled.get());
            store.close();
            assert!(port.canceled.get());
            store.open_share();
            assert!(!store.extras.get().any());
            store.on_runtime_status(found(&["a"]));
            store.press(&SyncFocus::Toggle(SyncCategory::Guide));
            store.press(&SyncFocus::Device("a".to_owned()));
            assert_eq!(store.stage(), SyncStage::Number);
            port.calls();
            let (pad, ()) = create_root(|| {
                for digit in [4, 8, 2, 9, 1, 3] {
                    store.key(Action::Digit(digit));
                }
            });
            pad.dispose();
            assert!(port.setup_owner.take().unwrap().is_live());
            assert_eq!(port.calls(), ["setup true false"]);
            assert!(!port.canceled.get());
            store.press(&SyncFocus::Toggle(SyncCategory::Guide));
            assert!(port.canceled.get());
        });
    }

    #[test]
    fn scanning_on_share_sends_without_another_press_and_back_shows_the_code() {
        with_store(CameraKind::Viewfinder, |store, port| {
            store.open_share();
            port.run_tasks();
            report(store, sharing(None));
            store.on_scanner(ScannerEvent::Code("early".to_owned()));
            assert_eq!(port.calls(), ["share", "find"], "no camera on screen yet");
            store.press(&SyncFocus::ScanCode);
            assert_eq!(store.stage(), SyncStage::Scan);
            store.back();
            assert_eq!(store.stage(), SyncStage::Code);
            store.press(&SyncFocus::ScanCode);
            store.on_scanner(ScannerEvent::Code("tv".to_owned()));
            assert_eq!(port.calls(), ["send to code tv"]);
            report(store, sharing(Some((2, "Kitchen"))));
            assert_eq!(store.stage(), SyncStage::Asked(2), "a request comes first");
        });
    }

    #[test]
    fn without_a_camera_import_shows_a_code_and_does_again_after_giving_up() {
        with_store(CameraKind::None, |store, port| {
            store.open_import();
            port.run_tasks();
            assert_eq!(port.calls(), ["cancel", "find", "receive"]);
            let ticket = "PATINA-SYNC:2:ABC".to_owned();
            report(
                store,
                SyncPhase::Receiving {
                    ticket,
                    device_name: "Bedroom TV".to_owned(),
                    number: Some("482913".to_owned()),
                },
            );
            assert_eq!(store.stage(), SyncStage::Finder);
            assert!(matches!(
                store.code(),
                SyncCode::Shown { number: Some(number), .. } if number == "482 913"
            ));
            report(
                store,
                SyncPhase::Importing {
                    device_name: "Phone".to_owned(),
                    code: None,
                },
            );
            store.back();
            assert_eq!(port.calls(), ["receive"]);
        });
    }

    /// The screen draws no device once the search for them is over, so the
    /// remote must not rest on one or walk onto it.
    #[test]
    fn devices_listed_after_the_search_ends_leave_the_focus_order() {
        with_store(CameraKind::None, |store, port| {
            let over = |phase| SyncStatus {
                phase,
                searching: false,
                ..found(&["study"])
            };
            let study = SyncFocus::Device("study".to_owned());

            store.open_share();
            report(store, sharing(None));
            store.on_runtime_status(over(sharing(None)));
            assert!(store.nearby().is_none(), "the screen draws no device");
            assert!(!store.order().contains(&study));

            // The focused device goes: the focus falls back to a drawn control.
            store.open_import();
            store.on_runtime_status(found(&["study"]));
            assert_eq!(store.focus(), study);
            port.calls();
            store.on_runtime_status(over(SyncPhase::default()));
            assert_eq!(store.focus(), SyncFocus::PasteCode);
            assert!(!store.order().contains(&study));
            store.key(Action::Select);
            assert!(!port.calls().contains(&"device study".to_owned()));
        });
    }

    #[test]
    fn choosing_what_to_include_keeps_the_focus_there() {
        with_store(CameraKind::None, |store, _| {
            store.open_share();
            report(store, sharing(None));
            let history = SyncFocus::Toggle(SyncCategory::History);
            while store.focus() != history {
                store.key(Action::MoveUp);
            }
            store.key(Action::Select);
            for phase in [SyncPhase::Idle, SyncPhase::StartingShare, sharing(None)] {
                report(store, phase);
                assert_eq!(store.focus(), history);
            }
        });
    }

    #[test]
    fn the_sixth_digit_of_a_waiting_devices_number_sends() {
        with_store(CameraKind::None, |store, port| {
            let waiting = |id: &str, phase| SyncStatus {
                phase,
                ..found(&[id])
            };
            store.open_share();
            store.on_runtime_status(waiting("a", sharing(None)));
            port.calls();
            store.press(&SyncFocus::Device("a".to_owned()));
            assert_eq!(store.stage(), SyncStage::Number);
            assert_eq!(store.peer().name, "Device a");
            for digit in [4, 8, 2, 9, 1] {
                store.key(Action::Digit(digit));
            }
            store.back();
            assert_eq!(store.peer().number.as_deref(), Some("482 9––"));
            store.key(Action::Digit(1));
            assert!(port.calls().is_empty(), "not before the sixth");
            store.key(Action::Digit(3));
            assert_eq!(port.calls(), ["device a 482913"]);

            let wrong = SyncPhase::Failed(SyncFailure::WrongNumber);
            store.on_runtime_status(waiting("a", wrong));
            assert_eq!(store.stage(), SyncStage::Number, "typed again right here");
            assert_eq!(store.notice(), Some(SyncNotice::WrongNumber));
            assert_eq!(store.peer().number.as_deref(), Some("––– –––"));

            // On the pad: 1, down to 4, down to 7, down to Delete, right to 0.
            for action in [Action::MoveDown; 3] {
                store.key(action);
            }
            store.key(Action::MoveDown);
            assert_eq!(store.focus(), SyncFocus::Pad(None));
            store.key(Action::MoveRight);
            store.key(Action::Select);
            assert_eq!(store.peer().number.as_deref(), Some("0–– –––"));
            store.back();
            store.back();
            assert_eq!(port.calls(), ["share"], "its own code is back");

            // Its own code running out does not interrupt the typing.
            store.on_runtime_status(waiting("a", sharing(None)));
            store.press(&SyncFocus::Device("a".to_owned()));
            store.key(Action::Digit(4));
            store.on_runtime_status(waiting("a", SyncPhase::Failed(SyncFailure::Expired)));
            assert_eq!(store.peer().number.as_deref(), Some("4–– –––"));

            // A device that is gone is not asked for its number again.
            let gone = SyncPhase::Failed(SyncFailure::Unreachable);
            store.on_runtime_status(waiting("a", SyncPhase::Idle));
            store.on_runtime_status(waiting(
                "a",
                SyncPhase::Sending {
                    device_name: "Device a".to_owned(),
                },
            ));
            store.on_runtime_status(waiting("a", gone));
            store.on_runtime_status(waiting("a", sharing(None)));
            assert_eq!(store.stage(), SyncStage::Code);

            // Sharing with one more device starts over.
            let shared = SyncPhase::Shared {
                device_name: "Device a".to_owned(),
                counts: SyncCounts::default(),
            };
            store.on_runtime_status(waiting("a", shared));
            store.press(&SyncFocus::Again);
            store.on_runtime_status(waiting("a", sharing(None)));
            assert_eq!(store.stage(), SyncStage::Code);
        });
    }

    #[test]
    fn a_tv_has_no_text_codes_and_rests_on_the_first_device() {
        with_store(CameraKind::None, |store, port| {
            port.tv.set(true);
            store.open_share();
            report(store, sharing(None));
            assert_eq!(store.send_code_state(), SendCode::Unavailable);
            assert!(!store.order().contains(&SyncFocus::SendCode));
            report(store, SyncPhase::Idle);
            store.open_import();
            assert_eq!(store.order(), [SyncFocus::Close]);
            store.on_runtime_status(found(&["a"]));
            assert_eq!(store.focus(), SyncFocus::Device("a".to_owned()));
        });
    }

    #[test]
    fn a_photo_of_the_code_imports_too_or_says_why_not() {
        with_store(CameraKind::Photo, |store, port| {
            store.open_import();
            port.run_tasks();
            port.calls();
            *port.photo.borrow_mut() = PhotoScan::NoCode;
            store.press(&SyncFocus::ScanCode);
            port.run_tasks();
            assert_eq!(store.notice(), Some(SyncNotice::NoCodeInPhoto));
            *port.photo.borrow_mut() = PhotoScan::Code("photographed".to_owned());
            store.press(&SyncFocus::ScanCode);
            assert_eq!(store.notice(), None);
            port.run_tasks();
            assert_eq!(port.calls(), ["code photographed"]);
        });
    }

    #[test]
    fn a_refused_camera_offers_to_ask_again_and_one_that_is_missing_does_not() {
        with_store(CameraKind::Viewfinder, |store, port| {
            store.open_import();
            port.run_tasks();
            store.on_scanner(ScannerEvent::Denied);
            assert_eq!(store.focus(), SyncFocus::AllowCamera);
            store.key(Action::Select);
            assert_eq!(store.camera_asks(), 1);
            store.on_scanner(ScannerEvent::Unavailable);
            assert_eq!(store.camera(), SyncCamera::Unavailable);
            assert_eq!(store.focus(), SyncFocus::PasteCode);
        });
    }

    #[test]
    fn the_remote_rests_on_the_first_device_and_stays_on_the_one_chosen() {
        with_store(CameraKind::None, |store, port| {
            store.open_import();
            assert_eq!(store.focus(), SyncFocus::PasteCode);
            store.on_runtime_status(found(&["a"]));
            assert_eq!(store.focus(), SyncFocus::Device("a".to_owned()));
            store.on_runtime_status(found(&["0", "a"]));
            assert_eq!(store.focus(), SyncFocus::Device("a".to_owned()));
            port.calls();
            store.key(Action::Select);
            assert_eq!(port.calls(), ["device a"]);
            // Gone: the press that follows must not reach its neighbor unseen.
            store.on_runtime_status(found(&["0"]));
            assert_eq!(store.focus(), SyncFocus::Device("0".to_owned()));
        });
    }

    #[test]
    fn a_request_shows_the_number_and_never_rests_on_approve() {
        with_store(CameraKind::None, |store, port| {
            store.open_share();
            report(store, sharing(None));
            report(store, sharing(Some((1, "Living Room"))));
            assert_eq!(store.stage(), SyncStage::Asked(1));
            let peer = store.peer();
            assert_eq!(peer.number.as_deref(), Some("482 913"));
            assert_eq!(peer.name, "Living Room");
            assert_eq!(store.focus(), SyncFocus::Decline(1));
            port.calls();
            store.key(Action::MoveRight);
            store.key(Action::Select);
            assert_eq!(port.calls(), ["answer 1 true"]);
            report(store, sharing(None));
            report(store, sharing(Some((2, "Kitchen"))));
            assert_eq!(store.focus(), SyncFocus::Decline(2), "asked anew");
        });
    }

    #[test]
    fn leaving_something_out_replaces_the_code() {
        with_store(CameraKind::None, |store, port| {
            store.open_share();
            port.calls();
            store.press(&SyncFocus::Toggle(SyncCategory::History));
            assert_eq!(port.calls(), ["scope true true false", "share"]);
            report(store, SyncPhase::Failed(SyncFailure::EmptyScope));
            assert_eq!(store.focus(), SyncFocus::Toggle(SyncCategory::Playlists));
        });
    }

    #[test]
    fn the_code_goes_out_through_the_share_sheet_or_the_clipboard() {
        with_store(CameraKind::None, |store, port| {
            port.share_sheet.set(true);
            store.open_share();
            port.run_tasks();
            report(store, sharing(None));
            port.calls();
            store.press(&SyncFocus::SendCode);
            port.run_tasks();
            assert_eq!(port.calls(), ["sheet PATINA-SYNC:2:ABC"]);

            port.share_sheet.set(false);
            store.open_share();
            port.run_tasks();
            port.calls();
            store.press(&SyncFocus::SendCode);
            port.run_tasks();
            assert_eq!(port.calls(), ["copy PATINA-SYNC:2:ABC"]);
            assert_eq!(store.send_code_state(), SendCode::Copied);
            port.can_copy.set(false);
            store.press(&SyncFocus::SendCode);
            port.run_tasks();
            assert_eq!(store.send_code_state(), SendCode::Copy);
            assert_eq!(store.notice(), Some(SyncNotice::CopyFailed));
        });
    }

    #[test]
    fn a_pasted_code_imports_and_an_empty_clipboard_says_so() {
        with_store(CameraKind::None, |store, port| {
            store.open_import();
            port.run_tasks();
            port.calls();
            store.press(&SyncFocus::PasteCode);
            port.run_tasks();
            assert_eq!(store.notice(), Some(SyncNotice::ClipboardEmpty));
            *port.copied.borrow_mut() = "pasted".to_owned();
            store.press(&SyncFocus::PasteCode);
            port.run_tasks();
            assert_eq!(port.calls(), ["code pasted"]);
        });
    }

    #[test]
    fn a_pending_photo_cannot_restart_an_import_after_back() {
        with_store(CameraKind::Photo, |store, port| {
            store.open_import();
            port.run_tasks();
            let (release, ready) = futures_channel::oneshot::channel();
            *port.photo_ready.borrow_mut() = Some(ready);
            *port.photo.borrow_mut() = PhotoScan::Code("late".to_owned());
            store.press(&SyncFocus::ScanCode);
            let mut task = port.tasks.borrow_mut().pop().unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            report(
                store,
                SyncPhase::Importing {
                    device_name: "Study PC".to_owned(),
                    code: None,
                },
            );
            port.calls();
            assert!(store.back());
            report(store, SyncPhase::Idle);
            assert_eq!(store.stage(), SyncStage::Finder);
            release.send(()).unwrap();
            assert!(task.as_mut().poll(&mut cx).is_ready());
            assert_eq!(port.calls(), ["cancel"]);
        });
    }

    #[test]
    fn choosing_a_device_supersedes_a_paste_but_discovery_alone_does_not() {
        with_store(CameraKind::Viewfinder, |store, port| {
            store.open_import();
            port.run_tasks();
            port.calls();
            *port.copied.borrow_mut() = "first".to_owned();
            store.press(&SyncFocus::PasteCode);
            store.on_runtime_status(found(&["a"]));
            store.press(&SyncFocus::Device("a".to_owned()));
            port.run_tasks();
            assert_eq!(port.calls(), ["device a"]);

            *port.copied.borrow_mut() = "second".to_owned();
            store.press(&SyncFocus::PasteCode);
            store.on_runtime_status(found(&["a", "b"]));
            port.run_tasks();
            assert_eq!(port.calls(), ["code second"]);
        });
    }

    #[test]
    fn a_rotated_ticket_cannot_inherit_copy_feedback() {
        with_store(CameraKind::None, |store, port| {
            store.open_share();
            port.run_tasks();
            report(store, sharing(None));
            store.press(&SyncFocus::SendCode);
            let replacement = |suffix: &str| SyncPhase::Sharing {
                ticket: format!("PATINA-SYNC:2:{suffix}"),
                device_name: Some("Study PC".to_owned()),
                request: None,
            };
            report(store, replacement("DEF"));
            port.run_tasks();
            assert_eq!(store.send_code_state(), SendCode::Copy);
            store.press(&SyncFocus::SendCode);
            port.run_tasks();
            assert_eq!(store.send_code_state(), SendCode::Copied);
            report(store, replacement("GHI"));
            assert_eq!(store.send_code_state(), SendCode::Copy);
        });
    }

    #[test]
    fn replacing_the_request_resets_approval_focus() {
        with_store(CameraKind::None, |store, port| {
            store.open_share();
            report(store, sharing(Some((1, "Office"))));
            store.key(Action::MoveRight);
            let old_approve = store.focus();
            assert_eq!(old_approve, SyncFocus::Approve(1));
            report(store, sharing(Some((2, "Kitchen"))));
            assert_eq!(store.focus(), SyncFocus::Decline(2));
            port.calls();
            store.press(&old_approve);
            store.press(&SyncFocus::Decline(1));
            assert!(port.calls().is_empty());
            store.key(Action::Select);
            assert_eq!(port.calls(), ["answer 2 false"]);
            report(store, sharing(None));
            store.press(&old_approve);
            assert!(port.calls().is_empty());
            // After Waiting, even the same device and number are a new attempt.
            report(store, sharing(Some((3, "Office"))));
            store.press(&old_approve);
            assert!(port.calls().is_empty());
            store.press(&SyncFocus::Approve(3));
            assert_eq!(port.calls(), ["answer 3 true"]);
        });
    }

    #[test]
    fn back_ends_a_running_import_first_and_answers_to_a_closed_screen_are_dropped() {
        with_store(CameraKind::Photo, |store, port| {
            assert!(!store.back());
            store.open_import();
            port.run_tasks();
            *port.photo.borrow_mut() = PhotoScan::Code("late".to_owned());
            store.press(&SyncFocus::ScanCode);
            report(
                store,
                SyncPhase::Importing {
                    device_name: "Study PC".to_owned(),
                    code: Some("482913".to_owned()),
                },
            );
            port.calls();
            assert!(store.back());
            assert_eq!(port.calls(), ["cancel"]);
            report(store, SyncPhase::Idle);
            assert!(store.back());
            assert!(!store.is_open());
            port.run_tasks();
            assert_eq!(port.calls(), ["leave"]);
        });
    }
}
