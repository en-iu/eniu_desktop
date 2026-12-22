use crate::config::{DockMaterial, IslandConfig, IslandStyle};
use crate::shell::{to_wide, IconCache};
use crate::surface::{
    draw_glass_panel, draw_icon_bitmap, draw_text, fill_ellipse, fill_rounded_rect, rgba,
    stroke_rounded_rect, GraphicsEngine, LayeredSurface,
};
use crate::wallpaper::enumerate_monitors;
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
#[cfg(test)]
use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, KillTimer, LoadCursorW,
    RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CREATESTRUCTW,
    GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const ISLAND_CLASS: &str = "EniuDynamicIslandWindow";
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_ANIM: usize = 0x7101;
const TIMER_COLLAPSE: usize = 0x7102;
const TIMER_CLOCK: usize = 0x7103;

pub const IDLE_W_DIP: f32 = 88.0;
pub const IDLE_H_DIP: f32 = 32.0;
const COMPACT_W_DIP: f32 = 286.0;
const COMPACT_H_DIP: f32 = 40.0;
const EXPANDED_W_DIP: f32 = 456.0;
const TAB_BAR_H_DIP: f32 = 48.0;
const ROW_H_DIP: f32 = 54.0;
const ROW_GAP_DIP: f32 = 6.0;
const PAD_DIP: f32 = 12.0;
const SHADOW_PAD_DIP: f32 = 12.0;
const MAX_MESSAGES: usize = 50;

#[derive(Clone, Debug)]
pub struct IslandMessage {
    pub id: u64,
    pub app_key: String,
    pub exe_path: String,
    pub app_name: String,
    pub summary: String,
    pub time_str: String,
    pub hint_hwnd: isize,
}

pub enum IslandAction {
    OpenMessage { exe_path: String, hint_hwnd: isize },
    IgnoreApp { app_key: String, exe_path: String },
    ClearAll,
}

#[derive(Clone, Copy)]
struct AxisSpring {
    x: f32,
    v: f32,
}

impl AxisSpring {
    fn new(v: f32) -> Self {
        Self { x: v, v: 0.0 }
    }

    fn snap(&mut self, val: f32) {
        self.x = val;
        self.v = 0.0;
    }

    /// Lume-style damped spring (subtle ~5% organic overshoot).
    fn step(&mut self, target: f32, dt: f32) -> bool {
        let dt = dt.clamp(0.001, 0.04);
        let stiffness = 260.0f32;
        let damping = 24.5f32;
        let a = -stiffness * (self.x - target) - damping * self.v;
        self.v += a * dt;
        self.x += self.v * dt;
        if (self.x - target).abs() < 0.25 && self.v.abs() < 0.5 {
            self.x = target;
            self.v = 0.0;
            false
        } else {
            true
        }
    }
}

#[derive(Clone)]
enum HitTarget {
    ExpandToggle,
    Tab(Option<String>),
    ClearAll,
    IgnoreApp { app_key: String, exe_path: String },
    MessageRow(u64),
}

struct HitRect {
    rect: D2D_RECT_F,
    target: HitTarget,
}

#[derive(Clone)]
struct AppTab {
    key: Option<String>,
    exe_path: String,
    label: String,
    count: usize,
}

pub struct IslandWindow {
    hwnd: HWND,
    state: Rc<RefCell<IslandState>>,
}

struct IslandState {
    hwnd: HWND,
    config: IslandConfig,
    messages: Vec<IslandMessage>,
    next_id: u64,
    selected_app_key: Option<String>,
    expanded: bool,
    tracking_mouse: bool,
    animating: bool,
    last_tick: Instant,
    scroll_y: f32,
    max_scroll: f32,
    hover_idx: Option<usize>,
    hits: Vec<HitRect>,
    spring_w: AxisSpring,
    spring_h: AxisSpring,
    last_clock_str: String,
    dpi: f32,
    win_origin: POINT,
    surface: LayeredSurface,
    gfx: Rc<GraphicsEngine>,
    icons: Rc<RefCell<IconCache>>,
    on_action: Rc<RefCell<dyn FnMut(IslandAction)>>,
}

pub fn local_hh_mm() -> String {
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}", st.wHour, st.wMinute)
}

impl IslandWindow {
    pub fn new(
        config: IslandConfig,
        gfx: Rc<GraphicsEngine>,
        icons: Rc<RefCell<IconCache>>,
        on_action: Rc<RefCell<dyn FnMut(IslandAction)>>,
    ) -> windows::core::Result<Self> {
        let enabled = config.enabled;
        let state = Rc::new(RefCell::new(IslandState {
            hwnd: HWND::default(),
            config,
            messages: Vec::new(),
            next_id: 1,
            selected_app_key: None,
            expanded: false,
            tracking_mouse: false,
            animating: false,
            last_tick: Instant::now(),
            scroll_y: 0.0,
            max_scroll: 0.0,
            hover_idx: None,
            hits: Vec::new(),
            spring_w: AxisSpring::new(IDLE_W_DIP),
            spring_h: AxisSpring::new(if enabled { IDLE_H_DIP } else { 0.0 }),
            last_clock_str: local_hh_mm(),
            dpi: 96.0,
            win_origin: POINT { x: 0, y: 0 },
            surface: LayeredSurface::new(),
            gfx,
            icons,
            on_action,
        }));

        let cls = to_wide(ISLAND_CLASS);
        let hinst = unsafe { GetModuleHandleW(None)? };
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

        let ptr = Rc::into_raw(Rc::clone(&state)) as *const c_void;
        let title = to_wide("eniu 灵动岛");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                HWND::default(),
                None,
                hinst,
                Some(ptr),
            )?
        };
        {
            let mut st = state.borrow_mut();
            st.hwnd = hwnd;
            if st.config.enabled {
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_CLOCK, 1000, None);
                }
                st.paint_current();
            }
        }

        Ok(Self { hwnd, state })
    }

    #[cfg(test)]
    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    #[cfg(test)]
    pub fn message_count(&self) -> usize {
        self.state.borrow().messages.len()
    }

    pub fn is_animating(&self) -> bool {
        self.state
            .try_borrow()
            .map(|st| st.animating)
            .unwrap_or(false)
    }

    pub fn reposition(&self) {
        let mut st = self.state.borrow_mut();
        if st.config.enabled {
            st.last_clock_str = local_hh_mm();
            st.paint_current();
        }
    }

    pub fn set_config(&self, config: IslandConfig) {
        let mut st = self.state.borrow_mut();
        let was_enabled = st.config.enabled;
        st.config = config;
        if !st.config.enabled {
            st.expanded = false;
            st.stop_anim();
            st.spring_h.snap(0.0);
            unsafe {
                let _ = KillTimer(st.hwnd, TIMER_COLLAPSE);
                let _ = KillTimer(st.hwnd, TIMER_CLOCK);
                let _ = ShowWindow(st.hwnd, SW_HIDE);
            }
            return;
        }
        unsafe {
            let _ = SetTimer(st.hwnd, TIMER_CLOCK, 1000, None);
        }
        st.last_clock_str = local_hh_mm();
        if !was_enabled && st.spring_h.x <= 2.0 {
            st.spring_w.snap(IDLE_W_DIP * 0.85);
            st.spring_h.snap(6.0);
        }
        st.show_topmost();
        st.start_anim();
        st.paint_current();
    }

    pub fn push_message(
        &self,
        app_key: String,
        exe_path: String,
        app_name: String,
        summary: String,
        hint_hwnd: isize,
    ) {
        let mut st = self.state.borrow_mut();
        if !st.config.enabled {
            return;
        }
        let was_empty = st.messages.is_empty();
        let id = st.next_id;
        st.next_id = st.next_id.wrapping_add(1).max(1);
        st.messages.insert(
            0,
            IslandMessage {
                id,
                app_key,
                exe_path,
                app_name,
                summary,
                time_str: local_hh_mm(),
                hint_hwnd,
            },
        );
        if st.messages.len() > MAX_MESSAGES {
            st.messages.truncate(MAX_MESSAGES);
        }
        if was_empty {
            // Smoothly expand from current idle clock pill into the message alert pill
            st.spring_w.v += 160.0;
        } else {
            // Subtle celebratory spring pulse when a new message lands
            st.spring_w.v += 180.0;
        }
        st.ensure_valid_tab();
        st.show_topmost();
        st.start_anim();
        st.paint_current();
    }

    /// Automatically removes all pending Dynamic Island messages for `app_key`
    /// (called when the user opens or switches focus to that application, or ignores it).
    pub fn clear_app(&self, app_key: &str) {
        if app_key.is_empty() {
            return;
        }
        let mut st = self.state.borrow_mut();
        let before = st.messages.len();
        st.messages
            .retain(|m| !m.app_key.eq_ignore_ascii_case(app_key));
        if st.messages.len() == before {
            return;
        }
        st.ensure_valid_tab();
        if st.messages.is_empty() {
            st.expanded = false;
            st.scroll_y = 0.0;
            unsafe {
                let _ = KillTimer(st.hwnd, TIMER_COLLAPSE);
            }
        }
        st.start_anim();
        st.paint_current();
    }

    /// Removes all pending Dynamic Island messages at once and smoothly collapses back to the idle clock pill.
    pub fn clear_all(&self) {
        let mut st = self.state.borrow_mut();
        if st.messages.is_empty() {
            return;
        }
        st.messages.clear();
        st.selected_app_key = None;
        st.expanded = false;
        st.scroll_y = 0.0;
        st.hover_idx = None;
        unsafe {
            let _ = KillTimer(st.hwnd, TIMER_COLLAPSE);
        }
        st.start_anim();
        st.paint_current();
    }
}

impl Drop for IslandWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_ANIM);
            let _ = KillTimer(self.hwnd, TIMER_COLLAPSE);
            let _ = KillTimer(self.hwnd, TIMER_CLOCK);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl IslandState {
    fn start_anim(&mut self) {
        if !self.animating {
            self.animating = true;
            self.last_tick = Instant::now();
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_ANIM, 16, None);
            }
        }
    }

    fn stop_anim(&mut self) {
        if self.animating {
            self.animating = false;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_ANIM);
            }
        }
    }

    fn show_topmost(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            );
        }
    }

    fn ensure_valid_tab(&mut self) {
        if let Some(sel) = &self.selected_app_key {
            let still_exists = self
                .messages
                .iter()
                .any(|m| m.app_key.eq_ignore_ascii_case(sel));
            if !still_exists {
                self.selected_app_key = None;
                self.scroll_y = 0.0;
            }
        }
    }

    fn compute_tabs(&self) -> Vec<AppTab> {
        let mut tabs = Vec::new();
        tabs.push(AppTab {
            key: None,
            exe_path: String::new(),
            label: "全部".to_string(),
            count: self.messages.len(),
        });
        let mut seen: Vec<usize> = Vec::new();
        for msg in &self.messages {
            if let Some(pos) = tabs
                .iter()
                .skip(1)
                .position(|t| t.key.as_deref() == Some(msg.app_key.as_str()))
            {
                tabs[pos + 1].count += 1;
            } else {
                seen.push(tabs.len());
                tabs.push(AppTab {
                    key: Some(msg.app_key.clone()),
                    exe_path: msg.exe_path.clone(),
                    label: msg.app_name.clone(),
                    count: 1,
                });
            }
        }
        tabs
    }

    fn visible_messages(&self) -> Vec<IslandMessage> {
        match &self.selected_app_key {
            None => self.messages.clone(),
            Some(k) => self
                .messages
                .iter()
                .filter(|m| m.app_key.eq_ignore_ascii_case(k))
                .cloned()
                .collect(),
        }
    }

    fn target_size(&self) -> (f32, f32) {
        if !self.config.enabled {
            return (IDLE_W_DIP, 0.0);
        }
        if self.messages.is_empty() {
            return (IDLE_W_DIP, IDLE_H_DIP);
        }
        if !self.expanded {
            return (COMPACT_W_DIP, COMPACT_H_DIP);
        }
        let vis_count = self.visible_messages().len().clamp(1, 4);
        let list_h = vis_count as f32 * ROW_H_DIP + (vis_count.saturating_sub(1) as f32) * ROW_GAP_DIP;
        let total_h = TAB_BAR_H_DIP + list_h + PAD_DIP + 10.0;
        (EXPANDED_W_DIP, total_h)
    }

    fn step_animation(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        let (tw, th) = self.target_size();
        let mw = self.spring_w.step(tw, dt);
        let mh = self.spring_h.step(th, dt);

        if th <= 0.1 && self.spring_h.x <= 2.0 {
            self.spring_h.snap(0.0);
            self.stop_anim();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return;
        }

        self.paint_current();
        if !mw && !mh {
            self.stop_anim();
        }
    }

    fn paint_current(&mut self) {
        if !self.config.enabled {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return;
        }

        let monitors = enumerate_monitors();
        let bounds = if let Some(m) = monitors
            .iter()
            .find(|m| m.index == self.config.screen_index)
            .or_else(|| monitors.first())
        {
            m.bounds
        } else {
            let mon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
                mi.rcMonitor
            } else {
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                }
            }
        };

        let raw_dpi = unsafe { GetDpiForWindow(self.hwnd) };
        self.dpi = if raw_dpi >= 72 { raw_dpi as f32 } else { 96.0 };
        let scale = self.dpi / 96.0;

        let pill_w = self.spring_w.x.max(IDLE_W_DIP * 0.75);
        let pill_h = self.spring_h.x.max(12.0);
        let win_w_dip = pill_w + SHADOW_PAD_DIP * 2.0;
        let win_h_dip = pill_h + SHADOW_PAD_DIP * 2.0;
        let px_w = (win_w_dip * scale).round().max(1.0) as u32;
        let px_h = (win_h_dip * scale).round().max(1.0) as u32;

        let screen_w = (bounds.right - bounds.left).max(1);
        let shadow_px = (SHADOW_PAD_DIP * scale).round() as i32;
        let pill_px_w = (pill_w * scale).round() as i32;
        let pill_px_h = (pill_h * scale).round() as i32;

        if self.config.custom_position {
            // Pin idle capsule to exact (pos_x, pos_y) on selected screen; when expanding,
            // expand around the idle capsule's horizontal center and clamp inside monitor bounds.
            let idle_px_w = (IDLE_W_DIP * scale).round() as i32;
            let anchor_cx = bounds.left + self.config.pos_x + idle_px_w / 2;
            let min_left = bounds.left;
            let max_left = (bounds.right - pill_px_w).max(bounds.left);
            let pill_left = (anchor_cx - pill_px_w / 2).clamp(min_left, max_left);
            let min_top = bounds.top;
            let max_top = (bounds.bottom - pill_px_h).max(bounds.top);
            let pill_top = (bounds.top + self.config.pos_y).clamp(min_top, max_top);
            self.win_origin = POINT {
                x: pill_left - shadow_px,
                y: pill_top - shadow_px,
            };
        } else {
            let top_off_px = (self.config.top_offset as f32 * scale).round() as i32;
            self.win_origin = POINT {
                x: bounds.left + (screen_w - px_w as i32) / 2,
                y: bounds.top + top_off_px - shadow_px,
            };
        }

        let gfx = Rc::clone(&self.gfx);
        let Ok(rt) = self.surface.ensure_size(&gfx, px_w, px_h, self.dpi) else {
            return;
        };
        let rt = rt.clone();

        let title_fmt = gfx.text_format(12.5, true, false, false).ok();
        let sub_fmt = gfx.text_format(11.5, false, false, false).ok();
        let tab_fmt = gfx.text_format_medium(11.5, true).ok();
        let badge_fmt = gfx.text_format(11.0, true, true, false).ok();
        let time_fmt = gfx.text_format(10.5, false, true, false).ok();
        let clock_fmt = gfx.text_format(15.0, true, true, false).ok();

        self.hits.clear();

        let pill_r = D2D_RECT_F {
            left: SHADOW_PAD_DIP,
            top: SHADOW_PAD_DIP,
            right: SHADOW_PAD_DIP + pill_w,
            bottom: SHADOW_PAD_DIP + pill_h,
        };
        let radius = if self.expanded {
            (pill_h * 0.45).min(24.0)
        } else {
            (pill_h * 0.5).min(22.0)
        };

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            // Lume-style Obsidian pill, Frosted glass pill, or Pure Transparent pill
            let is_transparent = self.config.style == IslandStyle::Transparent;
            match self.config.style {
                IslandStyle::Obsidian => {
                    fill_rounded_rect(
                        &rt,
                        D2D_RECT_F {
                            left: pill_r.left - 1.5,
                            top: pill_r.top + 3.0,
                            right: pill_r.right + 1.5,
                            bottom: pill_r.bottom + 6.5,
                        },
                        radius + 2.0,
                        rgba(0, 0, 0, 0.34),
                    );
                    fill_rounded_rect(&rt, pill_r, radius, rgba(8, 10, 15, 0.96));
                    stroke_rounded_rect(
                        &rt,
                        D2D_RECT_F {
                            left: pill_r.left + 0.6,
                            top: pill_r.top + 0.6,
                            right: pill_r.right - 0.6,
                            bottom: pill_r.bottom - 0.6,
                        },
                        radius,
                        rgba(255, 255, 255, 0.16),
                        1.0,
                    );
                }
                IslandStyle::Frosted => {
                    draw_glass_panel(&rt, pill_r, radius, DockMaterial::Frosted);
                }
                IslandStyle::Transparent => {
                    draw_glass_panel(&rt, pill_r, radius, DockMaterial::Transparent);
                }
            }

            if self.messages.is_empty() {
                // Always-on compact idle clock pill (just slightly wider than HH:mm)
                if pill_h >= 20.0 {
                    if let Some(fmt) = &clock_fmt {
                        if is_transparent {
                            // Crisp soft drop shadow so time remains legible on bright wallpapers
                            draw_text(
                                &rt,
                                &self.last_clock_str,
                                fmt,
                                D2D_RECT_F {
                                    left: pill_r.left,
                                    top: pill_r.top + 1.2,
                                    right: pill_r.right,
                                    bottom: pill_r.bottom + 1.2,
                                },
                                rgba(0, 0, 0, 0.58),
                            );
                        }
                        draw_text(
                            &rt,
                            &self.last_clock_str,
                            fmt,
                            pill_r,
                            rgba(248, 250, 252, 0.96),
                        );
                    }
                }
            } else if pill_h >= 24.0 {
                let show_expanded = self.expanded && pill_h >= TAB_BAR_H_DIP + 36.0;
                if !show_expanded {
                    // Compact Alert Capsule
                    let latest = &self.messages[0];
                    let icon_r = D2D_RECT_F {
                        left: pill_r.left + 10.0,
                        top: pill_r.top + (pill_h - 24.0) * 0.5,
                        right: pill_r.left + 34.0,
                        bottom: pill_r.top + (pill_h + 24.0) * 0.5,
                    };
                    let mut icon_cache = self.icons.borrow_mut();
                    if let Some(bmp) = icon_cache.get(&latest.exe_path) {
                        draw_icon_bitmap(&rt, &bmp, icon_r, 1.0);
                    } else {
                        fill_rounded_rect(&rt, icon_r, 6.0, rgba(59, 130, 246, 0.85));
                    }
                    drop(icon_cache);

                    // Pulsing green status dot + unread count pill on right
                    let total = self.messages.len();
                    let count_txt = if total > 99 {
                        "99+".to_string()
                    } else {
                        format!("{} 条", total)
                    };
                    let badge_w = 46.0;
                    let badge_r = D2D_RECT_F {
                        left: pill_r.right - 10.0 - badge_w,
                        top: pill_r.top + (pill_h - 22.0) * 0.5,
                        right: pill_r.right - 10.0,
                        bottom: pill_r.top + (pill_h + 22.0) * 0.5,
                    };
                    fill_rounded_rect(
                        &rt,
                        badge_r,
                        11.0,
                        if is_transparent {
                            rgba(16, 185, 129, 0.36)
                        } else {
                            rgba(48, 209, 88, 0.22)
                        },
                    );
                    if let Some(fmt) = &badge_fmt {
                        draw_text(&rt, &count_txt, fmt, badge_r, rgba(48, 209, 88, 1.0));
                    }

                    // Middle single-line summary
                    let line = format!("{} · {}", latest.app_name, latest.summary);
                    if let Some(fmt) = &title_fmt {
                        let txt_r = D2D_RECT_F {
                            left: icon_r.right + 10.0,
                            top: pill_r.top,
                            right: badge_r.left - 8.0,
                            bottom: pill_r.bottom,
                        };
                        if is_transparent {
                            draw_text(
                                &rt,
                                &line,
                                fmt,
                                D2D_RECT_F {
                                    left: txt_r.left,
                                    top: txt_r.top + 1.0,
                                    right: txt_r.right,
                                    bottom: txt_r.bottom + 1.0,
                                },
                                rgba(0, 0, 0, 0.62),
                            );
                        }
                        draw_text(&rt, &line, fmt, txt_r, rgba(248, 250, 252, 0.96));
                    }

                    self.hits.push(HitRect {
                        rect: pill_r,
                        target: HitTarget::ExpandToggle,
                    });
                } else {
                    // Expanded Tabbed Message Center
                    let tabs = self.compute_tabs();
                    let tab_y = pill_r.top + 10.0;
                    let tab_h = 28.0;
                    let clear_w = 68.0;
                    let clear_r = D2D_RECT_F {
                        left: pill_r.right - PAD_DIP - clear_w,
                        top: tab_y,
                        right: pill_r.right - PAD_DIP,
                        bottom: tab_y + tab_h,
                    };
                    let mut tx = pill_r.left + PAD_DIP;
                    let tab_max_x = clear_r.left - 8.0;

                    let mut icon_cache = self.icons.borrow_mut();
                    for tab in &tabs {
                        let active = self.selected_app_key == tab.key;
                        let label = format!("{} {}", tab.label, tab.count);
                        let has_icon = !tab.exe_path.is_empty();
                        let text_w = (label.chars().count() as f32 * 9.5).clamp(44.0, 96.0);
                        let tw = text_w + if has_icon { 30.0 } else { 18.0 };
                        if tx + tw > tab_max_x && tx > pill_r.left + PAD_DIP + 60.0 {
                            break;
                        }
                        let tr = D2D_RECT_F {
                            left: tx,
                            top: tab_y,
                            right: (tx + tw).min(tab_max_x),
                            bottom: tab_y + tab_h,
                        };
                        let hit_i = self.hits.len();
                        let hovered = self.hover_idx == Some(hit_i);
                        fill_rounded_rect(
                            &rt,
                            tr,
                            9.0,
                            if active {
                                rgba(59, 130, 246, 0.92)
                            } else if hovered {
                                if is_transparent {
                                    rgba(15, 23, 42, 0.44)
                                } else {
                                    rgba(255, 255, 255, 0.14)
                                }
                            } else if is_transparent {
                                rgba(15, 23, 42, 0.30)
                            } else {
                                rgba(255, 255, 255, 0.07)
                            },
                        );
                        let mut text_left = tr.left + 6.0;
                        if has_icon {
                            let ir = D2D_RECT_F {
                                left: tr.left + 7.0,
                                top: tr.top + 6.0,
                                right: tr.left + 23.0,
                                bottom: tr.top + 22.0,
                            };
                            if let Some(bmp) = icon_cache.get(&tab.exe_path) {
                                draw_icon_bitmap(&rt, &bmp, ir, 1.0);
                            }
                            text_left = ir.right + 4.0;
                        }
                        if let Some(fmt) = &tab_fmt {
                            draw_text(
                                &rt,
                                &label,
                                fmt,
                                D2D_RECT_F {
                                    left: text_left,
                                    top: tr.top,
                                    right: tr.right - 6.0,
                                    bottom: tr.bottom,
                                },
                                if active {
                                    rgba(255, 255, 255, 1.0)
                                } else {
                                    rgba(226, 232, 240, 0.94)
                                },
                            );
                        }
                        self.hits.push(HitRect {
                            rect: tr,
                            target: HitTarget::Tab(tab.key.clone()),
                        });
                        tx = tr.right + 6.0;
                    }

                    // One-click Clear All button ("一键清除") on top-right of tab bar
                    let clear_hit_i = self.hits.len();
                    let clear_hovered = self.hover_idx == Some(clear_hit_i);
                    fill_rounded_rect(
                        &rt,
                        clear_r,
                        9.0,
                        if clear_hovered {
                            rgba(239, 68, 68, 0.34)
                        } else if is_transparent {
                            rgba(15, 23, 42, 0.34)
                        } else {
                            rgba(255, 255, 255, 0.08)
                        },
                    );
                    if let Some(fmt) = &tab_fmt {
                        draw_text(
                            &rt,
                            "一键清除",
                            fmt,
                            clear_r,
                            if clear_hovered {
                                rgba(254, 202, 202, 0.98)
                            } else {
                                rgba(226, 232, 240, 0.90)
                            },
                        );
                    }
                    self.hits.push(HitRect {
                        rect: clear_r,
                        target: HitTarget::ClearAll,
                    });

                    // Divider line under tab bar
                    if !is_transparent {
                        fill_rounded_rect(
                            &rt,
                            D2D_RECT_F {
                                left: pill_r.left + PAD_DIP,
                                top: pill_r.top + TAB_BAR_H_DIP - 4.0,
                                right: pill_r.right - PAD_DIP,
                                bottom: pill_r.top + TAB_BAR_H_DIP - 3.0,
                            },
                            0.5,
                            rgba(255, 255, 255, 0.10),
                        );
                    }

                    // Clipped scrollable message list
                    let list_top = pill_r.top + TAB_BAR_H_DIP + 2.0;
                    let list_bottom = pill_r.bottom - PAD_DIP;
                    let list_clip = D2D_RECT_F {
                        left: pill_r.left + PAD_DIP - 2.0,
                        top: list_top,
                        right: pill_r.right - PAD_DIP + 2.0,
                        bottom: list_bottom,
                    };
                    rt.PushAxisAlignedClip(&list_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

                    let msgs = self.visible_messages();
                    let content_h = msgs.len() as f32 * ROW_H_DIP
                        + (msgs.len().saturating_sub(1) as f32) * ROW_GAP_DIP;
                    let view_h = (list_bottom - list_top).max(1.0);
                    self.max_scroll = (content_h - view_h).max(0.0);
                    self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);

                    for (idx, msg) in msgs.iter().enumerate() {
                        let ry = list_top + idx as f32 * (ROW_H_DIP + ROW_GAP_DIP) - self.scroll_y;
                        let rr = D2D_RECT_F {
                            left: pill_r.left + PAD_DIP,
                            top: ry,
                            right: pill_r.right - PAD_DIP,
                            bottom: ry + ROW_H_DIP,
                        };
                        let row_hit_i = self.hits.len();
                        let ignore_hit_i = row_hit_i + 1;
                        let row_hovered = self.hover_idx == Some(row_hit_i);
                        let ignore_hovered = self.hover_idx == Some(ignore_hit_i);
                        if rr.bottom >= list_top - 4.0 && rr.top <= list_bottom + 4.0 {
                            fill_rounded_rect(
                                &rt,
                                rr,
                                12.0,
                                if row_hovered {
                                    if is_transparent {
                                        rgba(15, 23, 42, 0.48)
                                    } else {
                                        rgba(255, 255, 255, 0.13)
                                    }
                                } else if is_transparent {
                                    rgba(15, 23, 42, 0.30)
                                } else {
                                    rgba(255, 255, 255, 0.06)
                                },
                            );

                            let ir = D2D_RECT_F {
                                left: rr.left + 10.0,
                                top: rr.top + 11.0,
                                right: rr.left + 42.0,
                                bottom: rr.top + 43.0,
                            };
                            if let Some(bmp) = icon_cache.get(&msg.exe_path) {
                                draw_icon_bitmap(&rt, &bmp, ir, 1.0);
                            } else {
                                fill_rounded_rect(&rt, ir, 8.0, rgba(59, 130, 246, 0.78));
                            }

                            // Green unread dot beside icon
                            fill_ellipse(
                                &rt,
                                ir.right - 2.0,
                                ir.top + 2.0,
                                3.8,
                                3.8,
                                rgba(48, 209, 88, 1.0),
                            );

                            let time_r = D2D_RECT_F {
                                left: rr.right - 56.0,
                                top: rr.top + 6.0,
                                right: rr.right - 10.0,
                                bottom: rr.top + 24.0,
                            };
                            if let Some(fmt) = &time_fmt {
                                draw_text(
                                    &rt,
                                    &msg.time_str,
                                    fmt,
                                    time_r,
                                    rgba(186, 198, 214, 0.88),
                                );
                            }

                            // Per-app Ignore button ("忽略") on lower-right of message row
                            let ign_r = D2D_RECT_F {
                                left: rr.right - 56.0,
                                top: rr.bottom - 26.0,
                                right: rr.right - 10.0,
                                bottom: rr.bottom - 6.0,
                            };
                            fill_rounded_rect(
                                &rt,
                                ign_r,
                                6.0,
                                if ignore_hovered {
                                    rgba(239, 68, 68, 0.38)
                                } else {
                                    rgba(255, 255, 255, 0.10)
                                },
                            );
                            if let Some(fmt) = &time_fmt {
                                draw_text(
                                    &rt,
                                    "忽略",
                                    fmt,
                                    ign_r,
                                    if ignore_hovered {
                                        rgba(254, 202, 202, 0.98)
                                    } else {
                                        rgba(226, 232, 240, 0.88)
                                    },
                                );
                            }

                            if let Some(fmt) = &title_fmt {
                                draw_text(
                                    &rt,
                                    &msg.app_name,
                                    fmt,
                                    D2D_RECT_F {
                                        left: ir.right + 12.0,
                                        top: rr.top + 7.0,
                                        right: time_r.left - 8.0,
                                        bottom: rr.top + 27.0,
                                    },
                                    rgba(248, 250, 252, 0.98),
                                );
                            }
                            if let Some(fmt) = &sub_fmt {
                                draw_text(
                                    &rt,
                                    &msg.summary,
                                    fmt,
                                    D2D_RECT_F {
                                        left: ir.right + 12.0,
                                        top: rr.top + 27.0,
                                        right: ign_r.left - 8.0,
                                        bottom: rr.bottom - 7.0,
                                    },
                                    rgba(226, 232, 240, 0.86),
                                );
                            }

                            self.hits.push(HitRect {
                                rect: D2D_RECT_F {
                                    left: rr.left,
                                    top: rr.top.max(list_top),
                                    right: rr.right,
                                    bottom: rr.bottom.min(list_bottom),
                                },
                                target: HitTarget::MessageRow(msg.id),
                            });
                            if ign_r.bottom > list_top && ign_r.top < list_bottom {
                                self.hits.push(HitRect {
                                    rect: D2D_RECT_F {
                                        left: ign_r.left,
                                        top: ign_r.top.max(list_top),
                                        right: ign_r.right,
                                        bottom: ign_r.bottom.min(list_bottom),
                                    },
                                    target: HitTarget::IgnoreApp {
                                        app_key: msg.app_key.clone(),
                                        exe_path: msg.exe_path.clone(),
                                    },
                                });
                            }
                        }
                    }

                    rt.PopAxisAlignedClip();
                    drop(icon_cache);
                }
            }

            let _ = rt.EndDraw(None, None);
        }

        self.surface.present(self.hwnd, self.win_origin);
        self.show_topmost();
    }

    fn hit_test(&self, dip_x: f32, dip_y: f32) -> Option<usize> {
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
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<IslandState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = Rc::from_raw(ptr);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let state_rc = Rc::from_raw(ptr);
    let cloned = Rc::clone(&state_rc);
    std::mem::forget(state_rc);

    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ANIM {
                if let Ok(mut st) = cloned.try_borrow_mut() {
                    st.step_animation();
                }
                return LRESULT(0);
            } else if wparam.0 == TIMER_COLLAPSE {
                let _ = KillTimer(hwnd, TIMER_COLLAPSE);
                if let Ok(mut st) = cloned.try_borrow_mut() {
                    if !st.tracking_mouse && st.expanded {
                        st.expanded = false;
                        st.hover_idx = None;
                        st.start_anim();
                    }
                }
                return LRESULT(0);
            } else if wparam.0 == TIMER_CLOCK {
                if let Ok(mut st) = cloned.try_borrow_mut() {
                    if st.config.enabled {
                        let now_str = local_hh_mm();
                        if st.last_clock_str != now_str {
                            st.last_clock_str = now_str;
                            if st.messages.is_empty() {
                                st.paint_current();
                            }
                        }
                    }
                }
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Ok(mut st) = cloned.try_borrow_mut() {
                let _ = KillTimer(hwnd, TIMER_COLLAPSE);
                if !st.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    st.tracking_mouse = true;
                }
                if !st.expanded && !st.messages.is_empty() {
                    st.expanded = true;
                    st.start_anim();
                }
                let inv = 96.0 / st.dpi;
                let next = st.hit_test(x * inv, y * inv);
                if next != st.hover_idx {
                    st.hover_idx = next;
                    st.paint_current();
                }
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            if let Ok(mut st) = cloned.try_borrow_mut() {
                st.tracking_mouse = false;
                st.hover_idx = None;
                if st.expanded {
                    let _ = SetTimer(hwnd, TIMER_COLLAPSE, 420, None);
                }
                st.paint_current();
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            if let Ok(mut st) = cloned.try_borrow_mut() {
                if st.expanded && st.max_scroll > 0.0 {
                    st.scroll_y =
                        (st.scroll_y - (delta as f32 / 120.0) * 44.0).clamp(0.0, st.max_scroll);
                    st.paint_current();
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let outcome = {
                let Ok(mut st) = cloned.try_borrow_mut() else {
                    return LRESULT(0);
                };
                let inv = 96.0 / st.dpi;
                let target = st
                    .hit_test(x * inv, y * inv)
                    .and_then(|i| st.hits.get(i).map(|h| h.target.clone()));
                match target {
                    Some(HitTarget::ExpandToggle) => {
                        st.expanded = true;
                        st.start_anim();
                        st.paint_current();
                        None
                    }
                    Some(HitTarget::Tab(key)) => {
                        st.selected_app_key = key;
                        st.scroll_y = 0.0;
                        st.hover_idx = None;
                        st.start_anim();
                        st.paint_current();
                        None
                    }
                    Some(HitTarget::ClearAll) => {
                        st.messages.clear();
                        st.selected_app_key = None;
                        st.expanded = false;
                        st.scroll_y = 0.0;
                        st.hover_idx = None;
                        let _ = KillTimer(hwnd, TIMER_COLLAPSE);
                        st.start_anim();
                        st.paint_current();
                        Some((IslandAction::ClearAll, Rc::clone(&st.on_action)))
                    }
                    Some(HitTarget::IgnoreApp { app_key, exe_path }) => {
                        st.messages
                            .retain(|m| !m.app_key.eq_ignore_ascii_case(&app_key));
                        st.ensure_valid_tab();
                        if st.messages.is_empty() {
                            st.expanded = false;
                            st.scroll_y = 0.0;
                            let _ = KillTimer(hwnd, TIMER_COLLAPSE);
                        }
                        st.hover_idx = None;
                        st.start_anim();
                        st.paint_current();
                        Some((
                            IslandAction::IgnoreApp { app_key, exe_path },
                            Rc::clone(&st.on_action),
                        ))
                    }
                    Some(HitTarget::MessageRow(msg_id)) => {
                        if let Some(pos) = st.messages.iter().position(|m| m.id == msg_id) {
                            let removed = st.messages.remove(pos);
                            st.ensure_valid_tab();
                            if st.messages.is_empty() {
                                st.expanded = false;
                                st.scroll_y = 0.0;
                            }
                            st.start_anim();
                            st.paint_current();
                            Some((
                                IslandAction::OpenMessage {
                                    exe_path: removed.exe_path,
                                    hint_hwnd: removed.hint_hwnd,
                                },
                                Rc::clone(&st.on_action),
                            ))
                        } else {
                            None
                        }
                    }
                    None => None,
                }
            };
            if let Some((action, cb)) = outcome {
                if let Ok(mut f) = cb.try_borrow_mut() {
                    f(action);
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}
