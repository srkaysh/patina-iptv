//! End-to-end live handoff, prefetch, timestamp-reset, overlap, and lifecycle
//! regression tests against the real pinned libmpv and `LiveInput`.
//!
//! Uses purely synthetic numbered MPEG-TS segments whose solid RGB colors
//! uniquely identify each 1-second segment independently of container PTS/DTS,
//! verified via the surfaceless EGL framebuffer (`Gpu::pixel`).

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::json;

use super::{
    Answer, Gpu, PATIENCE, Player, Server, assert_played_to, clip, red, rig, serial, unavailable,
};

const SEG_W: usize = 64;
const SEG_H: usize = 36;
const SEG_FPS: usize = 25;

/// 17 high-contrast RGB colors on a 3x3x2 grid (step >= 104, skipping near-black
/// `(24, 24, 24)` so no numbered segment can collide with the black shutter).
fn segment_rgb(id: usize) -> [u8; 3] {
    assert!(id < 17, "synthetic segment id {id} out of palette range");
    let code = id + 1;
    let levels = [24u8, 128, 232];
    let b_levels = [24u8, 232];
    [
        levels[code % 3],
        levels[(code / 3) % 3],
        b_levels[(code / 9) % 2],
    ]
}

/// Decodes a rendered RGB framebuffer pixel to its synthetic segment id,
/// rejecting black shutter frames and ambiguous transition pixels.
fn decode_segment(px: [u8; 3], count: usize) -> Option<usize> {
    let mut best: Option<(usize, i32)> = None;
    for id in 0..count {
        let c = segment_rgb(id);
        let dr = i32::from(px[0]) - i32::from(c[0]);
        let dg = i32::from(px[1]) - i32::from(c[1]);
        let db = i32::from(px[2]) - i32::from(c[2]);
        let d2 = dr * dr + dg * dg + db * db;
        if best.is_none_or(|(_, best_d2)| d2 < best_d2) {
            best = Some((id, d2));
        }
    }
    // Tolerance 38 RGB units (grid spacing is >= 104).
    best.and_then(|(id, d2)| (d2 <= 38 * 38).then_some(id))
}

/// Generates `count` 1-second MPEG-TS segments with continuous timestamps and
/// 1-second forced keyframes using built-in `mpeg2video`/`mp2` encoders (same
/// codec baseline as `clip()`), each painted in its unique `segment_rgb(id)`.
fn numbered_ts_segments(dir: &Path, count: usize) -> Option<Vec<Vec<u8>>> {
    let pattern = dir.join("num_%03d.ts");
    let mut child = match Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            &format!("{SEG_W}x{SEG_H}"),
            "-r",
            &SEG_FPS.to_string(),
            "-i",
            "pipe:0",
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:sample_rate=48000:duration={count}"),
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-c:v",
            "mpeg2video",
            "-threads",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &SEG_FPS.to_string(),
            "-b:v",
            "250k",
            "-c:a",
            "mp2",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-b:a",
            "64k",
            "-f",
            "segment",
            "-segment_time",
            "1",
            "-segment_format",
            "mpegts",
            "-reset_timestamps",
            "0",
            "-mpegts_copyts",
            "1",
        ])
        .arg(&pattern)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => {
            unavailable("no ffmpeg");
            return None;
        }
    };

    // Drain stderr while feeding raw frames. Either pipe can fill first.
    let mut stdin = child.stdin.take().expect("piped ffmpeg input");
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            for id in 0..count {
                let frame = segment_rgb(id).repeat(SEG_W * SEG_H);
                for _ in 0..SEG_FPS {
                    if let Err(e) = stdin.write_all(&frame) {
                        assert_eq!(e.kind(), ErrorKind::BrokenPipe, "write frame: {e}");
                        return;
                    }
                }
            }
        });
        child.wait_with_output().expect("wait ffmpeg")
    });
    if !output.status.success() {
        unavailable(&format!(
            "ffmpeg: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
        return None;
    }

    let mut segments = Vec::with_capacity(count);
    for id in 0..count {
        let path = dir.join(format!("num_{id:03}.ts"));
        let bytes = std::fs::read(&path).expect("generated segment must exist");
        assert!(
            !bytes.is_empty() && bytes.len().is_multiple_of(188),
            "segment {id} must be non-empty 188-byte aligned TS"
        );
        segments.push(bytes);
    }
    Some(segments)
}

fn decode_ts_clock(buf: &[u8]) -> u64 {
    ((u64::from(buf[0] & 0x0e)) << 29)
        | (u64::from(buf[1]) << 22)
        | ((u64::from(buf[2] & 0xfe)) << 14)
        | (u64::from(buf[3]) << 7)
        | (u64::from(buf[4]) >> 1)
}

fn encode_ts_clock(buf: &mut [u8], val: u64) {
    let val = val & ((1u64 << 33) - 1);
    let prefix = buf[0] & 0xf0;
    buf[0] = prefix | ((((val >> 30) & 0x07) as u8) << 1) | 0x01;
    buf[1] = ((val >> 22) & 0xff) as u8;
    buf[2] = ((((val >> 15) & 0x7f) as u8) << 1) | 0x01;
    buf[3] = ((val >> 7) & 0xff) as u8;
    buf[4] = (((val & 0x7f) as u8) << 1) | 0x01;
}

/// Shifts all MPEG-TS PCR, PTS, and DTS fields in `data` by `delta_secs`
/// (90 kHz clock ticks) while leaving the video/audio elementary stream intact.
fn shift_ts_timestamps(data: &[u8], delta_secs: f64) -> Vec<u8> {
    let delta_90k = (delta_secs * 90_000.0).round() as i64;
    let mask = (1u64 << 33) - 1;
    let mut out = data.to_vec();
    for pkt in out.as_chunks_mut::<188>().0 {
        if pkt[0] != 0x47 {
            continue;
        }
        let pusi = (pkt[1] & 0x40) != 0;
        let afc = (pkt[3] >> 4) & 0x03;
        let mut payload_off = 4usize;
        if matches!(afc, 2 | 3) {
            let af_len = usize::from(pkt[4]);
            if af_len >= 7 && (pkt[5] & 0x10) != 0 {
                let pcr_base = (u64::from(pkt[6]) << 25)
                    | (u64::from(pkt[7]) << 17)
                    | (u64::from(pkt[8]) << 9)
                    | (u64::from(pkt[9]) << 1)
                    | (u64::from(pkt[10]) >> 7);
                let pcr_ext = ((u16::from(pkt[10] & 0x01)) << 8) | u16::from(pkt[11]);
                let shifted = (pcr_base as i64 + delta_90k).rem_euclid(1i64 << 33) as u64 & mask;
                pkt[6] = ((shifted >> 25) & 0xff) as u8;
                pkt[7] = ((shifted >> 17) & 0xff) as u8;
                pkt[8] = ((shifted >> 9) & 0xff) as u8;
                pkt[9] = ((shifted >> 1) & 0xff) as u8;
                pkt[10] = (((shifted & 0x01) as u8) << 7) | 0x7e | (((pcr_ext >> 8) & 0x01) as u8);
                pkt[11] = (pcr_ext & 0xff) as u8;
            }
            payload_off = 5 + af_len;
        }
        if matches!(afc, 1 | 3) && pusi && payload_off + 14 <= 188 {
            let p = payload_off;
            if pkt[p] == 0x00 && pkt[p + 1] == 0x00 && pkt[p + 2] == 0x01 {
                let sid = pkt[p + 3];
                if (0xc0..=0xef).contains(&sid) {
                    let flags = (pkt[p + 7] >> 6) & 0x03;
                    if flags == 2 && p + 14 <= 188 {
                        let pts = decode_ts_clock(&pkt[p + 9..p + 14]);
                        let shifted = (pts as i64 + delta_90k).rem_euclid(1i64 << 33) as u64;
                        encode_ts_clock(&mut pkt[p + 9..p + 14], shifted);
                    } else if flags == 3 && p + 19 <= 188 {
                        let pts = decode_ts_clock(&pkt[p + 9..p + 14]);
                        let dts = decode_ts_clock(&pkt[p + 14..p + 19]);
                        let s_pts = (pts as i64 + delta_90k).rem_euclid(1i64 << 33) as u64;
                        let s_dts = (dts as i64 + delta_90k).rem_euclid(1i64 << 33) as u64;
                        encode_ts_clock(&mut pkt[p + 9..p + 14], s_pts);
                        encode_ts_clock(&mut pkt[p + 14..p + 19], s_dts);
                    }
                }
            }
        }
    }
    out
}

/// Scripted local HTTP server where each incoming GET receives the next
/// scripted response body.
struct ScriptedLiveServer {
    port: u16,
    stop: Arc<AtomicBool>,
    accept_times: Arc<Mutex<Vec<Instant>>>,
    connections: Arc<AtomicUsize>,
    accept_thread: Option<JoinHandle<()>>,
}

enum ConnPlan {
    /// Write bytes and immediately close (EOF).
    CloseAfter(Vec<u8>),
    /// Write bytes and keep the TCP socket open until server drop.
    HoldAfter(Vec<u8>),
    /// Write `initial`, wait until `gate` is released, write `mid`, wait until
    /// `pat_gate` is released, write `pat_refresh`, wait until `gate2` is
    /// released, then pace `tail` chunks at `interval` and hold open.
    ThreeStageGated {
        initial: Vec<u8>,
        gate: Arc<AtomicBool>,
        mid: Vec<u8>,
        pat_gate: Arc<AtomicBool>,
        pat_refresh: Vec<u8>,
        gate2: Arc<AtomicBool>,
        tail: Vec<Vec<u8>>,
        interval: Duration,
    },
}

impl ScriptedLiveServer {
    fn start(plans: Vec<ConnPlan>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind scripted live server");
        listener.set_nonblocking(true).expect("nonblocking accept");
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let accept_times = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(AtomicUsize::new(0));
        let plans = Arc::new(Mutex::new(std::collections::VecDeque::from(plans)));

        let stop_bg = stop.clone();
        let times_bg = accept_times.clone();
        let conns_bg = connections.clone();
        let accept_thread = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let plan = plans.lock().unwrap().pop_front();
                        times_bg.lock().unwrap().push(Instant::now());
                        conns_bg.fetch_add(1, Ordering::SeqCst);
                        let stop_conn = stop_bg.clone();
                        std::thread::spawn(move || serve_scripted(stream, plan, stop_conn));
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            stop,
            accept_times,
            connections,
            accept_thread: Some(accept_thread),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn connection_count(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    fn accept_time(&self, idx: usize) -> Option<Instant> {
        self.accept_times.lock().unwrap().get(idx).copied()
    }
}

impl Drop for ScriptedLiveServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

fn serve_scripted(mut stream: TcpStream, plan: Option<ConnPlan>, stop: Arc<AtomicBool>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut req = [0u8; 2048];
    let mut len = 0usize;
    while len < req.len() {
        let Ok(n) = stream.read(&mut req[len..]) else {
            return;
        };
        if n == 0 {
            return;
        }
        len += n;
        if req[..len].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let Some(plan) = plan else {
        let _ = stream.write_all(
            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        return;
    };
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    if stream.write_all(head).is_err() {
        return;
    }
    match plan {
        ConnPlan::CloseAfter(body) => {
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
        ConnPlan::HoldAfter(body) => {
            if stream.write_all(&body).is_err() {
                return;
            }
            let _ = stream.flush();
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        ConnPlan::ThreeStageGated {
            initial,
            gate,
            mid,
            pat_gate,
            pat_refresh,
            gate2,
            tail,
            interval,
        } => {
            if stream.write_all(&initial).is_err() || stream.flush().is_err() {
                return;
            }
            while !gate.load(Ordering::Acquire) && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if stop.load(Ordering::Relaxed)
                || stream.write_all(&mid).is_err()
                || stream.flush().is_err()
            {
                return;
            }
            while !pat_gate.load(Ordering::Acquire) && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if stop.load(Ordering::Relaxed)
                || stream.write_all(&pat_refresh).is_err()
                || stream.flush().is_err()
            {
                return;
            }
            while !gate2.load(Ordering::Acquire) && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            for chunk in tail {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                if stream.write_all(&chunk).is_err() || stream.flush().is_err() {
                    return;
                }
                let step_deadline = Instant::now() + interval;
                while Instant::now() < step_deadline && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Samples rendered segment IDs from the EGL framebuffer, collapsing
/// consecutive identical IDs into an ordered `(segment_id, entry_id, observed_at)`
/// sequence (requiring 2 consecutive matching samples to ignore single-frame
/// transition artifacts).
struct SequenceRecorder {
    seg_count: usize,
    pending: Option<(usize, usize)>,
    sequence: Vec<(usize, Option<i64>, Instant)>,
    entry_switched_at: Option<Instant>,
    initial_entry: Option<i64>,
}

impl SequenceRecorder {
    fn new(seg_count: usize, initial_entry: Option<i64>) -> Self {
        Self {
            seg_count,
            pending: None,
            sequence: Vec::new(),
            entry_switched_at: None,
            initial_entry,
        }
    }

    fn poll(&mut self, player: &mut Player, gpu: &Gpu) {
        player.turn(Some(gpu));
        let entry = player.inner.state.borrow().entry;
        let now = Instant::now();
        if self.entry_switched_at.is_none()
            && self.initial_entry.is_some()
            && entry.is_some()
            && entry != self.initial_entry
        {
            self.entry_switched_at = Some(now);
        }
        let px = player.draw(gpu);
        if let Some(id) = decode_segment(px, self.seg_count) {
            match self.pending {
                Some((prev, n)) if prev == id => {
                    self.pending = Some((id, n + 1));
                    if n + 1 == 2 && self.sequence.last().map(|(s, _, _)| *s) != Some(id) {
                        self.sequence.push((id, entry, now));
                    }
                }
                _ => {
                    self.pending = Some((id, 1));
                }
            }
        }
    }

    fn wait_until(
        &mut self,
        player: &mut Player,
        gpu: &Gpu,
        what: &str,
        done: impl Fn(&Self, &Player) -> bool,
    ) {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            self.poll(player, gpu);
            if done(self, player) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "timed out waiting for {what}; ids={:?}, entry={:?}, errors={:?}",
            self.ids(),
            player.inner.state.borrow().entry,
            player.events("error")
        );
    }

    fn ids(&self) -> Vec<usize> {
        self.sequence.iter().map(|(id, _, _)| *id).collect()
    }

    fn backward_jumps(&self) -> Vec<(usize, usize)> {
        let ids = self.ids();
        ids.windows(2)
            .filter_map(|w| (w[1] < w[0]).then_some((w[0], w[1])))
            .collect()
    }
}

fn concat_segments(segs: &[Vec<u8>], range: std::ops::Range<usize>) -> Vec<u8> {
    let mut out = Vec::new();
    for s in &segs[range] {
        out.extend_from_slice(s);
    }
    out
}

/// Live MPEG-TS handoff across EOF prefetches the spare BEFORE the current
/// entry finishes playing its buffered frames, hands over seamlessly without
/// errors, and renders strictly forward content with zero app-induced replay.
#[test]
fn live_handoff_prefetches_spare_and_preserves_forward_content_order() {
    let _serial = serial();
    let Some((dir, gpu)) = rig() else { return };
    let Some(segs) = numbered_ts_segments(dir.path(), 12) else {
        return;
    };

    // Connection 1 delivers 7s (>= MIN_BRIDGED=5s) then closes (EOF) while mpv
    // still has several seconds buffered, triggering prefetch-playlist for the
    // spare. Connection 2 continues seamlessly from segment 7..12.
    let server = ScriptedLiveServer::start(vec![
        ConnPlan::CloseAfter(concat_segments(&segs, 0..7)),
        ConnPlan::HoldAfter(concat_segments(&segs, 7..12)),
    ]);

    let mut player = Player::new();
    assert!(player.inner.create_render());
    player.set(
        "source",
        json!({"url": server.url("/live.ts"), "token": 101, "live": true, "publicOnly": false}),
    );
    player.wait_state(Some(&gpu), "ready");
    let first_entry = player.inner.state.borrow().entry.expect("initial entry");

    let mut rec = SequenceRecorder::new(12, Some(first_entry));
    rec.wait_until(
        &mut player,
        &gpu,
        "bridged handoff past segment 9",
        |r, _| r.entry_switched_at.is_some() && r.ids().iter().any(|&id| id >= 9),
    );

    let ids = rec.ids();
    let switched_at = rec
        .entry_switched_at
        .expect("live bridge must hand over to spare entry");
    let spare_opened_at = server
        .accept_time(1)
        .expect("spare connection must have been opened");

    assert!(
        spare_opened_at < switched_at,
        "prefetch-playlist should open the spare before the entry switch \
         (spare opened {:?} vs switch {:?})",
        spare_opened_at,
        switched_at
    );
    // Stronger prefetch proof: the original entry must still render buffered
    // content AFTER the spare connection was accepted by the server.
    assert!(
        rec.sequence
            .iter()
            .any(|&(id, entry, at)| entry == Some(first_entry) && id <= 6 && at > spare_opened_at),
        "original entry must keep rendering buffered segments after spare prefetch opened; \
         sequence={:?}",
        rec.sequence
            .iter()
            .map(|(id, e, _)| (id, e))
            .collect::<Vec<_>>()
    );
    assert!(
        player.events("error").is_empty(),
        "bridged live handoff must not report errors: {:?}",
        player.events("error")
    );
    assert!(
        rec.backward_jumps().is_empty(),
        "continuous handoff must not replay earlier segments; observed order: {ids:?}"
    );
    assert!(
        ids.iter().any(|&id| id <= 6) && ids.iter().any(|&id| id >= 9),
        "must observe content both before and after the handoff; observed order: {ids:?}"
    );
    // Verify no large content skip across the 6 -> 7 boundary.
    let boundary = ids
        .windows(2)
        .find(|w| w[0] <= 6 && w[1] >= 7)
        .expect("must cross the 6 -> 7 handoff boundary");
    assert!(
        boundary[1] - boundary[0] <= 2,
        "unexpected content skip across handoff boundary {:?} in {ids:?}",
        boundary
    );
}

/// A backward MPEG-TS timestamp reset on strictly forward content stays on the
/// same entry (no spurious second spare or bridge) and renders strictly forward
/// content without replay.
#[test]
fn timestamp_reset_without_replay_keeps_entry_and_forward_content_order() {
    let _serial = serial();
    let Some((dir, gpu)) = rig() else { return };
    let Some(segs) = numbered_ts_segments(dir.path(), 10) else {
        return;
    };

    // Segments 0..5 carry original PTS; segments 5..10 are strictly forward
    // content whose PCR/PTS/DTS are shifted backward by -4.0s.
    let mut body = concat_segments(&segs, 0..5);
    body.extend_from_slice(&shift_ts_timestamps(&concat_segments(&segs, 5..10), -4.0));

    let server = ScriptedLiveServer::start(vec![ConnPlan::HoldAfter(body)]);

    let mut player = Player::new();
    assert!(player.inner.create_render());
    player.set(
        "source",
        json!({"url": server.url("/ts-reset.ts"), "token": 102, "live": true, "publicOnly": false}),
    );
    player.wait_state(Some(&gpu), "ready");
    let first_entry = player.inner.state.borrow().entry.expect("initial entry");

    let mut rec = SequenceRecorder::new(10, Some(first_entry));
    rec.wait_until(
        &mut player,
        &gpu,
        "playback past timestamp reset to segment 8",
        |r, _| r.ids().iter().any(|&id| id >= 8),
    );

    let ids = rec.ids();
    assert_eq!(
        player.inner.state.borrow().entry,
        Some(first_entry),
        "timestamp-only reset must stay on the same entry"
    );
    assert_eq!(
        server.connection_count(),
        1,
        "timestamp-only reset on an open stream must not open a second connection"
    );
    let playlist_count = player
        .prop(c"playlist-count")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    assert!(
        playlist_count <= 2,
        "second playback-restart must not append a duplicate spare (playlist-count={playlist_count})"
    );
    assert!(
        rec.backward_jumps().is_empty(),
        "timestamp-only reset must not replay earlier content; observed order: {ids:?}"
    );
    assert!(
        ids.iter().any(|&id| id <= 4) && ids.iter().any(|&id| id >= 8),
        "must advance through and past the timestamp reset; observed order: {ids:?}"
    );
}

/// Deliberate overlapping segments sent by the spare connection are faithfully
/// rendered and detected by our content-order tracker (no heuristic
/// deduplication of legitimate footage), and playback advances past the overlap.
#[test]
fn deliberate_overlapping_spare_segments_are_observed_without_dedup() {
    let _serial = serial();
    let Some((dir, gpu)) = rig() else { return };
    let Some(segs) = numbered_ts_segments(dir.path(), 11) else {
        return;
    };

    // Connection 1 sends 0..7 (7s >= MIN_BRIDGED) and closes; Connection 2
    // deliberately overlaps by re-sending 3, 4, 5, 6 before continuing to 7..11.
    let server = ScriptedLiveServer::start(vec![
        ConnPlan::CloseAfter(concat_segments(&segs, 0..7)),
        ConnPlan::HoldAfter(concat_segments(&segs, 3..11)),
    ]);

    let mut player = Player::new();
    assert!(player.inner.create_render());
    player.set(
        "source",
        json!({"url": server.url("/overlap.ts"), "token": 103, "live": true, "publicOnly": false}),
    );
    player.wait_state(Some(&gpu), "ready");
    let first_entry = player.inner.state.borrow().entry.expect("initial entry");

    let mut rec = SequenceRecorder::new(11, Some(first_entry));
    rec.wait_until(
        &mut player,
        &gpu,
        "overlapping spare to bridge and advance past segment 8",
        |r, _| r.entry_switched_at.is_some() && r.ids().iter().any(|&id| id >= 8),
    );

    let ids = rec.ids();
    let new_entry = player.inner.state.borrow().entry;
    assert_ne!(new_entry, Some(first_entry));
    assert!(player.events("error").is_empty());
    let jumps = rec.backward_jumps();
    assert!(
        jumps.iter().any(|&(from, to)| from >= 5 && to <= 4),
        "deliberate upstream overlap must be rendered and observed (not deduplicated); \
         ids={ids:?}, jumps={jumps:?}"
    );
    assert!(
        rec.sequence
            .iter()
            .any(|&(id, entry, _)| entry == new_entry && id >= 8),
        "spare entry must advance beyond the replayed overlap into segment >= 8; sequence={:?}",
        rec.sequence
            .iter()
            .map(|(id, e, _)| (id, e))
            .collect::<Vec<_>>()
    );
}

/// End-to-end `iptv_net::live::LiveInput` (`LiveReader` cursor + cached PAT
/// prelude) streams live media to `Player`, and a second `LiveReader`
/// subscribed immediately after a fresh PAT-bearing segment is ingested
/// observes cached PAT-prefixed `pre_roll` bytes (`<= 512 KiB`) without waiting
/// for new upstream data, while playback continues strictly forward.
#[test]
fn live_input_cached_prelude_is_pat_aligned_and_bounded_during_playback() {
    let _serial = serial();
    let Some((dir, gpu)) = rig() else { return };
    let Some(segs) = numbered_ts_segments(dir.path(), 10) else {
        return;
    };

    // Stage 1: gate segments 2..5 until Player attaches so LiveInput::start
    // cannot drain ahead of playback.
    // Stage 2: after Player is already ready and rendering, release a fresh
    // PAT-bearing segment (`segs[5]`) behind `pat_gate` and confirm ingestion
    // via a watcher LiveReader before subscribing the prelude reader while
    // `gate2` holds `segs[6..10]` back. This removes any wall-clock dependence
    // on Player/EGL startup fitting within LiveInput's 2-second pre_roll window.
    let gate = Arc::new(AtomicBool::new(false));
    let pat_gate = Arc::new(AtomicBool::new(false));
    let gate2 = Arc::new(AtomicBool::new(false));
    let refresh_seg = segs[5].clone();
    let refresh_tail_pkt = refresh_seg[refresh_seg.len() - 188..].to_vec();
    let upstream = ScriptedLiveServer::start(vec![ConnPlan::ThreeStageGated {
        initial: concat_segments(&segs, 0..2),
        gate: gate.clone(),
        mid: concat_segments(&segs, 2..5),
        pat_gate: pat_gate.clone(),
        pat_refresh: refresh_seg,
        gate2: gate2.clone(),
        tail: segs[6..10].to_vec(),
        interval: Duration::from_millis(250),
    }]);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let live_input = runtime.block_on(async {
        let policy = iptv_net::playback::PlaybackPolicy {
            public_only: false,
            allow_private_fixture: true,
            ..Default::default()
        };
        iptv_net::live::LiveInput::start(&upstream.url("/feed.ts"), &[], policy)
            .await
            .expect("start LiveInput on synthetic upstream")
    });

    // Attach Player first, then release stage 1 (segments 2..5).
    let mut player = Player::new();
    assert!(player.inner.create_render());
    player.set(
        "source",
        json!({"url": live_input.url(), "token": 104, "live": true, "publicOnly": false}),
    );
    gate.store(true, Ordering::Release);
    player.wait_state(Some(&gpu), "ready");
    let first_entry = player.inner.state.borrow().entry;

    let mut rec = SequenceRecorder::new(10, first_entry);
    rec.wait_until(
        &mut player,
        &gpu,
        "initial LiveInput frame rendered",
        |r, _| !r.ids().is_empty(),
    );

    // Subscribe a watcher, release `pat_gate` (`segs[5]`), and wait until the
    // final packet of `segs[5]` has been ingested into LiveInput (refreshing
    // `pre_roll_at` just before we subscribe the prelude reader).
    let first_chunk = runtime.block_on(async {
        let mut ingested = live_input.subscribe();
        pat_gate.store(true, Ordering::Release);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let chunk = ingested.next().await.expect("watcher live reader ok");
                if chunk
                    .as_chunks::<188>()
                    .0
                    .iter()
                    .any(|pkt| pkt.as_slice() == refresh_tail_pkt.as_slice())
                {
                    break;
                }
            }
        })
        .await
        .expect("fresh PAT segment must be ingested into LiveInput");

        // `gate2` is still closed (no new upstream bytes arriving), so `next()`
        // can only return immediately from cached `pre_roll`.
        let mut reader = live_input.subscribe();
        tokio::time::timeout(Duration::from_secs(2), reader.next())
            .await
            .expect("cached prelude must arrive without waiting for gate2")
            .expect("live reader ok")
    });
    assert!(
        !first_chunk.is_empty() && first_chunk.len() <= 512 * 1024,
        "LiveReader prelude must remain bounded (got {} bytes)",
        first_chunk.len()
    );
    assert_eq!(first_chunk[0], 0x47, "prelude must start on TS packet sync");
    let pid = (u16::from(first_chunk[1] & 0x1f) << 8) | u16::from(first_chunk[2]);
    let pusi = (first_chunk[1] & 0x40) != 0;
    assert_eq!(
        (pid, pusi),
        (0, true),
        "cached prelude must start at a PAT packet (PID 0, PUSI=1)"
    );

    // Earlier segments cannot prove that stage 3 played.
    let before_tail = rec.sequence.len();
    gate2.store(true, Ordering::Release);
    rec.wait_until(
        &mut player,
        &gpu,
        "a decoded tail segment after release and at least 3 segments overall",
        |r, _| {
            r.sequence.len() >= 3
                && r.sequence[before_tail..]
                    .iter()
                    .any(|(id, _, _)| (6..10).contains(id))
        },
    );
    assert!(
        rec.ids().len() >= 3,
        "must observe at least 3 rendered segments from LiveInput; ids={:?}",
        rec.ids()
    );
    assert!(
        rec.backward_jumps().is_empty(),
        "LiveInput playback must advance forward; ids={:?}",
        rec.ids()
    );
    runtime.block_on(live_input.shutdown());
}

/// Repeated short live EOFs (< MIN_BRIDGED), an upstream 503 failure, channel
/// changes while a spare is prefetched, and Stop cancellation all clean up
/// cleanly without bridging into stale spares.
#[test]
fn live_handoff_failures_channel_change_and_stop_drop_spare() {
    let _serial = serial();
    let Some((dir, gpu)) = rig() else { return };
    let Some(segs) = numbered_ts_segments(dir.path(), 8) else {
        return;
    };
    let Some(red_ts) = clip(dir.path(), "red", 4.0) else {
        return;
    };

    // 1. Repeated short live entries (< MIN_BRIDGED=5s): two consecutive loads
    //    that each close after 1s must each drop their spare and report ended
    //    without bridging into the second connection. Wait directly for "ended"
    //    so a fast 1s clip cannot race past "ready".
    let mut player = Player::new();
    assert!(player.inner.create_render());
    for (attempt, token) in [(1usize, 105u64), (2usize, 109u64)] {
        let short_server = ScriptedLiveServer::start(vec![
            ConnPlan::CloseAfter(concat_segments(&segs, 0..1)),
            ConnPlan::HoldAfter(concat_segments(&segs, 1..5)),
        ]);
        player.clear();
        player.set(
            "source",
            json!({"url": short_server.url(&format!("/short-{attempt}.ts")), "token": token, "live": true, "publicOnly": false}),
        );
        player.wait_state(Some(&gpu), "ended");
        assert_played_to(&player, "ended");
        player.wait(Some(&gpu), "short live failure drops spare", |p| {
            p.prop(c"playlist-count")
                .and_then(|v| v.parse::<i64>().ok())
                .is_some_and(|n| n <= 1)
        });
    }

    // 1b. Upstream 503 failure (never reaches playback-restart): reports error
    //     and settles cleanly to idle.
    let failing_server = ScriptedLiveServer::start(vec![]);
    player.clear();
    player.set(
        "source",
        json!({"url": failing_server.url("/fail.ts"), "token": 108, "live": true, "publicOnly": false}),
    );
    player.wait(Some(&gpu), "upstream 503 failure reports error", |p| {
        !p.events("error").is_empty()
    });
    player.wait_state(Some(&gpu), "idle");

    // 2. Channel change while spare is armed and prefetched: channel A closes
    //    after 7s (prefetching spare on A), then we zap to channel B (red) ->
    //    channel B plays cleanly with no stale frames or errors.
    let chan_a = ScriptedLiveServer::start(vec![
        ConnPlan::CloseAfter(concat_segments(&segs, 0..7)),
        ConnPlan::HoldAfter(concat_segments(&segs, 7..8)),
    ]);
    let chan_b = Server::start(vec![("/b.ts", Answer::Body(red_ts))]);

    player.clear();
    player.set(
        "source",
        json!({"url": chan_a.url("/a.ts"), "token": 106, "live": true, "publicOnly": false}),
    );
    player.wait_state(Some(&gpu), "ready");
    player.wait(Some(&gpu), "channel A spare prefetched", |_| {
        chan_a.connection_count() >= 2
    });
    // Zap to channel B while A's spare is prefetched.
    player.clear();
    player.set(
        "source",
        json!({"url": chan_b.url("/b.ts"), "token": 107, "live": true, "publicOnly": false}),
    );
    player.wait_state(Some(&gpu), "ready");
    player.wait_picture(&gpu, "channel B red after zap", red);
    assert!(
        player.events("error").is_empty(),
        "channel change during prefetched spare must not error: {:?}",
        player.events("error")
    );

    // 3. Cancellation (Stop / source: null) while spare is armed: clears
    //    playlist and transitions cleanly to idle.
    player.clear();
    player.set("source", json!(null));
    player.wait_state(Some(&gpu), "idle");
    player.wait(Some(&gpu), "playlist cleared on stop", |p| {
        p.prop(c"playlist-count").as_deref() == Some("0")
    });
}
