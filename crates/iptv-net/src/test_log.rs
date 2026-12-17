//! Captures what this test binary logs, to check the diagnostic log's lines.
use std::sync::{Mutex, Once};

struct Line {
    level: log::Level,
    message: String,
    task: Option<tokio::task::Id>,
}

static LINES: Mutex<Vec<Line>> = Mutex::new(Vec::new());

struct Capture;
impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Debug
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let mut lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
            lines.push(Line {
                level: record.level(),
                message: record.args().to_string(),
                task: tokio::task::try_id(),
            });
        }
    }
    fn flush(&self) {}
}

/// Installs the capture once for the whole test binary.
pub(crate) fn install() {
    static CAPTURE: Capture = Capture;
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = log::set_logger(&CAPTURE);
        log::set_max_level(log::LevelFilter::Debug);
    });
}

/// The lines logged from one point on. Take it before the operation: the logs
/// name a relay or input by its local port, and the operating system hands a
/// port to a later one once an earlier one has closed it, so a search of the
/// whole process's history can match a line of another test's.
pub(crate) struct Window(usize);

/// Start before the operation so a reused port cannot match old history.
pub(crate) fn window() -> Window {
    install();
    Window(LINES.lock().unwrap_or_else(|e| e.into_inner()).len())
}

impl Window {
    /// The first line logged since the window started at `level` that starts
    /// with `prefix`.
    pub(crate) fn find(&self, level: log::Level, prefix: &str) -> Option<String> {
        let lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
        lines[self.0..]
            .iter()
            .find(|line| line.level == level && line.message.starts_with(prefix))
            .map(|line| line.message.clone())
    }

    /// All lines logged since the window started at `level` that start with
    /// `prefix`.
    pub(crate) fn all(&self, level: log::Level, prefix: &str) -> Vec<String> {
        let lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
        lines[self.0..]
            .iter()
            .filter(|line| line.level == level && line.message.starts_with(prefix))
            .map(|line| line.message.clone())
            .collect()
    }

    /// Require both messages from the same live task, in order.
    pub(crate) fn saw_in_order(&self, task: tokio::task::Id, first: &str, second: &str) -> bool {
        let lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
        let mut messages = lines[self.0..]
            .iter()
            .filter(|line| line.task == Some(task) && line.level == log::Level::Info);
        messages.any(|line| line.message == first) && messages.any(|line| line.message == second)
    }
}
