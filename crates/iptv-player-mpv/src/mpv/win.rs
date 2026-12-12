//! Windows composition: prefers ANGLE (OpenGL ES on D3D11) rendering into
//! double-buffered shared `ID3D11Texture2D` surfaces wrapped as Direct2D
//! bitmaps, with automatic fallback to libmpv's software render API. No child
//! HWND can cover the guide. Each player retains its render context across
//! layout changes. A player window's `tv.pip` (one per window, its `surface`
//! prop naming the surface it shows) reads the same player's frames, never
//! opening another stream.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::frame_timing::now_us;
use super::win_diagnostics::{Drawn, Timing};
use super::{Inner, NAME, ffi, find, on_frame, param, pip, win_angle};
use crate::PlayerEvent;
pub use nsh_platform_windows::ComponentContext;
use nsh_platform_windows::{Components, NativeComponent, windows};
use serde_json::Value;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::{
        Direct2D::{
            Common::{
                D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
            },
            D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_LINEAR,
            ID2D1Bitmap1, ID2D1DeviceContext,
        },
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    },
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, HWND_MESSAGE, PostMessageW, RegisterClassW, SetTimer,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WNDCLASSW,
    },
};
use windows::core::{Interface, w};

// mpv/render.h: the stable software render parameters.
const SW_SIZE: i32 = 17;
const SW_FORMAT: i32 = 18;
const SW_STRIDE: i32 = 19;
const SW_POINTER: i32 = 20;
type Job = Box<dyn FnOnce() + Send>;
static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());
/// The UI thread's message-only window ([`create_wake_window`]), 0 without one.
static WAKE_WINDOW: AtomicIsize = AtomicIsize::new(0);
const WM_WAKE: u32 = WM_APP;
thread_local! {
    static TIMER: Cell<usize> = const { Cell::new(0) };
    /// The live `tv.pip` hosts, one per window showing a player.
    static HOSTS: RefCell<Vec<Weak<Host>>> = const { RefCell::new(Vec::new()) };
    /// Each player window's surface and the player drawing for it (its
    /// `popupSurface` prop).
    static ROUTES: RefCell<Routes> = RefCell::default();
}

/// Surface → player id, as the players' `popupSurface` props say.
#[derive(Default)]
struct Routes(HashMap<usize, u64>);

impl Routes {
    fn bind(&mut self, id: u64, surface: Option<usize>) {
        self.forget(id);
        if let Some(surface) = surface {
            self.0.insert(surface, id);
        }
    }

    fn forget(&mut self, id: u64) {
        // A late drop of an old player must not erase its replacement.
        self.0.retain(|_, player| *player != id);
    }

    /// The player a host on `surface` shows: its surface's, or, for a host
    /// without one, the picture-in-picture window's (`pip::wanted`).
    fn shown(&self, surface: Option<usize>, pip: Option<u64>) -> Option<u64> {
        match surface {
            Some(surface) => self.0.get(&surface).copied(),
            None => pip,
        }
    }
}

/// One `tv.pip`: its window's redraw handle and the surface it shows.
struct Host {
    ctx: ComponentContext,
    surface: Cell<Option<usize>>,
}

impl Host {
    fn shown(&self) -> Option<u64> {
        ROUTES.with(|r| r.borrow().shown(self.surface.get(), pip::wanted()))
    }
}

fn live_hosts() -> Vec<Rc<Host>> {
    HOSTS.with(|hosts| {
        let mut hosts = hosts.borrow_mut();
        hosts.retain(|host| host.strong_count() > 0);
        hosts.iter().filter_map(Weak::upgrade).collect()
    })
}

/// Whether a window's `tv.pip` shows player `id`: then that view, not the
/// player's own (laid out at nothing in the main window), is the one it
/// renders for.
fn shown_elsewhere(id: u64) -> bool {
    live_hosts().iter().any(|host| host.shown() == Some(id))
}

pub fn register(components: &Components) {
    TIMER.with(|timer| {
        if timer.get() == 0 {
            // SAFETY: timer is owned by this UI thread; callback has the Win32 ABI.
            let id = unsafe { SetTimer(None, 0, 16, Some(pump)) };
            assert_ne!(id, 0, "Could not start the player UI timer");
            timer.set(id);
            if let Err(e) = create_wake_window() {
                log::warn!("iptv mpv: no wake window ({e}); frames wait for the player timer");
            }
        }
    });
    components.register(
        NAME,
        Rc::new(|ctx| {
            let redraw = ctx.clone();
            let inner = Inner::new(ctx, |_| Video::new(redraw));
            inner.create_render();
            Box::new(Player(inner))
        }),
    );
    components.register(
        pip::VIEW,
        Rc::new(|ctx| {
            let host = Rc::new(Host {
                ctx,
                surface: Cell::new(None),
            });
            HOSTS.with(|hosts| hosts.borrow_mut().push(Rc::downgrade(&host)));
            Box::new(Pip(host))
        }),
    );
}

pub(super) fn on_main(f: impl FnOnce() + Send + 'static) {
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Box::new(f));
    // The timer alone is too coarse for video: Windows rounds its period up to
    // the system tick (often two, about 31 ms), and mpv drops each frame the
    // next one overtakes. It still runs the job should this post fail.
    let window = WAKE_WINDOW.load(Ordering::Acquire);
    if window != 0 {
        // SAFETY: posting to another thread's window is allowed and fails if
        // the window is gone.
        let _ =
            unsafe { PostMessageW(Some(HWND(window as *mut _)), WM_WAKE, WPARAM(0), LPARAM(0)) };
    }
}

/// Makes the window [`on_main`] posts to, on the UI thread. A window's
/// messages, unlike a thread's, are also dispatched by the system's modal
/// loops (moving or resizing a window, menus).
fn create_wake_window() -> windows::core::Result<()> {
    let class = w!("PatinaPlayerWake");
    // SAFETY: a static class name and a window procedure with the Win32 ABI.
    // The window lives as long as this thread.
    let window = unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wake_proc),
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            None,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?
    };
    WAKE_WINDOW.store(window.0 as isize, Ordering::Release);
    Ok(())
}

unsafe extern "system" fn wake_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_WAKE {
        run_jobs();
        return LRESULT(0);
    }
    // SAFETY: the arguments Windows passed.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Runs the jobs queued for the main thread. Windows calls this from its
/// message dispatch, and a panic must not unwind out of an `extern "system"`
/// function (the process aborts): a job that panics is logged and dropped,
/// and the next ones run.
fn run_jobs() {
    let jobs = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|e| e.into_inner()));
    for job in jobs {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
            log::error!("iptv mpv: a main-thread job panicked; the next ones run");
        }
    }
}

/// The UI timer: ticks the players, after any job whose wake-up did not
/// arrive. A round of ticks that panics is dropped, as in [`run_jobs`].
unsafe extern "system" fn pump(_: HWND, _: u32, _: usize, _: u32) {
    run_jobs();
    let ticked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let players: Vec<_> =
            super::PLAYERS.with(|p| p.borrow().values().filter_map(|p| p.upgrade()).collect());
        for player in players {
            if player.video.tick.get().elapsed() >= Duration::from_secs(1) {
                player.video.tick.set(Instant::now());
                player.tick();
                player.video.timing.borrow_mut().report(&player);
            }
        }
    }));
    if ticked.is_err() {
        log::error!("iptv mpv: a player tick panicked; the player timer goes on");
    }
}

pub(super) fn every_second(_: u64, _: fn(&Inner)) {
    // The UI timer ticks every live player. No per-player timers outlive it.
}

/// Which player each window shows may have changed: every window draws
/// again, and every player too (its own view may be the active one again).
pub(super) fn pip_sync() {
    for host in live_hosts() {
        host.ctx.redraw();
    }
    let players: Vec<_> =
        super::PLAYERS.with(|p| p.borrow().values().filter_map(Weak::upgrade).collect());
    for player in players {
        if let Some(angle) = player.video.angle.borrow_mut().as_mut() {
            angle.clear_d2d_cache();
        }
        player.video.frame.borrow_mut().bitmaps.clear();
        player.video.dirty.set(true);
        player.video.ctx.redraw();
    }
}

pub(super) struct Video {
    ctx: ComponentContext,
    tick: Cell<Instant>,
    dirty: Cell<bool>,
    /// Pending fresh-frame `(token, frame_generation)` waiting to be drawn to Direct2D.
    pending_first_render: Cell<Option<(i64, u64)>>,
    angle: RefCell<Option<win_angle::AngleContext>>,
    frame: RefCell<Frame>,
    timing: RefCell<Timing>,
}
#[derive(Default)]
struct Frame {
    pixels: Vec<PixelBlock>,
    width: i32,
    height: i32,
    generation: u64,
    bitmaps: HashMap<usize, (i32, i32, u64, ID2D1Bitmap1)>,
}
// libmpv requests 64-byte aligned rows and pointers for SIMD scaling.
#[repr(C, align(64))]
#[derive(Clone)]
struct PixelBlock([u8; 64]);
impl Video {
    pub(super) fn refresh_output(&self) -> Option<String> {
        super::win_refresh::output()
    }

    fn new(ctx: ComponentContext) -> Self {
        Self {
            ctx,
            tick: Cell::new(Instant::now()),
            dirty: Cell::new(true),
            pending_first_render: Cell::new(None),
            angle: RefCell::new(None),
            frame: RefCell::default(),
            timing: RefCell::default(),
        }
    }
    pub(super) fn redraw(&self) {
        self.dirty.set(true);
        // NSH repaints every window of the app on any component's redraw
        // (`Surface::invalidate`), so this reaches a player window's
        // `tv.pip` showing this player too.
        self.ctx.redraw();
    }
    pub(super) fn make_current(&self) -> bool {
        if let Some(angle) = self.angle.borrow().as_ref() {
            angle.make_current()
        } else {
            true
        }
    }
}

fn force_software_render() -> bool {
    std::env::var("IPTV_RS_WIN_RENDER")
        .ok()
        .is_some_and(|v| v.eq_ignore_ascii_case("sw"))
}

impl Inner {
    fn create_software_render(&self) -> bool {
        let Some(mpv) = &self.mpv else { return false };
        if std::env::var("IPTV_RS_HWDEC")
            .ok()
            .is_none_or(|v| v.trim().is_empty())
        {
            // Software rendering cannot use zero-copy `d3d11va`; prefer copy-back hwdec.
            mpv.set("hwdec", "auto-copy-safe");
        }
        let mut params = [
            param(ffi::MPV_RENDER_PARAM_API_TYPE, c"sw".as_ptr().cast_mut()),
            param(
                ffi::MPV_RENDER_PARAM_INVALID,
                std::ptr::null_mut::<c_void>(),
            ),
        ];
        let mut render = std::ptr::null_mut();
        // SAFETY: live mpv handle and a terminated parameter array.
        let result =
            unsafe { ffi::mpv_render_context_create(&mut render, mpv.0, params.as_mut_ptr()) };
        if result < 0 || render.is_null() {
            log::error!("iptv mpv: no software render context ({result})");
            return false;
        }
        log::info!("iptv mpv: using software render context");
        self.render.set(render);
        // SAFETY: waker stays alive until free_render removes this callback.
        unsafe {
            ffi::mpv_render_context_set_update_callback(
                render,
                Some(on_frame),
                Arc::as_ptr(&self.waker) as *mut c_void,
            )
        };
        true
    }

    fn fallback_to_software(&self, reason: &str) {
        log::warn!("iptv mpv: ANGLE runtime failure ({reason}); falling back to software renderer");
        let old_render = self.render.replace(std::ptr::null_mut());
        if !old_render.is_null() {
            let current = self.video.make_current();
            if !current {
                log::warn!(
                    "iptv mpv: ANGLE context could not be made current during fallback; freeing render context unbound"
                );
            }
            // SAFETY: `old_render` is owned by `self`. Either the original ANGLE
            // context is current, or `make_current()` explicitly unbound on failure
            // (e.g. `EGL_CONTEXT_LOST`) so ANGLE's GL cleanup calls are safe no-ops
            // while still satisfying libmpv's requirement to free the render context
            // before creating a replacement or destroying the mpv handle.
            unsafe {
                ffi::mpv_render_context_set_update_callback(old_render, None, std::ptr::null_mut());
                ffi::mpv_render_context_free(old_render);
            }
        }
        *self.video.angle.borrow_mut() = None;
        self.video.pending_first_render.set(None);
        if self.create_software_render() {
            let (reopen, resume_seek) = {
                let st = self.state.borrow();
                let reopen = st.url.is_some() && !st.suspended;
                let resume_seek = (reopen && !st.live)
                    .then_some(st.last_seekable_ms)
                    .flatten()
                    .filter(|&ms| ms > 0)
                    .map(|ms| (st.seek_id, ms));
                (reopen, resume_seek)
            };
            if reopen {
                // Freeing the active OpenGL render context tears down `vo_libmpv`
                // and fails the active video track; reopen the source on the new
                // software render context and restore seekable position if known.
                self.open(false);
                if let Some((id, ms)) = resume_seek {
                    self.send(super::worker::Cmd::Seek { id, ms });
                }
            } else {
                self.video.dirty.set(true);
                self.video.ctx.redraw();
            }
        } else {
            let mut st = self.state.borrow_mut();
            st.deferred = st.url.is_some();
        }
        // Release any retired shared ANGLE display held by idle/shuttered sibling
        // players so its refcount drops to 0 and `eglTerminate` runs promptly.
        let siblings: Vec<_> = super::PLAYERS.with(|p| {
            p.borrow()
                .values()
                .filter_map(Weak::upgrade)
                .filter(|other| other.id != self.id)
                .collect()
        });
        for sibling in siblings {
            let retired = sibling
                .video
                .angle
                .borrow()
                .as_ref()
                .is_some_and(win_angle::AngleContext::is_display_retired);
            if retired {
                sibling.fallback_to_software("shared_display_retired");
            }
        }
    }

    fn mark_first_render_if_fresh(&self, rendered: bool, fresh: bool) {
        if !rendered || !fresh {
            return;
        }
        let token = {
            let mut st = self.state.borrow_mut();
            if self.current(&st)
                && st.playing
                && !st.suspended
                && !st.first_rendered
                && st.token > 0
            {
                st.first_rendered = true;
                Some(st.token as u64)
            } else {
                None
            }
        };
        if let Some(token) = token {
            self.emit(vec![PlayerEvent::FirstRender { token }.wire()]);
        }
    }

    fn create_render(&self) -> bool {
        let Some(mpv) = &self.mpv else { return false };
        if !force_software_render()
            && let Some(angle) = win_angle::AngleContext::new()
        {
            let mut init = ffi::mpv_opengl_init_params {
                get_proc_address: Some(win_angle::get_proc_address),
                get_proc_address_ctx: std::ptr::null_mut(),
            };
            let mut params = [
                param(
                    ffi::MPV_RENDER_PARAM_API_TYPE,
                    c"opengl".as_ptr().cast_mut(),
                ),
                param(ffi::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, &mut init),
                param(
                    ffi::MPV_RENDER_PARAM_INVALID,
                    std::ptr::null_mut::<c_void>(),
                ),
            ];
            let mut render = std::ptr::null_mut();
            // SAFETY: live mpv handle, current ANGLE EGL context, terminated param array.
            let result =
                unsafe { ffi::mpv_render_context_create(&mut render, mpv.0, params.as_mut_ptr()) };
            if result >= 0 && !render.is_null() {
                log::info!("iptv mpv: using ANGLE D3D11 GPU render context");
                *self.video.angle.borrow_mut() = Some(angle);
                self.render.set(render);
                // SAFETY: waker stays alive until free_render removes this callback.
                unsafe {
                    ffi::mpv_render_context_set_update_callback(
                        render,
                        Some(on_frame),
                        Arc::as_ptr(&self.waker) as *mut c_void,
                    )
                };
                return true;
            }
            log::warn!(
                "iptv mpv: ANGLE OpenGL render context failed ({result}), falling back to sw"
            );
        }

        self.create_software_render()
    }

    /// Draws the player, timing a fresh frame while diagnostics are on.
    fn draw_windows(&self, dc: &ID2D1DeviceContext, size: (f32, f32), pip_view: bool) {
        if !self.video.timing.borrow_mut().follow(self) {
            self.draw_observed(dc, size, pip_view, None);
            return;
        }
        let start = now_us();
        let mut drawn = Drawn::default();
        self.draw_observed(dc, size, pip_view, Some(&mut drawn));
        if drawn.fresh {
            let angle = &self.video.angle;
            let gpu = angle.borrow_mut().as_mut().map(|angle| angle.gpu());
            let mut timing = self.video.timing.borrow_mut();
            timing.drew(self, dc, start, pip_view, gpu, &drawn);
        }
    }

    fn draw_observed(
        &self,
        dc: &ID2D1DeviceContext,
        size: (f32, f32),
        pip_view: bool,
        mut drawn: Option<&mut Drawn>,
    ) {
        let is_gpu = self.video.angle.borrow().is_some();
        let (mut dpi_x, mut dpi_y) = (96.0f32, 96.0f32);
        // SAFETY: live Direct2D device context on the UI thread.
        unsafe { dc.GetDpi(&mut dpi_x, &mut dpi_y) };
        let phys_size = (
            size.0 * (dpi_x / 96.0).max(1.0),
            size.1 * (dpi_y / 96.0).max(1.0),
        );
        let Some((width, height)) =
            output_size_capped(phys_size, pip_view, shown_elsewhere(self.id), is_gpu)
        else {
            return;
        };
        // The shutter stays opaque while tuning, stopped, or without a frame.
        // Drawing nothing here would expose the themed panels below the player.
        // SAFETY: the live draw context and finite component bounds belong to this UI thread.
        unsafe {
            if let Ok(black) = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
                None,
            ) {
                dc.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: size.0,
                        bottom: size.1,
                    },
                    &black,
                );
            }
        }
        let (shutter, playing, pending_evidence, current_token, deferred, suspended) = {
            let st = self.state.borrow();
            (
                st.shutter,
                st.playing,
                !st.first_rendered && st.token > 0,
                st.token,
                st.deferred,
                st.suspended,
            )
        };
        let mut render = self.render.get();
        if render.is_null()
            && self.mpv.is_some()
            && !is_gpu
            && !suspended
            && (deferred || playing)
            && self.create_software_render()
        {
            render = self.render.get();
            if deferred || self.state.borrow().url.is_some() {
                self.open(false);
                return;
            }
        }
        if shutter || render.is_null() {
            return;
        }

        // GPU path: triple-buffered ANGLE D3D11 shared texture wrapped as a Direct2D bitmap.
        if is_gpu {
            let mut gpu_failed: Option<&'static str> = None;
            let mut drew_generation: Option<u64> = None;
            let mut fresh_frame = false;
            {
                let mut angle_guard = self.video.angle.borrow_mut();
                if let Some(angle) = angle_guard.as_mut() {
                    let size_changed = angle.target_size() != Some((width, height));
                    if playing && (size_changed || self.video.dirty.get()) {
                        if angle.begin_frame(width, height) {
                            self.video.dirty.set(false);
                            let fresh = self.next_frame_is_fresh(
                                render,
                                pending_evidence,
                                drawn.as_deref_mut().map(|drawn| &mut drawn.requested_at),
                            );
                            let mut fbo = ffi::mpv_opengl_fbo {
                                fbo: 0,
                                w: width,
                                h: height,
                                internal_format: 0,
                            };
                            let mut flip = 0i32;
                            let mut block = 0i32;
                            let mut params = [
                                param(ffi::MPV_RENDER_PARAM_OPENGL_FBO, &mut fbo),
                                param(ffi::MPV_RENDER_PARAM_FLIP_Y, &mut flip),
                                param(ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &mut block),
                                param(
                                    ffi::MPV_RENDER_PARAM_INVALID,
                                    std::ptr::null_mut::<c_void>(),
                                ),
                            ];
                            // SAFETY: ANGLE EGL context with back shared D3D11 pbuffer is current on this UI thread.
                            let rc = unsafe {
                                ffi::mpv_render_context_render(render, params.as_mut_ptr())
                            };
                            if rc >= 0 {
                                let finish = now_us();
                                let waited = angle.finish_and_flip();
                                fresh_frame = fresh;
                                if let Some(drawn) = drawn.as_deref_mut() {
                                    drawn.size = [width, height];
                                    drawn.finish_us = waited.then(|| now_us() - finish);
                                }
                                if pending_evidence
                                    && fresh
                                    && let Some(gen_id) = angle.front_generation()
                                {
                                    self.video
                                        .pending_first_render
                                        .set(Some((current_token, gen_id)));
                                }
                            }
                        } else {
                            gpu_failed = Some("begin_frame");
                        }
                    }
                    if gpu_failed.is_none() {
                        match angle.d2d_bitmap(dc) {
                            Ok(Some(bitmap)) => {
                                let rect = D2D_RECT_F {
                                    left: 0.0,
                                    top: 0.0,
                                    right: size.0,
                                    bottom: size.1,
                                };
                                // SAFETY: `bitmap` belongs to `dc`'s D3D11 device and `rect` is finite.
                                unsafe {
                                    dc.DrawBitmap(
                                        &bitmap,
                                        Some(&rect),
                                        1.0,
                                        D2D1_INTERPOLATION_MODE_LINEAR,
                                        None,
                                        None,
                                    );
                                }
                                drew_generation = angle.front_generation();
                                if let Some(drawn) = drawn.as_deref_mut() {
                                    drawn.fresh = fresh_frame;
                                }
                            }
                            Ok(None) => {}
                            Err(()) => {
                                gpu_failed = Some("d2d_bitmap");
                            }
                        }
                    }
                }
            }
            if gpu_failed.is_none()
                && let Some(gen_id) = drew_generation
                && self.video.pending_first_render.get() == Some((current_token, gen_id))
            {
                self.video.pending_first_render.set(None);
                self.mark_first_render_if_fresh(true, true);
            }
            if let Some(reason) = gpu_failed {
                self.fallback_to_software(reason);
            }
            return;
        }

        // Software fallback: render into CPU buffer and reuse a persistent D2D bitmap.
        let mut frame = self.video.frame.borrow_mut();
        let changed = (frame.width, frame.height) != (width, height);
        let mut fresh_frame = false;
        if playing && (self.video.dirty.replace(false) || changed) {
            if changed {
                frame.bitmaps.clear();
            }
            let fresh = self.next_frame_is_fresh(
                render,
                pending_evidence,
                drawn.as_deref_mut().map(|drawn| &mut drawn.requested_at),
            );
            frame.width = width;
            frame.height = height;
            // 64-byte aligned stride is accepted by the software renderer.
            let mut stride = (width as usize * 4 + 63) & !63;
            frame
                .pixels
                .resize(stride * height as usize / 64, PixelBlock([0; 64]));
            let mut dimensions = [width, height];
            let mut block = 0i32;
            let mut params = [
                param(SW_SIZE, dimensions.as_mut_ptr()),
                param(SW_FORMAT, c"bgr0".as_ptr().cast_mut()),
                param(SW_STRIDE, &mut stride),
                param(SW_POINTER, frame.pixels.as_mut_ptr()),
                param(ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &mut block),
                param(
                    ffi::MPV_RENDER_PARAM_INVALID,
                    std::ptr::null_mut::<c_void>(),
                ),
            ];
            // SAFETY: buffer covers stride * height bytes; renderer is used only on this UI thread.
            let rc = unsafe { ffi::mpv_render_context_render(render, params.as_mut_ptr()) };
            if rc >= 0 {
                frame.generation = frame.generation.wrapping_add(1);
                fresh_frame = fresh;
                if pending_evidence && fresh {
                    self.video
                        .pending_first_render
                        .set(Some((current_token, frame.generation)));
                }
            }
        }
        if frame.pixels.is_empty() {
            drop(frame);
            return;
        }
        let (fw, fh, fgen) = (frame.width, frame.height, frame.generation);
        let pixels_ptr = frame.pixels.as_ptr().cast();
        let stride = (fw as u32 * 4 + 63) & !63;
        let dc_key = dc.as_raw() as usize;
        let bitmap = if let Some((bw, bh, generation, bmp)) = frame.bitmaps.get_mut(&dc_key)
            && *bw == fw
            && *bh == fh
        {
            if *generation != fgen
                // SAFETY: `pixels_ptr` holds `stride * fh` valid BGRA bytes for the synchronous copy.
                && unsafe { bmp.CopyFromMemory(None, pixels_ptr, stride) }.is_ok()
            {
                *generation = fgen;
            }
            Some((*generation, bmp.clone()))
        } else {
            let properties = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                ..Default::default()
            };
            // SAFETY: `pixels_ptr` lives through the synchronous upload; `dc` is NSH's draw context.
            unsafe {
                dc.CreateBitmap(
                    D2D_SIZE_U {
                        width: fw as u32,
                        height: fh as u32,
                    },
                    Some(pixels_ptr),
                    stride,
                    &properties,
                )
            }
            .ok()
            .map(|bmp| {
                frame.bitmaps.insert(dc_key, (fw, fh, fgen, bmp.clone()));
                (fgen, bmp)
            })
        };
        drop(frame);
        if let Some((bmp_gen, bitmap)) = bitmap {
            let rect = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: size.0,
                bottom: size.1,
            };
            // SAFETY: `bitmap` belongs to `dc` and `rect` is finite.
            unsafe {
                dc.DrawBitmap(
                    &bitmap,
                    Some(&rect),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
            if let Some(drawn) = drawn {
                // A failed upload draws the bitmap's older picture.
                drawn.fresh = fresh_frame && bmp_gen == fgen;
                drawn.size = [fw, fh];
            }
            if self.video.pending_first_render.get() == Some((current_token, bmp_gen)) {
                self.video.pending_first_render.set(None);
                self.mark_first_render_if_fresh(true, true);
            }
        }
    }
}

// Only the active view chooses the render target: a window's `tv.pip` while
// one shows the player, else the player's own view. Reusing the main
// window's old letterboxed frame in a differently shaped window would
// stretch it.
fn output_size_capped(
    size: (f32, f32),
    pip_view: bool,
    in_pip: bool,
    gpu: bool,
) -> Option<(i32, i32)> {
    if pip_view != in_pip
        || !size.0.is_finite()
        || !size.1.is_finite()
        || size.0 <= 0.0
        || size.1 <= 0.0
    {
        return None;
    }
    let (max_w, max_h) = if gpu {
        (3840.0, 2160.0)
    } else {
        (1920.0, 1080.0)
    };
    let scale = (max_w / size.0).min(max_h / size.1).min(1.0);
    Some((
        (size.0 * scale).round().max(1.0) as i32,
        (size.1 * scale).round().max(1.0) as i32,
    ))
}

#[cfg(test)]
fn output_size(size: (f32, f32), pip_view: bool, in_pip: bool) -> Option<(i32, i32)> {
    output_size_capped(size, pip_view, in_pip, false)
}

struct Player(Rc<Inner>);
impl NativeComponent for Player {
    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name == "popupSurface" {
            let surface = value
                .and_then(Value::as_u64)
                .and_then(|surface| usize::try_from(surface).ok());
            ROUTES.with(|r| r.borrow_mut().bind(self.0.id, surface));
            pip_sync();
        } else {
            self.0.set_prop(name, value);
        }
    }
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        self.0.draw_windows(dc, size, false);
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        ROUTES.with(|r| r.borrow_mut().forget(self.0.id));
        pip_sync();
    }
}

/// A window's view of its surface's player (`surface` prop).
struct Pip(Rc<Host>);
impl NativeComponent for Pip {
    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name == "surface" {
            let surface = value
                .and_then(Value::as_u64)
                .and_then(|surface| usize::try_from(surface).ok());
            if self.0.surface.replace(surface) != surface {
                pip_sync();
            }
        }
    }
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        if let Some(player) = self.0.shown().and_then(find) {
            player.draw_windows(dc, size, true);
        }
    }
}
impl Drop for Pip {
    fn drop(&mut self) {
        let gone = Rc::as_ptr(&self.0);
        HOSTS.with(|hosts| hosts.borrow_mut().retain(|host| host.as_ptr() != gone));
        // Its player draws in its own view again.
        pip_sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_and_resizing_pip_uses_the_active_surfaces_aspect_ratio() {
        assert_eq!(
            output_size((1280.0, 720.0), false, false),
            Some((1280, 720))
        );
        assert_eq!(output_size((1280.0, 720.0), false, true), None);
        assert_eq!(output_size((600.0, 450.0), true, true), Some((600, 450)));
        assert_eq!(output_size((800.0, 450.0), true, true), Some((800, 450)));
        assert_eq!(
            output_size((1280.0, 720.0), false, false),
            Some((1280, 720))
        );
        assert_eq!(output_size((600.0, 450.0), true, false), None);
        assert_eq!(
            output_size((3840.0, 2160.0), false, false),
            Some((1920, 1080))
        );
        // GPU path preserves native 4K physical pixels instead of capping at 1080p.
        assert_eq!(
            output_size_capped((3840.0, 2160.0), false, false, true),
            Some((3840, 2160))
        );
        assert_eq!(
            output_size_capped((7680.0, 4320.0), false, false, true),
            Some((3840, 2160))
        );
    }

    #[test]
    fn a_job_from_another_thread_wakes_the_ui_thread_without_its_timer() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DestroyWindow, DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
            PM_REMOVE, PeekMessageW, QS_ALLINPUT,
        };
        create_wake_window().expect("a message-only window");
        let ran = Rc::new(Cell::new(0));
        thread_local! {
            static RAN: RefCell<Option<Rc<Cell<u32>>>> = const { RefCell::new(None) };
        }
        RAN.set(Some(ran.clone()));
        let count = || RAN.with_borrow(|ran| ran.as_ref().map(|ran| ran.set(ran.get() + 1)));
        // A job that panics takes neither the thread nor the next job with it.
        std::thread::spawn(move || {
            on_main(|| panic!("synthetic job failure"));
            on_main(move || {
                count().expect("the UI thread runs the job");
            });
        })
        .join()
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while ran.get() == 0 {
            assert!(
                Instant::now() < deadline,
                "the job never reached this thread"
            );
            let mut message = MSG::default();
            // SAFETY: this thread's own queue and a writable message.
            unsafe {
                MsgWaitForMultipleObjectsEx(None, 1_000, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
        }
        assert_eq!(ran.get(), 1);
        let window = WAKE_WINDOW.swap(0, Ordering::AcqRel);
        // SAFETY: the window this thread made above.
        unsafe { DestroyWindow(HWND(window as *mut _)) }.unwrap();
    }

    #[test]
    fn each_window_shows_its_own_surfaces_player() {
        let mut routes = Routes::default();
        routes.bind(7, Some(1));
        routes.bind(9, Some(2));
        assert_eq!(routes.shown(Some(1), None), Some(7));
        assert_eq!(routes.shown(Some(2), None), Some(9));
        assert_eq!(routes.shown(Some(3), None), None);
        // A host without a surface is the picture-in-picture window's.
        assert_eq!(routes.shown(None, Some(4)), Some(4));
        assert_eq!(routes.shown(None, None), None);
        // A surface's new player replaces the old one, and the old one's
        // late drop leaves the new route alone.
        routes.bind(11, Some(1));
        routes.forget(7);
        assert_eq!(routes.shown(Some(1), None), Some(11));
        // A player moved to another surface leaves its old one.
        routes.bind(9, Some(3));
        assert_eq!(routes.shown(Some(2), None), None);
        assert_eq!(routes.shown(Some(3), None), Some(9));
    }

    #[test]
    fn software_renderer_respects_aligned_rows_and_buffer_bounds() {
        let mpv = super::super::handle::Mpv::new().expect("libmpv initializes");
        let mut render = std::ptr::null_mut();
        let mut create = [
            param(ffi::MPV_RENDER_PARAM_API_TYPE, c"sw".as_ptr().cast_mut()),
            param(
                ffi::MPV_RENDER_PARAM_INVALID,
                std::ptr::null_mut::<c_void>(),
            ),
        ];
        // SAFETY: live handle, terminated array, writable context output.
        let created =
            unsafe { ffi::mpv_render_context_create(&mut render, mpv.0, create.as_mut_ptr()) };
        assert_eq!(created, 0);
        let mut blocks = vec![PixelBlock([0xa5; 64]); 5];
        let pointer = blocks[1].0.as_mut_ptr();
        assert_eq!(pointer as usize % 64, 0);
        let mut size = [7i32, 3];
        let mut stride = 64usize;
        let mut block = 0i32;
        let mut params = [
            param(SW_SIZE, size.as_mut_ptr()),
            param(SW_FORMAT, c"bgr0".as_ptr().cast_mut()),
            param(SW_STRIDE, &mut stride),
            param(SW_POINTER, pointer),
            param(ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &mut block),
            param(
                ffi::MPV_RENDER_PARAM_INVALID,
                std::ptr::null_mut::<c_void>(),
            ),
        ];
        // SAFETY: three aligned rows are writable, with guard blocks on each end.
        let result = unsafe { ffi::mpv_render_context_render(render, params.as_mut_ptr()) };
        // SAFETY: free the render context before the mpv handle is dropped.
        unsafe { ffi::mpv_render_context_free(render) };
        assert_eq!(result, 0);
        assert_eq!(blocks[0].0, [0xa5; 64]);
        assert_eq!(blocks[4].0, [0xa5; 64]);
        assert!(
            blocks[1].0[..28]
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3] == [0, 0, 0])
        );
    }

    #[test]
    fn angle_opengl_render_context_survives_multiview_drop_and_resize() {
        let _guard = win_angle::test_lock();
        let Some(mut angle1) = win_angle::AngleContext::new() else {
            return;
        };
        let Some(mpv1) = super::super::handle::Mpv::new() else {
            return;
        };
        let mut init = ffi::mpv_opengl_init_params {
            get_proc_address: Some(win_angle::get_proc_address),
            get_proc_address_ctx: std::ptr::null_mut(),
        };
        let mut create = [
            param(
                ffi::MPV_RENDER_PARAM_API_TYPE,
                c"opengl".as_ptr().cast_mut(),
            ),
            param(ffi::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, &mut init),
            param(
                ffi::MPV_RENDER_PARAM_INVALID,
                std::ptr::null_mut::<c_void>(),
            ),
        ];
        let mut render1 = std::ptr::null_mut();
        // SAFETY: live mpv handle, current ANGLE context, terminated param array.
        let rc1 =
            unsafe { ffi::mpv_render_context_create(&mut render1, mpv1.0, create.as_mut_ptr()) };
        if rc1 == ffi::MPV_ERROR_NOT_IMPLEMENTED {
            // Older libmpv-2.dll compiled with -Dgl=disabled has no OpenGL render backend.
            return;
        }
        assert_eq!(rc1, 0, "ANGLE OpenGL render context creation failed");
        assert!(!render1.is_null(), "ANGLE OpenGL render context was null");

        // Open a second multiview player, render both, then drop the second.
        let mut angle2 = win_angle::AngleContext::new().expect("second ANGLE context");
        let mpv2 = super::super::handle::Mpv::new().expect("second mpv handle");
        let mut render2 = std::ptr::null_mut();
        // SAFETY: live mpv handle, current ANGLE context, terminated param array.
        let rc2 =
            unsafe { ffi::mpv_render_context_create(&mut render2, mpv2.0, create.as_mut_ptr()) };
        assert_eq!(rc2, 0);
        assert!(angle2.begin_frame(320, 180));
        let mut fbo2 = ffi::mpv_opengl_fbo {
            fbo: 0,
            w: 320,
            h: 180,
            internal_format: 0,
        };
        let (mut flip, mut block) = (0i32, 0i32);
        let mut rp2 = [
            param(ffi::MPV_RENDER_PARAM_OPENGL_FBO, &mut fbo2),
            param(ffi::MPV_RENDER_PARAM_FLIP_Y, &mut flip),
            param(ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &mut block),
            param(
                ffi::MPV_RENDER_PARAM_INVALID,
                std::ptr::null_mut::<c_void>(),
            ),
        ];
        // SAFETY: `angle2` back buffer is current and `rp2` is terminated.
        let r2 = unsafe { ffi::mpv_render_context_render(render2, rp2.as_mut_ptr()) };
        assert_eq!(r2, 0);
        angle2.finish_and_flip();
        angle2.make_current();
        // SAFETY: `render2` belongs to this test and `angle2` is current.
        unsafe { ffi::mpv_render_context_free(render2) };
        drop(mpv2);
        drop(angle2);

        // First player resizes (PiP -> fullscreen) and renders cleanly after player 2 dropped.
        for (w, h) in [(480, 270), (1280, 720)] {
            assert!(angle1.begin_frame(w, h));
            let mut fbo1 = ffi::mpv_opengl_fbo {
                fbo: 0,
                w,
                h,
                internal_format: 0,
            };
            let mut rp1 = [
                param(ffi::MPV_RENDER_PARAM_OPENGL_FBO, &mut fbo1),
                param(ffi::MPV_RENDER_PARAM_FLIP_Y, &mut flip),
                param(ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &mut block),
                param(
                    ffi::MPV_RENDER_PARAM_INVALID,
                    std::ptr::null_mut::<c_void>(),
                ),
            ];
            // SAFETY: `angle1` back buffer is current and `rp1` is terminated.
            let r1 = unsafe { ffi::mpv_render_context_render(render1, rp1.as_mut_ptr()) };
            assert_eq!(r1, 0);
            angle1.finish_and_flip();
            assert_eq!(angle1.target_size(), Some((w, h)));
        }
        angle1.make_current();
        // SAFETY: `render1` belongs to this test and `angle1` is current.
        unsafe { ffi::mpv_render_context_free(render1) };
    }
}
