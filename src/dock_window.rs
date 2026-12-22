use crate::config::{DockConfig, DockEdge, DockMaterial, PositionMode};
use crate::dock_menu::{show_glass_context_menu, GlassMenuEntry};
use crate::dock_model::{DockItem, DockItemKind};
use crate::shell::{
    from_wide_slice, is_recycle_bin_path, recycle_bin_item_count, to_wide, IconCache,
};
use crate::spring::{DockSpring, MAGNIFY_OMEGA, MAGNIFY_ZETA, SLIDE_OMEGA, SLIDE_ZETA};
use crate::surface::{
    draw_file_grid_glyph, draw_glass_panel, draw_icon_bitmap, draw_text, fill_ellipse,
    fill_rounded_rect, measure_text_width, rgba, stroke_rounded_rect, GraphicsEngine,
    LayeredSurface,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_SHIFT,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, GetClassNameW,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    KillTimer, LoadCursorW, RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, CREATESTRUCTW, GWLP_USERDATA, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST,
    IDC_ARROW, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_HIDE, WM_DROPFILES, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const DOCK_CLASS: &str = "EniuDockWindow";
const WM_MOUSELEAVE: u32 = 0x02A3;
const ANIM_TIMER_ID: usize = 0x5101;

// Base logical DIP metrics (scaled by icon_scale / 100)
const BASE_ICON_DIP: f32 = 52.0;
const BAR_PAD_ALONG: f32 = 16.0;
const BAR_PAD_CROSS: f32 = 12.0;
const DOT_SPACE_DIP: f32 = 8.0;
const SEP_THICKNESS_DIP: f32 = 2.0;
const MAX_MAG_SCALE: f32 = 1.42;
const MAG_REACH_SLOTS: f32 = 2.5;
const HEADROOM_DIP: f32 = 62.0;
const EXTRA_ALONG_DIP: f32 = 96.0;
const DRAG_THRESHOLD_DIP: f32 = 6.0;
const REMOVE_DISTANCE_DIP: f32 = 42.0;
const DRAG_SCALE: f32 = 1.14;
const DRAG_LIFT_DIP: f32 = 10.0;
const CLICK_DEBOUNCE_MS: u128 = 1000;

fn invoke_dock_action(cb: &Rc<RefCell<dyn FnMut(DockAction)>>, action: DockAction) {
    if let Ok(mut f) = cb.try_borrow_mut() {
        f(action);
    }
}

pub(crate) fn should_debounce_key(
    last: &mut Option<(String, Instant)>,
    key: &str,
    now: Instant,
) -> bool {
    if let Some((prev_key, prev_time)) = last.as_ref() {
        if prev_key == key && now.duration_since(*prev_time).as_millis() < CLICK_DEBOUNCE_MS {
            return true;
        }
    }
    *last = Some((key.to_string(), now));
    false
}

#[derive(Clone, Copy)]
struct ItemMotion {
    scale: DockSpring,
    offset: DockSpring,
    lift: DockSpring,
}

impl Default for ItemMotion {
    fn default() -> Self {
        Self {
            scale: DockSpring::new(1.0),
            offset: DockSpring::new(0.0),
            lift: DockSpring::new(0.0),
        }
    }
}

// Context menu command IDs
const CMD_ACTIVATE: u32 = 101;
const CMD_REVEAL: u32 = 102;
const CMD_PIN: u32 = 103;
const CMD_UNPIN: u32 = 104;
const CMD_CLOSE_APP: u32 = 105;
const CMD_HIDE_RUNNING: u32 = 111;
const CMD_OPEN_FILE_GRID: u32 = 106;
const CMD_OPEN_FILE_GRID_DIR: u32 = 107;
const CMD_OPEN_SETTINGS: u32 = 108;
const CMD_TOGGLE_TASKBAR: u32 = 109;
const CMD_EMPTY_RECYCLE_BIN: u32 = 112;

pub enum DockAction {
    ActivateItem(DockItem),
    ToggleFileGrid(RECT, DockEdge),
    OpenFileGridDir,
    PinPathAt(String, usize),
    DropFilesToDock(Vec<String>, usize),
    DropFilesToFileGrid(Vec<String>, bool),
    UnpinPath(String),
    MovePinned(usize, usize),
    RevealPath(String),
    CloseRunningApp(DockItem),
    HideRunningApp(String),
    EmptyRecycleBin(String),
    OpenSettings,
    ToggleTaskbarHidden,
}

pub struct DockWindow {
    hwnd: HWND,
    state: Rc<RefCell<DockState>>,
}

struct DockState {
    hwnd: HWND,
    config: DockConfig,
    items: Vec<DockItem>,
    display_order: Vec<usize>,
    motions: HashMap<String, ItemMotion>,
    hover_index: Option<usize>,
    pointer_along: Option<f32>,
    tracking_mouse: bool,
    animating: bool,
    last_tick: Instant,
    summoned: bool,
    file_grid_open: bool,

    // Drag state
    pressed_index: Option<usize>,
    press_pos_dip: (f32, f32),
    dragging_index: Option<usize>,
    drag_pos_dip: (f32, f32),
    drag_slot: usize,
    drag_pinning_running: bool,
    drag_removing: bool,
    last_click_activation: Option<(String, Instant)>,

    // Cached layout metrics (logical DIPs inside window)
    dpi: f32,
    win_origin: POINT,
    target_origin: POINT,
    origin_x: DockSpring,
    origin_y: DockSpring,
    origin_initialized: bool,
    taskbar_hidden_hint: Option<bool>,
    win_w_dip: f32,
    win_h_dip: f32,
    bar_rect_dip: D2D_RECT_F,
    item_rects_dip: Vec<D2D_RECT_F>,
    item_along_dip: Vec<f32>,

    surface: LayeredSurface,
    gfx: Rc<GraphicsEngine>,
    icons: Rc<RefCell<IconCache>>,
    on_action: Rc<RefCell<dyn FnMut(DockAction)>>,
}

impl DockWindow {
    pub fn new(
        config: DockConfig,
        gfx: Rc<GraphicsEngine>,
        icons: Rc<RefCell<IconCache>>,
        on_action: Rc<RefCell<dyn FnMut(DockAction)>>,
    ) -> windows::core::Result<Self> {
        let state = Rc::new(RefCell::new(DockState {
            hwnd: HWND::default(),
            config,
            items: Vec::new(),
            display_order: Vec::new(),
            motions: HashMap::new(),
            hover_index: None,
            pointer_along: None,
            tracking_mouse: false,
            animating: false,
            last_tick: Instant::now(),
            summoned: false,
            file_grid_open: false,
            pressed_index: None,
            press_pos_dip: (0.0, 0.0),
            dragging_index: None,
            drag_pos_dip: (0.0, 0.0),
            drag_slot: 0,
            drag_pinning_running: false,
            drag_removing: false,
            last_click_activation: None,
            dpi: 96.0,
            win_origin: POINT { x: 0, y: 0 },
            target_origin: POINT { x: 0, y: 0 },
            origin_x: DockSpring::new(0.0),
            origin_y: DockSpring::new(0.0),
            origin_initialized: false,
            taskbar_hidden_hint: None,
            win_w_dip: 100.0,
            win_h_dip: 100.0,
            bar_rect_dip: D2D_RECT_F::default(),
            item_rects_dip: Vec::new(),
            item_along_dip: Vec::new(),
            surface: LayeredSurface::new(),
            gfx,
            icons,
            on_action,
        }));

        let cls = to_wide(DOCK_CLASS);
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
        let title = to_wide("eniu Dock");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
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
        state.borrow_mut().hwnd = hwnd;
        unsafe {
            DragAcceptFiles(hwnd, true);
        }

        Ok(Self { hwnd, state })
    }

    pub fn is_animating(&self) -> bool {
        self.state
            .try_borrow()
            .map(|st| st.animating)
            .unwrap_or(false)
    }

    pub fn set_config_and_items(&self, config: DockConfig, items: Vec<DockItem>) {
        let mut st = self.state.borrow_mut();
        // Fast path: skip expensive Direct2D/WIC redraw & EnumWindows Z-order scan when unchanged
        if st.config == config && st.items == items && !st.animating {
            let prev_target = st.target_origin;
            st.compute_layout_only();
            if st.target_origin != prev_target {
                st.start_anim();
            }
            return;
        }
        // Capture previous visual along-positions by motion key so item reorders/inserts
        // animate smoothly via offset springs (just like Lume)!
        let mut prev_visual: HashMap<String, f32> = HashMap::new();
        for (i, item) in st.items.iter().enumerate() {
            if let Some(&along) = st.item_along_dip.get(i) {
                let key = item.motion_key();
                let off = st.motions.get(&key).map(|m| m.offset.value).unwrap_or(0.0);
                prev_visual.insert(key, along + off);
            }
        }

        if st.config.edge != config.edge {
            st.origin_initialized = false;
        }
        st.config = config;
        st.items = items;
        st.display_order = (0..st.items.len()).collect();

        let active_keys: Vec<String> = st.items.iter().map(|i| i.motion_key()).collect();
        for k in &active_keys {
            st.motions.entry(k.clone()).or_default();
        }
        st.motions.retain(|k, _| active_keys.iter().any(|ak| ak == k));

        if !st.config.enabled {
            st.stop_anim();
            unsafe {
                let _ = ShowWindow(st.hwnd, SW_HIDE);
            }
            return;
        }
        st.compute_layout_only();

        // Seed offset springs for items that moved to a new slot
        let mut needs_anim = false;
        let len = st.items.len();
        for i in 0..len {
            if st.items[i].kind == DockItemKind::Separator {
                continue;
            }
            let key = st.items[i].motion_key();
            if let (Some(&old_pos), Some(&new_pos)) =
                (prev_visual.get(&key), st.item_along_dip.get(i))
            {
                let delta = old_pos - new_pos;
                if delta.abs() > 0.5 && delta.abs() < 800.0 {
                    if let Some(m) = st.motions.get_mut(&key) {
                        m.offset.value = delta;
                        needs_anim = true;
                    }
                }
            }
        }

        st.paint_current();
        st.apply_z_order();
        if needs_anim
            || (st.origin_x.value - st.target_origin.x as f32).abs() > 0.5
            || (st.origin_y.value - st.target_origin.y as f32).abs() > 0.5
        {
            st.start_anim();
        }
    }

    /// Immediately starts a silky-smooth spring glide to the new edge/work-area position
    /// when the Windows taskbar is shown or hidden (no waiting for async rcWork lag).
    pub fn animate_for_taskbar_hidden(&self, taskbar_hidden: Option<bool>) {
        let mut st = self.state.borrow_mut();
        if !st.config.enabled {
            return;
        }
        st.taskbar_hidden_hint = taskbar_hidden;
        let prev_target = st.target_origin;
        st.compute_layout_only();
        if st.target_origin != prev_target
            || (st.origin_x.value - st.target_origin.x as f32).abs() > 0.5
            || (st.origin_y.value - st.target_origin.y as f32).abs() > 0.5
        {
            st.start_anim();
        }
    }

    pub fn set_file_grid_open(&self, open: bool) {
        let mut st = self.state.borrow_mut();
        if st.file_grid_open != open {
            st.file_grid_open = open;
            if st.config.enabled {
                st.recompute_layout_and_paint();
            }
        }
    }

    pub fn toggle_summon(&self) -> bool {
        let mut st = self.state.borrow_mut();
        if !st.config.enabled {
            return false;
        }
        st.summoned = !st.summoned;
        st.apply_z_order();
        st.recompute_layout_and_paint();
        st.summoned
    }

    pub fn dismiss_summon(&self) {
        let mut st = self.state.borrow_mut();
        if st.summoned {
            st.summoned = false;
            st.apply_z_order();
        }
    }

    #[cfg(test)]
    pub fn is_summoned(&self) -> bool {
        self.state.borrow().summoned
    }

    pub fn file_grid_anchor_rect(&self) -> RECT {
        self.state.borrow().file_grid_screen_rect()
    }
}

impl Drop for DockWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, ANIM_TIMER_ID);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl DockState {
    fn icon_dip(&self) -> f32 {
        BASE_ICON_DIP * (self.config.icon_scale as f32 / 100.0)
    }

    fn spacing_dip(&self) -> f32 {
        self.config.icon_spacing as f32 * (self.config.icon_scale as f32 / 100.0).max(0.75)
    }

    fn item_base_extent(&self, item: &DockItem) -> f32 {
        if item.kind == DockItemKind::Separator {
            SEP_THICKNESS_DIP + 4.0
        } else {
            self.icon_dip()
        }
    }

    fn bar_thickness(&self) -> f32 {
        self.icon_dip() + BAR_PAD_CROSS * 2.0 + DOT_SPACE_DIP
    }

    fn target_magnification(&self, item_center_along: f32) -> f32 {
        let Some(ptr) = self.pointer_along else {
            return 1.0;
        };
        if self.dragging_index.is_some() {
            return 1.0;
        }
        let step = self.icon_dip() + self.spacing_dip();
        let dist = (item_center_along - ptr).abs();
        let t = dist / (step * MAG_REACH_SLOTS);
        if t >= 1.0 {
            1.0
        } else {
            let falloff = (1.0 - t * t) * (1.0 - t * t);
            1.0 + (MAX_MAG_SCALE - 1.0) * falloff
        }
    }

    fn apply_z_order(&self) {
        if !self.config.enabled {
            return;
        }
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
        unsafe {
            if let Some(menu_hwnd) = crate::dock_menu::active_menu_hwnd() {
                // Keep the Dock strictly below its active glass context menu
                let _ = SetWindowPos(self.hwnd, menu_hwnd, 0, 0, 0, 0, flags);
                return;
            }
            if self.summoned || self.config.always_on_top {
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
                let _ = BringWindowToTop(self.hwnd);
            } else {
                // Demote out of topmost band first if needed
                let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
                if (ex & WS_EX_TOPMOST.0) != 0 {
                    let _ = SetWindowPos(
                        self.hwnd,
                        HWND_NOTOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                    );
                }
                // Place directly below the lowest normal application window,
                // strictly ABOVE Progman / WorkerW so the Dock never hides behind wallpaper.
                let anchor = find_application_ceiling().unwrap_or(HWND_TOP);
                if SetWindowPos(self.hwnd, anchor, 0, 0, 0, 0, flags).is_err() {
                    let _ = SetWindowPos(self.hwnd, HWND_TOP, 0, 0, 0, 0, flags);
                }
            }
        }
    }

    fn start_anim(&mut self) {
        if !self.animating {
            self.animating = true;
            self.last_tick = Instant::now();
            unsafe {
                let _ = SetTimer(self.hwnd, ANIM_TIMER_ID, 16, None);
            }
        }
    }

    fn stop_anim(&mut self) {
        if self.animating {
            self.animating = false;
            unsafe {
                let _ = KillTimer(self.hwnd, ANIM_TIMER_ID);
            }
        }
    }

    fn step_animation(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        let spacing = self.spacing_dip();
        let mut rest_total = BAR_PAD_ALONG * 2.0;
        for (pos, &idx) in self.display_order.iter().enumerate() {
            if let Some(item) = self.items.get(idx) {
                rest_total += self.item_base_extent(item);
                if pos > 0 {
                    rest_total += spacing;
                }
            }
        }
        let win_along = rest_total + EXTRA_ALONG_DIP * 2.0;
        let rest_start = (win_along - rest_total) * 0.5 + BAR_PAD_ALONG;

        let mut cursor = rest_start;
        let mut still_moving = false;
        for (pos, &idx) in self.display_order.iter().enumerate() {
            let Some(item) = self.items.get(idx) else {
                continue;
            };
            let ext = self.item_base_extent(item);
            let center = cursor + ext * 0.5;
            let is_dragged = self.dragging_index == Some(idx);
            let target_scale = if item.kind == DockItemKind::Separator {
                1.0
            } else if is_dragged {
                DRAG_SCALE
            } else {
                self.target_magnification(center)
            };
            let target_lift = if is_dragged { DRAG_LIFT_DIP } else { 0.0 };

            let key = item.motion_key();
            let m = self.motions.entry(key).or_default();
            if m.scale
                .step(target_scale, dt, MAGNIFY_OMEGA, MAGNIFY_ZETA, 0.002)
            {
                still_moving = true;
            }
            if m.offset
                .step(0.0, dt, SLIDE_OMEGA, SLIDE_ZETA, 0.25)
            {
                still_moving = true;
            }
            if m.lift
                .step(target_lift, dt, SLIDE_OMEGA, SLIDE_ZETA, 0.25)
            {
                still_moving = true;
            }
            cursor += ext
                + if pos + 1 < self.display_order.len() {
                    spacing
                } else {
                    0.0
                };
        }

        let mut origin_moved = false;
        if self.origin_initialized {
            // Silky critically-damped spring glide for Dock position (taskbar show/hide & bottom offset)
            if self
                .origin_x
                .step(self.target_origin.x as f32, dt, 18.0, 0.96, 0.35)
            {
                origin_moved = true;
            }
            if self
                .origin_y
                .step(self.target_origin.y as f32, dt, 18.0, 0.96, 0.35)
            {
                origin_moved = true;
            }
            self.win_origin = POINT {
                x: self.origin_x.value.round() as i32,
                y: self.origin_y.value.round() as i32,
            };
        }

        if still_moving || self.dragging_index.is_some() {
            self.recompute_layout_and_paint();
        } else if origin_moved {
            // Pure position glide: move the already-rendered layered surface at 0 CPU cost!
            let _ = self.surface.present(self.hwnd, self.win_origin);
        } else {
            self.stop_anim();
        }
    }

    fn build_preview_order(&self) -> Vec<usize> {
        let base: Vec<usize> = (0..self.items.len()).collect();
        let Some(di) = self.dragging_index else {
            return base;
        };
        if self.drag_removing || di >= self.items.len() {
            return base;
        }
        let kind = self.items[di].kind;
        if kind != DockItemKind::Pinned
            && !(kind == DockItemKind::Running && self.drag_pinning_running)
        {
            return base;
        }

        let mut pinned_indices: Vec<usize> = (0..self.items.len())
            .filter(|&i| i != di && self.items[i].kind == DockItemKind::Pinned)
            .collect();
        let insert_at = self.drag_slot.min(pinned_indices.len());
        pinned_indices.insert(insert_at, di);

        let mut out = Vec::with_capacity(self.items.len());
        out.extend(pinned_indices);
        for i in 0..self.items.len() {
            if i == di || self.items[i].kind == DockItemKind::Pinned {
                continue;
            }
            out.push(i);
        }
        out
    }

    fn apply_preview_order_animated(&mut self, next_order: Vec<usize>) {
        if next_order == self.display_order {
            return;
        }
        let mut before = vec![0.0f32; self.items.len()];
        for (i, item) in self.items.iter().enumerate() {
            let base = self.item_along_dip.get(i).copied().unwrap_or(0.0);
            let off = self
                .motions
                .get(&item.motion_key())
                .map(|m| m.offset.value)
                .unwrap_or(0.0);
            before[i] = base + off;
        }
        self.display_order = next_order;
        self.compute_layout_only();
        for (i, item) in self.items.iter().enumerate() {
            if Some(i) == self.dragging_index || item.kind == DockItemKind::Separator {
                continue;
            }
            let after = self.item_along_dip.get(i).copied().unwrap_or(0.0);
            let delta = before[i] - after;
            if let Some(m) = self.motions.get_mut(&item.motion_key()) {
                m.offset.value = delta;
            }
        }
        self.start_anim();
    }

    fn recompute_layout_and_paint(&mut self) {
        self.compute_layout_only();
        self.paint_current();
    }

    fn paint_current(&mut self) {
        let scale = self.dpi / 96.0;
        let px_w = (self.win_w_dip * scale).round().max(1.0) as u32;
        let px_h = (self.win_h_dip * scale).round().max(1.0) as u32;
        self.paint(px_w, px_h);
    }

    fn compute_layout_only(&mut self) {
        if self.display_order.len() != self.items.len() {
            self.display_order = (0..self.items.len()).collect();
        }
        let mon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mon_rc, work_rc) = if unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
            (mi.rcMonitor, mi.rcWork)
        } else {
            let r = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            };
            (r, r)
        };
        let raw_dpi = unsafe { GetDpiForWindow(self.hwnd) };
        self.dpi = if raw_dpi >= 72 { raw_dpi as f32 } else { 96.0 };
        let scale = self.dpi / 96.0;

        // Predict exact bottom edge immediately when taskbar show/hide toggles so Dock glides smoothly
        // right away instead of snapping after Windows asynchronously updates SPI_GETWORKAREA.
        let mut bounds = work_rc;
        if let Some(hidden) = self.taskbar_hidden_hint {
            if hidden {
                bounds.bottom = mon_rc.bottom;
            } else {
                let tray_h = query_primary_taskbar_height(scale);
                bounds.bottom = (mon_rc.bottom - tray_h).min(work_rc.bottom);
            }
        }

        let vertical = self.config.edge.is_vertical();
        let icon_base = self.icon_dip();
        let spacing = self.spacing_dip();
        let bar_cross = self.bar_thickness();

        let mut rest_bar_along = BAR_PAD_ALONG * 2.0;
        let mut cur_bar_along = BAR_PAD_ALONG * 2.0;
        for (pos, &idx) in self.display_order.iter().enumerate() {
            let item = &self.items[idx];
            let base_ext = self.item_base_extent(item);
            let s = self
                .motions
                .get(&item.motion_key())
                .map(|m| m.scale.value)
                .unwrap_or(1.0);
            let cur_ext = if item.kind == DockItemKind::Separator {
                base_ext
            } else {
                base_ext * s
            };
            rest_bar_along += base_ext;
            cur_bar_along += cur_ext;
            if pos > 0 {
                rest_bar_along += spacing;
                cur_bar_along += spacing;
            }
        }

        let max_along = (rest_bar_along + EXTRA_ALONG_DIP * 2.0).max(cur_bar_along + 32.0);
        let depth = HEADROOM_DIP + bar_cross + 10.0;

        self.win_w_dip = if vertical { depth } else { max_along };
        self.win_h_dip = if vertical { max_along } else { depth };

        let bar_start_along = (max_along - cur_bar_along) * 0.5;
        let bar_end_along = bar_start_along + cur_bar_along;

        self.bar_rect_dip = match self.config.edge {
            DockEdge::Bottom => D2D_RECT_F {
                left: bar_start_along,
                top: HEADROOM_DIP,
                right: bar_end_along,
                bottom: HEADROOM_DIP + bar_cross,
            },
            DockEdge::Top => D2D_RECT_F {
                left: bar_start_along,
                top: 10.0,
                right: bar_end_along,
                bottom: 10.0 + bar_cross,
            },
            DockEdge::Left => D2D_RECT_F {
                left: 10.0,
                top: bar_start_along,
                right: 10.0 + bar_cross,
                bottom: bar_end_along,
            },
            DockEdge::Right => D2D_RECT_F {
                left: HEADROOM_DIP,
                top: bar_start_along,
                right: HEADROOM_DIP + bar_cross,
                bottom: bar_end_along,
            },
        };

        self.item_rects_dip.resize(self.items.len(), D2D_RECT_F::default());
        self.item_along_dip.resize(self.items.len(), 0.0);

        let mut along = bar_start_along + BAR_PAD_ALONG;
        for (pos, &idx) in self.display_order.iter().enumerate() {
            let item = &self.items[idx];
            let m = self
                .motions
                .get(&item.motion_key())
                .copied()
                .unwrap_or_default();
            let s = if item.kind == DockItemKind::Separator {
                1.0
            } else {
                m.scale.value
            };
            let ext = if item.kind == DockItemKind::Separator {
                self.item_base_extent(item)
            } else {
                icon_base * s
            };
            self.item_along_dip[idx] = along;
            let visual_along = along
                + if item.kind == DockItemKind::Separator {
                    0.0
                } else {
                    m.offset.value
                };
            let lift = if item.kind == DockItemKind::Separator {
                0.0
            } else {
                m.lift.value
            };

            let r = if item.kind == DockItemKind::Separator {
                let sep_len = icon_base * 0.72;
                match self.config.edge {
                    DockEdge::Bottom | DockEdge::Top => {
                        let cx = visual_along + ext * 0.5;
                        let cy = (self.bar_rect_dip.top + self.bar_rect_dip.bottom) * 0.5 - 2.0;
                        D2D_RECT_F {
                            left: cx - 0.75,
                            top: cy - sep_len * 0.5,
                            right: cx + 0.75,
                            bottom: cy + sep_len * 0.5,
                        }
                    }
                    DockEdge::Left | DockEdge::Right => {
                        let cy = visual_along + ext * 0.5;
                        let cx = (self.bar_rect_dip.left + self.bar_rect_dip.right) * 0.5;
                        D2D_RECT_F {
                            left: cx - sep_len * 0.5,
                            top: cy - 0.75,
                            right: cx + sep_len * 0.5,
                            bottom: cy + 0.75,
                        }
                    }
                }
            } else {
                match self.config.edge {
                    DockEdge::Bottom => {
                        let bottom =
                            self.bar_rect_dip.bottom - BAR_PAD_CROSS - DOT_SPACE_DIP - lift;
                        D2D_RECT_F {
                            left: visual_along,
                            top: bottom - ext,
                            right: visual_along + ext,
                            bottom,
                        }
                    }
                    DockEdge::Top => {
                        let top = self.bar_rect_dip.top + BAR_PAD_CROSS + DOT_SPACE_DIP + lift;
                        D2D_RECT_F {
                            left: visual_along,
                            top,
                            right: visual_along + ext,
                            bottom: top + ext,
                        }
                    }
                    DockEdge::Left => {
                        let left = self.bar_rect_dip.left + BAR_PAD_CROSS + DOT_SPACE_DIP + lift;
                        D2D_RECT_F {
                            left,
                            top: visual_along,
                            right: left + ext,
                            bottom: visual_along + ext,
                        }
                    }
                    DockEdge::Right => {
                        let right = self.bar_rect_dip.right - BAR_PAD_CROSS - DOT_SPACE_DIP - lift;
                        D2D_RECT_F {
                            left: right - ext,
                            top: visual_along,
                            right,
                            bottom: visual_along + ext,
                        }
                    }
                }
            };
            self.item_rects_dip[idx] = r;
            along += ext
                + if pos + 1 < self.display_order.len() {
                    spacing
                } else {
                    0.0
                };
        }

        let px_w = (self.win_w_dip * scale).round() as i32;
        let px_h = (self.win_h_dip * scale).round() as i32;
        let edge_offset_px = (self.config.bottom_offset as f32 * scale).round() as i32;
        let bar_along_px = (rest_bar_along * scale).round() as i32;
        let bar_inset_px = ((max_along - rest_bar_along) * 0.5 * scale).round() as i32;

        let work_w = bounds.right - bounds.left;
        let work_h = bounds.bottom - bounds.top;

        let align_along = |avail: i32, bar_span: i32, inset: i32, start: i32| -> i32 {
            let margin = (12.0 * scale).round() as i32;
            let free = (avail - bar_span - margin * 2).max(0);
            let frac = (self.config.position_offset as f32 / 100.0).clamp(0.0, 0.5);
            let bar_pos = match self.config.position_mode {
                PositionMode::Center => start + (avail - bar_span) / 2,
                PositionMode::Left => start + margin + (free as f32 * frac).round() as i32,
                PositionMode::Right => {
                    start + avail - margin - bar_span - (free as f32 * frac).round() as i32
                }
            };
            bar_pos - inset
        };

        let (wx, wy) = match self.config.edge {
            DockEdge::Bottom => {
                let x = align_along(work_w, bar_along_px, bar_inset_px, bounds.left);
                let y = bounds.bottom - px_h - edge_offset_px;
                (x, y)
            }
            DockEdge::Top => {
                let x = align_along(work_w, bar_along_px, bar_inset_px, bounds.left);
                let y = bounds.top + edge_offset_px;
                (x, y)
            }
            DockEdge::Left => {
                let x = bounds.left + edge_offset_px;
                let y = align_along(work_h, bar_along_px, bar_inset_px, bounds.top);
                (x, y)
            }
            DockEdge::Right => {
                let x = bounds.right - px_w - edge_offset_px;
                let y = align_along(work_h, bar_along_px, bar_inset_px, bounds.top);
                (x, y)
            }
        };
        self.target_origin = POINT { x: wx, y: wy };
        if !self.origin_initialized {
            self.origin_x = DockSpring::new(wx as f32);
            self.origin_y = DockSpring::new(wy as f32);
            self.win_origin = self.target_origin;
            self.origin_initialized = true;
        } else {
            self.win_origin = POINT {
                x: self.origin_x.value.round() as i32,
                y: self.origin_y.value.round() as i32,
            };
        }
    }

    fn paint(&mut self, px_w: u32, px_h: u32) {
        let gfx = Rc::clone(&self.gfx);
        let Ok(rt) = self.surface.ensure_size(&gfx, px_w, px_h, self.dpi) else {
            return;
        };
        let rt = rt.clone();
        let tooltip_fmt = gfx.text_format_medium(12.0, true).ok();

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let radius = (self.bar_thickness() * 0.34).clamp(16.0, 30.0);
            draw_glass_panel(&rt, self.bar_rect_dip, radius, self.config.material);

            let mut icon_cache = self.icons.borrow_mut();
            let draw_order = self.display_order.clone();
            let mut deferred_drag: Option<usize> = None;
            for i in draw_order {
                if self.dragging_index == Some(i) {
                    deferred_drag = Some(i);
                    continue;
                }
                let item = &self.items[i];
                let Some(&rect) = self.item_rects_dip.get(i) else {
                    continue;
                };
                if item.kind == DockItemKind::Separator {
                    fill_rounded_rect(&rt, rect, 1.0, rgba(255, 255, 255, 0.28));
                    continue;
                }

                if item.kind == DockItemKind::FileGrid {
                    draw_file_grid_glyph(&rt, rect, self.file_grid_open);
                } else if let Some(bmp) = icon_cache.get(&item.path) {
                    draw_icon_bitmap(&rt, &bmp, rect, 1.0);
                } else {
                    fill_rounded_rect(&rt, rect, 12.0, rgba(255, 255, 255, 0.18));
                }

                if item.running {
                    let dot_r = 2.4;
                    let (cx, cy) = match self.config.edge {
                        DockEdge::Bottom => (
                            (rect.left + rect.right) * 0.5,
                            self.bar_rect_dip.bottom - BAR_PAD_CROSS * 0.5 - 1.5,
                        ),
                        DockEdge::Top => (
                            (rect.left + rect.right) * 0.5,
                            self.bar_rect_dip.top + BAR_PAD_CROSS * 0.5 + 1.5,
                        ),
                        DockEdge::Left => (
                            self.bar_rect_dip.left + BAR_PAD_CROSS * 0.5 + 1.5,
                            (rect.top + rect.bottom) * 0.5,
                        ),
                        DockEdge::Right => (
                            self.bar_rect_dip.right - BAR_PAD_CROSS * 0.5 - 1.5,
                            (rect.top + rect.bottom) * 0.5,
                        ),
                    };
                    fill_ellipse(&rt, cx, cy, dot_r + 1.4, dot_r + 1.4, rgba(255, 255, 255, 0.22));
                    fill_ellipse(&rt, cx, cy, dot_r, dot_r, rgba(255, 255, 255, 0.95));
                }
            }

            if let Some(i) = deferred_drag {
                if let (Some(item), Some(&rect)) = (self.items.get(i), self.item_rects_dip.get(i)) {
                    let w = rect.right - rect.left;
                    let h = rect.bottom - rect.top;
                    let draw_rect = D2D_RECT_F {
                        left: self.drag_pos_dip.0 - w * 0.5,
                        top: self.drag_pos_dip.1 - h * 0.5 - DRAG_LIFT_DIP * 0.4,
                        right: self.drag_pos_dip.0 + w * 0.5,
                        bottom: self.drag_pos_dip.1 + h * 0.5 - DRAG_LIFT_DIP * 0.4,
                    };
                    let opacity = if self.drag_removing { 0.42 } else { 0.96 };
                    fill_rounded_rect(
                        &rt,
                        D2D_RECT_F {
                            left: draw_rect.left + 3.0,
                            top: draw_rect.top + 8.0,
                            right: draw_rect.right - 3.0,
                            bottom: draw_rect.bottom + 6.0,
                        },
                        14.0,
                        rgba(0, 0, 0, if self.drag_removing { 0.12 } else { 0.30 }),
                    );
                    if let Some(bmp) = icon_cache.get(&item.path) {
                        draw_icon_bitmap(&rt, &bmp, draw_rect, opacity);
                    } else {
                        fill_rounded_rect(&rt, draw_rect, 12.0, rgba(255, 255, 255, 0.24));
                    }
                }
            }
            drop(icon_cache);

            // Floating hover tooltip pill above/beside hovered item
            if let (Some(idx), None, Some(fmt)) = (self.hover_index, self.dragging_index, &tooltip_fmt)
            {
                if let (Some(item), Some(&rect)) = (self.items.get(idx), self.item_rects_dip.get(idx))
                {
                    if item.kind != DockItemKind::Separator && !item.name.is_empty() {
                        let tw = measure_text_width(&gfx, &item.name, fmt).clamp(34.0, 220.0);
                        let pill_w = tw + 20.0;
                        let pill_h = 26.0;
                        let pill = match self.config.edge {
                            DockEdge::Bottom => {
                                let cx = (rect.left + rect.right) * 0.5;
                                let left = (cx - pill_w * 0.5)
                                    .clamp(4.0, (self.win_w_dip - pill_w - 4.0).max(4.0));
                                let bottom = (rect.top - 8.0).max(pill_h + 2.0);
                                D2D_RECT_F {
                                    left,
                                    top: bottom - pill_h,
                                    right: left + pill_w,
                                    bottom,
                                }
                            }
                            DockEdge::Top => {
                                let cx = (rect.left + rect.right) * 0.5;
                                let left = (cx - pill_w * 0.5)
                                    .clamp(4.0, (self.win_w_dip - pill_w - 4.0).max(4.0));
                                let top = (rect.bottom + 8.0)
                                    .min((self.win_h_dip - pill_h - 2.0).max(2.0));
                                D2D_RECT_F {
                                    left,
                                    top,
                                    right: left + pill_w,
                                    bottom: top + pill_h,
                                }
                            }
                            DockEdge::Left | DockEdge::Right => {
                                let cy = (rect.top + rect.bottom) * 0.5;
                                let top = (cy - pill_h * 0.5)
                                    .clamp(4.0, (self.win_h_dip - pill_h - 4.0).max(4.0));
                                let left = if self.config.edge == DockEdge::Left {
                                    (rect.right + 6.0).min((self.win_w_dip - pill_w - 2.0).max(2.0))
                                } else {
                                    (rect.left - pill_w - 6.0).max(2.0)
                                };
                                D2D_RECT_F {
                                    left,
                                    top,
                                    right: left + pill_w,
                                    bottom: top + pill_h,
                                }
                            }
                        };
                        fill_rounded_rect(&rt, pill, 9.0, rgba(20, 24, 32, 0.86));
                        stroke_rounded_rect(&rt, pill, 9.0, rgba(255, 255, 255, 0.24), 0.8);
                        draw_text(&rt, &item.name, fmt, pill, rgba(255, 255, 255, 0.96));
                    }
                }
            }

            let _ = rt.EndDraw(None, None);
        }

        self.surface.present(self.hwnd, self.win_origin);
    }

    fn hit_test(&self, dip_x: f32, dip_y: f32) -> Option<usize> {
        let pad = self.spacing_dip() * 0.5;
        for (i, item) in self.items.iter().enumerate() {
            if item.kind == DockItemKind::Separator {
                continue;
            }
            if let Some(r) = self.item_rects_dip.get(i) {
                if dip_x >= r.left - pad
                    && dip_x <= r.right + pad
                    && dip_y >= r.top - pad
                    && dip_y <= r.bottom + pad
                {
                    return Some(i);
                }
            }
        }
        None
    }

    fn drop_slot_for_along(&self, along: f32, skip: Option<usize>) -> usize {
        let icon_base = self.icon_dip();
        let mut slot = 0usize;
        for &i in &self.display_order {
            if Some(i) == skip || self.items[i].kind != DockItemKind::Pinned {
                continue;
            }
            let base = self.item_along_dip.get(i).copied().unwrap_or(0.0);
            let center = base + icon_base * 0.5;
            if center < along {
                slot += 1;
            }
        }
        slot
    }

    fn is_in_left_section(&self, along: f32) -> bool {
        let vertical = self.config.edge.is_vertical();
        for (i, item) in self.items.iter().enumerate() {
            if item.kind == DockItemKind::Separator {
                if let Some(r) = self.item_rects_dip.get(i) {
                    let sep_pos = if vertical { r.top } else { r.left };
                    return along < sep_pos;
                }
            }
        }
        true
    }

    fn file_grid_screen_rect(&self) -> RECT {
        let scale = self.dpi / 96.0;
        let idx = self
            .items
            .iter()
            .position(|i| i.kind == DockItemKind::FileGrid);
        let r = idx
            .and_then(|i| self.item_rects_dip.get(i))
            .copied()
            .unwrap_or(self.bar_rect_dip);
        RECT {
            left: self.win_origin.x + (r.left * scale).round() as i32,
            top: self.win_origin.y + (r.top * scale).round() as i32,
            right: self.win_origin.x + (r.right * scale).round() as i32,
            bottom: self.win_origin.y + (r.bottom * scale).round() as i32,
        }
    }

    fn bar_screen_rect(&self) -> RECT {
        let scale = self.dpi / 96.0;
        let r = self.bar_rect_dip;
        RECT {
            left: self.win_origin.x + (r.left * scale).round() as i32,
            top: self.win_origin.y + (r.top * scale).round() as i32,
            right: self.win_origin.x + (r.right * scale).round() as i32,
            bottom: self.win_origin.y + (r.bottom * scale).round() as i32,
        }
    }

    #[allow(clippy::type_complexity)]
    fn prepare_context_menu(
        &self,
        item_idx: Option<usize>,
    ) -> (
        Rc<GraphicsEngine>,
        DockMaterial,
        RECT,
        Option<DockItem>,
        usize,
        RECT,
        DockEdge,
        Rc<RefCell<dyn FnMut(DockAction)>>,
    ) {
        let item = item_idx.and_then(|i| self.items.get(i)).cloned();
        let pinned_count = self
            .items
            .iter()
            .filter(|x| x.kind == DockItemKind::Pinned)
            .count();
        (
            Rc::clone(&self.gfx),
            self.config.material,
            self.bar_screen_rect(),
            item,
            pinned_count,
            self.file_grid_screen_rect(),
            self.config.edge,
            Rc::clone(&self.on_action),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn run_dock_context_menu(
    dock_state: Rc<RefCell<DockState>>,
    gfx: Rc<GraphicsEngine>,
    material: DockMaterial,
    bar_rect: RECT,
    item: Option<DockItem>,
    pinned_count: usize,
    fg_rect: RECT,
    edge: DockEdge,
    on_action: Rc<RefCell<dyn FnMut(DockAction)>>,
) {
    let mut entries = Vec::new();
    let can_close_app = matches!(
        &item,
        Some(it) if it.kind == DockItemKind::Running || (it.kind == DockItemKind::Pinned && it.running)
    );
    match &item {
        Some(it) if it.kind == DockItemKind::Pinned => {
            entries.push(GlassMenuEntry::Item {
                id: CMD_ACTIVATE,
                label: if it.running { "切换窗口" } else { "打开" }.to_string(),
            });
            if is_recycle_bin_path(&it.path, &it.target) {
                if recycle_bin_item_count() > 0 {
                    entries.push(GlassMenuEntry::Item {
                        id: CMD_EMPTY_RECYCLE_BIN,
                        label: "清空回收站".to_string(),
                    });
                } else {
                    entries.push(GlassMenuEntry::DisabledItem {
                        label: "清空回收站".to_string(),
                    });
                }
            }
            entries.push(GlassMenuEntry::Item {
                id: CMD_REVEAL,
                label: "在资源管理器中显示".to_string(),
            });
            entries.push(GlassMenuEntry::Separator);
            entries.push(GlassMenuEntry::Item {
                id: CMD_UNPIN,
                label: "从 Dock 取消固定".to_string(),
            });
        }
        Some(it) if it.kind == DockItemKind::Running => {
            entries.push(GlassMenuEntry::Item {
                id: CMD_ACTIVATE,
                label: "打开 / 切换窗口".to_string(),
            });
            entries.push(GlassMenuEntry::Item {
                id: CMD_PIN,
                label: "固定到常用栏".to_string(),
            });
            entries.push(GlassMenuEntry::Item {
                id: CMD_HIDE_RUNNING,
                label: "隐藏此应用".to_string(),
            });
        }
        Some(it) if it.kind == DockItemKind::FileGrid => {
            entries.push(GlassMenuEntry::Item {
                id: CMD_OPEN_FILE_GRID,
                label: "打开 / 收起文件格".to_string(),
            });
            entries.push(GlassMenuEntry::Item {
                id: CMD_OPEN_FILE_GRID_DIR,
                label: "打开文件格存储目录".to_string(),
            });
        }
        _ => {}
    }

    if !entries.is_empty() {
        entries.push(GlassMenuEntry::Separator);
    }
    entries.push(GlassMenuEntry::Item {
        id: CMD_TOGGLE_TASKBAR,
        label: "显示/隐藏任务栏".to_string(),
    });
    entries.push(GlassMenuEntry::Item {
        id: CMD_OPEN_SETTINGS,
        label: "应用设置".to_string(),
    });
    if can_close_app {
        entries.push(GlassMenuEntry::Separator);
        entries.push(GlassMenuEntry::Item {
            id: CMD_CLOSE_APP,
            label: "关闭应用".to_string(),
        });
    }

    let cmd = show_glass_context_menu(gfx, material, entries, bar_rect);

    let action = match cmd {
        CMD_ACTIVATE => item.map(DockAction::ActivateItem),
        CMD_REVEAL => item.map(|it| DockAction::RevealPath(it.path)),
        CMD_PIN => item.map(|it| DockAction::PinPathAt(it.path, pinned_count)),
        CMD_UNPIN => item.map(|it| DockAction::UnpinPath(it.path)),
        CMD_CLOSE_APP => item.map(DockAction::CloseRunningApp),
        CMD_HIDE_RUNNING => item.map(|it| DockAction::HideRunningApp(it.path)),
        CMD_EMPTY_RECYCLE_BIN => item.map(|it| DockAction::EmptyRecycleBin(it.path)),
        CMD_OPEN_FILE_GRID => Some(DockAction::ToggleFileGrid(fg_rect, edge)),
        CMD_OPEN_FILE_GRID_DIR => Some(DockAction::OpenFileGridDir),
        CMD_OPEN_SETTINGS => Some(DockAction::OpenSettings),
        CMD_TOGGLE_TASKBAR => Some(DockAction::ToggleTaskbarHidden),
        _ => None,
    };
    if let Some(act) = action {
        // User selected an explicit action on the context menu -> dismiss summoned topmost state,
        // EXCEPT when toggling File Grid so the summoned Dock stays visible beneath File Grid.
        if cmd != CMD_OPEN_FILE_GRID {
            if let Ok(mut st) = dock_state.try_borrow_mut() {
                if st.summoned {
                    st.summoned = false;
                    st.apply_z_order();
                }
            }
        }
        invoke_dock_action(&on_action, act);
    }
}

fn query_primary_taskbar_height(scale: f32) -> i32 {
    let cls = to_wide("Shell_TrayWnd");
    unsafe {
        if let Ok(hwnd) =
            windows::Win32::UI::WindowsAndMessaging::FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null())
        {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                let h = r.bottom - r.top;
                if h >= 24 && h <= 160 {
                    return h;
                }
            }
        }
    }
    (48.0 * scale).round() as i32
}

fn find_application_ceiling() -> Option<HWND> {
    struct Ctx {
        own_pid: u32,
        last: Option<HWND>,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOPMOST.0) != 0 || (ex & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.own_pid {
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
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() && r.right > r.left && r.bottom > r.top {
            ctx.last = Some(hwnd);
        }
        BOOL(1)
    }
    let mut ctx = Ctx {
        own_pid: unsafe { GetCurrentProcessId() },
        last: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut Ctx) as isize));
    }
    ctx.last
}

fn extract_hdrop_paths(hdrop: HDROP) -> Vec<String> {
    let mut paths = Vec::new();
    unsafe {
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, None);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            let s = from_wide_slice(&buf);
            if !s.is_empty() {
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
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<DockState>;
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
            if wparam.0 == ANIM_TIMER_ID {
                if let Ok(mut st) = cloned.try_borrow_mut() {
                    st.step_animation();
                }
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let Ok(mut st) = cloned.try_borrow_mut() else {
                return LRESULT(0);
            };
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
            let inv = 96.0 / st.dpi;
            let dx = x * inv;
            let dy = y * inv;

            if let Some(pi) = st.pressed_index {
                let dist = ((dx - st.press_pos_dip.0).powi(2) + (dy - st.press_pos_dip.1).powi(2)).sqrt();
                if st.dragging_index.is_none() && dist >= DRAG_THRESHOLD_DIP {
                    if let Some(item) = st.items.get(pi) {
                        if matches!(item.kind, DockItemKind::Pinned | DockItemKind::Running) {
                            st.dragging_index = Some(pi);
                        }
                    }
                }
            }

            if let Some(di) = st.dragging_index {
                st.drag_pos_dip = (dx, dy);
                let b = st.bar_rect_dip;
                let outside = dx < b.left - REMOVE_DISTANCE_DIP
                    || dx > b.right + REMOVE_DISTANCE_DIP
                    || dy < b.top - REMOVE_DISTANCE_DIP
                    || dy > b.bottom + REMOVE_DISTANCE_DIP;
                let kind = st.items.get(di).map(|it| it.kind);
                let removable = kind == Some(DockItemKind::Pinned);
                st.drag_removing = outside && removable;

                let along = if st.config.edge.is_vertical() { dy } else { dx };
                st.drag_pinning_running =
                    kind == Some(DockItemKind::Running) && st.is_in_left_section(along);
                if !st.drag_removing {
                    st.drag_slot = st.drop_slot_for_along(along, Some(di));
                }
                let next_order = st.build_preview_order();
                st.apply_preview_order_animated(next_order);
                st.paint_current();
                st.start_anim();
                return LRESULT(0);
            }

            let along = if st.config.edge.is_vertical() { dy } else { dx };
            st.pointer_along = Some(along);
            let next_hover = st.hit_test(dx, dy);
            if next_hover != st.hover_index {
                st.hover_index = next_hover;
            }
            st.start_anim();
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            if let Ok(mut st) = cloned.try_borrow_mut() {
                st.tracking_mouse = false;
                st.pointer_along = None;
                st.hover_index = None;
                if st.dragging_index.is_none() {
                    st.start_anim();
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            crate::dock_menu::close_active_menu();
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let Ok(mut st) = cloned.try_borrow_mut() else {
                return LRESULT(0);
            };
            let inv = 96.0 / st.dpi;
            let dx = x * inv;
            let dy = y * inv;
            st.pressed_index = st.hit_test(dx, dy);
            st.press_pos_dip = (dx, dy);
            st.drag_pos_dip = (dx, dy);
            st.dragging_index = None;
            st.drag_removing = false;
            if st.pressed_index.is_some() {
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let _ = ReleaseCapture();
            let Ok(mut st) = cloned.try_borrow_mut() else {
                return LRESULT(0);
            };
            let inv = 96.0 / st.dpi;
            let dx = x * inv;
            let dy = y * inv;

            let pressed = st.pressed_index.take();
            let dragged = st.dragging_index.take();
            let removing = st.drag_removing;
            let final_slot = st.drag_slot;
            let pinning_running = st.drag_pinning_running;
            st.drag_removing = false;
            st.drag_pinning_running = false;

            if let Some(di) = dragged {
                let item = st.items.get(di).cloned();
                let vertical = st.config.edge.is_vertical();
                if let Some(it) = &item {
                    let key = it.motion_key();
                    let icon_w = st.icon_dip();
                    let slot_along = st.item_along_dip.get(di).copied().unwrap_or(0.0);
                    let release_along = if vertical { dy } else { dx } - icon_w * 0.5;
                    if let Some(m) = st.motions.get_mut(&key) {
                        m.offset.value = release_along - slot_along;
                        m.lift.value = DRAG_LIFT_DIP;
                    }
                }
                st.start_anim();

                if let Some(it) = item {
                    if removing && it.kind == DockItemKind::Pinned {
                        let action = DockAction::UnpinPath(it.path);
                        let cb = Rc::clone(&st.on_action);
                        drop(st);
                        invoke_dock_action(&cb, action);
                        return LRESULT(0);
                    }
                    if it.kind == DockItemKind::Pinned {
                        if let Some(from) = it.pinned_index {
                            let pinned_count = st
                                .items
                                .iter()
                                .filter(|x| x.kind == DockItemKind::Pinned)
                                .count();
                            let to = final_slot.min(pinned_count.saturating_sub(1));
                            if from != to {
                                let cb = Rc::clone(&st.on_action);
                                drop(st);
                                invoke_dock_action(&cb, DockAction::MovePinned(from, to));
                                return LRESULT(0);
                            }
                        }
                    } else if it.kind == DockItemKind::Running && pinning_running {
                        let cb = Rc::clone(&st.on_action);
                        drop(st);
                        invoke_dock_action(&cb, DockAction::PinPathAt(it.path, final_slot));
                        return LRESULT(0);
                    }
                }
                let rest = (0..st.items.len()).collect();
                st.apply_preview_order_animated(rest);
                st.paint_current();
                return LRESULT(0);
            }

            if let Some(pi) = pressed {
                if st.hit_test(dx, dy) == Some(pi) {
                    if let Some(item) = st.items.get(pi).cloned() {
                        // Treat multiple clicks on the same item within 1 second as a single click
                        // (prevents double-click duplicate launches & ShellExecuteW re-entrancy).
                        let key = item.motion_key();
                        if should_debounce_key(&mut st.last_click_activation, &key, Instant::now())
                        {
                            return LRESULT(0);
                        }
                        let action = if item.kind == DockItemKind::FileGrid {
                            DockAction::ToggleFileGrid(st.file_grid_screen_rect(), st.config.edge)
                        } else {
                            DockAction::ActivateItem(item)
                        };
                        let cb = Rc::clone(&st.on_action);
                        drop(st);
                        invoke_dock_action(&cb, action);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let menu_args = cloned.try_borrow().ok().map(|st| {
                let inv = 96.0 / st.dpi;
                let hit = st.hit_test(x * inv, y * inv);
                st.prepare_context_menu(hit)
            });
            if let Some((gfx, material, bar_rect, item, pinned_count, fg_rect, edge, cb)) =
                menu_args
            {
                run_dock_context_menu(
                    Rc::clone(&cloned),
                    gfx,
                    material,
                    bar_rect,
                    item,
                    pinned_count,
                    fg_rect,
                    edge,
                    cb,
                );
            }
            return LRESULT(0);
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut c_void);
            let mut drop_pt = POINT::default();
            let _ = windows::Win32::UI::Shell::DragQueryPoint(hdrop, &mut drop_pt);
            let paths = extract_hdrop_paths(hdrop);
            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            if !paths.is_empty() {
                let drop_info = cloned.try_borrow().ok().map(|st| {
                    let inv = 96.0 / st.dpi;
                    let dx = drop_pt.x as f32 * inv;
                    let dy = drop_pt.y as f32 * inv;
                    let hit = st.hit_test(dx, dy);
                    let dropped_on_grid = hit
                        .and_then(|i| st.items.get(i))
                        .map(|it| it.kind == DockItemKind::FileGrid)
                        .unwrap_or(false);
                    let along = if st.config.edge.is_vertical() { dy } else { dx };
                    let slot = st.drop_slot_for_along(along, None);
                    (dropped_on_grid, slot, Rc::clone(&st.on_action))
                });
                if let Some((dropped_on_grid, slot, cb)) = drop_info {
                    if dropped_on_grid {
                        invoke_dock_action(&cb, DockAction::DropFilesToFileGrid(paths, shift));
                    } else {
                        invoke_dock_action(&cb, DockAction::DropFilesToDock(paths, slot));
                    }
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}
