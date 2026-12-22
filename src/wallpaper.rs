use crate::config::{WallpaperConfig, WallpaperFit};
use crate::shell::{from_wide_slice, to_wide};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::Once;
use std::time::Instant;
use windows::core::{implement, Interface, BSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::IDXGIDevice3;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, HBRUSH, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine,
    IMFMediaEngineClassFactory, IMFMediaEngineEx, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
    MFARGB, MFCreateAttributes, MFCreateDXGIDeviceManager, MFStartup, MFVideoNormalizedRect,
    MFSTARTUP_LITE, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER,
    MF_MEDIA_ENGINE_EVENT_CANPLAY, MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA,
    MF_MEDIA_ENGINE_PLAYBACK_HWND, MF_MEDIA_ENGINE_REAL_TIME_MODE, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    DesktopWallpaper, IDesktopWallpaper, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DWPOS_STRETCH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowExW,
    FindWindowW, GetClassNameW, GetClientRect, GetMessageW, GetWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, KillTimer,
    PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageTimeoutW, SetParent, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage,
    GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HTTRANSPARENT, HWND_BOTTOM, MA_NOACTIVATE, MSG,
    SMTO_ABORTIFHUNG, SMTO_NORMAL, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP,
    WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_PAINT, WM_SIZE, WM_TIMER, WNDCLASSEXW,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

pub const WALLPAPER_WORKER_FLAG: &str = "--wallpaper-worker";
pub const WM_WP_WORKER_HELLO: u32 = WM_APP + 0x411;

const VIDEO_WALLPAPER_CLASS: &str = "EniuVideoWallpaperHost";
const MONITORINFOF_PRIMARY: u32 = 0x0000_0001;
const WM_WP_MEDIA_SET: u32 = WM_APP + 0x410;
const WM_WP_CMD_PAUSE: u32 = WM_APP + 0x420;
const WM_WP_CMD_AUDIO: u32 = WM_APP + 0x421;
const WM_WP_CMD_REPOSITION: u32 = WM_APP + 0x422;
const WM_WP_CMD_GET_TIME: u32 = WM_APP + 0x423;
const WM_WP_CMD_QUIT: u32 = WM_APP + 0x424;
const TIMER_WORKER_WATCHDOG: usize = 0x7401;
const TIMER_WORKER_TRIM: usize = 0x7402;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Seconds of continuous desktop occlusion before terminating the isolated video worker
/// process so Windows reclaims 100% of D3D11/DXVA/MF private memory (~170 MB) and threads.
const AUTO_SUSPEND_DELAY_SECS: u64 = 10;

static MF_INIT_ONCE: Once = Once::new();

fn ensure_mf_started() {
    MF_INIT_ONCE.call_once(|| unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
    });
}

fn create_dxgi_video_manager() -> Option<(ID3D11Device, IMFDXGIDeviceManager)> {
    ensure_mf_started();
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    unsafe {
        let mut device: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .ok()?;
        let device = device?;
        if let Ok(mt) = device.cast::<ID3D10Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut reset_token = 0u32;
        let mut mgr: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr).ok()?;
        let mgr = mgr?;
        mgr.ResetDevice(&device, reset_token).ok()?;
        Some((device, mgr))
    }
}

/// Computes a center-cropped normalized source rectangle (`object-fit: cover`)
/// so any video aspect ratio fills 100% of the target monitor with zero black bars and zero distortion.
pub fn compute_cover_source_rect(
    video_w: f32,
    video_h: f32,
    mon_w: f32,
    mon_h: f32,
) -> MFVideoNormalizedRect {
    if video_w <= 0.0 || video_h <= 0.0 || mon_w <= 0.0 || mon_h <= 0.0 {
        return MFVideoNormalizedRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
    }
    let video_ar = video_w / video_h;
    let mon_ar = mon_w / mon_h;
    if (video_ar - mon_ar).abs() < 0.001 {
        return MFVideoNormalizedRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
    }
    if video_ar > mon_ar {
        // Video is wider than monitor -> crop left & right evenly
        let visible_frac = (mon_ar / video_ar).clamp(0.05, 1.0);
        let margin = (1.0 - visible_frac) * 0.5;
        MFVideoNormalizedRect {
            left: margin,
            top: 0.0,
            right: 1.0 - margin,
            bottom: 1.0,
        }
    } else {
        // Video is taller than monitor -> crop top & bottom evenly
        let visible_frac = (video_ar / mon_ar).clamp(0.05, 1.0);
        let margin = (1.0 - visible_frac) * 0.5;
        MFVideoNormalizedRect {
            left: 0.0,
            top: margin,
            right: 1.0,
            bottom: 1.0 - margin,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DisplayMonitorInfo {
    /// 1-based screen number (1 = primary, 2 = secondary, ...)
    pub index: usize,
    pub primary: bool,
    pub bounds: RECT,
}

pub fn enumerate_monitors() -> Vec<DisplayMonitorInfo> {
    unsafe extern "system" fn enum_cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<DisplayMonitorInfo>);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            list.push(DisplayMonitorInfo {
                index: 0,
                primary: (mi.dwFlags & MONITORINFOF_PRIMARY) != 0,
                bounds: mi.rcMonitor,
            });
        }
        BOOL(1)
    }

    let mut list: Vec<DisplayMonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_cb),
            LPARAM((&mut list as *mut Vec<DisplayMonitorInfo>) as isize),
        );
    }
    // Primary monitor first, then left-to-right, top-to-bottom (matches Lume!)
    list.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then_with(|| a.bounds.left.cmp(&b.bounds.left))
            .then_with(|| a.bounds.top.cmp(&b.bounds.top))
    });
    for (i, m) in list.iter_mut().enumerate() {
        m.index = i + 1;
    }
    if list.is_empty() {
        let r = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        list.push(DisplayMonitorInfo {
            index: 1,
            primary: true,
            bounds: r,
        });
    }
    list
}

pub fn is_video_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".mp4", ".wmv", ".mov", ".mkv", ".avi", ".m4v", ".webm"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

pub fn is_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".jpg", ".jpeg", ".png", ".bmp", ".webp", ".tif", ".tiff"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

#[implement(IMFMediaEngineNotify)]
struct MediaEngineNotify {
    notify_hwnd: isize,
}

impl IMFMediaEngineNotify_Impl for MediaEngineNotify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 as u32
        {
            let hwnd = HWND(self.notify_hwnd as *mut c_void);
            unsafe {
                let _ = PostMessageW(hwnd, WM_WP_MEDIA_SET, WPARAM(0), LPARAM(self.notify_hwnd));
            }
        }
        Ok(())
    }
}

fn create_worker_job() -> HANDLE {
    unsafe {
        let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else {
            return HANDLE::default();
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        job
    }
}

struct WorkerSession {
    screen_index: usize,
    child: Option<Child>,
    worker_hwnd: HWND,
    path: String,
    bounds: RECT,
    user_paused: bool,
    auto_paused: bool,
    covered_since: Option<Instant>,
    saved_time_ms: u64,
}

impl WorkerSession {
    fn is_worker_alive(&mut self) -> bool {
        let Some(child) = &mut self.child else {
            return false;
        };
        match child.try_wait() {
            Ok(Some(_)) => {
                self.child = None;
                self.worker_hwnd = HWND::default();
                false
            }
            _ => true,
        }
    }

    fn send_pause(&self) {
        if !self.worker_hwnd.is_invalid() && unsafe { IsWindow(self.worker_hwnd).as_bool() } {
            let paused = if self.user_paused || self.auto_paused {
                1usize
            } else {
                0usize
            };
            unsafe {
                let _ = PostMessageW(self.worker_hwnd, WM_WP_CMD_PAUSE, WPARAM(paused), LPARAM(0));
            }
        }
    }

    fn send_audio(&self, muted: bool, volume: i32) {
        if !self.worker_hwnd.is_invalid() && unsafe { IsWindow(self.worker_hwnd).as_bool() } {
            unsafe {
                let _ = PostMessageW(
                    self.worker_hwnd,
                    WM_WP_CMD_AUDIO,
                    WPARAM(usize::from(muted)),
                    LPARAM(volume as isize),
                );
            }
        }
    }

    fn send_reposition(&self) {
        if !self.worker_hwnd.is_invalid() && unsafe { IsWindow(self.worker_hwnd).as_bool() } {
            unsafe {
                let _ = PostMessageW(
                    self.worker_hwnd,
                    WM_WP_CMD_REPOSITION,
                    WPARAM(self.screen_index),
                    LPARAM(0),
                );
            }
        }
    }

    fn stop_worker(&mut self, capture_time: bool) -> bool {
        let had_worker = self.child.is_some();
        if !self.worker_hwnd.is_invalid() && unsafe { IsWindow(self.worker_hwnd).as_bool() } {
            if capture_time {
                let mut ms_res: usize = 0;
                let ok = unsafe {
                    SendMessageTimeoutW(
                        self.worker_hwnd,
                        WM_WP_CMD_GET_TIME,
                        WPARAM(0),
                        LPARAM(0),
                        SMTO_ABORTIFHUNG | SMTO_NORMAL,
                        250,
                        Some(&mut ms_res),
                    )
                };
                if ok.0 != 0 && ms_res > 0 {
                    self.saved_time_ms = ms_res as u64;
                }
            }
            unsafe {
                let _ = PostMessageW(self.worker_hwnd, WM_WP_CMD_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        self.worker_hwnd = HWND::default();
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + std::time::Duration::from_millis(350);
            let mut exited = false;
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    exited = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            if !exited {
                let _ = child.kill();
                let _ = child.wait();
            }
            refresh_desktop_surface();
        }
        had_worker
    }
}

fn spawn_video_worker(
    job: HANDLE,
    host_hwnd: HWND,
    screen_index: usize,
    bounds: RECT,
    muted: bool,
    volume: i32,
    seek_ms: u64,
    path: &str,
) -> Option<Child> {
    let exe = std::env::current_exe().ok()?;
    let child = Command::new(exe)
        .creation_flags(CREATE_NO_WINDOW)
        .arg(WALLPAPER_WORKER_FLAG)
        .arg(screen_index.to_string())
        .arg((host_hwnd.0 as isize).to_string())
        .arg(bounds.left.to_string())
        .arg(bounds.top.to_string())
        .arg(bounds.right.to_string())
        .arg(bounds.bottom.to_string())
        .arg(if muted { "1" } else { "0" })
        .arg(volume.to_string())
        .arg(seek_ms.to_string())
        .arg(path)
        .spawn()
        .ok()?;
    if !job.is_invalid() {
        unsafe {
            let _ = AssignProcessToJobObject(job, HANDLE(child.as_raw_handle()));
        }
    }
    Some(child)
}

pub struct WallpaperManager {
    host_hwnd: HWND,
    job: HANDLE,
    config: WallpaperConfig,
    /// Original system wallpaper per monitor index (1-based)
    original_wallpapers: HashMap<usize, String>,
    /// Active/suspended isolated dynamic video worker sessions keyed by 1-based screen index
    videos: HashMap<usize, WorkerSession>,
    /// Last applied static image & fit per 1-based screen index
    last_static: HashMap<usize, (String, WallpaperFit)>,
}

impl WallpaperManager {
    pub fn new(host_hwnd: HWND, config: WallpaperConfig) -> Self {
        let mut original_wallpapers = HashMap::new();
        for mon in enumerate_monitors() {
            if let Some(p) = read_system_wallpaper_for_rect(mon.bounds) {
                original_wallpapers.insert(mon.index, p);
            }
        }
        Self {
            host_hwnd,
            job: create_worker_job(),
            config,
            original_wallpapers,
            videos: HashMap::new(),
            last_static: HashMap::new(),
        }
    }

    pub fn apply(&mut self, config: WallpaperConfig) {
        self.config = config;

        let monitors = enumerate_monitors();
        let active_indices: Vec<usize> = monitors.iter().map(|m| m.index).collect();
        // Drop video sessions for disconnected monitors
        let stale: Vec<usize> = self
            .videos
            .keys()
            .copied()
            .filter(|k| !active_indices.contains(k))
            .collect();
        for k in stale {
            if let Some(mut v) = self.videos.remove(&k) {
                v.stop_worker(false);
            }
        }

        for mon in monitors {
            let assigned = self
                .config
                .effective_path_for_screen(mon.index)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && Path::new(s).exists());

            let Some(raw_path) = assigned else {
                // Screen has no active wallpaper assigned -> stop video & restore original static wallpaper
                if let Some(mut v) = self.videos.remove(&mon.index) {
                    v.stop_worker(false);
                }
                if self.last_static.remove(&mon.index).is_some() {
                    if let Some(orig) = self.original_wallpapers.get(&mon.index) {
                        if Path::new(orig).exists() {
                            let _ = apply_static_wallpaper_for_rect(
                                mon.bounds,
                                orig,
                                WallpaperFit::Fill,
                            );
                        }
                    }
                }
                continue;
            };

            if is_video_path(&raw_path) {
                self.last_static.remove(&mon.index);
                self.apply_video_for_monitor(&mon, &raw_path);
            } else if is_image_path(&raw_path) {
                if let Some(mut v) = self.videos.remove(&mon.index) {
                    v.stop_worker(false);
                }
                let key = (raw_path.clone(), self.config.fit);
                if self.last_static.get(&mon.index) != Some(&key) {
                    if !self.original_wallpapers.contains_key(&mon.index) {
                        if let Some(orig) = read_system_wallpaper_for_rect(mon.bounds) {
                            self.original_wallpapers.insert(mon.index, orig);
                        }
                    }
                    if apply_static_wallpaper_for_rect(mon.bounds, &raw_path, self.config.fit) {
                        self.last_static.insert(mon.index, key);
                    }
                }
            }
        }
    }

    pub fn on_worker_hello(&mut self, screen_index: usize, worker_hwnd: HWND) {
        if let Some(v) = self.videos.get_mut(&screen_index) {
            v.worker_hwnd = worker_hwnd;
            v.send_audio(self.config.muted, self.config.volume);
            v.send_pause();
        }
    }

    pub fn is_video_active(&self) -> bool {
        !self.videos.is_empty()
    }

    pub fn is_video_paused(&self) -> bool {
        self.videos.values().any(|v| v.user_paused)
    }

    pub fn toggle_video_pause(&mut self) -> bool {
        let next = !self.is_video_paused();
        for v in self.videos.values_mut() {
            v.user_paused = next;
            v.send_pause();
        }
        next
    }

    /// Periodic tick: per-monitor occlusion auto-pause + isolated worker suspend/resume
    /// so Windows reclaims 100% of GPU/MF video RAM (~170 MB) when desktop is covered.
    pub fn tick(&mut self) {
        if self.videos.is_empty() {
            return;
        }
        let mut need_resume: Vec<usize> = Vec::new();

        if self.config.pause_when_covered {
            for (&idx, v) in self.videos.iter_mut() {
                let covered = is_rect_covered(v.bounds);
                if covered {
                    if !v.auto_paused {
                        v.auto_paused = true;
                        v.covered_since = Some(Instant::now());
                        v.send_pause();
                    } else if v.is_worker_alive() {
                        let since = *v.covered_since.get_or_insert_with(Instant::now);
                        if since.elapsed().as_secs() >= AUTO_SUSPEND_DELAY_SECS {
                            v.stop_worker(true);
                        }
                    }
                } else {
                    v.covered_since = None;
                    if v.auto_paused {
                        v.auto_paused = false;
                        if v.is_worker_alive() {
                            v.send_pause();
                        } else {
                            need_resume.push(idx);
                        }
                    } else if !v.is_worker_alive() {
                        need_resume.push(idx);
                    }
                }
            }
        } else {
            for (&idx, v) in self.videos.iter_mut() {
                v.covered_since = None;
                if v.auto_paused {
                    v.auto_paused = false;
                }
                if v.is_worker_alive() {
                    v.send_pause();
                } else {
                    need_resume.push(idx);
                }
            }
        }

        for idx in need_resume {
            self.resume_suspended_session(idx);
        }
    }

    fn resume_suspended_session(&mut self, screen_index: usize) {
        let Some((bounds, saved_ms, path)) = self.videos.get(&screen_index).map(|v| {
            (v.bounds, v.saved_time_ms, v.path.clone())
        }) else {
            return;
        };
        if !Path::new(&path).exists() {
            return;
        }
        if let Some(child) = spawn_video_worker(
            self.job,
            self.host_hwnd,
            screen_index,
            bounds,
            self.config.muted,
            self.config.volume,
            saved_ms,
            &path,
        ) {
            if let Some(v) = self.videos.get_mut(&screen_index) {
                v.child = Some(child);
                v.worker_hwnd = HWND::default();
            }
        }
    }

    pub fn on_display_change(&mut self) {
        if self.videos.is_empty() {
            return;
        }
        let monitors = enumerate_monitors();
        for mon in monitors {
            if let Some(v) = self.videos.get_mut(&mon.index) {
                v.bounds = mon.bounds;
                v.send_reposition();
            }
        }
    }

    pub fn on_explorer_restarted(&mut self) {
        if self.config.enabled {
            self.stop_all_videos();
            self.last_static.clear();
            let cfg = self.config.clone();
            self.apply(cfg);
        }
    }

    pub fn stop_all_videos(&mut self) {
        let mut sessions: Vec<WorkerSession> = self.videos.drain().map(|(_, v)| v).collect();
        for s in &mut sessions {
            s.stop_worker(false);
        }
    }

    fn apply_video_for_monitor(&mut self, mon: &DisplayMonitorInfo, path: &str) {
        if let Some(v) = self.videos.get_mut(&mon.index) {
            if v.path.eq_ignore_ascii_case(path) {
                let bounds_changed = v.bounds != mon.bounds;
                v.bounds = mon.bounds;
                if bounds_changed {
                    v.send_reposition();
                }
                v.send_audio(self.config.muted, self.config.volume);
                if !self.config.pause_when_covered {
                    v.auto_paused = false;
                    v.covered_since = None;
                    if v.is_worker_alive() {
                        v.send_pause();
                    } else {
                        self.resume_suspended_session(mon.index);
                    }
                }
                return;
            }
        }

        if let Some(mut old) = self.videos.remove(&mon.index) {
            old.stop_worker(false);
        }

        let covered = self.config.pause_when_covered && is_rect_covered(mon.bounds);
        if covered {
            // Desktop is already fully covered (e.g. launching into a maximized app):
            // defer spawning the video worker until uncovered -> main eniu stays ~5-15 MB!
            self.videos.insert(
                mon.index,
                WorkerSession {
                    screen_index: mon.index,
                    child: None,
                    worker_hwnd: HWND::default(),
                    path: path.to_string(),
                    bounds: mon.bounds,
                    user_paused: false,
                    auto_paused: true,
                    covered_since: Some(Instant::now()),
                    saved_time_ms: 0,
                },
            );
            return;
        }

        let child = spawn_video_worker(
            self.job,
            self.host_hwnd,
            mon.index,
            mon.bounds,
            self.config.muted,
            self.config.volume,
            0,
            path,
        );
        self.videos.insert(
            mon.index,
            WorkerSession {
                screen_index: mon.index,
                child,
                worker_hwnd: HWND::default(),
                path: path.to_string(),
                bounds: mon.bounds,
                user_paused: false,
                auto_paused: false,
                covered_since: None,
                saved_time_ms: 0,
            },
        );
    }
}

impl Drop for WallpaperManager {
    fn drop(&mut self) {
        self.stop_all_videos();
        if !self.job.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.job);
            }
            self.job = HANDLE::default();
        }
    }
}

struct WorkerRuntime {
    hwnd: HWND,
    host_hwnd: HWND,
    screen_index: usize,
    bounds: RECT,
    dxgi_video: Option<(ID3D11Device, IMFDXGIDeviceManager)>,
    engine: IMFMediaEngineEx,
    paused: bool,
    pending_seek_secs: Option<f64>,
}

impl WorkerRuntime {
    fn apply_cover_fill(&self) {
        unsafe {
            let mut client = RECT::default();
            let dst = if GetClientRect(self.hwnd, &mut client).is_ok()
                && client.right > client.left
                && client.bottom > client.top
            {
                client
            } else {
                RECT {
                    left: 0,
                    top: 0,
                    right: (self.bounds.right - self.bounds.left).max(1),
                    bottom: (self.bounds.bottom - self.bounds.top).max(1),
                }
            };
            let mon_w = (dst.right - dst.left).max(1) as f32;
            let mon_h = (dst.bottom - dst.top).max(1) as f32;
            let mut vw = 0u32;
            let mut vh = 0u32;
            let src_rect = if self
                .engine
                .GetNativeVideoSize(Some(&mut vw), Some(&mut vh))
                .is_ok()
                && vw > 0
                && vh > 0
            {
                compute_cover_source_rect(vw as f32, vh as f32, mon_w, mon_h)
            } else {
                MFVideoNormalizedRect {
                    left: 0.0,
                    top: 0.0,
                    right: 1.0,
                    bottom: 1.0,
                }
            };
            let border = MFARGB {
                rgbBlue: 0,
                rgbGreen: 0,
                rgbRed: 0,
                rgbAlpha: 255,
            };
            let _ = self
                .engine
                .UpdateVideoStream(Some(&src_rect), Some(&dst), Some(&border));
        }
    }

    fn trim_worker_memory(&self) {
        if let Some((device, _)) = &self.dxgi_video {
            if let Ok(dxgi3) = device.cast::<IDXGIDevice3>() {
                unsafe {
                    dxgi3.Trim();
                }
            }
        }
        unsafe {
            if let Ok(heap) = windows::Win32::System::Memory::GetProcessHeap() {
                let _ = windows::Win32::System::Memory::HeapCompact(
                    heap,
                    windows::Win32::System::Memory::HEAP_FLAGS(0),
                );
            }
            let _ = windows::Win32::System::Memory::SetProcessWorkingSetSizeEx(
                windows::Win32::System::Threading::GetCurrentProcess(),
                usize::MAX,
                usize::MAX,
                windows::Win32::System::Memory::SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
            );
        }
    }
}

thread_local! {
    static WORKER_STATE: RefCell<Option<WorkerRuntime>> = const { RefCell::new(None) };
}

fn build_media_engine(
    hwnd: HWND,
    path: &str,
    muted: bool,
    volume: i32,
    dxgi_video: &Option<(ID3D11Device, IMFDXGIDeviceManager)>,
) -> windows::core::Result<IMFMediaEngineEx> {
    let callback: IMFMediaEngineNotify = MediaEngineNotify {
        notify_hwnd: hwnd.0 as isize,
    }
    .into();

    unsafe {
        let mut attrs_opt: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs_opt, 3)?;
        let attrs = attrs_opt.ok_or(windows::core::Error::from_win32())?;
        attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &callback)?;
        attrs.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, hwnd.0 as usize as u64)?;
        if let Some((_, mgr)) = dxgi_video {
            let _ = attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, mgr);
        }

        let factory: IMFMediaEngineClassFactory = CoCreateInstance(
            &CLSID_MFMediaEngineClassFactory,
            None,
            CLSCTX_INPROC_SERVER,
        )?;
        let base: IMFMediaEngine =
            factory.CreateInstance(MF_MEDIA_ENGINE_REAL_TIME_MODE.0 as u32, &attrs)?;
        let ex: IMFMediaEngineEx = base.cast()?;
        let _ = ex.SetLoop(true);
        let _ = ex.SetMuted(muted || volume <= 0);
        let _ = ex.SetVolume((volume as f64 / 100.0).clamp(0.0, 1.0));
        let src_bstr = BSTR::from(path);
        ex.SetSource(&src_bstr)?;
        let _ = ex.Load();
        Ok(ex)
    }
}

/// Entry point for the isolated `--wallpaper-worker` subprocess.
/// Keeps all MediaFoundation / D3D11 / DXVA driver memory completely out of main `eniu.exe`,
/// so suspending or stopping video wallpapers returns 100% of video RAM to Windows instantly.
pub fn run_wallpaper_worker(args: &[String]) {
    if args.len() < 10 {
        return;
    }
    let screen_index: usize = args[0].parse().unwrap_or(1);
    let host_hwnd = HWND(args[1].parse::<isize>().unwrap_or(0) as *mut c_void);
    let bounds = RECT {
        left: args[2].parse().unwrap_or(0),
        top: args[3].parse().unwrap_or(0),
        right: args[4].parse().unwrap_or(1920),
        bottom: args[5].parse().unwrap_or(1080),
    };
    let muted = args[6] != "0";
    let volume: i32 = args[7].parse().unwrap_or(0);
    let seek_ms: u64 = args[8].parse().unwrap_or(0);
    let path = args[9..].join(" ");
    if path.is_empty() || !Path::new(&path).exists() {
        return;
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let parent = find_desktop_parent(true);
    if parent.parent.is_invalid() {
        unsafe { CoUninitialize() };
        return;
    }
    let Some(hwnd) = create_video_host_window(&parent, bounds) else {
        unsafe { CoUninitialize() };
        return;
    };
    // Keep hidden until WM_WP_MEDIA_SET decodes the first frame -> zero black flash
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }

    ensure_mf_started();
    let dxgi_video = create_dxgi_video_manager();
    let Ok(engine) = build_media_engine(hwnd, &path, muted, volume, &dxgi_video) else {
        unsafe {
            let _ = DestroyWindow(hwnd);
            CoUninitialize();
        }
        return;
    };

    let rt = WorkerRuntime {
        hwnd,
        host_hwnd,
        screen_index,
        bounds,
        dxgi_video,
        engine,
        paused: false,
        pending_seek_secs: if seek_ms > 50 {
            Some(seek_ms as f64 / 1000.0)
        } else {
            None
        },
    };
    rt.apply_cover_fill();
    WORKER_STATE.with(|slot| *slot.borrow_mut() = Some(rt));

    unsafe {
        if !host_hwnd.is_invalid() {
            let _ = PostMessageW(
                host_hwnd,
                WM_WP_WORKER_HELLO,
                WPARAM(screen_index),
                LPARAM(hwnd.0 as isize),
            );
        }
        let _ = SetTimer(hwnd, TIMER_WORKER_WATCHDOG, 3000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(hwnd, TIMER_WORKER_WATCHDOG);
        let _ = KillTimer(hwnd, TIMER_WORKER_TRIM);
    }

    WORKER_STATE.with(|slot| {
        if let Some(rt) = slot.borrow_mut().take() {
            unsafe {
                let _ = rt.engine.Shutdown();
                if IsWindow(rt.hwnd).as_bool() {
                    let _ = DestroyWindow(rt.hwnd);
                }
            }
        }
    });
    unsafe {
        CoUninitialize();
    }
}

fn find_desktop_wallpaper_monitor_id(wp: &IDesktopWallpaper, bounds: RECT) -> Option<Vec<u16>> {
    unsafe {
        let count = wp.GetMonitorDevicePathCount().ok()?;
        for i in 0..count {
            let Ok(dev) = wp.GetMonitorDevicePathAt(i) else {
                continue;
            };
            if dev.0.is_null() {
                continue;
            }
            let rect_res = wp.GetMonitorRECT(PCWSTR(dev.0));
            let matched = rect_res
                .map(|r| {
                    r.left == bounds.left
                        && r.top == bounds.top
                        && r.right == bounds.right
                        && r.bottom == bounds.bottom
                })
                .unwrap_or(false);
            let result = if matched {
                let len = (0..1024).take_while(|&k| *dev.0.add(k) != 0).count();
                let mut wide = std::slice::from_raw_parts(dev.0, len).to_vec();
                wide.push(0);
                Some(wide)
            } else {
                None
            };
            CoTaskMemFree(Some(dev.0.cast::<c_void>()));
            if result.is_some() {
                return result;
            }
        }
    }
    None
}

pub fn read_system_wallpaper_for_rect(bounds: RECT) -> Option<String> {
    unsafe {
        let wp: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL).ok()?;
        let dev = find_desktop_wallpaper_monitor_id(&wp, bounds)?;
        let path_pwstr = wp.GetWallpaper(PCWSTR(dev.as_ptr())).ok()?;
        if path_pwstr.0.is_null() {
            return None;
        }
        let len = (0..32768).take_while(|&k| *path_pwstr.0.add(k) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(path_pwstr.0, len));
        CoTaskMemFree(Some(path_pwstr.0.cast::<c_void>()));
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

pub fn apply_static_wallpaper_for_rect(bounds: RECT, path: &str, fit: WallpaperFit) -> bool {
    let abs = fs::canonicalize(path)
        .map(|p| {
            let s = p.to_string_lossy().to_string();
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
        })
        .unwrap_or_else(|_| path.to_string());
    let wide = to_wide(&abs);
    unsafe {
        if let Ok(wp) = CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL)
        {
            let pos = match fit {
                WallpaperFit::Fill => DWPOS_FILL,
                WallpaperFit::Fit => DWPOS_FIT,
                WallpaperFit::Stretch => DWPOS_STRETCH,
                WallpaperFit::Center => DWPOS_CENTER,
            };
            let _ = wp.SetPosition(pos);
            if let Some(dev) = find_desktop_wallpaper_monitor_id(&wp, bounds) {
                if wp
                    .SetWallpaper(PCWSTR(dev.as_ptr()), PCWSTR(wide.as_ptr()))
                    .is_ok()
                {
                    return true;
                }
            }
            if wp.SetWallpaper(PCWSTR::null(), PCWSTR(wide.as_ptr())).is_ok() {
                return true;
            }
        }
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_ptr() as *mut c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
        .is_ok()
    }
}

struct DesktopParent {
    parent: HWND,
    shell_view: HWND,
    worker: HWND,
    raised: bool,
}

fn find_desktop_parent(refresh: bool) -> DesktopParent {
    let mut result = DesktopParent {
        parent: HWND::default(),
        shell_view: HWND::default(),
        worker: HWND::default(),
        raised: false,
    };
    let progman_cls = to_wide("Progman");
    let Ok(progman) = (unsafe { FindWindowW(PCWSTR(progman_cls.as_ptr()), PCWSTR::null()) }) else {
        return result;
    };

    let spawn = || unsafe {
        let mut reply: usize = 0;
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0xD),
            LPARAM(1),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            1000,
            Some(&mut reply),
        );
    };

    if refresh {
        spawn();
    }

    let discover = |out: &mut DesktopParent| {
        *out = DesktopParent {
            parent: HWND::default(),
            shell_view: HWND::default(),
            worker: HWND::default(),
            raised: false,
        };
        let defview_cls = to_wide("SHELLDLL_DefView");
        let worker_cls = to_wide("WorkerW");
        unsafe {
            out.shell_view = FindWindowExW(
                progman,
                HWND::default(),
                PCWSTR(defview_cls.as_ptr()),
                PCWSTR::null(),
            )
            .unwrap_or_default();

            unsafe extern "system" fn enum_proc(top: HWND, lparam: LPARAM) -> BOOL {
                let target = &mut *(lparam.0 as *mut DesktopParent);
                let defview_cls = to_wide("SHELLDLL_DefView");
                if let Ok(view) = FindWindowExW(
                    top,
                    HWND::default(),
                    PCWSTR(defview_cls.as_ptr()),
                    PCWSTR::null(),
                ) {
                    if !view.is_invalid() {
                        target.shell_view = view;
                        let worker_cls = to_wide("WorkerW");
                        target.worker = FindWindowExW(
                            HWND::default(),
                            top,
                            PCWSTR(worker_cls.as_ptr()),
                            PCWSTR::null(),
                        )
                        .unwrap_or_default();
                    }
                }
                BOOL(1)
            }
            let _ = EnumWindows(Some(enum_proc), LPARAM((out as *mut DesktopParent) as isize));

            let progman_ex = GetWindowLongPtrW(progman, GWL_EXSTYLE) as u32;
            if (progman_ex & WS_EX_NOREDIRECTIONBITMAP.0) != 0 && !out.shell_view.is_invalid() {
                if let Ok(worker) = FindWindowExW(
                    progman,
                    HWND::default(),
                    PCWSTR(worker_cls.as_ptr()),
                    PCWSTR::null(),
                ) {
                    if !worker.is_invalid() {
                        out.worker = worker;
                        out.parent = progman;
                        out.raised = true;
                        return;
                    }
                }
            }
            out.parent = out.worker;
        }
    };

    discover(&mut result);
    if result.parent.is_invalid() && !refresh {
        spawn();
        discover(&mut result);
    }
    result
}

fn create_video_host_window(parent: &DesktopParent, monitor_bounds: RECT) -> Option<HWND> {
    let cls = to_wide(VIDEO_WALLPAPER_CLASS);
    let hinst = unsafe { GetModuleHandleW(None).ok()? };
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(video_wnd_proc),
            hInstance: hinst.into(),
            hbrBackground: HBRUSH::default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }

    // Create as unparented WS_POPUP first, then switch to non-layered WS_CHILD and attach to
    // Progman/WorkerW. Keep WS_EX_LAYERED OFF for MFPlay/EVR (D3D9 EVR flickers on layered child
    // windows under WS_EX_NOREDIRECTIONBITMAP Progman, whereas non-layered child presents smoothly).
    let w = (monitor_bounds.right - monitor_bounds.left).max(1);
    let h = (monitor_bounds.bottom - monitor_bounds.top).max(1);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            -32000,
            -32000,
            w,
            h,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .ok()?
    };

    unsafe {
        if parent.raised {
            let cur_style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let child_style = (cur_style | WS_CHILD.0) & !WS_POPUP.0;
            SetWindowLongPtrW(hwnd, GWL_STYLE, child_style as isize);
        }
        let _ = SetParent(hwnd, parent.parent);
    }
    position_video_window(hwnd, parent, monitor_bounds);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    Some(hwnd)
}

fn position_video_window(hwnd: HWND, parent: &DesktopParent, monitor_bounds: RECT) {
    unsafe {
        let w = (monitor_bounds.right - monitor_bounds.left).max(1);
        let h = (monitor_bounds.bottom - monitor_bounds.top).max(1);
        let mut pr = RECT::default();
        let (x, y) = if GetWindowRect(parent.parent, &mut pr).is_ok() {
            (monitor_bounds.left - pr.left, monitor_bounds.top - pr.top)
        } else {
            (monitor_bounds.left, monitor_bounds.top)
        };
        let insert_after = if parent.raised && !parent.shell_view.is_invalid() {
            parent.shell_view
        } else {
            HWND_BOTTOM
        };

        let mut cur = RECT::default();
        let rect_same = GetWindowRect(hwnd, &mut cur).is_ok()
            && cur.left == monitor_bounds.left
            && cur.top == monitor_bounds.top
            && cur.right == monitor_bounds.right
            && cur.bottom == monitor_bounds.bottom;
        let z_same = parent.raised
            && !parent.shell_view.is_invalid()
            && GetWindow(hwnd, GW_HWNDPREV).ok() == Some(parent.shell_view);

        if !(rect_same && z_same && IsWindowVisible(hwnd).as_bool()) {
            let _ = SetWindowPos(
                hwnd,
                insert_after,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        if parent.raised && !parent.worker.is_invalid() {
            let _ = SetWindowPos(
                parent.worker,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

fn refresh_desktop_surface() {
    let progman_cls = to_wide("Progman");
    unsafe {
        if let Ok(progman) = FindWindowW(PCWSTR(progman_cls.as_ptr()), PCWSTR::null()) {
            let _ = InvalidateRect(progman, None, true);
        }
    }
}

fn is_rect_covered(mon_rect: RECT) -> bool {
    struct Ctx {
        own_pid: u32,
        mon_rect: RECT,
        mon_area: i64,
        covered: bool,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.own_pid {
            return BOOL(1);
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }
        let mut cls = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut cls);
        if len > 0 {
            let name = from_wide_slice(&cls[..len as usize]);
            if matches!(
                name.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return BOOL(1);
            }
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() {
            let ix0 = r.left.max(ctx.mon_rect.left);
            let iy0 = r.top.max(ctx.mon_rect.top);
            let ix1 = r.right.min(ctx.mon_rect.right);
            let iy1 = r.bottom.min(ctx.mon_rect.bottom);
            if ix1 > ix0 && iy1 > iy0 {
                let area = (ix1 - ix0) as i64 * (iy1 - iy0) as i64;
                if area * 100 >= ctx.mon_area * 92 {
                    ctx.covered = true;
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }

    let mon_area = ((mon_rect.right - mon_rect.left) as i64
        * (mon_rect.bottom - mon_rect.top) as i64)
        .max(1);
    let mut ctx = Ctx {
        own_pid: unsafe { GetCurrentProcessId() },
        mon_rect,
        mon_area,
        covered: false,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut Ctx) as isize));
    }
    ctx.covered
}

unsafe extern "system" fn video_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_WP_MEDIA_SET => {
            WORKER_STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if let Some(seek_to) = rt.pending_seek_secs.take() {
                            let _ = rt.engine.SetCurrentTime(seek_to);
                        }
                        rt.apply_cover_fill();
                        if !rt.paused {
                            if !IsWindowVisible(rt.hwnd).as_bool() {
                                let _ = ShowWindow(rt.hwnd, SW_SHOWNOACTIVATE);
                            }
                            let _ = rt.engine.Play();
                        } else {
                            let _ = rt.engine.Pause();
                        }
                        rt.trim_worker_memory();
                        let _ = SetTimer(hwnd, TIMER_WORKER_TRIM, 2000, None);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_WP_CMD_PAUSE => {
            let pause = wparam.0 != 0;
            WORKER_STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        rt.paused = pause;
                        if pause {
                            let _ = rt.engine.Pause();
                            rt.trim_worker_memory();
                        } else {
                            if !IsWindowVisible(rt.hwnd).as_bool() {
                                let _ = ShowWindow(rt.hwnd, SW_SHOWNOACTIVATE);
                            }
                            let _ = rt.engine.Play();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_WP_CMD_AUDIO => {
            let muted = wparam.0 != 0;
            let volume = lparam.0 as i32;
            WORKER_STATE.with(|slot| {
                if let Ok(guard) = slot.try_borrow() {
                    if let Some(rt) = guard.as_ref() {
                        let _ = rt.engine.SetMuted(muted || volume <= 0);
                        let vol = (volume as f64 / 100.0).clamp(0.0, 1.0);
                        let _ = rt.engine.SetVolume(vol);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_WP_CMD_REPOSITION => {
            WORKER_STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        let mons = enumerate_monitors();
                        if let Some(mon) = mons.into_iter().find(|m| m.index == rt.screen_index) {
                            rt.bounds = mon.bounds;
                            let parent = find_desktop_parent(false);
                            if !parent.parent.is_invalid() {
                                let _ = SetParent(rt.hwnd, parent.parent);
                                position_video_window(rt.hwnd, &parent, mon.bounds);
                                rt.apply_cover_fill();
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_WP_CMD_GET_TIME => {
            let mut ms = 0isize;
            WORKER_STATE.with(|slot| {
                if let Ok(guard) = slot.try_borrow() {
                    if let Some(rt) = guard.as_ref() {
                        let t = rt.engine.GetCurrentTime();
                        if t.is_finite() && t > 0.0 {
                            ms = (t * 1000.0).round() as isize;
                        }
                    }
                }
            });
            return LRESULT(ms);
        }
        WM_WP_CMD_QUIT => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_WORKER_WATCHDOG {
                let alive = WORKER_STATE.with(|slot| {
                    slot.try_borrow()
                        .ok()
                        .and_then(|g| g.as_ref().map(|rt| {
                            rt.host_hwnd.is_invalid() || IsWindow(rt.host_hwnd).as_bool()
                        }))
                        .unwrap_or(true)
                });
                if !alive {
                    PostQuitMessage(0);
                }
                return LRESULT(0);
            } else if wparam.0 == TIMER_WORKER_TRIM {
                let _ = KillTimer(hwnd, TIMER_WORKER_TRIM);
                WORKER_STATE.with(|slot| {
                    if let Ok(guard) = slot.try_borrow() {
                        if let Some(rt) = guard.as_ref() {
                            rt.trim_worker_memory();
                        }
                    }
                });
                return LRESULT(0);
            }
        }
        WM_SIZE => {
            WORKER_STATE.with(|slot| {
                if let Ok(guard) = slot.try_borrow() {
                    if let Some(rt) = guard.as_ref() {
                        rt.apply_cover_fill();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            WORKER_STATE.with(|slot| {
                if let Ok(guard) = slot.try_borrow() {
                    if let Some(rt) = guard.as_ref() {
                        if rt.paused {
                            rt.apply_cover_fill();
                        }
                    }
                }
            });
            let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_media_extensions() {
        assert!(is_image_path(r"C:\Wallpapers\forest.PNG"));
        assert!(is_image_path(r"D:\bg\scene.webp"));
        assert!(!is_image_path(r"D:\bg\clip.mp4"));

        assert!(is_video_path(r"D:\bg\clip.MP4"));
        assert!(is_video_path(r"D:\bg\loop.mkv"));
        assert!(!is_video_path(r"D:\bg\photo.jpg"));
    }

    #[test]
    fn enumerates_at_least_one_monitor() {
        let mons = enumerate_monitors();
        assert!(!mons.is_empty());
        assert_eq!(mons[0].index, 1);
    }

    #[test]
    fn video_host_window_attaches_to_desktop_cleanly() {
        let parent = find_desktop_parent(false);
        if parent.parent.is_invalid() {
            return;
        }
        let mons = enumerate_monitors();
        let mon = &mons[0];
        let hwnd = create_video_host_window(&parent, mon.bounds)
            .expect("create_video_host_window must succeed on Windows 11 Progman/WorkerW");
        let mut r = RECT::default();
        unsafe {
            assert!(GetWindowRect(hwnd, &mut r).is_ok());
            assert_eq!(r.right - r.left, mon.bounds.right - mon.bounds.left);
            assert_eq!(r.bottom - r.top, mon.bounds.bottom - mon.bounds.top);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn cover_source_rect_fills_screen_for_any_aspect_ratio() {
        // Same aspect ratio (16:9 on 16:9) -> full frame
        let r = compute_cover_source_rect(3840.0, 2160.0, 2560.0, 1440.0);
        assert!((r.left - 0.0).abs() < 1e-4 && (r.right - 1.0).abs() < 1e-4);
        assert!((r.top - 0.0).abs() < 1e-4 && (r.bottom - 1.0).abs() < 1e-4);

        // Ultrawide 21:9 video on 16:9 screen -> crops left & right evenly, full height
        let r = compute_cover_source_rect(2520.0, 1080.0, 1920.0, 1080.0);
        assert!(r.left > 0.1 && r.right < 0.9);
        assert!((r.left - (1.0 - r.right)).abs() < 1e-4);
        assert!((r.top - 0.0).abs() < 1e-4 && (r.bottom - 1.0).abs() < 1e-4);

        // 4:3 video on 16:9 screen -> crops top & bottom evenly, full width
        let r = compute_cover_source_rect(1600.0, 1200.0, 1920.0, 1080.0);
        assert!((r.left - 0.0).abs() < 1e-4 && (r.right - 1.0).abs() < 1e-4);
        assert!((r.top - 0.125).abs() < 1e-4 && (r.bottom - 0.875).abs() < 1e-4);

        // Portrait 9:16 video on 16:9 screen -> crops top & bottom evenly
        let r = compute_cover_source_rect(1080.0, 1920.0, 1920.0, 1080.0);
        assert!((r.left - 0.0).abs() < 1e-4 && (r.right - 1.0).abs() < 1e-4);
        assert!(r.top > 0.3 && r.bottom < 0.7);
    }
}
