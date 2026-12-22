#![cfg(windows)]
#![allow(non_snake_case)]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use windows::core::{GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, CloseHandle, E_NOINTERFACE, E_POINTER,
    HANDLE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, S_FALSE, S_OK, WPARAM,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, GetModuleFileNameW, GetProcAddress, LoadLibraryExW,
    LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenEventW, OpenProcess, SetEvent, WaitForSingleObject,
    EVENT_MODIFY_STATE, INFINITE, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, IsWindow, PostMessageW, RegisterClassExW,
    HHOOK, HWND_MESSAGE, WM_APP, WNDCLASSEXW,
};

pub const TAP_SHARED_MAGIC: u32 = 0x454E_4955; // "ENIU"
pub const TAP_SHARED_VERSION: u32 = 2;
pub const WM_TAP_APPLY: u32 = WM_APP + 0x55;
pub const MAX_TAP_THREADS: usize = 8;

/// Unique CLSID for eniu's XAML Diagnostics TAP object.
const CLSID_ENIU_TAP: GUID = GUID::from_u128(0x9e7b42a1_5c3d_4a18_b7e2_6d81c4f0a322);

// Standard Win32 / XAML Diagnostics / WinRT COM IIDs
const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const IID_ICLASSFACTORY: GUID = GUID::from_u128(0x00000001_0000_0000_c000_000000000046);
const IID_IOBJECTWITHSITE: GUID = GUID::from_u128(0xfc4801a3_2ba9_11cf_a229_00aa003d7352);
const IID_IXAMLDIAGNOSTICS: GUID = GUID::from_u128(0x18c9e2b6_3f43_4116_9f2b_ff935d7770d2);
const IID_IVISUALTREESERVICE: GUID = GUID::from_u128(0xa593b11a_d17f_48bb_8f66_83910731c8a5);
const IID_IVISUALTREESERVICECALLBACK: GUID = GUID::from_u128(0xaa7a8931_80e4_4fec_8f3b_553f87b4966e);
const IID_IVISUALTREESERVICECALLBACK2: GUID = GUID::from_u128(0xbad9eb88_ae77_4397_b948_5fa2db0a19ea);
const IID_IUIELEMENT: GUID = GUID::from_u128(0x676d0be9_b65c_41c6_ba40_58cf87f201c1);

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

static SELF_MODULE: AtomicIsize = AtomicIsize::new(0);
static INSTALL_STARTED: AtomicBool = AtomicBool::new(false);
static WATCHED_OWNER_PID: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// Shared memory helpers
// ---------------------------------------------------------------------------

struct SharedView {
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

impl SharedView {
    fn open_for_current_process() -> Option<Self> {
        let name = wide(&format!(
            "Local\\Eniu.TaskbarTap.v4.{}",
            unsafe { GetCurrentProcessId() }
        ));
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
            Some(Self { mapping, view })
        }
    }

    fn state(&self) -> &TapSharedState {
        unsafe { &*(self.view.Value as *const TapSharedState) }
    }
}

impl Drop for SharedView {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.mapping);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn signal_ready_event() {
    let name = wide(&format!(
        "Local\\Eniu.TaskbarTap.Ready.v4.{}",
        unsafe { GetCurrentProcessId() }
    ));
    unsafe {
        if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) {
            let _ = SetEvent(ev);
            let _ = CloseHandle(ev);
        }
    }
}

fn update_shared_diag(stage: u32, hr: HRESULT) {
    if let Some(sh) = SharedView::open_for_current_process() {
        let st = sh.state();
        st.stage.store(stage, Ordering::Release);
        st.last_hr.store(hr.0 as u32, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// Raw COM / XAML Diagnostics ABI definitions (verified from Windows SDK xamlOM.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct SourceInfo {
    file_name: *mut u16,
    line_number: u32,
    column_number: u32,
    char_position: u32,
    hash: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ParentChildRelation {
    parent: u64,
    child: u64,
    child_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VisualElement {
    handle: u64,
    src_info: SourceInfo,
    elem_type: *mut u16,
    name: *mut u16,
    num_children: u32,
}

const MUTATION_ADD: i32 = 0;
const MUTATION_REMOVE: i32 = 1;

#[repr(C)]
struct IUnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct IVisualTreeServiceVtbl {
    base: IUnknownVtbl,
    advise_visual_tree_change: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    unadvise_visual_tree_change: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct IXamlDiagnosticsVtbl {
    base: IUnknownVtbl,
    get_dispatcher: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    get_ui_layer: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    get_application: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    get_inspectable_from_handle:
        unsafe extern "system" fn(*mut c_void, u64, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct IUIElementVtbl {
    base: IUnknownVtbl,
    get_iids: *const c_void,
    get_runtime_class_name: *const c_void,
    get_trust_level: *const c_void,
    get_desired_size: *const c_void,
    get_allow_drop: *const c_void,
    put_allow_drop: *const c_void,
    get_opacity: unsafe extern "system" fn(*mut c_void, *mut f64) -> HRESULT,
    put_opacity: unsafe extern "system" fn(*mut c_void, f64) -> HRESULT,
}

unsafe fn com_qi(obj: *mut c_void, iid: &GUID) -> Option<*mut c_void> {
    if obj.is_null() {
        return None;
    }
    let vtbl = *(obj as *const *const IUnknownVtbl);
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = ((*vtbl).query_interface)(obj, iid as *const GUID, &mut out);
    if hr.is_ok() && !out.is_null() {
        Some(out)
    } else {
        None
    }
}

unsafe fn com_addref(obj: *mut c_void) {
    if !obj.is_null() {
        let vtbl = *(obj as *const *const IUnknownVtbl);
        ((*vtbl).add_ref)(obj);
    }
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let vtbl = *(obj as *const *const IUnknownVtbl);
        ((*vtbl).release)(obj);
    }
}

unsafe fn ui_element_get_opacity(elem: *mut c_void) -> Option<f64> {
    if elem.is_null() {
        return None;
    }
    let vtbl = *(elem as *const *const IUIElementVtbl);
    let mut val = 1.0f64;
    if ((*vtbl).get_opacity)(elem, &mut val).is_ok() {
        Some(val)
    } else {
        None
    }
}

unsafe fn ui_element_put_opacity(elem: *mut c_void, opacity: f64) -> bool {
    if elem.is_null() {
        return false;
    }
    let vtbl = *(elem as *const *const IUIElementVtbl);
    ((*vtbl).put_opacity)(elem, opacity).is_ok()
}

unsafe fn bstr_to_string(ptr: *mut u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // BSTR stores its byte length in the u32 immediately preceding the wide-char pointer.
    let byte_len = *(ptr.cast::<u8>().sub(4) as *const u32) as usize;
    let char_len = (byte_len / 2).min(512);
    if char_len == 0 {
        return String::new();
    }
    let slice = std::slice::from_raw_parts(ptr, char_len);
    String::from_utf16_lossy(slice)
}

// ---------------------------------------------------------------------------
// XAML UI thread state + message-only control window
// ---------------------------------------------------------------------------

struct TargetElem {
    ui_element: *mut c_void,
    original_opacity: f64,
}

impl Drop for TargetElem {
    fn drop(&mut self) {
        unsafe {
            let _ = ui_element_put_opacity(self.ui_element, self.original_opacity);
            com_release(self.ui_element);
        }
    }
}

struct XamlUiState {
    msg_hwnd: HWND,
    shared_slot: Option<usize>,
    parent_of: HashMap<u64, u64>,
    frames: HashSet<u64>,
    pending_rects: HashSet<u64>,
    targets: HashMap<u64, TargetElem>,
}

impl XamlUiState {
    fn new() -> Self {
        Self {
            msg_hwnd: HWND::default(),
            shared_slot: None,
            parent_of: HashMap::new(),
            frames: HashSet::new(),
            pending_rects: HashSet::new(),
            targets: HashMap::new(),
        }
    }

    fn is_inside_taskbar_frame(&self, mut handle: u64) -> bool {
        for _ in 0..16 {
            if self.frames.contains(&handle) {
                return true;
            }
            match self.parent_of.get(&handle) {
                Some(&p) if p != 0 && p != handle => handle = p,
                _ => return false,
            }
        }
        false
    }

    fn ensure_registered_msg_window(&mut self) {
        if self.msg_hwnd.is_invalid() || unsafe { !IsWindow(self.msg_hwnd).as_bool() } {
            let hmod = HMODULE(SELF_MODULE.load(Ordering::Acquire) as *mut c_void);
            let cls = wide("EniuTaskbarTapMsgWndV4");
            unsafe {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(tap_msg_wnd_proc),
                    hInstance: hmod.into(),
                    lpszClassName: PCWSTR(cls.as_ptr()),
                    ..Default::default()
                };
                RegisterClassExW(&wc);
                if let Ok(hwnd) = CreateWindowExW(
                    Default::default(),
                    PCWSTR(cls.as_ptr()),
                    PCWSTR::null(),
                    Default::default(),
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    None,
                    hmod,
                    None,
                ) {
                    self.msg_hwnd = hwnd;
                }
            }
        }
        if self.msg_hwnd.is_invalid() {
            return;
        }
        let Some(sh) = SharedView::open_for_current_process() else {
            return;
        };
        let st = sh.state();
        let raw = self.msg_hwnd.0 as isize;
        if let Some(slot) = self.shared_slot {
            st.tap_hwnds[slot].store(raw, Ordering::Release);
            return;
        }
        for i in 0..MAX_TAP_THREADS {
            let existing = st.tap_hwnds[i].load(Ordering::Acquire);
            if existing == raw {
                self.shared_slot = Some(i);
                return;
            }
            if existing == 0
                && st.tap_hwnds[i]
                    .compare_exchange(0, raw, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                self.shared_slot = Some(i);
                return;
            }
        }
    }

    fn apply_all_targets(&mut self) {
        if self.targets.is_empty() {
            return;
        }
        self.ensure_registered_msg_window();
        let Some(sh) = SharedView::open_for_current_process() else {
            return;
        };
        let st = sh.state();
        let transparent = st.desired_transparent.load(Ordering::Acquire) != 0;
        let owner_pid = st.owner_pid.load(Ordering::Acquire);
        ensure_owner_watchdog(owner_pid);

        let mut applied = 0u32;
        for target in self.targets.values() {
            let opacity = if transparent {
                0.0
            } else {
                target.original_opacity
            };
            unsafe {
                if ui_element_put_opacity(target.ui_element, opacity) {
                    applied += 1;
                }
            }
        }
        if let Some(slot) = self.shared_slot {
            st.applied_counts[slot].store(applied, Ordering::Release);
        }
    }

    fn try_bind_rect(&mut self, handle: u64, diag: *mut c_void) {
        if self.targets.contains_key(&handle) || !self.is_inside_taskbar_frame(handle) {
            return;
        }
        unsafe {
            let vtbl = *(diag as *const *const IXamlDiagnosticsVtbl);
            let mut insp: *mut c_void = std::ptr::null_mut();
            let hr = ((*vtbl).get_inspectable_from_handle)(diag, handle, &mut insp);
            if hr.is_err() || insp.is_null() {
                return;
            }
            let ui_opt = com_qi(insp, &IID_IUIELEMENT);
            com_release(insp);
            let Some(ui_elem) = ui_opt else {
                return;
            };
            let orig = ui_element_get_opacity(ui_elem).unwrap_or(1.0);
            let orig_safe = if orig > 0.05 { orig } else { 1.0 };
            self.targets.insert(
                handle,
                TargetElem {
                    ui_element: ui_elem,
                    original_opacity: orig_safe,
                },
            );
        }
        self.pending_rects.remove(&handle);
        self.apply_all_targets();
    }
}

thread_local! {
    static UI_STATE: RefCell<XamlUiState> = RefCell::new(XamlUiState::new());
}

unsafe extern "system" fn tap_msg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TAP_APPLY {
        UI_STATE.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.apply_all_targets();
            }
        });
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_owner_watchdog(owner_pid: u32) {
    if owner_pid == 0 {
        return;
    }
    let prev = WATCHED_OWNER_PID.swap(owner_pid, Ordering::AcqRel);
    if prev == owner_pid {
        return;
    }
    let _ = std::thread::spawn(move || unsafe {
        if let Ok(proc_h) = OpenProcess(PROCESS_SYNCHRONIZE, false, owner_pid) {
            let _ = WaitForSingleObject(proc_h, INFINITE);
            let _ = CloseHandle(proc_h);
            // If no newer eniu instance took ownership, auto-restore all taskbar opacities to 1.0!
            if WATCHED_OWNER_PID.load(Ordering::Acquire) == owner_pid {
                if let Some(sh) = SharedView::open_for_current_process() {
                    let st = sh.state();
                    if st.owner_pid.load(Ordering::Acquire) == owner_pid {
                        st.desired_transparent.store(0, Ordering::Release);
                        for slot in &st.tap_hwnds {
                            let raw = slot.load(Ordering::Acquire);
                            if raw != 0 {
                                let target = HWND(raw as *mut c_void);
                                if IsWindow(target).as_bool() {
                                    let _ = PostMessageW(target, WM_TAP_APPLY, WPARAM(0), LPARAM(0));
                                }
                            }
                        }
                    }
                }
                let _ = WATCHED_OWNER_PID.compare_exchange(
                    owner_pid,
                    0,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
            }
        }
    });
}

// ---------------------------------------------------------------------------
// VisualTreeWatcher (implements IVisualTreeServiceCallback2)
// ---------------------------------------------------------------------------

#[repr(C)]
struct VisualTreeCallback2Vtbl {
    base: IUnknownVtbl,
    on_visual_tree_change:
        unsafe extern "system" fn(*mut c_void, ParentChildRelation, VisualElement, i32) -> HRESULT,
    on_element_state_changed:
        unsafe extern "system" fn(*mut c_void, u64, i32, PCWSTR) -> HRESULT,
}

#[repr(C)]
struct VisualTreeWatcher {
    vtbl: *const VisualTreeCallback2Vtbl,
    refs: AtomicU32,
    xaml_diag: *mut c_void,
    tree_service: *mut c_void,
}

static WATCHER_VTBL: VisualTreeCallback2Vtbl = VisualTreeCallback2Vtbl {
    base: IUnknownVtbl {
        query_interface: watcher_qi,
        add_ref: watcher_addref,
        release: watcher_release,
    },
    on_visual_tree_change: watcher_on_visual_tree_change,
    on_element_state_changed: watcher_on_element_state_changed,
};

unsafe extern "system" fn watcher_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if riid.is_null() {
        return E_NOINTERFACE;
    }
    let id = *riid;
    if id == IID_IUNKNOWN
        || id == IID_IVISUALTREESERVICECALLBACK
        || id == IID_IVISUALTREESERVICECALLBACK2
    {
        watcher_addref(this);
        *ppv = this;
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn watcher_addref(this: *mut c_void) -> u32 {
    let me = &*(this as *const VisualTreeWatcher);
    me.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn watcher_release(this: *mut c_void) -> u32 {
    let me = &*(this as *const VisualTreeWatcher);
    let prev = me.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let boxed = Box::from_raw(this as *mut VisualTreeWatcher);
        com_release(boxed.xaml_diag);
        com_release(boxed.tree_service);
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn watcher_on_visual_tree_change(
    this: *mut c_void,
    relation: ParentChildRelation,
    element: VisualElement,
    mutation_type: i32,
) -> HRESULT {
    let me = &*(this as *const VisualTreeWatcher);

    if mutation_type == MUTATION_ADD {
        let elem_type = bstr_to_string(element.elem_type);
        let elem_name = bstr_to_string(element.name);

        UI_STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            if relation.parent != 0 {
                st.parent_of.insert(element.handle, relation.parent);
            }
            let is_frame = elem_type.ends_with("TaskbarFrame") || elem_name == "TaskbarFrame";
            if is_frame {
                st.frames.insert(element.handle);
                // Re-check any pending BackgroundFill/BackgroundStroke elements that arrived earlier
                let pending: Vec<u64> = st.pending_rects.iter().copied().collect();
                for h in pending {
                    st.try_bind_rect(h, me.xaml_diag);
                }
            } else if elem_name == "BackgroundFill" || elem_name == "BackgroundStroke" {
                st.pending_rects.insert(element.handle);
                st.try_bind_rect(element.handle, me.xaml_diag);
            }
        });
    } else if mutation_type == MUTATION_REMOVE {
        UI_STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            st.parent_of.remove(&element.handle);
            st.frames.remove(&element.handle);
            st.pending_rects.remove(&element.handle);
            st.targets.remove(&element.handle);
        });
    }
    S_OK
}

unsafe extern "system" fn watcher_on_element_state_changed(
    _this: *mut c_void,
    _element: u64,
    _state: i32,
    _context: PCWSTR,
) -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// TapSite (implements IObjectWithSite)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IObjectWithSiteVtbl {
    base: IUnknownVtbl,
    set_site: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    get_site: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct TapSite {
    vtbl: *const IObjectWithSiteVtbl,
    refs: AtomicU32,
    site: AtomicIsize,
}

static SITE_VTBL: IObjectWithSiteVtbl = IObjectWithSiteVtbl {
    base: IUnknownVtbl {
        query_interface: site_qi,
        add_ref: site_addref,
        release: site_release,
    },
    set_site: site_set_site,
    get_site: site_get_site,
};

unsafe extern "system" fn site_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if riid.is_null() {
        return E_NOINTERFACE;
    }
    let id = *riid;
    if id == IID_IUNKNOWN || id == IID_IOBJECTWITHSITE {
        site_addref(this);
        *ppv = this;
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn site_addref(this: *mut c_void) -> u32 {
    let me = &*(this as *const TapSite);
    me.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn site_release(this: *mut c_void) -> u32 {
    let me = &*(this as *const TapSite);
    let prev = me.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let boxed = Box::from_raw(this as *mut TapSite);
        let old = boxed.site.swap(0, Ordering::AcqRel) as *mut c_void;
        com_release(old);
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn site_set_site(this: *mut c_void, punk_site: *mut c_void) -> HRESULT {
    let me = &*(this as *const TapSite);
    update_shared_diag(3, S_OK);
    if !punk_site.is_null() {
        com_addref(punk_site);
    }
    let old = me.site.swap(punk_site as isize, Ordering::AcqRel) as *mut c_void;
    com_release(old);

    if punk_site.is_null() {
        return S_OK;
    }

    let Some(xaml_diag) = com_qi(punk_site, &IID_IXAMLDIAGNOSTICS) else {
        update_shared_diag(3, E_NOINTERFACE);
        signal_ready_event();
        return E_NOINTERFACE;
    };
    let Some(tree_service) = com_qi(punk_site, &IID_IVISUALTREESERVICE) else {
        com_release(xaml_diag);
        update_shared_diag(3, E_NOINTERFACE);
        signal_ready_event();
        return E_NOINTERFACE;
    };

    let watcher = Box::into_raw(Box::new(VisualTreeWatcher {
        vtbl: &WATCHER_VTBL,
        refs: AtomicU32::new(1),
        xaml_diag,
        tree_service,
    })) as *mut c_void;

    // AdviseVisualTreeChange MUST be invoked off-thread so SetSite returns without deadlocking XAML.
    let watcher_raw = watcher as usize;
    let svc_raw = tree_service as usize;
    com_addref(tree_service);
    com_addref(watcher);
    let _ = std::thread::spawn(move || {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let svc = svc_raw as *mut c_void;
        let cb = watcher_raw as *mut c_void;
        update_shared_diag(4, S_OK);
        let vtbl = *(svc as *const *const IVisualTreeServiceVtbl);
        let hr = ((*vtbl).advise_visual_tree_change)(svc, cb);
        update_shared_diag(if hr.is_ok() { 5 } else { 4 }, hr);
        signal_ready_event();
        com_release(cb);
        com_release(svc);
        CoUninitialize();
    });

    S_OK
}

unsafe extern "system" fn site_get_site(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    let me = &*(this as *const TapSite);
    let site = me.site.load(Ordering::Acquire) as *mut c_void;
    if site.is_null() || riid.is_null() {
        return E_NOINTERFACE;
    }
    let vtbl = *(site as *const *const IUnknownVtbl);
    ((*vtbl).query_interface)(site, riid, ppv)
}

// ---------------------------------------------------------------------------
// ClassFactory (implements IClassFactory)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IClassFactoryVtbl {
    base: IUnknownVtbl,
    create_instance:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    lock_server: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,
}

#[repr(C)]
struct ClassFactory {
    vtbl: *const IClassFactoryVtbl,
}

unsafe impl Sync for ClassFactory {}

static FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    base: IUnknownVtbl {
        query_interface: factory_qi,
        add_ref: factory_addref,
        release: factory_release,
    },
    create_instance: factory_create_instance,
    lock_server: factory_lock_server,
};

static CLASS_FACTORY: ClassFactory = ClassFactory {
    vtbl: &FACTORY_VTBL,
};

unsafe extern "system" fn factory_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if riid.is_null() {
        return E_NOINTERFACE;
    }
    let id = *riid;
    if id == IID_IUNKNOWN || id == IID_ICLASSFACTORY {
        *ppv = this;
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn factory_addref(_this: *mut c_void) -> u32 {
    2
}

unsafe extern "system" fn factory_release(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn factory_create_instance(
    _this: *mut c_void,
    outer: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let site = Box::into_raw(Box::new(TapSite {
        vtbl: &SITE_VTBL,
        refs: AtomicU32::new(1),
        site: AtomicIsize::new(0),
    })) as *mut c_void;
    let hr = site_qi(site, riid, ppv);
    site_release(site);
    hr
}

unsafe extern "system" fn factory_lock_server(_this: *mut c_void, _lock: BOOL) -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// In-process XAML Diagnostics initialization inside explorer.exe
// ---------------------------------------------------------------------------

type InitializeXamlDiagnosticsExFn = unsafe extern "system" fn(
    PCWSTR,
    u32,
    PCWSTR,
    PCWSTR,
    GUID,
    PCWSTR,
) -> HRESULT;

fn install_xaml_diagnostics_in_explorer() {
    let hmod = HMODULE(SELF_MODULE.load(Ordering::Acquire) as *mut c_void);
    let mut path_buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(hmod, &mut path_buf) } as usize;
    if len == 0 || len >= path_buf.len() {
        update_shared_diag(2, HRESULT(-1));
        signal_ready_event();
        return;
    }
    let dll_path_w: Vec<u16> = path_buf[..len]
        .iter()
        .copied()
        .chain(std::iter::once(0))
        .collect();

    let wux_name = wide("Windows.UI.Xaml.dll");
    let Ok(wux) = (unsafe {
        LoadLibraryExW(PCWSTR(wux_name.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
    }) else {
        update_shared_diag(2, HRESULT(-2));
        signal_ready_event();
        return;
    };
    let Some(proc_addr) =
        (unsafe { GetProcAddress(wux, windows::core::s!("InitializeXamlDiagnosticsEx")) })
    else {
        update_shared_diag(2, HRESULT(-3));
        signal_ready_event();
        return;
    };
    let ixde: InitializeXamlDiagnosticsExFn = unsafe { std::mem::transmute(proc_addr) };
    let pid = unsafe { GetCurrentProcessId() };

    let mut last_hr = HRESULT(-1);
    for attempt in 1u32..=60 {
        let conn = wide(&format!("VisualDiagConnection{}", attempt));
        let path_clone = dll_path_w.clone();
        // XAML Diagnostics only allows one init call per thread -> run each attempt on a fresh thread
        let hr = std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let res = ixde(
                PCWSTR(conn.as_ptr()),
                pid,
                PCWSTR::null(),
                PCWSTR(path_clone.as_ptr()),
                CLSID_ENIU_TAP,
                PCWSTR::null(),
            );
            CoUninitialize();
            res
        })
        .join()
        .unwrap_or(HRESULT(-4));

        last_hr = hr;
        update_shared_diag(2, hr);
        if hr.is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    update_shared_diag(2, last_hr);
    signal_ready_event();
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst: HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        SELF_MODULE.store(hinst.0 as isize, Ordering::Release);
        let _ = DisableThreadLibraryCalls(HMODULE(hinst.0));
    }
    BOOL(1)
}

#[no_mangle]
pub unsafe extern "system" fn EniuTaskbarHookProc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0
        && INSTALL_STARTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    {
        update_shared_diag(1, S_OK);
        let _ = std::thread::spawn(install_xaml_diagnostics_in_explorer);
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if rclsid.is_null() || *rclsid != CLSID_ENIU_TAP {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    factory_qi(
        (&CLASS_FACTORY as *const ClassFactory) as *mut c_void,
        riid,
        ppv,
    )
}

#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}
