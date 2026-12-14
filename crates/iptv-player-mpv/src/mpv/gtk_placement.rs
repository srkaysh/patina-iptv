//! GTK4 cannot position or float Wayland toplevels. On Hyprland, Patina
//! floats, pins, sizes, and arranges its own compact PiP windows through
//! Hyprland IPC — and restores them when they leave compact mode — because
//! Hyprland's static window rules for `"Picture-in-Picture"` only run when a
//! window is first opened, not when an existing window changes its title.
//! Existing user placements of already-compact windows remain unchanged. Other
//! Wayland compositors retain their own placement policy.
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlacementState {
    /// Entry was attempted and partially/fully failed; retry using the original baseline.
    PendingEnter,
    /// Compact placement completed; leave user positioning alone until exit.
    Active,
    /// Window left compact mode while fullscreen or restore failed; finish restoring.
    PendingRestore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    slot: usize,
    state: PlacementState,
    was_floating: bool,
    was_pinned: bool,
    was_maximized: bool,
    added_pip_tag: bool,
    /// Pre-compact `(x, y, width, height)` when the window was already floating.
    prior_geometry: Option<(i32, i32, i32, i32)>,
}

static PLACED: Mutex<Option<HashMap<String, Placement>>> = Mutex::new(None);
struct PendingRestore {
    title: String,
    window: Option<(String, bool)>,
    complete: Box<dyn FnOnce(bool) + Send>,
}

struct Schedule {
    generation: u64,
    restores: Vec<PendingRestore>,
}

static SCHEDULE: Mutex<Schedule> = Mutex::new(Schedule {
    generation: 0,
    restores: Vec::new(),
});
static ADDRESSED_MODES: OnceLock<bool> = OnceLock::new();

fn socket() -> Option<PathBuf> {
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    if signature.is_empty() || signature.contains('/') || signature.contains("..") {
        return None;
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(
        PathBuf::from(runtime)
            .join("hypr")
            .join(signature)
            .join(".socket.sock"),
    )
}

pub(super) fn available() -> bool {
    use std::os::unix::fs::FileTypeExt;

    socket().is_some_and(|path| {
        std::fs::metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
    })
}

fn request(path: &std::path::Path, command: &str) -> Option<String> {
    let mut stream = UnixStream::connect(path).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_millis(500)))
        .ok()?;
    stream.write_all(command.as_bytes()).ok()?;
    let mut reply = String::new();
    stream
        .take(4 * 1024 * 1024)
        .read_to_string(&mut reply)
        .ok()?;
    Some(reply)
}

fn query_addressed_modes(path: &std::path::Path) -> bool {
    request(
        path,
        "eval assert(type(hl.dsp.window.fullscreen_state) == 'function')",
    )
    .is_some_and(|reply| reply.trim() == "ok")
}

pub(super) fn probe_addressed_modes() {
    if !available() {
        return;
    }
    let Some(path) = socket() else { return };
    let _ = std::thread::Builder::new()
        .name("iptv-pip-probe".into())
        .spawn(move || ADDRESSED_MODES.get_or_init(|| query_addressed_modes(&path)));
}

pub(super) fn supports_addressed_modes() -> bool {
    ADDRESSED_MODES.get() == Some(&true)
}

pub(super) fn arrange(target_size: Option<(f32, f32)>) {
    schedule(target_size, None);
}

pub(super) fn restore_then(title: String, complete: Box<dyn FnOnce(bool) + Send>) -> bool {
    schedule(
        None,
        Some(PendingRestore {
            title,
            window: None,
            complete,
        }),
    )
}

fn schedule(target_size: Option<(f32, f32)>, restore: Option<PendingRestore>) -> bool {
    let Some(path) = socket() else { return false };
    let generation = {
        let mut schedule = SCHEDULE.lock().expect("PiP schedule poisoned");
        schedule.restores.extend(restore);
        schedule.generation = schedule.generation.wrapping_add(1);
        schedule.generation
    };
    if std::thread::Builder::new()
        .name("iptv-pip-placement".into())
        .spawn(move || {
            // Wait for the window title and Wayland state changes to settle.
            std::thread::sleep(Duration::from_millis(200));
            for attempt in 0..4 {
                let waiting_for_restore = {
                    let schedule = SCHEDULE.lock().expect("PiP schedule poisoned");
                    if schedule.generation != generation {
                        return;
                    }
                    !schedule.restores.is_empty()
                };
                if !arrange_at(&path, &PLACED, target_size)
                    && (!waiting_for_restore || confirm_restores(&path, generation))
                {
                    return;
                }
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            fail_restores(generation);
        })
        .is_err()
    {
        fail_restores(generation);
    }
    true
}

fn fail_restores(generation: u64) {
    let restores = {
        let mut schedule = SCHEDULE.lock().expect("PiP schedule poisoned");
        // A newer worker also reconciles departed windows. It inherits the
        // callbacks until it has finished doing so.
        if schedule.generation != generation {
            return;
        }
        std::mem::take(&mut schedule.restores)
    };
    for restore in restores {
        (restore.complete)(false);
    }
}

fn confirm_restores(path: &std::path::Path, generation: u64) -> bool {
    let Some(clients) = request(path, "j/clients")
        .and_then(|reply| serde_json::from_str::<Vec<Value>>(&reply).ok())
    else {
        return false;
    };
    let pid = u64::from(std::process::id());
    let (confirmed, settled) = {
        let mut schedule = SCHEDULE.lock().expect("PiP schedule poisoned");
        if schedule.generation != generation {
            return true;
        }
        let confirmed: Vec<_> = schedule
            .restores
            .extract_if(.., |restore| {
                let pinned = restore.window.as_ref().is_some_and(|(_, pinned)| *pinned);
                let mut matches = clients.iter().filter(|c| {
                    c["pid"].as_u64() == Some(pid)
                        && c["title"].as_str() == Some(&restore.title)
                        && restore
                            .window
                            .as_ref()
                            .is_none_or(|(address, _)| c["address"].as_str() == Some(address))
                });
                matches.clone().next().is_some()
                    && matches.all(|c| c["pinned"].as_bool() == Some(pinned))
            })
            .collect();
        (confirmed, schedule.restores.is_empty())
    };
    for restore in confirmed {
        (restore.complete)(true);
    }
    settled
}

fn remember_restore(client: &Value, address: &str, was_pinned: bool) {
    let mut schedule = SCHEDULE.lock().expect("PiP schedule poisoned");
    for restore in &mut schedule.restores {
        if client["title"].as_str() == Some(&restore.title) {
            restore.window = Some((address.to_owned(), was_pinned));
        }
    }
}

fn is_valid_address(address: &str) -> bool {
    address.starts_with("0x")
        && address.len() > 2
        && address[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_fullscreen(client: &Value) -> bool {
    client["fullscreen"].as_bool().unwrap_or(false)
        || client["fullscreen"].as_u64().unwrap_or(0) != 0
}

fn set_maximized(path: &std::path::Path, address: &str, maximized: bool) -> bool {
    let mode = u8::from(maximized);
    request(
        path,
        &format!(
            "eval hl.dispatch(hl.dsp.window.fullscreen_state({{internal={mode},client={mode},action=\"set\",window=\"address:{address}\"}}))"
        ),
    )
    .is_some_and(|reply| reply.trim() == "ok")
}

fn has_pip_tag(client: &Value) -> bool {
    client["tags"].as_array().is_some_and(|tags| {
        tags.iter()
            .filter_map(Value::as_str)
            .any(|tag| tag == "pip" || tag == "pip*")
    })
}

fn client_geometry(client: &Value) -> Option<(i32, i32, i32, i32)> {
    let x = client["at"][0].as_f64()?;
    let y = client["at"][1].as_f64()?;
    let w = client["size"][0].as_f64()?;
    let h = client["size"][1].as_f64()?;
    if ![x, y, w, h].into_iter().all(f64::is_finite) || w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((
        x.round() as i32,
        y.round() as i32,
        w.round() as i32,
        h.round() as i32,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DispatchResult {
    Completed,
    FailedNoMutation,
    FailedPartial,
}

/// Runs paired `(legacy, modern)` Hyprland commands. If legacy command `i`
/// fails, only `modern[i..]` is sent via `eval` so already-applied commands
/// (notably the `pin` toggle) are never replayed.
fn dispatch_batch(path: &std::path::Path, steps: &[(String, String)]) -> DispatchResult {
    if steps.is_empty() {
        return DispatchResult::Completed;
    }
    for (idx, (legacy, _)) in steps.iter().enumerate() {
        if !request(path, legacy).is_some_and(|r| r.trim() == "ok") {
            // Hyprland's Lua dispatcher API replaced the legacy text
            // dispatcher syntax. All requests target only our own window.
            let remaining: Vec<&str> = steps[idx..].iter().map(|(_, m)| m.as_str()).collect();
            let command = format!("eval {}", remaining.join("; "));
            return if request(path, &command).is_some_and(|r| r.trim() == "ok") {
                DispatchResult::Completed
            } else if idx > 0 {
                DispatchResult::FailedPartial
            } else {
                DispatchResult::FailedNoMutation
            };
        }
    }
    DispatchResult::Completed
}

#[derive(Debug, PartialEq, Eq)]
enum RestoreOutcome {
    Complete,
    DeferredFullscreen(Placement),
    Failed,
}

fn restore_window(
    path: &std::path::Path,
    address: &str,
    client: &Value,
    entry: Placement,
) -> RestoreOutcome {
    if !is_valid_address(address) {
        return RestoreOutcome::Complete;
    }
    let pinned = client["pinned"].as_bool().unwrap_or(false);
    let floating = client["floating"].as_bool().unwrap_or(false);
    let fullscreen = is_fullscreen(client);
    let mut steps = Vec::new();

    // Unpin before retiling so the compositor accepts the state change.
    let unpin = !entry.was_pinned && pinned;
    if unpin {
        steps.push((
            format!("dispatch pin address:{address}"),
            format!("hl.dispatch(hl.dsp.window.pin({{window=\"address:{address}\"}}))"),
        ));
    }
    if entry.added_pip_tag && has_pip_tag(client) {
        steps.push((
            format!("dispatch tagwindow -pip address:{address}"),
            format!(
                "hl.dispatch(hl.dsp.window.tag({{tag=\"-pip\",window=\"address:{address}\"}}))"
            ),
        ));
    }
    let needs_layout_restore = (!entry.was_floating && floating)
        || (entry.was_floating && floating && entry.prior_geometry.is_some());
    if !fullscreen {
        if !entry.was_floating && floating {
            steps.push((
                format!("dispatch settiled address:{address}"),
                format!(
                    "hl.dispatch(hl.dsp.window.float({{action=\"off\",window=\"address:{address}\"}}))"
                ),
            ));
        } else if entry.was_floating
            && floating
            && let Some((px, py, pw, ph)) = entry.prior_geometry
        {
            steps.push((
                format!("dispatch resizewindowpixel exact {pw} {ph},address:{address}"),
                format!(
                    "hl.dispatch(hl.dsp.window.resize({{x={pw},y={ph},relative=false,window=\"address:{address}\"}}))"
                ),
            ));
            steps.push((
                format!("dispatch movewindowpixel exact {px} {py},address:{address}"),
                format!(
                    "hl.dispatch(hl.dsp.window.move({{x={px},y={py},relative=false,window=\"address:{address}\"}}))"
                ),
            ));
        }
    }
    if dispatch_batch(path, &steps) != DispatchResult::Completed {
        return RestoreOutcome::Failed;
    }
    if fullscreen && needs_layout_restore {
        // Keep the original `was_pinned` / `added_pip_tag` baseline: if
        // Hyprland temporarily cleared `pinned` while fullscreen (e.g.
        // `binds:allow_pin_fullscreen=true`), reconciling on fullscreen exit
        // will still unpin it without double-toggling.
        return RestoreOutcome::DeferredFullscreen(Placement {
            state: PlacementState::PendingRestore,
            ..entry
        });
    }
    if entry.was_maximized && !fullscreen && !set_maximized(path, address, true) {
        return RestoreOutcome::Failed;
    }
    log::info!("iptv pip: restored window from slot {}", entry.slot);
    RestoreOutcome::Complete
}

// Hold the cache lock from snapshot acquisition through the placement updates.
// Otherwise an older snapshot can prune a newer worker's placements.
// Returns `true` when any pending fullscreen entry or failed enter/restore
// should be retried shortly.
fn arrange_at(
    path: &std::path::Path,
    cache: &Mutex<Option<HashMap<String, Placement>>>,
    target_size: Option<(f32, f32)>,
) -> bool {
    let mut placed = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(clients) =
        request(path, "j/clients").and_then(|s| serde_json::from_str::<Value>(&s).ok())
    else {
        return true;
    };
    let Some(monitors) =
        request(path, "j/monitors").and_then(|s| serde_json::from_str::<Value>(&s).ok())
    else {
        return true;
    };
    let Some(clients) = clients.as_array() else {
        return true;
    };
    let pid = u64::from(std::process::id());
    let own_all: Vec<_> = clients
        .iter()
        .filter(|c| c["pid"].as_u64() == Some(pid))
        .collect();
    let own_compact: Vec<_> = own_all
        .iter()
        .copied()
        .filter(|c| c["title"].as_str() == Some(crate::pip_window::TITLE))
        .collect();
    let placed = placed.get_or_insert_default();
    let mut needs_retry = false;

    // Restore windows that left compact mode, and forget any that closed.
    let departed: Vec<(String, Placement)> = placed
        .iter()
        .filter(|(address, _)| {
            !own_compact
                .iter()
                .any(|c| c["address"].as_str() == Some(address.as_str()))
        })
        .map(|(address, &entry)| (address.clone(), entry))
        .collect();
    for (address, entry) in departed {
        if let Some(client) = own_all
            .iter()
            .find(|c| c["address"].as_str() == Some(address.as_str()))
        {
            remember_restore(client, &address, entry.was_pinned);
            match restore_window(path, &address, client, entry) {
                RestoreOutcome::Complete => {
                    placed.remove(&address);
                }
                RestoreOutcome::DeferredFullscreen(updated) => {
                    placed.insert(address, updated);
                }
                RestoreOutcome::Failed => {
                    placed.insert(
                        address,
                        Placement {
                            state: PlacementState::PendingRestore,
                            ..entry
                        },
                    );
                    needs_retry = true;
                }
            }
        } else {
            placed.remove(&address);
        }
    }

    for client in &own_compact {
        let Some(address) = client["address"].as_str() else {
            continue;
        };
        if !is_valid_address(address) {
            continue;
        }
        let existing = placed.get(address).copied();
        if existing.is_some_and(|p| p.state == PlacementState::Active) {
            continue;
        }
        // Wait until the window has left OS fullscreen before floating it.
        let maximized = client["fullscreen"].as_u64() == Some(1);
        if is_fullscreen(client) && !maximized {
            needs_retry = true;
            continue;
        }
        let Some(monitor) = monitors
            .as_array()
            .and_then(|ms| ms.iter().find(|m| m["id"] == client["monitor"]))
        else {
            continue;
        };
        let area = work_area(monitor);
        // Reserve stable slots for all four players so adding another
        // popup does not move an existing window to make room.
        let index = existing.map(|p| p.slot).unwrap_or_else(|| {
            (0..iptv_core::multiview::MAX_SURFACES)
                .find(|slot| !placed.values().any(|used| used.slot == *slot))
                .unwrap_or(0)
        });
        let positions = crate::pip_window::popup_rects(area, iptv_core::multiview::MAX_SURFACES);
        let Some(&slot) = positions.get(index) else {
            continue;
        };
        let cur_floating = client["floating"].as_bool().unwrap_or(false);
        let cur_pinned = client["pinned"].as_bool().unwrap_or(false);
        let cur_tagged = has_pip_tag(client);
        let mut baseline = existing.unwrap_or(Placement {
            slot: index,
            state: PlacementState::PendingEnter,
            was_floating: cur_floating,
            was_pinned: cur_pinned,
            was_maximized: maximized,
            added_pip_tag: !cur_tagged,
            prior_geometry: None,
        });
        if maximized {
            // Only an addressed command may change the mode. Older Hyprland
            // versions can still use the native window's unmaximize request.
            if set_maximized(path, address, false) {
                placed.insert(address.to_owned(), baseline);
            }
            needs_retry = true;
            continue;
        }
        if baseline.was_floating && baseline.prior_geometry.is_none() {
            baseline.prior_geometry = client_geometry(client);
        }
        let size = target_size
            .filter(|&(w, h)| w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0)
            .unwrap_or_else(|| {
                if baseline.was_floating {
                    (
                        client["size"][0].as_f64().unwrap_or(0.0) as f32,
                        client["size"][1].as_f64().unwrap_or(0.0) as f32,
                    )
                } else {
                    (
                        crate::pip_window::WIDTH,
                        (crate::pip_window::WIDTH / (16.0 / 9.0)).round(),
                    )
                }
            });
        let Some((x, y, w, h)) = fit_window(slot, size) else {
            continue;
        };
        let w = w.round() as i32;
        let h = h.round() as i32;
        let x = x.round() as i32;
        let y = y.round() as i32;

        let mut steps = Vec::new();
        if !cur_floating {
            steps.push((
                format!("dispatch setfloating address:{address}"),
                format!(
                    "hl.dispatch(hl.dsp.window.float({{action=\"on\",window=\"address:{address}\"}}))"
                ),
            ));
        }
        if !cur_tagged {
            steps.push((
                format!("dispatch tagwindow +pip address:{address}"),
                format!(
                    "hl.dispatch(hl.dsp.window.tag({{tag=\"+pip\",window=\"address:{address}\"}}))"
                ),
            ));
        }
        steps.push((
            format!("dispatch resizewindowpixel exact {w} {h},address:{address}"),
            format!(
                "hl.dispatch(hl.dsp.window.resize({{x={w},y={h},relative=false,window=\"address:{address}\"}}))"
            ),
        ));
        steps.push((
            format!("dispatch movewindowpixel exact {x} {y},address:{address}"),
            format!(
                "hl.dispatch(hl.dsp.window.move({{x={x},y={y},relative=false,window=\"address:{address}\"}}))"
            ),
        ));
        if !cur_pinned {
            steps.push((
                format!("dispatch pin address:{address}"),
                format!("hl.dispatch(hl.dsp.window.pin({{window=\"address:{address}\"}}))"),
            ));
        }
        steps.push((
            format!("dispatch alterzorder top,address:{address}"),
            format!(
                "hl.dispatch(hl.dsp.window.alter_zorder({{mode=\"top\",window=\"address:{address}\"}}))"
            ),
        ));

        match dispatch_batch(path, &steps) {
            DispatchResult::Completed => {
                placed.insert(
                    address.to_owned(),
                    Placement {
                        state: PlacementState::Active,
                        ..baseline
                    },
                );
                log::info!("iptv pip: arranged new window in slot {index}");
            }
            DispatchResult::FailedPartial => {
                // Earlier commands already mutated the window; retain the
                // original baseline so retry or leave can reconcile cleanly.
                placed.insert(
                    address.to_owned(),
                    Placement {
                        state: PlacementState::PendingEnter,
                        ..baseline
                    },
                );
                needs_retry = true;
            }
            DispatchResult::FailedNoMutation => {
                if existing.is_some() {
                    needs_retry = true;
                }
            }
        }
    }
    needs_retry
}

fn fit_window(slot: (f32, f32, f32, f32), size: (f32, f32)) -> Option<(f32, f32, f32, f32)> {
    let (w, h) = size;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let scale = (slot.2 / w).min(slot.3 / h).min(1.0);
    let (w, h) = (w * scale, h * scale);
    Some((slot.0 + slot.2 - w, slot.1 + slot.3 - h, w, h))
}

fn work_area(monitor: &Value) -> (f32, f32, f32, f32) {
    let number = |key: &str| monitor[key].as_f64().unwrap_or(0.0) as f32;
    let scale = monitor["scale"]
        .as_f64()
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(1.0) as f32;
    // Hyprland reports the pixel-mode size separately from its transform.
    let (width, height) = if monitor["transform"].as_u64().unwrap_or(0) % 2 == 1 {
        (number("height"), number("width"))
    } else {
        (number("width"), number("height"))
    };
    let reserved = |i| monitor["reserved"][i].as_f64().unwrap_or(0.0) as f32;
    (
        number("x") + reserved(0),
        number("y") + reserved(1),
        width / scale - reserved(0) - reserved(2),
        height / scale - reserved(1) - reserved(3),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;

    #[test]
    fn mixed_video_shapes_fit_separate_slots_without_stretching() {
        for area in [(0.0, 0.0, 1920.0, 1080.0), (-720.0, -200.0, 720.0, 1280.0)] {
            let slots = crate::pip_window::popup_rects(area, 4);
            let sizes = [
                (600.0, 450.0),
                (600.0, 338.0),
                (600.0, 257.0),
                (600.0, 450.0),
            ];
            let mut placed = Vec::new();
            for (slot, size) in slots.into_iter().zip(sizes) {
                let (x, y, w, h) = fit_window(slot, size).unwrap();
                assert!((w / h - size.0 / size.1).abs() < 0.001);
                assert!(w <= size.0 && h <= size.1);
                assert!(
                    x >= area.0
                        && y >= area.1
                        && x + w <= area.0 + area.2 + 0.01
                        && y + h <= area.1 + area.3 + 0.01
                );
                for &(a, b, c, d) in &placed {
                    assert!(x + w <= a || a + c <= x || y + h <= b || b + d <= y);
                }
                placed.push((x, y, w, h));
            }
        }
        assert_eq!(
            fit_window((0.0, 0.0, 600.0, 450.0), (600.0, 450.0))
                .unwrap()
                .2,
            600.0
        );
    }

    #[test]
    fn transformed_monitor_slots_stay_in_the_scaled_work_area() {
        for transform in 0..8 {
            let monitor = json!({"x":-1280, "y":-240, "width":1920, "height":1080,
                "scale":1.5, "reserved":[12,24,36,48], "transform":transform});
            let area = work_area(&monitor);
            let expected = if transform % 2 == 1 {
                (672.0, 1208.0)
            } else {
                (1232.0, 648.0)
            };
            assert_eq!(area, (-1268.0, -216.0, expected.0, expected.1));
            for (x, y, w, h) in crate::pip_window::popup_rects(area, 4) {
                assert!(x >= area.0 && y >= area.1);
                assert!(x + w <= area.0 + area.2 + 0.01 && y + h <= area.1 + area.3 + 0.01);
            }
        }
    }

    fn placement(slot: usize) -> Placement {
        Placement {
            slot,
            state: PlacementState::Active,
            was_floating: true,
            was_pinned: true,
            was_maximized: false,
            added_pip_tag: false,
            prior_geometry: None,
        }
    }

    #[test]
    fn snapshot_and_cache_update_are_one_serial_operation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hypr.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let cache = Arc::new(Mutex::new(Some(HashMap::from([(
            "0x1".into(),
            placement(0),
        )]))));
        let worker_cache = cache.clone();
        let worker = std::thread::spawn(move || arrange_at(&path, &worker_cache, None));
        for command in ["j/clients", "j/monitors"] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut data = [0; 64];
            let n = stream.read(&mut data).unwrap();
            assert_eq!(&data[..n], command.as_bytes());
            // Neither a stale worker nor a cache update can overtake this
            // pending snapshot, even while IPC is waiting on the compositor.
            assert!(cache.try_lock().is_err());
            stream.write_all(b"[]").unwrap();
        }
        worker.join().unwrap();
        assert!(cache.lock().unwrap().as_ref().unwrap().is_empty());
    }

    /// A local compositor protocol fixture: inspect actual bytes on UnixStream,
    /// including unexpected mutations after a cached placement.
    struct IpcMock {
        _directory: tempfile::TempDir,
        path: PathBuf,
        done: std::sync::mpsc::Sender<()>,
        worker: std::thread::JoinHandle<Vec<String>>,
    }
    impl IpcMock {
        fn new(replies: Vec<(&'static str, Vec<u8>)>) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("compositor.sock");
            let listener = UnixListener::bind(&path).unwrap();
            listener.set_nonblocking(true).unwrap();
            let (done, finished) = std::sync::mpsc::channel();
            let (ready, started) = std::sync::mpsc::sync_channel(0);
            let worker = std::thread::spawn(move || {
                let mut commands = Vec::new();
                ready.send(()).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false).unwrap();
                            stream
                                .set_read_timeout(Some(Duration::from_secs(1)))
                                .unwrap();
                            let mut bytes = [0; 8192];
                            let count = stream.read(&mut bytes).unwrap();
                            let command = String::from_utf8(bytes[..count].to_vec()).unwrap();
                            let (prefix, reply) =
                                replies.get(commands.len()).unwrap_or_else(|| {
                                    panic!("unexpected compositor command: {command}")
                                });
                            assert!(
                                command.starts_with(prefix),
                                "{command} must start with {prefix}"
                            );
                            commands.push(command);
                            stream.write_all(reply).unwrap();
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if finished.try_recv().is_ok() {
                                break;
                            }
                            assert!(
                                std::time::Instant::now() < deadline,
                                "fixture was never finished"
                            );
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => panic!("compositor fixture: {error}"),
                    }
                }
                assert_eq!(commands.len(), replies.len(), "missing compositor request");
                commands
            });
            // A bound socket can connect before its worker is scheduled.
            // Acknowledge startup before the request's 500 ms budget begins.
            // Nothing before this acknowledgement blocks; a worker panic
            // disconnects the channel. Scheduling is not a protocol deadline.
            started
                .recv()
                .expect("compositor fixture worker did not start");
            Self {
                _directory: directory,
                path,
                done,
                worker,
            }
        }
        fn finish(self) -> Vec<String> {
            self.done.send(()).unwrap();
            self.worker.join().unwrap()
        }
    }

    fn client(address: &str) -> Value {
        json!({"address":address, "pid":std::process::id(),
            "title":crate::pip_window::TITLE, "floating":true,
            "pinned":true, "tags":["pip*"], "fullscreen":0,
            "monitor":1, "at":[100,200], "size":[600,338]})
    }
    fn monitors() -> Vec<u8> {
        serde_json::to_vec(&json!([{"id":1,"x":0,"y":0,"width":1920,
            "height":1080,"scale":1,"reserved":[0,0,0,0]}]))
        .unwrap()
    }
    fn snapshot(clients: Value) -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("j/clients", serde_json::to_vec(&clients).unwrap()),
            ("j/monitors", monitors()),
        ]
    }

    #[test]
    fn legacy_compositor_does_not_take_over_native_maximize() {
        let probe = "eval assert(type(hl.dsp.window.fullscreen_state) == 'function')";
        for (reply, supported) in [(b"unknown request".as_slice(), false), (b"ok", true)] {
            let server = IpcMock::new(vec![(probe, reply.to_vec())]);
            assert_eq!(query_addressed_modes(&server.path), supported);
            server.finish();
        }
    }

    #[test]
    fn maximized_window_is_normalized_for_compact_mode_and_maximized_on_exit() {
        let mut window = client("0x54");
        window["fullscreen"] = json!(1);
        window["pinned"] = json!(false);
        window["tags"] = json!([]);
        let cache = Mutex::new(None);
        let mut replies = snapshot(json!([window.clone()]));
        replies.push((
            "eval hl.dispatch(hl.dsp.window.fullscreen_state({internal=0,client=0,action=\"set\",window=\"address:0x54\"}))",
            b"ok".to_vec(),
        ));
        let server = IpcMock::new(replies);
        assert!(arrange_at(&server.path, &cache, Some((600.0, 338.0))));
        server.finish();

        window["fullscreen"] = json!(0);
        let mut replies = snapshot(json!([window.clone()]));
        replies.extend([
            ("dispatch tagwindow +pip address:0x54", b"ok".to_vec()),
            ("dispatch resizewindowpixel exact ", b"ok".to_vec()),
            ("dispatch movewindowpixel exact ", b"ok".to_vec()),
            ("dispatch pin address:0x54", b"ok".to_vec()),
            ("dispatch alterzorder top,address:0x54", b"ok".to_vec()),
        ]);
        let server = IpcMock::new(replies);
        assert!(!arrange_at(&server.path, &cache, Some((600.0, 338.0))));
        server.finish();

        window["title"] = json!("Synthetic normal title");
        window["pinned"] = json!(true);
        window["tags"] = json!(["pip"]);
        let mut replies = snapshot(json!([window]));
        replies.extend([
            ("dispatch pin address:0x54", b"ok".to_vec()),
            ("dispatch tagwindow -pip address:0x54", b"ok".to_vec()),
            ("dispatch resizewindowpixel exact 600 338,address:0x54", b"ok".to_vec()),
            ("dispatch movewindowpixel exact 100 200,address:0x54", b"ok".to_vec()),
            (
                "eval hl.dispatch(hl.dsp.window.fullscreen_state({internal=1,client=1,action=\"set\",window=\"address:0x54\"}))",
                b"ok".to_vec(),
            ),
        ]);
        let server = IpcMock::new(replies);
        assert!(!arrange_at(&server.path, &cache, None));
        server.finish();
        assert!(cache.lock().unwrap().as_ref().unwrap().is_empty());
    }

    #[test]
    fn placement_targets_only_own_valid_new_windows_and_respects_existing_slots() {
        let mut foreign = client("0x30");
        foreign["pid"] = json!(u64::from(std::process::id()) + 1);
        let mut another_title = client("0x31");
        another_title["title"] = json!("Synthetic other window");
        let mut fullscreen = client("0x32");
        fullscreen["fullscreen"] = json!(2);
        let mut missing_address = client("0x33");
        missing_address.as_object_mut().unwrap().remove("address");
        let mut missing_monitor = client("0x34");
        missing_monitor["monitor"] = json!(99);
        let mut zero_size = client("0x35");
        zero_size["size"] = json!([0, 338]);
        let clients = json!([
            client("0x1"),
            client("0x2"),
            foreign,
            another_title,
            fullscreen,
            client("0x2;dispatch"),
            client("not-an-address"),
            missing_address,
            missing_monitor,
            zero_size
        ]);
        let cache = Mutex::new(Some(HashMap::from([
            ("0x1".into(), placement(2)),
            ("0xdead".into(), placement(1)),
        ])));
        let mut replies = snapshot(clients.clone());
        replies.extend([
            ("dispatch resizewindowpixel exact ", b"ok".to_vec()),
            ("dispatch movewindowpixel exact ", b"ok\n".to_vec()),
            ("dispatch alterzorder top,", b"ok".to_vec()),
        ]);
        let server = IpcMock::new(replies);
        arrange_at(&server.path, &cache, None);
        let commands = server.finish();
        assert!(
            commands[2..]
                .iter()
                .all(|command| command.ends_with(",address:0x2"))
        );
        assert_eq!(
            cache.lock().unwrap().as_ref().unwrap().get("0x2"),
            Some(&Placement {
                slot: 0,
                state: PlacementState::Active,
                was_floating: true,
                was_pinned: true,
                was_maximized: false,
                added_pip_tag: false,
                prior_geometry: Some((100, 200, 600, 338)),
            })
        );
        assert!(
            !cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .contains_key("0xdead")
        );
        // A later snapshot must not move either an existing or newly cached PiP.
        let server = IpcMock::new(snapshot(clients));
        arrange_at(&server.path, &cache, None);
        assert_eq!(server.finish(), ["j/clients", "j/monitors"]);
    }

    #[test]
    fn tiled_window_entering_pip_is_floated_tagged_sized_pinned_and_restored_on_leave() {
        let mut tiled = client("0x42");
        tiled["floating"] = json!(false);
        tiled["pinned"] = json!(false);
        tiled["tags"] = json!(["omarchy-titlebar*"]);
        tiled["at"] = json!([0, 26]);
        tiled["size"] = json!([1482, 1678]);

        let cache = Mutex::new(None);
        // Modern Hyprland (0.54+): legacy text dispatch fails, Lua eval succeeds.
        let mut enter_replies = snapshot(json!([tiled.clone()]));
        enter_replies.push((
            "dispatch setfloating address:0x42",
            b"error: 3 syntax".to_vec(),
        ));
        enter_replies.push((
            "eval hl.dispatch(hl.dsp.window.float({action=\"on\",window=\"address:0x42\"}))",
            b"ok".to_vec(),
        ));
        let server = IpcMock::new(enter_replies);
        arrange_at(&server.path, &cache, Some((600.0, 338.0)));
        let commands = server.finish();
        let modern = commands.last().unwrap();
        assert!(modern.contains("hl.dsp.window.float({action=\"on\",window=\"address:0x42\"})"));
        assert!(modern.contains("hl.dsp.window.tag({tag=\"+pip\",window=\"address:0x42\"})"));
        assert!(modern.contains(
            "hl.dsp.window.resize({x=600,y=338,relative=false,window=\"address:0x42\"})"
        ));
        assert!(modern.contains("hl.dsp.window.move("));
        assert!(modern.contains("hl.dsp.window.pin({window=\"address:0x42\"})"));
        assert!(
            modern.contains("hl.dsp.window.alter_zorder({mode=\"top\",window=\"address:0x42\"})")
        );
        assert_eq!(
            cache.lock().unwrap().as_ref().unwrap().get("0x42"),
            Some(&Placement {
                slot: 0,
                state: PlacementState::Active,
                was_floating: false,
                was_pinned: false,
                was_maximized: false,
                added_pip_tag: true,
                prior_geometry: None,
            })
        );

        // Leaving compact mode restores title -> unpin, untag, and retile.
        let mut left = tiled;
        left["title"] = json!("Patina");
        left["floating"] = json!(true);
        left["pinned"] = json!(true);
        left["tags"] = json!(["omarchy-titlebar*", "pip"]);
        let mut leave_replies = snapshot(json!([left]));
        leave_replies.push(("dispatch pin address:0x42", b"error: 3 syntax".to_vec()));
        leave_replies.push((
            "eval hl.dispatch(hl.dsp.window.pin({window=\"address:0x42\"}))",
            b"ok".to_vec(),
        ));
        let server = IpcMock::new(leave_replies);
        arrange_at(&server.path, &cache, None);
        let commands = server.finish();
        let restore = commands.last().unwrap();
        let pin_pos = restore
            .find("hl.dsp.window.pin({window=\"address:0x42\"})")
            .unwrap();
        let untag_pos = restore
            .find("hl.dsp.window.tag({tag=\"-pip\",window=\"address:0x42\"})")
            .unwrap();
        let retile_pos = restore
            .find("hl.dsp.window.float({action=\"off\",window=\"address:0x42\"})")
            .unwrap();
        assert!(pin_pos < retile_pos, "must unpin before retiling");
        assert!(untag_pos < retile_pos);
        assert!(cache.lock().unwrap().as_ref().unwrap().is_empty());
    }

    #[test]
    fn floating_window_entering_pip_restores_prior_geometry_on_leave() {
        let mut floating = client("0x77");
        floating["floating"] = json!(true);
        floating["pinned"] = json!(false);
        floating["tags"] = json!(["omarchy-titlebar*"]);
        floating["at"] = json!([250, 140]);
        floating["size"] = json!([1200, 800]);

        let cache = Mutex::new(None);
        let mut enter_replies = snapshot(json!([floating.clone()]));
        enter_replies.push((
            "dispatch tagwindow +pip address:0x77",
            b"error: 3 syntax".to_vec(),
        ));
        enter_replies.push((
            "eval hl.dispatch(hl.dsp.window.tag({tag=\"+pip\",window=\"address:0x77\"}))",
            b"ok".to_vec(),
        ));
        let server = IpcMock::new(enter_replies);
        arrange_at(&server.path, &cache, Some((600.0, 450.0)));
        let commands = server.finish();
        let modern = commands.last().unwrap();
        assert!(!modern.contains("hl.dsp.window.float("));
        assert!(modern.contains(
            "hl.dsp.window.resize({x=600,y=450,relative=false,window=\"address:0x77\"})"
        ));
        assert!(modern.contains("hl.dsp.window.pin({window=\"address:0x77\"})"));

        let mut left = floating;
        left["title"] = json!("Patina");
        left["pinned"] = json!(true);
        left["tags"] = json!(["omarchy-titlebar*", "pip"]);
        left["at"] = json!([1304, 614]);
        left["size"] = json!([600, 450]);
        let mut leave_replies = snapshot(json!([left]));
        leave_replies.push(("dispatch pin address:0x77", b"error: 3 syntax".to_vec()));
        leave_replies.push((
            "eval hl.dispatch(hl.dsp.window.pin({window=\"address:0x77\"}))",
            b"ok".to_vec(),
        ));
        let server = IpcMock::new(leave_replies);
        arrange_at(&server.path, &cache, None);
        let commands = server.finish();
        let restore = commands.last().unwrap();
        assert!(!restore.contains("hl.dsp.window.float("));
        assert!(restore.contains(
            "hl.dsp.window.resize({x=1200,y=800,relative=false,window=\"address:0x77\"})"
        ));
        assert!(
            restore.contains(
                "hl.dsp.window.move({x=250,y=140,relative=false,window=\"address:0x77\"})"
            )
        );
        assert!(cache.lock().unwrap().as_ref().unwrap().is_empty());
    }

    #[test]
    fn legacy_failures_try_modern_dispatch_and_cache_only_acknowledged_placements() {
        for resize_ok in [false, true] {
            for modern_ok in [false, true] {
                let cache = Mutex::new(None);
                let mut replies = snapshot(json!([client("0xab")]));
                replies.push((
                    "dispatch resizewindowpixel exact ",
                    if resize_ok {
                        b"ok".to_vec()
                    } else {
                        b"unknown dispatcher".to_vec()
                    },
                ));
                if resize_ok {
                    replies.push((
                        "dispatch movewindowpixel exact ",
                        b"unknown dispatcher".to_vec(),
                    ));
                }
                replies.push((
                    if resize_ok {
                        "eval hl.dispatch(hl.dsp.window.move("
                    } else {
                        "eval hl.dispatch(hl.dsp.window.resize("
                    },
                    if modern_ok {
                        b"ok".to_vec()
                    } else {
                        b"rejected".to_vec()
                    },
                ));
                let server = IpcMock::new(replies);
                arrange_at(&server.path, &cache, None);
                let commands = server.finish();
                let modern = commands.last().unwrap();
                assert_eq!(
                    modern.matches("window=\"address:0xab\"").count(),
                    if resize_ok { 2 } else { 3 }
                );
                assert!(modern.contains("hl.dsp.window.move("));
                assert!(modern.contains("hl.dsp.window.alter_zorder("));
                assert_eq!(modern.contains("hl.dsp.window.resize("), !resize_ok);
                assert_eq!(
                    cache
                        .lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .get("0xab")
                        .is_some_and(|p| p.state == PlacementState::Active),
                    modern_ok
                );
                if !modern_ok {
                    // A rejected mutation must be retried, not marked as Active.
                    let mut replies = snapshot(json!([client("0xab")]));
                    replies.extend([
                        ("dispatch resizewindowpixel exact ", b"ok".to_vec()),
                        ("dispatch movewindowpixel exact ", b"ok".to_vec()),
                        ("dispatch alterzorder top,", b"ok".to_vec()),
                    ]);
                    let retry = IpcMock::new(replies);
                    arrange_at(&retry.path, &cache, None);
                    retry.finish();
                    assert_eq!(
                        cache
                            .lock()
                            .unwrap()
                            .as_ref()
                            .unwrap()
                            .get("0xab")
                            .map(|p| (p.slot, p.state)),
                        Some((0, PlacementState::Active))
                    );
                }
            }
        }
    }

    #[test]
    fn partial_legacy_failure_after_pin_never_replays_pin_toggle() {
        let mut tiled = client("0x55");
        tiled["floating"] = json!(false);
        tiled["pinned"] = json!(false);
        tiled["tags"] = json!([]);
        tiled["size"] = json!([1280, 720]);

        let cache = Mutex::new(None);
        let mut replies = snapshot(json!([tiled]));
        replies.extend([
            ("dispatch setfloating address:0x55", b"ok".to_vec()),
            ("dispatch tagwindow +pip address:0x55", b"ok".to_vec()),
            ("dispatch resizewindowpixel exact ", b"ok".to_vec()),
            ("dispatch movewindowpixel exact ", b"ok".to_vec()),
            ("dispatch pin address:0x55", b"ok".to_vec()),
            (
                "dispatch alterzorder top,address:0x55",
                b"unknown dispatcher".to_vec(),
            ),
            (
                "eval hl.dispatch(hl.dsp.window.alter_zorder({mode=\"top\",window=\"address:0x55\"}))",
                b"ok".to_vec(),
            ),
        ]);
        let server = IpcMock::new(replies);
        assert!(!arrange_at(&server.path, &cache, Some((600.0, 338.0))));
        let commands = server.finish();
        let modern = commands.last().unwrap();
        assert!(!modern.contains("hl.dsp.window.pin("));
        assert!(!modern.contains("hl.dsp.window.float("));
        assert!(cache.lock().unwrap().as_ref().unwrap().contains_key("0x55"));
    }

    #[test]
    fn failed_restore_retains_placement_until_retry_succeeds() {
        let mut left = client("0x66");
        left["title"] = json!("Patina");
        left["floating"] = json!(true);
        left["pinned"] = json!(true);
        left["tags"] = json!(["pip"]);

        let entry = Placement {
            slot: 1,
            state: PlacementState::Active,
            was_floating: false,
            was_pinned: false,
            was_maximized: false,
            added_pip_tag: true,
            prior_geometry: None,
        };
        let cache = Mutex::new(Some(HashMap::from([("0x66".into(), entry)])));

        // First restore attempt fails -> entry stays PendingRestore and requests retry.
        let mut fail_replies = snapshot(json!([left.clone()]));
        fail_replies.push(("dispatch pin address:0x66", b"error".to_vec()));
        fail_replies.push((
            "eval hl.dispatch(hl.dsp.window.pin({window=\"address:0x66\"}))",
            b"rejected".to_vec(),
        ));
        let server = IpcMock::new(fail_replies);
        assert!(arrange_at(&server.path, &cache, None));
        server.finish();
        assert_eq!(
            cache.lock().unwrap().as_ref().unwrap().get("0x66"),
            Some(&Placement {
                state: PlacementState::PendingRestore,
                ..entry
            })
        );

        // Retry succeeds via legacy dispatch -> entry removed.
        let mut retry_replies = snapshot(json!([left]));
        retry_replies.extend([
            ("dispatch pin address:0x66", b"ok".to_vec()),
            ("dispatch tagwindow -pip address:0x66", b"ok".to_vec()),
            ("dispatch settiled address:0x66", b"ok".to_vec()),
        ]);
        let server = IpcMock::new(retry_replies);
        assert!(!arrange_at(&server.path, &cache, None));
        server.finish();
        assert!(cache.lock().unwrap().as_ref().unwrap().is_empty());
    }

    #[test]
    fn departed_fullscreen_window_preserves_pin_baseline_and_completes_on_exit() {
        let mut left_fs = client("0x88");
        left_fs["title"] = json!("Patina");
        left_fs["floating"] = json!(true);
        // Simulate `binds:allow_pin_fullscreen=true`: Hyprland temporarily
        // clears `pinned` while fullscreen, then restores `pinned: true` on exit.
        left_fs["pinned"] = json!(false);
        left_fs["fullscreen"] = json!(2);
        left_fs["tags"] = json!(["pip"]);

        let cache = Mutex::new(Some(HashMap::from([(
            "0x88".into(),
            Placement {
                slot: 0,
                state: PlacementState::Active,
                was_floating: false,
                was_pinned: false,
                was_maximized: false,
                added_pip_tag: true,
                prior_geometry: None,
            },
        )])));

        // While fullscreen, untag applies, but original `was_pinned: false` is preserved.
        let mut fs_replies = snapshot(json!([left_fs.clone()]));
        fs_replies.push(("dispatch tagwindow -pip address:0x88", b"ok".to_vec()));
        let server = IpcMock::new(fs_replies);
        arrange_at(&server.path, &cache, None);
        server.finish();
        assert_eq!(
            cache.lock().unwrap().as_ref().unwrap().get("0x88"),
            Some(&Placement {
                slot: 0,
                state: PlacementState::PendingRestore,
                was_floating: false,
                was_pinned: false,
                was_maximized: false,
                added_pip_tag: true,
                prior_geometry: None,
            })
        );

        // On fullscreen exit, Hyprland restores `pinned: true` -> still unpins & retiles.
        let mut exited_fs = left_fs;
        exited_fs["pinned"] = json!(true);
        exited_fs["fullscreen"] = json!(0);
        exited_fs["tags"] = json!([]);
        let mut exit_replies = snapshot(json!([exited_fs]));
        exit_replies.extend([
            ("dispatch pin address:0x88", b"ok".to_vec()),
            ("dispatch settiled address:0x88", b"ok".to_vec()),
        ]);
        let server = IpcMock::new(exit_replies);
        arrange_at(&server.path, &cache, None);
        server.finish();
        assert!(cache.lock().unwrap().as_ref().unwrap().is_empty());
    }

    #[test]
    fn reentering_pip_after_deferred_restore_reapplies_and_keeps_original_baseline() {
        let mut reentered = client("0x89");
        reentered["floating"] = json!(true);
        reentered["pinned"] = json!(false);
        reentered["fullscreen"] = json!(0);
        reentered["tags"] = json!([]);

        let cache = Mutex::new(Some(HashMap::from([(
            "0x89".into(),
            Placement {
                slot: 0,
                state: PlacementState::PendingRestore,
                was_floating: false,
                was_pinned: false,
                was_maximized: false,
                added_pip_tag: true,
                prior_geometry: None,
            },
        )])));

        let mut replies = snapshot(json!([reentered]));
        replies.extend([
            ("dispatch tagwindow +pip address:0x89", b"ok".to_vec()),
            (
                "dispatch resizewindowpixel exact 600 338,address:0x89",
                b"ok".to_vec(),
            ),
            ("dispatch movewindowpixel exact ", b"ok".to_vec()),
            ("dispatch pin address:0x89", b"ok".to_vec()),
            ("dispatch alterzorder top,address:0x89", b"ok".to_vec()),
        ]);
        let server = IpcMock::new(replies);
        assert!(!arrange_at(&server.path, &cache, Some((600.0, 338.0))));
        server.finish();
        assert_eq!(
            cache.lock().unwrap().as_ref().unwrap().get("0x89"),
            Some(&Placement {
                slot: 0,
                state: PlacementState::Active,
                was_floating: false,
                was_pinned: false,
                was_maximized: false,
                added_pip_tag: true,
                prior_geometry: None,
            })
        );
    }

    #[test]
    fn partial_entry_failure_retains_original_baseline_for_retry_or_leave() {
        let mut tiled = client("0x8a");
        tiled["floating"] = json!(false);
        tiled["pinned"] = json!(false);
        tiled["tags"] = json!([]);
        tiled["size"] = json!([1280, 720]);

        let cache = Mutex::new(None);
        let mut replies = snapshot(json!([tiled]));
        replies.extend([
            ("dispatch setfloating address:0x8a", b"ok".to_vec()),
            ("dispatch tagwindow +pip address:0x8a", b"ok".to_vec()),
            ("dispatch resizewindowpixel exact ", b"ok".to_vec()),
            ("dispatch movewindowpixel exact ", b"ok".to_vec()),
            ("dispatch pin address:0x8a", b"ok".to_vec()),
            ("dispatch alterzorder top,address:0x8a", b"error".to_vec()),
            (
                "eval hl.dispatch(hl.dsp.window.alter_zorder({mode=\"top\",window=\"address:0x8a\"}))",
                b"rejected".to_vec(),
            ),
        ]);
        let server = IpcMock::new(replies);
        assert!(arrange_at(&server.path, &cache, Some((600.0, 338.0))));
        server.finish();
        assert_eq!(
            cache.lock().unwrap().as_ref().unwrap().get("0x8a"),
            Some(&Placement {
                slot: 0,
                state: PlacementState::PendingEnter,
                was_floating: false,
                was_pinned: false,
                was_maximized: false,
                added_pip_tag: true,
                prior_geometry: None,
            })
        );
    }

    #[test]
    fn helpers_cover_boolean_fullscreen_tags_and_tiled_invalid_size_fallback() {
        assert!(is_fullscreen(&json!({"fullscreen": true})));
        assert!(is_fullscreen(&json!({"fullscreen": 2})));
        assert!(!is_fullscreen(&json!({"fullscreen": false})));
        assert!(!is_fullscreen(&json!({"fullscreen": 0})));
        assert!(has_pip_tag(&json!({"tags": ["pip"]})));
        assert!(has_pip_tag(&json!({"tags": ["pip*"]})));
        assert!(!has_pip_tag(&json!({"tags": ["other"]})));
        assert!(!has_pip_tag(&json!({})));

        // Compact window still in boolean fullscreen requests a bounded retry.
        let mut fs_compact = client("0x99");
        fs_compact["fullscreen"] = json!(true);
        let cache = Mutex::new(None);
        let server = IpcMock::new(snapshot(json!([fs_compact])));
        assert!(arrange_at(&server.path, &cache, Some((600.0, 338.0))));
        server.finish();
        assert!(cache.lock().unwrap().as_ref().unwrap().is_empty());

        // Tiled window with invalid target_size falls back to 600x338.
        let mut tiled = client("0x9a");
        tiled["floating"] = json!(false);
        tiled["pinned"] = json!(true);
        tiled["tags"] = json!(["pip"]);
        tiled["size"] = json!([1920, 1080]);
        let mut replies = snapshot(json!([tiled]));
        replies.extend([
            ("dispatch setfloating address:0x9a", b"ok".to_vec()),
            (
                "dispatch resizewindowpixel exact 600 338,address:0x9a",
                b"ok".to_vec(),
            ),
            ("dispatch movewindowpixel exact ", b"ok".to_vec()),
            ("dispatch alterzorder top,address:0x9a", b"ok".to_vec()),
        ]);
        let server = IpcMock::new(replies);
        assert!(!arrange_at(&server.path, &cache, Some((f32::NAN, 0.0))));
        server.finish();
        assert!(cache.lock().unwrap().as_ref().unwrap().contains_key("0x9a"));
    }

    #[test]
    fn malformed_snapshots_or_unreachable_socket_preserve_previous_placements() {
        let original = Some(HashMap::from([("0x1".into(), placement(3))]));
        for replies in [
            vec![("j/clients", b"not json".to_vec())],
            vec![("j/clients", vec![0xff])],
            vec![
                ("j/clients", b"[]".to_vec()),
                ("j/monitors", b"not json".to_vec()),
            ],
            vec![("j/clients", b"{}".to_vec()), ("j/monitors", monitors())],
        ] {
            let cache = Mutex::new(original.clone());
            let server = IpcMock::new(replies);
            arrange_at(&server.path, &cache, None);
            server.finish();
            assert_eq!(*cache.lock().unwrap(), original);
        }
        let directory = tempfile::tempdir().unwrap();
        let cache = Mutex::new(original.clone());
        arrange_at(&directory.path().join("missing.sock"), &cache, None);
        assert_eq!(*cache.lock().unwrap(), original);
    }

    #[test]
    fn missing_monitors_and_invalid_dimensions_never_dispatch_mutations() {
        for monitor_reply in [b"{}".to_vec(), b"[]".to_vec(), monitors()] {
            let mut invalid = client("0x2");
            invalid["size"] = json!([600, 0]);
            let mut no_monitor = client("0x3");
            no_monitor["monitor"] = json!(99);
            let server = IpcMock::new(vec![
                (
                    "j/clients",
                    serde_json::to_vec(&json!([client("0x1"), invalid, no_monitor])).unwrap(),
                ),
                ("j/monitors", monitor_reply),
            ]);
            let cache = Mutex::new(Some(HashMap::from([("0x1".into(), placement(1))])));
            arrange_at(&server.path, &cache, None);
            assert_eq!(server.finish(), ["j/clients", "j/monitors"]);
            assert_eq!(
                *cache.lock().unwrap(),
                Some(HashMap::from([("0x1".into(), placement(1))]))
            );
        }
        for size in [
            (0.0, 1.0),
            (-1.0, 1.0),
            (1.0, 0.0),
            (f32::NAN, 1.0),
            (1.0, f32::INFINITY),
        ] {
            assert!(fit_window((0.0, 0.0, 600.0, 450.0), size).is_none());
        }
        assert_eq!(work_area(&json!({"scale":0})), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn an_unresponsive_compositor_is_bounded_and_the_next_request_can_recover() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("slow.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (entered, observed) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut command = [0; 9];
            stream.read_exact(&mut command).unwrap();
            assert_eq!(&command, b"j/clients");
            entered.send(()).unwrap();
            // Keep the peer open until the bounded client has returned.
            held.recv_timeout(Duration::from_secs(5))
                .expect("stalled compositor was not released");
        });
        let response = request(&path, "j/clients");
        observed
            .recv_timeout(Duration::from_secs(5))
            .expect("stalled compositor did not receive the request");
        assert!(response.is_none());
        release.send(()).unwrap();
        worker.join().unwrap();
        let server = IpcMock::new(vec![("j/clients", b"[]".to_vec())]);
        assert_eq!(request(&server.path, "j/clients"), Some("[]".into()));
        server.finish();
    }

    #[test]
    fn restore_confirmation_failure_and_addressed_mode_probe_work() {
        let server = IpcMock::new(vec![(
            "eval assert(type(hl.dsp.window.fullscreen_state) == 'function')",
            b"ok\n".to_vec(),
        )]);
        assert!(query_addressed_modes(&server.path));
        server.finish();

        let _ = supports_addressed_modes();

        // Install a pending restore on the schedule, bind it via remember_restore,
        // and confirm it when the compositor reports the expected pinned state.
        let generation = {
            let mut schedule = SCHEDULE.lock().expect("PiP schedule poisoned");
            schedule.restores.clear();
            schedule.generation = schedule.generation.wrapping_add(1);
            schedule.generation
        };
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let mut schedule = SCHEDULE.lock().expect("PiP schedule poisoned");
            schedule.restores.push(PendingRestore {
                title: "Synthetic restored title".into(),
                window: None,
                complete: Box::new(move |ok| {
                    let _ = tx.send(ok);
                }),
            });
        }
        let mut restored_client = client("0x77");
        restored_client["title"] = json!("Synthetic restored title");
        restored_client["pinned"] = json!(false);
        remember_restore(&restored_client, "0x77", false);

        // Stale generation returns early without touching callbacks.
        let server = IpcMock::new(vec![(
            "j/clients",
            serde_json::to_vec(&json!([restored_client.clone()])).unwrap(),
        )]);
        assert!(confirm_restores(&server.path, generation.wrapping_sub(1)));
        server.finish();
        assert!(rx.try_recv().is_err());

        // Malformed reply keeps the restore pending.
        let server = IpcMock::new(vec![("j/clients", b"not-json".to_vec())]);
        assert!(!confirm_restores(&server.path, generation));
        server.finish();
        assert!(rx.try_recv().is_err());

        // Matching reply completes the callback with true.
        let server = IpcMock::new(vec![(
            "j/clients",
            serde_json::to_vec(&json!([restored_client])).unwrap(),
        )]);
        assert!(confirm_restores(&server.path, generation));
        server.finish();
        assert_eq!(rx.try_recv(), Ok(true));

        // fail_restores ignores stale generations and fails active ones with false.
        let (tx2, rx2) = std::sync::mpsc::channel();
        {
            let mut schedule = SCHEDULE.lock().expect("PiP schedule poisoned");
            schedule.restores.push(PendingRestore {
                title: "Synthetic failed restore".into(),
                window: None,
                complete: Box::new(move |ok| {
                    let _ = tx2.send(ok);
                }),
            });
        }
        fail_restores(generation.wrapping_sub(1));
        assert!(rx2.try_recv().is_err());
        fail_restores(generation);
        assert_eq!(rx2.try_recv(), Ok(false));
    }
}
