//! The host's `pacing` reports (Android's video renderer, `PacingReport.kt`):
//! the latest one per surface ([`crate::playback::player::Stream::pacing`]),
//! its frame rate folded into the badge's [`StreamFormat`], and one summary
//! line per stream session in the Rust log, so "Send logs" carries the
//! counters. The line holds numbers only: no address, name or header.
//!
//! [`StreamFormat`]: iptv_presentation::player_info::StreamFormat

use std::fmt::Write as _;

use iptv_player_mpv::{Hdr, Pacing};

use super::player::{Player, Stream};

/// One stream session's reports on one surface, summed for its log line.
#[derive(Clone, Debug, Default, PartialEq)]
struct Session {
    token: u64,
    windows: u32,
    /// Windows without buffering, a pause, a seek or another speed: the
    /// rates are averaged over these.
    clean: u32,
    decoded: f64,
    rendered: f64,
    presented: f64,
    /// Clean windows that reported `presented` (API 34+ only).
    presented_windows: u32,
    gate_skips: u64,
    forced: u64,
    fps: Option<f64>,
    measured: Option<f64>,
    hdr: Option<Hdr>,
}

impl Session {
    fn new(token: u64) -> Self {
        Self {
            token,
            ..Self::default()
        }
    }

    fn add(&mut self, pacing: &Pacing) {
        self.windows += 1;
        if pacing.clean {
            self.clean += 1;
            self.decoded += pacing.decoded;
            self.rendered += pacing.rendered;
            if let Some(presented) = pacing.presented {
                self.presented += presented;
                self.presented_windows += 1;
            }
        }
        self.gate_skips += pacing.gate_skips;
        self.forced += pacing.forced;
        // A known rate is never replaced by none within a source.
        self.fps = pacing.fps.or(self.fps);
        self.measured = pacing.measured.or(self.measured);
        self.hdr = Some(pacing.hdr);
    }

    /// The log line, after `iptv player <surface> pacing: `.
    fn line(&self) -> String {
        let rate = |value: Option<f64>| value.map_or_else(|| "?".to_owned(), |v| format!("{v:.3}"));
        let mut line = format!(
            "token {}, {} windows ({} clean), fps {} (measured {}), {}",
            self.token,
            self.windows,
            self.clean,
            rate(self.fps),
            rate(self.measured),
            self.hdr.map_or("?", Hdr::wire),
        );
        if self.clean > 0 {
            let mean = |sum: f64, n: u32| sum / f64::from(n);
            let _ = write!(
                line,
                ", decoded {:.2}/s, rendered {:.2}/s",
                mean(self.decoded, self.clean),
                mean(self.rendered, self.clean),
            );
            if self.presented_windows > 0 {
                let _ = write!(
                    line,
                    ", presented {:.2}/s",
                    mean(self.presented, self.presented_windows)
                );
            }
        }
        let _ = write!(
            line,
            ", gate skips {}, forced {}",
            self.gate_skips, self.forced
        );
        line
    }
}

/// One surface's sessions, for their log lines: the open stream's, the
/// one that closed last (its last reports arrive after the next stream
/// opened), and the newest token whose line was written, so nothing older
/// starts a session again. It lives with the [`crate::playback::player::Stream`],
/// as its tokens do. A stopped surface's last session waits in `closing`
/// until the next open, close or export.
#[derive(Debug, Default)]
pub(crate) struct Log {
    open: Option<Session>,
    closing: Option<Session>,
    ended: u64,
    /// The token for which a malformed report was logged.
    malformed: u64,
}

impl Log {
    fn finish(&mut self, session: Option<Session>, lines: &mut Vec<String>) {
        if let Some(session) = session {
            self.ended = self.ended.max(session.token);
            lines.push(session.line());
        }
    }

    /// Adds `pacing` to its session while the surface's stream has token
    /// `current`: the lines of the sessions it ended. A report of an
    /// earlier stream joins the closed session (which takes every late
    /// report of its stream until the next stream reports, or the next
    /// close); one of a later token than the stream's, or of a stream
    /// already written, is dropped.
    fn observe(&mut self, pacing: &Pacing, current: u64) -> Vec<String> {
        let mut lines = Vec::new();
        let token = pacing.token;
        if token <= self.ended || token > current {
            return lines;
        }
        if let Some(closing) = self.closing.as_mut().filter(|c| c.token == token) {
            closing.add(pacing);
            return lines;
        }
        if token < current {
            if self.closing.as_ref().is_some_and(|c| c.token > token) {
                return lines;
            }
            let older = self.closing.take();
            self.finish(older, &mut lines);
            let mut late = Session::new(token);
            late.add(pacing);
            self.closing = Some(late);
            return lines;
        }
        // The current stream: whatever closed before it has reported its
        // last (the host sends a source's closing report before any of the
        // next one's), so nothing older starts a session from now on.
        let closed = self.closing.take();
        self.finish(closed, &mut lines);
        self.ended = self.ended.max(token - 1);
        if self.open.as_ref().is_some_and(|o| o.token != token) {
            let stale = self.open.take();
            self.finish(stale, &mut lines);
        }
        self.open
            .get_or_insert_with(|| Session::new(token))
            .add(pacing);
        lines
    }

    /// The stream closed or another opened: its session takes its late
    /// reports from now on, and the one closed before it is written.
    fn end(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        let closed = self.closing.take();
        self.finish(closed, &mut lines);
        self.closing = self.open.take();
        lines
    }

    /// Every session not yet written, as far as it got.
    fn so_far(&self) -> Vec<String> {
        [&self.closing, &self.open]
            .into_iter()
            .flatten()
            .map(Session::line)
            .collect()
    }
}

fn log_lines(surface: usize, lines: Vec<String>) {
    for line in lines {
        log::info!("iptv player {surface} pacing: {line}");
    }
}

/// A `pacing` report from `surface`'s player. Every report counts towards
/// its session's log line, a late one too; only the current source's
/// becomes the surface's latest and moves the badge. A rate once known for
/// the source stays when a later report has none.
pub(crate) fn on_pacing(stream: Stream, surface: usize, mut pacing: Pacing) {
    let current = stream.token.get_untracked();
    log_lines(
        surface,
        stream.pacing_log.with(|log| log.observe(&pacing, current)),
    );
    if !stream.accepts_native(Some(pacing.token)) {
        return;
    }
    stream.pacing.with_untracked(|old| {
        if let Some(old) = old.as_ref().filter(|old| old.token == pacing.token) {
            pacing.fps = pacing.fps.or(old.fps);
            pacing.measured = pacing.measured.or(old.measured);
        }
    });
    if let Some(fps) = pacing.fps {
        let fps = fps as f32;
        if stream.format.with_untracked(|f| f.fps != fps) {
            stream.format.update(|f| f.fps = fps);
        }
    }
    if stream
        .pacing
        .with_untracked(|old| old.as_ref() != Some(&pacing))
    {
        stream.pacing.set(Some(pacing));
    }
}

/// A `pacing` report that could not be read: logged once per source, with
/// the field it lacked, so a host out of step shows in "Send logs". Keyed
/// by the surface's current token (the report's own could not be read).
pub(crate) fn on_malformed(stream: Stream, surface: usize, field: &str) {
    let token = stream.token.get_untracked();
    if stream
        .pacing_log
        .with(|log| std::mem::replace(&mut log.malformed, token) != token)
    {
        log::info!("iptv player {surface} pacing: no `{field}`");
    }
}

/// Whether `format`'s declared rate is ignored for the stream's current
/// source: `pacing` has folded a rate for it.
pub(crate) fn has_rate(stream: Stream) -> bool {
    let token = stream.token.get_untracked();
    stream.pacing.with_untracked(|p| {
        p.as_ref()
            .is_some_and(|p| p.token == token && p.fps.is_some())
    })
}

/// `surface`'s stream closed or another opened: its session waits for its
/// closing report, and its latest report is forgotten.
pub(crate) fn reset(stream: Stream, surface: usize) {
    log_lines(surface, stream.pacing_log.with(Log::end));
    if stream.pacing.with_untracked(Option::is_some) {
        stream.pacing.set(None);
    }
}

/// Every session not yet written, as far as it got, by surface: what a
/// diagnostic export taken while a stream plays adds to the log (rendered
/// into the export, not logged, so repeated exports do not pile up).
pub(crate) fn so_far(player: &Player) -> Vec<String> {
    let mut lines = Vec::new();
    for (surface, stream) in player.streams.iter().enumerate() {
        for line in stream.pacing_log.with(|log| log.so_far()) {
            lines.push(format!("iptv player {surface} pacing so far: {line}"));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(token: u64, clean: bool) -> Pacing {
        Pacing {
            token,
            fps: Some(59.94),
            measured: None,
            hdr: Hdr::Sdr,
            speed: 1.0,
            clean,
            decoded: 59.94,
            rendered: 29.97,
            presented: None,
            uneven_share: None,
            gate_skips: 150,
            forced: 0,
        }
    }

    #[test]
    fn a_session_line_averages_clean_windows_and_sums_counts() {
        let mut log = Log::default();
        assert!(log.observe(&report(7, true), 7).is_empty());
        let dirty = Pacing {
            decoded: 10.0,
            rendered: 5.0,
            forced: 2,
            fps: None,
            ..report(7, false)
        };
        assert!(log.observe(&dirty, 7).is_empty());
        let measured = Pacing {
            measured: Some(59.94),
            presented: Some(29.9),
            ..report(7, true)
        };
        assert!(log.observe(&measured, 7).is_empty());
        assert!(log.end().is_empty(), "waits for its late reports");
        assert!(log.observe(&report(7, false), 8).is_empty());
        assert_eq!(
            log.observe(&report(8, true), 8),
            [
                "token 7, 4 windows (2 clean), fps 59.940 (measured 59.940), sdr, \
             decoded 59.94/s, rendered 29.97/s, presented 29.90/s, gate skips 600, forced 2"
            ]
        );
    }

    #[test]
    fn a_session_without_a_clean_window_or_a_rate_says_so() {
        let mut log = Log::default();
        let bare = Pacing {
            fps: None,
            hdr: Hdr::Unknown,
            ..report(3, false)
        };
        log.observe(&bare, 3);
        assert!(log.end().is_empty());
        assert_eq!(
            log.end(),
            ["token 3, 1 windows (0 clean), fps ? (measured ?), unknown, gate skips 150, forced 0"],
            "written at the next close"
        );
        assert!(log.end().is_empty(), "written once");
        assert!(
            log.observe(&bare, 4).is_empty(),
            "a later report starts nothing"
        );
    }

    /// Late reports of a closed stream, in any order with the next one's,
    /// count in its line; a token the surface never had is dropped.
    #[test]
    fn sessions_follow_the_token() {
        let mut log = Log::default();
        log.observe(&report(7, true), 7);
        assert!(
            log.observe(&report(9, true), 7).is_empty(),
            "not yet opened"
        );
        // Zap to 8: a periodic report of 7 and its closing one come late.
        assert!(log.end().is_empty());
        assert!(log.observe(&report(7, true), 8).is_empty());
        assert!(log.observe(&report(7, false), 8).is_empty());
        let lines = log.observe(&report(8, true), 8);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with("token 7, 3 windows (2 clean)"),
            "{lines:?}"
        );
        assert!(
            log.observe(&report(7, true), 8).is_empty(),
            "written: dropped"
        );
        // A stream that closed before its first periodic report: its one
        // closing report still makes a line.
        log.end();
        let lines = log.observe(&report(9, false), 10);
        assert!(lines[0].starts_with("token 8, 1 windows"), "{lines:?}");
        let lines = log.observe(&report(10, true), 10);
        assert!(
            lines[0].starts_with("token 9, 1 windows (0 clean)"),
            "{lines:?}"
        );
        // So far: the closed one waiting, and the open one.
        log.end();
        log.observe(&report(11, true), 11);
        assert_eq!(log.so_far().len(), 1, "10 was written by 11's report");
        log.end();
        log.observe(&report(11, false), 12);
        let so_far = log.so_far();
        assert_eq!(so_far.len(), 1);
        assert!(so_far[0].starts_with("token 11, 2 windows"));
    }
}
