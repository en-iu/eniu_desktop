use crate::config::{
    DockEdge, DockMaterial, FileGridConfig, FileImportMode, MAX_ICON_SCALE, MIN_ICON_SCALE,
};
use crate::dock_menu::{show_glass_context_menu_at_cursor, GlassMenuEntry};
use crate::shell::{
    from_wide_slice, open_path, pick_paths, prompt_rename_dialog, recycle_path, reveal_in_explorer,
    to_wide, IconCache,
};
use crate::surface::{
    draw_glass_panel, draw_icon_bitmap, draw_text, fill_rounded_rect, rgba, stroke_rounded_rect,
    GraphicsEngine, LayeredSurface,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE, VK_SHIFT,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, CallNextHookEx, CreateWindowExW, DefWindowProcW,
    DestroyWindow, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassExW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow,
    UnhookWindowsHookEx, ASFW_ANY, CREATESTRUCTW, GWLP_USERDATA, HHOOK, HWND_TOPMOST, IDC_ARROW,
    MSLLHOOKSTRUCT, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WH_MOUSE_LL, WM_APP,
    WM_DROPFILES, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const FILE_GRID_CLASS: &str = "EniuFileGridWindow";
const WM_FG_OUTSIDE_CLICK: u32 = WM_APP + 0x531;

thread_local! {
    static FG_MOUSE_HOOK: RefCell<Option<HHOOK>> = const { RefCell::new(None) };
    static FG_HOOK_HWND: RefCell<HWND> = RefCell::new(HWND::default());
    static FG_HOOK_ANCHOR: RefCell<RECT> = RefCell::new(RECT::default());
    static FG_HOOK_OPENED: RefCell<Option<Instant>> = const { RefCell::new(None) };
    static FG_HOOK_MODAL: RefCell<bool> = const { RefCell::new(false) };
}

fn set_fg_hook_modal(busy: bool) {
    FG_HOOK_MODAL.with(|c| *c.borrow_mut() = busy);
}

fn install_fg_outside_hook(hwnd: HWND, anchor: RECT) {
    uninstall_fg_outside_hook();
    FG_HOOK_HWND.with(|c| *c.borrow_mut() = hwnd);
    FG_HOOK_ANCHOR.with(|c| *c.borrow_mut() = anchor);
    FG_HOOK_OPENED.with(|c| *c.borrow_mut() = Some(Instant::now()));
    FG_HOOK_MODAL.with(|c| *c.borrow_mut() = false);
    if let Ok(h) = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(fg_mouse_hook_proc), None, 0) } {
        FG_MOUSE_HOOK.with(|c| *c.borrow_mut() = Some(h));
    }
}

fn uninstall_fg_outside_hook() {
    FG_MOUSE_HOOK.with(|c| {
        if let Some(h) = c.borrow_mut().take() {
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
    });
    FG_HOOK_HWND.with(|c| *c.borrow_mut() = HWND::default());
    FG_HOOK_OPENED.with(|c| *c.borrow_mut() = None);
    FG_HOOK_MODAL.with(|c| *c.borrow_mut() = false);
}

unsafe extern "system" fn fg_mouse_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN {
            let modal = FG_HOOK_MODAL.with(|c| *c.borrow());
            let ready = FG_HOOK_OPENED.with(|c| {
                c.borrow()
                    .map(|t| t.elapsed().as_millis() >= 120)
                    .unwrap_or(false)
            });
            let fg_hwnd = FG_HOOK_HWND.with(|c| *c.borrow());
            if !modal && ready && !fg_hwnd.is_invalid() && IsWindowVisible(fg_hwnd).as_bool() {
                let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                let pt = info.pt;
                let mut wr = RECT::default();
                if GetWindowRect(fg_hwnd, &mut wr).is_ok() {
                    let inside_grid = pt.x >= wr.left
                        && pt.x <= wr.right
                        && pt.y >= wr.top
                        && pt.y <= wr.bottom;
                    let ar = FG_HOOK_ANCHOR.with(|c| *c.borrow());
                    let inside_toggle = pt.x >= ar.left
                        && pt.x <= ar.right
                        && pt.y >= ar.top
                        && pt.y <= ar.bottom;
                    if !inside_grid && !inside_toggle {
                        let _ = PostMessageW(fg_hwnd, WM_FG_OUTSIDE_CLICK, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

const PANEL_WIDTH_DIP: f32 = 468.0;
const PANEL_HEIGHT_DIP: f32 = 408.0;
const HEADER_HEIGHT_DIP: f32 = 48.0;
const FOOTER_HEIGHT_DIP: f32 = 28.0;
const PAD_DIP: f32 = 14.0;
const CORNER_RADIUS_DIP: f32 = 20.0;

const CMD_ITEM_OPEN: u32 = 1001;
const CMD_ITEM_RENAME: u32 = 1004;
const CMD_ITEM_REVEAL: u32 = 1002;
const CMD_ITEM_DELETE: u32 = 1003;
const CMD_BG_ADD_FILES: u32 = 2001;
const CMD_BG_ADD_FOLDERS: u32 = 2002;
const CMD_BG_NEW_FOLDER: u32 = 2003;
const CMD_BG_OPEN_DIR: u32 = 2004;
const CMD_BG_REFRESH: u32 = 2005;
const CMD_BG_RESET_ORDER: u32 = 2006;
const DRAG_THRESHOLD_DIP: f32 = 6.0;

fn invoke_fg_event(cb: &Rc<RefCell<dyn FnMut(FileGridEvent)>>, ev: FileGridEvent) {
    if let Ok(mut f) = cb.try_borrow_mut() {
        f(ev);
    }
}

#[derive(Clone)]
struct GridEntry {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderBtn {
    Back,
    ScaleDown,
    ScaleUp,
    AddFiles,
    AddFolders,
    NewFolder,
    OpenDir,
    Close,
}

struct HeaderHit {
    btn: HeaderBtn,
    rect: D2D_RECT_F,
    label: &'static str,
}

pub enum FileGridEvent {
    IconScaleChanged(i32),
    OrderChanged(BTreeMap<String, Vec<String>>),
    Closed,
}

pub struct FileGridWindow {
    hwnd: HWND,
    state: Rc<RefCell<FileGridState>>,
}

struct FileGridState {
    hwnd: HWND,
    root_dir: PathBuf,
    current_dir: PathBuf,
    config: FileGridConfig,
    material: DockMaterial,
    entries: Vec<GridEntry>,
    hover_item: Option<usize>,
    hover_btn: Option<HeaderBtn>,
    pressed_item: Option<usize>,
    press_pos_dip: (f32, f32),
    dragging_item: Option<usize>,
    drag_pos_dip: (f32, f32),
    drag_target_slot: Option<usize>,
    scroll_y: f32,
    max_scroll: f32,
    dpi: f32,
    origin: POINT,
    modal_busy: bool,
    surface: LayeredSurface,
    gfx: Rc<GraphicsEngine>,
    icons: Rc<RefCell<IconCache>>,
    on_event: Rc<RefCell<dyn FnMut(FileGridEvent)>>,
}

impl FileGridWindow {
    pub fn new(
        root_dir: PathBuf,
        config: FileGridConfig,
        material: DockMaterial,
        gfx: Rc<GraphicsEngine>,
        icons: Rc<RefCell<IconCache>>,
        on_event: Rc<RefCell<dyn FnMut(FileGridEvent)>>,
    ) -> windows::core::Result<Self> {
        let _ = fs::create_dir_all(&root_dir);
        let state = Rc::new(RefCell::new(FileGridState {
            hwnd: HWND::default(),
            root_dir: root_dir.clone(),
            current_dir: root_dir,
            config,
            material,
            entries: Vec::new(),
            hover_item: None,
            hover_btn: None,
            pressed_item: None,
            press_pos_dip: (0.0, 0.0),
            dragging_item: None,
            drag_pos_dip: (0.0, 0.0),
            drag_target_slot: None,
            scroll_y: 0.0,
            max_scroll: 0.0,
            dpi: 96.0,
            origin: POINT { x: 0, y: 0 },
            modal_busy: false,
            surface: LayeredSurface::new(),
            gfx,
            icons,
            on_event,
        }));

        let cls = to_wide(FILE_GRID_CLASS);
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
        let title = to_wide("eniu 文件格");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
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

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    pub fn update_settings(
        &self,
        root_dir: PathBuf,
        config: FileGridConfig,
        material: DockMaterial,
    ) {
        let mut st = self.state.borrow_mut();
        let root_changed = st.root_dir != root_dir;
        st.root_dir = root_dir;
        if root_changed {
            let _ = fs::create_dir_all(&st.root_dir);
            st.current_dir = st.root_dir.clone();
            st.scroll_y = 0.0;
        }
        st.config = config;
        st.material = material;
        if unsafe { IsWindowVisible(st.hwnd).as_bool() } {
            st.reload_entries();
            st.paint();
        }
    }

    pub fn import_external_paths(&self, paths: &[String], force_move: bool) -> usize {
        let mut st = self.state.borrow_mut();
        let count = st.import_paths_internal(paths, force_move);
        if unsafe { IsWindowVisible(st.hwnd).as_bool() } {
            st.reload_entries();
            st.paint();
        }
        count
    }

    pub fn toggle_at(&self, anchor: RECT, edge: DockEdge) {
        if self.is_visible() {
            self.hide();
        } else {
            self.show_at(anchor, edge);
        }
    }

    pub fn show_at(&self, anchor: RECT, edge: DockEdge) {
        let mut st = self.state.borrow_mut();
        let _ = fs::create_dir_all(&st.root_dir);
        if !st.current_dir.exists() {
            st.current_dir = st.root_dir.clone();
        }
        let center_pt = POINT {
            x: (anchor.left + anchor.right) / 2,
            y: (anchor.top + anchor.bottom) / 2,
        };
        let mon = unsafe { MonitorFromPoint(center_pt, MONITOR_DEFAULTTONEAREST) };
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

        let dpi = unsafe { GetDpiForWindow(st.hwnd) };
        st.dpi = if dpi >= 72 { dpi as f32 } else { 96.0 };
        let scale = st.dpi / 96.0;
        let px_w = (PANEL_WIDTH_DIP * scale).round() as i32;
        let px_h = (PANEL_HEIGHT_DIP * scale).round() as i32;
        let gap = (12.0 * scale).round() as i32;
        let margin = (8.0 * scale).round() as i32;

        let (mut x, mut y) = match edge {
            DockEdge::Bottom => (anchor.right - px_w, anchor.top - px_h - gap),
            DockEdge::Top => (anchor.right - px_w, anchor.bottom + gap),
            DockEdge::Left => (anchor.right + gap, anchor.bottom - px_h),
            DockEdge::Right => (anchor.left - px_w - gap, anchor.bottom - px_h),
        };
        x = x.clamp(work.left + margin, (work.right - px_w - margin).max(work.left));
        y = y.clamp(work.top + margin, (work.bottom - px_h - margin).max(work.top));
        st.origin = POINT { x, y };
        // Guard the entire reload/paint/show/focus transition so synchronous messages
        // during open can never interfere with state.
        st.modal_busy = true;
        st.hover_item = None;
        st.hover_btn = None;
        st.reload_entries();
        st.paint();

        let hwnd = st.hwnd;
        drop(st);
        activate_file_grid_foreground(hwnd);
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.modal_busy = false;
        }
        install_fg_outside_hook(hwnd, anchor);
    }

    pub fn hide(&self) {
        uninstall_fg_outside_hook();
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.modal_busy = true;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.hover_item = None;
            st.hover_btn = None;
            st.pressed_item = None;
            st.dragging_item = None;
            st.drag_target_slot = None;
            st.modal_busy = false;
            st.surface.release();
        }
    }
}

impl Drop for FileGridWindow {
    fn drop(&mut self) {
        uninstall_fg_outside_hook();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl FileGridState {
    fn current_dir_key(&self) -> String {
        self.current_dir
            .strip_prefix(&self.root_dir)
            .ok()
            .map(|rel| rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase())
            .unwrap_or_default()
    }

    fn reload_entries(&mut self) {
        self.entries.clear();
        let _ = fs::create_dir_all(&self.current_dir);
        let Ok(read_dir) = fs::read_dir(&self.current_dir) else {
            return;
        };
        for item in read_dir.flatten() {
            let path = item.path();
            let name = item.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
            self.entries.push(GridEntry { path, name, is_dir });
        }
        let dir_key = self.current_dir_key();
        if let Some(custom) = self.config.custom_order.get(&dir_key) {
            self.entries.sort_by(|a, b| {
                let pa = custom
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(&a.name));
                let pb = custom
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(&b.name));
                match (pa, pb) {
                    (Some(ia), Some(ib)) => ia.cmp(&ib),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => b
                        .is_dir
                        .cmp(&a.is_dir)
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
                }
            });
        } else {
            self.entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
        self.update_scroll_bounds();
    }

    fn save_current_order(&mut self) -> (BTreeMap<String, Vec<String>>, Rc<RefCell<dyn FnMut(FileGridEvent)>>) {
        let dir_key = self.current_dir_key();
        let names: Vec<String> = self.entries.iter().map(|e| e.name.clone()).collect();
        self.config.custom_order.insert(dir_key, names);
        (self.config.custom_order.clone(), Rc::clone(&self.on_event))
    }

    fn drop_slot_for_point(&self, dip_x: f32, dip_y: f32) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let content_top = HEADER_HEIGHT_DIP + 4.0;
        let (_icon, cw, ch, cols, _) = self.grid_metrics();
        let col = (((dip_x - PAD_DIP) / cw).floor() as isize).clamp(0, cols as isize - 1) as usize;
        let row = (((dip_y - content_top + self.scroll_y) / ch).floor() as isize).max(0) as usize;
        let idx = (row * cols + col).min(self.entries.len().saturating_sub(1));
        Some(idx)
    }

    fn grid_metrics(&self) -> (f32, f32, f32, usize, f32) {
        // Icon scales identically to Dock icon scaling: 50%..140% -> base 44 DIP icon
        let factor = (self.config.icon_scale as f32 / 100.0).clamp(0.5, 1.4);
        let icon_size = 44.0 * factor;
        let cell_w = (icon_size + 34.0).max(66.0);
        let cell_h = icon_size + 42.0;
        let content_w = PANEL_WIDTH_DIP - PAD_DIP * 2.0;
        let cols = ((content_w / cell_w).floor() as usize).max(2);
        let actual_cell_w = content_w / cols as f32;
        (icon_size, actual_cell_w, cell_h, cols, content_w)
    }

    fn update_scroll_bounds(&mut self) {
        let (_icon, _cw, ch, cols, _) = self.grid_metrics();
        let rows = (self.entries.len() + cols - 1) / cols.max(1);
        let total_h = rows as f32 * ch + 8.0;
        let view_h = PANEL_HEIGHT_DIP - HEADER_HEIGHT_DIP - FOOTER_HEIGHT_DIP - 8.0;
        self.max_scroll = (total_h - view_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);
    }

    fn header_buttons(&self) -> Vec<HeaderHit> {
        let mut btns = Vec::new();
        let y0 = 11.0;
        let y1 = 37.0;
        if self.current_dir != self.root_dir {
            btns.push(HeaderHit {
                btn: HeaderBtn::Back,
                rect: D2D_RECT_F {
                    left: PAD_DIP,
                    top: y0,
                    right: PAD_DIP + 28.0,
                    bottom: y1,
                },
                label: "←",
            });
        }
        // Right-aligned toolbar buttons (including manual Close "×" button)
        let mut rx = PANEL_WIDTH_DIP - PAD_DIP;
        let specs: &[(HeaderBtn, f32, &str)] = &[
            (HeaderBtn::Close, 26.0, "×"),
            (HeaderBtn::OpenDir, 42.0, "目录"),
            (HeaderBtn::NewFolder, 42.0, "新建"),
            (HeaderBtn::AddFolders, 44.0, "+夹"),
            (HeaderBtn::AddFiles, 50.0, "+文件"),
            (HeaderBtn::ScaleUp, 24.0, "+"),
            (HeaderBtn::ScaleDown, 24.0, "-"),
        ];
        for &(btn, w, label) in specs {
            let x0 = rx - w;
            btns.push(HeaderHit {
                btn,
                rect: D2D_RECT_F {
                    left: x0,
                    top: y0,
                    right: rx,
                    bottom: y1,
                },
                label,
            });
            rx = x0 - 5.0;
        }
        btns
    }

    fn hit_test_header(&self, dip_x: f32, dip_y: f32) -> Option<HeaderBtn> {
        for b in self.header_buttons() {
            if dip_x >= b.rect.left
                && dip_x <= b.rect.right
                && dip_y >= b.rect.top
                && dip_y <= b.rect.bottom
            {
                return Some(b.btn);
            }
        }
        None
    }

    fn hit_test_item(&self, dip_x: f32, dip_y: f32) -> Option<usize> {
        let content_top = HEADER_HEIGHT_DIP + 4.0;
        let content_bottom = PANEL_HEIGHT_DIP - FOOTER_HEIGHT_DIP;
        if dip_y < content_top
            || dip_y > content_bottom
            || dip_x < PAD_DIP
            || dip_x > PANEL_WIDTH_DIP - PAD_DIP
        {
            return None;
        }
        let (_icon, cw, ch, cols, _) = self.grid_metrics();
        let col = ((dip_x - PAD_DIP) / cw).floor() as isize;
        let row = ((dip_y - content_top + self.scroll_y) / ch).floor() as isize;
        if col < 0 || col >= cols as isize || row < 0 {
            return None;
        }
        let idx = (row as usize) * cols + (col as usize);
        if idx < self.entries.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn paint(&mut self) {
        self.update_scroll_bounds();
        let scale = self.dpi / 96.0;
        let px_w = (PANEL_WIDTH_DIP * scale).round() as u32;
        let px_h = (PANEL_HEIGHT_DIP * scale).round() as u32;

        let gfx = Rc::clone(&self.gfx);
        let Ok(rt) = self.surface.ensure_size(&gfx, px_w, px_h, self.dpi) else {
            return;
        };
        let rt = rt.clone();

        let title_fmt = gfx.text_format(14.0, true, false, false).ok();
        let btn_fmt = gfx.text_format(11.5, false, true, false).ok();
        let label_fmt = gfx.text_format(11.5, false, true, true).ok();
        let footer_fmt = gfx.text_format(11.0, false, false, false).ok();
        let empty_fmt = gfx.text_format(13.0, false, true, true).ok();

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            // Outer glass body (use Frosted if Dock is Transparent so File Grid stays readable)
            let panel_mat = if self.material == DockMaterial::Transparent {
                DockMaterial::Frosted
            } else {
                self.material
            };
            draw_glass_panel(
                &rt,
                D2D_RECT_F {
                    left: 3.0,
                    top: 3.0,
                    right: PANEL_WIDTH_DIP - 3.0,
                    bottom: PANEL_HEIGHT_DIP - 5.0,
                },
                CORNER_RADIUS_DIP,
                panel_mat,
            );

            // Header title
            let in_sub = self.current_dir != self.root_dir;
            let title_x = if in_sub { PAD_DIP + 34.0 } else { PAD_DIP + 2.0 };
            let title = if in_sub {
                self.current_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "文件格".to_string())
            } else {
                format!("文件格 ({}%)", self.config.icon_scale)
            };
            if let Some(fmt) = &title_fmt {
                draw_text(
                    &rt,
                    &title,
                    fmt,
                    D2D_RECT_F {
                        left: title_x,
                        top: 8.0,
                        right: 150.0,
                        bottom: 40.0,
                    },
                    rgba(255, 255, 255, 0.95),
                );
            }

            // Header buttons
            for btn in self.header_buttons() {
                let hovered = self.hover_btn == Some(btn.btn);
                fill_rounded_rect(
                    &rt,
                    btn.rect,
                    7.0,
                    if hovered {
                        rgba(255, 255, 255, 0.24)
                    } else {
                        rgba(255, 255, 255, 0.10)
                    },
                );
                stroke_rounded_rect(
                    &rt,
                    btn.rect,
                    7.0,
                    rgba(255, 255, 255, if hovered { 0.36 } else { 0.16 }),
                    0.8,
                );
                if let Some(fmt) = &btn_fmt {
                    draw_text(&rt, btn.label, fmt, btn.rect, rgba(255, 255, 255, 0.94));
                }
            }

            // Header divider line
            fill_rounded_rect(
                &rt,
                D2D_RECT_F {
                    left: PAD_DIP,
                    top: HEADER_HEIGHT_DIP - 1.0,
                    right: PANEL_WIDTH_DIP - PAD_DIP,
                    bottom: HEADER_HEIGHT_DIP,
                },
                0.5,
                rgba(255, 255, 255, 0.14),
            );

            // Grid content area clipped cleanly
            let content_top = HEADER_HEIGHT_DIP + 4.0;
            let content_bottom = PANEL_HEIGHT_DIP - FOOTER_HEIGHT_DIP;
            let clip = D2D_RECT_F {
                left: PAD_DIP - 2.0,
                top: content_top,
                right: PANEL_WIDTH_DIP - PAD_DIP + 2.0,
                bottom: content_bottom,
            };
            rt.PushAxisAlignedClip(
                &clip,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );

            if self.entries.is_empty() {
                if let Some(fmt) = &empty_fmt {
                    draw_text(
                        &rt,
                        "将文件或文件夹拖放到此处独立存放\n\n支持左键打开、右键管理、Ctrl+滚轮缩放图标",
                        fmt,
                        D2D_RECT_F {
                            left: PAD_DIP + 16.0,
                            top: content_top + 110.0,
                            right: PANEL_WIDTH_DIP - PAD_DIP - 16.0,
                            bottom: content_bottom - 20.0,
                        },
                        rgba(255, 255, 255, 0.62),
                    );
                }
            } else {
                let (icon_size, cw, ch, cols, _) = self.grid_metrics();
                let mut icon_cache = self.icons.borrow_mut();
                for (i, entry) in self.entries.iter().enumerate() {
                    let col = i % cols;
                    let row = i / cols;
                    let x = PAD_DIP + col as f32 * cw;
                    let y = content_top + row as f32 * ch - self.scroll_y;
                    if y + ch < content_top || y > content_bottom {
                        continue;
                    }
                    let cell = D2D_RECT_F {
                        left: x + 3.0,
                        top: y + 3.0,
                        right: x + cw - 3.0,
                        bottom: y + ch - 3.0,
                    };
                    let is_drag_src = self.dragging_item == Some(i);
                    let is_drag_dst =
                        self.dragging_item.is_some() && self.drag_target_slot == Some(i) && !is_drag_src;
                    if is_drag_dst {
                        fill_rounded_rect(&rt, cell, 11.0, rgba(59, 130, 246, 0.24));
                        stroke_rounded_rect(&rt, cell, 11.0, rgba(96, 165, 250, 0.90), 1.6);
                    } else if self.hover_item == Some(i) && self.dragging_item.is_none() {
                        fill_rounded_rect(&rt, cell, 11.0, rgba(255, 255, 255, 0.16));
                        stroke_rounded_rect(&rt, cell, 11.0, rgba(255, 255, 255, 0.25), 0.8);
                    }

                    let alpha = if is_drag_src { 0.35 } else { 1.0 };
                    let ix = x + (cw - icon_size) * 0.5;
                    let iy = y + 8.0;
                    let icon_rect = D2D_RECT_F {
                        left: ix,
                        top: iy,
                        right: ix + icon_size,
                        bottom: iy + icon_size,
                    };
                    if let Some(bmp) = entry.path.to_str().and_then(|s| icon_cache.get(s)) {
                        draw_icon_bitmap(&rt, &bmp, icon_rect, alpha);
                    } else {
                        fill_rounded_rect(&rt, icon_rect, 10.0, rgba(255, 255, 255, 0.18 * alpha));
                    }

                    if let Some(fmt) = &label_fmt {
                        draw_text(
                            &rt,
                            &entry.name,
                            fmt,
                            D2D_RECT_F {
                                left: x + 4.0,
                                top: iy + icon_size + 4.0,
                                right: x + cw - 4.0,
                                bottom: y + ch - 4.0,
                            },
                            rgba(255, 255, 255, 0.92 * alpha),
                        );
                    }
                }

                // Floating preview of the item being dragged to reorder
                if let Some(di) = self.dragging_item {
                    if let Some(entry) = self.entries.get(di) {
                        let (dx, dy) = self.drag_pos_dip;
                        let pr = D2D_RECT_F {
                            left: dx - icon_size * 0.55,
                            top: dy - icon_size * 0.55,
                            right: dx + icon_size * 0.55,
                            bottom: dy + icon_size * 0.55,
                        };
                        fill_rounded_rect(&rt, pr, 12.0, rgba(30, 41, 59, 0.72));
                        stroke_rounded_rect(&rt, pr, 12.0, rgba(96, 165, 250, 0.85), 1.2);
                        let ir = D2D_RECT_F {
                            left: dx - icon_size * 0.46,
                            top: dy - icon_size * 0.46,
                            right: dx + icon_size * 0.46,
                            bottom: dy + icon_size * 0.46,
                        };
                        if let Some(bmp) = entry.path.to_str().and_then(|s| icon_cache.get(s)) {
                            draw_icon_bitmap(&rt, &bmp, ir, 0.96);
                        }
                    }
                }
            }

            rt.PopAxisAlignedClip();

            // Subtle scrollbar if needed
            if self.max_scroll > 1.0 {
                let view_h = content_bottom - content_top;
                let ratio = view_h / (view_h + self.max_scroll);
                let thumb_h = (view_h * ratio).max(24.0);
                let thumb_y = content_top + (view_h - thumb_h) * (self.scroll_y / self.max_scroll);
                fill_rounded_rect(
                    &rt,
                    D2D_RECT_F {
                        left: PANEL_WIDTH_DIP - 9.0,
                        top: thumb_y,
                        right: PANEL_WIDTH_DIP - 5.0,
                        bottom: thumb_y + thumb_h,
                    },
                    2.0,
                    rgba(255, 255, 255, 0.35),
                );
            }

            // Footer hint
            if let Some(fmt) = &footer_fmt {
                let mode_str = match self.config.import_mode {
                    FileImportMode::Copy => "拖入复制 (Shift+拖入移动)",
                    FileImportMode::Move => "拖入移动",
                };
                let footer = format!("共 {} 项 · {}", self.entries.len(), mode_str);
                draw_text(
                    &rt,
                    &footer,
                    fmt,
                    D2D_RECT_F {
                        left: PAD_DIP,
                        top: PANEL_HEIGHT_DIP - FOOTER_HEIGHT_DIP,
                        right: PANEL_WIDTH_DIP - PAD_DIP,
                        bottom: PANEL_HEIGHT_DIP - 6.0,
                    },
                    rgba(255, 255, 255, 0.58),
                );
            }

            let _ = rt.EndDraw(None, None);
        }

        self.surface.present(self.hwnd, self.origin);
    }

    fn adjust_scale(&mut self, delta: i32) -> Option<(i32, Rc<RefCell<dyn FnMut(FileGridEvent)>>)> {
        let next = (self.config.icon_scale + delta).clamp(MIN_ICON_SCALE, MAX_ICON_SCALE);
        if next != self.config.icon_scale {
            self.config.icon_scale = next;
            self.paint();
            return Some((next, Rc::clone(&self.on_event)));
        }
        None
    }

    fn import_paths_internal(&self, paths: &[String], force_move: bool) -> usize {
        let do_move = force_move || self.config.import_mode == FileImportMode::Move;
        let _ = fs::create_dir_all(&self.current_dir);
        let mut imported = 0usize;
        for raw in paths {
            let src = Path::new(raw);
            if !src.exists() {
                continue;
            }
            // Prevent copying a folder into itself or importing something already inside current_dir
            if let (Ok(cs), Ok(cd)) = (fs::canonicalize(src), fs::canonicalize(&self.current_dir)) {
                if cd == cs || cd.starts_with(&cs) {
                    continue;
                }
                if cs.parent() == Some(cd.as_path()) {
                    continue;
                }
            }
            let Some(name) = src.file_name() else {
                continue;
            };
            let dest = unique_dest_path(&self.current_dir, name);
            let ok = if do_move {
                move_entry(src, &dest).is_ok()
            } else {
                copy_entry(src, &dest).is_ok()
            };
            if ok {
                imported += 1;
            }
        }
        imported
    }

    fn create_new_folder(&mut self) {
        let _ = fs::create_dir_all(&self.current_dir);
        let dest = unique_dest_path(&self.current_dir, std::ffi::OsStr::new("新建文件夹"));
        if fs::create_dir_all(&dest).is_ok() {
            self.reload_entries();
            self.paint();
        }
    }

    fn handle_header_click_nonmodal(
        &mut self,
        btn: HeaderBtn,
    ) -> Option<(i32, Rc<RefCell<dyn FnMut(FileGridEvent)>>)> {
        match btn {
            HeaderBtn::Back => {
                if self.current_dir != self.root_dir {
                    if let Some(parent) = self.current_dir.parent() {
                        if parent.starts_with(&self.root_dir) {
                            self.current_dir = parent.to_path_buf();
                        } else {
                            self.current_dir = self.root_dir.clone();
                        }
                    } else {
                        self.current_dir = self.root_dir.clone();
                    }
                    self.scroll_y = 0.0;
                    self.reload_entries();
                    self.paint();
                }
                None
            }
            HeaderBtn::ScaleDown => self.adjust_scale(-10),
            HeaderBtn::ScaleUp => self.adjust_scale(10),
            HeaderBtn::NewFolder => {
                self.create_new_folder();
                None
            }
            HeaderBtn::OpenDir => {
                if let Some(s) = self.current_dir.to_str() {
                    open_path(s);
                }
                None
            }
            HeaderBtn::Close | HeaderBtn::AddFiles | HeaderBtn::AddFolders => None,
        }
    }

    fn hide_self(&mut self) -> Rc<RefCell<dyn FnMut(FileGridEvent)>> {
        uninstall_fg_outside_hook();
        self.modal_busy = true;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.hover_item = None;
        self.hover_btn = None;
        self.pressed_item = None;
        self.dragging_item = None;
        self.drag_target_slot = None;
        self.modal_busy = false;
        self.surface.release();
        Rc::clone(&self.on_event)
    }

    fn activate_entry(&mut self, idx: usize) -> Option<Rc<RefCell<dyn FnMut(FileGridEvent)>>> {
        let Some(entry) = self.entries.get(idx).cloned() else {
            return None;
        };
        if entry.is_dir {
            self.current_dir = entry.path;
            self.scroll_y = 0.0;
            self.hover_item = None;
            self.reload_entries();
            self.paint();
            None
        } else if let Some(s) = entry.path.to_str() {
            open_path(s);
            Some(self.hide_self())
        } else {
            None
        }
    }
}

fn activate_file_grid_foreground(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let our_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let attached = fg_tid != 0
            && fg_tid != our_tid
            && AttachThreadInput(our_tid, fg_tid, true).as_bool();
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(our_tid, fg_tid, false);
        }
    }
}

fn pick_and_import(state: &Rc<RefCell<FileGridState>>, folders: bool) {
    set_fg_hook_modal(true);
    let hwnd = {
        let mut st = state.borrow_mut();
        st.modal_busy = true;
        st.hwnd
    };
    let title = if folders {
        "选择要存放到文件格的文件夹"
    } else {
        "选择要存放到文件格的文件"
    };
    let chosen = pick_paths(hwnd, folders, title);
    {
        let mut st = state.borrow_mut();
        if !chosen.is_empty() {
            st.import_paths_internal(&chosen, false);
            st.reload_entries();
        }
        st.paint();
    }
    activate_file_grid_foreground(hwnd);
    if let Ok(mut st) = state.try_borrow_mut() {
        st.modal_busy = false;
    }
    FG_HOOK_OPENED.with(|c| *c.borrow_mut() = Some(Instant::now()));
    set_fg_hook_modal(false);
}

fn run_file_grid_context_menu(state: &Rc<RefCell<FileGridState>>, item: Option<usize>) {
    set_fg_hook_modal(true);
    let (hwnd, is_dir, gfx, material) = {
        let mut st = state.borrow_mut();
        st.modal_busy = true;
        let is_dir = item
            .and_then(|i| st.entries.get(i))
            .map(|e| e.is_dir)
            .unwrap_or(false);
        (st.hwnd, is_dir, Rc::clone(&st.gfx), st.material)
    };

    let entries = if item.is_some() {
        vec![
            GlassMenuEntry::Item {
                id: CMD_ITEM_OPEN,
                label: if is_dir { "进入文件夹" } else { "打开" }.to_string(),
            },
            GlassMenuEntry::Item {
                id: CMD_ITEM_RENAME,
                label: "重命名".to_string(),
            },
            GlassMenuEntry::Item {
                id: CMD_ITEM_REVEAL,
                label: "在资源管理器中显示".to_string(),
            },
            GlassMenuEntry::Separator,
            GlassMenuEntry::Item {
                id: CMD_ITEM_DELETE,
                label: "移至回收站".to_string(),
            },
        ]
    } else {
        vec![
            GlassMenuEntry::Item {
                id: CMD_BG_ADD_FILES,
                label: "导入文件...".to_string(),
            },
            GlassMenuEntry::Item {
                id: CMD_BG_ADD_FOLDERS,
                label: "导入文件夹...".to_string(),
            },
            GlassMenuEntry::Item {
                id: CMD_BG_NEW_FOLDER,
                label: "新建文件夹".to_string(),
            },
            GlassMenuEntry::Separator,
            GlassMenuEntry::Item {
                id: CMD_BG_OPEN_DIR,
                label: "打开独立存储目录".to_string(),
            },
            GlassMenuEntry::Item {
                id: CMD_BG_REFRESH,
                label: "刷新".to_string(),
            },
            GlassMenuEntry::Item {
                id: CMD_BG_RESET_ORDER,
                label: "恢复默认排序".to_string(),
            },
        ]
    };

    let cmd = show_glass_context_menu_at_cursor(gfx, material, entries);
    {
        let mut st = state.borrow_mut();
        st.modal_busy = false;
    }
    FG_HOOK_OPENED.with(|c| *c.borrow_mut() = Some(Instant::now()));
    set_fg_hook_modal(false);

    match cmd {
        CMD_ITEM_OPEN => {
            if let Some(idx) = item {
                let closed_cb = state.borrow_mut().activate_entry(idx);
                if let Some(cb) = closed_cb {
                    invoke_fg_event(&cb, FileGridEvent::Closed);
                }
            }
        }
        CMD_ITEM_RENAME => {
            let target = item.and_then(|i| state.borrow().entries.get(i).cloned());
            if let Some(entry) = target {
                set_fg_hook_modal(true);
                state.borrow_mut().modal_busy = true;
                let new_name_opt = prompt_rename_dialog(hwnd, &entry.name, entry.is_dir);
                if let Some(new_name) = new_name_opt {
                    let invalid = new_name.is_empty()
                        || new_name == "."
                        || new_name == ".."
                        || new_name.chars().any(|c| {
                            matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                                || c.is_control()
                        });
                    if !invalid {
                        if let Some(parent) = entry.path.parent() {
                            let dest = parent.join(&new_name);
                            if !dest.exists() && fs::rename(&entry.path, &dest).is_ok() {
                                let order_update = {
                                    let mut st = state.borrow_mut();
                                    if let Some(old_s) = entry.path.to_str() {
                                        st.icons.borrow_mut().invalidate(old_s);
                                    }
                                    let dir_key = st.current_dir_key();
                                    if let Some(list) = st.config.custom_order.get_mut(&dir_key) {
                                        for item_name in list.iter_mut() {
                                            if item_name.eq_ignore_ascii_case(&entry.name) {
                                                *item_name = new_name.clone();
                                            }
                                        }
                                    }
                                    st.reload_entries();
                                    st.paint();
                                    (st.config.custom_order.clone(), Rc::clone(&st.on_event))
                                };
                                invoke_fg_event(
                                    &order_update.1,
                                    FileGridEvent::OrderChanged(order_update.0),
                                );
                            }
                        }
                    }
                }
                activate_file_grid_foreground(hwnd);
                if let Ok(mut st) = state.try_borrow_mut() {
                    st.modal_busy = false;
                }
                FG_HOOK_OPENED.with(|c| *c.borrow_mut() = Some(Instant::now()));
                set_fg_hook_modal(false);
            }
        }
        CMD_ITEM_REVEAL => {
            let path = item.and_then(|i| {
                state
                    .borrow()
                    .entries
                    .get(i)
                    .and_then(|e| e.path.to_str().map(|s| s.to_string()))
            });
            if let Some(s) = path {
                reveal_in_explorer(&s);
            }
        }
        CMD_ITEM_DELETE => {
            let path = item.and_then(|i| state.borrow().entries.get(i).map(|e| e.path.clone()));
            if let Some(p) = path {
                if recycle_path(&p) {
                    let mut st = state.borrow_mut();
                    st.reload_entries();
                    st.paint();
                }
            }
        }
        CMD_BG_ADD_FILES => pick_and_import(state, false),
        CMD_BG_ADD_FOLDERS => pick_and_import(state, true),
        CMD_BG_NEW_FOLDER => state.borrow_mut().create_new_folder(),
        CMD_BG_OPEN_DIR => {
            let dir = state.borrow().current_dir.to_str().map(|s| s.to_string());
            if let Some(s) = dir {
                open_path(&s);
            }
        }
        CMD_BG_REFRESH => {
            let mut st = state.borrow_mut();
            st.reload_entries();
            st.paint();
        }
        CMD_BG_RESET_ORDER => {
            let order_update = {
                let mut st = state.borrow_mut();
                let dir_key = st.current_dir_key();
                st.config.custom_order.remove(&dir_key);
                st.reload_entries();
                st.paint();
                (st.config.custom_order.clone(), Rc::clone(&st.on_event))
            };
            invoke_fg_event(&order_update.1, FileGridEvent::OrderChanged(order_update.0));
        }
        _ => {
            // Re-focus File Grid if menu was dismissed via Esc/right-click inside
            if unsafe { IsWindowVisible(hwnd).as_bool() } {
                let mut pt = POINT::default();
                let mut wr = RECT::default();
                if unsafe { GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut wr).is_ok() }
                {
                    let inside = pt.x >= wr.left
                        && pt.x <= wr.right
                        && pt.y >= wr.top
                        && pt.y <= wr.bottom;
                    if inside {
                        unsafe {
                            let _ = SetForegroundWindow(hwnd);
                        }
                    }
                }
            }
        }
    }
}

fn unique_dest_path(dir: &Path, file_name: &std::ffi::OsStr) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let name_str = file_name.to_string_lossy();
    let (stem, ext) = match name_str.rfind('.') {
        Some(pos) if pos > 0 => (&name_str[..pos], Some(&name_str[pos..])),
        _ => (name_str.as_ref(), None),
    };
    for i in 2..10_000 {
        let next_name = match ext {
            Some(e) => format!("{} ({}){}", stem, i, e),
            None => format!("{} ({})", stem, i),
        };
        let next = dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{}_copy", name_str))
}

fn copy_entry(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_entry(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(src, dst)?;
        Ok(())
    }
}

fn move_entry(src: &Path, dst: &Path) -> std::io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Cross-volume fallback: copy then remove
            copy_entry(src, dst)?;
            if src.is_dir() {
                fs::remove_dir_all(src)
            } else {
                fs::remove_file(src)
            }
        }
    }
}

fn extract_dropped_paths(hdrop: HDROP) -> Vec<String> {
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
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<FileGridState>;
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
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_FG_OUTSIDE_CLICK => {
            let closed_cb = cloned.try_borrow_mut().ok().and_then(|mut st| {
                if !st.modal_busy && st.dragging_item.is_none() {
                    Some(st.hide_self())
                } else {
                    None
                }
            });
            if let Some(cb) = closed_cb {
                invoke_fg_event(&cb, FileGridEvent::Closed);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let cb = cloned.try_borrow_mut().ok().map(|mut st| st.hide_self());
                if let Some(cb) = cb {
                    invoke_fg_event(&cb, FileGridEvent::Closed);
                }
                return LRESULT(0);
            }
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Ok(mut st) = cloned.try_borrow_mut() {
                let inv = 96.0 / st.dpi;
                let dx = x * inv;
                let dy = y * inv;
                if st.hit_test_header(dx, dy).is_none() {
                    if let Some(idx) = st.hit_test_item(dx, dy) {
                        st.pressed_item = Some(idx);
                        st.press_pos_dip = (dx, dy);
                        st.drag_pos_dip = (dx, dy);
                        st.dragging_item = None;
                        st.drag_target_slot = None;
                        SetCapture(hwnd);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let Ok(mut st) = cloned.try_borrow_mut() else {
                return LRESULT(0);
            };
            let inv = 96.0 / st.dpi;
            let dx = x * inv;
            let dy = y * inv;

            if let Some(pi) = st.pressed_item {
                let dist = ((dx - st.press_pos_dip.0).powi(2) + (dy - st.press_pos_dip.1).powi(2))
                    .sqrt();
                if st.dragging_item.is_none() && dist >= DRAG_THRESHOLD_DIP {
                    st.dragging_item = Some(pi);
                }
            }
            if st.dragging_item.is_some() {
                st.drag_pos_dip = (dx, dy);
                st.drag_target_slot = st.drop_slot_for_point(dx, dy);
                st.paint();
                return LRESULT(0);
            }

            let next_btn = st.hit_test_header(dx, dy);
            let next_item = if next_btn.is_some() {
                None
            } else {
                st.hit_test_item(dx, dy)
            };
            if next_btn != st.hover_btn || next_item != st.hover_item {
                st.hover_btn = next_btn;
                st.hover_item = next_item;
                st.paint();
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let _ = ReleaseCapture();

            let drag_result = {
                let Ok(mut st) = cloned.try_borrow_mut() else {
                    return LRESULT(0);
                };
                let pressed = st.pressed_item.take();
                let dragged = st.dragging_item.take();
                let target = st.drag_target_slot.take();
                if let Some(from) = dragged {
                    let order_ev = if let Some(to) = target {
                        if from != to && from < st.entries.len() && to < st.entries.len() {
                            let moved = st.entries.remove(from);
                            st.entries.insert(to, moved);
                            Some(st.save_current_order())
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    st.paint();
                    Some(order_ev)
                } else {
                    let _ = pressed;
                    None
                }
            };
            if let Some(order_ev) = drag_result {
                if let Some((order, cb)) = order_ev {
                    invoke_fg_event(&cb, FileGridEvent::OrderChanged(order));
                }
                return LRESULT(0);
            }

            let (btn, item) = {
                let st = cloned.borrow();
                let inv = 96.0 / st.dpi;
                let dx = x * inv;
                let dy = y * inv;
                let btn = st.hit_test_header(dx, dy);
                let item = if btn.is_none() {
                    st.hit_test_item(dx, dy)
                } else {
                    None
                };
                (btn, item)
            };
            if let Some(btn) = btn {
                match btn {
                    HeaderBtn::AddFiles => pick_and_import(&cloned, false),
                    HeaderBtn::AddFolders => pick_and_import(&cloned, true),
                    HeaderBtn::Close => {
                        let cb = cloned.try_borrow_mut().ok().map(|mut st| st.hide_self());
                        if let Some(cb) = cb {
                            invoke_fg_event(&cb, FileGridEvent::Closed);
                        }
                    }
                    other => {
                        let ev = cloned
                            .try_borrow_mut()
                            .ok()
                            .and_then(|mut st| st.handle_header_click_nonmodal(other));
                        if let Some((scale, cb)) = ev {
                            invoke_fg_event(&cb, FileGridEvent::IconScaleChanged(scale));
                        }
                    }
                }
            } else if let Some(idx) = item {
                let closed_cb = cloned
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut st| st.activate_entry(idx));
                if let Some(cb) = closed_cb {
                    invoke_fg_event(&cb, FileGridEvent::Closed);
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let item = {
                let st = cloned.borrow();
                let inv = 96.0 / st.dpi;
                st.hit_test_item(x * inv, y * inv)
            };
            run_file_grid_context_menu(&cloned, item);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let ev = {
                let mut st = cloned.borrow_mut();
                if ctrl {
                    st.adjust_scale(if delta > 0 { 10 } else { -10 })
                } else {
                    st.scroll_y = (st.scroll_y - (delta as f32 / 120.0) * 48.0).clamp(0.0, st.max_scroll);
                    st.paint();
                    None
                }
            };
            if let Some((scale, cb)) = ev {
                invoke_fg_event(&cb, FileGridEvent::IconScaleChanged(scale));
            }
            return LRESULT(0);
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut c_void);
            let paths = extract_dropped_paths(hdrop);
            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let mut st = cloned.borrow_mut();
            if !paths.is_empty() {
                st.import_paths_internal(&paths, shift);
                st.reload_entries();
                st.paint();
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}
