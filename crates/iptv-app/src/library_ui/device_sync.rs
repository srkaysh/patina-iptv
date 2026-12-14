//! The Share and Import screens: one device hands its library to another.
//!
//! Share opens with its code already on screen. Import opens with the camera
//! already reading and the devices sharing nearby. Where there is no camera it
//! shows a code and a number instead, for the device that has the library.
//!
//! Pure view over [`DeviceSyncStore`].

use nsh_core::{
    element::{AccessibilityRole, AccessibilityState, ImageSrc, svg},
    prelude::*,
};

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{LIBRARY_TITLE, MEDIUM, SANS};
use crate::kit::i18n::{tr, trf};
use crate::kit::scale::Scale;
use crate::kit::setup_view;
use crate::kit::ui_kit::{self, FocusScroll};
use crate::stores::device_sync::{
    DeviceSyncStore, SendCode, SyncCamera, SyncCategory, SyncCode, SyncFailure, SyncFocus,
    SyncNotice, SyncRole, SyncStage,
};
use crate::theme::{BRIGHT_TEXT, LIST_TEXT, RADIUS_LARGE};

const WHITE: u32 = 0xFFFFFF;
/// What the frame, the line under the picture and the buttons take of the
/// window's height: the code and the viewfinder fill the rest, so neither
/// needs scrolling on a phone held sideways.
const AROUND_PICTURE: f32 = 295.0;
const PICTURE_MIN: f32 = 170.0;
const PICTURE_MAX: f32 = 440.0;
/// The number on the screens.
const NUMBER_TEXT: f32 = 56.0;
const PAD_WIDTH: f32 = 340.0;

pub(crate) fn layer(
    store: DeviceSyncStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    when(
        move || store.is_open(),
        move || {
            Screen {
                store,
                kit,
                touch,
                size: Scale::new(),
                scrolling: FocusScroll::new(),
            }
            .view()
            .accessibility_elements_hidden(covered)
        },
    )
}

#[derive(Clone, Copy)]
struct Screen {
    store: DeviceSyncStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    scrolling: FocusScroll,
}

impl Screen {
    fn view(self) -> View {
        let Self { store, size, .. } = self;
        // The stage alone rebuilds the screen: the device list and the other
        // facts update in place, under a running camera.
        let stage = computed(move || store.stage());
        let receives = computed(move || {
            stage.get() == SyncStage::Finder
                && store.camera() == SyncCamera::Unavailable
                && store.code() != SyncCode::None
        });
        setup_view::frame_kit(
            self.kit,
            size,
            move || title(store.role()),
            self.scrolling,
            dynamic(move || {
                if receives.get() {
                    setup_view::columns(size, self.own_code(), self.own_code_steps())
                } else {
                    setup_view::columns(size, self.intro(stage.get()), self.stage(stage.get()))
                }
            }),
        )
        .test_id("device-sync-screen")
        .child(crate::host::qr_scan::nearby_access())
    }

    // ---- The left column: what this screen does, and its choices ---------

    fn intro(self, stage: SyncStage) -> View {
        let Self { store, size, .. } = self;
        let role = untracked(|| store.role());
        let column = view().gap(move || size.px(20.0));
        // Once the devices talk, how to find each other is old news.
        if !matches!(
            stage,
            SyncStage::Starting
                | SyncStage::Setup
                | SyncStage::Code
                | SyncStage::Scan
                | SyncStage::Finder
                | SyncStage::Failed(_)
        ) {
            return column.child(setup_view::heading(size, move || title(role)));
        }
        let column = column.child(setup_view::intro(
            size,
            move || title(role),
            move || match role {
                SyncRole::Share => {
                    tr("On the other device, open Patina and choose Import from another device.")
                }
                SyncRole::Import => tr(
                    "On the device that has your playlists, go to Settings → Playlists → Share with another device.",
                ),
            },
        ));
        match role {
            SyncRole::Share => column
                .child(when(
                    move || {
                        store.nearby().is_some_and(|found| !found.is_empty())
                            && matches!(
                                store.stage(),
                                SyncStage::Starting | SyncStage::Code | SyncStage::Setup
                            )
                    },
                    move || self.devices(|| tr("Waiting for your library")),
                ))
                .child(self.included()),
            // Beside the picture; without one, the devices take its place.
            SyncRole::Import if stage == SyncStage::Finder => column.child(when(
                move || store.camera() != SyncCamera::Unavailable,
                move || self.nearby(),
            )),
            SyncRole::Import => column,
        }
    }

    /// What goes along; a change replaces the code.
    fn included(self) -> View {
        let Self { store, size, .. } = self;
        let row = SyncCategory::VISIBLE.iter().copied().fold(
            view().flex_row().flex_wrap().gap(move || size.px(8.0)),
            |row, category| {
                let included = move || {
                    let mut categories = store.categories().into_iter();
                    categories.any(|(each, included)| each == category && included)
                };
                let label = move || match category {
                    SyncCategory::Playlists => tr("Playlists and logins"),
                    SyncCategory::Favorites => tr("Favorites and groups"),
                    SyncCategory::History => tr("Watch history"),
                    SyncCategory::Guide => tr("Guide settings"),
                    SyncCategory::Profile => tr("VPN profile"),
                };
                row.child(
                    self.button(SyncFocus::Toggle(category), move || {
                        if included() {
                            format!("✓ {}", label())
                        } else {
                            label().to_owned()
                        }
                    })
                    .role(AccessibilityRole::Checkbox)
                    .accessibility_state(move || AccessibilityState {
                        checked: Some(if included() {
                            nsh_core::Checked::True
                        } else {
                            nsh_core::Checked::False
                        }),
                        ..Default::default()
                    }),
                )
            },
        );
        view()
            .gap(move || size.px(10.0))
            .child(self.heading(|| tr("Include")))
            .child(row)
    }

    fn nearby(self) -> View {
        let Self { store, size, .. } = self;
        let searches = computed(move || store.nearby().is_some());
        let found = computed(move || store.nearby().is_some_and(|found| !found.is_empty()));
        view().child(dynamic(move || {
            if found.get() {
                return self.devices(|| tr("Nearby devices"));
            }
            if !searches.get() {
                return view();
            }
            view()
                .test_id("sync-searching")
                .gap(move || size.px(10.0))
                .child(self.heading(|| tr("Nearby devices")))
                .child(setup_view::paragraph(size, || {
                    tr("Looking for devices that are sharing on this network…")
                }))
        }))
    }

    fn devices(self, heading: fn() -> &'static str) -> View {
        let Self { store, size, .. } = self;
        let devices = computed(move || store.nearby().unwrap_or_default());
        view()
            .gap(move || size.px(10.0))
            .child(self.heading(heading))
            .child(dynamic(move || {
                let list = view().gap(move || size.px(8.0));
                devices.get().into_iter().fold(list, |list, device| {
                    let name = device.device_name;
                    list.child(
                        self.primary(SyncFocus::Device(device.id), move || name.clone())
                            .test_id("sync-nearby-device"),
                    )
                })
            }))
    }

    // ---- Import without a camera: this device's code and number -----------

    fn own_code(self) -> View {
        let store = self.store;
        let code = computed(move || store.code());
        view()
            .items_center()
            .child(dynamic(move || match code.get() {
                SyncCode::Shown { qr_svg, .. } => self.code(&qr_svg),
                _ => self.picture(view().bg(rgb(WHITE))),
            }))
    }

    fn own_code_steps(self) -> View {
        let Self { store, size, .. } = self;
        let shown = computed(move || match store.code() {
            SyncCode::Shown {
                device_name,
                number: Some(number),
                ..
            } => Some((device_name, number)),
            _ => None,
        });
        let step = move |heading: fn() -> &'static str| {
            view()
                .gap(move || size.px(4.0))
                .child(self.heading(heading).text_color(rgb(BRIGHT_TEXT)))
        };
        view()
            .test_id("sync-stage")
            .gap(move || size.px(18.0))
            .child(setup_view::paragraph(size, || {
                tr("On the device that has your playlists, go to Settings → Playlists → Share with another device.")
            }))
            .child(step(|| tr("With a camera")).child(setup_view::paragraph(size, || {
                tr("Choose Scan code there and point it at this code.")
            })))
            .child(dynamic(move || match shown.get() {
                Some((device, number)) => step(|| tr("Without a camera"))
                    .child(setup_view::paragraph(size, move || {
                        trf(
                            "Choose {device} there and enter this number:",
                            &[("device", (&device).into())],
                        )
                    }))
                    .child(self.digits(move || number.clone())),
                None => view(),
            }))
            .child(when(
                move || store.nearby().is_some_and(|found| !found.is_empty()),
                move || self.devices(|| tr("Or choose a device that is sharing")),
            ))
            .child(
                setup_view::paragraph(size, move || match store.code() {
                    SyncCode::Shown { .. } => tr("Waiting for your other device…"),
                    _ => tr("Preparing the code…"),
                })
                .test_id("sync-waiting"),
            )
            .child(
                self.row_with_text(None, self.paste())
                    .justify_start(),
            )
            .child(self.notice())
    }

    // ---- The right column: where it is now -------------------------------

    fn stage(self, stage: SyncStage) -> View {
        let Self { store, size, .. } = self;
        let column = view().items_center().gap(move || size.px(14.0));
        match stage {
            SyncStage::Starting => column
                .child(self.picture(view().bg(rgb(WHITE))))
                .child(self.line(|| tr("Preparing the code…").to_owned()))
                .child(self.row([self.close()])),
            SyncStage::Setup => column
                .child(self.headline(|| tr("Library setup").to_owned()))
                .child(self.line(|| tr("Scan the TV code or choose a nearby device.").to_owned()))
                .child(self.row_with_text(
                    (store.camera() != SyncCamera::Unavailable).then(|| {
                        self.button(SyncFocus::ScanCode, || tr("Scan code"))
                            .test_id("sync-scan-code")
                    }),
                    self.paste(),
                ))
                .child(self.notice()),
            SyncStage::Code => {
                // Another offer, after a choice on the left, shows its own code.
                let SyncCode::Shown {
                    qr_svg,
                    device_name,
                    ..
                } = store.code()
                else {
                    return column;
                };
                column
                .child(self.code(&qr_svg))
                .child(self.line(move || {
                    if device_name.is_empty() {
                        return tr("Scan this code with the other device.").to_owned();
                    }
                    trf(
                        "Scan this code, or choose {device} on the other device.",
                        &[("device", (&device_name).into())],
                    )
                }))
                .child(ui_kit::caption(size, || {
                    tr("Whoever scans it gets your playlists and logins. It works once, for 5 minutes.")
                }).text_center())
                .child(self.row_with_text(
                    (store.camera() != SyncCamera::Unavailable).then(|| {
                        self.button(SyncFocus::ScanCode, || tr("Scan code"))
                            .test_id("sync-scan-code")
                    }),
                    self.button(SyncFocus::SendCode, move || {
                        match store.send_code_state() {
                            SendCode::ShareSheet => tr("Send code"),
                            SendCode::Copied => tr("Copied"),
                            SendCode::Copy | SendCode::Unavailable => tr("Copy code"),
                        }
                    })
                    .test_id("sync-send-code"),
                ))
                .child(self.notice())
            }
            SyncStage::Scan => column
                .child(self.viewfinder(|| {
                    tr("Point the camera at the code on the other device.")
                }))
                .child(self.row([
                    self.button(SyncFocus::Cancel, || tr("Show my code"))
                        .test_id("sync-show-code"),
                    self.close(),
                ])),
            SyncStage::Number => column
                .child(self.headline(move || {
                    trf(
                        "Enter the number on {device}",
                        &[("device", (&store.peer().name).into())],
                    )
                }))
                .child(self.number())
                .child(self.notice())
                .child(self.pad()),
            SyncStage::Asked(id) => column
                .child(self.headline(move || {
                    trf(
                        "{device} wants your library",
                        &[("device", (&store.peer().name).into())],
                    )
                }))
                .child(self.number())
                .child(self.line(move || {
                    trf(
                        "Approve only if {device} shows the same number.",
                        &[("device", (&store.peer().name).into())],
                    )
                }))
                .child(self.row([
                    self.button(SyncFocus::Decline(id), || tr("Decline"))
                        .test_id("sync-decline"),
                    self.primary(SyncFocus::Approve(id), || tr("Approve"))
                        .test_id("sync-approve"),
                ])),
            SyncStage::Sending => column
                .child(self.headline(move || {
                    trf(
                        "Sending your library to {device}…",
                        &[("device", (&store.peer().name).into())],
                    )
                }))
                .child(self.row([self.close()])),
            SyncStage::Shared => self.done(
                column,
                false,
                move || {
                    trf(
                        "{device} has your library",
                        &[("device", (&store.peer().name).into())],
                    )
                },
                [
                    self.button(SyncFocus::Again, || tr("Share with one more device")),
                    self.primary(SyncFocus::Close, || tr("Done")),
                ],
            ),
            SyncStage::Finder => column
                .style_when(
                    move || store.camera() == SyncCamera::Unavailable,
                    |style| style.items_start(),
                )
                .child(self.camera())
                .child(self.row_with_text(None, self.paste()))
                .child(self.notice()),
            SyncStage::Importing => column
                .child(self.headline(move || {
                    trf(
                        "Importing from {device}…",
                        &[("device", (&store.peer().name).into())],
                    )
                }))
                .child(when(
                    move || store.peer().number.is_some(),
                    move || {
                        view()
                            .items_center()
                            .gap(move || size.px(14.0))
                            .child(self.number())
                            .child(self.line(move || {
                                trf(
                                    "Check that {device} shows the same number, then approve there.",
                                    &[("device", (&store.peer().name).into())],
                                )
                            }))
                    },
                ))
                .child(self.row([self.button(SyncFocus::Cancel, || tr("Cancel"))])),
            SyncStage::Imported { loading } => self.done(
                column,
                loading,
                move || {
                    trf(
                        "Library imported from {device}",
                        &[("device", (&store.peer().name).into())],
                    )
                },
                [self.primary(SyncFocus::Close, || tr("Done"))],
            ),
            SyncStage::Failed(reason) => column
                .child(
                    self.headline(move || failure_text(reason).to_owned())
                        .role(AccessibilityRole::Alert)
                        .test_id("sync-failure"),
                )
                .child(self.row([
                    self.primary(SyncFocus::Again, move || match reason {
                        SyncFailure::Expired => tr("Show a new code"),
                        _ => tr("Try again"),
                    })
                    .test_id("sync-again"),
                    self.close(),
                ])),
        }
        .test_id("sync-stage")
    }

    fn code(self, qr_svg: &str) -> View {
        self.picture(
            svg(ImageSrc::svg_markup(qr_svg))
                .w(percentage(1.0))
                .h(percentage(1.0)),
        )
        .test_id("sync-qr-code")
        .role(AccessibilityRole::Image)
        .accessible(true)
        .label(|| tr("Library code"))
    }

    fn camera(self) -> impl IntoElement {
        let Self { store, size, .. } = self;
        let camera = computed(move || store.camera());
        // The viewfinder stays mounted while its permission is missing: it
        // notices when the user grants it in the system's settings.
        let live = computed(move || matches!(camera.get(), SyncCamera::Live | SyncCamera::Denied));
        dynamic(move || {
            let column = view().items_center().gap(move || size.px(14.0));
            if live.get() {
                return self
                    .viewfinder(|| tr("Point the camera at the code. It imports by itself."));
            }
            match camera.get() {
                SyncCamera::Photo => {
                    column
                        .child(self.line(|| {
                            tr("Take a photo of the code. It imports by itself.").to_owned()
                        }))
                        .child(
                            self.primary(SyncFocus::ScanCode, || tr("Scan code"))
                                .test_id("sync-take-photo"),
                        )
                }
                _ => self.nearby().w(percentage(1.0)),
            }
        })
    }

    /// The live camera, with `hint` under it while it may be used.
    fn viewfinder(self, hint: fn() -> &'static str) -> View {
        let Self { store, size, .. } = self;
        let denied = move || store.camera() == SyncCamera::Denied;
        view()
            .items_center()
            .gap(move || size.px(14.0))
            .child(
                self.picture(
                    crate::host::qr_scan::viewfinder(
                        move || store.camera_asks(),
                        move |event| store.on_scanner(event),
                    )
                    .test_id("sync-viewfinder")
                    .w(percentage(1.0))
                    .h(percentage(1.0)),
                )
                .accessible(true)
                .label(|| tr("Camera")),
            )
            .child(self.line(move || {
                if denied() {
                    tr("Allow the camera to scan the code on the other device.").to_owned()
                } else {
                    hint().to_owned()
                }
            }))
            .child(when(denied, move || {
                self.primary(SyncFocus::AllowCamera, || tr("Allow camera"))
                    .test_id("sync-allow-camera")
            }))
    }

    /// The end of either side: what went over.
    fn done<const N: usize>(
        self,
        column: View,
        loading: bool,
        headline: impl Fn() -> String + 'static,
        buttons: [View; N],
    ) -> View {
        let Self { store, size, .. } = self;
        let counts = store.peer().counts;
        let row = move |label: fn() -> &'static str, count: usize| {
            view()
                .flex_row()
                .justify_between()
                .gap(move || size.px(32.0))
                .child(ui_kit::body(size, label))
                .child(ui_kit::body(size, move || count.to_string()).text_color(rgb(LIST_TEXT)))
        };
        let column = column.child(self.headline(headline).test_id("sync-done"));
        let column = if counts.is_empty() {
            column.child(self.line(|| tr("Everything was already here.").to_owned()))
        } else {
            column.child(
                view()
                    .gap(move || size.px(6.0))
                    .child(row(|| tr("Playlists"), counts.playlists))
                    .child(row(|| tr("Favorites"), counts.favorites))
                    .child(row(|| tr("Watch history"), counts.history)),
            )
        };
        let column = if loading {
            column.child(
                self.line(|| tr("Loading…").to_owned())
                    .test_id("sync-loading"),
            )
        } else {
            column
        };
        column.child(self.row(buttons))
    }

    // ---- Parts -----------------------------------------------------------

    /// A square that fills the height the window leaves, within its column.
    fn picture(self, content: impl IntoElement) -> View {
        let size = self.size;
        let side = move || {
            let height = crate::kit::viewport::size().height.0;
            let left = height - size.text_scaled(AROUND_PICTURE);
            px(left.clamp(PICTURE_MIN, PICTURE_MAX))
        };
        view()
            .w(percentage(1.0))
            .max_w(side)
            .aspect_ratio(1.0)
            .rounded(px(RADIUS_LARGE))
            .overflow_hidden()
            .bg(rgb(0x000000))
            .child(content)
    }

    fn number(self) -> Text {
        let store = self.store;
        self.digits(move || store.peer().number.unwrap_or_default())
    }

    /// The number pad, for a remote and for fingers; digit keys work, too.
    fn pad(self) -> View {
        let size = self.size;
        let rows = [
            [Some(1), Some(2), Some(3)],
            [Some(4), Some(5), Some(6)],
            [Some(7), Some(8), Some(9)],
        ];
        let line = move || view().flex_row().gap(move || size.px(8.0));
        let key = move |digit: Option<u8>| {
            self.button(SyncFocus::Pad(digit), move || match digit {
                Some(digit) => digit.to_string(),
                None => tr("Delete").to_owned(),
            })
            .test_id("sync-pad")
            .flex_1()
        };
        rows.into_iter()
            .fold(
                view()
                    .w(move || size.px(PAD_WIDTH))
                    .max_w(percentage(1.0))
                    .gap(move || size.px(8.0)),
                |pad, row| pad.child(row.into_iter().map(key).fold(line(), View::child)),
            )
            .child(
                line()
                    .child(key(None))
                    .child(key(Some(0)))
                    .child(self.button(SyncFocus::Cancel, || tr("Back")).flex_1()),
            )
    }

    fn paste(self) -> View {
        self.button(SyncFocus::PasteCode, || tr("Paste code"))
            .test_id("sync-paste-code")
    }

    fn digits(self, digits: impl Fn() -> String + 'static) -> Text {
        let size = self.size;
        text(digits)
            .font_family(SANS)
            .font_weight(MEDIUM)
            .text_size(move || size.text_px(NUMBER_TEXT))
            .text_color(rgb(BRIGHT_TEXT))
            .test_id("sync-number")
    }

    fn headline(self, content: impl Fn() -> String + 'static) -> Text {
        let size = self.size;
        text(content)
            .font_family(SANS)
            .font_weight(MEDIUM)
            .text_size(move || size.text_px(LIBRARY_TITLE * 0.75))
            .text_color(rgb(BRIGHT_TEXT))
            .text_center()
    }

    fn heading(self, content: fn() -> &'static str) -> Text {
        ui_kit::body(self.size, content)
            .font_weight(MEDIUM)
            .text_color(rgb(LIST_TEXT))
    }

    fn line(self, content: impl Fn() -> String + 'static) -> Text {
        setup_view::paragraph(self.size, content).text_center()
    }

    fn notice(self) -> impl IntoElement {
        let Self { store, size, .. } = self;
        when(
            move || store.notice().is_some(),
            move || {
                ui_kit::body(size, move || store.notice().map_or("", notice_text))
                    .role(AccessibilityRole::Alert)
                    .text_color(rgb(ui_kit::ERROR))
                    .test_id("sync-notice")
            },
        )
    }

    fn row<const N: usize>(self, buttons: [View; N]) -> View {
        let size = self.size;
        buttons.into_iter().fold(
            view()
                .flex_row()
                .flex_wrap()
                .justify_center()
                .gap(move || size.px(10.0)),
            View::child,
        )
    }

    /// `first` if any, `text` where codes can come and go as text, and Close.
    fn row_with_text(self, first: Option<View>, text: View) -> View {
        let has_text = untracked(|| self.store.send_code_state()) != SendCode::Unavailable;
        let buttons = first.into_iter().chain(has_text.then_some(text));
        buttons.fold(self.row([]), View::child).child(self.close())
    }

    fn close(self) -> View {
        self.button(SyncFocus::Close, || tr("Close"))
    }

    fn button(self, target: SyncFocus, label: impl IntoReactive<SharedString>) -> View {
        self.control(target, label, false)
    }

    fn primary(self, target: SyncFocus, label: impl IntoReactive<SharedString>) -> View {
        self.control(target, label, true)
    }

    fn control(
        self,
        target: SyncFocus,
        label: impl IntoReactive<SharedString>,
        primary: bool,
    ) -> View {
        let Self {
            store,
            kit,
            touch,
            size,
            scrolling,
        } = self;
        let target = stored(target);
        let focused = move || target.with(|target| store.focus() == *target);
        let press = move || {
            let target = target.with(|target| target.clone());
            store.press(&target);
        };
        let button = if primary {
            setup_view::primary_kit(kit, touch, size, label, focused, press)
        } else {
            ui_kit::button_kit(kit, touch, size, label, focused, press)
        };
        scrolling.control(button, move || {
            kit.keys_shown() && store.reveal() && focused()
        })
    }
}

fn title(role: SyncRole) -> &'static str {
    match role {
        SyncRole::Share => tr("Share with another device"),
        SyncRole::Import => tr("Import from another device"),
    }
}

fn notice_text(notice: SyncNotice) -> &'static str {
    match notice {
        SyncNotice::CopyFailed => tr("The code could not be copied."),
        SyncNotice::WrongNumber => wrong_number(),
        SyncNotice::ClipboardEmpty => {
            tr("Nothing is copied. Copy the code on the other device first.")
        }
        SyncNotice::NoCodeInPhoto => {
            tr("No code was found in the photo. Try again, closer to the screen.")
        }
        SyncNotice::CameraDenied => tr("Allow the camera for Patina in the system settings."),
        SyncNotice::CameraFailed => tr("The camera did not work. Try again."),
    }
}

fn wrong_number() -> &'static str {
    tr("That number does not match. Check it on the other device.")
}

fn failure_text(reason: SyncFailure) -> &'static str {
    match reason {
        SyncFailure::EmptyScope => tr("Choose something to share."),
        SyncFailure::NothingToShare => tr(
            "Nothing to share: playlists opened from a file stay on this device. Add one with a link or a login.",
        ),
        SyncFailure::Expired => tr("The code ran out."),
        SyncFailure::InvalidCode => {
            tr("That is not a Patina code. Copy it again on the other device.")
        }
        SyncFailure::CodeRefused => {
            tr("That code no longer works. Show a new one on the other device.")
        }
        SyncFailure::WrongNumber => wrong_number(),
        SyncFailure::WrongDirection => tr(
            "Both devices are doing the same. Choose Share on the one that has your playlists and Import on the other.",
        ),
        SyncFailure::Incompatible => tr("Update Patina on both devices, then try again."),
        SyncFailure::Declined => tr("The other device did not approve."),
        SyncFailure::Busy => {
            tr("The other device is sharing with someone else. Try again in a moment.")
        }
        SyncFailure::Unreachable => {
            tr("The other device did not answer. Keep this screen open on both and try again.")
        }
        SyncFailure::Locked => tr("Enter the parental PIN in Settings first."),
        SyncFailure::LibraryReadFailed => tr("This device's library could not be read."),
        SyncFailure::RemoteSaveFailed => {
            tr("The other device could not finish saving. Check its screen.")
        }
        SyncFailure::GuideSaveFailed => tr("Guide changes could not be saved"),
        SyncFailure::InvalidProfile => tr("Invalid or unsupported VPN profile."),
        SyncFailure::ProfileExists => tr("Delete the existing VPN profile first."),
        SyncFailure::ProfileUnavailable => tr("VPN profile storage unavailable."),
        SyncFailure::LibrarySaveFailed => tr("The library could not be saved on this device."),
    }
}
