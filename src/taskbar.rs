use crate::config::{app_data_dir, atomic_write, install_dir, taskbar_recovery_path, TaskbarConfig};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, BOOL, COLORREF, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, GetProcessTimes, OpenEventW, OpenProcess,
    QueryFullProcessImageNameW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    INFINITE, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    SYNCHRONIZATION_ACCESS_RIGHTS,
};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetLayeredWindowAttributes, GetPropW,
    GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostMessageW,
    RemovePropW, SendMessageTimeoutW, SetLayeredWindowAttributes, SetPropW, SetWindowLongPtrW,
    SetWindowPos, SetWindowsHookExW, ShowWindowAsync, UnhookWindowsHookEx, GWL_EXSTYLE, HOOKPROC,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SMTO_ABORTIFHUNG, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_SHOWNA,
    WH_CALLWNDPROC, WM_APP, WM_NULL, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

const OWNER_MARK: &[u16] = &[
    b'L' as u16, b'u' as u16, b'm' as u16, b'e' as u16, b'R' as u16, b'u' as u16, b's' as u16,
    b't' as u16, b'.' as u16, b'T' as u16, b'a' as u16, b's' as u16, b'k' as u16, b'b' as u16,
    b'a' as u16, b'r' as u16, b'.' as u16, b'H' as u16, b'i' as u16, b'd' as u16, b'd' as u16,
    b'e' as u16, b'n' as u16, 0,
];

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;
type GetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_TRANSPARENTGRADIENT: u32 = 2;

const TAP_SHARED_MAGIC: u32 = 0x454E_4955;
const TAP_SHARED_VERSION: u32 = 2;
const WM_TAP_APPLY: u32 = WM_APP + 0x55;
const MAX_TAP_THREADS: usize = 8;

pub const TASKBAR_GUARD_FLAG: &str = "--taskbar-guard";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn taskbar_guard_stop_event_name(parent_pid: u32) -> Vec<u16> {
    format!("Local\\Eniu.TaskbarGuard.Stop.{}\0", parent_pid)
        .encode_utf16()
        .collect()
}

/// Immediately and unconditionally restores all Windows taskbar windows to a visible,
/// non-auto-hidden, opaque state. Safe to invoke on normal exit, Rust panic hooks,
/// Win32 unhandled exception filters, and from the `--taskbar-guard` watchdog process.
pub fn emergency_restore_taskbar_visible() {
    set_auto_hide(false);
    let (_, set_wca) = load_wca_procs();
    for hwnd in find_explorer_taskbars() {
        force_show_taskbar_window(hwnd);
        if let Some(set_fn) = set_wca {
            let mut accent = AccentPolicy {
                accent_state: ACCENT_DISABLED,
                ..Default::default()
            };
            let mut data = WindowCompositionAttribData {
                attrib: WCA_ACCENT_POLICY,
                pv_data: (&mut accent as *mut AccentPolicy).cast::<c_void>(),
                cb_data: std::mem::size_of::<AccentPolicy>(),
            };
            unsafe {
                let _ = set_fn(hwnd, &mut data);
            }
        }
    }
    let mut tap = TapClient::new();
    tap.set_transparent(false, true);
    let _ = fs::remove_file(taskbar_recovery_path());
}

/// Ultra-lightweight watchdog entry point (`eniu.exe --taskbar-guard <parent_pid>`).
/// Only runs while the taskbar is actively hidden. Blocks in the kernel waiting for either
/// the stop event (taskbar shown / normal exit) or parent process death (crash / hard kill).
/// If the parent dies unexpectedly, immediately restores the taskbar to visible and exits.
pub fn run_taskbar_guard(args: &[String]) {
    let Some(parent_pid) = args.first().and_then(|s| s.parse::<u32>().ok()) else {
        return;
    };
    if parent_pid == 0 {
        return;
    }

    let parent_handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) } {
        Ok(h) => h,
        Err(_) => {
            emergency_restore_taskbar_visible();
            return;
        }
    };

    let stop_name = taskbar_guard_stop_event_name(parent_pid);
    let stop_event = unsafe {
        OpenEventW(
            SYNCHRONIZATION_ACCESS_RIGHTS(PROCESS_SYNCHRONIZE.0),
            false,
            PCWSTR(stop_name.as_ptr()),
        )
        .ok()
    };

    // Trim guard working set to < 1 MB immediately; WaitForMultipleObjects uses 0% CPU.
    unsafe {
        let _ = windows::Win32::System::Memory::SetProcessWorkingSetSizeEx(
            windows::Win32::System::Threading::GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            windows::Win32::System::Memory::SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }

    let should_restore = if let Some(ev) = stop_event {
        let handles = [parent_handle, ev];
        let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        unsafe {
            let _ = CloseHandle(ev);
        }
        waited == WAIT_OBJECT_0
    } else {
        let waited = unsafe { WaitForSingleObject(parent_handle, INFINITE) };
        waited == WAIT_OBJECT_0
    };

    unsafe {
        let _ = CloseHandle(parent_handle);
    }

    if should_restore {
        emergency_restore_taskbar_visible();
    }
}

#[repr(C)]
struct TapSharedState {
    magic: AtomicU32,
    version: AtomicU32,
    desired_transparent: AtomicU32,
    owner_pid: AtomicU32,
    tap_hwnds: [AtomicIsize; MAX_TAP_THREADS],
    applied_counts: [AtomicU32; MAX_TAP_THREADS],
    last_hr: AtomicU32,
    stage: AtomicU32,
}

struct TapClient {
    explorer_pid: u32,
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    failed_pid: u32,
    last_sent_pid: u32,
    last_sent_transparent: Option<bool>,
}

impl TapClient {
    fn new() -> Self {
        Self {
            explorer_pid: 0,
            mapping: HANDLE::default(),
            view: MEMORY_MAPPED_VIEW_ADDRESS::default(),
            failed_pid: 0,
            last_sent_pid: 0,
            last_sent_transparent: None,
        }
    }

    fn close_shared(&mut self) {
        unsafe {
            if !self.view.Value.is_null() {
                let _ = UnmapViewOfFile(self.view);
                self.view = MEMORY_MAPPED_VIEW_ADDRESS::default();
            }
            if !self.mapping.is_invalid() {
                let _ = CloseHandle(self.mapping);
                self.mapping = HANDLE::default();
            }
        }
        self.explorer_pid = 0;
    }

    fn ensure_shared(&mut self, explorer_pid: u32) -> Option<&TapSharedState> {
        if explorer_pid == 0 {
            return None;
        }
        if self.explorer_pid != explorer_pid || self.view.Value.is_null() {
            self.close_shared();
            let name: Vec<u16> = format!("Local\\Eniu.TaskbarTap.v4.{}\0", explorer_pid)
                .encode_utf16()
                .collect();
            unsafe {
                let mapping = CreateFileMappingW(
                    HANDLE(-1isize as *mut c_void),
                    None,
                    PAGE_READWRITE,
                    0,
                    std::mem::size_of::<TapSharedState>() as u32,
                    PCWSTR(name.as_ptr()),
                )
                .ok()?;
                let view = MapViewOfFile(
                    mapping,
                    FILE_MAP_ALL_ACCESS,
                    0,
                    0,
                    std::mem::size_of::<TapSharedState>(),
                );
                if view.Value.is_null() {
                    let _ = CloseHandle(mapping);
                    return None;
                }
                let st = &*(view.Value as *const TapSharedState);
                st.magic.store(TAP_SHARED_MAGIC, Ordering::Release);
                st.version.store(TAP_SHARED_VERSION, Ordering::Release);
                self.explorer_pid = explorer_pid;
                self.mapping = mapping;
                self.view = view;
            }
        }
        Some(unsafe { &*(self.view.Value as *const TapSharedState) })
    }

    fn collect_live_hwnds(st: &TapSharedState) -> Vec<HWND> {
        let mut out = Vec::new();
        for slot in &st.tap_hwnds {
            let raw = slot.load(Ordering::Acquire);
            if raw != 0 {
                let h = HWND(raw as *mut c_void);
                if unsafe { IsWindow(h).as_bool() } {
                    out.push(h);
                }
            }
        }
        out
    }

    fn set_transparent(&mut self, transparent: bool, synchronous_restore: bool) {
        let Some((tray_hwnd, explorer_pid, tray_tid)) = find_xaml_tray() else {
            return;
        };
        let failed_pid = self.failed_pid;
        let already_same = self.last_sent_pid == explorer_pid
            && self.last_sent_transparent == Some(transparent)
            && !synchronous_restore;

        let mut hwnds = {
            let Some(st) = self.ensure_shared(explorer_pid) else {
                return;
            };
            let live = Self::collect_live_hwnds(st);
            if already_same && !live.is_empty() {
                return;
            }
            let my_pid = unsafe { GetCurrentProcessId() };
            st.owner_pid.store(my_pid, Ordering::Release);
            st.desired_transparent
                .store(if transparent { 1 } else { 0 }, Ordering::Release);
            live
        };

        if hwnds.is_empty() && transparent && failed_pid != explorer_pid {
            let injected = inject_tap_dll(tray_hwnd, explorer_pid, tray_tid);
            if injected {
                if let Some(st) = self.ensure_shared(explorer_pid) {
                    hwnds = Self::collect_live_hwnds(st);
                }
            }
            if hwnds.is_empty() {
                // Prevent repeated synchronous UI-thread waits if TAP did not bind on this Explorer PID
                self.failed_pid = explorer_pid;
            }
        }

        if !hwnds.is_empty() {
            self.last_sent_pid = explorer_pid;
            self.last_sent_transparent = Some(transparent);
        }

        for tap_hwnd in hwnds {
            unsafe {
                if synchronous_restore && !transparent {
                    let mut _res = 0usize;
                    let _ = SendMessageTimeoutW(
                        tap_hwnd,
                        WM_TAP_APPLY,
                        WPARAM(0),
                        LPARAM(0),
                        SMTO_ABORTIFHUNG,
                        600,
                        Some(&mut _res),
                    );
                } else {
                    let _ = PostMessageW(tap_hwnd, WM_TAP_APPLY, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    #[cfg(test)]
    fn diagnostics(&mut self) -> (u32, u32, u32, isize) {
        let Some((_, explorer_pid, _)) = find_xaml_tray() else {
            return (0, 0, 0, 0);
        };
        let Some(st) = self.ensure_shared(explorer_pid) else {
            return (0, 0, 0, 0);
        };
        let total_applied: u32 = st
            .applied_counts
            .iter()
            .map(|c| c.load(Ordering::Acquire))
            .sum();
        let first_hwnd = Self::collect_live_hwnds(st)
            .first()
            .map(|h| h.0 as isize)
            .unwrap_or(0);
        (
            st.stage.load(Ordering::Acquire),
            total_applied,
            st.last_hr.load(Ordering::Acquire),
            first_hwnd,
        )
    }
}

impl Drop for TapClient {
    fn drop(&mut self) {
        self.close_shared();
    }
}

fn find_xaml_tray() -> Option<(HWND, u32, u32)> {
    let tray_cls: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
    let bridge_cls: Vec<u16> = "Windows.UI.Composition.DesktopWindowContentBridge\0"
        .encode_utf16()
        .collect();
    unsafe {
        let tray = FindWindowW(PCWSTR(tray_cls.as_ptr()), PCWSTR::null()).ok()?;
        let has_xaml =
            FindWindowExW(tray, HWND::default(), PCWSTR(bridge_cls.as_ptr()), PCWSTR::null())
                .is_ok();
        if !has_xaml {
            return None;
        }
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(tray, Some(&mut pid));
        if pid == 0 || tid == 0 {
            return None;
        }
        Some((tray, pid, tid))
    }
}

fn locate_source_tap_dll() -> Option<PathBuf> {
    let name = "eniu_taskbar_tap.dll";
    let mut cur = install_dir();
    for _ in 0..5 {
        let cand = cur.join(name);
        if cand.exists() {
            return Some(cand);
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent.to_path_buf();
    }
    None
}

fn stage_tap_dll() -> Option<PathBuf> {
    let src = locate_source_tap_dll()?;
    let cache_dir = app_data_dir();
    let _ = fs::create_dir_all(&cache_dir);
    let dst = cache_dir.join("eniu_taskbar_tap_v4.dll");
    let need_copy = match (fs::metadata(&src), fs::metadata(&dst)) {
        (Ok(sm), Ok(dm)) => sm.len() != dm.len() || sm.modified().ok() > dm.modified().ok(),
        (Ok(_), Err(_)) => true,
        _ => false,
    };
    if need_copy {
        // Ignore sharing violation if explorer.exe already holds the staged DLL open
        let _ = fs::copy(&src, &dst);
    }
    if dst.exists() {
        Some(dst)
    } else {
        Some(src)
    }
}

fn inject_tap_dll(tray_hwnd: HWND, explorer_pid: u32, tray_tid: u32) -> bool {
    let Some(dll_path) = stage_tap_dll() else {
        return false;
    };
    let dll_w: Vec<u16> = dll_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let event_name: Vec<u16> = format!("Local\\Eniu.TaskbarTap.Ready.v4.{}\0", explorer_pid)
        .encode_utf16()
        .collect();

    unsafe {
        let Ok(ready_ev) = CreateEventW(None, true, false, PCWSTR(event_name.as_ptr())) else {
            return false;
        };
        let _ = ResetEvent(ready_ev);

        let Ok(hmod) = LoadLibraryW(PCWSTR(dll_w.as_ptr())) else {
            let _ = CloseHandle(ready_ev);
            return false;
        };
        let Some(proc_addr) = GetProcAddress(hmod, windows::core::s!("EniuTaskbarHookProc")) else {
            let _ = FreeLibrary(hmod);
            let _ = CloseHandle(ready_ev);
            return false;
        };
        let hook_proc: HOOKPROC = Some(std::mem::transmute(proc_addr));
        let Ok(hook) = SetWindowsHookExW(WH_CALLWNDPROC, hook_proc, hmod, tray_tid) else {
            let _ = FreeLibrary(hmod);
            let _ = CloseHandle(ready_ev);
            return false;
        };

        // Wake Explorer's UI thread so WH_CALLWNDPROC loads the TAP DLL immediately
        let mut _res = 0usize;
        let _ = SendMessageTimeoutW(
            tray_hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut _res),
        );

        let wait = WaitForSingleObject(ready_ev, 1500);
        let _ = UnhookWindowsHookEx(hook);
        let _ = FreeLibrary(hmod);
        let _ = CloseHandle(ready_ev);

        if wait.0 != 0 {
            return false;
        }
        // Give XAML's initial OnVisualTreeChange callbacks a brief moment to register BackgroundFill
        std::thread::sleep(std::time::Duration::from_millis(60));
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedTaskbar {
    hwnd: isize,
    pid: u32,
    process_created: u64,
    ex_style: u32,
    color_key: u32,
    alpha: u8,
    layered_flags: u32,
    visible: bool,
    accent_state: u32,
    accent_flags: u32,
    accent_color: u32,
    accent_anim: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RecoveryJournal {
    owns_auto_hide: bool,
    original_auto_hide: bool,
    taskbars: Vec<SavedTaskbar>,
}

pub struct TaskbarManager {
    config: TaskbarConfig,
    journal: RecoveryJournal,
    set_wca: Option<SetWindowCompositionAttributeFn>,
    get_wca: Option<GetWindowCompositionAttributeFn>,
    tap: TapClient,
    applied_hidden: bool,
    applied_transparent: bool,
    guard_stop_event: HANDLE,
    guard_active: bool,
}

impl TaskbarManager {
    pub fn new(config: TaskbarConfig) -> Self {
        let (get_wca, set_wca) = load_wca_procs();
        let mut mgr = Self {
            config,
            journal: RecoveryJournal::default(),
            set_wca,
            get_wca,
            tap: TapClient::new(),
            applied_hidden: false,
            applied_transparent: false,
            guard_stop_event: HANDLE::default(),
            guard_active: false,
        };
        mgr.recover_from_disk_and_orphans();
        mgr
    }

    #[cfg(test)]
    pub fn tap_diagnostics(&mut self) -> (u32, u32, u32, isize) {
        self.tap.diagnostics()
    }

    pub fn apply(&mut self, config: TaskbarConfig) {
        self.config = config;
        if !self.config.enabled {
            self.restore_all();
            return;
        }

        if self.config.fully_hidden {
            self.apply_fully_hidden();
        } else {
            // Ensure visible first, then apply transparency if enabled
            self.restore_visibility_and_autohide();
            if self.config.transparent {
                self.apply_transparent();
            } else {
                self.restore_appearance();
            }
        }
    }

    /// Re-asserts current taskbar mode (e.g. after Explorer restarts, display changes,
    /// or Windows resets taskbar accent policy on foreground/theme change).
    pub fn refresh(&mut self) {
        if !self.config.enabled {
            return;
        }
        if self.config.fully_hidden {
            self.apply_fully_hidden();
        } else if self.config.transparent {
            self.apply_transparent();
        }
    }

    pub fn toggle_hidden(&mut self) -> bool {
        if !self.config.enabled {
            self.config.enabled = true;
            self.config.fully_hidden = true;
        } else {
            self.config.fully_hidden = !self.config.fully_hidden;
        }
        let cfg = self.config.clone();
        self.apply(cfg);
        if !self.config.fully_hidden {
            // Guarantee taskbar is genuinely visible on screen even if auto-hide was left enabled
            set_auto_hide(false);
            for hwnd in find_explorer_taskbars() {
                force_show_taskbar_window(hwnd);
            }
            if self.config.transparent {
                self.apply_transparent();
            }
        }
        self.config.fully_hidden
    }

    pub fn is_fully_hidden(&self) -> bool {
        self.config.enabled && self.config.fully_hidden
    }

    pub fn config(&self) -> &TaskbarConfig {
        &self.config
    }

    fn ensure_crash_guard_running(&mut self) {
        if self.guard_active {
            return;
        }
        let my_pid = unsafe { GetCurrentProcessId() };
        let ev_name = taskbar_guard_stop_event_name(my_pid);
        if self.guard_stop_event.is_invalid() {
            if let Ok(ev) = unsafe { CreateEventW(None, true, false, PCWSTR(ev_name.as_ptr())) } {
                self.guard_stop_event = ev;
            }
        } else {
            unsafe {
                let _ = ResetEvent(self.guard_stop_event);
            }
        }
        // Only spawn guard from real eniu.exe binary (skip during `cargo test` unit test runner)
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let is_eniu_bin = exe
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.eq_ignore_ascii_case("eniu.exe"))
            .unwrap_or(false);
        if !is_eniu_bin {
            return;
        }
        if Command::new(exe)
            .creation_flags(CREATE_NO_WINDOW)
            .arg(TASKBAR_GUARD_FLAG)
            .arg(my_pid.to_string())
            .spawn()
            .is_ok()
        {
            self.guard_active = true;
        }
    }

    fn stop_crash_guard(&mut self) {
        if !self.guard_stop_event.is_invalid() {
            unsafe {
                let _ = SetEvent(self.guard_stop_event);
            }
        }
        self.guard_active = false;
    }

    pub fn restore_all(&mut self) {
        // On exit (or disable), ALWAYS guarantee the Windows taskbar is genuinely visible
        // (never trapped hidden or stuck in ABS_AUTOHIDE).
        self.restore_visibility_and_autohide();
        set_auto_hide(false);
        for hwnd in find_explorer_taskbars() {
            force_show_taskbar_window(hwnd);
        }
        self.restore_appearance();
        self.applied_hidden = false;
        self.applied_transparent = false;
        self.journal = RecoveryJournal::default();
        let _ = fs::remove_file(taskbar_recovery_path());
        self.stop_crash_guard();
    }

    fn recover_from_disk_and_orphans(&mut self) {
        let path = taskbar_recovery_path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(saved) = serde_json::from_str::<RecoveryJournal>(&text) {
                self.journal = saved;
                self.restore_all();
            }
        }
        repair_orphan_hidden_taskbars();
    }

    fn save_journal(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.journal) {
            let _ = atomic_write(&taskbar_recovery_path(), json.as_bytes());
        }
    }

    fn ensure_journaled_taskbars(&mut self) -> Vec<HWND> {
        let found = find_explorer_taskbars();
        let mut changed = false;
        for hwnd in &found {
            if let Some(info) = capture_taskbar(*hwnd, self.get_wca) {
                let already = self.journal.taskbars.iter().any(|t| {
                    t.hwnd == info.hwnd
                        && t.pid == info.pid
                        && t.process_created == info.process_created
                });
                if !already {
                    self.journal.taskbars.push(info);
                    changed = true;
                }
            }
        }
        if changed {
            self.save_journal();
        }
        found
    }

    fn apply_fully_hidden(&mut self) {
        if !self.journal.owns_auto_hide {
            if let Some(orig) = read_auto_hide() {
                self.journal.owns_auto_hide = true;
                self.journal.original_auto_hide = orig;
                self.save_journal();
            }
        }
        self.ensure_crash_guard_running();
        let taskbars = self.ensure_journaled_taskbars();
        if !read_auto_hide().unwrap_or(false) {
            set_auto_hide(true);
        }
        for hwnd in taskbars {
            hide_taskbar_window(hwnd);
        }
        self.applied_hidden = true;
        self.applied_transparent = false;
    }

    fn restore_visibility_and_autohide(&mut self) {
        // Turn off ABS_AUTOHIDE *first* so Explorer brings Shell_TrayWnd back onto screen
        if self.journal.owns_auto_hide {
            set_auto_hide(self.journal.original_auto_hide);
            self.journal.owns_auto_hide = false;
            self.save_journal();
        } else if read_auto_hide().unwrap_or(false) && self.applied_hidden {
            set_auto_hide(false);
        }

        for saved in &self.journal.taskbars {
            let hwnd = HWND(saved.hwnd as *mut c_void);
            if matches_saved_identity(hwnd, saved) {
                restore_taskbar_visibility(hwnd, saved);
            }
        }
        // Also ensure every live Explorer taskbar window is unhidden & opaque
        for hwnd in find_explorer_taskbars() {
            let marked = unsafe { !GetPropW(hwnd, PCWSTR(OWNER_MARK.as_ptr())).is_invalid() };
            if marked || looks_hidden(hwnd) || unsafe { !IsWindowVisible(hwnd).as_bool() } {
                force_show_taskbar_window(hwnd);
            }
        }
        self.applied_hidden = false;
        self.stop_crash_guard();
    }

    fn apply_transparent(&mut self) {
        let taskbars = self.ensure_journaled_taskbars();
        if let Some(set_wca) = self.set_wca {
            let mut accent = AccentPolicy {
                accent_state: ACCENT_ENABLE_TRANSPARENTGRADIENT,
                accent_flags: 2,
                gradient_color: 0x0000_0000,
                animation_id: 0,
            };
            for hwnd in taskbars {
                let mut data = WindowCompositionAttribData {
                    attrib: WCA_ACCENT_POLICY,
                    pv_data: (&mut accent as *mut AccentPolicy).cast::<c_void>(),
                    cb_data: std::mem::size_of::<AccentPolicy>(),
                };
                unsafe {
                    let _ = set_wca(hwnd, &mut data);
                }
            }
        }
        // On Windows 11 XAML taskbar, zero out BackgroundFill & BackgroundStroke opacity via pure-Rust TAP
        self.tap.set_transparent(true, false);
        self.applied_transparent = true;
    }

    fn restore_appearance(&mut self) {
        // Restore Windows 11 XAML taskbar BackgroundFill & BackgroundStroke opacity synchronously
        self.tap.set_transparent(false, true);
        let Some(set_wca) = self.set_wca else {
            self.applied_transparent = false;
            return;
        };
        for saved in &self.journal.taskbars {
            let hwnd = HWND(saved.hwnd as *mut c_void);
            if !matches_saved_identity(hwnd, saved) {
                continue;
            }
            let mut accent = AccentPolicy {
                accent_state: saved.accent_state,
                accent_flags: saved.accent_flags,
                gradient_color: saved.accent_color,
                animation_id: saved.accent_anim,
            };
            let mut data = WindowCompositionAttribData {
                attrib: WCA_ACCENT_POLICY,
                pv_data: (&mut accent as *mut AccentPolicy).cast::<c_void>(),
                cb_data: std::mem::size_of::<AccentPolicy>(),
            };
            unsafe {
                let _ = set_wca(hwnd, &mut data);
            }
        }
        self.applied_transparent = false;
    }
}

impl Drop for TaskbarManager {
    fn drop(&mut self) {
        self.restore_all();
        if !self.guard_stop_event.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.guard_stop_event);
            }
            self.guard_stop_event = HANDLE::default();
        }
    }
}

fn load_wca_procs() -> (
    Option<GetWindowCompositionAttributeFn>,
    Option<SetWindowCompositionAttributeFn>,
) {
    unsafe {
        let user32_name: Vec<u16> = "user32.dll\0".encode_utf16().collect();
        let Ok(module) = GetModuleHandleW(PCWSTR(user32_name.as_ptr())) else {
            return (None, None);
        };
        let get = GetProcAddress(module, windows::core::s!("GetWindowCompositionAttribute"))
            .map(|f| std::mem::transmute::<_, GetWindowCompositionAttributeFn>(f));
        let set = GetProcAddress(module, windows::core::s!("SetWindowCompositionAttribute"))
            .map(|f| std::mem::transmute::<_, SetWindowCompositionAttributeFn>(f));
        (get, set)
    }
}

fn is_taskbar_class(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&buf[..len as usize]);
    name == "Shell_TrayWnd" || name == "Shell_SecondaryTrayWnd"
}

fn explorer_identity(hwnd: HWND) -> Option<(u32, u64)> {
    if !is_taskbar_class(hwnd) {
        return None;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? };
    let mut path_buf = [0u16; 1024];
    let mut size = path_buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(path_buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok()
    };
    let mut birth = windows::Win32::Foundation::FILETIME::default();
    let mut exit = windows::Win32::Foundation::FILETIME::default();
    let mut kernel = windows::Win32::Foundation::FILETIME::default();
    let mut user = windows::Win32::Foundation::FILETIME::default();
    let times_ok = unsafe { GetProcessTimes(process, &mut birth, &mut exit, &mut kernel, &mut user).is_ok() };
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(process);
    }
    if !ok || !times_ok {
        return None;
    }
    let full = String::from_utf16_lossy(&path_buf[..size as usize]);
    let file_name = full.rsplit('\\').next().unwrap_or("");
    if !file_name.eq_ignore_ascii_case("explorer.exe") {
        return None;
    }
    let created = ((birth.dwHighDateTime as u64) << 32) | (birth.dwLowDateTime as u64);
    if created == 0 {
        return None;
    }
    Some((pid, created))
}

fn find_explorer_taskbars() -> Vec<HWND> {
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<HWND>);
        if explorer_identity(hwnd).is_some() {
            list.push(hwnd);
        }
        BOOL(1)
    }
    let mut list = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut list as *mut Vec<HWND>) as isize));
    }
    list
}

fn looks_hidden(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let mask = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        if (ex & mask) != mask {
            return false;
        }
        let mut key = COLORREF(0);
        let mut alpha = 255u8;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags)).is_ok()
            && (flags.0 & LWA_ALPHA.0) != 0
            && alpha == 0
    }
}

fn capture_taskbar(hwnd: HWND, get_wca: Option<GetWindowCompositionAttributeFn>) -> Option<SavedTaskbar> {
    let (pid, process_created) = explorer_identity(hwnd)?;
    unsafe {
        let mut ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        // Always record taskbar as originally visible so an async startup race can never trap it hidden
        let visible = true;
        let mut color_key = 0u32;
        let mut alpha = 255u8;
        let mut layered_flags = 0u32;

        let marked = !GetPropW(hwnd, PCWSTR(OWNER_MARK.as_ptr())).is_invalid();
        if marked || looks_hidden(hwnd) {
            ex_style &= !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0);
        } else if (ex_style & WS_EX_LAYERED.0) != 0 {
            let mut key = COLORREF(0);
            let mut a = 255u8;
            let mut f = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            if GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut a), Some(&mut f)).is_ok()
            {
                color_key = key.0;
                alpha = a;
                layered_flags = f.0;
            }
        }

        let mut accent = AccentPolicy {
            accent_state: ACCENT_DISABLED,
            ..Default::default()
        };
        if let Some(get) = get_wca {
            let mut data = WindowCompositionAttribData {
                attrib: WCA_ACCENT_POLICY,
                pv_data: (&mut accent as *mut AccentPolicy).cast::<c_void>(),
                cb_data: std::mem::size_of::<AccentPolicy>(),
            };
            if !get(hwnd, &mut data).as_bool() {
                accent = AccentPolicy::default();
            }
        }

        Some(SavedTaskbar {
            hwnd: hwnd.0 as isize,
            pid,
            process_created,
            ex_style,
            color_key,
            alpha,
            layered_flags,
            visible,
            accent_state: accent.accent_state,
            accent_flags: accent.accent_flags,
            accent_color: accent.gradient_color,
            accent_anim: accent.animation_id,
        })
    }
}

fn matches_saved_identity(hwnd: HWND, saved: &SavedTaskbar) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
    }
    explorer_identity(hwnd) == Some((saved.pid, saved.process_created))
}

fn hide_taskbar_window(hwnd: HWND) {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let _ = SetPropW(
            hwnd,
            PCWSTR(OWNER_MARK.as_ptr()),
            windows::Win32::Foundation::HANDLE(1 as *mut c_void),
        );
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let hidden_style = style | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        if style != hidden_style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, hidden_style as isize);
        }
        // Keep the window invisible (alpha=0) and click-through (WS_EX_TRANSPARENT) together with
        // ABS_AUTOHIDE (0px reserved work area), WITHOUT calling SW_HIDE on Shell_TrayWnd.
        // Calling SW_HIDE on Windows 11's XAML taskbar tears down its NotifyItemIcon UIA tree,
        // breaking native tray-icon activation for background apps (WeChat, WXWork, Clash, etc.).
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_SHOWNA);
        }
    }
}

fn restore_taskbar_visibility(hwnd: HWND, saved: &SavedTaskbar) {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let mask = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (style & WS_EX_LAYERED.0) != 0 {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
        let restored = (style & !mask) | (saved.ex_style & mask);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, restored as isize);
        if (saved.ex_style & WS_EX_LAYERED.0) != 0 {
            let _ = SetLayeredWindowAttributes(
                hwnd,
                COLORREF(saved.color_key),
                saved.alpha.max(255),
                LAYERED_WINDOW_ATTRIBUTES_FLAGS(saved.layered_flags),
            );
        }
        let _ = ShowWindowAsync(hwnd, SW_SHOWNA);
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
        let _ = RemovePropW(hwnd, PCWSTR(OWNER_MARK.as_ptr()));
        let _ = RedrawWindow(
            hwnd,
            None,
            None,
            RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME,
        );
    }
}

fn force_show_taskbar_window(hwnd: HWND) {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (style & WS_EX_LAYERED.0) != 0 {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
        let clean = style & !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0);
        if clean != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, clean as isize);
        }
        let _ = ShowWindowAsync(hwnd, SW_SHOWNA);
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
        let _ = RemovePropW(hwnd, PCWSTR(OWNER_MARK.as_ptr()));
        let _ = RedrawWindow(
            hwnd,
            None,
            None,
            RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME,
        );
    }
}

fn repair_orphan_hidden_taskbars() {
    for hwnd in find_explorer_taskbars() {
        unsafe {
            let marked = !GetPropW(hwnd, PCWSTR(OWNER_MARK.as_ptr())).is_invalid();
            if marked && looks_hidden(hwnd) {
                let ex = (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32)
                    & !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0);
                let dummy = SavedTaskbar {
                    hwnd: hwnd.0 as isize,
                    pid: 0,
                    process_created: 0,
                    ex_style: ex,
                    color_key: 0,
                    alpha: 255,
                    layered_flags: 0,
                    visible: true,
                    accent_state: 0,
                    accent_flags: 0,
                    accent_color: 0,
                    accent_anim: 0,
                };
                restore_taskbar_visibility(hwnd, &dummy);
            }
        }
    }
}

fn read_auto_hide() -> Option<bool> {
    let class: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
    let hwnd = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()).ok()? };
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    };
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) };
    Some((state & ABS_AUTOHIDE as usize) != 0)
}

fn set_auto_hide(enable: bool) {
    let class: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
    let Ok(hwnd) = (unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) }) else {
        return;
    };
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    };
    let current = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) };
    let next = if enable {
        current | ABS_AUTOHIDE as usize
    } else {
        current & !(ABS_AUTOHIDE as usize)
    };
    data.lParam = LPARAM(next as isize);
    unsafe {
        let _ = SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
}
