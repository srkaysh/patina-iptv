//! Seeded virtual-time randomized fault soak for live playback ingestion.
//!
//! Exercises the real `LiveInput` + `PlaybackRelay` + `TsRateMonitor` /
//! `HlsRateMonitor` + `receive_with_retries` pipeline over in-memory HTTP on
//! tokio's paused virtual clock (`start_paused = true`), across 10–30 virtual
//! minutes of randomized faults, checking all six invariants continuously.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::time::Instant;

use super::{LiveInput, LiveReader};
use crate::playback::{PlaybackPolicy, use_inline_relay_runtime};
use crate::{recording::Failure, test_transport::Listener};

/// Fixed seeds run on every CI invocation across all transport/recording/limit
/// combinations.
const FIXED_SEEDS: [u64; 4] = [
    0x5041_5449_4e41_0001,
    0x5041_5449_4e41_0002,
    0x5041_5449_4e41_0003,
    0x5041_5449_4e41_0004,
];

/// Deterministic SplitMix64 PRNG so any failing seed reproduces identically
/// across platforms and toolchains without extra crate dependencies.
#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range_u64(&mut self, lo: u64, hi_inclusive: u64) -> u64 {
        debug_assert!(lo <= hi_inclusive);
        let span = hi_inclusive - lo + 1;
        lo + (self.next_u64() % span)
    }

    fn chance(&mut self, pct: u64) -> bool {
        (self.next_u64() % 100) < pct
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transport {
    Ts,
    Hls,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FaultKind {
    /// Clean real-time delivery (used for Invariant 4 false-positive checks).
    Healthy,
    /// Legitimate bitrate drop at 1.0x real-time PCR/segment pace (Invariant 4).
    BitrateDrop { ratio_pct: u8 },
    /// Healthy bursty delivery (e.g. TS restream of HLS segments or bursty HLS
    /// publication with 6-20 s inter-burst gaps) checked under Invariant 4.
    BurstyHealthy { burst_secs: u64 },
    /// Pacing slowed to 2..=40% of real time.
    Trickle { rate_pct: u8 },
    /// Connection held open with zero bytes sent.
    Silence,
    /// Delayed HTTP headers / first byte (within healthy tolerance for HLS: 1.25-1.5x EXTINF).
    SlowFirstByte { delay_ms: u64 },
    /// Provider closes the TS response or resets a segment body mid-flight.
    ProviderClose,
    /// Burst of HTTP 502/503 responses.
    Http502_503Burst,
    /// Brief 429 refusal burst (in addition to continuous max-connections enforcement).
    RefusedOpenBurst,
    /// HLS playlist stops advancing for a bounded stretch (< stall_allowance).
    HlsPlaylistStalled,
    /// HLS playlist skips 1-2 media sequence numbers.
    HlsSegmentSkipped,
}

impl FaultKind {
    fn is_healthy_like(self) -> bool {
        matches!(
            self,
            Self::Healthy | Self::BitrateDrop { .. } | Self::BurstyHealthy { .. }
        )
    }

    /// Stated recovery bound for Invariant 2: maximum virtual time from when a
    /// fault window ends (with no other fault still active) until fresh media
    /// reaches the player-side reader.
    ///
    /// Reasons:
    /// - `ProviderClose`: TS reopens immediately (0 s backoff) or after 1 s `RETRY_DELAY`; 6 s covers reconnect + first chunk.
    /// - `Http502_503Burst` / `RefusedOpenBurst`: `RETRY_DELAY = 1 s` retry cadence + reconnect; 10 s gives comfortable margin.
    /// - `SlowFirstByte`: completes once headers arrive or reopens within `segment_stall_limit`; 12 s covers one segment.
    /// - `Trickle`: once the fault ends, either the existing connection resumes
    ///   full rate immediately or an in-place reopen completes within
    ///   `RETRY_DELAY + segment`; 16 s covers both TS and 4 s HLS segments.
    /// - `Silence`: if the silent connection was still held when the fault
    ///   ended, it resumes immediately, or `PlaybackRelay` 15 s read timeout /
    ///   8 s TS-HLS monitor reopens it; 18 s covers the worst case when the
    ///   30 s proactive floor held.
    /// - `HlsPlaylistStalled`: playlist poll interval is `target_duration / 2 = 2 s` + 4 s segment fetch; 10 s covers reload + delivery.
    /// - `HlsSegmentSkipped`: `Failure::Gap` triggers `RETRY_DELAY = 1 s` + playlist reload + segment fetch; 10 s covers recovery.
    fn recovery_bound(self) -> Duration {
        match self {
            Self::Healthy | Self::BitrateDrop { .. } | Self::BurstyHealthy { .. } => {
                Duration::from_secs(6)
            }
            Self::ProviderClose => Duration::from_secs(6),
            Self::Http502_503Burst | Self::RefusedOpenBurst => Duration::from_secs(10),
            Self::SlowFirstByte { .. } => Duration::from_secs(12),
            Self::Trickle { .. } => Duration::from_secs(16),
            Self::Silence => Duration::from_secs(18),
            Self::HlsPlaylistStalled | Self::HlsSegmentSkipped => Duration::from_secs(10),
        }
    }
}

#[derive(Clone, Debug)]
struct ScheduledEvent {
    start_s: u64,
    end_s: u64,
    kind: FaultKind,
}

#[derive(Clone, Debug)]
struct SoakSchedule {
    seed: u64,
    transport: Transport,
    duration_s: u64,
    limit: usize,
    events: Vec<ScheduledEvent>,
}

impl SoakSchedule {
    fn generate(seed: u64, transport: Transport, limit: usize) -> Self {
        let mut rng = Rng::new(seed);
        // Virtual 10 to 30 minutes (600..=1800 s).
        let duration_s = rng.range_u64(600, 1800);
        let mut events = Vec::new();

        // Start with a 20 s healthy warmup so the stream validates cleanly.
        let mut t = 20_u64;
        events.push(ScheduledEvent {
            start_s: 0,
            end_s: t,
            kind: FaultKind::Healthy,
        });

        let mut want_fault = true;
        while t + 35 < duration_s {
            if !want_fault {
                // Healthy stretch, legitimate bitrate drop, or healthy bursty delivery (45..=75 s).
                let len = rng.range_u64(45, 75).min(duration_s.saturating_sub(t));
                let roll = rng.range_u64(0, 99);
                let kind = if roll < 35 {
                    FaultKind::BitrateDrop {
                        ratio_pct: rng.range_u64(25, 45) as u8,
                    }
                } else if roll < 65 {
                    // TS through PlaybackRelay has a 15 s upstream read timeout, so keep
                    // TS bursts in 6..=13 s (> 8 s base timeout); HLS tests 6..=20 s.
                    let burst_secs = match transport {
                        Transport::Ts => rng.range_u64(6, 13),
                        Transport::Hls => rng.range_u64(6, 20),
                    };
                    FaultKind::BurstyHealthy { burst_secs }
                } else {
                    FaultKind::Healthy
                };
                events.push(ScheduledEvent {
                    start_s: t,
                    end_s: t + len,
                    kind,
                });
                t += len;
                want_fault = true;
                continue;
            }

            // Pick a fault episode.
            let kind = pick_fault(&mut rng, transport);
            let len = match kind {
                FaultKind::Trickle { .. } => rng.range_u64(14, 22),
                FaultKind::Silence => rng.range_u64(10, 18),
                FaultKind::SlowFirstByte { .. } => rng.range_u64(6, 10),
                FaultKind::ProviderClose => rng.range_u64(2, 4),
                FaultKind::Http502_503Burst => rng.range_u64(4, 10),
                FaultKind::RefusedOpenBurst => rng.range_u64(4, 8),
                FaultKind::HlsPlaylistStalled => rng.range_u64(10, 16),
                FaultKind::HlsSegmentSkipped => 4,
                FaultKind::Healthy
                | FaultKind::BitrateDrop { .. }
                | FaultKind::BurstyHealthy { .. } => unreachable!(),
            };
            let end_s = (t + len).min(duration_s.saturating_sub(25));
            if end_s <= t {
                break;
            }
            events.push(ScheduledEvent {
                start_s: t,
                end_s,
                kind,
            });

            // Allow overlapping secondary faults (~25% of fault episodes) while
            // keeping total continuous outage strictly < RETRY_WINDOW (30 s) so
            // Invariant 6 ("provider would still serve a fresh connection") holds.
            let mut episode_end = end_s;
            if matches!(kind, FaultKind::Trickle { .. } | FaultKind::Silence) && rng.chance(25) {
                let overlap_start = t + (end_s - t) / 2;
                let secondary = if rng.chance(50) {
                    FaultKind::Http502_503Burst
                } else {
                    FaultKind::ProviderClose
                };
                let sec_len = match secondary {
                    FaultKind::Http502_503Burst => rng.range_u64(3, 6),
                    _ => 2,
                };
                let sec_end = (overlap_start + sec_len).min(t + 22);
                if sec_end > overlap_start && sec_end < duration_s.saturating_sub(25) {
                    events.push(ScheduledEvent {
                        start_s: overlap_start,
                        end_s: sec_end,
                        kind: secondary,
                    });
                    episode_end = episode_end.max(sec_end);
                }
            }

            t = episode_end;
            want_fault = false;
        }

        // End with a clean healthy tail before the terminal provider-death check.
        if t < duration_s {
            events.push(ScheduledEvent {
                start_s: t,
                end_s: duration_s,
                kind: FaultKind::Healthy,
            });
        }

        Self {
            seed,
            transport,
            duration_s,
            limit,
            events,
        }
    }

    fn active_faults_at(&self, elapsed_s: u64) -> Vec<FaultKind> {
        self.events
            .iter()
            .filter(|e| !e.kind.is_healthy_like() && elapsed_s >= e.start_s && elapsed_s < e.end_s)
            .map(|e| e.kind)
            .collect()
    }

    fn bitrate_drop_at(&self, elapsed_s: u64) -> Option<u8> {
        self.events.iter().find_map(|e| {
            if elapsed_s >= e.start_s && elapsed_s < e.end_s {
                match e.kind {
                    FaultKind::BitrateDrop { ratio_pct } => Some(ratio_pct),
                    _ => None,
                }
            } else {
                None
            }
        })
    }

    fn bursty_healthy_at(&self, elapsed_s: u64) -> Option<(u64, u64, u64)> {
        self.events.iter().find_map(|e| {
            if elapsed_s >= e.start_s && elapsed_s < e.end_s {
                match e.kind {
                    FaultKind::BurstyHealthy { burst_secs } => {
                        Some((burst_secs, e.start_s, e.end_s))
                    }
                    _ => None,
                }
            } else {
                None
            }
        })
    }

    fn describe_around(&self, elapsed_s: u64) -> String {
        let lo = elapsed_s.saturating_sub(60);
        let hi = elapsed_s + 60;
        let items: Vec<String> = self
            .events
            .iter()
            .filter(|e| e.end_s >= lo && e.start_s <= hi)
            .map(|e| format!("[{}s..{}s {:?}]", e.start_s, e.end_s, e.kind))
            .collect();
        items.join(", ")
    }
}

fn pick_fault(rng: &mut Rng, transport: Transport) -> FaultKind {
    match transport {
        Transport::Ts => match rng.range_u64(0, 5) {
            0 => FaultKind::Trickle {
                rate_pct: rng.range_u64(2, 40) as u8,
            },
            1 => FaultKind::Silence,
            2 => FaultKind::SlowFirstByte {
                delay_ms: rng.range_u64(2500, 5500),
            },
            3 => FaultKind::ProviderClose,
            4 => FaultKind::Http502_503Burst,
            _ => FaultKind::RefusedOpenBurst,
        },
        Transport::Hls => match rng.range_u64(0, 7) {
            0 => FaultKind::Trickle {
                rate_pct: rng.range_u64(2, 40) as u8,
            },
            1 => FaultKind::Silence,
            2 => FaultKind::SlowFirstByte {
                // 1.25x..1.5x of 4 s EXTINF (5000..6000 ms): must not false-abort.
                delay_ms: rng.range_u64(4500, 6000),
            },
            3 => FaultKind::ProviderClose,
            4 => FaultKind::Http502_503Burst,
            5 => FaultKind::RefusedOpenBurst,
            6 => FaultKind::HlsPlaylistStalled,
            _ => FaultKind::HlsSegmentSkipped,
        },
    }
}

const PCR_BASE_MASK: u64 = (1u64 << 33) - 1;
const HLS_SEG_SECS: u64 = 4;

fn make_pcr_packet(seq: u32, pcr_base: u64) -> [u8; 188] {
    let mut pkt = [0xff; 188];
    pkt[0] = 0x47;
    pkt[1] = 0x01; // PID 0x100
    pkt[2] = 0x00;
    pkt[3] = 0x30; // adaptation field + payload
    pkt[4] = 7; // adaptation field length
    pkt[5] = 0x10; // PCR flag
    let base = pcr_base & PCR_BASE_MASK;
    pkt[6] = ((base >> 25) & 0xff) as u8;
    pkt[7] = ((base >> 17) & 0xff) as u8;
    pkt[8] = ((base >> 9) & 0xff) as u8;
    pkt[9] = ((base >> 1) & 0xff) as u8;
    pkt[10] = (((base & 1) as u8) << 7) | 0x7e;
    pkt[11] = 0;
    // Embed magic + sequence number in payload bytes 12..20.
    pkt[12..16].copy_from_slice(b"PTSQ");
    pkt[16..20].copy_from_slice(&seq.to_be_bytes());
    pkt
}

fn make_filler_packet(seq: u32, seg_seq: u32) -> [u8; 188] {
    let mut pkt = [0x00; 188];
    pkt[0] = 0x47;
    pkt[1] = 0x01; // PID 0x101
    pkt[2] = 0x01;
    pkt[3] = 0x10; // payload only
    pkt[4..8].copy_from_slice(b"PFLR");
    pkt[8..12].copy_from_slice(&seq.to_be_bytes());
    pkt[12..16].copy_from_slice(&seg_seq.to_be_bytes());
    pkt
}

struct ProviderState {
    origin: Instant,
    schedule: SoakSchedule,
    active: AtomicUsize,
    peak: AtomicUsize,
    limit_violations: AtomicUsize,
    /// 0 = alive, 1 = permanent 503, 2 = 64-byte prefix then 1 B/2 s trickle.
    dead_mode: AtomicUsize,
    ts_opens: Mutex<Vec<Instant>>,
    hls_seg_opens: Mutex<Vec<(u64, Instant)>>,
    ts_seq: AtomicUsize,
    hls_skip_floor: AtomicUsize,
    hls_applied_skips: Mutex<Vec<u64>>,
}

impl ProviderState {
    fn elapsed_s(&self) -> u64 {
        Instant::now()
            .saturating_duration_since(self.origin)
            .as_secs()
    }
}

struct ConnGuard {
    state: Arc<ProviderState>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.state.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Sleeps for `dur` while immediately waking with `false` if the peer closes
/// the stream (so `ConnGuard` drops before any replacement connection).
async fn sleep_or_closed(socket: &mut DuplexStream, dur: Duration) -> bool {
    let mut byte = [0];
    tokio::select! {
        biased;
        result = socket.read(&mut byte) => {
            assert!(!matches!(result, Ok(1)), "unexpected data after the request headers");
            false
        }
        _ = tokio::time::sleep(dur) => true,
    }
}

fn spawn_provider(state: Arc<ProviderState>) -> (String, tokio::task::JoinHandle<()>) {
    const PORT: u16 = 1;
    let mut listener = Listener::bind(PORT);
    let path = match state.schedule.transport {
        Transport::Ts => "/live.ts",
        Transport::Hls => "/live.m3u8",
    };
    let url = format!("http://127.0.0.1:{PORT}{path}");
    let handle = tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                Some(result) = connections.join_next() => result.expect("synthetic provider connection"),
                socket = listener.accept() => {
                    let Ok(mut socket) = socket else { break };
                    let state = state.clone();
                    connections.spawn(async move {
                        let _ = handle_conn(&mut socket, state).await;
                    });
                }
            }
        }
    });
    (url, handle)
}

async fn stop_provider(server: tokio::task::JoinHandle<()>) {
    server.abort();
    if let Err(error) = server.await
        && error.is_panic()
    {
        std::panic::resume_unwind(error.into_panic());
    }
}

async fn request_path(socket: &mut DuplexStream) -> io::Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(socket.read_u8().await?);
        if head.len() > 8192 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    String::from_utf8_lossy(&head)
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .map(str::to_owned)
        .ok_or(io::ErrorKind::InvalidData.into())
}

async fn handle_conn(socket: &mut DuplexStream, state: Arc<ProviderState>) -> io::Result<()> {
    let path = request_path(socket).await?;

    let now_active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
    let _guard = ConnGuard {
        state: state.clone(),
    };
    let mut prev_peak = state.peak.load(Ordering::SeqCst);
    while now_active > prev_peak {
        match state.peak.compare_exchange_weak(
            prev_peak,
            now_active,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => break,
            Err(actual) => prev_peak = actual,
        }
    }
    if now_active > state.schedule.limit {
        state.limit_violations.fetch_add(1, Ordering::SeqCst);
        let resp =
            "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = socket.write_all(resp.as_bytes()).await;
        return Ok(());
    }

    let dead_mode = state.dead_mode.load(Ordering::SeqCst);
    if dead_mode == 1 {
        let resp =
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = socket.write_all(resp.as_bytes()).await;
        return Ok(());
    }
    if dead_mode == 2 && path != "/live.m3u8" {
        let hdr = "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n";
        if socket.write_all(hdr.as_bytes()).await.is_err() {
            return Ok(());
        }
        let mut prefix = [0u8; 64];
        prefix[0] = 0x47;
        if socket.write_all(&prefix).await.is_err() {
            return Ok(());
        }
        loop {
            if !sleep_or_closed(socket, Duration::from_secs(2)).await {
                return Ok(());
            }
            if socket.write_all(&[0u8; 1]).await.is_err() {
                return Ok(());
            }
        }
    }

    let elapsed_s = state.elapsed_s();
    let faults = state.schedule.active_faults_at(elapsed_s);

    if faults
        .iter()
        .any(|f| matches!(f, FaultKind::Http502_503Burst))
    {
        let resp =
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = socket.write_all(resp.as_bytes()).await;
        return Ok(());
    }
    if faults
        .iter()
        .any(|f| matches!(f, FaultKind::RefusedOpenBurst))
    {
        let resp =
            "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = socket.write_all(resp.as_bytes()).await;
        return Ok(());
    }

    if let Some(delay_ms) = faults.iter().find_map(|f| match f {
        FaultKind::SlowFirstByte { delay_ms } => Some(*delay_ms),
        _ => None,
    }) && !sleep_or_closed(socket, Duration::from_millis(delay_ms)).await
    {
        return Ok(());
    }

    match state.schedule.transport {
        Transport::Ts => handle_ts(socket, &state).await,
        Transport::Hls => handle_hls(socket, &path, &state).await,
    }
}

async fn handle_ts(socket: &mut DuplexStream, state: &ProviderState) -> io::Result<()> {
    let opened_at = Instant::now();
    state.ts_opens.lock().unwrap().push(opened_at);
    let opened_s = opened_at.saturating_duration_since(state.origin).as_secs();

    let hdr = "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n";
    socket.write_all(hdr.as_bytes()).await?;

    // Track which fault episodes already degraded this connection: fresh
    // connections opened *during* a TS trickle/silence fault run at full rate
    // (modeling a provider slot that stalled on the old socket while a fresh
    // connection succeeds, matching real-world provider behavior and #664).
    let mut pcr_ticks = opened_s.saturating_mul(90_000);

    loop {
        if state.dead_mode.load(Ordering::SeqCst) != 0 {
            return Ok(());
        }
        let now_s = state.elapsed_s();
        let active_events: Vec<&ScheduledEvent> = state
            .schedule
            .events
            .iter()
            .filter(|e| !e.kind.is_healthy_like() && now_s >= e.start_s && now_s < e.end_s)
            .collect();

        // ProviderClose ends a response that was already open before the close event.
        if active_events
            .iter()
            .any(|e| matches!(e.kind, FaultKind::ProviderClose) && opened_s < e.start_s)
        {
            return Ok(());
        }

        // Silence affects connections opened before the silence began.
        if active_events
            .iter()
            .any(|e| matches!(e.kind, FaultKind::Silence) && opened_s < e.start_s)
        {
            if !sleep_or_closed(socket, Duration::from_millis(200)).await {
                return Ok(());
            }
            continue;
        }

        // Trickle affects connections opened before the trickle began.
        let trickle_rate = active_events.iter().find_map(|e| match e.kind {
            FaultKind::Trickle { rate_pct } if opened_s < e.start_s => Some(rate_pct),
            _ => None,
        });

        // Healthy bursty delivery: emit `burst_secs` of PCR-advancing media at
        // full speed, then sleep idle for `burst_secs` (clamped to stretch end).
        if trickle_rate.is_none()
            && let Some((burst_secs, _start_s, stretch_end_s)) =
                state.schedule.bursty_healthy_at(now_s)
        {
            let remaining = stretch_end_s.saturating_sub(now_s);
            let actual_burst = burst_secs.min(remaining).max(1);
            let ticks = actual_burst * 10;
            let mut chunk = Vec::with_capacity((ticks as usize) * 2 * 188);
            for _ in 0..ticks {
                let seq = state.ts_seq.fetch_add(1, Ordering::SeqCst) as u32;
                chunk.extend_from_slice(&make_pcr_packet(seq, pcr_ticks));
                pcr_ticks = pcr_ticks.wrapping_add(9_000) & PCR_BASE_MASK;
                let fseq = state.ts_seq.fetch_add(1, Ordering::SeqCst) as u32;
                chunk.extend_from_slice(&make_filler_packet(fseq, 0));
            }
            if socket.write_all(&chunk).await.is_err() {
                return Ok(());
            }
            if !sleep_or_closed(socket, Duration::from_secs(actual_burst)).await {
                return Ok(());
            }
            continue;
        }

        let (sleep_ms, pcr_step) = if let Some(rate_pct) = trickle_rate {
            let pct = (rate_pct as u64).max(2);
            // Send 1 small tick every 200 ms with PCR advancing at `pct%` of 200 ms.
            (200_u64, (18_000 * pct) / 100)
        } else {
            // Normal 1.0x real time: 100 ms per tick, 9,000 PCR ticks (90 kHz).
            (100_u64, 9_000_u64)
        };

        let filler_count = if trickle_rate.is_some() {
            0
        } else if let Some(ratio_pct) = state.schedule.bitrate_drop_at(now_s) {
            // Legitimate bitrate drop: 25-45% of normal 10 packets/tick, still 1.0x PCR.
            ((10 * ratio_pct as usize) / 100).clamp(2, 4)
        } else {
            9
        };

        let mut chunk = Vec::with_capacity((1 + filler_count) * 188);
        let seq = state.ts_seq.fetch_add(1, Ordering::SeqCst) as u32;
        chunk.extend_from_slice(&make_pcr_packet(seq, pcr_ticks));
        pcr_ticks = pcr_ticks.wrapping_add(pcr_step) & PCR_BASE_MASK;
        for _ in 0..filler_count {
            let fseq = state.ts_seq.fetch_add(1, Ordering::SeqCst) as u32;
            chunk.extend_from_slice(&make_filler_packet(fseq, 0));
        }

        if socket.write_all(&chunk).await.is_err() {
            return Ok(());
        }
        if !sleep_or_closed(socket, Duration::from_millis(sleep_ms)).await {
            return Ok(());
        }
    }
}

async fn handle_hls(
    socket: &mut DuplexStream,
    path: &str,
    state: &ProviderState,
) -> io::Result<()> {
    let now_s = state.elapsed_s();
    let active_events: Vec<&ScheduledEvent> = state
        .schedule
        .events
        .iter()
        .filter(|e| !e.kind.is_healthy_like() && now_s >= e.start_s && now_s < e.end_s)
        .collect();

    if path == "/live.m3u8" {
        // Freeze media sequence during HlsPlaylistStalled, or quantize to
        // burst intervals during healthy bursty delivery.
        let effective_s = if let Some(ev) = active_events
            .iter()
            .find(|e| matches!(e.kind, FaultKind::HlsPlaylistStalled))
        {
            ev.start_s
        } else if let Some((burst_secs, start_s, _end_s)) = state.schedule.bursty_healthy_at(now_s)
        {
            let offset = now_s.saturating_sub(start_s);
            start_s + (offset / burst_secs) * burst_secs
        } else {
            now_s
        };
        let head_seq = (effective_s / HLS_SEG_SECS) + 10;
        // Apply HlsSegmentSkipped once per skip event by raising the playlist's
        // floor to `head_seq + 1` (genuinely dropping `head_seq` without
        // inventing extra future segments faster than real time).
        for ev in &active_events {
            if matches!(ev.kind, FaultKind::HlsSegmentSkipped) {
                let mut applied = state.hls_applied_skips.lock().unwrap();
                if !applied.contains(&ev.start_s) {
                    applied.push(ev.start_s);
                    state
                        .hls_skip_floor
                        .fetch_max((head_seq + 1) as usize, Ordering::SeqCst);
                }
            }
        }
        let skip_floor = state.hls_skip_floor.load(Ordering::SeqCst) as u64;
        let head_seq = head_seq.max(skip_floor);
        let first_seq = head_seq.saturating_sub(3).max(skip_floor);
        let mut body = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{HLS_SEG_SECS}\n#EXT-X-MEDIA-SEQUENCE:{first_seq}\n"
        );
        for seq in first_seq..=head_seq {
            body.push_str(&format!("#EXTINF:{HLS_SEG_SECS}.0,\nseg{seq}.ts\n"));
        }
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    let seg_seq: u64 = path
        .strip_prefix("/seg")
        .and_then(|s| s.strip_suffix(".ts"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    state
        .hls_seg_opens
        .lock()
        .unwrap()
        .push((seg_seq, Instant::now()));

    let packets_per_seg = if let Some(ratio_pct) = state.schedule.bitrate_drop_at(now_s) {
        ((100 * ratio_pct as usize) / 100).clamp(25, 45)
    } else {
        100
    };
    let total_bytes = packets_per_seg * 188;

    // Silence: hold connection open with headers sent and zero body bytes until
    // the silence window ends (or the client closes the socket).
    if let Some(ev) = active_events
        .iter()
        .find(|e| matches!(e.kind, FaultKind::Silence))
    {
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {total_bytes}\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(hdr.as_bytes()).await?;
        let end = state.origin + Duration::from_secs(ev.end_s);
        if !sleep_or_closed(socket, end.saturating_duration_since(Instant::now())).await {
            return Ok(());
        }
        let mut data = Vec::with_capacity(total_bytes);
        for idx in 0..packets_per_seg {
            data.extend_from_slice(&make_filler_packet(idx as u32, seg_seq as u32));
        }
        let _ = socket.write_all(&data).await;
        return Ok(());
    }

    let hdr = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {total_bytes}\r\nConnection: close\r\n\r\n"
    );
    socket.write_all(hdr.as_bytes()).await?;

    let trickle = active_events.iter().find_map(|ev| match ev.kind {
        FaultKind::Trickle { rate_pct } => Some((rate_pct, ev.end_s)),
        _ => None,
    });
    let close_mid = active_events
        .iter()
        .any(|e| matches!(e.kind, FaultKind::ProviderClose));

    let mut data = Vec::with_capacity(total_bytes);
    for idx in 0..packets_per_seg {
        data.extend_from_slice(&make_filler_packet(idx as u32, seg_seq as u32));
    }

    if close_mid {
        let half = (packets_per_seg / 2) * 188;
        let _ = socket.write_all(&data[..half]).await;
        return Ok(());
    }

    if let Some((rate_pct, end_s)) = trickle {
        let fault_end = state.origin + Duration::from_secs(end_s);
        // Pace segment delivery at `rate_pct%` of real time (4 s / (pct/100)).
        let pct = (rate_pct as u64).max(2);
        let target_ms = (HLS_SEG_SECS * 1000 * 100) / pct;
        let steps = 20_usize;
        let step_bytes = (total_bytes / steps).max(188);
        let step_ms = (target_ms / steps as u64).max(50);
        let mut off = 0;
        while off < data.len() {
            let end = (off + step_bytes).min(data.len());
            if socket.write_all(&data[off..end]).await.is_err() {
                return Ok(());
            }
            off = end;
            // The fault can't hold the remainder of the segment past its
            // scheduled end, even when an individual trickle step is long.
            let delay = fault_end
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(step_ms));
            if off < data.len() && !delay.is_zero() && !sleep_or_closed(socket, delay).await {
                return Ok(());
            }
        }
        return Ok(());
    }

    let _ = socket.write_all(&data).await;
    Ok(())
}

struct RecordingVerifier {
    transport: Transport,
    total_bytes: usize,
    last_ts_seq: Option<u32>,
    last_hls_pos: Option<(u32, u32)>,
    ts_pcr_packets: u64,
    hls_segments_seen: Vec<u32>,
}

impl RecordingVerifier {
    fn new(transport: Transport) -> Self {
        Self {
            transport,
            total_bytes: 0,
            last_ts_seq: None,
            last_hls_pos: None,
            ts_pcr_packets: 0,
            hls_segments_seen: Vec::new(),
        }
    }

    fn push(&mut self, chunk: &[u8], schedule: &SoakSchedule, elapsed_s: u64) {
        assert_eq!(
            chunk.len() % 188,
            0,
            "Invariant 5 (whole packets) failed: seed={:#018x} at {}s got non-188-aligned chunk of {} bytes; schedule: {}",
            schedule.seed,
            elapsed_s,
            chunk.len(),
            schedule.describe_around(elapsed_s),
        );
        self.total_bytes += chunk.len();
        for pkt in chunk.as_chunks::<188>().0 {
            assert_eq!(
                pkt[0],
                0x47,
                "Invariant 5 (sync byte) failed: seed={:#018x} at {}s got sync {:#04x}; schedule: {}",
                schedule.seed,
                elapsed_s,
                pkt[0],
                schedule.describe_around(elapsed_s),
            );
            match self.transport {
                Transport::Ts => {
                    if &pkt[12..16] == b"PTSQ" {
                        let seq = u32::from_be_bytes(pkt[16..20].try_into().unwrap());
                        if let Some(prev) = self.last_ts_seq {
                            assert!(
                                seq > prev,
                                "Invariant 5 (TS packet order) failed: seed={:#018x} at {}s seq {seq} <= prev {prev}; schedule: {}",
                                schedule.seed,
                                elapsed_s,
                                schedule.describe_around(elapsed_s),
                            );
                        }
                        self.last_ts_seq = Some(seq);
                        self.ts_pcr_packets += 1;
                    } else if &pkt[4..8] == b"PFLR" {
                        let seq = u32::from_be_bytes(pkt[8..12].try_into().unwrap());
                        if let Some(prev) = self.last_ts_seq {
                            assert!(
                                seq > prev,
                                "Invariant 5 (TS filler order) failed: seed={:#018x} at {}s seq {seq} <= prev {prev}; schedule: {}",
                                schedule.seed,
                                elapsed_s,
                                schedule.describe_around(elapsed_s),
                            );
                        }
                        self.last_ts_seq = Some(seq);
                    }
                }
                Transport::Hls => {
                    if &pkt[4..8] == b"PFLR" {
                        let pkt_idx = u32::from_be_bytes(pkt[8..12].try_into().unwrap());
                        let seg_seq = u32::from_be_bytes(pkt[12..16].try_into().unwrap());
                        if let Some((prev_seg, prev_idx)) = self.last_hls_pos {
                            assert!(
                                (seg_seq, pkt_idx) > (prev_seg, prev_idx),
                                "Invariant 5 (HLS order / no duplicate segment) failed: seed={:#018x} at {}s got ({seg_seq}, {pkt_idx}) <= ({prev_seg}, {prev_idx}); schedule: {}",
                                schedule.seed,
                                elapsed_s,
                                schedule.describe_around(elapsed_s),
                            );
                        }
                        self.last_hls_pos = Some((seg_seq, pkt_idx));
                        if self.hls_segments_seen.last() != Some(&seg_seq) {
                            self.hls_segments_seen.push(seg_seq);
                        }
                    }
                }
            }
        }
    }

    fn media_secs(&self) -> f64 {
        match self.transport {
            Transport::Ts => self.ts_pcr_packets as f64 * 0.1,
            Transport::Hls => self.hls_segments_seen.len() as f64 * HLS_SEG_SECS as f64,
        }
    }
}

fn test_policy() -> PlaybackPolicy {
    PlaybackPolicy {
        tunnel: None,
        public_only: false,
        allow_https_downgrade: false,
        extra_roots_der: Vec::new(),
        #[cfg(debug_assertions)]
        allow_private_fixture: true,
    }
}

async fn run_soak_scenario(seed: u64, transport: Transport, limit: usize, with_recording: bool) {
    crate::test_log::install();
    let _inline = use_inline_relay_runtime();
    let schedule = SoakSchedule::generate(seed, transport, limit);
    eprintln!(
        "live fault soak: seed={seed:#018x} transport={transport:?} limit={limit} recording={with_recording} duration={}s events={}",
        schedule.duration_s,
        schedule.events.len()
    );

    let origin = Instant::now();
    let provider_state = Arc::new(ProviderState {
        origin,
        schedule: schedule.clone(),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        limit_violations: AtomicUsize::new(0),
        dead_mode: AtomicUsize::new(0),
        ts_opens: Mutex::new(Vec::new()),
        hls_seg_opens: Mutex::new(Vec::new()),
        ts_seq: AtomicUsize::new(1),
        hls_skip_floor: AtomicUsize::new(0),
        hls_applied_skips: Mutex::new(Vec::new()),
    });

    let (url, server) = spawn_provider(provider_state.clone());
    let input = LiveInput::start(&url, &[], test_policy())
        .await
        .unwrap_or_else(|e| panic!("seed={seed:#018x} initial LiveInput::start failed: {e:?}"));

    let mut player_reader: LiveReader = input.subscribe();
    let mut rec_reader = with_recording.then(|| input.subscribe());
    let mut recorder = with_recording.then(|| RecordingVerifier::new(transport));

    // Track media arrival timestamps for Invariant 2.
    let mut media_times: VecDeque<Instant> = VecDeque::new();
    let end_time = origin + Duration::from_secs(schedule.duration_s);

    // Phase 1: run the full virtual 10-30 minute fault schedule.
    loop {
        let now = Instant::now();
        if now >= end_time {
            break;
        }
        let remaining = end_time.saturating_duration_since(now);
        let step = remaining.min(Duration::from_secs(1));

        // Drain player reader (and concurrent recording reader if enabled).
        tokio::select! {
            res = player_reader.next() => {
                let elapsed_s = Instant::now().saturating_duration_since(origin).as_secs();
                match res {
                    Ok(chunk) => {
                        let arrived = Instant::now();
                        media_times.push_back(arrived);
                        // Keep bounded history for post-fault recovery checks.
                        if media_times.len() > 20_000 {
                            media_times.pop_front();
                        }
                        if chunk.is_empty() {
                            panic!("seed={seed:#018x} empty chunk at {elapsed_s}s");
                        }
                    }
                    Err(err) => {
                        panic!(
                            "Invariant 6 (input must not end while provider serves) failed: seed={seed:#018x} at {elapsed_s}s err={err:?}; schedule: {}",
                            schedule.describe_around(elapsed_s)
                        );
                    }
                }
            }
            res = async {
                match rec_reader.as_mut() {
                    Some(r) => r.next().await,
                    None => std::future::pending().await,
                }
            } => {
                let elapsed_s = Instant::now().saturating_duration_since(origin).as_secs();
                match res {
                    Ok(chunk) => {
                        if let Some(rec) = recorder.as_mut() {
                            rec.push(&chunk, &schedule, elapsed_s);
                        }
                    }
                    Err(err) => {
                        panic!(
                            "Invariant 5/6 (recording reader ended unexpectedly) failed: seed={seed:#018x} at {elapsed_s}s err={err:?}; schedule: {}",
                            schedule.describe_around(elapsed_s)
                        );
                    }
                }
            }
            _ = tokio::time::sleep(step) => {}
        }

        // Continuous Invariant 1 check: provider never sees more connections than limit.
        let peak = provider_state.peak.load(Ordering::SeqCst);
        let violations = provider_state.limit_violations.load(Ordering::SeqCst);
        assert!(
            peak <= limit && violations == 0,
            "Invariant 1 (connection limit {limit}) failed: seed={seed:#018x} peak={peak} violations={violations} at {}s; schedule: {}",
            Instant::now().saturating_duration_since(origin).as_secs(),
            schedule.describe_around(Instant::now().saturating_duration_since(origin).as_secs()),
        );
    }

    // Drain any buffered recording packets up to end_time.
    if let (Some(r), Some(rec)) = (rec_reader.as_mut(), recorder.as_mut()) {
        while let Ok(Ok(chunk)) = tokio::time::timeout(Duration::from_millis(50), r.next()).await {
            rec.push(&chunk, &schedule, schedule.duration_s);
        }
    }

    // --- Verify Invariant 2: after every fault ends, media reaches player within bound ---
    for ev in &schedule.events {
        if ev.kind.is_healthy_like() {
            continue;
        }
        // If another fault overlaps past `ev.end_s`, measure from when the whole
        // overlapping fault cluster ends.
        let cluster_end_s = schedule
            .events
            .iter()
            .filter(|o| !o.kind.is_healthy_like() && o.start_s <= ev.end_s && o.end_s >= ev.end_s)
            .map(|o| o.end_s)
            .max()
            .unwrap_or(ev.end_s);
        if cluster_end_s + 20 >= schedule.duration_s {
            continue;
        }
        let target = origin + Duration::from_secs(cluster_end_s);
        let first_after = media_times.iter().copied().find(|t| *t >= target);
        let mut bound = ev.kind.recovery_bound();
        if let Some((burst_secs, _, _)) = schedule.bursty_healthy_at(cluster_end_s) {
            bound += Duration::from_secs(burst_secs);
        }
        match first_after {
            Some(at) => {
                let lag = at.saturating_duration_since(target);
                assert!(
                    lag <= bound,
                    "Invariant 2 (recovery bound for {:?}) failed: seed={seed:#018x} fault [{}s..{}s] cluster_end={}s lag={lag:?} > bound={bound:?}; schedule: {}",
                    ev.kind,
                    ev.start_s,
                    ev.end_s,
                    cluster_end_s,
                    schedule.describe_around(cluster_end_s),
                );
            }
            None => {
                panic!(
                    "Invariant 2 (no media after {:?}) failed: seed={seed:#018x} fault [{}s..{}s] cluster_end={}s; schedule: {}",
                    ev.kind,
                    ev.start_s,
                    ev.end_s,
                    cluster_end_s,
                    schedule.describe_around(cluster_end_s),
                );
            }
        }
    }

    // --- Verify Invariant 3: no more than one proactive in-place reconnect per 30 s ---
    let proactive = input.proactive_reconnect_times();
    for pair in proactive.windows(2) {
        let gap = pair[1].saturating_duration_since(pair[0]);
        let t1_s = pair[0].saturating_duration_since(origin).as_secs();
        let t2_s = pair[1].saturating_duration_since(origin).as_secs();
        assert!(
            gap >= Duration::from_secs(30),
            "Invariant 3 (30 s proactive reconnect floor) failed: seed={seed:#018x} two proactive reconnects at {t1_s}s and {t2_s}s (gap={gap:?} < 30s); logs={:?}; schedule: {}",
            crate::test_log::all(log::Level::Info, "iptv stream:"),
            schedule.describe_around(t2_s),
        );
    }

    // --- Verify Invariant 4: no reconnect during healthy stretches or legitimate bitrate drops ---
    let ts_opens = provider_state.ts_opens.lock().unwrap().clone();
    for ev in &schedule.events {
        if !ev.kind.is_healthy_like() {
            continue;
        }
        // Allow 12 s settle margin after a preceding fault so any in-flight
        // recovery finishes before the observation window starts.
        let obs_start_s = if ev.start_s == 0 { 5 } else { ev.start_s + 12 };
        if obs_start_s + 10 >= ev.end_s {
            continue;
        }
        let obs_start = origin + Duration::from_secs(obs_start_s);
        let obs_end = origin + Duration::from_secs(ev.end_s);
        let bad_proactive: Vec<u64> = proactive
            .iter()
            .filter(|t| **t >= obs_start && **t < obs_end)
            .map(|t| t.saturating_duration_since(origin).as_secs())
            .collect();
        assert!(
            bad_proactive.is_empty(),
            "Invariant 4 (false-positive proactive reconnect during {:?}) failed: seed={seed:#018x} window=[{obs_start_s}s..{}s] reconnects at {bad_proactive:?}s; logs={:?}; schedule: {}",
            ev.kind,
            ev.end_s,
            crate::test_log::all(log::Level::Info, "iptv stream:"),
            schedule.describe_around(obs_start_s),
        );
        if transport == Transport::Ts {
            let bad_opens: Vec<u64> = ts_opens
                .iter()
                .filter(|t| **t >= obs_start && **t < obs_end)
                .map(|t| t.saturating_duration_since(origin).as_secs())
                .collect();
            assert!(
                bad_opens.is_empty(),
                "Invariant 4 (unexpected TS reconnect during {:?}) failed: seed={seed:#018x} window=[{obs_start_s}s..{}s] opens at {bad_opens:?}s; logs={:?}; schedule: {}",
                ev.kind,
                ev.end_s,
                crate::test_log::all(log::Level::Info, "iptv stream:"),
                schedule.describe_around(obs_start_s),
            );
        }
    }

    // --- Verify Invariant 5: recording media time matches run minus faults within tolerance ---
    if let Some(rec) = recorder {
        let mut fault_secs = 0_u64;
        let mut fault_count = 0_u64;
        for s in 0..schedule.duration_s {
            if !schedule.active_faults_at(s).is_empty() {
                fault_secs += 1;
            }
        }
        for ev in &schedule.events {
            if !ev.kind.is_healthy_like() {
                fault_count += 1;
            }
        }
        let expected_min =
            (schedule.duration_s as f64 - fault_secs as f64 - (15.0 + 10.0 * fault_count as f64))
                .max(0.0);
        // HLS starts up to 3 segments (12 s) behind live edge plus segment boundary
        // rounding on both ends (~20 s total).
        let expected_max = schedule.duration_s as f64 + 20.0;
        let actual = rec.media_secs();
        assert!(
            actual >= expected_min && actual <= expected_max,
            "Invariant 5 (recording media time) failed: seed={seed:#018x} \
             actual={actual:.1}s expected=[{expected_min:.1}s..{expected_max:.1}s] \
             (run={}s, fault_secs={fault_secs}s, faults={fault_count})",
            schedule.duration_s,
        );
    }

    // --- Verify Invariant 6 (second half): input always ends when provider stops serving ---
    // Even seeds test 64-byte prefix + 1 B/2 s trickle on every connection;
    // odd seeds test permanent 503.
    let dead_mode = if seed.is_multiple_of(2) { 2 } else { 1 };
    provider_state.dead_mode.store(dead_mode, Ordering::SeqCst);
    let death_start = Instant::now();
    let death_bound = if dead_mode == 2 {
        Duration::from_secs(120)
    } else {
        Duration::from_secs(75)
    };
    let ended = tokio::time::timeout(death_bound, async {
        loop {
            match player_reader.next().await {
                Ok(_) => {}
                Err(failure) => break failure,
            }
        }
    })
    .await;
    match ended {
        Ok(Failure::Network) => {}
        Ok(Failure::Gap) if transport == Transport::Hls && dead_mode == 2 => {}
        Ok(other) => panic!(
            "Invariant 6 (terminal failure kind, mode={dead_mode}) failed: seed={seed:#018x} \
             expected Network, got {other:?}"
        ),
        Err(_) => panic!(
            "Invariant 6 (input must end when provider stops serving, mode={dead_mode}) failed: \
             seed={seed:#018x} still alive after {:?}",
            death_start.elapsed()
        ),
    }

    drop(player_reader);
    drop(rec_reader);
    input.shutdown().await;
    stop_provider(server).await;
}

fn fresh_seed() -> u64 {
    if let Ok(raw) = std::env::var("IPTV_SOAK_SEED") {
        let trimmed = raw.trim();
        if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            if let Ok(v) = u64::from_str_radix(hex, 16) {
                return v;
            }
        } else if let Ok(v) = trimmed.parse::<u64>() {
            return v;
        }
    }
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("getrandom seed");
    u64::from_le_bytes(bytes)
}

#[tokio::test(start_paused = true)]
async fn seeded_soak_ts_limit_one_with_recording() {
    run_soak_scenario(FIXED_SEEDS[0], Transport::Ts, 1, true).await;
}

#[tokio::test(start_paused = true)]
async fn seeded_soak_ts_limit_two_without_recording() {
    run_soak_scenario(FIXED_SEEDS[1], Transport::Ts, 2, false).await;
}

#[tokio::test(start_paused = true)]
async fn seeded_soak_hls_limit_one_with_recording() {
    run_soak_scenario(FIXED_SEEDS[2], Transport::Hls, 1, true).await;
}

#[tokio::test(start_paused = true)]
async fn seeded_soak_hls_limit_two_without_recording() {
    run_soak_scenario(FIXED_SEEDS[3], Transport::Hls, 2, false).await;
}

#[tokio::test(start_paused = true)]
async fn seeded_soak_fresh_random_seed() {
    let seed = fresh_seed();
    let transport = if seed & 1 == 0 {
        Transport::Ts
    } else {
        Transport::Hls
    };
    let limit = if (seed >> 1) & 1 == 0 { 1 } else { 2 };
    let with_recording = (seed >> 2) & 1 == 0;
    run_soak_scenario(seed, transport, limit, with_recording).await;
}

#[tokio::test(start_paused = true)]
async fn live_hls_recovers_when_a_late_playlist_reload_fails() {
    check_late_playlist_failure(PlaylistAfterFailure::Rolled).await;
}

#[tokio::test(start_paused = true)]
async fn late_hls_retry_stops_polling_at_the_original_deadline() {
    check_late_playlist_failure(PlaylistAfterFailure::Unchanged).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaylistAfterFailure {
    Rolled,
    Unchanged,
}

async fn check_late_playlist_failure(after_failure: PlaylistAfterFailure) {
    let _inline = use_inline_relay_runtime();
    let mut provider = Listener::bind(1);
    let (reload_held, held) = tokio::sync::oneshot::channel();
    let (release, released) = tokio::sync::oneshot::channel();
    let (retried, retry_seen) = tokio::sync::oneshot::channel();
    let fresh = make_filler_packet(0, 2);
    let continued = make_filler_packet(0, 3);
    let server = tokio::spawn(async move {
        const UNAVAILABLE: &[u8] =
            b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let mut hold = Some((reload_held, released));
        let mut retried = Some(retried);
        let mut offline = false;
        let origin = Instant::now();
        while let Ok(mut socket) = provider.accept().await {
            let path = request_path(&mut socket).await.unwrap();
            offline |= path == "/seg4.ts";
            if offline {
                socket.write_all(UNAVAILABLE).await.unwrap();
                continue;
            }
            if path == "/live.m3u8"
                && hold.is_none()
                && let Some(retried) = retried.take()
            {
                let _ = retried.send(());
            }
            let body = match path.as_str() {
                "/live.m3u8" if hold.is_none() && after_failure == PlaylistAfterFailure::Rolled => {
                    // Keep polling past the first failure budget after seq 2 arrives.
                    if origin.elapsed() < Duration::from_secs(63) {
                        b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:2\n#EXTINF:4,\nseg2.ts\n".to_vec()
                    } else {
                        // A long advertised target must not keep retrying a failed request.
                        b"#EXTM3U\n#EXT-X-TARGETDURATION:3600\n#EXT-X-MEDIA-SEQUENCE:3\n#EXTINF:4,\nseg3.ts\n#EXTINF:4,\nseg4.ts\n".to_vec()
                    }
                }
                "/live.m3u8" if hold.is_some() && origin.elapsed() >= Duration::from_secs(28) => {
                    let (held, released) = hold.take().unwrap();
                    held.send(()).unwrap();
                    released.await.unwrap();
                    socket.write_all(UNAVAILABLE).await.unwrap();
                    continue;
                }
                "/live.m3u8" => {
                    b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4,\nseg0.ts\n".to_vec()
                }
                "/seg0.ts" => make_filler_packet(0, 0).to_vec(),
                "/seg2.ts" => {
                    // The playlist announced seq 2 in time. Its body arrives
                    // after the old playlist deadline at 34 s.
                    tokio::time::sleep_until(origin + Duration::from_secs(35)).await;
                    fresh.to_vec()
                }
                "/seg3.ts" => continued.to_vec(),
                _ => panic!("unexpected synthetic request {path}"),
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
        }
    });
    let input = LiveInput::start("http://127.0.0.1:1/live.m3u8", &[], test_policy())
        .await
        .unwrap();
    let mut reader = input.subscribe();

    tokio::time::timeout(Duration::from_secs(30), held)
        .await
        .expect("the input asks for the held playlist before its retry window ends")
        .unwrap();
    // The response lands after the 30 s generic retry window, within the
    // playlist's 34 s stall allowance. The next playlist has rolled past seq 1.
    tokio::time::advance(Duration::from_secs(3)).await;
    assert!(input.is_running());
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), retry_seen)
        .await
        .expect("the live input requests the playlist again after the late 503")
        .unwrap();
    if after_failure == PlaylistAfterFailure::Unchanged {
        let ended = tokio::time::timeout(Duration::from_secs(3), reader.next())
            .await
            .expect("the in-flight retry respects the last media's publication deadline");
        assert_eq!(ended, Err(Failure::Network));
        input.shutdown().await;
        stop_provider(server).await;
        return;
    }
    let chunk = tokio::time::timeout(Duration::from_secs(5), reader.next())
        .await
        .expect("the announced segment gets its fetch budget")
        .expect("the live input survives the failed reload and missing segment");
    assert_eq!(&*chunk, &fresh);

    let chunk = tokio::time::timeout(Duration::from_secs(31), reader.next())
        .await
        .expect("the recovered input keeps polling")
        .expect("receiving fresh media released the late retry deadline");
    assert_eq!(&*chunk, &continued);

    // After that segment the provider returns 503 for every request.
    let recovered_at = Instant::now();
    let ended = tokio::time::timeout(Duration::from_secs(32), reader.next())
        .await
        .expect("a long advertised target cannot extend repeated 503s");
    assert_eq!(ended, Err(Failure::Network));
    assert!(recovered_at.elapsed() >= Duration::from_secs(30));

    input.shutdown().await;
    stop_provider(server).await;
}
