//! The generated external player and the wait for its events, shared by the
//! scenarios that hand a channel off to an external player. The player is a
//! script on `PATH` that records what it is given and how it ends; its events
//! are files, so waiting on them takes a bounded pump rather than a UI batch.
use crate::headless::Headless;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
const WAIT: Duration = Duration::from_secs(10);

/// Player event files do not publish UI batches. Poll them between bounded
/// pumps instead of waiting for a UI change to wake the readiness check.
pub(super) fn wait_for_external(
    app: &mut Headless,
    label: &str,
    timeout: Duration,
    ready: impl Fn() -> bool,
) -> Result<(), String> {
    let timeout = crate::isolated::scaled_duration(timeout);
    let deadline = Instant::now() + timeout;
    app.next_change(Duration::ZERO)?;
    loop {
        app.catch_up();
        if ready() {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "{label} never happened in {} ms; on screen: {:?}",
                timeout.as_millis(),
                app.screen().texts()
            ));
        }
        app.next_change(remaining.min(Duration::from_millis(10)))?;
    }
}

#[cfg(target_os = "linux")]
pub(super) struct Player {
    pub(super) alive: std::path::PathBuf,
    pub(super) release: std::path::PathBuf,
    pub(super) log: std::path::PathBuf,
    /// Holds the generated `vlc`.
    _bin: tempfile::TempDir,
}

#[cfg(target_os = "linux")]
impl Player {
    pub(super) fn start(path: &std::path::Path) -> Self {
        use std::os::unix::fs::PermissionsExt;
        // Beside the test binary, where programs are known to run: the
        // scenario's home is under `$TMPDIR`, which may be mounted noexec.
        let tests = std::env::current_exe().unwrap();
        let bin = tempfile::Builder::new()
            .prefix("generated-player-")
            .tempdir_in(tests.parent().unwrap())
            .unwrap();
        let player = Self {
            alive: path.join("player-alive"),
            release: path.join("player-release"),
            log: path.join("player-events"),
            _bin: bin,
        };
        std::fs::write(&player.alive, "generated").unwrap();
        std::fs::write(&player.release, "generated").unwrap();
        let executable = player._bin.path().join("vlc");
        // A `python3` shim on `PATH` may need the real `$HOME`, which the
        // scenario replaces.
        let interpreter = if std::path::Path::new("/usr/bin/python3").is_file() {
            "/usr/bin/python3"
        } else {
            "/usr/bin/env python3"
        };
        let script = r#"import os, pathlib, sys, time, urllib.request
if sys.argv[1:] == ['--probe']:
    sys.exit(0)
# The relay is on loopback; the host's proxy variables must not reroute it.
direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
events = pathlib.Path(os.environ['IPTV_GENERATED_PLAYER_EVENTS'])
def record(event):
    with events.open('a') as output:
        output.write(str(os.getpid()) + ' ' + event + '\n')
record('launched')
release = pathlib.Path(os.environ['IPTV_GENERATED_PLAYER_RELEASE'])
while not release.exists():
    time.sleep(0.01)
try:
    url = pathlib.Path(sys.argv[-1]).read_text().splitlines()[-1]
    record('requested')
    try:
        with direct.open(url, timeout=10) as response:
            response.read(1)
    except urllib.error.HTTPError as error:
        record('http-' + str(error.code))
        record('rejected')
    except (urllib.error.URLError, TimeoutError, OSError):
        record('transport-error')
        record('rejected')
    except Exception:
        record('client-error')
        record('rejected')
    else:
        record('admitted')
        while pathlib.Path(os.environ['IPTV_GENERATED_PLAYER_ALIVE']).exists():
            time.sleep(0.01)
finally:
    record('exited')
"#;
        std::fs::write(&executable, format!("#!{interpreter}\n{script}")).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Without this a host that cannot run the script fails later, with an
        // empty event log and no cause.
        let probe = std::process::Command::new(&executable)
            .arg("--probe")
            .output();
        assert!(
            probe.as_ref().is_ok_and(|output| output.status.success()),
            "the generated player cannot run on this host: {probe:?}"
        );
        let mut paths = vec![player._bin.path().to_owned()];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        // SAFETY: this isolated child runs only this scenario. Setup happens
        // before start() creates the app, mock server or their worker threads.
        unsafe {
            std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
            std::env::set_var("IPTV_GENERATED_PLAYER_EVENTS", &player.log);
            std::env::set_var("IPTV_GENERATED_PLAYER_RELEASE", &player.release);
            std::env::set_var("IPTV_GENERATED_PLAYER_ALIVE", &player.alive);
        }
        iptv_app::set_external_player_handler(Some(true));
        player
    }
    pub(super) fn pids(&self, event: &str) -> Vec<u32> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (pid, observed) = line.split_once(' ')?;
                (observed == event).then(|| pid.parse().unwrap())
            })
            .collect()
    }
    pub(super) fn count(&self, event: &str) -> usize {
        self.pids(event).len()
    }
    #[track_caller]
    pub(super) fn wait_until(
        &self,
        app: &mut Headless,
        upstream_requests: &dyn Fn() -> usize,
        label: &str,
        ready: impl Fn() -> bool,
    ) {
        if let Err(error) = wait_for_external(app, label, WAIT, ready) {
            panic!(
                "{error}; generated player events: {:?}; upstream requests: {}",
                std::fs::read_to_string(&self.log).unwrap_or_default(),
                upstream_requests()
            );
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for Player {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.alive);
        let _ = std::fs::write(&self.release, "generated");
    }
}
