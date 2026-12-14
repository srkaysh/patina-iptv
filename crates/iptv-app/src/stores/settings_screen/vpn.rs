//! In-app VPN setup, server picker, DNS presets, and TV phone-handoff state for [`SettingsStore`].

use std::net::{IpAddr, Ipv4Addr};
use std::rc::Rc;

use futures_util::StreamExt;

use crate::host::vpn::{ImportResult, PendingImport, VpnCommand, VpnReply};
use crate::host::vpn_handoff::HandoffSession;
use crate::kit::i18n::{tr, trf};

use super::{Key, SettingsStore};

pub(super) const DNS_PRESETS: &[(IpAddr, &str)] = &[
    (IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), "1.1.1.1"),
    (IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), "8.8.8.8"),
    (IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9)), "9.9.9.9"),
];

/// Consolidated VPN UI snapshot projected to `screens/settings_view/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VpnUiView {
    pub(crate) blocked: bool,
    pub(crate) editor: Option<VpnEditorView>,
}

/// Active VPN editor overlay state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VpnEditorView {
    Link {
        title: String,
        placeholder: &'static str,
        text: String,
        note: String,
    },
    PhoneSetup {
        short_url: String,
        qr_svg: String,
        expired: bool,
        error: Option<String>,
        focus: usize,
    },
    ServerPicker {
        title: String,
        subtitle: String,
        options: Vec<(String, String)>,
        selected: usize,
        focus: usize,
        /// When `is_import`, `Some(0)` = Cancel, `Some(1)` = Save, `Some(2)` = Save and turn on.
        footer_focus: Option<usize>,
        is_import: bool,
    },
}

/// Actions dispatched from the VPN editors and blocked banner via `EditorAction::Vpn`.
pub(crate) enum VpnAction {
    Cancel,
    SetLinkText(String),
    SubmitLink,
    ExtendPhoneSetup,
    RestartPhoneSetup,
    FallbackEnterLink,
    PickServer(usize),
    SaveImport { turn_on: bool },
    RetryNow,
    OpenVpnSettings,
    OpenBlockedSwitchServer,
}

pub(super) enum VpnFlow {
    EnterLink {
        text: String,
        error: Option<String>,
        busy: bool,
        custom_dns: bool,
    },
    PhoneSetup {
        short_url: String,
        qr_svg: String,
        expired: bool,
        error: Option<String>,
        focus: usize,
        session: Option<HandoffSession>,
    },
    ServerPicker {
        pending: Option<PendingImport>,
        servers: Vec<(String, &'static str)>,
        selected: usize,
        focus: usize,
        footer_focus: Option<usize>,
        skipped: usize,
        replace: bool,
    },
    DnsPicker {
        current: Option<IpAddr>,
        focus: usize,
    },
}

pub(super) trait VpnControls {
    fn vpn_ui_inner(&self) -> VpnUiView;
    fn refresh_vpn_summary(&self);
    fn vpn_flow_active(&self) -> bool;
    fn vpn_editing_text(&self) -> bool;
    fn clear_vpn_flow(&self);
    fn open_vpn_enter_link(&self, custom_dns: bool);
    fn open_vpn_server_picker_cached(&self);
    fn open_vpn_dns_picker(&self);
    fn open_vpn_phone_setup(&self);
    fn present_pending_import(&self, pending: PendingImport);
    fn vpn_action_inner(&self, action: VpnAction);
    fn vpn_key(&self, key: Key);
}

impl SettingsStore {
    fn set_vpn_flow(&self, flow: Option<VpnFlow>) {
        self.vpn_flow.with(|f| *f.borrow_mut() = flow);
        self.vpn_version.update(|v| *v = v.wrapping_add(1));
    }
}

impl VpnControls for SettingsStore {
    fn vpn_ui_inner(&self) -> VpnUiView {
        self.revision.get();
        self.vpn_version.get();
        let blocked = self.port().vpn_state() == iptv_core::vpn::VpnState::Blocked;
        let editor = self.vpn_flow.with(|f| match &*f.borrow() {
            Some(VpnFlow::EnterLink {
                text,
                error,
                busy,
                custom_dns,
            }) => Some(VpnEditorView::Link {
                title: if *custom_dns {
                    tr("Custom DNS server").to_owned()
                } else {
                    tr("Enter VPN link").to_owned()
                },
                placeholder: if *custom_dns {
                    "1.1.1.1"
                } else {
                    tr("https://… or vless:// / ss:// / hy2://")
                },
                text: text.clone(),
                note: if *busy {
                    tr("Checking link…").to_owned()
                } else {
                    error.clone().unwrap_or_default()
                },
            }),
            Some(VpnFlow::PhoneSetup {
                short_url,
                qr_svg,
                expired,
                error,
                focus,
                ..
            }) => Some(VpnEditorView::PhoneSetup {
                short_url: short_url.clone(),
                qr_svg: qr_svg.clone(),
                expired: *expired,
                error: error.clone(),
                focus: *focus,
            }),
            Some(VpnFlow::ServerPicker {
                pending,
                servers,
                selected,
                focus,
                footer_focus,
                skipped,
                ..
            }) => {
                let is_import = pending.is_some();
                let title = if is_import && servers.len() <= 1 {
                    tr("Save VPN profile").to_owned()
                } else {
                    tr("Choose server").to_owned()
                };
                let subtitle = if is_import {
                    let count = servers.len().to_string();
                    if *skipped > 0 {
                        let skipped_str = skipped.to_string();
                        trf(
                            "{count} servers ready ({skipped} unsupported skipped)",
                            &[
                                ("count", count.as_str().into()),
                                ("skipped", skipped_str.as_str().into()),
                            ],
                        )
                    } else if servers.len() == 1 {
                        tr("Ready to save on this device.").to_owned()
                    } else {
                        trf("{count} servers ready", &[("count", count.as_str().into())])
                    }
                } else {
                    tr("Select a server to switch.").to_owned()
                };
                Some(VpnEditorView::ServerPicker {
                    title,
                    subtitle,
                    options: servers
                        .iter()
                        .map(|(label, proto)| (label.clone(), (*proto).to_owned()))
                        .collect(),
                    selected: *selected,
                    focus: *focus,
                    footer_focus: *footer_focus,
                    is_import,
                })
            }
            Some(VpnFlow::DnsPicker { current, focus }) => {
                let mut options: Vec<(String, String)> = DNS_PRESETS
                    .iter()
                    .map(|(_, label)| ((*label).to_owned(), String::new()))
                    .collect();
                options.push((tr("Custom IP…").to_owned(), String::new()));
                let selected = current
                    .and_then(|ip| DNS_PRESETS.iter().position(|(p, _)| *p == ip))
                    .unwrap_or(DNS_PRESETS.len());
                Some(VpnEditorView::ServerPicker {
                    title: tr("DNS server").to_owned(),
                    subtitle: tr("Used inside the VPN tunnel.").to_owned(),
                    options,
                    selected,
                    focus: *focus,
                    footer_focus: None,
                    is_import: false,
                })
            }
            None => None,
        });
        VpnUiView { blocked, editor }
    }

    fn refresh_vpn_summary(&self) {
        let store = *self;
        let port = self.port();
        let task = port.vpn_command(VpnCommand::InspectSummary);
        self.tasks().spawn(Box::pin(async move {
            if let VpnReply::Summary(summary) = task.await
                && store.owner.is_live()
            {
                store.vpn_summary.set(summary);
                store.on_external_changed();
            }
        }));
    }

    fn vpn_flow_active(&self) -> bool {
        self.vpn_flow.with(|f| f.borrow().is_some())
    }

    fn vpn_editing_text(&self) -> bool {
        self.vpn_flow
            .with(|f| matches!(&*f.borrow(), Some(VpnFlow::EnterLink { .. })))
    }

    fn clear_vpn_flow(&self) {
        let had = self.vpn_flow.with(|f| f.borrow_mut().take().is_some());
        if had {
            self.vpn_version.update(|v| *v = v.wrapping_add(1));
        }
    }

    fn open_vpn_enter_link(&self, custom_dns: bool) {
        self.set_vpn_flow(Some(VpnFlow::EnterLink {
            text: String::new(),
            error: None,
            busy: false,
            custom_dns,
        }));
    }

    fn open_vpn_server_picker_cached(&self) {
        let summary = self.vpn_summary.get_untracked();
        if summary.servers.is_empty() {
            self.port().notify_raw(tr("No cached servers to switch."));
            return;
        }
        let selected = summary
            .selected_server
            .unwrap_or(0)
            .min(summary.servers.len() - 1);
        self.set_vpn_flow(Some(VpnFlow::ServerPicker {
            pending: None,
            servers: summary.servers,
            selected,
            focus: selected,
            footer_focus: None,
            skipped: 0,
            replace: true,
        }));
    }

    fn open_vpn_dns_picker(&self) {
        let current = self.vpn_summary.get_untracked().dns;
        let focus = current
            .and_then(|ip| DNS_PRESETS.iter().position(|(p, _)| *p == ip))
            .unwrap_or(0);
        self.set_vpn_flow(Some(VpnFlow::DnsPicker { current, focus }));
    }

    fn open_vpn_phone_setup(&self) {
        let store = *self;
        let port = self.port();
        let start_gen = self.vpn_version.get_untracked();
        let task = port.vpn_command(VpnCommand::StartPhoneHandoff);
        self.tasks().spawn(Box::pin(async move {
            let VpnReply::Handoff(Some(mut session)) = task.await else {
                if store.owner.is_live()
                    && store.is_open_untracked()
                    && store.vpn_version.get_untracked() == start_gen
                {
                    port.notify_raw(tr("Could not start local Wi-Fi setup."));
                }
                return;
            };
            if !store.owner.is_live()
                || !store.is_open_untracked()
                || store.vpn_version.get_untracked() != start_gen
            {
                return;
            }
            let short_url = session.short_url.clone();
            let qr_svg = session.qr_svg.clone();
            let mut incoming =
                std::mem::replace(&mut session.incoming, futures_channel::mpsc::unbounded().1);
            let expired =
                std::mem::replace(&mut session.expired, futures_channel::oneshot::channel().1);
            store.set_vpn_flow(Some(VpnFlow::PhoneSetup {
                short_url,
                qr_svg,
                expired: false,
                error: None,
                focus: 0,
                session: Some(session),
            }));
            let session_gen = store.vpn_version.get_untracked();

            let port_rx = Rc::clone(&port);
            store.tasks().spawn(Box::pin(async move {
                let mut expired = std::pin::pin!(expired);
                loop {
                    let next = futures_util::future::select(incoming.next(), &mut expired).await;
                    match next {
                        futures_util::future::Either::Left((Some(mut sub), _)) => {
                            if !store.owner.is_live()
                                || !store.is_open_untracked()
                                || store.vpn_version.get_untracked() != session_gen
                            {
                                sub.respond(Err(tr("Setup was closed.").to_owned()));
                                break;
                            }
                            let payload = std::mem::take(&mut sub.payload);
                            let VpnReply::Import(res) =
                                port_rx.vpn_command(VpnCommand::ImportRaw(payload)).await
                            else {
                                sub.respond(Err(tr("Setup failed.").to_owned()));
                                break;
                            };
                            if !store.owner.is_live()
                                || !store.is_open_untracked()
                                || store.vpn_version.get_untracked() != session_gen
                            {
                                sub.respond(Err(tr("Setup was closed.").to_owned()));
                                break;
                            }
                            match res {
                                ImportResult::Ready(pending) => {
                                    sub.respond(Ok(()));
                                    store.present_pending_import(pending);
                                    break;
                                }
                                ImportResult::Failed(msg) => {
                                    sub.respond(Err(msg.clone()));
                                    store.vpn_flow.with(|f| {
                                        if let Some(VpnFlow::PhoneSetup { error, .. }) =
                                            &mut *f.borrow_mut()
                                        {
                                            *error = Some(msg);
                                        }
                                    });
                                    store.vpn_version.update(|v| *v = v.wrapping_add(1));
                                }
                                ImportResult::Canceled => {
                                    sub.respond(Err(tr("Canceled.").to_owned()));
                                }
                            }
                        }
                        futures_util::future::Either::Left((None, _)) => break,
                        futures_util::future::Either::Right((Ok(()), _)) => {
                            if store.owner.is_live()
                                && store.is_open_untracked()
                                && store.vpn_version.get_untracked() == session_gen
                            {
                                store.vpn_flow.with(|f| {
                                    if let Some(VpnFlow::PhoneSetup {
                                        expired, session, ..
                                    }) = &mut *f.borrow_mut()
                                    {
                                        *expired = true;
                                        *session = None;
                                    }
                                });
                                store.vpn_version.update(|v| *v = v.wrapping_add(1));
                            }
                            break;
                        }
                        futures_util::future::Either::Right((Err(_), _)) => break,
                    }
                }
            }));
        }));
    }

    fn present_pending_import(&self, pending: PendingImport) {
        let servers = pending.servers();
        let skipped = pending.skipped();
        let replace = self.vpn_summary.get_untracked().has_profile
            || self.port().vpn_state() != iptv_core::vpn::VpnState::MissingProfile;
        let footer_focus = (servers.len() <= 1).then_some(2);
        self.set_vpn_flow(Some(VpnFlow::ServerPicker {
            pending: Some(pending),
            servers,
            selected: 0,
            focus: 0,
            footer_focus,
            skipped,
            replace,
        }));
    }

    fn vpn_action_inner(&self, action: VpnAction) {
        let store = *self;
        match action {
            VpnAction::Cancel => {
                let typing = self.vpn_editing_text();
                self.clear_vpn_flow();
                if typing {
                    self.keyboard().dismiss_keyboard();
                }
            }
            VpnAction::SetLinkText(new_text) => {
                self.vpn_flow.with(|f| {
                    if let Some(VpnFlow::EnterLink { text, error, .. }) = &mut *f.borrow_mut() {
                        *text = new_text;
                        *error = None;
                    }
                });
                self.vpn_version.update(|v| *v = v.wrapping_add(1));
            }
            VpnAction::SubmitLink => {
                let (text, custom_dns, busy) = self.vpn_flow.with(|f| match &*f.borrow() {
                    Some(VpnFlow::EnterLink {
                        text,
                        custom_dns,
                        busy,
                        ..
                    }) => (text.clone(), *custom_dns, *busy),
                    _ => (String::new(), false, true),
                });
                if busy {
                    return;
                }
                if custom_dns {
                    match text.trim().parse::<IpAddr>() {
                        Ok(ip) => {
                            self.keyboard().dismiss_keyboard();
                            self.clear_vpn_flow();
                            let port = self.port();
                            let task = port.vpn_command(VpnCommand::SetDns(ip));
                            self.tasks().spawn(Box::pin(async move {
                                if matches!(task.await, VpnReply::Ok(true)) && store.owner.is_live()
                                {
                                    store.refresh_vpn_summary();
                                }
                            }));
                        }
                        Err(_) => {
                            self.vpn_flow.with(|f| {
                                if let Some(VpnFlow::EnterLink { error, .. }) = &mut *f.borrow_mut()
                                {
                                    *error = Some(
                                        tr("Enter a valid IPv4 or IPv6 address (for example 1.1.1.1).")
                                            .to_owned(),
                                    );
                                }
                            });
                            self.vpn_version.update(|v| *v = v.wrapping_add(1));
                        }
                    }
                    return;
                }
                self.vpn_flow.with(|f| {
                    if let Some(VpnFlow::EnterLink { busy, error, .. }) = &mut *f.borrow_mut() {
                        *busy = true;
                        *error = None;
                    }
                });
                self.vpn_version.update(|v| *v = v.wrapping_add(1));
                let submit_gen = self.vpn_version.get_untracked();
                let port = self.port();
                let task = port.vpn_command(VpnCommand::ImportText(text));
                self.tasks().spawn(Box::pin(async move {
                    let VpnReply::Import(res) = task.await else {
                        return;
                    };
                    if !store.owner.is_live()
                        || !store.is_open_untracked()
                        || store.vpn_version.get_untracked() != submit_gen
                    {
                        return;
                    }
                    match res {
                        ImportResult::Ready(pending) => {
                            store.keyboard().dismiss_keyboard();
                            store.present_pending_import(pending);
                        }
                        ImportResult::Failed(msg) => {
                            store.vpn_flow.with(|f| {
                                if let Some(VpnFlow::EnterLink { busy, error, .. }) =
                                    &mut *f.borrow_mut()
                                {
                                    *busy = false;
                                    *error = Some(msg);
                                }
                            });
                            store.vpn_version.update(|v| *v = v.wrapping_add(1));
                        }
                        ImportResult::Canceled => {
                            store.keyboard().dismiss_keyboard();
                            store.clear_vpn_flow();
                        }
                    }
                }));
            }
            VpnAction::ExtendPhoneSetup => {
                self.vpn_flow.with(|f| {
                    if let Some(VpnFlow::PhoneSetup { session, error, .. }) = &mut *f.borrow_mut()
                        && let Some(s) = session.as_ref()
                    {
                        s.extend();
                        *error = None;
                    }
                });
                self.port().notify_raw(tr("Extended for 5 more minutes."));
                self.vpn_version.update(|v| *v = v.wrapping_add(1));
            }
            VpnAction::RestartPhoneSetup => {
                self.clear_vpn_flow();
                self.open_vpn_phone_setup();
            }
            VpnAction::FallbackEnterLink => {
                self.clear_vpn_flow();
                self.open_vpn_enter_link(false);
            }
            VpnAction::PickServer(index) => {
                enum Outcome {
                    None,
                    SelectCached(usize),
                    SetDnsPreset(IpAddr),
                    OpenCustomDns,
                }
                let outcome = self.vpn_flow.with(|f| match &mut *f.borrow_mut() {
                    Some(VpnFlow::ServerPicker {
                        pending: Some(_),
                        servers,
                        selected,
                        focus,
                        ..
                    }) if index < servers.len() => {
                        *selected = index;
                        *focus = index;
                        Outcome::None
                    }
                    Some(VpnFlow::ServerPicker {
                        pending: None,
                        servers,
                        ..
                    }) if index < servers.len() => Outcome::SelectCached(index),
                    Some(VpnFlow::DnsPicker { .. }) => {
                        if let Some((ip, _)) = DNS_PRESETS.get(index) {
                            Outcome::SetDnsPreset(*ip)
                        } else {
                            Outcome::OpenCustomDns
                        }
                    }
                    _ => Outcome::None,
                });
                match outcome {
                    Outcome::None => self.vpn_version.update(|v| *v = v.wrapping_add(1)),
                    Outcome::SelectCached(idx) => {
                        self.clear_vpn_flow();
                        let port = self.port();
                        let task = port.vpn_command(VpnCommand::SelectServer(idx));
                        self.tasks().spawn(Box::pin(async move {
                            if matches!(task.await, VpnReply::Ok(true)) && store.owner.is_live() {
                                store.refresh_vpn_summary();
                            }
                        }));
                    }
                    Outcome::SetDnsPreset(ip) => {
                        self.clear_vpn_flow();
                        let port = self.port();
                        let task = port.vpn_command(VpnCommand::SetDns(ip));
                        self.tasks().spawn(Box::pin(async move {
                            if matches!(task.await, VpnReply::Ok(true)) && store.owner.is_live() {
                                store.refresh_vpn_summary();
                            }
                        }));
                    }
                    Outcome::OpenCustomDns => {
                        self.open_vpn_enter_link(true);
                    }
                }
            }
            VpnAction::SaveImport { turn_on } => {
                let taken = self.vpn_flow.with(|f| {
                    let mut guard = f.borrow_mut();
                    match guard.take() {
                        Some(VpnFlow::ServerPicker {
                            pending: Some(pending),
                            selected,
                            replace,
                            ..
                        }) => Some((pending, selected, replace)),
                        other => {
                            *guard = other;
                            None
                        }
                    }
                });
                self.vpn_version.update(|v| *v = v.wrapping_add(1));
                let Some((pending, selected, replace)) = taken else {
                    return;
                };
                let port = self.port();
                let task = port.vpn_command(VpnCommand::SavePending {
                    pending,
                    selected,
                    turn_on,
                    replace,
                });
                self.tasks().spawn(Box::pin(async move {
                    if matches!(task.await, VpnReply::Ok(true)) && store.owner.is_live() {
                        store.refresh_vpn_summary();
                    }
                }));
            }
            VpnAction::RetryNow => {
                let port = self.port();
                let task = port.vpn_command(VpnCommand::Retry);
                self.tasks().spawn(Box::pin(async move {
                    task.await;
                    if store.owner.is_live() {
                        store.on_external_changed();
                    }
                }));
            }
            VpnAction::OpenVpnSettings => {
                self.last_page.set("vpn");
                self.open();
            }
            VpnAction::OpenBlockedSwitchServer => {
                self.last_page.set("vpn");
                self.open();
                if !self.is_open_untracked() {
                    // Parental PIN prompt is pending; let the user unlock Settings first.
                    return;
                }
                let port = self.port();
                let task = port.vpn_command(VpnCommand::InspectSummary);
                self.tasks().spawn(Box::pin(async move {
                    if let VpnReply::Summary(summary) = task.await
                        && store.owner.is_live()
                        && store.is_open_untracked()
                    {
                        let has_servers = !summary.servers.is_empty();
                        store.vpn_summary.set(summary);
                        store.on_external_changed();
                        if has_servers {
                            store.open_vpn_server_picker_cached();
                        }
                    }
                }));
            }
        }
    }

    fn vpn_key(&self, key: Key) {
        enum Kind {
            Link,
            Phone {
                expired: bool,
                focus: usize,
            },
            Picker {
                len: usize,
                focus: usize,
                footer_focus: Option<usize>,
                is_import: bool,
            },
            None,
        }
        let kind = self.vpn_flow.with(|f| match &*f.borrow() {
            Some(VpnFlow::EnterLink { .. }) => Kind::Link,
            Some(VpnFlow::PhoneSetup { expired, focus, .. }) => Kind::Phone {
                expired: *expired,
                focus: *focus,
            },
            Some(VpnFlow::ServerPicker {
                pending,
                servers,
                focus,
                footer_focus,
                ..
            }) => Kind::Picker {
                len: servers.len(),
                focus: *focus,
                footer_focus: *footer_focus,
                is_import: pending.is_some(),
            },
            Some(VpnFlow::DnsPicker { focus, .. }) => Kind::Picker {
                len: DNS_PRESETS.len() + 1,
                focus: *focus,
                footer_focus: None,
                is_import: false,
            },
            None => Kind::None,
        });
        match kind {
            Kind::None => {}
            Kind::Link => {
                if key == Key::Back {
                    self.vpn_action_inner(VpnAction::Cancel);
                }
            }
            Kind::Phone { expired, focus } => match key {
                Key::Back => self.vpn_action_inner(VpnAction::Cancel),
                Key::Left | Key::Up if focus > 0 => {
                    self.vpn_flow.with(|f| {
                        if let Some(VpnFlow::PhoneSetup { focus: cur, .. }) = &mut *f.borrow_mut() {
                            *cur = cur.saturating_sub(1);
                        }
                    });
                    self.vpn_version.update(|v| *v = v.wrapping_add(1));
                }
                Key::Right | Key::Down if focus < 2 => {
                    self.vpn_flow.with(|f| {
                        if let Some(VpnFlow::PhoneSetup { focus: cur, .. }) = &mut *f.borrow_mut() {
                            *cur = (*cur + 1).min(2);
                        }
                    });
                    self.vpn_version.update(|v| *v = v.wrapping_add(1));
                }
                Key::Ok => match focus {
                    0 if expired => self.vpn_action_inner(VpnAction::RestartPhoneSetup),
                    0 => self.vpn_action_inner(VpnAction::ExtendPhoneSetup),
                    1 => self.vpn_action_inner(VpnAction::FallbackEnterLink),
                    _ => self.vpn_action_inner(VpnAction::Cancel),
                },
                _ => {}
            },
            Kind::Picker {
                len,
                focus,
                footer_focus,
                is_import,
            } => match key {
                Key::Back => self.vpn_action_inner(VpnAction::Cancel),
                Key::Up => {
                    self.vpn_flow.with(|f| match &mut *f.borrow_mut() {
                        Some(VpnFlow::ServerPicker {
                            focus: cur,
                            footer_focus: ff,
                            ..
                        }) => {
                            if ff.take().is_none() && *cur > 0 {
                                *cur = cur.saturating_sub(1);
                            }
                        }
                        Some(VpnFlow::DnsPicker { focus: cur, .. }) if *cur > 0 => {
                            *cur = cur.saturating_sub(1);
                        }
                        _ => {}
                    });
                    self.vpn_version.update(|v| *v = v.wrapping_add(1));
                }
                Key::Down => {
                    self.vpn_flow.with(|f| match &mut *f.borrow_mut() {
                        Some(VpnFlow::ServerPicker {
                            focus: cur,
                            footer_focus: ff,
                            ..
                        }) => {
                            if ff.is_none() {
                                if *cur + 1 < len {
                                    *cur += 1;
                                } else if is_import {
                                    *ff = Some(2);
                                }
                            }
                        }
                        Some(VpnFlow::DnsPicker { focus: cur, .. }) if *cur + 1 < len => {
                            *cur += 1;
                        }
                        _ => {}
                    });
                    self.vpn_version.update(|v| *v = v.wrapping_add(1));
                }
                Key::Left if is_import => {
                    if let Some(btn) = footer_focus
                        && btn > 0
                    {
                        self.vpn_flow.with(|f| {
                            if let Some(VpnFlow::ServerPicker {
                                footer_focus: ff, ..
                            }) = &mut *f.borrow_mut()
                            {
                                *ff = Some(btn - 1);
                            }
                        });
                        self.vpn_version.update(|v| *v = v.wrapping_add(1));
                    }
                }
                Key::Right if is_import => {
                    if let Some(btn) = footer_focus
                        && btn < 2
                    {
                        self.vpn_flow.with(|f| {
                            if let Some(VpnFlow::ServerPicker {
                                footer_focus: ff, ..
                            }) = &mut *f.borrow_mut()
                            {
                                *ff = Some(btn + 1);
                            }
                        });
                        self.vpn_version.update(|v| *v = v.wrapping_add(1));
                    }
                }
                Key::Ok => {
                    if is_import {
                        match footer_focus {
                            Some(0) => self.vpn_action_inner(VpnAction::Cancel),
                            Some(1) => {
                                self.vpn_action_inner(VpnAction::SaveImport { turn_on: false })
                            }
                            Some(2) => {
                                self.vpn_action_inner(VpnAction::SaveImport { turn_on: true })
                            }
                            None => {
                                // Select server and move D-pad focus to the action bar so the
                                // user can choose Save (VPN off), Save and turn on, or Cancel.
                                self.vpn_action_inner(VpnAction::PickServer(focus));
                                self.vpn_flow.with(|f| {
                                    if let Some(VpnFlow::ServerPicker {
                                        footer_focus: ff, ..
                                    }) = &mut *f.borrow_mut()
                                    {
                                        *ff = Some(2);
                                    }
                                });
                                self.vpn_version.update(|v| *v = v.wrapping_add(1));
                            }
                            _ => {}
                        }
                    } else {
                        self.vpn_action_inner(VpnAction::PickServer(focus));
                    }
                }
                _ => {}
            },
        }
    }
}
