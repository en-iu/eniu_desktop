#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod dock_menu;
mod dock_model;
mod dock_window;
mod file_grid;
mod island_window;
mod settings_window;
mod shell;
mod spring;
mod surface;
mod taskbar;
mod tray;
mod wallpaper;

use crate::config::{
    load_config, save_config, AppConfig, DockEdge, HotkeySpec, MAX_PINNED, MOD_ALT, MOD_CONTROL,
    MOD_SHIFT, MOD_WIN,
};
use crate::dock_model::{
    add_hidden_running, build_dock_items_with_processes, move_pinned, path_key,
};
use crate::dock_window::{DockAction, DockWindow};
use crate::file_grid::{FileGridEvent, FileGridWindow};
use crate::island_window::{IslandAction, IslandWindow};
use crate::settings_window::{HotkeyStatus, SettingsAction, SettingsHost};
use crate::shell::{
    activate_app_by_target, activate_or_launch, add_shortcut_to_dir, app_display_name,
    close_item_windows, empty_recycle_bin, executable_for_hwnd, is_auto_start_enabled, open_path,
    read_window_title_pub, recycle_path, resolve_shortcut_target, reveal_in_explorer,
    set_auto_start_enabled, to_wide, IconCache, RunningTracker,
};
use crate::surface::GraphicsEngine;
use crate::taskbar::{emergency_restore_taskbar_visible, TaskbarManager, TASKBAR_GUARD_FLAG};
use crate::tray::{
    show_tray_menu, TrayIcon, TRAY_CMD_EXIT, TRAY_CMD_OPEN_GRID, TRAY_CMD_SETTINGS,
    TRAY_CMD_SUMMON_DOCK, TRAY_CMD_TOGGLE_TASKBAR, TRAY_CMD_TOGGLE_VIDEO_PAUSE, WM_TRAY_ICON,
};
use crate::wallpaper::{WallpaperManager, WALLPAPER_WORKER_FLAG, WM_WP_WORKER_HELLO};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
    VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DeregisterShellHookWindow, DestroyWindow,
    DispatchMessageW, GetForegroundWindow, GetMessageW, IsWindowVisible, KillTimer, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterShellHookWindow, RegisterWindowMessageW, SetTimer,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, EVENT_OBJECT_CLOAKED,
    EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_UNCLOAKED,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, HHOOK,
    KBDLLHOOKSTRUCT, MSG, OBJID_WINDOW, WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT, WM_APP,
    WM_CLOSE, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_POPUP,
};

const HOST_CLASS: &str = "EniuHostMessageWindow";
const HOTKEY_DOCK_SUMMON: i32 = 1;
const HOTKEY_TASKBAR_TOGGLE: i32 = 2;
const HSHELL_FLASH_CODE: u32 = 0x8006;

const WM_REFRESH_REQUEST: u32 = WM_APP + 0x301;
const WM_SYNC_FILE_GRID_OPEN: u32 = WM_APP + 0x302;
const TIMER_DEBOUNCE_REFRESH: usize = 0x6001;
const TIMER_FALLBACK_SYNC: usize = 0x6002;
const TIMER_TRIM_MEMORY: usize = 0x6003;
const TIMER_PERIODIC_TRIM: usize = 0x6004;

thread_local! {
    static HOST_HWND_TLS: RefCell<HWND> = RefCell::new(HWND::default());
    static APP_CTX_TLS: RefCell<Option<Rc<RefCell<AppController>>>> = const { RefCell::new(None) };
    static TASKBAR_CREATED_MSG: RefCell<u32> = const { RefCell::new(0) };
    static SHELLHOOK_MSG: RefCell<u32> = const { RefCell::new(0) };
    static FALLBACK_HOTKEYS: RefCell<Vec<(i32, HotkeySpec)>> = const { RefCell::new(Vec::new()) };
    static FALLBACK_HELD_VK: RefCell<u32> = const { RefCell::new(0) };
}

struct AppController {
    host_hwnd: HWND,
    config: AppConfig,
    pinned_paths: Vec<String>,
    resolved_targets: Vec<String>,
    last_dock_dir_sig: Option<(std::path::PathBuf, Option<std::time::SystemTime>)>,
    icons: Rc<RefCell<IconCache>>,
    tracker: RunningTracker,
    taskbar: TaskbarManager,
    wallpaper: WallpaperManager,
    dock: Option<DockWindow>,
    file_grid: Option<Rc<FileGridWindow>>,
    island: Option<IslandWindow>,
    settings: Option<Rc<SettingsHost>>,
    tray: Option<TrayIcon>,
    kb_hook: Option<HHOOK>,
    recording_hotkeys: bool,
    hotkey_status: HotkeyStatus,
    last_unread_by_app: HashMap<String, u32>,
    last_flash_by_app: HashMap<String, Instant>,
    refresh_queued: bool,
}

fn get_app_ctx() -> Option<Rc<RefCell<AppController>>> {
    APP_CTX_TLS.with(|slot| slot.borrow().as_ref().map(Rc::clone))
}

/// Schedules a debounced non-blocking memory compaction & working-set trim
/// (e.g. after closing Settings/File Grid or idle transitions).
pub fn request_memory_trim(delay_ms: u32) {
    HOST_HWND_TLS.with(|cell| {
        let host = *cell.borrow();
        if !host.is_invalid() {
            unsafe {
                let _ = SetTimer(host, TIMER_TRIM_MEMORY, delay_ms.max(200), None);
            }
        }
    });
}

fn trim_process_memory() {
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

impl AppController {
    /// Syncs the left Dock pinned shortcuts from `dock_apps_dir` while preserving
    /// user custom ordering (`config.dock.pinned`). Returns true if the pinned list changed.
    fn sync_dock_apps_dir(&mut self, force: bool) -> bool {
        let dir = self.config.resolved_dock_apps_dir();
        let _ = std::fs::create_dir_all(&dir);
        let mtime = std::fs::metadata(&dir).and_then(|m| m.modified()).ok();
        let sig = (dir.clone(), mtime);
        if !force && self.last_dock_dir_sig.as_ref() == Some(&sig) && !self.pinned_paths.is_empty()
        {
            return false;
        }
        self.last_dock_dir_sig = Some(sig);

        let read_entries = |d: &std::path::Path| -> Vec<(String, String)> {
            let mut out = Vec::new();
            if let Ok(rd) = std::fs::read_dir(d) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
                        continue;
                    }
                    if let Some(full) = entry.path().to_str() {
                        out.push((name, full.to_string()));
                    }
                }
            }
            out
        };

        let mut entries = read_entries(&dir);

        // One-time migration: if dock_apps_dir is empty and config has legacy absolute paths,
        // create real .lnk shortcuts inside dock_apps_dir so everything lives in the folder!
        if entries.is_empty() && !self.config.dock.pinned.is_empty() {
            let has_legacy_paths = self
                .config
                .dock
                .pinned
                .iter()
                .any(|p| p.contains('\\') || p.contains('/'));
            if has_legacy_paths {
                let mut migrated_names = Vec::new();
                for legacy in &self.config.dock.pinned {
                    if std::path::Path::new(legacy).exists() {
                        if let Some(created) = add_shortcut_to_dir(legacy, &dir) {
                            if let Some(fname) = created.file_name() {
                                migrated_names.push(fname.to_string_lossy().to_string());
                            }
                        }
                    }
                }
                if !migrated_names.is_empty() {
                    self.config.dock.pinned = migrated_names;
                    let _ = save_config(&self.config);
                    entries = read_entries(&dir);
                }
            }
        }

        // Order directory entries by custom order in config.dock.pinned
        let order = &self.config.dock.pinned;
        entries.sort_by(|a, b| {
            let pa = order.iter().position(|n| {
                let n_base = n.rsplit(['\\', '/']).next().unwrap_or(n);
                n_base.eq_ignore_ascii_case(&a.0)
            });
            let pb = order.iter().position(|n| {
                let n_base = n.rsplit(['\\', '/']).next().unwrap_or(n);
                n_base.eq_ignore_ascii_case(&b.0)
            });
            match (pa, pb) {
                (Some(ia), Some(ib)) => ia.cmp(&ib),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.0.to_lowercase().cmp(&b.0.to_lowercase()),
            }
        });
        if entries.len() > MAX_PINNED {
            entries.truncate(MAX_PINNED);
        }

        let next_names: Vec<String> = entries.iter().map(|(name, _)| name.clone()).collect();
        if next_names != self.config.dock.pinned {
            self.config.dock.pinned = next_names;
            let _ = save_config(&self.config);
        }

        let next_paths: Vec<String> = entries.into_iter().map(|(_, full)| full).collect();
        if next_paths != self.pinned_paths {
            self.pinned_paths = next_paths;
            self.resolved_targets = self
                .pinned_paths
                .iter()
                .map(|p| resolve_shortcut_target(p))
                .collect();
            return true;
        }
        false
    }

    fn refresh_dock(&mut self) {
        self.sync_dock_apps_dir(false);
        let (running, live_processes) = self
            .tracker
            .enumerate_snapshot(self.config.dock.show_background_apps);

        // Detect unread message count increases for background/inactive apps -> push to Dynamic Island
        let fg_key = executable_for_hwnd(unsafe { GetForegroundWindow() }).map(|p| path_key(&p));
        let mut active_keys = std::collections::HashSet::new();
        for app in &running {
            let k = path_key(&app.executable);
            if k.is_empty() {
                continue;
            }
            active_keys.insert(k.clone());
            let prev = self.last_unread_by_app.get(&k).copied().unwrap_or(0);
            if app.unread_count > prev
                && fg_key.as_deref() != Some(k.as_str())
                && !self.config.island.is_app_ignored(&app.executable)
            {
                if let Some(island) = &self.island {
                    let name = app_display_name(&app.executable);
                    let summary = format!("有 {} 条未读消息 · 点击打开", app.unread_count);
                    island.push_message(
                        k.clone(),
                        app.executable.clone(),
                        name,
                        summary,
                        app.front_window,
                    );
                }
            }
            self.last_unread_by_app.insert(k, app.unread_count);
        }
        self.last_unread_by_app.retain(|k, _| active_keys.contains(k));

        let items = build_dock_items_with_processes(
            &self.pinned_paths,
            &self.resolved_targets,
            &running,
            &live_processes,
            self.config.dock.show_running,
            &self.config.dock.hidden_running,
            self.config.file_grid.enabled,
        );
        if let Some(dock) = &self.dock {
            dock.set_config_and_items(self.config.dock.clone(), items);
        }
    }

    fn on_shell_flash(&mut self, flash_hwnd: HWND) {
        if !self.config.island.enabled || flash_hwnd.is_invalid() {
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        if flash_hwnd == fg {
            return;
        }
        let Some(exe) = executable_for_hwnd(flash_hwnd) else {
            return;
        };
        if self.config.island.is_app_ignored(&exe) {
            return;
        }
        let app_key = path_key(&exe);
        if app_key.is_empty() {
            return;
        }
        // Ignore if user is already viewing this app in the foreground
        if let Some(fg_exe) = executable_for_hwnd(fg) {
            if path_key(&fg_exe) == app_key {
                return;
            }
        }
        // Debounce rapid flash pulses from a single message (2.5s per app)
        if let Some(last) = self.last_flash_by_app.get(&app_key) {
            if last.elapsed().as_millis() < 2500 {
                return;
            }
        }
        self.last_flash_by_app.insert(app_key.clone(), Instant::now());

        let app_name = app_display_name(&exe);
        let raw_title = read_window_title_pub(flash_hwnd);
        let trimmed = raw_title.trim();
        let summary = if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(&app_name) {
            format!("{} · 点击打开", trimmed)
        } else {
            "收到新消息 · 点击打开".to_string()
        };
        if let Some(island) = &self.island {
            island.push_message(app_key, exe, app_name, summary, flash_hwnd.0 as isize);
        }
    }

    fn uninstall_kb_hook(&mut self) {
        if let Some(h) = self.kb_hook.take() {
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
        FALLBACK_HOTKEYS.with(|f| f.borrow_mut().clear());
        FALLBACK_HELD_VK.with(|v| *v.borrow_mut() = 0);
    }

    fn register_hotkeys(&mut self) {
        unsafe {
            let _ = UnregisterHotKey(self.host_hwnd, HOTKEY_DOCK_SUMMON);
            let _ = UnregisterHotKey(self.host_hwnd, HOTKEY_TASKBAR_TOGGLE);
        }
        self.uninstall_kb_hook();

        if self.recording_hotkeys {
            return;
        }

        let mut fallbacks = Vec::new();
        if self.config.dock.hotkey_enabled && self.config.dock.summon_hotkey.is_valid() {
            let ok = register_one_hotkey(
                self.host_hwnd,
                HOTKEY_DOCK_SUMMON,
                self.config.dock.summon_hotkey,
            );
            if !ok {
                fallbacks.push((HOTKEY_DOCK_SUMMON, self.config.dock.summon_hotkey));
            }
            self.hotkey_status.dock_ok = ok;
        } else {
            self.hotkey_status.dock_ok = false;
        }

        if self.config.taskbar.hotkey_enabled && self.config.taskbar.toggle_hotkey.is_valid() {
            let ok = register_one_hotkey(
                self.host_hwnd,
                HOTKEY_TASKBAR_TOGGLE,
                self.config.taskbar.toggle_hotkey,
            );
            if !ok {
                fallbacks.push((HOTKEY_TASKBAR_TOGGLE, self.config.taskbar.toggle_hotkey));
            }
            self.hotkey_status.taskbar_ok = ok;
        } else {
            self.hotkey_status.taskbar_ok = false;
        }

        // If any enabled hotkey was occupied in RegisterHotKey, install a lightweight WH_KEYBOARD_LL fallback
        if !fallbacks.is_empty() {
            FALLBACK_HOTKEYS.with(|f| *f.borrow_mut() = fallbacks.clone());
            if let Ok(h) = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) }
            {
                self.kb_hook = Some(h);
                for (id, _) in fallbacks {
                    if id == HOTKEY_DOCK_SUMMON {
                        self.hotkey_status.dock_ok = true;
                    } else if id == HOTKEY_TASKBAR_TOGGLE {
                        self.hotkey_status.taskbar_ok = true;
                    }
                }
            }
        }
    }

    fn apply_config(&mut self, mut next: AppConfig) {
        next.sanitize();
        let pinned_changed = next.dock.pinned != self.config.dock.pinned
            || next.dock.storage_dir != self.config.dock.storage_dir;
        let hotkeys_changed = next.dock.hotkey_enabled != self.config.dock.hotkey_enabled
            || next.dock.summon_hotkey != self.config.dock.summon_hotkey
            || next.taskbar.hotkey_enabled != self.config.taskbar.hotkey_enabled
            || next.taskbar.toggle_hotkey != self.config.taskbar.toggle_hotkey;
        let taskbar_changed = next.taskbar != self.config.taskbar;
        let wallpaper_changed = next.wallpaper != self.config.wallpaper;
        let island_changed = next.island != self.config.island;
        let autostart_changed = next.system.auto_start != self.config.system.auto_start;
        self.config = next;
        if autostart_changed {
            let _ = set_auto_start_enabled(self.config.system.auto_start);
            self.config.system.auto_start = is_auto_start_enabled();
        }
        let _ = save_config(&self.config);

        if pinned_changed {
            self.pinned_paths.clear();
            self.last_dock_dir_sig = None;
            self.sync_dock_apps_dir(true);
        }
        if taskbar_changed {
            self.taskbar.apply(self.config.taskbar.clone());
            if let Some(dock) = &self.dock {
                dock.animate_for_taskbar_hidden(Some(self.taskbar.is_fully_hidden()));
            }
        }
        if wallpaper_changed {
            self.wallpaper.apply(self.config.wallpaper.clone());
        }
        if island_changed {
            if let Some(island) = &self.island {
                island.set_config(self.config.island.clone());
            }
        }
        if hotkeys_changed {
            self.register_hotkeys();
        }
        if let Some(fg) = &self.file_grid {
            if !self.config.file_grid.enabled && fg.is_visible() {
                fg.hide();
                if let Some(dock) = &self.dock {
                    dock.set_file_grid_open(false);
                }
            }
            fg.update_settings(
                self.config.resolved_file_grid_dir(),
                self.config.file_grid.clone(),
                self.config.dock.material,
            );
        }
        self.refresh_dock();
        if let Some(settings) = &self.settings {
            settings.sync_config(self.config.clone(), self.hotkey_status);
        }
    }

    fn toggle_taskbar_hidden(&mut self) {
        let hidden = self.taskbar.toggle_hidden();
        self.config.taskbar = self.taskbar.config().clone();
        self.config.taskbar.fully_hidden = hidden;
        let _ = save_config(&self.config);
        if let Some(dock) = &self.dock {
            dock.animate_for_taskbar_hidden(Some(hidden));
        }
        if let Some(settings) = &self.settings {
            settings.sync_config(self.config.clone(), self.hotkey_status);
        }
        // Re-sync with actual Windows work area once Explorer finishes animating
        self.schedule_refresh(260);
    }

    fn toggle_dock_summon(&mut self) {
        if let Some(dock) = &self.dock {
            let _ = dock.toggle_summon();
        }
    }

    fn schedule_refresh(&mut self, delay_ms: u32) {
        if !self.refresh_queued {
            self.refresh_queued = true;
            unsafe {
                let _ = SetTimer(self.host_hwnd, TIMER_DEBOUNCE_REFRESH, delay_ms, None);
            }
        }
    }

    fn handle_dock_action(&mut self, action: DockAction) {
        match action {
            DockAction::ActivateItem(_) => {
                // Handled detached outside AppController borrow via activate_item_detached()
            }
            DockAction::ToggleFileGrid(_, _) => {
                // Handled detached outside AppController borrow via toggle_file_grid_detached()
            }
            DockAction::OpenFileGridDir => {
                let dir = self.config.resolved_file_grid_dir();
                let _ = std::fs::create_dir_all(&dir);
                if let Some(s) = dir.to_str() {
                    open_path(s);
                }
            }
            DockAction::PinPathAt(path, slot) => {
                self.pin_paths_to_dock_dir(&[path], slot);
            }
            DockAction::DropFilesToDock(paths, slot) => {
                self.pin_paths_to_dock_dir(&paths, slot);
            }
            DockAction::DropFilesToFileGrid(paths, force_move) => {
                if !self.config.file_grid.enabled {
                    return;
                }
                if let Some(fg) = &self.file_grid {
                    let imported = fg.import_external_paths(&paths, force_move);
                    if imported > 0 && !fg.is_visible() {
                        if let Some(dock) = &self.dock {
                            fg.show_at(dock.file_grid_anchor_rect(), self.config.dock.edge);
                            dock.set_file_grid_open(true);
                        }
                    }
                }
            }
            DockAction::UnpinPath(path) => {
                let dir = self.config.resolved_dock_apps_dir();
                let p = std::path::Path::new(&path);
                let in_dock_dir = match (std::fs::canonicalize(p), std::fs::canonicalize(&dir)) {
                    (Ok(cp), Ok(cd)) => cp.parent() == Some(cd.as_path()),
                    _ => false,
                };
                if in_dock_dir {
                    let lower = path.to_ascii_lowercase();
                    if lower.ends_with(".lnk") || lower.ends_with(".url") {
                        let _ = std::fs::remove_file(p);
                    } else {
                        let _ = recycle_path(p);
                    }
                }
                let fname = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.clone());
                let mut cfg = self.config.clone();
                cfg.dock.pinned.retain(|n| {
                    let base = n.rsplit(['\\', '/']).next().unwrap_or(n);
                    !base.eq_ignore_ascii_case(&fname) && path_key(n) != path_key(&path)
                });
                self.apply_config(cfg);
            }
            DockAction::MovePinned(from, to) => {
                let mut cfg = self.config.clone();
                if move_pinned(&mut cfg.dock.pinned, from, to) {
                    self.apply_config(cfg);
                }
            }
            DockAction::RevealPath(path) => reveal_in_explorer(&path),
            DockAction::CloseRunningApp(item) => {
                close_item_windows(&item);
                self.schedule_refresh(250);
            }
            DockAction::HideRunningApp(exe) => {
                let mut cfg = self.config.clone();
                if add_hidden_running(&mut cfg.dock.hidden_running, &exe) {
                    self.apply_config(cfg);
                }
            }
            DockAction::EmptyRecycleBin(_) => {
                // Handled detached outside AppController borrow via empty_recycle_bin_detached()
            }
            DockAction::OpenSettings => {
                // Handled after dropping AppController borrow via helper below
            }
            DockAction::ToggleTaskbarHidden => self.toggle_taskbar_hidden(),
        }
    }

    fn pin_paths_to_dock_dir(&mut self, paths: &[String], slot: usize) {
        let dir = self.config.resolved_dock_apps_dir();
        let _ = std::fs::create_dir_all(&dir);
        let mut cfg = self.config.clone();
        let mut changed = false;

        for (offset, raw) in paths.iter().enumerate() {
            let target_key = path_key(&resolve_shortcut_target(raw));
            let raw_key = path_key(raw);
            // If this app/shortcut already exists in dock_apps_dir, simply reorder it to `slot`
            if let Some(existing_idx) = self.pinned_paths.iter().enumerate().position(|(i, p)| {
                let tk = self
                    .resolved_targets
                    .get(i)
                    .map(|t| path_key(t))
                    .unwrap_or_default();
                path_key(p) == raw_key || (!target_key.is_empty() && tk == target_key)
            }) {
                let dest = (slot + offset).min(cfg.dock.pinned.len().saturating_sub(1));
                if move_pinned(&mut cfg.dock.pinned, existing_idx, dest) {
                    changed = true;
                }
                continue;
            }
            if cfg.dock.pinned.len() >= MAX_PINNED {
                break;
            }
            if let Some(created) = add_shortcut_to_dir(raw, &dir) {
                if let Some(fname) = created.file_name() {
                    let name_str = fname.to_string_lossy().to_string();
                    let insert_at = (slot + offset).min(cfg.dock.pinned.len());
                    cfg.dock.pinned.insert(insert_at, name_str);
                    changed = true;
                }
            }
        }
        if changed {
            self.apply_config(cfg);
        }
    }

    fn handle_file_grid_event(&mut self, event: FileGridEvent) {
        match event {
            FileGridEvent::IconScaleChanged(scale) => {
                self.config.file_grid.icon_scale = scale;
                let _ = save_config(&self.config);
                if let Some(settings) = &self.settings {
                    settings.sync_config(self.config.clone(), self.hotkey_status);
                }
            }
            FileGridEvent::OrderChanged(order) => {
                self.config.file_grid.custom_order = order;
                let _ = save_config(&self.config);
            }
            FileGridEvent::Closed => {
                if let Some(dock) = &self.dock {
                    dock.set_file_grid_open(false);
                }
                request_memory_trim(1200);
            }
        }
    }

    fn handle_island_action(&mut self, action: IslandAction) {
        match action {
            IslandAction::OpenMessage {
                exe_path,
                hint_hwnd,
            } => {
                // Resolve curated running windows via the exact same RunningTracker Dock uses,
                // so background tray apps & visible apps open with identical position, state, and Close button!
                let key = path_key(&exe_path);
                let mut cand_windows: Vec<isize> = Vec::new();
                if !key.is_empty() {
                    let running = self.tracker.enumerate(true);
                    if let Some(app) = running.iter().find(|a| path_key(&a.executable) == key) {
                        if app.front_window != 0 {
                            cand_windows.push(app.front_window);
                        }
                        for &w in &app.windows {
                            if w != 0 && !cand_windows.contains(&w) {
                                cand_windows.push(w);
                            }
                        }
                    }
                    if let Some(island) = &self.island {
                        island.clear_app(&key);
                    }
                }
                activate_app_by_target(&exe_path, &cand_windows, hint_hwnd);
                self.schedule_refresh(150);
            }
            IslandAction::IgnoreApp { app_key, exe_path } => {
                let mut cfg = self.config.clone();
                let target = if !exe_path.is_empty() {
                    exe_path.as_str()
                } else {
                    app_key.as_str()
                };
                let changed = cfg.island.add_ignored_app(target);
                if let Some(island) = &self.island {
                    island.clear_app(&app_key);
                }
                if changed {
                    self.apply_config(cfg);
                }
            }
            IslandAction::ClearAll => {
                if let Some(island) = &self.island {
                    island.clear_all();
                }
            }
        }
    }

    fn handle_settings_action(&mut self, action: SettingsAction) {
        match action {
            SettingsAction::ConfigChanged(cfg) => self.apply_config(cfg),
            SettingsAction::RecordingStateChanged(active) => {
                self.recording_hotkeys = active;
                self.register_hotkeys();
                if let Some(settings) = &self.settings {
                    settings.sync_config(self.config.clone(), self.hotkey_status);
                }
            }
        }
    }

    fn shutdown(&mut self) {
        unsafe {
            let _ = KillTimer(self.host_hwnd, TIMER_DEBOUNCE_REFRESH);
            let _ = KillTimer(self.host_hwnd, TIMER_FALLBACK_SYNC);
            let _ = KillTimer(self.host_hwnd, TIMER_TRIM_MEMORY);
            let _ = KillTimer(self.host_hwnd, TIMER_PERIODIC_TRIM);
            let _ = UnregisterHotKey(self.host_hwnd, HOTKEY_DOCK_SUMMON);
            let _ = UnregisterHotKey(self.host_hwnd, HOTKEY_TASKBAR_TOGGLE);
            let _ = DeregisterShellHookWindow(self.host_hwnd);
        }
        self.uninstall_kb_hook();
        if let Some(settings) = &self.settings {
            settings.close();
        }
        self.wallpaper.stop_all_videos();
        self.island = None;
        self.file_grid = None;
        self.dock = None;
        self.tray = None;
        self.taskbar.restore_all();
    }
}

fn register_one_hotkey(hwnd: HWND, id: i32, spec: HotkeySpec) -> bool {
    if !spec.is_valid() {
        return false;
    }
    unsafe {
        let mods = HOT_KEY_MODIFIERS(spec.modifiers | MOD_NOREPEAT.0);
        RegisterHotKey(hwnd, id, mods, spec.vk).is_ok()
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 && !crate::settings_window::is_recording_hotkey() {
        let msg = wparam.0 as u32;
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        if msg == WM_KEYUP || msg == WM_SYSKEYUP {
            FALLBACK_HELD_VK.with(|held| {
                if *held.borrow() == vk {
                    *held.borrow_mut() = 0;
                }
            });
        } else if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let is_repeat = FALLBACK_HELD_VK.with(|held| *held.borrow() == vk);
            if !is_repeat {
                let down = |k: i32| (GetAsyncKeyState(k) as u16 & 0x8000) != 0;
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
                let matched_id = FALLBACK_HOTKEYS.with(|list| {
                    list.borrow()
                        .iter()
                        .find(|(_, spec)| spec.vk == vk && spec.modifiers == mods)
                        .map(|(id, _)| *id)
                });
                if let Some(id) = matched_id {
                    FALLBACK_HELD_VK.with(|held| *held.borrow_mut() = vk);
                    HOST_HWND_TLS.with(|cell| {
                        let host = *cell.borrow();
                        if !host.is_invalid() {
                            let _ = PostMessageW(host, WM_HOTKEY, WPARAM(id as usize), LPARAM(0));
                        }
                    });
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

unsafe extern "system" fn win_event_cb(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event >= EVENT_OBJECT_CREATE && (id_object != OBJID_WINDOW.0 || id_child != 0) {
        return;
    }
    // Skip noisy title/name updates on invisible background windows
    if event == EVENT_OBJECT_NAMECHANGE && !IsWindowVisible(hwnd).as_bool() {
        return;
    }
    HOST_HWND_TLS.with(|cell| {
        let host = *cell.borrow();
        if !host.is_invalid() {
            let _ = PostMessageW(
                host,
                WM_REFRESH_REQUEST,
                WPARAM(event as usize),
                LPARAM(hwnd.0 as isize),
            );
        }
    });
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_created = TASKBAR_CREATED_MSG.with(|m| *m.borrow());
    if taskbar_created != 0 && msg == taskbar_created {
        if let Some(ctx) = get_app_ctx() {
            if let Ok(mut app) = ctx.try_borrow_mut() {
                if let Some(tray) = &mut app.tray {
                    tray.add();
                }
                let _ = RegisterShellHookWindow(app.host_hwnd);
                app.taskbar.refresh();
                app.wallpaper.on_explorer_restarted();
                app.schedule_refresh(200);
            }
        }
        return LRESULT(0);
    }

    let shellhook_msg = SHELLHOOK_MSG.with(|m| *m.borrow());
    if shellhook_msg != 0 && msg == shellhook_msg {
        if (wparam.0 as u32) == HSHELL_FLASH_CODE {
            let flash_hwnd = HWND(lparam.0 as *mut c_void);
            if let Some(ctx) = get_app_ctx() {
                if let Ok(mut app) = ctx.try_borrow_mut() {
                    app.on_shell_flash(flash_hwnd);
                }
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_HOTKEY => {
            if crate::settings_window::is_recording_hotkey() {
                return LRESULT(0);
            }
            let id = wparam.0 as i32;
            if let Some(ctx) = get_app_ctx() {
                if let Ok(mut app) = ctx.try_borrow_mut() {
                    match id {
                        HOTKEY_DOCK_SUMMON if app.config.dock.hotkey_enabled => {
                            app.toggle_dock_summon();
                        }
                        HOTKEY_TASKBAR_TOGGLE if app.config.taskbar.hotkey_enabled => {
                            app.toggle_taskbar_hidden();
                        }
                        _ => {}
                    }
                }
            }
            return LRESULT(0);
        }
        WM_TRAY_ICON => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_LBUTTONDBLCLK {
                open_settings_detached();
            } else if event == WM_RBUTTONUP {
                // Gather menu snapshot and DROP AppController borrow BEFORE TrackPopupMenuEx!
                let snapshot = get_app_ctx().and_then(|ctx| {
                    let app = ctx.try_borrow().ok()?;
                    let dh = if app.config.dock.hotkey_enabled {
                        app.config.dock.summon_hotkey.display_name()
                    } else {
                        "已关闭".to_string()
                    };
                    let th = if app.config.taskbar.hotkey_enabled {
                        app.config.taskbar.toggle_hotkey.display_name()
                    } else {
                        "已关闭".to_string()
                    };
                    Some((
                        app.host_hwnd,
                        app.taskbar.is_fully_hidden(),
                        dh,
                        th,
                        app.wallpaper.is_video_active(),
                        app.wallpaper.is_video_paused(),
                    ))
                });
                if let Some((host, hidden, dh, th, vid, paused)) = snapshot {
                    let cmd = show_tray_menu(host, hidden, &dh, &th, vid, paused);
                    if cmd == TRAY_CMD_SETTINGS {
                        open_settings_detached();
                    } else if cmd == TRAY_CMD_OPEN_GRID {
                        toggle_file_grid_detached(None);
                    } else if cmd != 0 {
                        if let Some(ctx) = get_app_ctx() {
                            if let Ok(mut app) = ctx.try_borrow_mut() {
                                match cmd {
                                    TRAY_CMD_SUMMON_DOCK => app.toggle_dock_summon(),
                                    TRAY_CMD_TOGGLE_VIDEO_PAUSE => {
                                        app.wallpaper.toggle_video_pause();
                                    }
                                    TRAY_CMD_TOGGLE_TASKBAR => app.toggle_taskbar_hidden(),
                                    TRAY_CMD_EXIT => PostQuitMessage(0),
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_WP_WORKER_HELLO => {
            if let Some(ctx) = get_app_ctx() {
                if let Ok(mut app) = ctx.try_borrow_mut() {
                    app.wallpaper
                        .on_worker_hello(wparam.0, HWND(lparam.0 as *mut c_void));
                }
            }
            return LRESULT(0);
        }
        WM_SYNC_FILE_GRID_OPEN => {
            if let Some(ctx) = get_app_ctx() {
                if let Ok(app) = ctx.try_borrow() {
                    if let (Some(fg), Some(dock)) = (&app.file_grid, &app.dock) {
                        dock.set_file_grid_open(fg.is_visible());
                    }
                }
            }
            return LRESULT(0);
        }
        WM_REFRESH_REQUEST => {
            let event = wparam.0 as u32;
            let fg_hwnd = HWND(lparam.0 as *mut c_void);
            if let Some(ctx) = get_app_ctx() {
                if let Ok(mut app) = ctx.try_borrow_mut() {
                    // If foreground changed to an external app while Dock was summoned, dismiss summon
                    if event == EVENT_SYSTEM_FOREGROUND {
                        // Automatically clear Dynamic Island alerts when the user opens/switches to that app
                        if let Some(fg_exe) = executable_for_hwnd(fg_hwnd) {
                            let fg_key = path_key(&fg_exe);
                            if let Some(island) = &app.island {
                                island.clear_app(&fg_key);
                            }
                        }
                        if let Some(fg) = &app.file_grid {
                            if let Some(dock) = &app.dock {
                                dock.set_file_grid_open(fg.is_visible());
                            }
                        }
                    }
                    app.schedule_refresh(180);
                }
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_DEBOUNCE_REFRESH {
                let _ = KillTimer(hwnd, TIMER_DEBOUNCE_REFRESH);
                if let Some(ctx) = get_app_ctx() {
                    if let Ok(mut app) = ctx.try_borrow_mut() {
                        app.refresh_queued = false;
                        app.refresh_dock();
                        app.wallpaper.tick();
                    }
                }
                return LRESULT(0);
            } else if wparam.0 == TIMER_FALLBACK_SYNC {
                if let Some(ctx) = get_app_ctx() {
                    if let Ok(mut app) = ctx.try_borrow_mut() {
                        if let Some(fg) = &app.file_grid {
                            if let Some(dock) = &app.dock {
                                dock.set_file_grid_open(fg.is_visible());
                            }
                        }
                        if app.sync_dock_apps_dir(false) {
                            app.refresh_dock();
                        }
                        app.taskbar.refresh();
                        app.wallpaper.tick();
                    }
                }
                return LRESULT(0);
            } else if wparam.0 == TIMER_TRIM_MEMORY {
                let _ = KillTimer(hwnd, TIMER_TRIM_MEMORY);
                if let Some(ctx) = get_app_ctx() {
                    if let Ok(app) = ctx.try_borrow() {
                        let busy = app.dock.as_ref().map(|d| d.is_animating()).unwrap_or(false)
                            || app.island.as_ref().map(|i| i.is_animating()).unwrap_or(false);
                        if !busy {
                            trim_process_memory();
                        }
                    }
                }
                return LRESULT(0);
            } else if wparam.0 == TIMER_PERIODIC_TRIM {
                if let Some(ctx) = get_app_ctx() {
                    if let Ok(app) = ctx.try_borrow() {
                        let busy = app.dock.as_ref().map(|d| d.is_animating()).unwrap_or(false)
                            || app.island.as_ref().map(|i| i.is_animating()).unwrap_or(false)
                            || app.file_grid.as_ref().map(|f| f.is_visible()).unwrap_or(false);
                        if !busy {
                            trim_process_memory();
                        }
                    }
                }
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            emergency_restore_taskbar_visible();
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                if let Some(ctx) = get_app_ctx() {
                    if let Ok(mut app) = ctx.try_borrow_mut() {
                        app.shutdown();
                    }
                }
                emergency_restore_taskbar_visible();
            }
            return LRESULT(0);
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            if let Some(ctx) = get_app_ctx() {
                if let Ok(mut app) = ctx.try_borrow_mut() {
                    app.taskbar.refresh();
                    app.wallpaper.on_display_change();
                    if let Some(dock) = &app.dock {
                        dock.animate_for_taskbar_hidden(Some(app.taskbar.is_fully_hidden()));
                    }
                    if let Some(island) = &app.island {
                        island.reposition();
                    }
                    app.schedule_refresh(150);
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn open_settings_detached() {
    let triple = get_app_ctx().and_then(|ctx| {
        let app = ctx.try_borrow().ok()?;
        Some((
            Rc::clone(app.settings.as_ref()?),
            app.config.clone(),
            app.hotkey_status,
        ))
    });
    if let Some((settings, cfg, hk_status)) = triple {
        settings.open_or_focus(cfg, hk_status);
    }
}

fn toggle_file_grid_detached(anchor_override: Option<(RECT, DockEdge)>) {
    let snapshot = get_app_ctx().and_then(|ctx| {
        let app = ctx.try_borrow().ok()?;
        if !app.config.file_grid.enabled {
            return None;
        }
        let fg = Rc::clone(app.file_grid.as_ref()?);
        let (anchor, edge) = match anchor_override {
            Some(pair) => pair,
            None => (app.dock.as_ref()?.file_grid_anchor_rect(), app.config.dock.edge),
        };
        Some((fg, anchor, edge))
    });
    if let Some((fg, anchor, edge)) = snapshot {
        fg.toggle_at(anchor, edge);
        let visible = fg.is_visible();
        if let Some(ctx) = get_app_ctx() {
            if let Ok(app) = ctx.try_borrow() {
                if let Some(dock) = &app.dock {
                    dock.set_file_grid_open(visible);
                }
            }
        }
    }
}

fn activate_item_detached(item: crate::dock_model::DockItem) {
    if let Some(ctx) = get_app_ctx() {
        if let Ok(app) = ctx.try_borrow() {
            if let Some(dock) = &app.dock {
                dock.dismiss_summon();
            }
            if let Some(island) = &app.island {
                let target = if !item.running_program.is_empty() {
                    &item.running_program
                } else if !item.target.is_empty() {
                    &item.target
                } else {
                    &item.path
                };
                let key = path_key(target);
                island.clear_app(&key);
            }
        }
    }
    // Run ShellExecuteW / native activation with ZERO AppController borrow held so
    // any COM/STA message pump inside ShellExecuteW (e.g. Recycle Bin) never re-enters a borrow.
    activate_or_launch(&item);
    if let Some(ctx) = get_app_ctx() {
        if let Ok(mut app) = ctx.try_borrow_mut() {
            app.schedule_refresh(150);
        }
    }
}

fn empty_recycle_bin_detached(path: String) {
    let host_hwnd = get_app_ctx().and_then(|ctx| ctx.try_borrow().ok().map(|app| app.host_hwnd));
    let Some(host) = host_hwnd else {
        return;
    };
    if empty_recycle_bin(host) {
        if let Some(ctx) = get_app_ctx() {
            if let Ok(mut app) = ctx.try_borrow_mut() {
                app.icons.borrow_mut().invalidate(&path);
                app.schedule_refresh(120);
            }
        }
    }
}

unsafe extern "system" fn unhandled_exception_filter(_info: *const EXCEPTION_POINTERS) -> i32 {
    emergency_restore_taskbar_visible();
    0 // EXCEPTION_CONTINUE_SEARCH
}

fn main() {
    let cli_args: Vec<String> = std::env::args().collect();
    if cli_args.len() > 1 && cli_args[1] == WALLPAPER_WORKER_FLAG {
        crate::wallpaper::run_wallpaper_worker(&cli_args[2..]);
        return;
    }
    if cli_args.len() > 1 && cli_args[1] == TASKBAR_GUARD_FLAG {
        crate::taskbar::run_taskbar_guard(&cli_args[2..]);
        return;
    }

    unsafe {
        let _ = SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }

    std::panic::set_hook(Box::new(|info| {
        emergency_restore_taskbar_visible();
        let path = crate::config::app_data_dir().join("crash.log");
        let _ = std::fs::create_dir_all(crate::config::app_data_dir());
        let _ = std::fs::write(&path, format!("{}\n", info));
    }));

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Single-instance guard
    let mutex_name = to_wide("Local\\Eniu.SingleInstance.v1");
    let _instance_mutex = unsafe {
        let h = CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())).ok();
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        h
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let Ok(gfx) = GraphicsEngine::new() else {
        unsafe { CoUninitialize() };
        return;
    };
    let gfx = Rc::new(gfx);
    let icons = Rc::new(RefCell::new(IconCache::new(48)));

    // Register TaskbarCreated broadcast
    let tb_created_name = to_wide("TaskbarCreated");
    let tb_created_id = unsafe { RegisterWindowMessageW(PCWSTR(tb_created_name.as_ptr())) };
    TASKBAR_CREATED_MSG.with(|m| *m.borrow_mut() = tb_created_id);

    // Create hidden host message window
    let host_cls = to_wide(HOST_CLASS);
    let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
        unsafe { CoUninitialize() };
        return;
    };
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(host_cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
    let Ok(host_hwnd) = (unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(host_cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinst,
            None,
        )
    }) else {
        unsafe { CoUninitialize() };
        return;
    };
    HOST_HWND_TLS.with(|c| *c.borrow_mut() = host_hwnd);

    // Register SHELLHOOK for real-time HSHELL_FLASH app message notifications (WeChat, QQ, DingTalk, etc.)
    let shellhook_name = to_wide("SHELLHOOK");
    let shellhook_id = unsafe { RegisterWindowMessageW(PCWSTR(shellhook_name.as_ptr())) };
    SHELLHOOK_MSG.with(|m| *m.borrow_mut() = shellhook_id);
    unsafe {
        let _ = RegisterShellHookWindow(host_hwnd);
    }

    let mut config = load_config();
    let reg_autostart = is_auto_start_enabled();
    if reg_autostart {
        // Keep the registered executable path synced if eniu.exe was moved/reinstalled
        let _ = set_auto_start_enabled(true);
    }
    config.system.auto_start = reg_autostart;
    let taskbar_mgr = TaskbarManager::new(config.taskbar.clone());
    let wallpaper_mgr = WallpaperManager::new(host_hwnd, config.wallpaper.clone());

    let app = Rc::new(RefCell::new(AppController {
        host_hwnd,
        config: config.clone(),
        pinned_paths: Vec::new(),
        resolved_targets: Vec::new(),
        last_dock_dir_sig: None,
        icons: Rc::clone(&icons),
        tracker: RunningTracker::new(),
        taskbar: taskbar_mgr,
        wallpaper: wallpaper_mgr,
        dock: None,
        file_grid: None,
        island: None,
        settings: None,
        tray: None,
        kb_hook: None,
        recording_hotkeys: false,
        hotkey_status: HotkeyStatus::default(),
        last_unread_by_app: HashMap::new(),
        last_flash_by_app: HashMap::new(),
        refresh_queued: false,
    }));
    APP_CTX_TLS.with(|s| *s.borrow_mut() = Some(Rc::clone(&app)));

    // Build DockWindow
    let app_for_dock = Rc::clone(&app);
    let dock_cb: Rc<RefCell<dyn FnMut(DockAction)>> = Rc::new(RefCell::new(move |action| {
        match action {
            DockAction::OpenSettings => {
                open_settings_detached();
                return;
            }
            DockAction::ToggleFileGrid(anchor, edge) => {
                toggle_file_grid_detached(Some((anchor, edge)));
                return;
            }
            DockAction::ActivateItem(item) => {
                activate_item_detached(item);
                return;
            }
            DockAction::EmptyRecycleBin(path) => {
                empty_recycle_bin_detached(path);
                return;
            }
            other => {
                if let Ok(mut app) = app_for_dock.try_borrow_mut() {
                    app.handle_dock_action(other);
                }
            }
        }
    }));
    let dock_win = DockWindow::new(
        config.dock.clone(),
        Rc::clone(&gfx),
        Rc::clone(&icons),
        dock_cb,
    )
    .ok();

    // Build FileGridWindow
    let app_for_fg = Rc::clone(&app);
    let fg_cb: Rc<RefCell<dyn FnMut(FileGridEvent)>> = Rc::new(RefCell::new(move |ev| {
        if let Ok(mut app) = app_for_fg.try_borrow_mut() {
            app.handle_file_grid_event(ev);
        } else if matches!(ev, FileGridEvent::Closed) {
            HOST_HWND_TLS.with(|cell| {
                let host = *cell.borrow();
                if !host.is_invalid() {
                    unsafe {
                        let _ = PostMessageW(host, WM_SYNC_FILE_GRID_OPEN, WPARAM(0), LPARAM(0));
                    }
                }
            });
        }
    }));
    let fg_win = FileGridWindow::new(
        config.resolved_file_grid_dir(),
        config.file_grid.clone(),
        config.dock.material,
        Rc::clone(&gfx),
        Rc::clone(&icons),
        fg_cb,
    )
    .ok()
    .map(Rc::new);

    // Build IslandWindow (Message-only Dynamic Island)
    let app_for_island = Rc::clone(&app);
    let island_cb: Rc<RefCell<dyn FnMut(IslandAction)>> = Rc::new(RefCell::new(move |action| {
        if let Ok(mut app) = app_for_island.try_borrow_mut() {
            app.handle_island_action(action);
        }
    }));
    let island_win = IslandWindow::new(
        config.island.clone(),
        Rc::clone(&gfx),
        Rc::clone(&icons),
        island_cb,
    )
    .ok();

    // Build SettingsHost
    let app_for_settings = Rc::clone(&app);
    let settings_cb: Rc<RefCell<dyn FnMut(SettingsAction)>> =
        Rc::new(RefCell::new(move |action| {
            if let Ok(mut app) = app_for_settings.try_borrow_mut() {
                app.handle_settings_action(action);
            }
        }));
    let settings_host = Rc::new(SettingsHost::new(Rc::clone(&gfx), settings_cb));

    // Build TrayIcon
    let tray = TrayIcon::new(host_hwnd);

    {
        let mut st = app.borrow_mut();
        st.dock = dock_win;
        st.file_grid = fg_win;
        st.island = island_win;
        st.settings = Some(settings_host);
        st.tray = Some(tray);
        st.sync_dock_apps_dir(true);
        st.register_hotkeys();
        let tb_cfg = st.config.taskbar.clone();
        st.taskbar.apply(tb_cfg);
        if let Some(dock) = &st.dock {
            dock.animate_for_taskbar_hidden(Some(st.taskbar.is_fully_hidden()));
        }
        let wp_cfg = st.config.wallpaper.clone();
        st.wallpaper.apply(wp_cfg);
        st.refresh_dock();
    }

    // Install lightweight event-driven WinEvent hooks (zero fast polling)
    let hook_ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];
    let mut hooks = Vec::new();
    for (min_ev, max_ev) in hook_ranges {
        let h = unsafe {
            SetWinEventHook(min_ev, max_ev, None, Some(win_event_cb), 0, 0, WINEVENT_OUTOFCONTEXT)
        };
        if !h.is_invalid() {
            hooks.push(h);
        }
    }

    // Gentle 3-second fallback sync + startup trim + 60-second idle memory compaction
    unsafe {
        let _ = SetTimer(host_hwnd, TIMER_FALLBACK_SYNC, 3000, None);
        let _ = SetTimer(host_hwnd, TIMER_TRIM_MEMORY, 2500, None);
        let _ = SetTimer(host_hwnd, TIMER_PERIODIC_TRIM, 60_000, None);
    }

    // Standard Win32 message loop (0% CPU when idle)
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    for h in hooks {
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }
    app.borrow_mut().shutdown();
    APP_CTX_TLS.with(|s| *s.borrow_mut() = None);
    unsafe {
        let _ = DestroyWindow(host_hwnd);
        CoUninitialize();
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::config::{AppConfig, DockEdge, DockMaterial, WallpaperFit};
    use crate::dock_model::{build_dock_items, RunningApp};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, PM_REMOVE};

    fn pump_messages() {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    #[test]
    fn config_roundtrip_and_sanitize() {
        let mut cfg = AppConfig::default();
        cfg.dock.icon_scale = 999;
        cfg.dock.icon_spacing = -5;
        cfg.dock.bottom_offset = 500;
        cfg.file_grid.icon_scale = 10;
        cfg.wallpaper.volume = 150;
        cfg.sanitize();
        assert_eq!(cfg.dock.icon_scale, 140);
        assert_eq!(cfg.dock.icon_spacing, 4);
        assert_eq!(cfg.dock.bottom_offset, 160);
        assert_eq!(cfg.file_grid.icon_scale, 50);
        assert_eq!(cfg.wallpaper.volume, 100);

        let json = serde_json::to_string(&cfg).expect("serialize");
        let parsed: AppConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, cfg);

        // Lume-style library + per-monitor wallpaper isolation & legacy migration check
        let mut wp = AppConfig::default().wallpaper;
        wp.enabled = true;
        wp.path = r"E:\data\img\hutao.mp4".to_string();
        wp.migrate_and_normalize();
        assert_eq!(wp.effective_path_for_screen(1), Some(r"E:\data\img\hutao.mp4"));
        assert_eq!(wp.effective_path_for_screen(2), None);
        assert!(wp.library.iter().any(|p| p == r"E:\data\img\hutao.mp4"));

        wp.apply_to_screen(2, r"C:\wp\s2.jpg".to_string());
        assert_eq!(wp.effective_path_for_screen(1), Some(r"E:\data\img\hutao.mp4"));
        assert_eq!(wp.effective_path_for_screen(2), Some(r"C:\wp\s2.jpg"));
        wp.stop_screen(1);
        assert_eq!(wp.effective_path_for_screen(1), None);
        assert_eq!(wp.effective_path_for_screen(2), Some(r"C:\wp\s2.jpg"));
        wp.remove_from_library(r"C:\wp\s2.jpg");
        assert_eq!(wp.effective_path_for_screen(2), None);
        assert!(!wp.is_applied_anywhere(r"C:\wp\s2.jpg"));

        // Custom hotkey validation & display formatting
        let hk = HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x4B);
        assert!(hk.is_valid());
        assert_eq!(hk.display_name(), "Ctrl + Shift + K");
        assert!(!HotkeySpec::new(MOD_ALT, 0x12).is_valid());
    }

    #[test]
    fn settings_window_open_sync_close_reopen_no_panic() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let actions_seen = Rc::new(RefCell::new(0usize));
        let seen_clone = Rc::clone(&actions_seen);
        let cb: Rc<RefCell<dyn FnMut(SettingsAction)>> = Rc::new(RefCell::new(move |_| {
            *seen_clone.borrow_mut() += 1;
        }));
        let gfx = Rc::new(GraphicsEngine::new().expect("d2d/dwrite/wic init"));
        let host = SettingsHost::new(gfx, cb);
        let mut cfg = AppConfig::default();
        cfg.dock.icon_scale = 110;
        cfg.file_grid.icon_scale = 90;
        cfg.wallpaper.fit = WallpaperFit::Fit;
        let hk = HotkeyStatus {
            dock_ok: true,
            taskbar_ok: true,
        };

        // Open first time
        host.open_or_focus(cfg.clone(), hk);
        pump_messages();
        // Focus & sync while open
        cfg.dock.icon_spacing = 16;
        host.open_or_focus(cfg.clone(), hk);
        pump_messages();
        // Close cleanly (tests RefCell temporary drop fix)
        host.close();
        pump_messages();
        // Reopen second time
        host.open_or_focus(cfg.clone(), hk);
        pump_messages();
        host.close();
        pump_messages();
        // Ensure initialization did NOT spuriously fire ConfigChanged
        assert_eq!(*actions_seen.borrow(), 0);
        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    fn unread_badge_and_installed_app_filter_work() {
        use crate::shell::{is_user_installed_app, parse_unread_count_from_title};
        assert_eq!(parse_unread_count_from_title("(3) Discord"), 3);
        assert_eq!(parse_unread_count_from_title("（12）微信"), 12);
        assert_eq!(parse_unread_count_from_title("[5] QQ"), 5);
        assert_eq!(parse_unread_count_from_title("钉钉 (7条新消息)"), 7);
        assert_eq!(parse_unread_count_from_title("Slack - 4 unread"), 4);
        assert_eq!(parse_unread_count_from_title("Report (2026)"), 0);

        assert!(!is_user_installed_app(r"C:\Windows\System32\svchost.exe"));
        assert!(!is_user_installed_app(
            r"C:\Program Files\WindowsApps\Microsoft.Foo\app.exe"
        ));
        assert!(!is_user_installed_app(
            r"C:\Program Files\App\crashpad_handler.exe"
        ));
        assert!(is_user_installed_app(r"C:\Program Files\Tencent\QQ\QQ.exe"));
        assert!(is_user_installed_app(r"D:\Software\WeChat\WeChat.exe"));

        // Foreground running apps must carry a real window handle; tray-only background apps
        // (e.g. Electron/Qt apps whose UI window is destroyed when closed to tray) may have 0.
        let mut tracker = RunningTracker::new();
        let (running, live_procs) = tracker.enumerate_snapshot(true);
        assert!(!live_procs.is_empty());
        for app in &running {
            assert!(!app.executable.is_empty());
            assert!(!app.name.is_empty());
            if !app.is_background {
                assert_ne!(
                    app.front_window, 0,
                    "visible running app {} must have a valid front_window handle",
                    app.executable
                );
                assert!(!app.windows.is_empty());
            }
        }
    }

    #[test]
    fn dock_and_file_grid_render_and_import_flow() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let gfx = Rc::new(GraphicsEngine::new().expect("d2d/dwrite/wic init"));
        let icons = Rc::new(RefCell::new(IconCache::new(64)));

        // Dock window creation + layout + summon + dismiss
        let dock_cb: Rc<RefCell<dyn FnMut(DockAction)>> = Rc::new(RefCell::new(|_| {}));
        let mut dock_cfg = AppConfig::default().dock;
        dock_cfg.pinned = vec![r"C:\Windows\explorer.exe".to_string()];
        let dock = DockWindow::new(dock_cfg.clone(), Rc::clone(&gfx), Rc::clone(&icons), dock_cb)
            .expect("create dock");
        let items = build_dock_items(
            &dock_cfg.pinned,
            &dock_cfg.pinned,
            &[RunningApp {
                executable: r"C:\Windows\explorer.exe".to_string(),
                name: "Explorer".to_string(),
                front_window: 0,
                windows: vec![],
                is_background: false,
                unread_count: 2,
            }],
            true,
            &[],
            true,
        );
        dock.set_config_and_items(dock_cfg.clone(), items);
        assert!(dock.toggle_summon());
        assert!(dock.is_summoned());
        dock.dismiss_summon();
        assert!(!dock.is_summoned());
        pump_messages();

        // File grid creation + managed import + unique naming + show/hide
        let tmp_root = std::env::temp_dir().join("lume_rust_test_grid");
        let tmp_src = std::env::temp_dir().join("lume_rust_test_src.txt");
        let _ = std::fs::remove_dir_all(&tmp_root);
        std::fs::write(&tmp_src, b"hello lume").expect("write temp file");

        let fg_cb: Rc<RefCell<dyn FnMut(FileGridEvent)>> = Rc::new(RefCell::new(|_| {}));
        let fg = FileGridWindow::new(
            tmp_root.clone(),
            AppConfig::default().file_grid,
            DockMaterial::Frosted,
            Rc::clone(&gfx),
            Rc::clone(&icons),
            fg_cb,
        )
        .expect("create file grid");

        let src_str = tmp_src.to_string_lossy().to_string();
        assert_eq!(fg.import_external_paths(&[src_str.clone()], false), 1);
        assert_eq!(fg.import_external_paths(&[src_str], false), 1);
        assert!(tmp_root.join("lume_rust_test_src.txt").exists());
        assert!(tmp_root.join("lume_rust_test_src (2).txt").exists());

        fg.show_at(
            RECT {
                left: 800,
                top: 950,
                right: 860,
                bottom: 1010,
            },
            DockEdge::Bottom,
        );
        pump_messages();
        assert!(fg.is_visible());
        fg.hide();
        pump_messages();

        drop(fg);
        drop(dock);
        let _ = std::fs::remove_file(&tmp_src);
        let _ = std::fs::remove_dir_all(&tmp_root);
        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    fn island_message_tabs_and_clear_on_app_open() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let gfx = Rc::new(GraphicsEngine::new().expect("d2d/dwrite/wic init"));
        let icons = Rc::new(RefCell::new(IconCache::new(64)));
        let cb: Rc<RefCell<dyn FnMut(IslandAction)>> = Rc::new(RefCell::new(|_| {}));
        let island = IslandWindow::new(AppConfig::default().island, gfx, icons, cb)
            .expect("create dynamic island");

        assert_eq!(island.message_count(), 0);
        // Always-on idle clock pill is visible by default when enabled
        assert!(island.is_visible());

        island.push_message(
            r"c:\app\weixin.exe".to_string(),
            r"C:\App\Weixin.exe".to_string(),
            "微信".to_string(),
            "收到新消息 · 点击打开".to_string(),
            0,
        );
        island.push_message(
            r"c:\app\weixin.exe".to_string(),
            r"C:\App\Weixin.exe".to_string(),
            "微信".to_string(),
            "收到第2条消息 · 点击打开".to_string(),
            0,
        );
        island.push_message(
            r"c:\app\qq.exe".to_string(),
            r"C:\App\QQ.exe".to_string(),
            "QQ".to_string(),
            "有 3 条未读消息 · 点击打开".to_string(),
            0,
        );
        pump_messages();
        assert_eq!(island.message_count(), 3);
        assert!(island.is_visible());

        // Opening WeChat clears only WeChat messages; QQ message remains
        island.clear_app(r"c:\app\weixin.exe");
        pump_messages();
        assert_eq!(island.message_count(), 1);
        assert!(island.is_visible());

        // Opening QQ clears remaining message; island collapses back to visible idle clock pill
        island.clear_app(r"c:\app\qq.exe");
        pump_messages();
        assert_eq!(island.message_count(), 0);
        assert!(island.is_visible());

        // Disabling Dynamic Island hides it completely
        let mut disabled_cfg = AppConfig::default().island;
        disabled_cfg.enabled = false;
        island.set_config(disabled_cfg);
        pump_messages();
        assert!(!island.is_visible());

        drop(island);
        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    fn tray_tooltip_matching_is_precise_and_universal() {
        use crate::shell::score_tray_tooltip_match;

        let wechat = vec!["微信".to_string(), "Weixin".to_string()];
        let wecom = vec!["企业微信".to_string(), "WXWork".to_string()];
        let clash = vec!["Clash Verge".to_string(), "clash-verge".to_string()];
        let docker = vec!["Docker Desktop".to_string()];

        // Exact first-line match beats partial/other-app tooltips
        let s_exact = score_tray_tooltip_match(" 微信", &wechat);
        let s_wecom = score_tray_tooltip_match(" 企业微信: 文子胥", &wechat);
        assert!(s_exact >= 1000, "exact WeChat match should be >= 1000, got {s_exact}");
        assert_eq!(s_wecom, 0, "WeChat must not match WeCom tooltip");

        let s_wecom_exact = score_tray_tooltip_match(" 企业微信: 文子胥", &wecom);
        assert!(s_wecom_exact >= 600, "WeCom prefix match should be >= 600, got {s_wecom_exact}");

        let s_clash = score_tray_tooltip_match(" Clash Verge 2.5.3\nRule Mode", &clash);
        assert!(s_clash >= 600, "Clash Verge match should be >= 600, got {s_clash}");

        let s_docker = score_tray_tooltip_match(" Docker Desktop running", &docker);
        assert!(s_docker >= 600, "Docker Desktop match should be >= 600, got {s_docker}");

        // Live UIA tray discovery must work under STA COM even when Shell_TrayWnd is hidden
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let live_icons = crate::shell::debug_list_tray_icon_names();
        eprintln!("LIVE_RUST_TRAY_ICONS ({}): {:?}", live_icons.len(), live_icons);
        assert!(
            !live_icons.is_empty(),
            "Rust UIA must discover live Windows tray icons even when taskbar is hidden"
        );
        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    fn file_grid_defaults_to_install_directory() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.file_grid.storage_dir, None);
        let expected = crate::config::install_dir().join("file_grid");
        assert_eq!(cfg.resolved_file_grid_dir(), expected);

        cfg.file_grid.storage_dir = Some(r"D:\CustomGrid".to_string());
        assert_eq!(
            cfg.resolved_file_grid_dir(),
            std::path::PathBuf::from(r"D:\CustomGrid")
        );
    }

    #[test]
    fn system_autostart_registry_roundtrip() {
        use crate::shell::{is_auto_start_enabled_for_name, set_auto_start_enabled_for_name};
        let test_val = "eniu_unit_test_autostart";
        assert!(set_auto_start_enabled_for_name(test_val, false));
        assert!(!is_auto_start_enabled_for_name(test_val));

        assert!(set_auto_start_enabled_for_name(test_val, true));
        assert!(is_auto_start_enabled_for_name(test_val));

        assert!(set_auto_start_enabled_for_name(test_val, false));
        assert!(!is_auto_start_enabled_for_name(test_val));
    }

    #[test]
    #[ignore]
    fn live_e2e_hidden_and_visible_taskbar_all_apps() {
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, IsWindowVisible, IsZoomed, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE,
            WM_SYSCOMMAND,
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }

        let mut tracker = RunningTracker::new();
        let running = tracker.enumerate(true);
        let targets: Vec<(String, isize)> = ["weixin.exe", "wxwork.exe", "clash-verge.exe"]
            .iter()
            .filter_map(|fname| {
                running
                    .iter()
                    .find(|a| a.executable.to_ascii_lowercase().ends_with(fname))
                    .map(|a| (a.executable.clone(), a.front_window))
            })
            .collect();
        eprintln!("E2E_TARGETS: {:?}", targets);
        assert!(!targets.is_empty(), "expected running background apps");

        // Ensure all test targets start closed in tray
        for (exe, raw_h) in &targets {
            let h = HWND(*raw_h as *mut c_void);
            if unsafe { IsWindowVisible(h).as_bool() } {
                unsafe {
                    let _ = PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
                }
                std::thread::sleep(std::time::Duration::from_millis(450));
            }
            eprintln!("PRE_STATE {}: vis={}", exe, unsafe { IsWindowVisible(h).as_bool() });
        }

        // Test under BOTH fully_hidden = true (ABS_AUTOHIDE + SW_HIDE) AND fully_hidden = false!
        for hidden_mode in [true, false] {
            let mut tb_cfg = AppConfig::default().taskbar;
            tb_cfg.enabled = true;
            tb_cfg.fully_hidden = hidden_mode;
            tb_cfg.transparent = true;
            let mut tb = TaskbarManager::new(tb_cfg.clone());
            tb.apply(tb_cfg);
            std::thread::sleep(std::time::Duration::from_millis(700));
            eprintln!("=== MODE hidden_taskbar={} ===", hidden_mode);

            for (exe, raw_h) in &targets {
                let h = HWND(*raw_h as *mut c_void);
                let orig_zoomed = unsafe { IsZoomed(h).as_bool() };

                // 1. Open from tray via exact Island/Dock Rust code path!
                activate_app_by_target(exe, &[*raw_h], 0);
                std::thread::sleep(std::time::Duration::from_millis(500));
                let vis_open = unsafe { IsWindowVisible(h).as_bool() };
                eprintln!(
                    "  [hidden={}] OPEN {} -> vis={} zoomed={} (orig_zoomed={})",
                    hidden_mode,
                    exe,
                    vis_open,
                    unsafe { IsZoomed(h).as_bool() },
                    orig_zoomed
                );
                assert!(vis_open, "app {exe} failed to open when hidden_mode={hidden_mode}");

                // 2. Test Minimize -> Restore via Dock/Island code path!
                unsafe {
                    let _ = PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
                }
                std::thread::sleep(std::time::Duration::from_millis(350));
                assert!(
                    unsafe { IsIconic(h).as_bool() },
                    "app {exe} failed to minimize when hidden_mode={hidden_mode}"
                );
                activate_app_by_target(exe, &[*raw_h], 0);
                std::thread::sleep(std::time::Duration::from_millis(400));
                assert!(
                    unsafe { !IsIconic(h).as_bool() && IsWindowVisible(h).as_bool() },
                    "app {exe} failed to restore from minimize when hidden_mode={hidden_mode}"
                );

                // 3. Test Maximize -> Minimize -> Restore preserves maximized state!
                if !unsafe { IsZoomed(h).as_bool() } {
                    unsafe {
                        let _ = PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_MAXIMIZE as usize), LPARAM(0));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
                let is_max_before = unsafe { IsZoomed(h).as_bool() };
                unsafe {
                    let _ = PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
                }
                std::thread::sleep(std::time::Duration::from_millis(350));
                activate_app_by_target(exe, &[*raw_h], 0);
                std::thread::sleep(std::time::Duration::from_millis(400));
                let is_max_after = unsafe { IsZoomed(h).as_bool() };
                assert_eq!(
                    is_max_before, is_max_after,
                    "app {exe} lost maximized state on restore (hidden_mode={hidden_mode})"
                );
                if !orig_zoomed && is_max_after {
                    unsafe {
                        let _ = PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_RESTORE as usize), LPARAM(0));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }

                // 4. Test Close (SC_CLOSE) cleanly hides back to background tray!
                unsafe {
                    let _ = PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
                let vis_closed = unsafe { IsWindowVisible(h).as_bool() };
                eprintln!(
                    "  [hidden={}] CLOSE {} -> vis={} (expected false = back in tray)",
                    hidden_mode, exe, vis_closed
                );
                assert!(
                    !vis_closed,
                    "app {exe} failed to close back to tray when hidden_mode={hidden_mode}"
                );
            }

            tb.restore_all();
            std::thread::sleep(std::time::Duration::from_millis(300));
        }

        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    fn island_config_ignore_transparent_and_absolute_pos() {
        let mut cfg = AppConfig::default();
        cfg.island.style = crate::config::IslandStyle::Transparent;
        cfg.island.custom_position = true;
        cfg.island.screen_index = 2;
        cfg.island.pos_x = 640;
        cfg.island.pos_y = 320;
        assert!(cfg.island.add_ignored_app(r"C:\Program Files\WeChat\WeChat.exe"));
        assert!(!cfg.island.add_ignored_app("wechat.exe"));
        assert!(cfg.island.is_app_ignored(r"D:\Apps\WECHAT.EXE"));
        assert!(!cfg.island.is_app_ignored(r"C:\Windows\notepad.exe"));

        let json = serde_json::to_string(&cfg).unwrap();
        let mut parsed: AppConfig = serde_json::from_str(&json).unwrap();
        parsed.sanitize();
        assert_eq!(parsed.island.style, crate::config::IslandStyle::Transparent);
        assert!(parsed.island.custom_position);
        assert_eq!(parsed.island.screen_index, 2);
        assert_eq!(parsed.island.pos_x, 640);
        assert_eq!(parsed.island.pos_y, 320);
        assert_eq!(parsed.island.ignored_apps, vec!["wechat.exe".to_string()]);
        assert!(parsed.island.remove_ignored_app("WECHAT.EXE"));
        assert!(!parsed.island.is_app_ignored("wechat.exe"));
    }

    #[test]
    fn island_clear_all_returns_to_idle_clock_pill() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let gfx = Rc::new(GraphicsEngine::new().expect("gfx init"));
        let icons = Rc::new(RefCell::new(IconCache::new(16)));
        let cb: Rc<RefCell<dyn FnMut(IslandAction)>> = Rc::new(RefCell::new(|_| {}));
        let mut cfg = crate::config::IslandConfig::default();
        cfg.style = crate::config::IslandStyle::Transparent;
        cfg.custom_position = true;
        cfg.pos_x = 240;
        cfg.pos_y = 120;
        let island = IslandWindow::new(cfg, gfx, icons, cb).expect("island create");
        assert!(island.is_visible());
        island.push_message(
            "a.exe".into(),
            "a.exe".into(),
            "AppA".into(),
            "msg 1".into(),
            0,
        );
        island.push_message(
            "b.exe".into(),
            "b.exe".into(),
            "AppB".into(),
            "msg 2".into(),
            0,
        );
        assert_eq!(island.message_count(), 2);
        island.clear_all();
        assert_eq!(island.message_count(), 0);
        assert!(island.is_visible());
        drop(island);
        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    #[ignore]
    fn live_e2e_win11_pure_transparent_taskbar() {
        let mut tb_cfg = AppConfig::default().taskbar;
        tb_cfg.enabled = true;
        tb_cfg.fully_hidden = false;
        tb_cfg.transparent = true;
        let mut tb = TaskbarManager::new(tb_cfg.clone());
        tb.apply(tb_cfg);
        std::thread::sleep(std::time::Duration::from_millis(600));
        let (stage, applied, hr, hwnd) = tb.tap_diagnostics();
        eprintln!(
            "TAP_DIAG_ON: stage={} applied={} hr=0x{:08X} tap_hwnd=0x{:X}",
            stage, applied, hr, hwnd
        );
        assert_eq!(stage, 5, "TAP did not reach Ready stage (hr=0x{:08X})", hr);
        assert!(hwnd != 0, "TAP message window HWND missing");
        assert!(applied >= 2, "Expected >=2 XAML taskbar elements (BackgroundFill/Stroke), got {}", applied);

        // Cleanly restore before exit
        tb.restore_all();
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    #[test]
    fn dock_apps_dir_file_grid_toggle_and_recycle_bin_detection() {
        let mut cfg = AppConfig::default();
        assert!(cfg.file_grid.enabled);
        assert!(cfg.resolved_dock_apps_dir().ends_with("dock_apps"));

        cfg.dock.storage_dir = Some(r"D:\CustomDockApps".to_string());
        assert_eq!(
            cfg.resolved_dock_apps_dir(),
            std::path::PathBuf::from(r"D:\CustomDockApps")
        );

        // When file_grid.enabled == false, Dock omits FileGrid item
        let items_off = build_dock_items(&[], &[], &[], false, &[], false);
        assert!(items_off.is_empty());
        let items_on = build_dock_items(&[], &[], &[], false, &[], true);
        assert_eq!(items_on.len(), 1);
        assert_eq!(items_on[0].kind, crate::dock_model::DockItemKind::FileGrid);

        // Recycle Bin detection
        assert!(crate::shell::is_recycle_bin_path(
            r"shell:::{645FF040-5081-101B-9F08-00AA002F954E}",
            ""
        ));
        assert!(crate::shell::is_recycle_bin_path(r"C:\dock_apps\回收站.lnk", ""));
        assert!(crate::shell::is_recycle_bin_path(
            r"C:\dock_apps\Recycle Bin.lnk",
            ""
        ));
        assert!(!crate::shell::is_recycle_bin_path(
            r"C:\Windows\notepad.exe",
            r"C:\Windows\notepad.exe"
        ));
    }

    #[test]
    fn file_grid_reentrant_toggle_and_hide_never_panics() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let gfx = Rc::new(GraphicsEngine::new().expect("d2d gfx"));
        let icons = Rc::new(RefCell::new(IconCache::new(32)));
        let shared = Rc::new(RefCell::new(0u32));
        let shared_cb = Rc::clone(&shared);
        let cb: Rc<RefCell<dyn FnMut(FileGridEvent)>> = Rc::new(RefCell::new(move |ev| {
            if matches!(ev, FileGridEvent::Closed) {
                if let Ok(mut guard) = shared_cb.try_borrow_mut() {
                    *guard += 1;
                }
            }
        }));
        let tmp_dir = std::env::temp_dir().join("eniu_test_file_grid_reentrant");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let fg = FileGridWindow::new(
            tmp_dir.clone(),
            crate::config::FileGridConfig::default(),
            DockMaterial::Frosted,
            gfx,
            icons,
            cb,
        )
        .expect("file grid window");

        let anchor = RECT {
            left: 600,
            top: 960,
            right: 660,
            bottom: 1020,
        };
        // Simulate holding a RefCell borrow while toggling/showing/hiding File Grid
        {
            let _held_borrow = shared.borrow_mut();
            fg.toggle_at(anchor, DockEdge::Bottom);
            pump_messages();
            assert!(fg.is_visible());
            // Losing window activation (e.g. moving mouse quickly over another app) must NOT hide File Grid
            let fg_cls = to_wide("EniuFileGridWindow");
            if let Ok(fg_hwnd) = unsafe {
                windows::Win32::UI::WindowsAndMessaging::FindWindowW(
                    PCWSTR(fg_cls.as_ptr()),
                    PCWSTR::null(),
                )
            } {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                        fg_hwnd,
                        windows::Win32::UI::WindowsAndMessaging::WM_ACTIVATE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            pump_messages();
            assert!(
                fg.is_visible(),
                "File Grid must remain visible on WM_ACTIVATE(WA_INACTIVE) without outside click"
            );
            fg.hide();
            pump_messages();
            assert!(!fg.is_visible());
        }
        // Programmatic show_at + hide must never fire spurious Closed callbacks
        assert_eq!(*shared.borrow(), 0);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn dc_layered_surface_preserves_premultiplied_alpha() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let gfx = GraphicsEngine::new().expect("d2d gfx");
        let mut surface = crate::surface::LayeredSurface::new();
        let rt = surface.ensure_size(&gfx, 64, 64, 96.0).expect("dc surface").clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            crate::surface::fill_rounded_rect(
                &rt,
                windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                    left: 16.0,
                    top: 16.0,
                    right: 48.0,
                    bottom: 48.0,
                },
                4.0,
                crate::surface::rgba(255, 128, 0, 0.5),
            );
            rt.EndDraw(None, None).expect("end draw");
        }
        // Outside painted rect must be completely transparent
        assert_eq!(surface.debug_pixel(2, 2), Some([0, 0, 0, 0]));
        // Inside painted rect must carry premultiplied translucent BGRA (~alpha 128)
        let center = surface.debug_pixel(32, 32).expect("center pixel");
        assert!(center[3] >= 120 && center[3] <= 136, "expected alpha ~128, got {:?}", center);
        assert!(center[2] >= 120 && center[2] <= 136, "expected premul R ~128, got {:?}", center);
        assert!(center[1] >= 58 && center[1] <= 70, "expected premul G ~64, got {:?}", center);
        assert_eq!(center[0], 0, "expected B == 0, got {:?}", center);
        surface.release();
    }

    #[test]
    fn dock_click_debounce_collapses_rapid_clicks_within_1s() {
        let mut last = None;
        let t0 = Instant::now();
        // 1st click on Recycle Bin -> allowed
        assert!(!crate::dock_window::should_debounce_key(
            &mut last,
            "pin|recycle_bin",
            t0
        ));
        // Double-click / triple-click within 1000ms -> debounced
        assert!(crate::dock_window::should_debounce_key(
            &mut last,
            "pin|recycle_bin",
            t0 + std::time::Duration::from_millis(120)
        ));
        assert!(crate::dock_window::should_debounce_key(
            &mut last,
            "pin|recycle_bin",
            t0 + std::time::Duration::from_millis(999)
        ));
        // Click after >= 1000ms -> allowed again
        assert!(!crate::dock_window::should_debounce_key(
            &mut last,
            "pin|recycle_bin",
            t0 + std::time::Duration::from_millis(1000)
        ));
        // Clicking a different icon immediately -> allowed
        assert!(!crate::dock_window::should_debounce_key(
            &mut last,
            "pin|chrome",
            t0 + std::time::Duration::from_millis(1050)
        ));
    }

    #[test]
    fn island_manual_position_input_clamps_to_display_bounds() {
        // 1920x1080 @ 96 DPI (1.0x): idle pill is 88x32 -> max is 1832 x 1048
        let (mx1, my1) = crate::settings_window::island_max_bounds(1920, 1080, 96.0);
        assert_eq!((mx1, my1), (1832, 1048));
        // 2560x1440 @ 144 DPI (1.5x): idle pill is 132x48 -> max is 2428 x 1392
        let (mx2, my2) = crate::settings_window::island_max_bounds(2560, 1440, 144.0);
        assert_eq!((mx2, my2), (2428, 1392));

        // Clamping: empty / negative -> 0, overflow / above max -> max, valid -> exact
        assert_eq!(crate::settings_window::clamp_island_axis_input("", mx2), 0);
        assert_eq!(
            crate::settings_window::clamp_island_axis_input("-50", mx2),
            0
        );
        assert_eq!(crate::settings_window::clamp_island_axis_input("0", mx2), 0);
        assert_eq!(
            crate::settings_window::clamp_island_axis_input("1280", mx2),
            1280
        );
        assert_eq!(
            crate::settings_window::clamp_island_axis_input("2560", mx2),
            2428
        );
        assert_eq!(
            crate::settings_window::clamp_island_axis_input("9999999999999", mx2),
            2428
        );
    }
}
