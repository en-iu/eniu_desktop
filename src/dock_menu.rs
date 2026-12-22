use crate::config::DockMaterial;
use crate::shell::to_wide;
use crate::surface::{
    draw_glass_panel, draw_text, fill_rounded_rect, rgba, GraphicsEngine, LayeredSurface,
};
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsWindow, KillTimer, LoadCursorW, RegisterClassExW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, TranslateMessage, ASFW_ANY,
    CREATESTRUCTW, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MSG, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const MENU_CLASS: &str = "EniuDockGlassMenu";
const MENU_TIMER_ID: usize = 0x5201;
const MENU_WIDTH_DIP: f32 = 186.0;
const ROW_H_DIP: f32 = 32.0;
const SEP_H_DIP: f32 = 9.0;
const PAD_DIP: f32 = 8.0;

static MENU_HWND_RAW: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static ACTIVE_MENU: RefCell<Option<Rc<RefCell<MenuState>>>> = const { RefCell::new(None) };
}

pub fn active_menu_hwnd() -> Option<HWND> {
    let raw = MENU_HWND_RAW.load(Ordering::Relaxed);
    if raw != 0 {
        Some(HWND(raw as *mut c_void))
    } else {
        None
    }
}

/// Immediately closes and destroys any currently open Dock context menu so at most one exists.
pub fn close_active_menu() {
    let prev = ACTIVE_MENU.with(|slot| slot.borrow_mut().take());
    if let Some(prev_rc) = prev {
        let prev_hwnd = {
            let mut st = prev_rc.borrow_mut();
            st.done = true;
            st.hwnd
        };
        if !prev_hwnd.is_invalid() {
            let _ = MENU_HWND_RAW.compare_exchange(
                prev_hwnd.0 as isize,
                0,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            unsafe {
                if IsWindow(prev_hwnd).as_bool() {
                    let _ = KillTimer(prev_hwnd, MENU_TIMER_ID);
                    let _ = DestroyWindow(prev_hwnd);
                }
            }
        }
    }
}

#[derive(Clone)]
pub enum GlassMenuEntry {
    Item { id: u32, label: String },
    DisabledItem { label: String },
    Separator,
}

struct MenuState {
    hwnd: HWND,
    entries: Vec<GlassMenuEntry>,
    row_rects: Vec<Option<D2D_RECT_F>>,
    material: DockMaterial,
    dpi: f32,
    width_dip: f32,
    height_dip: f32,
    origin: POINT,
    hover: Option<usize>,
    selected_cmd: u32,
    opened_at: Instant,
    done: bool,
    surface: LayeredSurface,
    gfx: Rc<GraphicsEngine>,
}

/// Shows a topmost glass popup menu matching the Dock's material, positioned strictly above the Dock.
pub fn show_glass_context_menu(
    gfx: Rc<GraphicsEngine>,
    material: DockMaterial,
    entries: Vec<GlassMenuEntry>,
    dock_screen_rect: RECT,
) -> u32 {
    show_glass_context_menu_impl(gfx, material, entries, Some(dock_screen_rect))
}

/// Shows a topmost glass popup menu matching the Dock's material, positioned right at the cursor.
pub fn show_glass_context_menu_at_cursor(
    gfx: Rc<GraphicsEngine>,
    material: DockMaterial,
    entries: Vec<GlassMenuEntry>,
) -> u32 {
    show_glass_context_menu_impl(gfx, material, entries, None)
}

fn show_glass_context_menu_impl(
    gfx: Rc<GraphicsEngine>,
    material: DockMaterial,
    entries: Vec<GlassMenuEntry>,
    dock_screen_rect: Option<RECT>,
) -> u32 {
    if entries.is_empty() {
        return 0;
    }

    // Enforce strictly single context menu: dismiss any existing menu before opening a new one
    close_active_menu();

    let mut row_rects = Vec::with_capacity(entries.len());
    let mut y = PAD_DIP + 2.0;
    for e in &entries {
        match e {
            GlassMenuEntry::Item { .. } | GlassMenuEntry::DisabledItem { .. } => {
                row_rects.push(Some(D2D_RECT_F {
                    left: PAD_DIP,
                    top: y,
                    right: MENU_WIDTH_DIP - PAD_DIP,
                    bottom: y + ROW_H_DIP,
                }));
                y += ROW_H_DIP;
            }
            GlassMenuEntry::Separator => {
                row_rects.push(None);
                y += SEP_H_DIP;
            }
        }
    }
    let height_dip = y + PAD_DIP + 4.0;

    let cls = to_wide(MENU_CLASS);
    let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
        return 0;
    };
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(menu_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }

    let state = Rc::new(RefCell::new(MenuState {
        hwnd: HWND::default(),
        entries,
        row_rects,
        material,
        dpi: 96.0,
        width_dip: MENU_WIDTH_DIP,
        height_dip,
        origin: POINT { x: 0, y: 0 },
        hover: None,
        selected_cmd: 0,
        opened_at: Instant::now(),
        done: false,
        surface: LayeredSurface::new(),
        gfx,
    }));

    let ptr = Rc::into_raw(Rc::clone(&state)) as *const c_void;
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            HWND::default(),
            None,
            hinst,
            Some(ptr),
        )
    }) else {
        unsafe {
            let _ = Rc::from_raw(ptr as *const RefCell<MenuState>);
        }
        return 0;
    };

    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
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

    {
        let mut st = state.borrow_mut();
        st.hwnd = hwnd;
        let raw_dpi = unsafe { GetDpiForWindow(hwnd) };
        st.dpi = if raw_dpi >= 72 { raw_dpi as f32 } else { 96.0 };
        let scale = st.dpi / 96.0;
        let px_w = (st.width_dip * scale).round() as i32;
        let px_h = (st.height_dip * scale).round() as i32;
        let margin = (8.0 * scale).round() as i32;

        let (x_pos, y_pos) = if let Some(bar_rect) = dock_screen_rect {
            // Place menu cleanly above the Dock bar (and strictly topmost in Z-order above the Dock)
            let gap = (8.0 * scale).round() as i32;
            let preferred_y = (pt.y - px_h - gap).min(bar_rect.top - px_h - gap);
            let y_pos = if preferred_y >= work.top + margin {
                preferred_y
            } else {
                (bar_rect.bottom + gap)
                    .max(pt.y + gap)
                    .min((work.bottom - px_h - margin).max(work.top))
            };
            let x_pos = (pt.x - px_w / 2)
                .clamp(work.left + margin, (work.right - px_w - margin).max(work.left));
            (x_pos, y_pos)
        } else {
            // Place menu cleanly at cursor (flipping left/up if near screen edge)
            let x_pos = if pt.x + px_w <= work.right - margin {
                pt.x
            } else {
                (pt.x - px_w).max(work.left + margin)
            };
            let y_pos = if pt.y + px_h <= work.bottom - margin {
                pt.y
            } else {
                (pt.y - px_h).max(work.top + margin)
            };
            (
                x_pos.clamp(work.left + margin, (work.right - px_w - margin).max(work.left)),
                y_pos.clamp(work.top + margin, (work.bottom - px_h - margin).max(work.top)),
            )
        };
        st.origin = POINT { x: x_pos, y: y_pos };
        st.paint();
    }

    ACTIVE_MENU.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&state)));
    MENU_HWND_RAW.store(hwnd.0 as isize, Ordering::Relaxed);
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
        let _ = SetTimer(hwnd, MENU_TIMER_ID, 60, None);
    }

    // Modal loop until selection or dismissal
    let mut msg = MSG::default();
    while !state.borrow().done {
        let ok = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
        if ok.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    ACTIVE_MENU.with(|slot| {
        let is_self = slot
            .borrow()
            .as_ref()
            .map(|cur| Rc::ptr_eq(cur, &state))
            .unwrap_or(false);
        if is_self {
            *slot.borrow_mut() = None;
        }
    });
    let _ = MENU_HWND_RAW.compare_exchange(
        hwnd.0 as isize,
        0,
        Ordering::Relaxed,
        Ordering::Relaxed,
    );

    let result = state.borrow().selected_cmd;
    unsafe {
        if IsWindow(hwnd).as_bool() {
            let _ = KillTimer(hwnd, MENU_TIMER_ID);
            let _ = DestroyWindow(hwnd);
        }
    }
    result
}

impl MenuState {
    fn paint(&mut self) {
        let scale = self.dpi / 96.0;
        let px_w = (self.width_dip * scale).round().max(1.0) as u32;
        let px_h = (self.height_dip * scale).round().max(1.0) as u32;
        let gfx = Rc::clone(&self.gfx);
        let Ok(rt) = self.surface.ensure_size(&gfx, px_w, px_h, self.dpi) else {
            return;
        };
        let rt = rt.clone();
        let fmt = gfx.text_format_medium(12.5, false).ok();

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            // Match the Dock's glass material (fall back to Frosted when Dock is fully Transparent for readability)
            let mat = if self.material == DockMaterial::Transparent {
                DockMaterial::Frosted
            } else {
                self.material
            };
            draw_glass_panel(
                &rt,
                D2D_RECT_F {
                    left: 3.0,
                    top: 3.0,
                    right: self.width_dip - 3.0,
                    bottom: self.height_dip - 5.0,
                },
                14.0,
                mat,
            );

            let mut sep_y = PAD_DIP + 2.0;
            for (i, entry) in self.entries.iter().enumerate() {
                match entry {
                    GlassMenuEntry::Item { label, .. } => {
                        if let Some(r) = self.row_rects[i] {
                            if self.hover == Some(i) {
                                fill_rounded_rect(&rt, r, 8.0, rgba(255, 255, 255, 0.16));
                            }
                            if let Some(f) = &fmt {
                                draw_text(
                                    &rt,
                                    label,
                                    f,
                                    D2D_RECT_F {
                                        left: r.left + 10.0,
                                        top: r.top,
                                        right: r.right - 8.0,
                                        bottom: r.bottom,
                                    },
                                    rgba(248, 250, 252, 0.96),
                                );
                            }
                        }
                        sep_y += ROW_H_DIP;
                    }
                    GlassMenuEntry::DisabledItem { label } => {
                        if let Some(r) = self.row_rects[i] {
                            if let Some(f) = &fmt {
                                draw_text(
                                    &rt,
                                    label,
                                    f,
                                    D2D_RECT_F {
                                        left: r.left + 10.0,
                                        top: r.top,
                                        right: r.right - 8.0,
                                        bottom: r.bottom,
                                    },
                                    rgba(148, 163, 184, 0.48),
                                );
                            }
                        }
                        sep_y += ROW_H_DIP;
                    }
                    GlassMenuEntry::Separator => {
                        let ly = sep_y + SEP_H_DIP * 0.5;
                        fill_rounded_rect(
                            &rt,
                            D2D_RECT_F {
                                left: PAD_DIP + 6.0,
                                top: ly - 0.5,
                                right: self.width_dip - PAD_DIP - 6.0,
                                bottom: ly + 0.5,
                            },
                            0.5,
                            rgba(255, 255, 255, 0.16),
                        );
                        sep_y += SEP_H_DIP;
                    }
                }
            }

            let _ = rt.EndDraw(None, None);
        }

        self.surface.present(self.hwnd, self.origin);
    }

    fn hit_test(&self, dip_x: f32, dip_y: f32) -> Option<usize> {
        for (i, rect_opt) in self.row_rects.iter().enumerate() {
            if matches!(self.entries.get(i), Some(GlassMenuEntry::DisabledItem { .. })) {
                continue;
            }
            if let Some(r) = rect_opt {
                if dip_x >= r.left && dip_x <= r.right && dip_y >= r.top && dip_y <= r.bottom {
                    return Some(i);
                }
            }
        }
        None
    }
}

unsafe extern "system" fn menu_wnd_proc(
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
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<MenuState>;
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
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            if let Ok(mut st) = cloned.try_borrow_mut() {
                if !active && st.opened_at.elapsed().as_millis() >= 180 {
                    st.done = true;
                }
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == MENU_TIMER_ID {
                if let Ok(mut st) = cloned.try_borrow_mut() {
                    if st.opened_at.elapsed().as_millis() >= 180 {
                        let ldown = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
                        let rdown = (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0;
                        if ldown || rdown {
                            let mut pt = POINT::default();
                            let mut wr = RECT::default();
                            if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut wr).is_ok()
                            {
                                let inside = pt.x >= wr.left
                                    && pt.x <= wr.right
                                    && pt.y >= wr.top
                                    && pt.y <= wr.bottom;
                                if !inside {
                                    st.done = true;
                                }
                            }
                        }
                    }
                }
                return LRESULT(0);
            }
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                if let Ok(mut st) = cloned.try_borrow_mut() {
                    st.done = true;
                }
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Ok(mut st) = cloned.try_borrow_mut() {
                let inv = 96.0 / st.dpi;
                let next = st.hit_test(x * inv, y * inv);
                if next != st.hover {
                    st.hover = next;
                    st.paint();
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Ok(mut st) = cloned.try_borrow_mut() {
                if msg == WM_RBUTTONUP && st.opened_at.elapsed().as_millis() < 150 {
                    return LRESULT(0);
                }
                let inv = 96.0 / st.dpi;
                if let Some(idx) = st.hit_test(x * inv, y * inv) {
                    if let Some(GlassMenuEntry::Item { id, .. }) = st.entries.get(idx) {
                        st.selected_cmd = *id;
                    }
                }
                st.done = true;
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}
