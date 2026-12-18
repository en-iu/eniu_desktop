use crate::config::{WallpaperConfig, WallpaperFit};
use crate::shell::{from_wide_slice, to_wide};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use windows::core::{implement, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, HBRUSH, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::Media::MediaFoundation::{
    IMFPMediaPlayer, IMFPMediaPlayerCallback, IMFPMediaPlayerCallback_Impl, MFPCreateMediaPlayer,
    MFVideoARMode_None, MFVideoNormalizedRect, MFP_EVENT_HEADER, MFP_EVENT_TYPE_MEDIAITEM_SET,
    MFP_EVENT_TYPE_PLAYBACK_ENDED, MFP_OPTION_NONE, MFP_POSITIONTYPE_100NS,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    DesktopWallpaper, IDesktopWallpaper, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DWPOS_STRETCH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, FindWindowExW, FindWindowW,
    GetClassNameW, GetParent, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW, RegisterClassExW,
    SendMessageTimeoutW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HTTRANSPARENT, HWND_BOTTOM,
    MA_NOACTIVATE, SMTO_ABORTIFHUNG, SMTO_NORMAL, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
    SPI_SETDESKWALLPAPER, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_SHOWNOACTIVATE, WM_APP, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_PAINT, WM_SIZE,
    WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

const VIDEO_WALLPAPER_CLASS: &str = "EniuVideoWallpaperHost";
const MONITORINFOF_PRIMARY: u32 = 0x0000_0001;
const WM_WP_MEDIA_SET: u32 = WM_APP + 0x410;
const WM_WP_MEDIA_ENDED: u32 = WM_APP + 0x411;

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

#[implement(IMFPMediaPlayerCallback)]
struct MediaCallback {
    notify_hwnd: isize,
}

impl IMFPMediaPlayerCallback_Impl for MediaCallback_Impl {
    fn OnMediaPlayerEvent(&self, peventheader: *const MFP_EVENT_HEADER) {
        if peventheader.is_null() {
            return;
        }
        let ev = unsafe { (*peventheader).eEventType };
        let hwnd = HWND(self.notify_hwnd as *mut c_void);
        if ev == MFP_EVENT_TYPE_MEDIAITEM_SET {
            unsafe {
                let _ = PostMessageW(hwnd, WM_WP_MEDIA_SET, WPARAM(0), LPARAM(self.notify_hwnd));
            }
        } else if ev == MFP_EVENT_TYPE_PLAYBACK_ENDED {
            unsafe {
                let _ = PostMessageW(hwnd, WM_WP_MEDIA_ENDED, WPARAM(0), LPARAM(self.notify_hwnd));
            }
        }
    }
}

struct VideoSession {
    hwnd: HWND,
    player: IMFPMediaPlayer,
    path: String,
    bounds: RECT,
    user_paused: bool,
    auto_paused: bool,
}

impl VideoSession {
    fn apply_cover_fill(&self) {
        unsafe {
            // Disable EVR letterboxing/pillarboxing so the video always covers 100% of the monitor
            let _ = self.player.SetAspectRatioMode(MFVideoARMode_None.0 as u32);
            let mut native_sz = SIZE::default();
            let mut ar_sz = SIZE::default();
            let mon_w = (self.bounds.right - self.bounds.left).max(1) as f32;
            let mon_h = (self.bounds.bottom - self.bounds.top).max(1) as f32;
            let src_rect = if self
                .player
                .GetNativeVideoSize(Some(&mut native_sz), Some(&mut ar_sz))
                .is_ok()
            {
                let (vw, vh) = if ar_sz.cx > 0 && ar_sz.cy > 0 {
                    (ar_sz.cx as f32, ar_sz.cy as f32)
                } else {
                    (native_sz.cx as f32, native_sz.cy as f32)
                };
                compute_cover_source_rect(vw, vh, mon_w, mon_h)
            } else {
                MFVideoNormalizedRect {
                    left: 0.0,
                    top: 0.0,
                    right: 1.0,
                    bottom: 1.0,
                }
            };
            let _ = self.player.SetVideoSourceRect(&src_rect);
            let _ = self.player.UpdateVideo();
        }
    }

    fn update_video(&self) {
        unsafe {
            let _ = self.player.UpdateVideo();
        }
    }

    fn apply_audio(&self, muted: bool, volume: i32) {
        unsafe {
            let _ = self.player.SetMute(muted || volume <= 0);
            let vol = (volume as f32 / 100.0).clamp(0.0, 1.0);
            let _ = self.player.SetVolume(vol);
        }
    }

    fn sync_playback(&self) {
        unsafe {
            if self.user_paused || self.auto_paused {
                let _ = self.player.Pause();
            } else {
                let _ = self.player.Play();
            }
        }
    }

    fn restart_loop(&self) {
        if self.user_paused || self.auto_paused {
            return;
        }
        unsafe {
            let zero = PROPVARIANT::from(0i64);
            let _ = self.player.SetPosition(&MFP_POSITIONTYPE_100NS, &zero);
            let _ = self.player.Play();
        }
    }

    fn shutdown(self) {
        unsafe {
            let _ = self.player.Shutdown();
            if IsWindow(self.hwnd).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
        refresh_desktop_surface();
    }
}

pub struct WallpaperManager {
    config: WallpaperConfig,
    /// Original system wallpaper per monitor index (1-based)
    original_wallpapers: HashMap<usize, String>,
    /// Active dynamic video sessions keyed by 1-based screen index
    videos: HashMap<usize, VideoSession>,
    /// Last applied static image & fit per 1-based screen index
    last_static: HashMap<usize, (String, WallpaperFit)>,
}

impl WallpaperManager {
    pub fn new(config: WallpaperConfig) -> Self {
        let mut original_wallpapers = HashMap::new();
        for mon in enumerate_monitors() {
            if let Some(p) = read_system_wallpaper_for_rect(mon.bounds) {
                original_wallpapers.insert(mon.index, p);
            }
        }
        Self {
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
            if let Some(v) = self.videos.remove(&k) {
                v.shutdown();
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
                if let Some(v) = self.videos.remove(&mon.index) {
                    v.shutdown();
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
                if let Some(v) = self.videos.remove(&mon.index) {
                    v.shutdown();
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
            v.sync_playback();
        }
        next
    }

    /// Periodic tick: per-monitor occlusion auto-pause for dynamic video wallpapers.
    pub fn tick(&mut self) {
        if !self.videos.is_empty() {
            if self.config.pause_when_covered {
                for v in self.videos.values_mut() {
                    let covered = is_rect_covered(v.bounds);
                    if v.auto_paused != covered {
                        v.auto_paused = covered;
                        v.sync_playback();
                    }
                }
            } else {
                for v in self.videos.values_mut() {
                    if v.auto_paused {
                        v.auto_paused = false;
                        v.sync_playback();
                    }
                }
            }
        }
    }

    pub fn on_display_change(&mut self) {
        if self.videos.is_empty() {
            return;
        }
        let monitors = enumerate_monitors();
        let parent = find_desktop_parent(false);
        if parent.parent.is_invalid() {
            return;
        }
        for mon in monitors {
            if let Some(v) = self.videos.get_mut(&mon.index) {
                let bounds_changed = v.bounds != mon.bounds;
                let parent_changed = unsafe { GetParent(v.hwnd).ok() != Some(parent.parent) };
                if bounds_changed || parent_changed {
                    v.bounds = mon.bounds;
                    if parent_changed {
                        unsafe {
                            let _ = SetParent(v.hwnd, parent.parent);
                        }
                    }
                    position_video_window(v.hwnd, &parent, mon.bounds);
                    v.apply_cover_fill();
                }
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

    pub fn handle_message(&mut self, msg: u32, target_hwnd: isize) -> bool {
        let Some(v) = self
            .videos
            .values()
            .find(|s| s.hwnd.0 as isize == target_hwnd)
        else {
            return false;
        };
        match msg {
            WM_WP_MEDIA_SET => {
                v.apply_cover_fill();
                v.apply_audio(self.config.muted, self.config.volume);
                v.sync_playback();
                true
            }
            WM_WP_MEDIA_ENDED => {
                v.restart_loop();
                true
            }
            _ => false,
        }
    }

    pub fn on_resize(&self, target_hwnd: isize) {
        if let Some(v) = self
            .videos
            .values()
            .find(|s| s.hwnd.0 as isize == target_hwnd)
        {
            v.update_video();
        }
    }

    pub fn on_paint(&self, target_hwnd: isize) {
        if let Some(v) = self
            .videos
            .values()
            .find(|s| s.hwnd.0 as isize == target_hwnd)
        {
            // While playing, EVR drives its own vsync presentation; calling UpdateVideo()
            // during active playback fights the presenter and causes flicker. Only refresh when paused.
            if v.user_paused || v.auto_paused {
                v.update_video();
            }
        }
    }

    pub fn stop_all_videos(&mut self) {
        let sessions: Vec<VideoSession> = self.videos.drain().map(|(_, v)| v).collect();
        for s in sessions {
            s.shutdown();
        }
    }

    fn apply_video_for_monitor(&mut self, mon: &DisplayMonitorInfo, path: &str) {
        if let Some(v) = self.videos.get_mut(&mon.index) {
            if v.path.eq_ignore_ascii_case(path) && unsafe { IsWindow(v.hwnd).as_bool() } {
                if v.bounds != mon.bounds {
                    v.bounds = mon.bounds;
                    let parent = find_desktop_parent(false);
                    if !parent.parent.is_invalid() {
                        position_video_window(v.hwnd, &parent, mon.bounds);
                    }
                    v.apply_cover_fill();
                }
                v.apply_audio(self.config.muted, self.config.volume);
                if !self.config.pause_when_covered && v.auto_paused {
                    v.auto_paused = false;
                    v.sync_playback();
                }
                return;
            }
        }

        if let Some(old) = self.videos.remove(&mon.index) {
            old.shutdown();
        }

        let parent = find_desktop_parent(true);
        if parent.parent.is_invalid() {
            return;
        }
        let Some(hwnd) = create_video_host_window(&parent, mon.bounds) else {
            return;
        };

        let callback: IMFPMediaPlayerCallback = MediaCallback {
            notify_hwnd: hwnd.0 as isize,
        }
        .into();

        let url = to_wide(path);
        let mut player_out: Option<IMFPMediaPlayer> = None;
        let created = unsafe {
            MFPCreateMediaPlayer(
                PCWSTR(url.as_ptr()),
                true,
                MFP_OPTION_NONE,
                &callback,
                hwnd,
                Some(&mut player_out),
            )
        };
        if created.is_err() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }
        let Some(player) = player_out else {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        };

        let session = VideoSession {
            hwnd,
            player,
            path: path.to_string(),
            bounds: mon.bounds,
            user_paused: false,
            auto_paused: false,
        };
        session.apply_cover_fill();
        session.apply_audio(self.config.muted, self.config.volume);
        session.sync_playback();
        self.videos.insert(mon.index, session);
    }
}

impl Drop for WallpaperManager {
    fn drop(&mut self) {
        self.stop_all_videos();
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
        WM_WP_MEDIA_SET | WM_WP_MEDIA_ENDED => {
            crate::forward_wallpaper_message(msg, lparam.0);
            return LRESULT(0);
        }
        WM_SIZE => {
            crate::forward_wallpaper_resize(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            crate::forward_wallpaper_paint(hwnd.0 as isize);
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
