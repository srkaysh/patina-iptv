//! One short-lived wlr-output-management connection per change. The protocol
//! requires a complete configuration, so always rebuild it from live state.
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
    protocol::{wl_callback, wl_output::Transform, wl_registry},
};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1 as ConfigHead,
    zwlr_output_configuration_v1::{self as config, ZwlrOutputConfigurationV1 as Config},
    zwlr_output_head_v1::{self as head, ZwlrOutputHeadV1 as Head},
    zwlr_output_manager_v1::{self as manager, ZwlrOutputManagerV1 as Manager},
    zwlr_output_mode_v1::{self as mode, ZwlrOutputModeV1 as Mode},
};

use super::super::refresh::select;

#[derive(Clone, Default, PartialEq)]
struct Monitor {
    name: String,
    make: String,
    model: String,
    serial: String,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Timing {
    size: (i32, i32),
    millihertz: i32,
}

impl Timing {
    fn hz(self) -> f64 {
        f64::from(self.millihertz) / 1000.0
    }
}

pub(in crate::mpv) struct Saved {
    monitor: Monitor,
    original: Timing,
    applied: Timing,
}

enum Request<'a> {
    Apply(f64),
    Restore(&'a Saved),
}

impl Request<'_> {
    fn plan(&self, monitor: &Monitor, current: Timing, modes: &[Timing]) -> Option<Timing> {
        if current.size.0 <= 0
            || current.size.1 <= 0
            || current.millihertz <= 0
            || !modes.contains(&current)
        {
            return None;
        }
        let mut choices = modes
            .iter()
            .filter(|t| t.size == current.size && t.millihertz > 0);
        let hz = match self {
            Self::Apply(fps) => select(*fps, current.hz(), choices.clone().map(|t| t.hz()))?,
            Self::Restore(saved) if *monitor == saved.monitor && current == saved.applied => {
                saved.original.hz()
            }
            Self::Restore(_) => return None,
        };
        choices.find(|t| t.hz() == hz).copied()
    }
}

impl Saved {
    pub(super) fn hz(&self) -> f64 {
        self.applied.hz()
    }

    #[cfg(test)]
    pub(super) fn dummy() -> Self {
        Self {
            monitor: Monitor::default(),
            original: Timing {
                size: (1920, 1080),
                millihertz: 59940,
            },
            applied: Timing {
                size: (1920, 1080),
                millihertz: 50000,
            },
        }
    }
}

pub(super) fn apply(
    connector: &str,
    fps: f64,
    current_request: &dyn Fn() -> bool,
) -> Option<Saved> {
    change(connector, Request::Apply(fps), current_request)
}

pub(super) fn restore(saved: Saved) -> bool {
    change(&saved.monitor.name, Request::Restore(&saved), &|| true).is_some()
}

#[derive(Default)]
struct Output {
    monitor: Monitor,
    enabled: Option<bool>,
    current: Option<Mode>,
    modes: Vec<Mode>,
    position: Option<(i32, i32)>,
    scale: Option<f64>,
    transform: Option<Transform>,
    adaptive: Option<head::AdaptiveSyncState>,
}

#[derive(Default)]
struct State {
    registry_done: bool,
    manager: Option<Manager>,
    serial: Option<u32>,
    outputs: HashMap<Head, Output>,
    timings: HashMap<Mode, Timing>,
    stale: bool,
    success: Option<bool>,
}

fn change(
    connector: &str,
    request: Request<'_>,
    current_request: &dyn Fn() -> bool,
) -> Option<Saved> {
    // WAYLAND_SOCKET is a single inherited fd owned by the UI.
    if std::env::var_os("WAYLAND_SOCKET").is_some() || connector.is_empty() {
        return None;
    }
    let conn = Connection::connect_to_env().ok()?;
    change_on(conn, connector, request, current_request)
}

fn change_on(
    conn: Connection,
    connector: &str,
    request: Request<'_>,
    current_request: &dyn Fn() -> bool,
) -> Option<Saved> {
    let mut queue = conn.new_event_queue();
    let handle = queue.handle();
    conn.display().get_registry(&handle, ());
    conn.display().sync(&handle, ());
    let mut state = State::default();
    state.wait(&mut queue, |s| {
        s.serial.is_some() || (s.registry_done && s.manager.is_none())
    })?;
    let (target, output) = state
        .outputs
        .iter()
        .find(|(_, o)| o.monitor.name == connector)?;
    if state.stale
        || !output.enabled?
        || state.outputs.iter().any(|(head, other)| {
            head != target && other.enabled == Some(true) && other.position == output.position
        })
    {
        return None;
    }
    let original = *state.timings.get(output.current.as_ref()?)?;
    let choices = output
        .modes
        .iter()
        .filter_map(|m| state.timings.get(m).copied())
        .collect::<Vec<_>>();
    let applied = request.plan(&output.monitor, original, &choices)?;
    let mode = output
        .modes
        .iter()
        .find(|&m| state.timings.get(m) == Some(&applied))?;
    let monitor = output.monitor.clone();

    let config = state
        .manager
        .as_ref()?
        .create_configuration(state.serial?, &handle, ());
    for (head, output) in &state.outputs {
        if !output.enabled? {
            config.disable_head(head);
            continue;
        }
        let settings = config.enable_head(head, &handle, ());
        settings.set_mode(if head == target {
            mode
        } else {
            output.current.as_ref()?
        });
        let (x, y) = output.position?;
        settings.set_position(x, y);
        settings.set_scale(output.scale?);
        settings.set_transform(output.transform?);
        if let Some(adaptive) = output.adaptive {
            settings.set_adaptive_sync(adaptive);
        }
    }
    if !current_request() {
        return None;
    }
    config.apply();
    queue.flush().ok()?;
    let _ = state.wait(&mut queue, |s| s.success.is_some());
    config.destroy();
    // If we lost the reply after sending an apply, keep the restore token.
    // The next read must still verify the monitor and exact mode we requested.
    state
        .success
        .unwrap_or(matches!(request, Request::Apply(_)))
        .then_some(Saved {
            monitor,
            original,
            applied,
        })
}

impl State {
    // A stalled compositor must not hold up the worker on shutdown.
    fn wait(&mut self, queue: &mut EventQueue<Self>, done: impl Fn(&Self) -> bool) -> Option<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            queue.dispatch_pending(self).ok()?;
            if done(self) {
                return Some(());
            }
            if self.stale {
                return None;
            }
            queue.flush().ok()?;
            let timeout = deadline.checked_duration_since(Instant::now())?;
            let Some(guard) = queue.prepare_read() else {
                continue;
            };
            let mut fd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: poll borrows one initialized entry and the read guard keeps its fd open.
            if unsafe { libc::poll(&mut fd, 1, timeout.as_millis() as i32) } <= 0 {
                return None;
            }
            guard.read().ok()?;
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == Manager::interface().name
            && version >= 2
        {
            s.manager = Some(registry.bind(name, version.min(4), handle, ()));
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        s.registry_done = true;
    }
}

impl Dispatch<Manager, ()> for State {
    event_created_child!(State, Manager, [manager::EVT_HEAD_OPCODE => (Head, ())]);
    fn event(
        s: &mut Self,
        _: &Manager,
        event: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            manager::Event::Head { head } => {
                s.outputs.entry(head).or_default();
            }
            manager::Event::Done { serial } => s.serial = Some(serial),
            manager::Event::Finished => s.stale = true,
            _ => {}
        }
    }
}

impl Dispatch<Head, ()> for State {
    event_created_child!(State, Head, [head::EVT_MODE_OPCODE => (Mode, ())]);
    fn event(
        s: &mut Self,
        head: &Head,
        event: head::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use head::Event::*;
        let Some(o) = s.outputs.get_mut(head) else {
            return;
        };
        match event {
            Name { name } => o.monitor.name = name,
            Make { make } => o.monitor.make = make,
            Model { model } => o.monitor.model = model,
            SerialNumber { serial_number } => o.monitor.serial = serial_number,
            Enabled { enabled } => o.enabled = Some(enabled != 0),
            CurrentMode { mode } => o.current = Some(mode),
            Mode { mode } => o.modes.push(mode),
            Position { x, y } => o.position = Some((x, y)),
            Transform { transform } => o.transform = transform.into_result().ok(),
            Scale { scale } => o.scale = Some(scale),
            AdaptiveSync { state } => o.adaptive = state.into_result().ok(),
            Finished => s.stale = true,
            _ => {}
        }
    }
}

impl Dispatch<Mode, ()> for State {
    fn event(
        s: &mut Self,
        mode: &Mode,
        event: mode::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let timing = s.timings.entry(mode.clone()).or_default();
        match event {
            mode::Event::Size { width, height } => timing.size = (width, height),
            mode::Event::Refresh { refresh } => timing.millihertz = refresh,
            mode::Event::Finished => s.stale = true,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore ConfigHead);
impl Dispatch<Config, ()> for State {
    fn event(
        s: &mut Self,
        _: &Config,
        event: config::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        s.success = Some(matches!(event, config::Event::Succeeded));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::thread;

    fn wl_msg(obj: u32, opcode: u16, payload: &[u8]) -> Vec<u8> {
        let len = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(len as usize);
        out.extend_from_slice(&obj.to_ne_bytes());
        out.extend_from_slice(&((len << 16) | u32::from(opcode)).to_ne_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn wl_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_ne_bytes());
    }

    fn wl_i32(buf: &mut Vec<u8>, v: i32) {
        buf.extend_from_slice(&v.to_ne_bytes());
    }

    fn wl_str(buf: &mut Vec<u8>, s: &str) {
        let len = (s.len() + 1) as u32;
        wl_u32(buf, len);
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
    }

    fn read_msg(stream: &mut UnixStream) -> Option<(u32, u16, Vec<u8>)> {
        let mut hdr = [0u8; 8];
        stream.read_exact(&mut hdr).ok()?;
        let obj = u32::from_ne_bytes(hdr[0..4].try_into().unwrap());
        let word = u32::from_ne_bytes(hdr[4..8].try_into().unwrap());
        let size = (word >> 16) as usize;
        let opcode = (word & 0xffff) as u16;
        let mut payload = vec![0u8; size.saturating_sub(8)];
        stream.read_exact(&mut payload).ok()?;
        Some((obj, opcode, payload))
    }

    fn read_u32(payload: &[u8], offset: usize) -> u32 {
        u32::from_ne_bytes(payload[offset..offset + 4].try_into().unwrap())
    }

    #[derive(Clone, Copy)]
    enum ServerOutcome {
        Succeed,
        Fail,
        DropReply,
        NoManager,
        Mirrored,
        ManagerFinished,
        HeadFinished,
        ModeFinished,
    }

    struct HeadSpec<'a> {
        name: &'a str,
        enabled: bool,
        pos: (i32, i32),
        modes: &'a [(i32, i32, i32)],
        current_index: Option<usize>,
    }

    fn send_head(
        stream: &mut UnixStream,
        mgr_id: u32,
        next_id: &mut u32,
        spec: HeadSpec<'_>,
    ) -> (u32, Vec<u32>) {
        let head_id = *next_id;
        *next_id += 1;

        let mut p = Vec::new();
        wl_u32(&mut p, head_id);
        let _ = stream.write_all(&wl_msg(mgr_id, 0, &p));

        let mut p = Vec::new();
        wl_str(&mut p, spec.name);
        let _ = stream.write_all(&wl_msg(head_id, 0, &p));

        let mut p = Vec::new();
        wl_str(&mut p, "Acme");
        let _ = stream.write_all(&wl_msg(head_id, 10, &p));

        let mut p = Vec::new();
        wl_str(&mut p, "Monitor");
        let _ = stream.write_all(&wl_msg(head_id, 11, &p));

        let mut p = Vec::new();
        wl_str(&mut p, "SN-1");
        let _ = stream.write_all(&wl_msg(head_id, 12, &p));

        let mut mode_ids = Vec::with_capacity(spec.modes.len());
        for &(w, h, mhz) in spec.modes {
            let mode_id = *next_id;
            *next_id += 1;
            mode_ids.push(mode_id);

            let mut p = Vec::new();
            wl_u32(&mut p, mode_id);
            let _ = stream.write_all(&wl_msg(head_id, 3, &p));

            let mut p = Vec::new();
            wl_i32(&mut p, w);
            wl_i32(&mut p, h);
            let _ = stream.write_all(&wl_msg(mode_id, 0, &p));

            let mut p = Vec::new();
            wl_i32(&mut p, mhz);
            let _ = stream.write_all(&wl_msg(mode_id, 1, &p));
        }

        let mut p = Vec::new();
        wl_i32(&mut p, i32::from(spec.enabled));
        let _ = stream.write_all(&wl_msg(head_id, 4, &p));

        if let Some(idx) = spec.current_index {
            let mut p = Vec::new();
            wl_u32(&mut p, mode_ids[idx]);
            let _ = stream.write_all(&wl_msg(head_id, 5, &p));
        }

        let mut p = Vec::new();
        wl_i32(&mut p, spec.pos.0);
        wl_i32(&mut p, spec.pos.1);
        let _ = stream.write_all(&wl_msg(head_id, 6, &p));

        let mut p = Vec::new();
        wl_i32(&mut p, 0); // Transform::Normal
        let _ = stream.write_all(&wl_msg(head_id, 7, &p));

        let mut p = Vec::new();
        wl_i32(&mut p, 256); // scale 1.0 in wl_fixed
        let _ = stream.write_all(&wl_msg(head_id, 8, &p));

        let mut p = Vec::new();
        wl_u32(&mut p, 0); // AdaptiveSyncState::Disabled
        let _ = stream.write_all(&wl_msg(head_id, 13, &p));

        (head_id, mode_ids)
    }

    fn spawn_mock_wayland(
        outcome: ServerOutcome,
        current_is_applied: bool,
    ) -> (Connection, thread::JoinHandle<()>) {
        let (client, mut server) = UnixStream::pair().unwrap();
        let handle = thread::spawn(move || {
            let mut registry_id = 0u32;
            let mut mgr_id = 0u32;
            let mut cfg_id = 0u32;
            let mut next_id = 0xff00_0000u32;

            while let Some((obj, opcode, payload)) = read_msg(&mut server) {
                if obj == 1 && opcode == 1 {
                    // wl_display::get_registry
                    registry_id = read_u32(&payload, 0);
                    if !matches!(outcome, ServerOutcome::NoManager) {
                        let mut p = Vec::new();
                        wl_u32(&mut p, 1);
                        wl_str(&mut p, Manager::interface().name);
                        wl_u32(&mut p, 4);
                        let _ = server.write_all(&wl_msg(registry_id, 0, &p));
                    }
                } else if obj == 1 && opcode == 0 {
                    // wl_display::sync
                    let sync_id = read_u32(&payload, 0);
                    let mut p = Vec::new();
                    wl_u32(&mut p, 0);
                    let _ = server.write_all(&wl_msg(sync_id, 0, &p));
                    if matches!(outcome, ServerOutcome::NoManager) {
                        break;
                    }
                } else if obj == registry_id && opcode == 0 {
                    // wl_registry::bind(name, interface_str, version, new_id)
                    let str_len = read_u32(&payload, 4) as usize;
                    let padded = (str_len + 3) & !3;
                    mgr_id = read_u32(&payload, 8 + padded + 4);

                    let cur_idx = usize::from(current_is_applied);
                    let (head1, modes1) = send_head(
                        &mut server,
                        mgr_id,
                        &mut next_id,
                        HeadSpec {
                            name: "DP-1",
                            enabled: true,
                            pos: (0, 0),
                            modes: &[(1920, 1080, 59940), (1920, 1080, 50000)],
                            current_index: Some(cur_idx),
                        },
                    );
                    let second_pos = if matches!(outcome, ServerOutcome::Mirrored) {
                        (0, 0)
                    } else {
                        (1920, 0)
                    };
                    send_head(
                        &mut server,
                        mgr_id,
                        &mut next_id,
                        HeadSpec {
                            name: "HDMI-1",
                            enabled: true,
                            pos: second_pos,
                            modes: &[(1920, 1080, 60000)],
                            current_index: Some(0),
                        },
                    );
                    send_head(
                        &mut server,
                        mgr_id,
                        &mut next_id,
                        HeadSpec {
                            name: "DP-2",
                            enabled: false,
                            pos: (0, 0),
                            modes: &[],
                            current_index: None,
                        },
                    );

                    match outcome {
                        ServerOutcome::ManagerFinished => {
                            let _ = server.write_all(&wl_msg(mgr_id, 2, &[]));
                            break;
                        }
                        ServerOutcome::HeadFinished => {
                            let _ = server.write_all(&wl_msg(head1, 9, &[]));
                            break;
                        }
                        ServerOutcome::ModeFinished => {
                            let _ = server.write_all(&wl_msg(modes1[0], 3, &[]));
                            break;
                        }
                        _ => {
                            let mut p = Vec::new();
                            wl_u32(&mut p, 42);
                            let _ = server.write_all(&wl_msg(mgr_id, 1, &p));
                        }
                    }
                } else if obj == mgr_id && opcode == 0 {
                    // create_configuration(id, serial)
                    cfg_id = read_u32(&payload, 0);
                } else if obj == cfg_id && opcode == 2 {
                    // apply()
                    match outcome {
                        ServerOutcome::Succeed => {
                            let _ = server.write_all(&wl_msg(cfg_id, 0, &[]));
                        }
                        ServerOutcome::Fail => {
                            let _ = server.write_all(&wl_msg(cfg_id, 1, &[]));
                        }
                        ServerOutcome::DropReply => break,
                        _ => {}
                    }
                } else if obj == cfg_id && opcode == 4 {
                    // destroy()
                    break;
                }
            }
        });
        (Connection::from_socket(client).unwrap(), handle)
    }

    #[test]
    fn wayland_only_restores_an_owned_mode_on_the_original_monitor() {
        let monitor = Monitor {
            name: "DP-1".into(),
            serial: "001".into(),
            ..Default::default()
        };
        let original = Timing {
            size: (3840, 2160),
            millihertz: 59940,
        };
        let applied = Timing {
            millihertz: 50000,
            ..original
        };
        let small = Timing {
            size: (1920, 1080),
            ..applied
        };
        let request = Request::Apply(50.0);
        assert!(
            request
                .plan(&monitor, original, &[original, small])
                .is_none()
        );
        let modes = [original, small, applied];
        assert!(request.plan(&monitor, original, &modes) == Some(applied));
        let saved = Saved {
            monitor: monitor.clone(),
            original,
            applied,
        };
        assert!((saved.hz() - 50.0).abs() < 0.001);
        let restore = Request::Restore(&saved);
        assert!(restore.plan(&monitor, applied, &modes) == Some(original));
        assert!(restore.plan(&monitor, small, &modes).is_none());
        assert!(restore.plan(&monitor, applied, &[applied]).is_none());
        let replacement = Monitor {
            serial: "002".into(),
            ..monitor
        };
        assert!(restore.plan(&replacement, applied, &modes).is_none());
    }

    #[test]
    fn wayland_protocol_apply_restore_and_guards() {
        assert!(apply("", 50.0, &|| true).is_none());

        let (conn, server) = spawn_mock_wayland(ServerOutcome::Succeed, false);
        let saved = change_on(conn, "DP-1", Request::Apply(50.0), &|| true).unwrap();
        server.join().unwrap();
        assert!((saved.hz() - 50.0).abs() < 0.001);
        assert_eq!(saved.original.millihertz, 59940);

        let (conn, server) = spawn_mock_wayland(ServerOutcome::Succeed, true);
        assert!(change_on(conn, "DP-1", Request::Restore(&saved), &|| true).is_some());
        server.join().unwrap();

        let (conn, server) = spawn_mock_wayland(ServerOutcome::Fail, false);
        assert!(change_on(conn, "DP-1", Request::Apply(50.0), &|| true).is_none());
        server.join().unwrap();

        let (conn, server) = spawn_mock_wayland(ServerOutcome::DropReply, false);
        assert!(change_on(conn, "DP-1", Request::Apply(50.0), &|| true).is_some());
        server.join().unwrap();

        let (conn, server) = spawn_mock_wayland(ServerOutcome::DropReply, true);
        assert!(change_on(conn, "DP-1", Request::Restore(&saved), &|| true).is_none());
        server.join().unwrap();

        let (conn, server) = spawn_mock_wayland(ServerOutcome::Succeed, false);
        assert!(change_on(conn, "DP-1", Request::Apply(50.0), &|| false).is_none());
        server.join().unwrap();

        for outcome in [
            ServerOutcome::NoManager,
            ServerOutcome::Mirrored,
            ServerOutcome::ManagerFinished,
            ServerOutcome::HeadFinished,
            ServerOutcome::ModeFinished,
        ] {
            let (conn, server) = spawn_mock_wayland(outcome, false);
            assert!(change_on(conn, "DP-1", Request::Apply(50.0), &|| true).is_none());
            server.join().unwrap();
        }
    }
}
