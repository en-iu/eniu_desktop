use crate::config::{
    is_modifier_vk, AppConfig, DockEdge, DockMaterial, FileImportMode, HotkeySpec, IslandStyle,
    PositionMode, MAX_BOTTOM_OFFSET, MAX_ICON_SCALE, MAX_ICON_SPACING, MAX_ISLAND_TOP_OFFSET,
    MIN_BOTTOM_OFFSET, MIN_ICON_SCALE, MIN_ICON_SPACING, MIN_ISLAND_TOP_OFFSET, MOD_ALT,
    MOD_CONTROL, MOD_SHIFT, MOD_WIN,
};
use crate::shell::{
    from_wide_slice, load_image_dimensions, load_wallpaper_thumbnail, open_path,
    pick_single_folder, pick_wallpaper_files, to_wide, IconBitmap,
};
use crate::surface::{
    draw_icon_bitmap, draw_text, fill_ellipse, fill_rounded_rect, rgba, stroke_rounded_rect,
    GraphicsEngine,
};
use crate::tray::{load_app_hicon, load_app_logo_bitmap};
use crate::wallpaper::{enumerate_monitors, is_image_path, is_video_path, DisplayMonitorInfo};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    ID2D1HwndRenderTarget, ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DeleteMenu, DestroyIcon, DestroyWindow, GetClientRect,
    GetSystemMenu, GetWindowLongPtrW, IsWindow, LoadCursorW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, CREATESTRUCTW, GWLP_USERDATA, HICON,
    HTCAPTION, ICON_BIG, ICON_SMALL, IDC_ARROW, MF_BYCOMMAND, MINMAXINFO, SC_MAXIMIZE, SW_RESTORE,
    SW_SHOW, WM_CLOSE, WM_DISPLAYCHANGE, WM_DROPFILES, WM_ERASEBKGND, WM_GETMINMAXINFO,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE,
    WM_NCDESTROY, WM_NCLBUTTONDBLCLK, WM_PAINT, WM_SETICON, WM_SIZE, WM_SYSCOMMAND, WM_SYSKEYDOWN,
    WNDCLASSEXW, WS_CAPTION, WS_EX_WINDOWEDGE, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};

const SETTINGS_CLASS: &str = "EniuSettingsWindow";
const WIN_W_DIP: f32 = 1760.0;
const WIN_H_DIP: f32 = 1240.0;
const MIN_W_DIP: f32 = 720.0;
const MIN_H_DIP: f32 = 480.0;
const SIDEBAR_W_DIP: f32 = 188.0;

static HOTKEY_RECORDING: AtomicBool = AtomicBool::new(false);

pub fn is_recording_hotkey() -> bool {
    HOTKEY_RECORDING.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Wallpaper,
    Dock,
    Island,
    Taskbar,
    FileGrid,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WallpaperKindFilter {
    All,
    Video,
    Image,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeySlot {
    Dock,
    Taskbar,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HotkeyStatus {
    pub dock_ok: bool,
    pub taskbar_ok: bool,
}

pub enum SettingsAction {
    ConfigChanged(AppConfig),
    ToggleTaskbarNow,
    OpenFileGridNow,
    SendTestIslandMessage,
    RecordingStateChanged(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SliderId {
    DockScale,
    DockSpacing,
    DockOffset,
    FileGridScale,
    IslandTopOffset,
}

#[derive(Clone)]
enum HitTarget {
    Tab(SettingsTab),
    Toggle(ToggleId),
    Slider {
        id: SliderId,
        rect: D2D_RECT_F,
        min: i32,
        max: i32,
    },
    Button(BtnId),
    Segment(SegAction),
    HotkeyRecord(HotkeySlot),
    WallpaperImport,
    WallpaperCard(String),
    WpDetailBack,
    WpDetailRemove,
    WpDetailApplyPrimary,
    WpTargetApply(usize),
    WpTargetStop(usize),
    UnhideRunning(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToggleId {
    DockEnabled,
    DockTopmost,
    DockRunning,
    DockBgApps,
    DockHotkeyEnabled,
    IslandEnabled,
    TbEnabled,
    TbTransparent,
    TbHidden,
    TbHotkeyEnabled,
    SystemAutoStart,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnId {
    TbToggleNow,
    FgOpenDir,
    FgPickDir,
    FgOpenNow,
    IslandTestNotice,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SegAction {
    WpKind(WallpaperKindFilter),
    DockMaterial(DockMaterial),
    DockEdge(DockEdge),
    DockAlign(PositionMode),
    IslandStyle(IslandStyle),
    FgImport(FileImportMode),
}

struct HitRect {
    rect: D2D_RECT_F,
    target: HitTarget,
}

#[derive(Clone)]
struct WallpaperMeta {
    name: String,
    is_video: bool,
    bytes: u64,
    dims: Option<(u32, u32)>,
}

pub struct SettingsHost {
    hwnd: Rc<RefCell<Option<HWND>>>,
    gfx: Rc<GraphicsEngine>,
    on_action: Rc<RefCell<dyn FnMut(SettingsAction)>>,
}

struct SettingsState {
    hwnd: HWND,
    config: AppConfig,
    hotkey_status: HotkeyStatus,
    tab: SettingsTab,
    wp_filter: WallpaperKindFilter,
    wp_detail_path: Option<String>,
    wp_target_menu_open: bool,
    detail_preview: Option<(String, Option<Arc<IconBitmap>>)>,
    recording_hotkey: Option<HotkeySlot>,
    dpi: f32,
    client_w: f32,
    client_h: f32,
    scroll_y: f32,
    max_scroll: f32,
    hover_idx: Option<usize>,
    dragging_slider: Option<(SliderId, D2D_RECT_F, i32, i32)>,
    hits: Vec<HitRect>,
    thumbs: HashMap<String, Option<Arc<IconBitmap>>>,
    metas: HashMap<String, WallpaperMeta>,
    monitors: Vec<DisplayMonitorInfo>,
    logo: Option<Arc<IconBitmap>>,
    small_icon: HICON,
    big_icon: HICON,
    rt: Option<ID2D1HwndRenderTarget>,
    gfx: Rc<GraphicsEngine>,
    on_action: Rc<RefCell<dyn FnMut(SettingsAction)>>,
    host_hwnd_slot: Rc<RefCell<Option<HWND>>>,
}

impl SettingsHost {
    pub fn new(
        gfx: Rc<GraphicsEngine>,
        on_action: Rc<RefCell<dyn FnMut(SettingsAction)>>,
    ) -> Self {
        Self {
            hwnd: Rc::new(RefCell::new(None)),
            gfx,
            on_action,
        }
    }

    pub fn open_or_focus(&self, config: AppConfig, hotkey_status: HotkeyStatus) {
        let existing = *self.hwnd.borrow();
        if let Some(hwnd) = existing {
            if unsafe { IsWindow(hwnd).as_bool() } {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
                self.sync_config(config, hotkey_status);
                return;
            } else {
                *self.hwnd.borrow_mut() = None;
            }
        }

        let cls = to_wide(SETTINGS_CLASS);
        let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
            return;
        };
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }

        let small_icon = load_app_hicon(16);
        let big_icon = load_app_hicon(32);
        let logo = load_app_logo_bitmap().map(Arc::new);
        let monitors = enumerate_monitors();

        let state = Rc::new(RefCell::new(SettingsState {
            hwnd: HWND::default(),
            config,
            hotkey_status,
            tab: SettingsTab::Wallpaper,
            wp_filter: WallpaperKindFilter::All,
            wp_detail_path: None,
            wp_target_menu_open: false,
            detail_preview: None,
            recording_hotkey: None,
            dpi: 96.0,
            client_w: WIN_W_DIP,
            client_h: WIN_H_DIP,
            scroll_y: 0.0,
            max_scroll: 0.0,
            hover_idx: None,
            dragging_slider: None,
            hits: Vec::new(),
            thumbs: HashMap::new(),
            metas: HashMap::new(),
            monitors,
            logo,
            small_icon,
            big_icon,
            rt: None,
            gfx: Rc::clone(&self.gfx),
            on_action: Rc::clone(&self.on_action),
            host_hwnd_slot: Rc::clone(&self.hwnd),
        }));

        let mon = unsafe {
            MonitorFromPoint(
                windows::Win32::Foundation::POINT { x: 0, y: 0 },
                MONITOR_DEFAULTTOPRIMARY,
            )
        };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let max_w = ((work.right - work.left) as f32 * 0.92).round() as i32;
        let max_h = ((work.bottom - work.top) as f32 * 0.92).round() as i32;
        let init_w = (WIN_W_DIP as i32).min(max_w).max(MIN_W_DIP as i32);
        let init_h = (WIN_H_DIP as i32).min(max_h).max(MIN_H_DIP as i32);
        let init_x = work.left + ((work.right - work.left - init_w) / 2).max(0);
        let init_y = work.top + ((work.bottom - work.top - init_h) / 2).max(0);

        let ptr = Rc::into_raw(Rc::clone(&state)) as *const c_void;
        let title = to_wide("eniu");
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                WS_EX_WINDOWEDGE,
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME,
                init_x,
                init_y,
                init_w,
                init_h,
                HWND::default(),
                None,
                hinst,
                Some(ptr),
            )
        }) else {
            unsafe {
                let _ = Rc::from_raw(ptr as *const RefCell<SettingsState>);
                if !small_icon.is_invalid() {
                    let _ = DestroyIcon(small_icon);
                }
                if !big_icon.is_invalid() {
                    let _ = DestroyIcon(big_icon);
                }
            }
            return;
        };

        unsafe {
            if !small_icon.is_invalid() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_SMALL as usize),
                    LPARAM(small_icon.0 as isize),
                );
            }
            if !big_icon.is_invalid() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_BIG as usize),
                    LPARAM(big_icon.0 as isize),
                );
            }
            let sys_menu = GetSystemMenu(hwnd, false);
            if !sys_menu.is_invalid() {
                let _ = DeleteMenu(sys_menu, SC_MAXIMIZE, MF_BYCOMMAND);
            }
            DragAcceptFiles(hwnd, true);
        }

        let dark: i32 = 1;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const i32).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            );
        }

        *self.hwnd.borrow_mut() = Some(hwnd);
        {
            let mut st = state.borrow_mut();
            st.hwnd = hwnd;
            st.refresh_dpi_and_size();
        }
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    pub fn sync_config(&self, config: AppConfig, hotkey_status: HotkeyStatus) {
        let existing = *self.hwnd.borrow();
        if let Some(hwnd) = existing {
            if unsafe { IsWindow(hwnd).as_bool() } {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) }
                    as *const RefCell<SettingsState>;
                if !ptr.is_null() {
                    let st = unsafe { &*ptr };
                    if let Ok(mut guard) = st.try_borrow_mut() {
                        guard.config = config;
                        guard.hotkey_status = hotkey_status;
                        guard.monitors = enumerate_monitors();
                        guard.prune_caches();
                    }
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            } else {
                *self.hwnd.borrow_mut() = None;
            }
        }
    }

    pub fn close(&self) {
        let hwnd = self.hwnd.borrow_mut().take();
        if let Some(hwnd) = hwnd {
            unsafe {
                if IsWindow(hwnd).as_bool() {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
}

impl SettingsState {
    fn set_recording(&mut self, slot: Option<HotkeySlot>) -> Option<bool> {
        if self.recording_hotkey == slot {
            return None;
        }
        self.recording_hotkey = slot;
        let active = slot.is_some();
        HOTKEY_RECORDING.store(active, Ordering::Relaxed);
        Some(active)
    }

    fn refresh_dpi_and_size(&mut self) {
        let raw_dpi = unsafe { GetDpiForWindow(self.hwnd) };
        self.dpi = if raw_dpi >= 72 { raw_dpi as f32 } else { 96.0 };
        let mut rc = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut rc).is_ok() } {
            let scale = 96.0 / self.dpi;
            self.client_w = ((rc.right - rc.left) as f32 * scale).max(320.0);
            self.client_h = ((rc.bottom - rc.top) as f32 * scale).max(240.0);
            if let Some(rt) = &self.rt {
                let sz = D2D_SIZE_U {
                    width: (rc.right - rc.left).max(1) as u32,
                    height: (rc.bottom - rc.top).max(1) as u32,
                };
                unsafe {
                    rt.SetDpi(self.dpi, self.dpi);
                    let _ = rt.Resize(&sz);
                }
            }
        }
    }

    fn ensure_render_target(&mut self) -> Option<ID2D1HwndRenderTarget> {
        if let Some(rt) = &self.rt {
            return Some(rt.clone());
        }
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let w = (rc.right - rc.left).max(1) as u32;
        let h = (rc.bottom - rc.top).max(1) as u32;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            dpiX: self.dpi,
            dpiY: self.dpi,
            ..Default::default()
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: self.hwnd,
            pixelSize: D2D_SIZE_U {
                width: w,
                height: h,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let rt = unsafe { self.gfx.d2d.CreateHwndRenderTarget(&props, &hwnd_props).ok()? };
        self.rt = Some(rt.clone());
        Some(rt)
    }

    fn prune_caches(&mut self) {
        let lib = &self.config.wallpaper.library;
        self.thumbs
            .retain(|k, _| lib.iter().any(|p| p.eq_ignore_ascii_case(k)));
        self.metas
            .retain(|k, _| lib.iter().any(|p| p.eq_ignore_ascii_case(k)));
        if let Some(detail) = &self.wp_detail_path {
            if !lib.iter().any(|p| p.eq_ignore_ascii_case(detail)) {
                self.wp_detail_path = None;
                self.wp_target_menu_open = false;
                self.detail_preview = None;
            }
        }
    }

    fn get_thumb(&mut self, path: &str) -> Option<Arc<IconBitmap>> {
        if let Some(cached) = self.thumbs.get(path) {
            return cached.clone();
        }
        let bmp = load_wallpaper_thumbnail(path, 320, 180).map(Arc::new);
        self.thumbs.insert(path.to_string(), bmp.clone());
        bmp
    }

    fn get_detail_preview(&mut self, path: &str) -> Option<Arc<IconBitmap>> {
        if let Some((cached_p, bmp)) = &self.detail_preview {
            if cached_p.eq_ignore_ascii_case(path) {
                return bmp.clone();
            }
        }
        let bmp = load_wallpaper_thumbnail(path, 960, 540).map(Arc::new);
        self.detail_preview = Some((path.to_string(), bmp.clone()));
        bmp
    }

    fn get_meta(&mut self, path: &str) -> WallpaperMeta {
        if let Some(m) = self.metas.get(path) {
            return m.clone();
        }
        let p = Path::new(path);
        let name = p
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "壁纸".to_string());
        let is_video = is_video_path(path);
        let bytes = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let dims = if !is_video {
            load_image_dimensions(path)
        } else {
            None
        };
        let meta = WallpaperMeta {
            name,
            is_video,
            bytes,
            dims,
        };
        self.metas.insert(path.to_string(), meta.clone());
        meta
    }

    fn filtered_library(&self) -> Vec<String> {
        self.config
            .wallpaper
            .library
            .iter()
            .filter(|p| match self.wp_filter {
                WallpaperKindFilter::All => true,
                WallpaperKindFilter::Video => is_video_path(p),
                WallpaperKindFilter::Image => is_image_path(p),
            })
            .cloned()
            .collect()
    }

    fn applied_screens_label(&self, path: &str) -> Option<String> {
        let mut nums = Vec::new();
        for m in &self.monitors {
            if self.config.wallpaper.is_applied_on_screen(m.index, path) {
                nums.push(format!("屏幕 {}", m.index));
            }
        }
        if nums.is_empty() {
            None
        } else {
            Some(nums.join(" · "))
        }
    }

    fn paint(&mut self) {
        let Some(hwnd_rt) = self.ensure_render_target() else {
            return;
        };
        let rt: ID2D1RenderTarget = hwnd_rt.clone().into();
        let gfx = Rc::clone(&self.gfx);

        let brand_fmt = gfx.text_format(18.0, true, false, false).ok();
        let title_fmt = gfx.text_format(17.0, true, false, false).ok();
        let nav_fmt = gfx.text_format_medium(13.5, false).ok();
        let label_fmt = gfx.text_format_medium(13.0, false).ok();
        let btn_fmt = gfx.text_format_medium(12.5, true).ok();
        let small_fmt = gfx.text_format(11.5, false, true, false).ok();
        let card_fmt = gfx.text_format_medium(12.5, false).ok();
        let card_meta_fmt = gfx.text_format(11.0, false, false, false).ok();
        let plus_fmt = gfx.text_format(30.0, false, true, false).ok();
        let badge_fmt = gfx.text_format(10.5, true, true, false).ok();

        self.hits.clear();
        let w = self.client_w;
        let h = self.client_h;
        let cx0 = SIDEBAR_W_DIP + 24.0;
        let cw = (w - SIDEBAR_W_DIP - 48.0).max(260.0);

        unsafe {
            rt.BeginDraw();
            // Main background (#181C25)
            rt.Clear(Some(&D2D1_COLOR_F {
                r: 24.0 / 255.0,
                g: 28.0 / 255.0,
                b: 37.0 / 255.0,
                a: 1.0,
            }));

            // Left sidebar (#12151C)
            fill_rounded_rect(
                &rt,
                D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: SIDEBAR_W_DIP,
                    bottom: h,
                },
                0.0,
                rgba(18, 21, 28, 1.0),
            );
            fill_rounded_rect(
                &rt,
                D2D_RECT_F {
                    left: SIDEBAR_W_DIP - 1.0,
                    top: 0.0,
                    right: SIDEBAR_W_DIP,
                    bottom: h,
                },
                0.0,
                rgba(255, 255, 255, 0.07),
            );

            // Brand header (HuTao icon + eniu)
            let logo_r = D2D_RECT_F {
                left: 16.0,
                top: 16.0,
                right: 48.0,
                bottom: 48.0,
            };
            if let Some(logo) = &self.logo {
                draw_icon_bitmap(&rt, logo, logo_r, 1.0);
            } else {
                fill_rounded_rect(&rt, logo_r, 8.0, rgba(59, 130, 246, 0.92));
            }
            if let Some(fmt) = &brand_fmt {
                draw_text(
                    &rt,
                    "eniu",
                    fmt,
                    D2D_RECT_F {
                        left: 56.0,
                        top: 18.0,
                        right: SIDEBAR_W_DIP - 12.0,
                        bottom: 46.0,
                    },
                    rgba(244, 247, 255, 0.96),
                );
            }

            // Left sidebar navigation categories
            let tabs = [
                (SettingsTab::Wallpaper, "桌面背景"),
                (SettingsTab::Dock, "Dock 栏"),
                (SettingsTab::Island, "灵动岛"),
                (SettingsTab::Taskbar, "任务栏"),
                (SettingsTab::FileGrid, "文件格"),
                (SettingsTab::System, "系统设置"),
            ];
            for (idx, (tab, name)) in tabs.iter().enumerate() {
                let y = 72.0 + idx as f32 * 44.0;
                let r = D2D_RECT_F {
                    left: 12.0,
                    top: y,
                    right: SIDEBAR_W_DIP - 12.0,
                    bottom: y + 36.0,
                };
                let hit_i = self.hits.len();
                let active = self.tab == *tab;
                let hovered = self.hover_idx == Some(hit_i);
                if active {
                    fill_rounded_rect(&rt, r, 9.0, rgba(59, 130, 246, 0.20));
                    fill_rounded_rect(
                        &rt,
                        D2D_RECT_F {
                            left: r.left + 2.0,
                            top: r.top + 8.0,
                            right: r.left + 5.0,
                            bottom: r.bottom - 8.0,
                        },
                        1.5,
                        rgba(96, 165, 250, 1.0),
                    );
                } else if hovered {
                    fill_rounded_rect(&rt, r, 9.0, rgba(255, 255, 255, 0.06));
                }
                if let Some(fmt) = &nav_fmt {
                    draw_text(
                        &rt,
                        name,
                        fmt,
                        D2D_RECT_F {
                            left: r.left + 16.0,
                            top: r.top,
                            right: r.right - 8.0,
                            bottom: r.bottom,
                        },
                        if active {
                            rgba(255, 255, 255, 0.98)
                        } else {
                            rgba(203, 213, 225, 0.80)
                        },
                    );
                }
                self.hits.push(HitRect {
                    rect: r,
                    target: HitTarget::Tab(*tab),
                });
            }

            // Right content area
            let in_wp_detail =
                self.tab == SettingsTab::Wallpaper && self.wp_detail_path.is_some();

            if in_wp_detail {
                // Exact Lume Wallpaper Detail View: full-area preview + floating glass bar + screen menu
                self.max_scroll = 0.0;
                self.scroll_y = 0.0;
                if let Some(detail_path) = self.wp_detail_path.clone() {
                    self.paint_wallpaper_detail(
                        &rt,
                        &detail_path,
                        D2D_RECT_F {
                            left: SIDEBAR_W_DIP + 16.0,
                            top: 16.0,
                            right: w - 16.0,
                            bottom: h - 16.0,
                        },
                        card_fmt.as_ref(),
                        card_meta_fmt.as_ref(),
                        btn_fmt.as_ref(),
                    );
                }
            } else {
                // Standard page header
                let page_title = match self.tab {
                    SettingsTab::Wallpaper => "我的壁纸",
                    SettingsTab::Dock => "Dock 栏",
                    SettingsTab::Island => "灵动岛",
                    SettingsTab::Taskbar => "任务栏",
                    SettingsTab::FileGrid => "文件格",
                    SettingsTab::System => "系统设置",
                };
                if let Some(fmt) = &title_fmt {
                    draw_text(
                        &rt,
                        page_title,
                        fmt,
                        D2D_RECT_F {
                            left: cx0,
                            top: 18.0,
                            right: cx0 + cw,
                            bottom: 48.0,
                        },
                        rgba(248, 250, 252, 0.96),
                    );
                }

                // Exact Lume Wallpaper Library top filter pills (right-aligned in header)
                if self.tab == SettingsTab::Wallpaper {
                    let filter_opts = [
                        ("全部壁纸", WallpaperKindFilter::All),
                        ("动态壁纸", WallpaperKindFilter::Video),
                        ("静态壁纸", WallpaperKindFilter::Image),
                    ];
                    let pill_w = 84.0;
                    let gap = 6.0;
                    let total_w =
                        pill_w * filter_opts.len() as f32 + gap * (filter_opts.len() - 1) as f32;
                    let mut px = cx0 + cw - total_w;
                    for (lbl, kind) in filter_opts {
                        let pr = D2D_RECT_F {
                            left: px,
                            top: 19.0,
                            right: px + pill_w,
                            bottom: 47.0,
                        };
                        let active = self.wp_filter == kind;
                        let hit_i = self.hits.len();
                        let hovered = self.hover_idx == Some(hit_i);
                        fill_rounded_rect(
                            &rt,
                            pr,
                            8.0,
                            if active {
                                rgba(59, 130, 246, 0.92)
                            } else if hovered {
                                rgba(255, 255, 255, 0.12)
                            } else {
                                rgba(255, 255, 255, 0.06)
                            },
                        );
                        if let Some(fmt) = &small_fmt {
                            draw_text(
                                &rt,
                                lbl,
                                fmt,
                                pr,
                                if active {
                                    rgba(255, 255, 255, 1.0)
                                } else {
                                    rgba(203, 213, 225, 0.90)
                                },
                            );
                        }
                        self.hits.push(HitRect {
                            rect: pr,
                            target: HitTarget::Segment(SegAction::WpKind(kind)),
                        });
                        px += pill_w + gap;
                    }
                }

                // Scrollable content viewport
                let view_top = 58.0;
                let view_bottom = h - 16.0;
                let clip = D2D_RECT_F {
                    left: SIDEBAR_W_DIP + 4.0,
                    top: view_top,
                    right: w - 4.0,
                    bottom: view_bottom,
                };
                rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

                let mut y = view_top + 4.0 - self.scroll_y;
                let start_y = y;

                match self.tab {
                    SettingsTab::Wallpaper => {
                        y = self.paint_wallpaper_library(
                            &rt,
                            cx0,
                            y,
                            cw,
                            view_top,
                            view_bottom,
                            card_fmt.as_ref(),
                            card_meta_fmt.as_ref(),
                            plus_fmt.as_ref(),
                            badge_fmt.as_ref(),
                        );
                    }

                    SettingsTab::Dock => {
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "启用 Dock 栏",
                            self.config.dock.enabled,
                            ToggleId::DockEnabled,
                        );
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "始终置顶",
                            self.config.dock.always_on_top,
                            ToggleId::DockTopmost,
                        );
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "右侧运行快览",
                            self.config.dock.show_running,
                            ToggleId::DockRunning,
                        );
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "展示已安装的后台应用",
                            self.config.dock.show_background_apps,
                            ToggleId::DockBgApps,
                        );
                        y = self.draw_slider_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "图标大小",
                            self.config.dock.icon_scale,
                            MIN_ICON_SCALE,
                            MAX_ICON_SCALE,
                            &format!("{}%", self.config.dock.icon_scale),
                            SliderId::DockScale,
                        );
                        y = self.draw_slider_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "图标间距",
                            self.config.dock.icon_spacing,
                            MIN_ICON_SPACING,
                            MAX_ICON_SPACING,
                            &format!("{} px", self.config.dock.icon_spacing),
                            SliderId::DockSpacing,
                        );
                        y = self.draw_slider_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "距边缘上移",
                            self.config.dock.bottom_offset,
                            MIN_BOTTOM_OFFSET,
                            MAX_BOTTOM_OFFSET,
                            &format!("{} px", self.config.dock.bottom_offset),
                            SliderId::DockOffset,
                        );
                        let mat = self.config.dock.material;
                        y = self.draw_segment_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "背景材质",
                            &[
                                ("毛玻璃", SegAction::DockMaterial(DockMaterial::Frosted), mat == DockMaterial::Frosted),
                                ("亚克力", SegAction::DockMaterial(DockMaterial::Acrylic), mat == DockMaterial::Acrylic),
                                ("全透明", SegAction::DockMaterial(DockMaterial::Transparent), mat == DockMaterial::Transparent),
                            ],
                        );
                        let edge = self.config.dock.edge;
                        y = self.draw_segment_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "Dock 位置",
                            &[
                                ("底部", SegAction::DockEdge(DockEdge::Bottom), edge == DockEdge::Bottom),
                                ("顶部", SegAction::DockEdge(DockEdge::Top), edge == DockEdge::Top),
                                ("左侧", SegAction::DockEdge(DockEdge::Left), edge == DockEdge::Left),
                                ("右侧", SegAction::DockEdge(DockEdge::Right), edge == DockEdge::Right),
                            ],
                        );
                        let align = self.config.dock.position_mode;
                        y = self.draw_segment_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "对齐方式",
                            &[
                                ("居中", SegAction::DockAlign(PositionMode::Center), align == PositionMode::Center),
                                ("靠左/上", SegAction::DockAlign(PositionMode::Left), align == PositionMode::Left),
                                ("靠右/下", SegAction::DockAlign(PositionMode::Right), align == PositionMode::Right),
                            ],
                        );
                        y = self.draw_hotkey_recorder_card(
                            &rt,
                            label_fmt.as_ref(),
                            btn_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "唤出快捷键",
                            self.config.dock.hotkey_enabled,
                            self.hotkey_status.dock_ok,
                            &self.config.dock.summon_hotkey.display_name(),
                            ToggleId::DockHotkeyEnabled,
                            HotkeySlot::Dock,
                        );

                        // Hidden running apps card
                        let hidden_list = self.config.dock.hidden_running.clone();
                        let chip_rows = if hidden_list.is_empty() {
                            0
                        } else {
                            (hidden_list.len() + 3) / 4
                        };
                        let card_h = if chip_rows == 0 {
                            48.0
                        } else {
                            46.0 + chip_rows as f32 * 34.0
                        };
                        let hr = D2D_RECT_F {
                            left: cx0,
                            top: y,
                            right: cx0 + cw,
                            bottom: y + card_h,
                        };
                        draw_card(&rt, hr);
                        if let Some(fmt) = &label_fmt {
                            draw_text(
                                &rt,
                                "不展示的应用",
                                fmt,
                                D2D_RECT_F {
                                    left: cx0 + 16.0,
                                    top: y + 8.0,
                                    right: cx0 + 160.0,
                                    bottom: y + 40.0,
                                },
                                rgba(226, 232, 240, 0.94),
                            );
                        }
                        if hidden_list.is_empty() {
                            if let Some(fmt) = &small_fmt {
                                draw_text(
                                    &rt,
                                    "无",
                                    fmt,
                                    D2D_RECT_F {
                                        left: hr.right - 56.0,
                                        top: y + 8.0,
                                        right: hr.right - 16.0,
                                        bottom: y + 40.0,
                                    },
                                    rgba(148, 163, 184, 0.72),
                                );
                            }
                        } else {
                            let cols = 4usize;
                            let gap = 8.0;
                            let chip_w = (cw - 32.0 - gap * (cols as f32 - 1.0)) / cols as f32;
                            for (idx, exe) in hidden_list.iter().enumerate() {
                                let col = idx % cols;
                                let row = idx / cols;
                                let cr = D2D_RECT_F {
                                    left: cx0 + 16.0 + col as f32 * (chip_w + gap),
                                    top: y + 42.0 + row as f32 * 34.0,
                                    right: cx0 + 16.0 + col as f32 * (chip_w + gap) + chip_w,
                                    bottom: y + 42.0 + row as f32 * 34.0 + 26.0,
                                };
                                let hit_i = self.hits.len();
                                let hovered = self.hover_idx == Some(hit_i);
                                fill_rounded_rect(
                                    &rt,
                                    cr,
                                    7.0,
                                    if hovered {
                                        rgba(239, 68, 68, 0.28)
                                    } else {
                                        rgba(255, 255, 255, 0.08)
                                    },
                                );
                                if let Some(fmt) = &small_fmt {
                                    let label = format!("{}  ×", exe.trim_end_matches(".exe"));
                                    draw_text(&rt, &label, fmt, cr, rgba(241, 245, 249, 0.92));
                                }
                                self.hits.push(HitRect {
                                    rect: cr,
                                    target: HitTarget::UnhideRunning(exe.clone()),
                                });
                            }
                        }
                        y += card_h + 10.0;
                    }

                    SettingsTab::Island => {
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "启用灵动岛消息提醒",
                            self.config.island.enabled,
                            ToggleId::IslandEnabled,
                        );
                        y = self.draw_slider_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "顶部间距",
                            self.config.island.top_offset,
                            MIN_ISLAND_TOP_OFFSET,
                            MAX_ISLAND_TOP_OFFSET,
                            &format!("{} px", self.config.island.top_offset),
                            SliderId::IslandTopOffset,
                        );
                        let st = self.config.island.style;
                        y = self.draw_segment_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "外观样式",
                            &[
                                ("经典纯黑", SegAction::IslandStyle(IslandStyle::Obsidian), st == IslandStyle::Obsidian),
                                ("毛玻璃", SegAction::IslandStyle(IslandStyle::Frosted), st == IslandStyle::Frosted),
                            ],
                        );
                        let _ = self.draw_button(
                            &rt,
                            btn_fmt.as_ref(),
                            cx0,
                            y + 4.0,
                            148.0,
                            36.0,
                            "发送测试消息",
                            true,
                            BtnId::IslandTestNotice,
                        );
                        y += 50.0;
                    }

                    SettingsTab::Taskbar => {
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "启用任务栏美化",
                            self.config.taskbar.enabled,
                            ToggleId::TbEnabled,
                        );
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "任务栏透明",
                            self.config.taskbar.transparent,
                            ToggleId::TbTransparent,
                        );
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "完全隐藏任务栏",
                            self.config.taskbar.fully_hidden,
                            ToggleId::TbHidden,
                        );
                        y = self.draw_hotkey_recorder_card(
                            &rt,
                            label_fmt.as_ref(),
                            btn_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "显隐快捷键",
                            self.config.taskbar.hotkey_enabled,
                            self.hotkey_status.taskbar_ok,
                            &self.config.taskbar.toggle_hotkey.display_name(),
                            ToggleId::TbHotkeyEnabled,
                            HotkeySlot::Taskbar,
                        );
                        let _ = self.draw_button(
                            &rt,
                            btn_fmt.as_ref(),
                            cx0,
                            y + 4.0,
                            148.0,
                            36.0,
                            "立即切换显隐",
                            true,
                            BtnId::TbToggleNow,
                        );
                        y += 50.0;
                    }

                    SettingsTab::FileGrid => {
                        y = self.draw_slider_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "文件图标大小",
                            self.config.file_grid.icon_scale,
                            MIN_ICON_SCALE,
                            MAX_ICON_SCALE,
                            &format!("{}%", self.config.file_grid.icon_scale),
                            SliderId::FileGridScale,
                        );
                        let imp = self.config.file_grid.import_mode;
                        y = self.draw_segment_card(
                            &rt,
                            label_fmt.as_ref(),
                            small_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "导入方式",
                            &[
                                ("复制导入", SegAction::FgImport(FileImportMode::Copy), imp == FileImportMode::Copy),
                                ("移动导入", SegAction::FgImport(FileImportMode::Move), imp == FileImportMode::Move),
                            ],
                        );

                        let dir_r = D2D_RECT_F {
                            left: cx0,
                            top: y,
                            right: cx0 + cw,
                            bottom: y + 52.0,
                        };
                        draw_card(&rt, dir_r);
                        if let Some(fmt) = &label_fmt {
                            draw_text(
                                &rt,
                                "存储目录",
                                fmt,
                                D2D_RECT_F {
                                    left: cx0 + 16.0,
                                    top: y,
                                    right: cx0 + 96.0,
                                    bottom: y + 52.0,
                                },
                                rgba(226, 232, 240, 0.92),
                            );
                        }
                        let dir_str = self
                            .config
                            .resolved_file_grid_dir()
                            .to_string_lossy()
                            .to_string();
                        if let Some(fmt) = &card_meta_fmt {
                            draw_text(
                                &rt,
                                &dir_str,
                                fmt,
                                D2D_RECT_F {
                                    left: cx0 + 100.0,
                                    top: y,
                                    right: dir_r.right - 190.0,
                                    bottom: y + 52.0,
                                },
                                rgba(148, 163, 184, 0.92),
                            );
                        }
                        let _ = self.draw_button(
                            &rt,
                            btn_fmt.as_ref(),
                            dir_r.right - 182.0,
                            y + 11.0,
                            82.0,
                            30.0,
                            "打开目录",
                            false,
                            BtnId::FgOpenDir,
                        );
                        let _ = self.draw_button(
                            &rt,
                            btn_fmt.as_ref(),
                            dir_r.right - 92.0,
                            y + 11.0,
                            80.0,
                            30.0,
                            "更改目录",
                            false,
                            BtnId::FgPickDir,
                        );
                        y += 64.0;

                        let _ = self.draw_button(
                            &rt,
                            btn_fmt.as_ref(),
                            cx0,
                            y,
                            148.0,
                            36.0,
                            "立即打开文件格",
                            true,
                            BtnId::FgOpenNow,
                        );
                        y += 46.0;
                    }

                    SettingsTab::System => {
                        y = self.draw_toggle_card(
                            &rt,
                            label_fmt.as_ref(),
                            cx0,
                            y,
                            cw,
                            "开机自启",
                            self.config.system.auto_start,
                            ToggleId::SystemAutoStart,
                        );
                    }
                }

                let total_h = (y - start_y).max(0.0);
                let view_h = (view_bottom - view_top).max(1.0);
                self.max_scroll = (total_h - view_h + 12.0).max(0.0);
                self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);

                rt.PopAxisAlignedClip();

                if self.max_scroll > 1.0 {
                    let ratio = view_h / (view_h + self.max_scroll);
                    let thumb_h = (view_h * ratio).max(28.0);
                    let thumb_y =
                        view_top + (view_h - thumb_h) * (self.scroll_y / self.max_scroll);
                    fill_rounded_rect(
                        &rt,
                        D2D_RECT_F {
                            left: w - 10.0,
                            top: thumb_y,
                            right: w - 5.0,
                            bottom: thumb_y + thumb_h,
                        },
                        2.5,
                        rgba(148, 163, 184, 0.36),
                    );
                }
            }

            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_wallpaper_library(
        &mut self,
        rt: &ID2D1RenderTarget,
        cx0: f32,
        y: f32,
        cw: f32,
        view_top: f32,
        view_bottom: f32,
        card_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        meta_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        plus_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        badge_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
    ) -> f32 {
        let gap = 14.0;
        let cols = ((cw + gap) / 260.0).floor().clamp(2.0, 5.0) as usize;
        let card_w = (cw - gap * (cols as f32 - 1.0)) / cols as f32;
        let card_h = card_w * 9.0 / 16.0;

        let show_import = self.wp_filter == WallpaperKindFilter::All;
        let items = self.filtered_library();
        let mut slot = 0usize;

        // First tile: exact Lume '+' import card
        if show_import {
            let card_r = D2D_RECT_F {
                left: cx0,
                top: y,
                right: cx0 + card_w,
                bottom: y + card_h,
            };
            let hit_i = self.hits.len();
            let hovered = self.hover_idx == Some(hit_i);
            if card_r.bottom >= view_top - 20.0 && card_r.top <= view_bottom + 20.0 {
                fill_rounded_rect(
                    rt,
                    card_r,
                    12.0,
                    if hovered {
                        rgba(255, 255, 255, 0.09)
                    } else {
                        rgba(255, 255, 255, 0.04)
                    },
                );
                stroke_rounded_rect(
                    rt,
                    card_r,
                    12.0,
                    if hovered {
                        rgba(96, 165, 250, 0.72)
                    } else {
                        rgba(255, 255, 255, 0.16)
                    },
                    1.2,
                );
                if let Some(fmt) = plus_fmt {
                    draw_text(rt, "+", fmt, card_r, rgba(226, 232, 240, 0.90));
                }
            }
            self.hits.push(HitRect {
                rect: card_r,
                target: HitTarget::WallpaperImport,
            });
            slot += 1;
        }

        for path in items {
            let col = slot % cols;
            let row = slot / cols;
            let rx = cx0 + col as f32 * (card_w + gap);
            let ry = y + row as f32 * (card_h + gap);
            let card_r = D2D_RECT_F {
                left: rx,
                top: ry,
                right: rx + card_w,
                bottom: ry + card_h,
            };
            let hit_i = self.hits.len();
            let hovered = self.hover_idx == Some(hit_i);
            let applied_lbl = self.applied_screens_label(&path);
            let missing = !Path::new(&path).exists();

            if card_r.bottom >= view_top - 20.0 && card_r.top <= view_bottom + 20.0 {
                let meta = self.get_meta(&path);
                fill_rounded_rect(rt, card_r, 12.0, rgba(30, 36, 48, 1.0));
                if !missing {
                    if let Some(bmp) = self.get_thumb(&path) {
                        let inner = D2D_RECT_F {
                            left: card_r.left + 1.5,
                            top: card_r.top + 1.5,
                            right: card_r.right - 1.5,
                            bottom: card_r.bottom - 1.5,
                        };
                        draw_icon_bitmap(rt, &bmp, inner, 1.0);
                    }
                }
                // Bottom shade + title + meta (exact Lume card style)
                let shade = D2D_RECT_F {
                    left: card_r.left + 1.5,
                    top: card_r.bottom - 48.0,
                    right: card_r.right - 1.5,
                    bottom: card_r.bottom - 1.5,
                };
                fill_rounded_rect(rt, shade, 10.0, rgba(10, 14, 22, 0.72));
                if let Some(fmt) = card_fmt {
                    draw_text(
                        rt,
                        &meta.name,
                        fmt,
                        D2D_RECT_F {
                            left: shade.left + 10.0,
                            top: shade.top + 4.0,
                            right: shade.right - 10.0,
                            bottom: shade.top + 24.0,
                        },
                        rgba(248, 250, 252, 0.96),
                    );
                }
                if let Some(fmt) = meta_fmt {
                    let kind_txt = if meta.is_video {
                        "视频壁纸"
                    } else {
                        "图片壁纸"
                    };
                    let size_txt = format_bytes(meta.bytes);
                    let meta_line = if size_txt.is_empty() {
                        kind_txt.to_string()
                    } else {
                        format!("{} · {}", kind_txt, size_txt)
                    };
                    draw_text(
                        rt,
                        &meta_line,
                        fmt,
                        D2D_RECT_F {
                            left: shade.left + 10.0,
                            top: shade.top + 24.0,
                            right: shade.right - 10.0,
                            bottom: shade.bottom - 4.0,
                        },
                        rgba(203, 213, 225, 0.78),
                    );
                }

                // Top-left status badge (missing or active screen)
                if missing {
                    let br = D2D_RECT_F {
                        left: card_r.left + 8.0,
                        top: card_r.top + 8.0,
                        right: card_r.left + 76.0,
                        bottom: card_r.top + 28.0,
                    };
                    fill_rounded_rect(rt, br, 6.0, rgba(220, 38, 38, 0.88));
                    if let Some(fmt) = badge_fmt {
                        draw_text(rt, "文件已丢失", fmt, br, rgba(255, 255, 255, 0.98));
                    }
                } else if let Some(lbl) = &applied_lbl {
                    let bw = (lbl.chars().count() as f32 * 10.0 + 18.0).clamp(56.0, 150.0);
                    let br = D2D_RECT_F {
                        left: card_r.left + 8.0,
                        top: card_r.top + 8.0,
                        right: card_r.left + 8.0 + bw,
                        bottom: card_r.top + 28.0,
                    };
                    fill_rounded_rect(rt, br, 6.0, rgba(59, 130, 246, 0.90));
                    if let Some(fmt) = badge_fmt {
                        draw_text(rt, lbl, fmt, br, rgba(255, 255, 255, 0.98));
                    }
                }

                if applied_lbl.is_some() {
                    stroke_rounded_rect(rt, card_r, 12.0, rgba(96, 165, 250, 0.95), 2.0);
                } else if hovered {
                    stroke_rounded_rect(rt, card_r, 12.0, rgba(255, 255, 255, 0.45), 1.4);
                } else {
                    stroke_rounded_rect(rt, card_r, 12.0, rgba(255, 255, 255, 0.10), 1.0);
                }
            }

            self.hits.push(HitRect {
                rect: card_r,
                target: HitTarget::WallpaperCard(path),
            });
            slot += 1;
        }

        let rows = (slot + cols - 1) / cols;
        y + rows as f32 * (card_h + gap) + 8.0
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_wallpaper_detail(
        &mut self,
        rt: &ID2D1RenderTarget,
        path: &str,
        area: D2D_RECT_F,
        title_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        meta_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        btn_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
    ) {
        // Full-area preview backdrop
        fill_rounded_rect(rt, area, 14.0, rgba(16, 20, 28, 1.0));
        if let Some(bmp) = self.get_detail_preview(path) {
            let aw = (area.right - area.left).max(1.0);
            let ah = (area.bottom - area.top).max(1.0);
            let aspect = bmp.width as f32 / bmp.height.max(1) as f32;
            let (dw, dh) = if aw / ah > aspect {
                (ah * aspect, ah)
            } else {
                (aw, aw / aspect)
            };
            let dx = area.left + (aw - dw) * 0.5;
            let dy = area.top + (ah - dh) * 0.5;
            draw_icon_bitmap(
                rt,
                &bmp,
                D2D_RECT_F {
                    left: dx,
                    top: dy,
                    right: dx + dw,
                    bottom: dy + dh,
                },
                1.0,
            );
        }
        stroke_rounded_rect(rt, area, 14.0, rgba(255, 255, 255, 0.09), 1.0);

        // Floating glass capsule control bar at bottom center (exact Lume wallpaper-detail-bar)
        let bar_w = (area.right - area.left - 48.0).clamp(440.0, 740.0);
        let bar_h = 58.0;
        let bar_x = area.left + ((area.right - area.left) - bar_w) * 0.5;
        let bar_y = area.bottom - bar_h - 22.0;
        let bar_r = D2D_RECT_F {
            left: bar_x,
            top: bar_y,
            right: bar_x + bar_w,
            bottom: bar_y + bar_h,
        };
        fill_rounded_rect(rt, bar_r, 16.0, rgba(20, 24, 34, 0.84));
        stroke_rounded_rect(rt, bar_r, 16.0, rgba(255, 255, 255, 0.22), 1.0);

        // Back button
        let back_r = D2D_RECT_F {
            left: bar_r.left + 12.0,
            top: bar_r.top + 11.0,
            right: bar_r.left + 50.0,
            bottom: bar_r.bottom - 11.0,
        };
        let hit_back = self.hits.len();
        fill_rounded_rect(
            rt,
            back_r,
            10.0,
            if self.hover_idx == Some(hit_back) {
                rgba(255, 255, 255, 0.16)
            } else {
                rgba(255, 255, 255, 0.08)
            },
        );
        if let Some(fmt) = btn_fmt {
            draw_text(rt, "←", fmt, back_r, rgba(255, 255, 255, 0.96));
        }
        self.hits.push(HitRect {
            rect: back_r,
            target: HitTarget::WpDetailBack,
        });

        // Remove button & Primary Apply/Unapply button on right
        let applied_any = self.config.wallpaper.is_applied_anywhere(path);
        let apply_w = 104.0;
        let apply_r = D2D_RECT_F {
            left: bar_r.right - 12.0 - apply_w,
            top: bar_r.top + 11.0,
            right: bar_r.right - 12.0,
            bottom: bar_r.bottom - 11.0,
        };
        let del_w = 64.0;
        let del_r = D2D_RECT_F {
            left: apply_r.left - 8.0 - del_w,
            top: bar_r.top + 11.0,
            right: apply_r.left - 8.0,
            bottom: bar_r.bottom - 11.0,
        };

        // Title + metadata in middle
        let meta = self.get_meta(path);
        if let Some(fmt) = title_fmt {
            draw_text(
                rt,
                &meta.name,
                fmt,
                D2D_RECT_F {
                    left: back_r.right + 12.0,
                    top: bar_r.top + 8.0,
                    right: del_r.left - 12.0,
                    bottom: bar_r.top + 30.0,
                },
                rgba(248, 250, 252, 0.98),
            );
        }
        if let Some(fmt) = meta_fmt {
            let mut parts = Vec::new();
            if let Some((dw, dh)) = meta.dims {
                parts.push(format!("{}x{}", dw, dh));
            }
            let sz = format_bytes(meta.bytes);
            if !sz.is_empty() {
                parts.push(sz);
            }
            parts.push(
                if meta.is_video {
                    "视频壁纸"
                } else {
                    "图片壁纸"
                }
                .to_string(),
            );
            draw_text(
                rt,
                &parts.join(" · "),
                fmt,
                D2D_RECT_F {
                    left: back_r.right + 12.0,
                    top: bar_r.top + 30.0,
                    right: del_r.left - 12.0,
                    bottom: bar_r.bottom - 7.0,
                },
                rgba(203, 213, 225, 0.78),
            );
        }

        // Remove button
        let hit_del = self.hits.len();
        fill_rounded_rect(
            rt,
            del_r,
            10.0,
            if self.hover_idx == Some(hit_del) {
                rgba(239, 68, 68, 0.34)
            } else {
                rgba(255, 255, 255, 0.08)
            },
        );
        if let Some(fmt) = btn_fmt {
            draw_text(rt, "移除", fmt, del_r, rgba(248, 250, 252, 0.94));
        }
        self.hits.push(HitRect {
            rect: del_r,
            target: HitTarget::WpDetailRemove,
        });

        // Primary Apply / Unapply button
        let hit_apply = self.hits.len();
        let hover_apply = self.hover_idx == Some(hit_apply);
        let apply_bg = if applied_any {
            if hover_apply {
                rgba(239, 68, 68, 0.85)
            } else {
                rgba(220, 38, 38, 0.70)
            }
        } else if hover_apply {
            rgba(96, 165, 250, 1.0)
        } else {
            rgba(59, 130, 246, 0.95)
        };
        fill_rounded_rect(rt, apply_r, 10.0, apply_bg);
        if let Some(fmt) = btn_fmt {
            draw_text(
                rt,
                if applied_any { "取消应用" } else { "应用" },
                fmt,
                apply_r,
                rgba(255, 255, 255, 0.98),
            );
        }
        self.hits.push(HitRect {
            rect: apply_r,
            target: HitTarget::WpDetailApplyPrimary,
        });

        // Floating glass screen target menu (exact Lume wallpaper-detail-target-menu: 屏幕1 / 屏幕2 / 取消屏幕1)
        if self.wp_target_menu_open {
            let mons = self.monitors.clone();
            let row_h = 34.0;
            let pad = 8.0;
            let menu_w = 136.0;
            let menu_h = pad * 2.0 + mons.len().max(1) as f32 * row_h;
            let menu_r = D2D_RECT_F {
                left: apply_r.right - menu_w,
                top: bar_r.top - 10.0 - menu_h,
                right: apply_r.right,
                bottom: bar_r.top - 10.0,
            };
            fill_rounded_rect(rt, menu_r, 12.0, rgba(20, 24, 34, 0.92));
            stroke_rounded_rect(rt, menu_r, 12.0, rgba(255, 255, 255, 0.24), 1.0);

            for (i, mon) in mons.iter().enumerate() {
                let rr = D2D_RECT_F {
                    left: menu_r.left + pad,
                    top: menu_r.top + pad + i as f32 * row_h,
                    right: menu_r.right - pad,
                    bottom: menu_r.top + pad + (i + 1) as f32 * row_h - 2.0,
                };
                let applied = self.config.wallpaper.is_applied_on_screen(mon.index, path);
                let hit_m = self.hits.len();
                let hov = self.hover_idx == Some(hit_m);
                let bg = if applied {
                    if hov {
                        rgba(239, 68, 68, 0.38)
                    } else {
                        rgba(239, 68, 68, 0.20)
                    }
                } else if hov {
                    rgba(59, 130, 246, 0.34)
                } else {
                    rgba(255, 255, 255, 0.05)
                };
                fill_rounded_rect(rt, rr, 8.0, bg);
                let text = if applied {
                    format!("取消屏幕 {}", mon.index)
                } else {
                    format!("屏幕 {}", mon.index)
                };
                if let Some(fmt) = btn_fmt {
                    draw_text(rt, &text, fmt, rr, rgba(248, 250, 252, 0.96));
                }
                self.hits.push(HitRect {
                    rect: rr,
                    target: if applied {
                        HitTarget::WpTargetStop(mon.index)
                    } else {
                        HitTarget::WpTargetApply(mon.index)
                    },
                });
            }
        }
    }

    fn draw_toggle_card(
        &mut self,
        rt: &ID2D1RenderTarget,
        fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        checked: bool,
        id: ToggleId,
    ) -> f32 {
        let r = D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + 48.0,
        };
        draw_card(rt, r);
        if let Some(f) = fmt {
            draw_text(
                rt,
                label,
                f,
                D2D_RECT_F {
                    left: x + 16.0,
                    top: y,
                    right: r.right - 72.0,
                    bottom: r.bottom,
                },
                rgba(226, 232, 240, 0.94),
            );
        }
        self.draw_toggle(rt, r.right - 58.0, y + 13.0, checked, id);
        y + 56.0
    }

    fn draw_toggle(
        &mut self,
        rt: &ID2D1RenderTarget,
        x: f32,
        y: f32,
        checked: bool,
        id: ToggleId,
    ) {
        let r = D2D_RECT_F {
            left: x,
            top: y,
            right: x + 42.0,
            bottom: y + 22.0,
        };
        let bg = if checked {
            rgba(59, 130, 246, 1.0)
        } else {
            rgba(71, 85, 105, 0.72)
        };
        fill_rounded_rect(rt, r, 11.0, bg);
        let knob_cx = if checked { r.right - 11.0 } else { r.left + 11.0 };
        fill_ellipse(rt, knob_cx, y + 11.0, 8.2, 8.2, rgba(255, 255, 255, 0.98));
        self.hits.push(HitRect {
            rect: r,
            target: HitTarget::Toggle(id),
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_slider_card(
        &mut self,
        rt: &ID2D1RenderTarget,
        label_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        val_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        val: i32,
        min: i32,
        max: i32,
        val_text: &str,
        id: SliderId,
    ) -> f32 {
        let r = D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + 50.0,
        };
        draw_card(rt, r);
        if let Some(f) = label_fmt {
            draw_text(
                rt,
                label,
                f,
                D2D_RECT_F {
                    left: x + 16.0,
                    top: y,
                    right: x + 130.0,
                    bottom: r.bottom,
                },
                rgba(226, 232, 240, 0.94),
            );
        }
        self.draw_inline_slider(
            rt,
            val_fmt,
            x + 140.0,
            y + 13.0,
            w - 222.0,
            val,
            min,
            max,
            val_text,
            id,
        );
        y + 58.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_inline_slider(
        &mut self,
        rt: &ID2D1RenderTarget,
        val_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        x: f32,
        y: f32,
        w: f32,
        val: i32,
        min: i32,
        max: i32,
        val_text: &str,
        id: SliderId,
    ) {
        let track_r = D2D_RECT_F {
            left: x,
            top: y + 9.0,
            right: x + w,
            bottom: y + 15.0,
        };
        let hit_r = D2D_RECT_F {
            left: x - 6.0,
            top: y,
            right: x + w + 6.0,
            bottom: y + 24.0,
        };
        let frac = ((val - min) as f32 / (max - min).max(1) as f32).clamp(0.0, 1.0);
        let fill_x = x + w * frac;

        fill_rounded_rect(rt, track_r, 3.0, rgba(71, 85, 105, 0.72));
        fill_rounded_rect(
            rt,
            D2D_RECT_F {
                left: x,
                top: y + 9.0,
                right: fill_x.max(x + 6.0),
                bottom: y + 15.0,
            },
            3.0,
            rgba(59, 130, 246, 1.0),
        );
        fill_ellipse(rt, fill_x, y + 12.0, 8.5, 8.5, rgba(59, 130, 246, 0.35));
        fill_ellipse(rt, fill_x, y + 12.0, 6.5, 6.5, rgba(255, 255, 255, 0.98));

        if let Some(f) = val_fmt {
            let pill = D2D_RECT_F {
                left: x + w + 14.0,
                top: y + 1.0,
                right: x + w + 68.0,
                bottom: y + 23.0,
            };
            fill_rounded_rect(rt, pill, 6.0, rgba(255, 255, 255, 0.07));
            draw_text(rt, val_text, f, pill, rgba(226, 232, 240, 0.92));
        }

        self.hits.push(HitRect {
            rect: hit_r,
            target: HitTarget::Slider {
                id,
                rect: track_r,
                min,
                max,
            },
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_segment_card(
        &mut self,
        rt: &ID2D1RenderTarget,
        label_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        pill_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        options: &[(&str, SegAction, bool)],
    ) -> f32 {
        let r = D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + 50.0,
        };
        draw_card(rt, r);
        self.draw_segment_row(rt, label_fmt, pill_fmt, x + 16.0, y + 9.0, w - 32.0, label, options);
        y + 58.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_segment_row(
        &mut self,
        rt: &ID2D1RenderTarget,
        label_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        pill_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        options: &[(&str, SegAction, bool)],
    ) {
        if let Some(f) = label_fmt {
            draw_text(
                rt,
                label,
                f,
                D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + 110.0,
                    bottom: y + 32.0,
                },
                rgba(226, 232, 240, 0.94),
            );
        }
        let n = options.len().max(1);
        let pill_w = ((w - 120.0) / n as f32).min(104.0);
        let total_w = pill_w * n as f32 + (n.saturating_sub(1) as f32) * 6.0;
        let mut px = x + w - total_w;
        for &(text, action, active) in options {
            let pr = D2D_RECT_F {
                left: px,
                top: y + 2.0,
                right: px + pill_w,
                bottom: y + 30.0,
            };
            let hit_i = self.hits.len();
            let hovered = self.hover_idx == Some(hit_i);
            fill_rounded_rect(
                rt,
                pr,
                7.0,
                if active {
                    rgba(59, 130, 246, 0.92)
                } else if hovered {
                    rgba(255, 255, 255, 0.12)
                } else {
                    rgba(255, 255, 255, 0.06)
                },
            );
            if let Some(f) = pill_fmt {
                draw_text(
                    rt,
                    text,
                    f,
                    pr,
                    if active {
                        rgba(255, 255, 255, 1.0)
                    } else {
                        rgba(203, 213, 225, 0.90)
                    },
                );
            }
            self.hits.push(HitRect {
                rect: pr,
                target: HitTarget::Segment(action),
            });
            px += pill_w + 6.0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_hotkey_recorder_card(
        &mut self,
        rt: &ID2D1RenderTarget,
        label_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        btn_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        small_fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        enabled: bool,
        registered: bool,
        hotkey_text: &str,
        toggle_id: ToggleId,
        slot: HotkeySlot,
    ) -> f32 {
        let r = D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + 54.0,
        };
        draw_card(rt, r);

        if let Some(f) = label_fmt {
            draw_text(
                rt,
                label,
                f,
                D2D_RECT_F {
                    left: x + 16.0,
                    top: y,
                    right: x + 130.0,
                    bottom: r.bottom,
                },
                rgba(226, 232, 240, 0.94),
            );
        }

        // Enable / Disable toggle switch on far right
        self.draw_toggle(rt, r.right - 58.0, y + 16.0, enabled, toggle_id);

        // Status dot & label next to toggle
        let (dot_col, status_txt) = if !enabled {
            (rgba(148, 163, 184, 0.72), "已关闭")
        } else if registered {
            (rgba(34, 197, 94, 0.95), "已生效")
        } else {
            (rgba(245, 158, 11, 0.95), "待捕获")
        };
        let status_right = r.right - 68.0;
        fill_ellipse(rt, status_right - 56.0, y + 27.0, 4.0, 4.0, dot_col);
        if let Some(f) = small_fmt {
            draw_text(
                rt,
                status_txt,
                f,
                D2D_RECT_F {
                    left: status_right - 50.0,
                    top: y + 12.0,
                    right: status_right,
                    bottom: y + 42.0,
                },
                dot_col,
            );
        }

        // Interactive key-recorder box (centered text)
        let box_w = 210.0f32.min((status_right - 70.0 - (x + 132.0)).max(130.0));
        let box_r = D2D_RECT_F {
            left: status_right - 68.0 - box_w,
            top: y + 11.0,
            right: status_right - 68.0,
            bottom: y + 43.0,
        };
        let recording = self.recording_hotkey == Some(slot);
        let hit_i = self.hits.len();
        let hovered = self.hover_idx == Some(hit_i);
        let bg = if recording {
            rgba(59, 130, 246, 0.28)
        } else if hovered {
            rgba(255, 255, 255, 0.13)
        } else {
            rgba(255, 255, 255, 0.07)
        };
        fill_rounded_rect(rt, box_r, 8.0, bg);
        stroke_rounded_rect(
            rt,
            box_r,
            8.0,
            if recording {
                rgba(96, 165, 250, 1.0)
            } else {
                rgba(255, 255, 255, 0.16)
            },
            if recording { 1.6 } else { 1.0 },
        );
        let display = if recording {
            "请按下组合键..."
        } else {
            hotkey_text
        };
        if let Some(f) = btn_fmt {
            draw_text(
                rt,
                display,
                f,
                box_r,
                if recording {
                    rgba(147, 197, 253, 1.0)
                } else if enabled {
                    rgba(248, 250, 252, 0.96)
                } else {
                    rgba(148, 163, 184, 0.72)
                },
            );
        }
        self.hits.push(HitRect {
            rect: box_r,
            target: HitTarget::HotkeyRecord(slot),
        });

        y + 62.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_button(
        &mut self,
        rt: &ID2D1RenderTarget,
        fmt: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        primary: bool,
        id: BtnId,
    ) -> f32 {
        let r = D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        let hit_i = self.hits.len();
        let hovered = self.hover_idx == Some(hit_i);
        let bg = if primary {
            if hovered {
                rgba(96, 165, 250, 1.0)
            } else {
                rgba(59, 130, 246, 0.95)
            }
        } else if hovered {
            rgba(255, 255, 255, 0.14)
        } else {
            rgba(255, 255, 255, 0.08)
        };
        fill_rounded_rect(rt, r, 8.0, bg);
        if !primary {
            stroke_rounded_rect(rt, r, 8.0, rgba(255, 255, 255, 0.12), 0.9);
        }
        if let Some(f) = fmt {
            draw_text(rt, label, f, r, rgba(255, 255, 255, 0.96));
        }
        self.hits.push(HitRect {
            rect: r,
            target: HitTarget::Button(id),
        });
        x + w
    }

    fn hit_test(&self, dip_x: f32, dip_y: f32) -> Option<usize> {
        // Iterate in reverse so floating overlays (like the wallpaper target screen menu) win over background hits
        for (i, h) in self.hits.iter().enumerate().rev() {
            if dip_x >= h.rect.left
                && dip_x <= h.rect.right
                && dip_y >= h.rect.top
                && dip_y <= h.rect.bottom
            {
                return Some(i);
            }
        }
        None
    }

    fn update_slider_at(
        &mut self,
        id: SliderId,
        rect: D2D_RECT_F,
        min: i32,
        max: i32,
        dip_x: f32,
    ) -> Option<AppConfig> {
        let frac = ((dip_x - rect.left) / (rect.right - rect.left).max(1.0)).clamp(0.0, 1.0);
        let val = (min as f32 + frac * (max - min) as f32).round() as i32;
        let changed = match id {
            SliderId::DockScale => {
                let c = self.config.dock.icon_scale != val;
                self.config.dock.icon_scale = val;
                c
            }
            SliderId::DockSpacing => {
                let c = self.config.dock.icon_spacing != val;
                self.config.dock.icon_spacing = val;
                c
            }
            SliderId::DockOffset => {
                let c = self.config.dock.bottom_offset != val;
                self.config.dock.bottom_offset = val;
                c
            }
            SliderId::FileGridScale => {
                let c = self.config.file_grid.icon_scale != val;
                self.config.file_grid.icon_scale = val;
                c
            }
            SliderId::IslandTopOffset => {
                let c = self.config.island.top_offset != val;
                self.config.island.top_offset = val;
                c
            }
        };
        if changed {
            self.config.sanitize();
            Some(self.config.clone())
        } else {
            None
        }
    }
}

fn draw_card(rt: &ID2D1RenderTarget, rect: D2D_RECT_F) {
    fill_rounded_rect(rt, rect, 11.0, rgba(32, 38, 52, 0.96));
    stroke_rounded_rect(rt, rect, 11.0, rgba(255, 255, 255, 0.07), 1.0);
}

fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{} KB", (bytes / 1024).max(1))
    }
}

fn current_modifier_mask() -> u32 {
    unsafe {
        let down = |vk: i32| (GetKeyState(vk) as u16 & 0x8000) != 0;
        let mut mods = 0u32;
        if down(VK_CONTROL.0 as i32) {
            mods |= MOD_CONTROL;
        }
        if down(VK_MENU.0 as i32) {
            mods |= MOD_ALT;
        }
        if down(VK_SHIFT.0 as i32) {
            mods |= MOD_SHIFT;
        }
        if down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32) {
            mods |= MOD_WIN;
        }
        mods
    }
}

fn extract_hdrop_paths(hdrop: HDROP) -> Vec<String> {
    let mut paths = Vec::new();
    unsafe {
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        for i in 0..count.min(32) {
            let len = DragQueryFileW(hdrop, i, None);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            let s = from_wide_slice(&buf);
            if !s.is_empty() && (is_image_path(&s) || is_video_path(&s)) {
                paths.push(s);
            }
        }
        DragFinish(hdrop);
    }
    paths
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        HOTKEY_RECORDING.store(false, Ordering::Relaxed);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let state_rc = Rc::from_raw(ptr);
        if let Ok(mut st) = state_rc.try_borrow_mut() {
            if let Ok(mut slot) = st.host_hwnd_slot.try_borrow_mut() {
                *slot = None;
            }
            if !st.small_icon.is_invalid() {
                let _ = DestroyIcon(st.small_icon);
                st.small_icon = HICON::default();
            }
            if !st.big_icon.is_invalid() {
                let _ = DestroyIcon(st.big_icon);
                st.big_icon = HICON::default();
            }
            st.thumbs.clear();
            st.detail_preview = None;
            st.rt = None;
        }
        let _ = windows::Win32::System::Memory::SetProcessWorkingSetSizeEx(
            windows::Win32::System::Threading::GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            windows::Win32::System::Memory::SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let state_rc = Rc::from_raw(ptr);
    let cloned = Rc::clone(&state_rc);
    std::mem::forget(state_rc);

    match msg {
        WM_CLOSE => {
            let notify_cb = cloned.try_borrow_mut().ok().and_then(|mut st| {
                st.set_recording(None)
                    .map(|active| (active, Rc::clone(&st.on_action)))
            });
            if let Some((active, cb)) = notify_cb {
                (cb.borrow_mut())(SettingsAction::RecordingStateChanged(active));
            }
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_GETMINMAXINFO => {
            if lparam.0 != 0 {
                let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                let dpi = GetDpiForWindow(hwnd);
                let scale = if dpi >= 72 { dpi as f32 / 96.0 } else { 1.0 };
                mmi.ptMinTrackSize.x = (MIN_W_DIP * scale).round() as i32;
                mmi.ptMinTrackSize.y = (MIN_H_DIP * scale).round() as i32;
            }
            return LRESULT(0);
        }
        WM_NCLBUTTONDBLCLK => {
            if wparam.0 as u32 == HTCAPTION {
                return LRESULT(0);
            }
        }
        WM_SYSCOMMAND => {
            if (wparam.0 as u32 & 0xFFF0) == SC_MAXIMIZE {
                return LRESULT(0);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            if let Ok(mut st) = cloned.try_borrow_mut() {
                st.refresh_dpi_and_size();
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_DISPLAYCHANGE => {
            if let Ok(mut st) = cloned.try_borrow_mut() {
                st.monitors = enumerate_monitors();
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            if let Ok(mut st) = cloned.try_borrow_mut() {
                st.paint();
            }
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u32;
            let outcome = {
                let Ok(mut st) = cloned.try_borrow_mut() else {
                    return LRESULT(0);
                };
                if let Some(slot) = st.recording_hotkey {
                    if vk == VK_ESCAPE.0 as u32 {
                        let rec = st.set_recording(None);
                        Some((None, rec, Rc::clone(&st.on_action)))
                    } else if is_modifier_vk(vk) {
                        Some((None, None, Rc::clone(&st.on_action)))
                    } else {
                        let mods = current_modifier_mask();
                        let spec = HotkeySpec::new(mods, vk);
                        if spec.is_valid() {
                            match slot {
                                HotkeySlot::Dock => {
                                    st.config.dock.summon_hotkey = spec;
                                    st.config.dock.hotkey_enabled = true;
                                }
                                HotkeySlot::Taskbar => {
                                    st.config.taskbar.toggle_hotkey = spec;
                                    st.config.taskbar.hotkey_enabled = true;
                                }
                            }
                            let rec = st.set_recording(None);
                            Some((Some(st.config.clone()), rec, Rc::clone(&st.on_action)))
                        } else {
                            Some((None, None, Rc::clone(&st.on_action)))
                        }
                    }
                } else {
                    None
                }
            };
            if let Some((cfg_opt, rec_opt, cb)) = outcome {
                let _ = InvalidateRect(hwnd, None, false);
                if let Some(active) = rec_opt {
                    (cb.borrow_mut())(SettingsAction::RecordingStateChanged(active));
                }
                if let Some(cfg) = cfg_opt {
                    (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
                }
                return LRESULT(0);
            }
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut c_void);
            let paths = extract_hdrop_paths(hdrop);
            if !paths.is_empty() {
                let pair = {
                    let Ok(mut st) = cloned.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let mut changed = false;
                    for p in paths {
                        if st.config.wallpaper.add_to_library(p) {
                            changed = true;
                        }
                    }
                    if changed {
                        st.tab = SettingsTab::Wallpaper;
                        st.wp_detail_path = None;
                        Some((st.config.clone(), Rc::clone(&st.on_action)))
                    } else {
                        None
                    }
                };
                if let Some((cfg, cb)) = pair {
                    let _ = InvalidateRect(hwnd, None, false);
                    (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            if let Ok(mut st) = cloned.try_borrow_mut() {
                if st.max_scroll > 0.0 {
                    st.scroll_y =
                        (st.scroll_y - (delta as f32 / 120.0) * 56.0).clamp(0.0, st.max_scroll);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let slider_update = {
                let Ok(mut st) = cloned.try_borrow_mut() else {
                    return LRESULT(0);
                };
                let inv = 96.0 / st.dpi;
                let dx = x * inv;
                let dy = y * inv;
                if let Some((id, rect, min, max)) = st.dragging_slider {
                    let cfg = st.update_slider_at(id, rect, min, max, dx);
                    let cb = Rc::clone(&st.on_action);
                    let _ = InvalidateRect(hwnd, None, false);
                    cfg.map(|c| (c, cb))
                } else {
                    let next_hover = st.hit_test(dx, dy);
                    if next_hover != st.hover_idx {
                        st.hover_idx = next_hover;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    None
                }
            };
            if let Some((cfg, cb)) = slider_update {
                (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let action_pair = {
                let Ok(mut st) = cloned.try_borrow_mut() else {
                    return LRESULT(0);
                };
                let inv = 96.0 / st.dpi;
                let dx = x * inv;
                let dy = y * inv;
                let target = st
                    .hit_test(dx, dy)
                    .and_then(|i| st.hits.get(i).map(|h| h.target.clone()));
                if let Some(HitTarget::Slider { id, rect, min, max }) = target {
                    st.dragging_slider = Some((id, rect, min, max));
                    SetCapture(hwnd);
                    let cfg = st.update_slider_at(id, rect, min, max, dx);
                    let cb = Rc::clone(&st.on_action);
                    let _ = InvalidateRect(hwnd, None, false);
                    cfg.map(|c| (c, cb))
                } else {
                    None
                }
            };
            if let Some((cfg, cb)) = action_pair {
                (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let was_slider = {
                let Ok(mut st) = cloned.try_borrow_mut() else {
                    return LRESULT(0);
                };
                st.dragging_slider.take().is_some()
            };
            if was_slider {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }

            let target_and_cb = {
                let Ok(st) = cloned.try_borrow() else {
                    return LRESULT(0);
                };
                let inv = 96.0 / st.dpi;
                let t = st
                    .hit_test(x * inv, y * inv)
                    .and_then(|i| st.hits.get(i).map(|h| h.target.clone()));
                (t, Rc::clone(&st.on_action))
            };

            let (target_opt, cb) = target_and_cb;
            // Clicking outside cancels active hotkey recording or target screen menu
            let Some(target) = target_opt else {
                let rec_changed = {
                    let Ok(mut st) = cloned.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    st.wp_target_menu_open = false;
                    st.set_recording(None)
                };
                let _ = InvalidateRect(hwnd, None, false);
                if let Some(active) = rec_changed {
                    (cb.borrow_mut())(SettingsAction::RecordingStateChanged(active));
                }
                return LRESULT(0);
            };

            // If user clicked anything other than the recording box, stop recording first
            if !matches!(target, HitTarget::HotkeyRecord(_)) {
                let rec_changed = cloned
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut st| st.set_recording(None));
                if let Some(active) = rec_changed {
                    (cb.borrow_mut())(SettingsAction::RecordingStateChanged(active));
                }
            }

            match target {
                HitTarget::Tab(tab) => {
                    if let Ok(mut st) = cloned.try_borrow_mut() {
                        st.tab = tab;
                        st.scroll_y = 0.0;
                        st.hover_idx = None;
                        st.wp_target_menu_open = false;
                        if tab != SettingsTab::Wallpaper {
                            st.wp_detail_path = None;
                            st.detail_preview = None;
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HitTarget::HotkeyRecord(slot) => {
                    let rec_changed = {
                        let Ok(mut st) = cloned.try_borrow_mut() else {
                            return LRESULT(0);
                        };
                        let next = if st.recording_hotkey == Some(slot) {
                            None
                        } else {
                            Some(slot)
                        };
                        st.set_recording(next)
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    if let Some(active) = rec_changed {
                        (cb.borrow_mut())(SettingsAction::RecordingStateChanged(active));
                    }
                }
                HitTarget::Toggle(id) => {
                    let next_cfg = {
                        let Ok(mut st) = cloned.try_borrow_mut() else {
                            return LRESULT(0);
                        };
                        match id {
                            ToggleId::DockEnabled => st.config.dock.enabled = !st.config.dock.enabled,
                            ToggleId::DockTopmost => {
                                st.config.dock.always_on_top = !st.config.dock.always_on_top
                            }
                            ToggleId::DockRunning => {
                                st.config.dock.show_running = !st.config.dock.show_running
                            }
                            ToggleId::DockBgApps => {
                                st.config.dock.show_background_apps =
                                    !st.config.dock.show_background_apps
                            }
                            ToggleId::DockHotkeyEnabled => {
                                st.config.dock.hotkey_enabled = !st.config.dock.hotkey_enabled
                            }
                            ToggleId::IslandEnabled => {
                                st.config.island.enabled = !st.config.island.enabled
                            }
                            ToggleId::TbEnabled => {
                                st.config.taskbar.enabled = !st.config.taskbar.enabled
                            }
                            ToggleId::TbTransparent => {
                                st.config.taskbar.transparent = !st.config.taskbar.transparent
                            }
                            ToggleId::TbHidden => {
                                st.config.taskbar.fully_hidden = !st.config.taskbar.fully_hidden
                            }
                            ToggleId::TbHotkeyEnabled => {
                                st.config.taskbar.hotkey_enabled =
                                    !st.config.taskbar.hotkey_enabled
                            }
                            ToggleId::SystemAutoStart => {
                                st.config.system.auto_start = !st.config.system.auto_start
                            }
                        }
                        st.config.clone()
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    (cb.borrow_mut())(SettingsAction::ConfigChanged(next_cfg));
                }
                HitTarget::Segment(seg) => {
                    let next_cfg = {
                        let Ok(mut st) = cloned.try_borrow_mut() else {
                            return LRESULT(0);
                        };
                        match seg {
                            SegAction::WpKind(k) => {
                                st.wp_filter = k;
                                st.scroll_y = 0.0;
                                None
                            }
                            SegAction::DockMaterial(m) => {
                                st.config.dock.material = m;
                                Some(st.config.clone())
                            }
                            SegAction::DockEdge(e) => {
                                st.config.dock.edge = e;
                                Some(st.config.clone())
                            }
                            SegAction::DockAlign(a) => {
                                st.config.dock.position_mode = a;
                                Some(st.config.clone())
                            }
                            SegAction::IslandStyle(s) => {
                                st.config.island.style = s;
                                Some(st.config.clone())
                            }
                            SegAction::FgImport(mode) => {
                                st.config.file_grid.import_mode = mode;
                                Some(st.config.clone())
                            }
                        }
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    if let Some(cfg) = next_cfg {
                        (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
                    }
                }
                HitTarget::WallpaperImport => {
                    let chosen = pick_wallpaper_files(hwnd);
                    if !chosen.is_empty() {
                        let next_cfg = {
                            let Ok(mut st) = cloned.try_borrow_mut() else {
                                return LRESULT(0);
                            };
                            let mut changed = false;
                            for p in chosen {
                                if st.config.wallpaper.add_to_library(p) {
                                    changed = true;
                                }
                            }
                            if changed {
                                Some(st.config.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(cfg) = next_cfg {
                            let _ = InvalidateRect(hwnd, None, false);
                            (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
                        }
                    }
                }
                HitTarget::WallpaperCard(path) => {
                    if let Ok(mut st) = cloned.try_borrow_mut() {
                        st.monitors = enumerate_monitors();
                        st.wp_detail_path = Some(path);
                        st.wp_target_menu_open = false;
                        st.hover_idx = None;
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HitTarget::WpDetailBack => {
                    if let Ok(mut st) = cloned.try_borrow_mut() {
                        st.wp_detail_path = None;
                        st.wp_target_menu_open = false;
                        st.detail_preview = None;
                        st.hover_idx = None;
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HitTarget::WpDetailRemove => {
                    let next_cfg = {
                        let Ok(mut st) = cloned.try_borrow_mut() else {
                            return LRESULT(0);
                        };
                        if let Some(path) = st.wp_detail_path.take() {
                            st.config.wallpaper.remove_from_library(&path);
                            st.wp_target_menu_open = false;
                            st.detail_preview = None;
                            st.prune_caches();
                            Some(st.config.clone())
                        } else {
                            None
                        }
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    if let Some(cfg) = next_cfg {
                        (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
                    }
                }
                HitTarget::WpDetailApplyPrimary => {
                    let next_cfg = {
                        let Ok(mut st) = cloned.try_borrow_mut() else {
                            return LRESULT(0);
                        };
                        st.monitors = enumerate_monitors();
                        if let Some(path) = st.wp_detail_path.clone() {
                            let single_applied = st.monitors.len() == 1
                                && st
                                    .config
                                    .wallpaper
                                    .is_applied_on_screen(st.monitors[0].index, &path);
                            if single_applied {
                                let idx = st.monitors[0].index;
                                st.config.wallpaper.stop_screen(idx);
                                st.wp_target_menu_open = false;
                                Some(st.config.clone())
                            } else {
                                st.wp_target_menu_open = !st.wp_target_menu_open;
                                None
                            }
                        } else {
                            None
                        }
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    if let Some(cfg) = next_cfg {
                        (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
                    }
                }
                HitTarget::WpTargetApply(screen_idx) => {
                    let next_cfg = {
                        let Ok(mut st) = cloned.try_borrow_mut() else {
                            return LRESULT(0);
                        };
                        if let Some(path) = st.wp_detail_path.clone() {
                            st.config.wallpaper.apply_to_screen(screen_idx, path);
                            st.wp_target_menu_open = false;
                            Some(st.config.clone())
                        } else {
                            None
                        }
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    if let Some(cfg) = next_cfg {
                        (cb.borrow_mut())(SettingsAction::ConfigChanged(cfg));
                    }
                }
                HitTarget::WpTargetStop(screen_idx) => {
                    let next_cfg = {
                        let Ok(mut st) = cloned.try_borrow_mut() else {
                            return LRESULT(0);
                        };
                        st.config.wallpaper.stop_screen(screen_idx);
                        st.wp_target_menu_open = false;
                        st.config.clone()
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    (cb.borrow_mut())(SettingsAction::ConfigChanged(next_cfg));
                }
                HitTarget::UnhideRunning(exe) => {
                    let next_cfg = {
                        let Ok(mut st) = cloned.try_borrow_mut() else {
                            return LRESULT(0);
                        };
                        st.config
                            .dock
                            .hidden_running
                            .retain(|item| !item.eq_ignore_ascii_case(&exe));
                        st.config.clone()
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    (cb.borrow_mut())(SettingsAction::ConfigChanged(next_cfg));
                }
                HitTarget::Button(btn) => match btn {
                    BtnId::TbToggleNow => (cb.borrow_mut())(SettingsAction::ToggleTaskbarNow),
                    BtnId::FgOpenDir => {
                        let dir = cloned.borrow().config.resolved_file_grid_dir();
                        let _ = fs::create_dir_all(&dir);
                        if let Some(s) = dir.to_str() {
                            open_path(s);
                        }
                    }
                    BtnId::FgPickDir => {
                        if let Some(chosen) = pick_single_folder(hwnd, "选择文件格存储目录") {
                            let next_cfg = {
                                let Ok(mut st) = cloned.try_borrow_mut() else {
                                    return LRESULT(0);
                                };
                                st.config.file_grid.storage_dir = Some(chosen);
                                st.config.clone()
                            };
                            let _ = InvalidateRect(hwnd, None, false);
                            (cb.borrow_mut())(SettingsAction::ConfigChanged(next_cfg));
                        }
                    }
                    BtnId::FgOpenNow => (cb.borrow_mut())(SettingsAction::OpenFileGridNow),
                    BtnId::IslandTestNotice => {
                        (cb.borrow_mut())(SettingsAction::SendTestIslandMessage)
                    }
                },
                HitTarget::Slider { .. } => {}
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}
