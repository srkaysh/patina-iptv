//! DXGI and DisplayConfig retain fractional timings that DEVMODE rounds to Hz.
use nsh_platform_windows::windows::Win32::{
    Devices::Display::*,
    Foundation::RECT,
    Graphics::{
        Dxgi::{
            Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_MODE_DESC},
            CreateDXGIFactory1, DXGI_ENUM_MODES, IDXGIFactory1,
        },
        Gdi::{
            DISPLAYCONFIG_PATH_MODE_IDX_INVALID, DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE,
            GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromWindow,
        },
    },
    UI::WindowsAndMessaging::{
        GWL_STYLE, GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, WS_OVERLAPPEDWINDOW, WS_POPUP,
    },
};

use super::refresh::{Modes, select};

fn name(units: &[u16]) -> String {
    String::from_utf16_lossy(units.split(|&c| c == 0).next().unwrap_or_default())
}

pub(super) fn output() -> Option<String> {
    let mut process = 0;
    let mut bounds = RECT::default();
    let mut monitor = MONITORINFOEXW::default();
    monitor.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: The queries validate their HWNDs. The output buffers are local
    // and cbSize describes the complete MONITORINFOEXW allocation.
    unsafe {
        let window = GetForegroundWindow();
        GetWindowThreadProcessId(window, Some(&mut process));
        if process != std::process::id()
            || !IsWindowVisible(window).as_bool()
            || IsIconic(window).as_bool()
        {
            return None;
        }
        // NSH replaces all frame bits with WS_POPUP on entering fullscreen.
        let style = GetWindowLongW(window, GWL_STYLE) as u32;
        if style & (WS_OVERLAPPEDWINDOW.0 | WS_POPUP.0) != WS_POPUP.0 {
            return None;
        }
        GetWindowRect(window, &mut bounds).ok()?;
        let handle = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
        if !GetMonitorInfoW(handle, (&raw mut monitor).cast()).as_bool()
            || monitor.monitorInfo.rcMonitor != bounds
        {
            return None;
        }
    }
    Some(name(&monitor.szDevice))
}

fn supported(output: &str) -> Option<Vec<DXGI_MODE_DESC>> {
    // SAFETY: DXGI owns the enumerated COM objects. GetDisplayModeList
    // receives a buffer sized by the count returned in its first call.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for i in 0.. {
            let adapter = factory.EnumAdapters1(i).ok()?;
            for j in 0.. {
                let Ok(device) = adapter.EnumOutputs(j) else {
                    break;
                };
                if name(&device.GetDesc().ok()?.DeviceName) != output {
                    continue;
                }
                let mut count = 0;
                // Zero flags exclude interlaced and scaled modes.
                let format = DXGI_FORMAT_R8G8B8A8_UNORM;
                let flags = DXGI_ENUM_MODES(0);
                device
                    .GetDisplayModeList(format, flags, &mut count, None)
                    .ok()?;
                if count == 0 {
                    return None;
                }
                let mut list = vec![DXGI_MODE_DESC::default(); count as usize];
                device
                    .GetDisplayModeList(format, flags, &mut count, Some(list.as_mut_ptr()))
                    .ok()?;
                list.truncate(count as usize);
                return Some(list);
            }
        }
    }
    None
}

fn hz(rate: DISPLAYCONFIG_RATIONAL) -> f64 {
    f64::from(rate.Numerator) / f64::from(rate.Denominator)
}

fn matching(
    original: DISPLAYCONFIG_VIDEO_SIGNAL_INFO,
    fps: f64,
    modes: &[DXGI_MODE_DESC],
) -> Option<DISPLAYCONFIG_RATIONAL> {
    let mut rates = modes
        .iter()
        .filter(|m| m.Width == original.activeSize.cx && m.Height == original.activeSize.cy)
        .map(|m| DISPLAYCONFIG_RATIONAL {
            Numerator: m.RefreshRate.Numerator,
            Denominator: m.RefreshRate.Denominator,
        })
        .filter(|r| r.Numerator > 0 && r.Denominator > 0);
    let applied = select(fps, hz(original.vSyncFreq), rates.clone().map(hz))?;
    rates.find(|&rate| hz(rate) == applied)
}

struct Config {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
    index: usize,
    monitor: String,
    signal: DISPLAYCONFIG_VIDEO_SIGNAL_INFO,
}

impl Config {
    fn read(output: &str) -> Option<Self> {
        let (mut n, mut m) = (0, 0);
        // SAFETY: Both vectors have the capacity passed to QueryDisplayConfig,
        // which fails if the topology changes and the buffers become too small.
        let (mut paths, mut modes) = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n, &mut m)
                .ok()
                .ok()?;
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut n,
                paths.as_mut_ptr(),
                &mut m,
                modes.as_mut_ptr(),
                None,
            )
            .ok()
            .ok()?;
            (paths, modes)
        };
        paths.truncate(n as usize);
        modes.truncate(m as usize);

        let mut selected = None;
        for (i, path) in paths.iter().enumerate() {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of_val(&source) as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            // SAFETY: The packet starts with the header and matches its size and type.
            if unsafe { DisplayConfigGetDeviceInfo((&raw mut source).cast()) } != 0 {
                return None;
            }
            if name(&source.viewGdiDeviceName) != output {
                continue;
            }
            if selected.replace(i).is_some() {
                return None; // Cloned displays share a source.
            }
        }
        let index = selected?;
        let path = &paths[index];
        let target = &path.targetInfo;
        if path.flags & DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE != 0
            || !target.targetAvailable.as_bool()
            || target.rotation != DISPLAYCONFIG_ROTATION_IDENTITY
        {
            return None;
        }
        let mut device = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        device.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of_val(&device) as u32,
            adapterId: target.adapterId,
            id: target.id,
        };
        // SAFETY: The packet starts with the header and matches its size and type.
        if unsafe { DisplayConfigGetDeviceInfo((&raw mut device).cast()) } != 0 {
            return None;
        }
        let monitor = name(&device.monitorDevicePath);
        // SAFETY: Non-virtual paths use modeInfoIdx. Check both indices and
        // discriminants before reading the corresponding mode unions.
        let (source, signal) = unsafe {
            let src = modes.get(path.sourceInfo.Anonymous.modeInfoIdx as usize)?;
            let dst = modes.get(target.Anonymous.modeInfoIdx as usize)?;
            if src.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
                || dst.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
            {
                return None;
            }
            (
                src.Anonymous.sourceMode,
                dst.Anonymous.targetMode.targetVideoSignalInfo,
            )
        };
        if monitor.is_empty()
            || signal.scanLineOrdering != DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE
            || (source.width, source.height) != (signal.activeSize.cx, signal.activeSize.cy)
            || signal.vSyncFreq.Numerator == 0
            || signal.vSyncFreq.Denominator == 0
        {
            return None;
        }
        Some(Self {
            paths,
            modes,
            index,
            monitor,
            signal,
        })
    }

    fn switch(&mut self, rate: DISPLAYCONFIG_RATIONAL) -> bool {
        let target = &mut self.paths[self.index].targetInfo;
        // Keeping this index would silently override refreshRate with the old
        // pixel timing. CCD fills the omitted target mode from the supplied
        // path and source. Do not allow changes to any supplied timings.
        target.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        target.refreshRate = rate;
        target.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
        self.submit()
    }

    fn restore(&mut self, original: DISPLAYCONFIG_VIDEO_SIGNAL_INFO) -> bool {
        let target = &mut self.paths[self.index].targetInfo;
        // SAFETY: read() validated this non-virtual target index and the tag.
        let index = unsafe { target.Anonymous.modeInfoIdx } as usize;
        // Restore the exact previous pixel clock and blanking timings.
        self.modes[index].Anonymous.targetMode = DISPLAYCONFIG_TARGET_MODE {
            targetVideoSignalInfo: original,
        };
        target.refreshRate = original.vSyncFreq;
        self.submit()
    }

    fn submit(&self) -> bool {
        // SAFETY: Live slices from QueryDisplayConfig. Validate first; do not
        // authorize changes to supplied modes or persist anything to the OS.
        unsafe {
            [SDC_VALIDATE, SDC_APPLY].into_iter().all(|action| {
                SetDisplayConfig(
                    Some(&self.paths),
                    Some(&self.modes),
                    SDC_USE_SUPPLIED_DISPLAY_CONFIG | action,
                ) == 0
            })
        }
    }
}

#[derive(Default)]
pub(super) struct Backend;

pub(super) struct Saved {
    output: String,
    monitor: String,
    original: DISPLAYCONFIG_VIDEO_SIGNAL_INFO,
    applied: f64,
}

impl Modes for Backend {
    type Saved = Saved;

    fn apply(&mut self, key: &str, fps: f64, current_request: &dyn Fn() -> bool) -> Option<Saved> {
        let modes = supported(key)?;
        let mut config = Config::read(key)?;
        let original = config.signal;
        let rate = matching(original, fps, &modes)?;
        (output()? == key && current_request() && config.switch(rate)).then(|| Saved {
            output: key.to_owned(),
            monitor: config.monitor,
            original,
            applied: hz(rate),
        })
    }

    fn applied(saved: &Saved) -> f64 {
        saved.applied
    }

    fn restore(&mut self, saved: Saved) -> bool {
        Config::read(&saved.output).is_some_and(|mut config| {
            config.monitor == saved.monitor
                && config.signal.activeSize == saved.original.activeSize
                && (hz(config.signal.vSyncFreq) - saved.applied).abs() < 0.01
                && config.restore(saved.original)
        })
    }
}

#[test]
fn matching_retains_exact_fractional_timing_at_the_current_size() {
    let mut original = DISPLAYCONFIG_VIDEO_SIGNAL_INFO::default();
    original.activeSize.cx = 3840;
    original.activeSize.cy = 2160;
    original.vSyncFreq = DISPLAYCONFIG_RATIONAL {
        Numerator: 60,
        Denominator: 1,
    };
    let mut candidate = DXGI_MODE_DESC {
        Width: 1920,
        Height: 1080,
        ..Default::default()
    };
    candidate.RefreshRate.Numerator = 60000;
    candidate.RefreshRate.Denominator = 1001;
    assert!(matching(original, 29.97, &[candidate]).is_none());
    candidate.Width = 3840;
    candidate.Height = 2160;
    let rate = matching(original, 29.97, &[candidate]).unwrap();
    assert_eq!((rate.Numerator, rate.Denominator), (60000, 1001));
    assert!(matching(original, 30.0, &[candidate]).is_none());
}
