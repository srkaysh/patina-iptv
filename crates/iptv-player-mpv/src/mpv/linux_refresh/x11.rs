//! X11 RandR. Change only the active output's scan rate. Both requests
//! use the server's timestamps so a concurrent configuration wins.
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _, ModeFlag, ModeInfo, SetConfig};
use x11rb::protocol::xproto::ConnectionExt as _;

use super::super::refresh::select;

#[derive(Clone, Copy, PartialEq)]
struct Mode {
    id: randr::Mode,
    size: (u16, u16),
    hz: f64,
}

impl Mode {
    fn read(mode: &ModeInfo) -> Option<Self> {
        let unsupported = ModeFlag::INTERLACE
            | ModeFlag::DOUBLE_SCAN
            | ModeFlag::DOUBLE_CLOCK
            | ModeFlag::HALVE_CLOCK;
        if u32::from(mode.mode_flags & unsupported) != 0
            || mode.width == 0
            || mode.height == 0
            || mode.dot_clock == 0
            || mode.htotal == 0
            || mode.vtotal == 0
        {
            return None;
        }
        Some(Self {
            id: mode.id,
            size: (mode.width, mode.height),
            hz: f64::from(mode.dot_clock) / (f64::from(mode.htotal) * f64::from(mode.vtotal)),
        })
    }
}

pub(in crate::mpv) struct Saved {
    connector: String,
    output: randr::Output,
    crtc: randr::Crtc,
    original: Mode,
    applied: Mode,
}

struct Monitor {
    output: randr::Output,
    crtc: randr::Crtc,
    config: randr::GetCrtcInfoReply,
    timestamp: u32,
    config_timestamp: u32,
    modes: Vec<Mode>,
}

impl Monitor {
    fn read(conn: &impl Connection, screen: usize, connector: &str) -> Option<Self> {
        if connector.is_empty()
            || connector.starts_with("XWAYLAND")
            || conn
                .query_extension(b"XWAYLAND")
                .ok()?
                .reply()
                .ok()?
                .present
        {
            return None;
        }
        let root = conn.setup().roots.get(screen)?.root;
        let resources = conn
            .randr_get_screen_resources_current(root)
            .ok()?
            .reply()
            .ok()?;
        let stamp = resources.config_timestamp;
        for output in resources.outputs {
            let info = conn
                .randr_get_output_info(output, stamp)
                .ok()?
                .reply()
                .ok()?;
            if info.status != SetConfig::SUCCESS || info.name != connector.as_bytes() {
                continue;
            }
            if info.connection != randr::Connection::CONNECTED || info.crtc == 0 {
                return None;
            }
            let read_crtc = |id| {
                let config = conn.randr_get_crtc_info(id, stamp).ok()?.reply().ok()?;
                (config.status == SetConfig::SUCCESS).then_some(config)
            };
            let config = read_crtc(info.crtc)?;
            // Mirroring can share a CRTC or place two active CRTCs at the same origin.
            if config.outputs != [output] {
                return None;
            }
            for id in resources.crtcs.into_iter().filter(|&id| id != info.crtc) {
                let other = read_crtc(id)?;
                if other.mode != 0 && (other.x, other.y) == (config.x, config.y) {
                    return None;
                }
            }
            let modes = resources
                .modes
                .iter()
                .filter(|m| info.modes.contains(&m.id))
                .filter_map(Mode::read)
                .collect();
            return Some(Self {
                output,
                crtc: info.crtc,
                config,
                timestamp: resources.timestamp,
                config_timestamp: stamp,
                modes,
            });
        }
        None
    }

    fn plan(&self, connector: &str, fps: f64) -> Option<Saved> {
        let original = *self.modes.iter().find(|m| m.id == self.config.mode)?;
        let mut choices = self.modes.iter().filter(|m| m.size == original.size);
        let hz = select(fps, original.hz, choices.clone().map(|m| m.hz))?;
        let applied = *choices.find(|m| m.hz == hz)?;
        Some(Saved {
            connector: connector.to_owned(),
            output: self.output,
            crtc: self.crtc,
            original,
            applied,
        })
    }

    fn can_restore(&self, saved: &Saved) -> bool {
        self.output == saved.output
            && self.crtc == saved.crtc
            && self.config.mode == saved.applied.id
            && self.modes.contains(&saved.applied)
            && self.modes.contains(&saved.original)
    }

    fn switch(&self, conn: &impl Connection, target: Mode) -> Option<()> {
        let reply = conn
            .randr_set_crtc_config(
                self.crtc,
                self.timestamp,
                self.config_timestamp,
                self.config.x,
                self.config.y,
                target.id,
                self.config.rotation,
                &self.config.outputs,
            )
            .ok()?
            .reply()
            .ok()?;
        (reply.status == SetConfig::SUCCESS).then_some(())
    }
}

impl Saved {
    pub(super) fn hz(&self) -> f64 {
        self.applied.hz
    }

    #[cfg(test)]
    pub(super) fn dummy() -> Self {
        Self {
            connector: String::new(),
            output: 1,
            crtc: 2,
            original: Mode {
                id: 3,
                size: (1920, 1080),
                hz: 59.94,
            },
            applied: Mode {
                id: 5,
                size: (1920, 1080),
                hz: 50.0,
            },
        }
    }
}

fn apply_on(
    conn: &impl Connection,
    screen: usize,
    connector: &str,
    fps: f64,
    current_request: &dyn Fn() -> bool,
) -> Option<Saved> {
    let monitor = Monitor::read(conn, screen, connector)?;
    let saved = monitor.plan(connector, fps)?;
    if !current_request() {
        return None;
    }
    monitor.switch(conn, saved.applied)?;
    Some(saved)
}

fn restore_on(conn: &impl Connection, screen: usize, saved: Saved) -> bool {
    Monitor::read(conn, screen, &saved.connector).is_some_and(|monitor| {
        monitor.can_restore(&saved) && monitor.switch(conn, saved.original).is_some()
    })
}

pub(super) fn apply(
    connector: &str,
    fps: f64,
    current_request: &dyn Fn() -> bool,
) -> Option<Saved> {
    if connector.is_empty() {
        return None;
    }
    let (conn, screen) = x11rb::connect(None).ok()?;
    apply_on(&conn, screen, connector, fps, current_request)
}

pub(super) fn restore(saved: Saved) -> bool {
    if saved.connector.is_empty() {
        return false;
    }
    let Ok((conn, screen)) = x11rb::connect(None) else {
        return false;
    };
    restore_on(&conn, screen, saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> Monitor {
        Monitor {
            output: 1,
            crtc: 2,
            config: randr::GetCrtcInfoReply {
                mode: 3,
                ..Default::default()
            },
            timestamp: 1,
            config_timestamp: 2,
            modes: vec![
                Mode {
                    id: 3,
                    size: (1920, 1080),
                    hz: 59.94,
                },
                Mode {
                    id: 4,
                    size: (3840, 2160),
                    hz: 50.0,
                },
                Mode {
                    id: 5,
                    size: (1920, 1080),
                    hz: 50.0,
                },
            ],
        }
    }

    #[test]
    fn filters_unsupported_timings_and_preserves_fractional_rates() {
        let mut info = ModeInfo {
            width: 1920,
            height: 1080,
            dot_clock: 148_352_000,
            htotal: 2200,
            vtotal: 1125,
            ..Default::default()
        };
        assert!((Mode::read(&info).unwrap().hz - 59.94).abs() < 0.001);
        info.mode_flags = ModeFlag::INTERLACE | ModeFlag::HSYNC_POSITIVE;
        assert!(Mode::read(&info).is_none());
        assert!(Mode::read(&ModeInfo::default()).is_none());
    }

    #[test]
    fn keeps_resolution_and_requires_exact_applied_mode_for_restore() {
        let mut monitor = monitor();
        let saved = monitor.plan("DP-1", 50.0).unwrap();
        assert_eq!(saved.applied.id, 5);
        assert!(!monitor.can_restore(&saved));
        monitor.config.mode = 5;
        assert!(monitor.can_restore(&saved));
        monitor.output = 8;
        assert!(!monitor.can_restore(&saved));
        monitor.output = 1;
        monitor.modes.pop();
        assert!(!monitor.can_restore(&saved));
        monitor.config.mode = 3;
        assert!(monitor.plan("DP-1", 50.0).is_none());
    }

    #[derive(Clone, Copy)]
    struct MockX11Config {
        xwayland_ext: bool,
        disconnected: bool,
        shared_crtc: bool,
        mirrored_crtc: bool,
        current_mode: u32,
        set_status: SetConfig,
    }

    impl Default for MockX11Config {
        fn default() -> Self {
            Self {
                xwayland_ext: false,
                disconnected: false,
                shared_crtc: false,
                mirrored_crtc: false,
                current_mode: 3,
                set_status: SetConfig::SUCCESS,
            }
        }
    }

    fn spawn_mock_x11(
        cfg: MockX11Config,
    ) -> (
        x11rb::rust_connection::RustConnection,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        use std::thread;
        use x11rb::protocol::xproto::{
            QUERY_EXTENSION_REQUEST, QueryExtensionReply, Screen, Setup,
        };
        use x11rb::rust_connection::{DefaultStream, RustConnection};
        use x11rb::x11_utils::Serialize;

        let (client, mut server) = UnixStream::pair().unwrap();
        let handle = thread::spawn(move || {
            // Read X11 client setup request: 12-byte header + padded auth name & data
            let mut hdr = [0u8; 12];
            server.read_exact(&mut hdr).unwrap();
            let name_len = u16::from_ne_bytes([hdr[6], hdr[7]]) as usize;
            let data_len = u16::from_ne_bytes([hdr[8], hdr[9]]) as usize;
            let pad = |n: usize| (n + 3) & !3;
            let mut auth = vec![0u8; pad(name_len) + pad(data_len)];
            server.read_exact(&mut auth).unwrap();

            let setup = Setup {
                status: 1,
                protocol_major_version: 11,
                protocol_minor_version: 0,
                length: 0,
                release_number: 1,
                resource_id_base: 0x0020_0000,
                resource_id_mask: 0x001f_ffff,
                motion_buffer_size: 0,
                maximum_request_length: 65535,
                image_byte_order: x11rb::protocol::xproto::ImageOrder::LSB_FIRST,
                bitmap_format_bit_order: x11rb::protocol::xproto::ImageOrder::LSB_FIRST,
                bitmap_format_scanline_unit: 32,
                bitmap_format_scanline_pad: 32,
                min_keycode: 8,
                max_keycode: 255,
                vendor: b"mock".to_vec(),
                pixmap_formats: vec![],
                roots: vec![Screen {
                    root: 1,
                    ..Default::default()
                }],
            };
            let mut setup_bytes = setup.serialize();
            while !setup_bytes.len().is_multiple_of(4) {
                setup_bytes.push(0);
            }
            // Fix up Setup::length (u16 at bytes 6..8, in 4-byte units after the 8-byte header).
            let setup_len = ((setup_bytes.len() - 8) / 4) as u16;
            setup_bytes[6..8].copy_from_slice(&setup_len.to_ne_bytes());
            server.write_all(&setup_bytes).unwrap();

            const RANDR_MAJOR: u8 = 140;
            let mut seq = 0u16;
            let mut req_hdr = [0u8; 4];
            while server.read_exact(&mut req_hdr).is_ok() {
                seq = seq.wrapping_add(1);
                let major = req_hdr[0];
                let minor = req_hdr[1];
                let len_words = u16::from_ne_bytes([req_hdr[2], req_hdr[3]]) as usize;
                let mut body = vec![0u8; len_words.saturating_sub(1) * 4];
                server.read_exact(&mut body).unwrap();

                let mut reply = if major == QUERY_EXTENSION_REQUEST {
                    let n = u16::from_ne_bytes([body[0], body[1]]) as usize;
                    let name = &body[4..4 + n];
                    let (present, opcode) = match name {
                        b"RANDR" => (true, RANDR_MAJOR),
                        b"XWAYLAND" => (cfg.xwayland_ext, 0),
                        _ => (false, 0),
                    };
                    QueryExtensionReply {
                        sequence: seq,
                        length: 0,
                        present,
                        major_opcode: opcode,
                        first_event: 0,
                        first_error: 0,
                    }
                    .serialize()
                    .to_vec()
                } else if major == RANDR_MAJOR {
                    match minor {
                        randr::GET_SCREEN_RESOURCES_CURRENT_REQUEST => {
                            randr::GetScreenResourcesCurrentReply {
                                sequence: seq,
                                length: 0,
                                timestamp: 10,
                                config_timestamp: 20,
                                crtcs: vec![2, 9],
                                outputs: vec![100, 1],
                                modes: vec![
                                    ModeInfo {
                                        id: 3,
                                        width: 1920,
                                        height: 1080,
                                        dot_clock: 148_352_000,
                                        htotal: 2200,
                                        vtotal: 1125,
                                        ..Default::default()
                                    },
                                    ModeInfo {
                                        id: 5,
                                        width: 1920,
                                        height: 1080,
                                        dot_clock: 148_500_000,
                                        htotal: 2640,
                                        vtotal: 1125,
                                        ..Default::default()
                                    },
                                ],
                                names: vec![],
                            }
                            .serialize()
                        }
                        randr::GET_OUTPUT_INFO_REQUEST => {
                            let output = u32::from_ne_bytes(body[0..4].try_into().unwrap());
                            if output == 100 {
                                randr::GetOutputInfoReply {
                                    status: SetConfig::SUCCESS,
                                    sequence: seq,
                                    length: 0,
                                    timestamp: 10,
                                    crtc: 9,
                                    mm_width: 0,
                                    mm_height: 0,
                                    connection: randr::Connection::CONNECTED,
                                    subpixel_order: Default::default(),
                                    num_preferred: 0,
                                    crtcs: vec![9],
                                    modes: vec![3],
                                    clones: vec![],
                                    name: b"HDMI-1".to_vec(),
                                }
                                .serialize()
                            } else {
                                randr::GetOutputInfoReply {
                                    status: SetConfig::SUCCESS,
                                    sequence: seq,
                                    length: 0,
                                    timestamp: 10,
                                    crtc: 2,
                                    mm_width: 0,
                                    mm_height: 0,
                                    connection: if cfg.disconnected {
                                        randr::Connection::DISCONNECTED
                                    } else {
                                        randr::Connection::CONNECTED
                                    },
                                    subpixel_order: Default::default(),
                                    num_preferred: 0,
                                    crtcs: vec![2],
                                    modes: vec![3, 5],
                                    clones: vec![],
                                    name: b"DP-1".to_vec(),
                                }
                                .serialize()
                            }
                        }
                        randr::GET_CRTC_INFO_REQUEST => {
                            let crtc = u32::from_ne_bytes(body[0..4].try_into().unwrap());
                            if crtc == 2 {
                                randr::GetCrtcInfoReply {
                                    status: SetConfig::SUCCESS,
                                    sequence: seq,
                                    length: 0,
                                    timestamp: 10,
                                    x: 0,
                                    y: 0,
                                    width: 1920,
                                    height: 1080,
                                    mode: cfg.current_mode,
                                    rotation: randr::Rotation::ROTATE0,
                                    rotations: randr::Rotation::ROTATE0,
                                    outputs: if cfg.shared_crtc {
                                        vec![1, 100]
                                    } else {
                                        vec![1]
                                    },
                                    possible: vec![1],
                                }
                                .serialize()
                            } else {
                                randr::GetCrtcInfoReply {
                                    status: SetConfig::SUCCESS,
                                    sequence: seq,
                                    length: 0,
                                    timestamp: 10,
                                    x: if cfg.mirrored_crtc { 0 } else { 1920 },
                                    y: 0,
                                    width: 1920,
                                    height: 1080,
                                    mode: 3,
                                    rotation: randr::Rotation::ROTATE0,
                                    rotations: randr::Rotation::ROTATE0,
                                    outputs: vec![100],
                                    possible: vec![100],
                                }
                                .serialize()
                            }
                        }
                        randr::SET_CRTC_CONFIG_REQUEST => randr::SetCrtcConfigReply {
                            status: cfg.set_status,
                            sequence: seq,
                            length: 0,
                            timestamp: 11,
                        }
                        .serialize()
                        .to_vec(),
                        _ => break,
                    }
                } else {
                    break;
                };

                while reply.len() < 32 || !reply.len().is_multiple_of(4) {
                    reply.push(0);
                }
                // Fix up generic reply length (u32 at bytes 4..8, extra 4-byte units beyond 32).
                let extra = ((reply.len() - 32) / 4) as u32;
                reply[4..8].copy_from_slice(&extra.to_ne_bytes());
                let _ = server.write_all(&reply);
            }
        });
        let (stream, _) = DefaultStream::from_unix_stream(client).unwrap();
        (
            RustConnection::connect_to_stream(stream, 0).unwrap(),
            handle,
        )
    }

    #[test]
    fn x11_protocol_apply_restore_and_guards() {
        let (conn, server) = spawn_mock_x11(MockX11Config::default());
        assert!(Monitor::read(&conn, 0, "").is_none());
        assert!(Monitor::read(&conn, 0, "XWAYLAND0").is_none());
        assert!(Monitor::read(&conn, 0, "UNKNOWN").is_none());

        let saved = apply_on(&conn, 0, "DP-1", 50.0, &|| true).unwrap();
        assert!((saved.hz() - 50.0).abs() < 0.001);
        assert!(apply_on(&conn, 0, "DP-1", 50.0, &|| false).is_none());
        drop(conn);
        server.join().unwrap();

        let (conn_restore, server) = spawn_mock_x11(MockX11Config {
            current_mode: 5,
            ..Default::default()
        });
        assert!(restore_on(&conn_restore, 0, saved));
        drop(conn_restore);
        server.join().unwrap();

        for cfg in [
            MockX11Config {
                xwayland_ext: true,
                ..Default::default()
            },
            MockX11Config {
                disconnected: true,
                ..Default::default()
            },
            MockX11Config {
                shared_crtc: true,
                ..Default::default()
            },
            MockX11Config {
                mirrored_crtc: true,
                ..Default::default()
            },
            MockX11Config {
                set_status: SetConfig::INVALID_TIME,
                ..Default::default()
            },
        ] {
            let (conn, server) = spawn_mock_x11(cfg);
            assert!(apply_on(&conn, 0, "DP-1", 50.0, &|| true).is_none());
            drop(conn);
            server.join().unwrap();
        }
    }
}
