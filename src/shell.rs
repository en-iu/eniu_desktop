use crate::dock_model::{
    entry_name, is_install_subfolder, normalize_local_path, path_key, DockItem, RunningApp,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;
use windows::core::{Interface, BSTR, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, MAX_PATH, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CLOAKED,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, FillRect, GetDIBits, GetMonitorInfoW, GetObjectW,
    InvalidateRect, MonitorFromPoint, RoundRect, SelectObject, SetBkColor, SetBkMode,
    SetTextColor, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE,
    DT_VCENTER, FF_SWISS, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, HBITMAP, HBRUSH, HDC, HFONT,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICBitmapUseAlpha, WICBitmapUsePremultipliedAlpha, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::Storage::FileSystem::{
    GetFileAttributesW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
    QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_InvokePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItemImageFactory, IShellLinkW,
    SHCreateItemFromParsingName, SHDefExtractIconW, SHEmptyRecycleBinW, SHFileOperationW,
    SHGetFileInfoW, SHGetNameFromIDList, SHOpenFolderAndSelectItems, SHQueryRecycleBinW,
    ShellExecuteW, ShellLink, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, FO_DELETE, ILCreateFromPathW, ILFree, SHFILEINFOW, SHFILEOPSTRUCTW,
    SHGFI_ICON, SHGFI_LARGEICON, SHQUERYRBINFO, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH,
    SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyWindow, DispatchMessageW, EnumChildWindows, EnumWindows, FindWindowW, GetClassNameW,
    GetClientRect, GetForegroundWindow, GetIconInfo, GetLastActivePopup,
    GetLayeredWindowAttributes, GetMessageW, GetWindow, GetWindowLongPtrW, GetWindowPlacement,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, LoadCursorW, PostMessageW, RegisterClassExW,
    SendMessageTimeoutW, SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, ASFW_ANY, CREATESTRUCTW,
    ES_AUTOHSCROLL, GWLP_USERDATA, GWL_EXSTYLE, GW_OWNER, HICON, HMENU, HWND_TOP, HWND_TOPMOST,
    ICONINFO, IDC_ARROW, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, MSG, SC_MINIMIZE, SC_RESTORE,
    SMTO_ABORTIFHUNG, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED, SW_SHOWNA, SW_SHOWNORMAL, WINDOWPLACEMENT, WINDOW_STYLE,
    WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETFONT, WM_SYSCOMMAND, WNDCLASSEXW,
    WPF_RESTORETOMAXIMIZED, WS_CHILD, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_TABSTOP, WS_VISIBLE,
};

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide_slice(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Premultiplied BGRA8 bitmap for crisp Direct2D / UpdateLayeredWindow icon drawing.
#[derive(Clone)]
pub struct IconBitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub struct IconCache {
    entries: HashMap<String, (u64, Option<Arc<IconBitmap>>)>,
    clock: u64,
    max_entries: usize,
}

impl IconCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
            max_entries: max_entries.max(24),
        }
    }

    pub fn get(&mut self, path: &str) -> Option<Arc<IconBitmap>> {
        let key = path_key(path);
        if key.is_empty() {
            return None;
        }
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some((last_used, cached)) = self.entries.get_mut(&key) {
            *last_used = tick;
            return cached.clone();
        }
        if self.entries.len() >= self.max_entries {
            // Evict least-recently-used quarter of entries so active Dock icons stay hot
            let evict_count = (self.max_entries / 4).max(1);
            let mut ages: Vec<(u64, String)> = self
                .entries
                .iter()
                .map(|(k, (ts, _))| (*ts, k.clone()))
                .collect();
            ages.sort_unstable_by_key(|(ts, _)| *ts);
            for (_, old_k) in ages.into_iter().take(evict_count) {
                self.entries.remove(&old_k);
            }
        }
        let loaded = extract_icon_bitmap(path).map(Arc::new);
        self.entries.insert(key, (tick, loaded.clone()));
        loaded
    }

    pub fn invalidate(&mut self, path: &str) {
        let key = path_key(path);
        if !key.is_empty() {
            self.entries.remove(&key);
        }
    }
}

thread_local! {
    static SHARED_WIC: std::cell::RefCell<Option<IWICImagingFactory>> = const { std::cell::RefCell::new(None) };
}

fn shared_wic_factory() -> Option<IWICImagingFactory> {
    SHARED_WIC.with(|cell| {
        if let Some(wic) = cell.borrow().as_ref() {
            return Some(wic.clone());
        }
        let created = unsafe {
            CoCreateInstance::<_, IWICImagingFactory>(
                &CLSID_WICImagingFactory,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .ok()
        };
        if let Some(wic) = &created {
            *cell.borrow_mut() = Some(wic.clone());
        }
        created
    })
}

fn extract_icon_bitmap(path: &str) -> Option<IconBitmap> {
    let lower = path.to_ascii_lowercase();
    let desired = 128u32;

    // 1. Shortcuts (.lnk): read custom icon location or target executable icon directly
    //    (avoids shortcut arrow overlays and Shell image list top-left corner badges)
    if lower.ends_with(".lnk") {
        if let Some((icon_file, icon_idx)) = shortcut_icon_location(path) {
            if let Some(bmp) = extract_resource_icon(&icon_file, icon_idx, desired) {
                return Some(normalize_icon_framing(bmp));
            }
        }
        let target = resolve_shortcut_target(path);
        let tlow = target.to_ascii_lowercase();
        if (tlow.ends_with(".exe") || tlow.ends_with(".ico")) && target != path {
            if let Some(bmp) = extract_resource_icon(&target, 0, desired) {
                return Some(normalize_icon_framing(bmp));
            }
        }
        if let Some(bmp) = extract_shell_item_image(path, desired, false) {
            return Some(normalize_icon_framing(bmp));
        }
    }

    // 2. Native executables & .ico: extract exact high-res icon resource
    if lower.ends_with(".exe") || lower.ends_with(".ico") {
        if let Some(bmp) = extract_resource_icon(path, 0, desired) {
            return Some(normalize_icon_framing(bmp));
        }
    }

    // 3. Folders & general files (and fallback): IShellItemImageFactory crisp 128x128 icon
    if let Some(bmp) = extract_shell_item_image(path, desired, false) {
        return Some(normalize_icon_framing(bmp));
    }

    // 4. Final fallback: SHGetFileInfoW
    let wide = to_wide(path);
    unsafe {
        let mut sfi = SHFILEINFOW::default();
        let ok = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if ok != 0 && !sfi.hIcon.is_invalid() {
            let bmp = hicon_to_bitmap(sfi.hIcon);
            let _ = DestroyIcon(sfi.hIcon);
            return bmp.map(normalize_icon_framing);
        }
    }
    None
}

fn shortcut_icon_location(path: &str) -> Option<(String, i32)> {
    unsafe {
        let link = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file = link.cast::<IPersistFile>().ok()?;
        let wide = to_wide(path);
        file.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; MAX_PATH as usize * 2];
        let mut index = 0i32;
        link.GetIconLocation(&mut buf, &mut index).ok()?;
        if buf[0] == 0 {
            return None;
        }
        let raw = from_wide_slice(&buf);
        let expanded = expand_env_vars(&raw);
        if expanded.is_empty() {
            None
        } else {
            Some((expanded, index))
        }
    }
}

fn expand_env_vars(raw: &str) -> String {
    let wide = to_wide(raw);
    let mut out = [0u16; MAX_PATH as usize * 4];
    let len = unsafe { ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), Some(&mut out)) };
    if len == 0 || len as usize > out.len() {
        raw.to_string()
    } else {
        from_wide_slice(&out)
    }
}

fn extract_resource_icon(path: &str, index: i32, size: u32) -> Option<IconBitmap> {
    let expanded = expand_env_vars(path);
    let wide = to_wide(&expanded);
    unsafe {
        let mut hicon = HICON::default();
        let hr = SHDefExtractIconW(
            PCWSTR(wide.as_ptr()),
            index,
            0,
            Some(&mut hicon),
            None,
            size,
        );
        if hr.is_err() || hicon.is_invalid() {
            return None;
        }
        let bmp = wic_hicon_to_bitmap(hicon).or_else(|| hicon_to_bitmap(hicon));
        let _ = DestroyIcon(hicon);
        bmp
    }
}

fn extract_shell_item_image(path: &str, size: u32, thumbnail_only: bool) -> Option<IconBitmap> {
    let wide = to_wide(path);
    unsafe {
        let attrs = GetFileAttributesW(PCWSTR(wide.as_ptr()));
        let is_dir =
            attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let flags: SIIGBF = if thumbnail_only {
            SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT
        } else if is_dir {
            SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK
        } else {
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK
        };
        let hbmp: HBITMAP = factory
            .GetImage(
                SIZE {
                    cx: size as i32,
                    cy: size as i32,
                },
                flags,
            )
            .ok()?;
        if hbmp.is_invalid() {
            return None;
        }
        let bmp = wic_hbitmap_to_bitmap(hbmp);
        let _ = DeleteObject(hbmp);
        bmp
    }
}

fn wic_source_to_pbgra(
    wic: &IWICImagingFactory,
    source: &IWICBitmapSource,
    check_premul: bool,
) -> Option<IconBitmap> {
    unsafe {
        let mut w = 0u32;
        let mut h = 0u32;
        source.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > 1024 || h > 1024 {
            return None;
        }
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(
            source,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut pixels).ok()?;
        let mut visible = false;
        for px in pixels.chunks_exact(4) {
            let a = px[3];
            if check_premul && (px[0] > a || px[1] > a || px[2] > a) {
                return None;
            }
            if a != 0 {
                visible = true;
            }
        }
        if !visible {
            return None;
        }
        Some(IconBitmap {
            width: w,
            height: h,
            pixels,
        })
    }
}

fn wic_hicon_to_bitmap(hicon: HICON) -> Option<IconBitmap> {
    let wic = shared_wic_factory()?;
    unsafe {
        let bmp = wic.CreateBitmapFromHICON(hicon).ok()?;
        let src: IWICBitmapSource = bmp.cast().ok()?;
        wic_source_to_pbgra(&wic, &src, false)
    }
}

fn wic_hbitmap_to_bitmap(hbmp: HBITMAP) -> Option<IconBitmap> {
    let wic = shared_wic_factory()?;
    unsafe {
        if let Ok(bmp) = wic.CreateBitmapFromHBITMAP(hbmp, None, WICBitmapUsePremultipliedAlpha) {
            if let Ok(src) = bmp.cast::<IWICBitmapSource>() {
                if let Some(res) = wic_source_to_pbgra(&wic, &src, true) {
                    return Some(res);
                }
            }
        }
        let bmp = wic
            .CreateBitmapFromHBITMAP(hbmp, None, WICBitmapUseAlpha)
            .ok()?;
        let src: IWICBitmapSource = bmp.cast().ok()?;
        wic_source_to_pbgra(&wic, &src, false)
    }
}

/// Detects icons that were placed off-center / in a corner of a large transparent canvas
/// (the "corner badge" artifact) and re-frames them tightly centered in a crisp square.
fn normalize_icon_framing(bmp: IconBitmap) -> IconBitmap {
    let w = bmp.width as usize;
    let h = bmp.height as usize;
    if w < 16 || h < 16 {
        return bmp;
    }
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    for y in 0..h {
        let row = y * w * 4;
        for x in 0..w {
            if bmp.pixels[row + x * 4 + 3] > 10 {
                if x < min_x {
                    min_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if x > max_x {
                    max_x = x;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }
    if min_x > max_x || min_y > max_y {
        return bmp;
    }
    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;
    let max_dim = w.max(h);
    let content_dim = bw.max(bh);

    // If the icon content sits in a small fraction of the canvas (< 72%) or is noticeably off-center,
    // crop tight and center cleanly with a small 6% optical margin.
    let cx = (min_x + max_x) as f32 * 0.5;
    let cy = (min_y + max_y) as f32 * 0.5;
    let off_center = (cx - w as f32 * 0.5).abs() > w as f32 * 0.12
        || (cy - h as f32 * 0.5).abs() > h as f32 * 0.12;
    let undersized = content_dim * 100 < max_dim * 72;

    if !undersized && !off_center {
        return bmp;
    }

    let pad = (content_dim / 16).max(2);
    let side = (content_dim + pad * 2).max(16);
    let ox = (side - bw) / 2;
    let oy = (side - bh) / 2;
    let mut out = vec![0u8; side * side * 4];
    for y in 0..bh {
        let src_row = ((min_y + y) * w + min_x) * 4;
        let dst_row = ((oy + y) * side + ox) * 4;
        out[dst_row..dst_row + bw * 4].copy_from_slice(&bmp.pixels[src_row..src_row + bw * 4]);
    }
    IconBitmap {
        width: side as u32,
        height: side as u32,
        pixels: out,
    }
}

/// Loads a crisp thumbnail (premultiplied BGRA) for wallpaper gallery cards (images + videos).
pub fn load_wallpaper_thumbnail(path: &str, max_w: u32, max_h: u32) -> Option<IconBitmap> {
    let lower = path.to_ascii_lowercase();
    let is_video = [".mp4", ".wmv", ".mov", ".mkv", ".avi", ".m4v", ".webm"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    if is_video {
        return extract_shell_item_image(path, max_w.max(max_h), true);
    }

    let wide = to_wide(path);
    let wic = shared_wic_factory()?;
    unsafe {
        let decoder = wic
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnLoad,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut sw = 0u32;
        let mut sh = 0u32;
        frame.GetSize(&mut sw, &mut sh).ok()?;
        if sw == 0 || sh == 0 {
            return None;
        }
        // Center-crop / cover-fit aspect ratio to crisp thumbnail dimensions
        let scale = (max_w as f32 / sw as f32).max(max_h as f32 / sh as f32);
        let scaled_w = ((sw as f32 * scale).round() as u32).clamp(1, 512);
        let scaled_h = ((sh as f32 * scale).round() as u32).clamp(1, 512);

        let scaler = wic.CreateBitmapScaler().ok()?;
        let frame_src: IWICBitmapSource = frame.cast().ok()?;
        scaler
            .Initialize(
                &frame_src,
                scaled_w,
                scaled_h,
                WICBitmapInterpolationModeFant,
            )
            .ok()?;
        let scaled_src: IWICBitmapSource = scaler.cast().ok()?;
        let full = wic_source_to_pbgra(&wic, &scaled_src, false)?;

        // Center crop to exact (max_w, max_h) if larger
        let out_w = max_w.min(full.width);
        let out_h = max_h.min(full.height);
        let sx = (full.width - out_w) / 2;
        let sy = (full.height - out_h) / 2;
        let mut cropped = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
        for y in 0..out_h {
            let src_idx = (((sy + y) * full.width + sx) * 4) as usize;
            let dst_idx = ((y * out_w) * 4) as usize;
            let row_bytes = (out_w * 4) as usize;
            cropped[dst_idx..dst_idx + row_bytes]
                .copy_from_slice(&full.pixels[src_idx..src_idx + row_bytes]);
        }
        Some(IconBitmap {
            width: out_w,
            height: out_h,
            pixels: cropped,
        })
    }
}

fn hicon_to_bitmap(hicon: HICON) -> Option<IconBitmap> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(hicon, &mut info).ok()?;

        let cleanup = |info: &ICONINFO| {
            if !info.hbmColor.is_invalid() {
                let _ = DeleteObject(info.hbmColor);
            }
            if !info.hbmMask.is_invalid() {
                let _ = DeleteObject(info.hbmMask);
            }
        };

        let target_bm = if !info.hbmColor.is_invalid() {
            info.hbmColor
        } else {
            cleanup(&info);
            return None;
        };

        let mut bm = BITMAP::default();
        if GetObjectW(
            target_bm,
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast::<c_void>()),
        ) == 0
        {
            cleanup(&info);
            return None;
        }

        let w = bm.bmWidth.max(0) as u32;
        let h = bm.bmHeight.max(0) as u32;
        if w == 0 || h == 0 || w > 512 || h > 512 {
            cleanup(&info);
            return None;
        }

        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            cleanup(&info);
            return None;
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let byte_len = (w as usize) * (h as usize) * 4;
        let mut color_pixels = vec![0u8; byte_len];
        let old = SelectObject(hdc, target_bm);
        let lines = GetDIBits(
            hdc,
            target_bm,
            0,
            h,
            Some(color_pixels.as_mut_ptr().cast::<c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        SelectObject(hdc, old);

        if lines == 0 {
            let _ = DeleteDC(hdc);
            cleanup(&info);
            return None;
        }

        let has_alpha = color_pixels.chunks_exact(4).any(|px| px[3] != 0);
        if !has_alpha && !info.hbmMask.is_invalid() {
            let mut mask_pixels = vec![0u8; byte_len];
            let old_m = SelectObject(hdc, info.hbmMask);
            let m_lines = GetDIBits(
                hdc,
                info.hbmMask,
                0,
                h,
                Some(mask_pixels.as_mut_ptr().cast::<c_void>()),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            SelectObject(hdc, old_m);
            if m_lines > 0 {
                for (c, m) in color_pixels
                    .chunks_exact_mut(4)
                    .zip(mask_pixels.chunks_exact(4))
                {
                    c[3] = if m[0] == 0 { 255 } else { 0 };
                }
            } else {
                for c in color_pixels.chunks_exact_mut(4) {
                    c[3] = 255;
                }
            }
        }

        let _ = DeleteDC(hdc);
        cleanup(&info);

        // Premultiply RGB by alpha for Direct2D / UpdateLayeredWindow
        for px in color_pixels.chunks_exact_mut(4) {
            let a = px[3] as u32;
            px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
        }

        Some(IconBitmap {
            width: w,
            height: h,
            pixels: color_pixels,
        })
    }
}

pub fn resolve_shortcut_target(path: &str) -> String {
    if !path.to_ascii_lowercase().ends_with(".lnk") {
        return path.to_string();
    }
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return path.to_string();
        };
        let Ok(file) = link.cast::<IPersistFile>() else {
            return path.to_string();
        };
        let wide = to_wide(path);
        if file.Load(PCWSTR(wide.as_ptr()), STGM_READ).is_err() {
            return path.to_string();
        }
        let mut target = [0u16; MAX_PATH as usize * 4];
        if link
            .GetPath(&mut target, std::ptr::null_mut(), 0)
            .is_ok()
            && target[0] != 0
        {
            let resolved = from_wide_slice(&target);
            if let Some(norm) = normalize_local_path(&resolved) {
                return norm;
            }
        }
    }
    path.to_string()
}

pub struct RunningTracker {
    first_seen: HashMap<String, u64>,
    next_seq: u64,
    descriptions: HashMap<String, String>,
    pid_buf: Vec<u32>,
    pid_images: HashMap<u32, Option<String>>,
}

impl RunningTracker {
    pub fn new() -> Self {
        Self {
            first_seen: HashMap::new(),
            next_seq: 1,
            descriptions: HashMap::new(),
            pid_buf: vec![0u32; 1024],
            pid_images: HashMap::new(),
        }
    }

    pub fn enumerate(&mut self, show_background: bool) -> Vec<RunningApp> {
        self.enumerate_snapshot(show_background).0
    }

    pub fn enumerate_snapshot(&mut self, show_background: bool) -> (Vec<RunningApp>, Vec<String>) {
        self.pid_images.clear();
        let windows = enumerate_running_windows(show_background, &mut self.pid_images);
        let live_processes = enumerate_live_process_paths(
            unsafe { GetCurrentProcessId() },
            &mut self.pid_buf,
            &mut self.pid_images,
        );
        let mut seen_idx: HashMap<String, usize> = HashMap::new();
        let mut ordered: Vec<(u64, RunningApp)> = Vec::new();

        for w in windows {
            let key = path_key(&w.exe);
            if key.is_empty() {
                continue;
            }
            let raw_hwnd = w.hwnd.0 as isize;
            if let Some(&idx) = seen_idx.get(&key) {
                let app = &mut ordered[idx].1;
                if w.unread_count > app.unread_count {
                    app.unread_count = w.unread_count;
                }
                if !w.is_background {
                    if app.is_background {
                        app.is_background = false;
                        if raw_hwnd != 0 {
                            app.front_window = raw_hwnd;
                        }
                    } else if app.front_window == 0 && raw_hwnd != 0 {
                        app.front_window = raw_hwnd;
                    }
                    if raw_hwnd != 0 && !app.windows.contains(&raw_hwnd) {
                        app.windows.push(raw_hwnd);
                    }
                } else if raw_hwnd != 0 {
                    if app.front_window == 0 {
                        app.front_window = raw_hwnd;
                    }
                    if !app.windows.contains(&raw_hwnd) {
                        app.windows.push(raw_hwnd);
                    }
                }
                continue;
            }
            if self.first_seen.len() > 512 {
                self.first_seen.clear();
                self.next_seq = 1;
            }
            let seq = *self.first_seen.entry(key.clone()).or_insert_with(|| {
                let s = self.next_seq;
                self.next_seq += 1;
                s
            });

            if self.descriptions.len() > 512 {
                self.descriptions.clear();
            }
            let name = self
                .descriptions
                .entry(key.clone())
                .or_insert_with(|| file_description(&w.exe).unwrap_or_else(|| entry_name(&w.exe)))
                .clone();

            seen_idx.insert(key, ordered.len());
            ordered.push((
                seq,
                RunningApp {
                    executable: w.exe,
                    name,
                    front_window: raw_hwnd,
                    windows: if raw_hwnd != 0 {
                        vec![raw_hwnd]
                    } else {
                        Vec::new()
                    },
                    is_background: w.is_background,
                    unread_count: w.unread_count,
                },
            ));
        }

        // Suppress tray-only child subprocesses (e.g. a webview/plugin exe inside a subfolder)
        // when their parent application is already present in `ordered`.
        let parent_keys: Vec<String> = ordered
            .iter()
            .map(|(_, app)| path_key(&app.executable))
            .collect();
        ordered.retain(|(_, app)| {
            if !app.is_background || app.front_window != 0 {
                return true;
            }
            let child_key = path_key(&app.executable);
            !parent_keys
                .iter()
                .any(|pk| pk != &child_key && is_install_subfolder(pk, &child_key))
        });

        ordered.sort_by_key(|(seq, _)| *seq);
        let apps = ordered.into_iter().map(|(_, app)| app).collect();
        (apps, live_processes)
    }
}

struct EnumeratedWindow {
    hwnd: HWND,
    exe: String,
    is_background: bool,
    unread_count: u32,
}

fn read_window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// Parses unread message counts from standard app window titles (Discord, Telegram,
/// QQ, WeChat, DingTalk, Feishu, Slack, browsers, mail clients, etc.).
pub fn parse_unread_count_from_title(title: &str) -> u32 {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return 0;
    }

    // 1. Leading enclosed count: "(3) Discord", "（12）微信", "[5] QQ", "【8】钉钉"
    let leading_pairs = [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')];
    for (open, close) in leading_pairs {
        if let Some(rest) = trimmed.strip_prefix(open) {
            if let Some(end) = rest.find(close) {
                let inner = rest[..end].trim().trim_end_matches('+');
                if let Ok(n) = inner.parse::<u32>() {
                    if n > 0 && n <= 999 {
                        return n;
                    }
                }
            }
        }
    }

    // 2. Trailing enclosed count: "QQ (3)", "微信 (12)" — reject 4-digit years like (2026)
    for (open, close) in leading_pairs {
        if let Some(before_close) = trimmed.strip_suffix(close) {
            if let Some(start) = before_close.rfind(open) {
                let inner = before_close[start + open.len_utf8()..]
                    .trim()
                    .trim_end_matches('+');
                if let Ok(n) = inner.parse::<u32>() {
                    if n > 0 && n <= 999 {
                        return n;
                    }
                }
            }
        }
    }

    // 3. Explicit Chinese/English unread phrases: "3条新消息", "5 条未读", "4 unread", "2 new messages"
    let keywords = [
        "条新消息",
        "条未读",
        "条消息",
        "unread",
        "new message",
    ];
    let lower = trimmed.to_lowercase();
    for kw in keywords {
        if let Some(pos) = lower.find(kw) {
            let prefix = lower[..pos].trim_end();
            let digits: String = prefix
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if let Ok(n) = digits.parse::<u32>() {
                if n > 0 && n <= 999 {
                    return n;
                }
            }
        }
    }

    0
}

/// Returns true only for user-installed desktop applications (excluding Windows OS
/// components, Microsoft built-in hosts, drivers, and background helper subprocesses).
pub fn is_user_installed_app(exe_path: &str) -> bool {
    let lower = path_key(exe_path);
    if lower.is_empty() {
        return false;
    }
    let blocked_prefixes = [
        r"c:\windows\",
        r"c:\program files\windowsapps\",
        r"c:\program files\common files\",
        r"c:\program files (x86)\common files\",
        r"c:\program files\windows defender\",
        r"c:\program files\windows security\",
        r"c:\program files\wsl\",
        r"c:\programdata\microsoft\",
    ];
    if blocked_prefixes.iter().any(|p| lower.starts_with(p)) {
        return false;
    }

    let fname = lower.rsplit('\\').next().unwrap_or("");
    if fname.is_empty() || !fname.ends_with(".exe") {
        return false;
    }
    let stem = &fname[..fname.len() - 4];
    let blocked_tokens = [
        "crashpad",
        "updater",
        "update",
        "helper",
        "webview",
        "broker",
        "service",
        "daemon",
        "renderer",
        "gpu-process",
        "utility",
        "elevation",
        "installer",
        "uninst",
        "setup",
        "trayhost",
        "conhost",
        "dllhost",
        "sihost",
        "taskhost",
        "explorer",
        "nvidia",
        "nvcontainer",
        "igfx",
        "rtkaud",
        "realtek",
        "audiodg",
        "msiexec",
        "msedgewebview",
        "mihomo",
        "clash-meta",
        "wintun",
        "lume-rust",
        "eniu",
    ];
    if blocked_tokens.iter().any(|tok| stem.contains(tok)) {
        return false;
    }
    // Must be in Program Files, user AppData, or another user drive (D:\, E:\, etc.)
    lower.starts_with(r"c:\program files\")
        || lower.starts_with(r"c:\program files (x86)\")
        || lower.contains(r"\appdata\local\")
        || lower.contains(r"\appdata\roaming\")
        || !lower.starts_with(r"c:\")
}

fn process_image_path(pid: u32) -> Option<String> {
    unsafe {
        let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 2048];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_h,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(proc_h);
        if ok && size > 0 {
            Some(String::from_utf16_lossy(&buf[..size as usize]))
        } else {
            None
        }
    }
}

fn hosted_uwp_image(frame: HWND, host_pid: u32) -> Option<String> {
    struct Search {
        host_pid: u32,
        found: Option<String>,
    }
    unsafe extern "system" fn child_proc(child: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(child, Some(&mut pid));
        if pid != 0 && pid != state.host_pid {
            if let Some(img) = process_image_path(pid) {
                state.found = Some(img);
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut state = Search {
        host_pid,
        found: None,
    };
    unsafe {
        let _ = EnumChildWindows(
            frame,
            Some(child_proc),
            LPARAM((&mut state as *mut Search) as isize),
        );
    }
    state.found
}

fn is_taskbar_window(hwnd: HWND, own_pid: u32) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let app_window = (ex & WS_EX_APPWINDOW.0) != 0;
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.is_invalid() && !app_window {
                return false;
            }
        }
        if (ex & WS_EX_TOOLWINDOW.0) != 0 && !app_window {
            return false;
        }
        if (ex & WS_EX_NOACTIVATE.0) != 0 && !app_window {
            return false;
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
            return false;
        }
        if GetWindowTextLengthW(hwnd) <= 0 {
            return false;
        }
        let mut cls = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut cls);
        if len > 0 {
            let name = String::from_utf16_lossy(&cls[..len as usize]);
            if matches!(
                name.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid != 0 && pid != own_pid
    }
}

fn read_window_class(hwnd: HWND) -> String {
    let mut cls = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut cls) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&cls[..len as usize])
    }
}

/// Returns true for genuine hidden/minimized-to-tray application main windows
/// (e.g., WeChat `Qt51514QWindowIcon` `'微信'`, Clash Verge `'Clash Verge'`),
/// while rejecting invisible tray-icon/power/IME message helper windows.
fn is_restorable_background_window(hwnd: HWND, class_name: &str, title: &str) -> bool {
    if title.trim().is_empty() {
        return false;
    }
    let cls_l = class_name.to_ascii_lowercase();
    let title_l = title.to_ascii_lowercase();
    let blocked_class_tokens = [
        "trayicon",
        "tray_icon",
        "messagewindow",
        "notifyicon",
        "crashpad",
        "global_hotkey",
        "event target",
        "tooltips_class",
        "msctfime",
        "gdi+ hook",
    ];
    if cls_l == "ime" || blocked_class_tokens.iter().any(|t| cls_l.contains(t)) {
        return false;
    }
    if title_l.contains("trayiconmessagewindow")
        || title_l.contains("messagewindow")
        || title_l == "default ime"
        || title_l == "msctfime ui"
    {
        return false;
    }
    unsafe {
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.is_invalid() {
                return false;
            }
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW.0) != 0 && (ex & WS_EX_APPWINDOW.0) == 0 {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        w >= 120 && h >= 80
    }
}

/// Detects framework-agnostic system-tray icon host windows created by background desktop
/// apps whose UI window is destroyed or hidden when closed to tray (Electron, Qt5/Qt6,
/// Tauri/tray-icon, Chromium/CEF, .NET NotifyIcon, Win32 SysTray, etc.).
pub fn is_tray_host_window(class_name: &str, title: &str) -> bool {
    let cls_l = class_name.to_ascii_lowercase();
    let title_l = title.to_ascii_lowercase();
    if matches!(
        cls_l.as_str(),
        "shell_traywnd"
            | "shell_secondarytraywnd"
            | "notifyiconoverflowwindow"
            | "top_level_window_for_overflow_xaml_island"
    ) {
        return false;
    }
    let markers = [
        "trayicon",
        "tray_icon",
        "notifyicon",
        "statustray",
        "systray",
        "taskbaricon",
    ];
    markers
        .iter()
        .any(|m| cls_l.contains(m) || title_l.contains(m))
}

fn enumerate_live_process_paths(
    own_pid: u32,
    pids: &mut Vec<u32>,
    pid_images: &mut HashMap<u32, Option<String>>,
) -> Vec<String> {
    if pids.len() < 1024 {
        pids.resize(1024, 0);
    }
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
        .is_ok()
    };
    if !ok {
        return Vec::new();
    }
    let mut count = (bytes_returned as usize) / std::mem::size_of::<u32>();
    if count >= pids.len() && pids.len() < 4096 {
        pids.resize(4096, 0);
        if unsafe {
            EnumProcesses(
                pids.as_mut_ptr(),
                (pids.len() * std::mem::size_of::<u32>()) as u32,
                &mut bytes_returned,
            )
            .is_ok()
        } {
            count = (bytes_returned as usize) / std::mem::size_of::<u32>();
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for &pid in &pids[..count.min(pids.len())] {
        if pid == 0 || pid == own_pid {
            continue;
        }
        let img = pid_images
            .entry(pid)
            .or_insert_with(|| process_image_path(pid))
            .clone();
        if let Some(norm) = img.and_then(|p| normalize_local_path(&p)) {
            let k = path_key(&norm);
            if !k.is_empty() && seen.insert(k) {
                out.push(norm);
            }
        }
    }
    out
}

fn enumerate_running_windows(
    show_background: bool,
    pid_images: &mut HashMap<u32, Option<String>>,
) -> Vec<EnumeratedWindow> {
    struct Ctx<'a> {
        own_pid: u32,
        show_background: bool,
        images: &'a mut HashMap<u32, Option<String>>,
        visible: Vec<EnumeratedWindow>,
        background: Vec<EnumeratedWindow>,
        tray_bg: Vec<EnumeratedWindow>,
        unread_by_exe: HashMap<String, u32>,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.own_pid {
            return BOOL(1);
        }

        let is_tb = is_taskbar_window(hwnd, ctx.own_pid);
        if !is_tb && !ctx.show_background {
            return BOOL(1);
        }

        let class_name = if !is_tb {
            read_window_class(hwnd)
        } else {
            String::new()
        };
        let title = read_window_title(hwnd);

        let is_bg_main = !is_tb && is_restorable_background_window(hwnd, &class_name, &title);
        let is_tray_host = !is_tb && !is_bg_main && is_tray_host_window(&class_name, &title);
        let unread = parse_unread_count_from_title(&title);
        if !is_tb && !is_bg_main && !is_tray_host && unread == 0 {
            return BOOL(1);
        }

        let proc_img = ctx
            .images
            .entry(pid)
            .or_insert_with(|| process_image_path(pid))
            .clone();
        let Some(img) = proc_img else {
            return BOOL(1);
        };
        let fname = img.rsplit('\\').next().unwrap_or("");
        let resolved = if is_tb && fname.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
            match hosted_uwp_image(hwnd, pid) {
                Some(child_img) => child_img,
                None => return BOOL(1),
            }
        } else {
            img
        };
        let Some(norm) = normalize_local_path(&resolved) else {
            return BOOL(1);
        };

        if unread > 0 {
            let k = path_key(&norm);
            let entry = ctx.unread_by_exe.entry(k).or_insert(0);
            if unread > *entry {
                *entry = unread;
            }
        }

        if is_tb {
            ctx.visible.push(EnumeratedWindow {
                hwnd,
                exe: norm,
                is_background: false,
                unread_count: unread,
            });
        } else if is_bg_main && is_user_installed_app(&norm) {
            ctx.background.push(EnumeratedWindow {
                hwnd,
                exe: norm,
                is_background: true,
                unread_count: unread,
            });
        } else if is_tray_host && is_user_installed_app(&norm) {
            // Tray-host window: record the app as alive in background WITHOUT storing the
            // invisible tray message HWND so activation goes through native tray-icon invoke.
            ctx.tray_bg.push(EnumeratedWindow {
                hwnd: HWND::default(),
                exe: norm,
                is_background: true,
                unread_count: unread,
            });
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        own_pid: unsafe { GetCurrentProcessId() },
        show_background,
        images: pid_images,
        visible: Vec::new(),
        background: Vec::new(),
        tray_bg: Vec::new(),
        unread_by_exe: HashMap::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut Ctx) as isize));
    }

    // Merge highest unread count seen across all windows of the same executable
    let mut results = ctx.visible;
    results.extend(ctx.background);
    results.extend(ctx.tray_bg);
    for w in &mut results {
        let k = path_key(&w.exe);
        if let Some(&u) = ctx.unread_by_exe.get(&k) {
            if u > w.unread_count {
                w.unread_count = u;
            }
        }
    }
    results
}

fn file_description(path: &str) -> Option<String> {
    let wide = to_wide(path);
    unsafe {
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut handle));
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            0,
            size,
            data.as_mut_ptr().cast::<c_void>(),
        )
        .is_err()
        {
            return None;
        }
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct LangCodePage {
            lang: u16,
            code_page: u16,
        }
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let trans_q = to_wide(r"\VarFileInfo\Translation");
        if !VerQueryValueW(
            data.as_ptr().cast::<c_void>(),
            PCWSTR(trans_q.as_ptr()),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            || (len as usize) < std::mem::size_of::<LangCodePage>()
            || ptr.is_null()
        {
            return None;
        }
        let lcp = *(ptr as *const LangCodePage);
        for field in ["FileDescription", "ProductName"] {
            let query = to_wide(&format!(
                "\\StringFileInfo\\{:04x}{:04x}\\{}",
                lcp.lang, lcp.code_page, field
            ));
            let mut val_ptr: *mut c_void = std::ptr::null_mut();
            let mut val_len = 0u32;
            if VerQueryValueW(
                data.as_ptr().cast::<c_void>(),
                PCWSTR(query.as_ptr()),
                &mut val_ptr,
                &mut val_len,
            )
            .as_bool()
                && !val_ptr.is_null()
                && val_len > 1
            {
                let slice = std::slice::from_raw_parts(val_ptr as *const u16, val_len as usize);
                let text = from_wide_slice(slice).trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
    }
    None
}

/// Live scan for the best existing window (visible taskbar window first, then hidden/tray
/// main window) belonging to an already-running executable.
fn find_best_window_for_exe(target_exe: &str) -> Option<HWND> {
    let target_key = path_key(target_exe);
    if target_key.is_empty() {
        return None;
    }
    struct Ctx {
        own_pid: u32,
        target_key: String,
        images: HashMap<u32, Option<String>>,
        best_visible: Option<HWND>,
        best_hidden: Option<(i64, HWND)>,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.own_pid {
            return BOOL(1);
        }
        let is_tb = is_taskbar_window(hwnd, ctx.own_pid);
        let cls = if !is_tb {
            read_window_class(hwnd)
        } else {
            String::new()
        };
        let title = if !is_tb {
            read_window_title(hwnd)
        } else {
            String::new()
        };
        if !is_tb && !is_restorable_background_window(hwnd, &cls, &title) {
            return BOOL(1);
        }
        let proc_img = ctx
            .images
            .entry(pid)
            .or_insert_with(|| process_image_path(pid))
            .clone();
        let Some(img) = proc_img else {
            return BOOL(1);
        };
        let fname = img.rsplit('\\').next().unwrap_or("");
        let resolved = if is_tb && fname.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
            match hosted_uwp_image(hwnd, pid) {
                Some(child) => child,
                None => return BOOL(1),
            }
        } else {
            img
        };
        let Some(norm) = normalize_local_path(&resolved) else {
            return BOOL(1);
        };
        let nk = path_key(&norm);
        if nk != ctx.target_key && !is_install_subfolder(&ctx.target_key, &nk) {
            return BOOL(1);
        }
        if is_tb {
            if ctx.best_visible.is_none() {
                ctx.best_visible = Some(hwnd);
            }
        } else {
            let mut r = RECT::default();
            let area = if GetWindowRect(hwnd, &mut r).is_ok() {
                (r.right - r.left).max(0) as i64 * (r.bottom - r.top).max(0) as i64
            } else {
                0
            };
            if ctx.best_hidden.map(|(a, _)| area > a).unwrap_or(true) {
                ctx.best_hidden = Some((area, hwnd));
            }
        }
        BOOL(1)
    }
    let mut ctx = Ctx {
        own_pid: unsafe { GetCurrentProcessId() },
        target_key,
        images: HashMap::new(),
        best_visible: None,
        best_hidden: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut Ctx) as isize));
    }
    ctx.best_visible.or_else(|| ctx.best_hidden.map(|(_, h)| h))
}

pub fn read_window_title_pub(hwnd: HWND) -> String {
    read_window_title(hwnd)
}

pub fn executable_for_hwnd(hwnd: HWND) -> Option<String> {
    if hwnd.is_invalid() {
        return None;
    }
    let mut pid = 0u32;
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return None;
        }
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
        return None;
    }
    let img = process_image_path(pid)?;
    let fname = img.rsplit('\\').next().unwrap_or("");
    let resolved = if fname.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        hosted_uwp_image(hwnd, pid).unwrap_or(img)
    } else {
        img
    };
    normalize_local_path(&resolved)
}

pub fn app_display_name(exe_path: &str) -> String {
    let fname = exe_path
        .rsplit('\\')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match fname.as_str() {
        "weixin.exe" | "wechat.exe" => "微信".to_string(),
        "qq.exe" | "qqnt.exe" => "QQ".to_string(),
        "dingtalk.exe" => "钉钉".to_string(),
        "feishu.exe" | "lark.exe" => "飞书".to_string(),
        "telegram.exe" => "Telegram".to_string(),
        "discord.exe" => "Discord".to_string(),
        "slack.exe" => "Slack".to_string(),
        "ms-teams.exe" | "teams.exe" => "Teams".to_string(),
        "wxwork.exe" => "企业微信".to_string(),
        "wemail.exe" | "foxmail.exe" => "邮箱".to_string(),
        "chrome.exe" => "Chrome".to_string(),
        "msedge.exe" => "Edge".to_string(),
        _ => file_description(exe_path).unwrap_or_else(|| entry_name(exe_path)),
    }
}

pub fn activate_app_by_target(exe_path: &str, candidate_windows: &[isize], hint_hwnd: isize) {
    let app_name = app_display_name(exe_path);
    if !exe_path.is_empty() {
        // Use the exact same window resolution as Dock (prefer visible real main window,
        // then curated hidden main window — never blindly ShowWindow an arbitrary HSHELL_FLASH
        // helper/popup HWND that sits at top-left (0, 0)!)
        let valid_candidates: Vec<HWND> = candidate_windows
            .iter()
            .copied()
            .filter(|&raw| raw != 0)
            .map(|raw| HWND(raw as *mut c_void))
            .filter(|&h| unsafe { IsWindow(h).as_bool() })
            .collect();
        let best = valid_candidates
            .iter()
            .copied()
            .find(|&h| unsafe { IsWindowVisible(h).as_bool() })
            .or_else(|| find_best_window_for_exe(exe_path))
            .or_else(|| valid_candidates.first().copied());
        if let Some(hwnd) = best {
            bring_window_to_front(hwnd, exe_path, &app_name, false);
            return;
        }
        let own_pid = unsafe { GetCurrentProcessId() };
        let key = path_key(exe_path);
        if !key.is_empty() && is_exe_running(&key, own_pid) {
            let _ = invoke_tray_icon_for_app(exe_path, &app_name, "");
            return;
        }
        open_path(exe_path);
        return;
    }
    if hint_hwnd != 0 {
        let h = HWND(hint_hwnd as *mut c_void);
        if unsafe { IsWindow(h).as_bool() } {
            bring_window_to_front(h, exe_path, &app_name, false);
        }
    }
}

/// Scores how well a Windows System Tray tooltip (`tooltip`) matches an app's candidate names.
/// Exact first-line matches score highest (1000) so e.g. "微信" never falsely matches "企业微信".
pub fn score_tray_tooltip_match(tooltip: &str, candidates: &[String]) -> u32 {
    let first_line = tooltip
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_ascii_lowercase();
    if first_line.is_empty() {
        return 0;
    }
    let normalized = first_line
        .replace(['-', '_'], " ")
        .trim()
        .to_string();

    let mut best = 0u32;
    for raw_cand in candidates {
        let cand = raw_cand.trim().to_ascii_lowercase();
        if cand.is_empty() {
            continue;
        }
        let cand_norm = cand.replace(['-', '_'], " ");
        let char_len = cand.chars().count() as u32;

        if first_line == cand || normalized == cand_norm {
            best = best.max(1000 + char_len);
            continue;
        }

        // Prefix match followed by a natural delimiter (space, ':', '：', '-', '(', digit, etc.)
        for (hay, needle) in [(&first_line, &cand), (&normalized, &cand_norm)] {
            if let Some(rest) = hay.strip_prefix(needle.as_str()) {
                let next_ch = rest.chars().next();
                let boundary = matches!(
                    next_ch,
                    None | Some(' ')
                        | Some(':')
                        | Some('：')
                        | Some('-')
                        | Some('(')
                        | Some('（')
                        | Some('[')
                        | Some('·')
                        | Some('/')
                        | Some('0'..='9')
                );
                if boundary {
                    best = best.max(600 + char_len);
                }
            }
        }

        // Whole-word substring match only for longer unambiguous ASCII/Chinese names (>= 3 chars)
        if char_len >= 3 && (normalized.contains(&cand_norm) || first_line.contains(&cand)) {
            best = best.max(200 + char_len);
        }
    }
    best
}

fn notify_icon_count(uia: &IUIAutomation, container_hwnd: HWND) -> i32 {
    unsafe {
        let Ok(root) = uia.ElementFromHandle(container_hwnd) else {
            return 0;
        };
        let prop_val = VARIANT::from(BSTR::from("NotifyItemIcon"));
        let Ok(cond) = uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &prop_val) else {
            return 0;
        };
        root.FindAll(TreeScope_Descendants, &cond)
            .ok()
            .and_then(|arr| arr.Length().ok())
            .unwrap_or(0)
    }
}

fn primary_monitor_bounds() -> RECT {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcMonitor
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        }
    }
}

fn with_woken_tray<T: Send + 'static>(
    settle_ms_on_result: impl Fn(&T) -> u64 + Send + 'static,
    f: impl FnOnce(&IUIAutomation, HWND) -> T + Send + 'static,
) -> Option<T> {
    // MSDN requires IUIAutomation calls against cross-process XAML windows (Shell_TrayWnd)
    // to run on an MTA (COINIT_MULTITHREADED) thread — never the STA UI thread!
    std::thread::spawn(move || unsafe {
        let com_inited = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let out = (|| {
            let uia = CoCreateInstance::<_, IUIAutomation>(
                &CUIAutomation,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .ok()?;
            let tray_cls = to_wide("Shell_TrayWnd");
            let tray_hwnd = FindWindowW(PCWSTR(tray_cls.as_ptr()), PCWSTR::null()).ok()?;

            let mon = primary_monitor_bounds();
            let mut orig_rect = RECT::default();
            let have_rect = GetWindowRect(tray_hwnd, &mut orig_rect).is_ok();
            let orig_ex = GetWindowLongPtrW(tray_hwnd, GWL_EXSTYLE) as u32;
            let tray_was_visible = IsWindowVisible(tray_hwnd).as_bool();
            let mut orig_color_key = COLORREF(0);
            let mut orig_alpha = 255u8;
            let mut orig_lwa_flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            let had_lwa = (orig_ex & WS_EX_LAYERED.0) != 0
                && GetLayeredWindowAttributes(
                    tray_hwnd,
                    Some(&mut orig_color_key),
                    Some(&mut orig_alpha),
                    Some(&mut orig_lwa_flags),
                )
                .is_ok();
            let hidden_by_alpha = had_lwa && (orig_lwa_flags.0 & LWA_ALPHA.0) != 0 && orig_alpha == 0;

            let is_offscreen = have_rect
                && (orig_rect.top >= mon.bottom - 8
                    || orig_rect.bottom <= mon.top + 8
                    || orig_rect.left >= mon.right - 8
                    || orig_rect.right <= mon.left + 8);
            let needs_wake = !tray_was_visible || is_offscreen || hidden_by_alpha;

            if needs_wake {
                let inv_ex = orig_ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
                if orig_ex != inv_ex {
                    SetWindowLongPtrW(tray_hwnd, GWL_EXSTYLE, inv_ex as isize);
                }
                let _ = SetLayeredWindowAttributes(tray_hwnd, COLORREF(0), 1, LWA_ALPHA);
                if !tray_was_visible {
                    let _ = ShowWindow(tray_hwnd, SW_SHOWNA);
                }
                if is_offscreen {
                    // When ABS_AUTOHIDE has slid Shell_TrayWnd off-screen (y = mon.bottom - 2),
                    // Explorer ignores SetWindowPos and keeps XAML NotifyItemIcons suspended until
                    // Shell_TrayWnd itself is activated. Activating it at alpha=1 (invisible) causes
                    // Explorer itself to slide it up and hydrate every NotifyItemIcon + overflow chevron!
                    focus_window_foreground(tray_hwnd);
                }
                let mut prev_count = 0i32;
                let mut stable_ticks = 0u32;
                for _ in 0..24 {
                    let cnt = notify_icon_count(&uia, tray_hwnd);
                    if cnt > 0 {
                        if cnt == prev_count {
                            stable_ticks += 1;
                            if stable_ticks >= 2 {
                                break;
                            }
                        } else {
                            prev_count = cnt;
                            stable_ticks = 0;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                #[cfg(test)]
                eprintln!(
                    "  [UIA_WAKE] was_vis={} alpha0={} offscreen={} orig_rect=({},{},{},{}) hydrated_notify_cnt={}",
                    tray_was_visible,
                    hidden_by_alpha,
                    is_offscreen,
                    orig_rect.left,
                    orig_rect.top,
                    orig_rect.right,
                    orig_rect.bottom,
                    prev_count
                );
            }

            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let result = f(&uia, tray_hwnd);

            if needs_wake {
                let settle = settle_ms_on_result(&result);
                if settle > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(settle));
                }
                if !tray_was_visible || hidden_by_alpha {
                    let _ = SetLayeredWindowAttributes(tray_hwnd, COLORREF(0), 0, LWA_ALPHA);
                    if !tray_was_visible {
                        let _ = ShowWindow(tray_hwnd, SW_HIDE);
                    }
                } else {
                    let _ = SetLayeredWindowAttributes(tray_hwnd, COLORREF(0), 255, LWA_ALPHA);
                    SetWindowLongPtrW(tray_hwnd, GWL_EXSTYLE, orig_ex as isize);
                }
            }
            Some(result)
        })();
        if com_inited {
            CoUninitialize();
        }
        out
    })
    .join()
    .ok()
    .flatten()
}

fn find_matching_notify_button(
    uia: &IUIAutomation,
    container_hwnd: HWND,
    candidates: &[String],
) -> Option<(u32, IUIAutomationElement)> {
    unsafe {
        if container_hwnd.is_invalid() || !IsWindow(container_hwnd).as_bool() {
            return None;
        }
        let root = uia.ElementFromHandle(container_hwnd).ok()?;
        let prop_val = VARIANT::from(BSTR::from("NotifyItemIcon"));
        let cond = uia
            .CreatePropertyCondition(UIA_AutomationIdPropertyId, &prop_val)
            .ok()?;
        let arr = root.FindAll(TreeScope_Descendants, &cond).ok()?;
        let len = arr.Length().ok()?;
        let mut best: Option<(u32, IUIAutomationElement)> = None;
        for i in 0..len {
            let Ok(elem) = arr.GetElement(i) else {
                continue;
            };
            let Ok(name_bstr) = elem.CurrentName() else {
                continue;
            };
            let name = name_bstr.to_string();
            let score = score_tray_tooltip_match(&name, candidates);
            if score >= 200 && best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, elem));
            }
        }
        best
    }
}

fn find_overflow_chevron(uia: &IUIAutomation, tray_hwnd: HWND) -> Option<IUIAutomationElement> {
    unsafe {
        let root = uia.ElementFromHandle(tray_hwnd).ok()?;
        let prop_val = VARIANT::from(BSTR::from("SystemTrayIcon"));
        let cond = uia
            .CreatePropertyCondition(UIA_AutomationIdPropertyId, &prop_val)
            .ok()?;
        let arr = root.FindAll(TreeScope_Descendants, &cond).ok()?;
        let len = arr.Length().ok()?;
        for i in 0..len {
            let Ok(elem) = arr.GetElement(i) else {
                continue;
            };
            let Ok(name_bstr) = elem.CurrentName() else {
                continue;
            };
            let name = name_bstr.to_string();
            let lower = name.to_ascii_lowercase();
            if name.contains("隐藏的图标")
                || name.contains("溢出")
                || lower.contains("hidden icons")
                || lower.contains("overflow")
            {
                return Some(elem);
            }
        }
        None
    }
}

#[cfg(test)]
pub fn debug_list_tray_icon_names() -> Vec<String> {
    with_woken_tray(
        |_| 0,
        |uia, tray_hwnd| unsafe {
            let mut out = Vec::new();
            if let Ok(root) = uia.ElementFromHandle(tray_hwnd) {
                let prop_val = VARIANT::from(BSTR::from("NotifyItemIcon"));
                if let Ok(cond) =
                    uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &prop_val)
                {
                    if let Ok(arr) = root.FindAll(TreeScope_Descendants, &cond) {
                        let len = arr.Length().unwrap_or(0);
                        for i in 0..len {
                            if let Ok(e) = arr.GetElement(i) {
                                if let Ok(n) = e.CurrentName() {
                                    out.push(n.to_string());
                                }
                            }
                        }
                    }
                }
            }
            out
        },
    )
    .unwrap_or_default()
}

fn invoke_uia_element(elem: &IUIAutomationElement) -> bool {
    unsafe {
        let pat_unk = match elem.GetCurrentPattern(UIA_InvokePatternId) {
            Ok(p) => p,
            Err(_e) => {
                #[cfg(test)]
                eprintln!("    [UIA_ERR] GetCurrentPattern failed: {:?}", _e);
                return false;
            }
        };
        let invoke = match pat_unk.cast::<IUIAutomationInvokePattern>() {
            Ok(p) => p,
            Err(_e) => {
                #[cfg(test)]
                eprintln!("    [UIA_ERR] cast IUIAutomationInvokePattern failed: {:?}", _e);
                return false;
            }
        };
        match invoke.Invoke() {
            Ok(()) => true,
            Err(_e) => {
                #[cfg(test)]
                eprintln!("    [UIA_ERR] Invoke() failed: {:?}", _e);
                false
            }
        }
    }
}

/// Universally invokes any background tray app's native Windows Notification Area icon
/// via `IUIAutomation` (works even when eniu has hidden the taskbar with zero visual flicker,
/// and supports both pinned tray icons and icons inside the overflow chevron).
fn invoke_tray_icon_for_app(exe_path: &str, app_name: &str, win_title: &str) -> bool {
    let mut candidates = Vec::new();
    let mut push_cand = |s: String| {
        let t = s.trim().to_string();
        if !t.is_empty() && !candidates.iter().any(|c: &String| c.eq_ignore_ascii_case(&t)) {
            candidates.push(t);
        }
    };
    if !exe_path.is_empty() {
        push_cand(app_display_name(exe_path));
    }
    push_cand(app_name.to_string());
    push_cand(win_title.to_string());
    if !exe_path.is_empty() {
        if let Some(desc) = file_description(exe_path) {
            push_cand(desc);
        }
        let stem = entry_name(exe_path);
        push_cand(stem);
    }
    if candidates.is_empty() {
        return false;
    }

    let exe_owned = exe_path.to_string();
    with_woken_tray(
        |&ok| if ok { 160 } else { 0 },
        move |uia, tray_hwnd| unsafe {
            let _ = &exe_owned;
            let mut invoked = false;
            // 1. Direct tray icons on Shell_TrayWnd (retry briefly in case XAML is still populating)
            for attempt in 0..6 {
                if let Some((_, elem)) = find_matching_notify_button(uia, tray_hwnd, &candidates) {
                    invoked = invoke_uia_element(&elem);
                    break;
                }
                if attempt < 5 && notify_icon_count(uia, tray_hwnd) == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(30));
                } else {
                    break;
                }
            }

        // 2. Overflow tray icons (TopLevelWindowForOverflowXamlIsland).
        // Note: on Windows 11, TopLevelWindowForOverflowXamlIsland does not exist until the
        // overflow chevron is invoked for the first time, so check the chevron even if FindWindowW fails.
        if !invoked {
            let ov_cls = to_wide("TopLevelWindowForOverflowXamlIsland");
            let existing_ov = FindWindowW(PCWSTR(ov_cls.as_ptr()), PCWSTR::null()).ok();
            if let Some(ov_hwnd) = existing_ov {
                if let Some((_, elem)) = find_matching_notify_button(uia, ov_hwnd, &candidates) {
                    invoked = invoke_uia_element(&elem);
                }
            }
            if !invoked {
                if let Some(chevron) = find_overflow_chevron(uia, tray_hwnd) {
                    let mut ov_was_hidden = false;
                    let mut ov_orig_ex = 0u32;
                    if let Some(ov_hwnd) = existing_ov {
                        ov_was_hidden = !IsWindowVisible(ov_hwnd).as_bool();
                        ov_orig_ex = GetWindowLongPtrW(ov_hwnd, GWL_EXSTYLE) as u32;
                        if ov_was_hidden {
                            SetWindowLongPtrW(
                                ov_hwnd,
                                GWL_EXSTYLE,
                                (ov_orig_ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize,
                            );
                            let _ = SetLayeredWindowAttributes(ov_hwnd, COLORREF(0), 1, LWA_ALPHA);
                        }
                    }
                    if invoke_uia_element(&chevron) {
                        for _ in 0..8 {
                            std::thread::sleep(std::time::Duration::from_millis(25));
                            if let Ok(ov_hwnd) =
                                FindWindowW(PCWSTR(ov_cls.as_ptr()), PCWSTR::null())
                            {
                                if let Some((_, elem)) =
                                    find_matching_notify_button(uia, ov_hwnd, &candidates)
                                {
                                    invoked = invoke_uia_element(&elem);
                                    break;
                                }
                            }
                        }
                        if let Ok(ov_hwnd) = FindWindowW(PCWSTR(ov_cls.as_ptr()), PCWSTR::null()) {
                            if IsWindowVisible(ov_hwnd).as_bool() {
                                let _ = invoke_uia_element(&chevron);
                                std::thread::sleep(std::time::Duration::from_millis(20));
                                if IsWindowVisible(ov_hwnd).as_bool() {
                                    let _ = ShowWindow(ov_hwnd, SW_HIDE);
                                }
                            }
                            if ov_was_hidden {
                                let _ =
                                    SetLayeredWindowAttributes(ov_hwnd, COLORREF(0), 255, LWA_ALPHA);
                                SetWindowLongPtrW(ov_hwnd, GWL_EXSTYLE, ov_orig_ex as isize);
                            }
                        }
                    } else if let Some(ov_hwnd) = existing_ov {
                        if ov_was_hidden {
                            let _ = SetLayeredWindowAttributes(ov_hwnd, COLORREF(0), 255, LWA_ALPHA);
                            SetWindowLongPtrW(ov_hwnd, GWL_EXSTYLE, ov_orig_ex as isize);
                        }
                    }
                }
            }
        }
        #[cfg(test)]
        eprintln!(
            "  [TRAY_INVOKE] exe={} cands={:?} invoked={}",
            exe_owned, candidates, invoked
        );
        invoked
    })
    .unwrap_or(false)
}

fn focus_window_foreground(target: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let our_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let target_tid = GetWindowThreadProcessId(target, None);
        let attached_fg = fg_tid != 0
            && fg_tid != our_tid
            && AttachThreadInput(our_tid, fg_tid, true).as_bool();
        let attached_tgt = target_tid != 0
            && target_tid != our_tid
            && target_tid != fg_tid
            && AttachThreadInput(our_tid, target_tid, true).as_bool();

        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);

        if attached_tgt {
            let _ = AttachThreadInput(our_tid, target_tid, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(our_tid, fg_tid, false);
        }
    }
}

fn bring_window_to_front(hwnd: HWND, exe_path: &str, app_name: &str, allow_toggle_minimize: bool) {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let was_visible = IsWindowVisible(hwnd).as_bool();
        let was_iconic = IsIconic(hwnd).as_bool();
        let fg = GetForegroundWindow();
        let target = {
            let pop = GetLastActivePopup(hwnd);
            if !pop.is_invalid() && IsWindowVisible(pop).as_bool() {
                pop
            } else {
                hwnd
            }
        };

        // Case 1: Already visible, not minimized, and currently active foreground -> toggle minimize (Dock only)
        if allow_toggle_minimize && was_visible && !was_iconic && (fg == hwnd || fg == target) {
            let _ = PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
            return;
        }

        // Case 2: Hidden in background / system tray (!was_visible)
        // Invoke the app's own native tray icon first so Qt/Electron/Tauri/Win32 apps run their
        // own show() code — keeping internal visibility state, Close-to-Tray button, and last layout 100% intact!
        if !was_visible {
            let title = read_window_title(hwnd);
            if invoke_tray_icon_for_app(exe_path, app_name, &title) {
                for _ in 0..24 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    if IsWindowVisible(hwnd).as_bool() {
                        if GetForegroundWindow() != hwnd {
                            focus_window_foreground(hwnd);
                        }
                        return;
                    }
                    if !exe_path.is_empty() {
                        if let Some(vis_h) = find_best_window_for_exe(exe_path) {
                            if IsWindowVisible(vis_h).as_bool() {
                                if GetForegroundWindow() != vis_h {
                                    focus_window_foreground(vis_h);
                                }
                                return;
                            }
                        }
                    }
                }
                // Tray icon was natively invoked — never fall through to raw ShowWindow
                // which would corrupt the app's framework state or show an auxiliary window.
                return;
            }

            // Fallback when app has no system tray icon: restore preserving maximized state
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let wp_ok = GetWindowPlacement(hwnd, &mut wp).is_ok();
            let want_max = IsZoomed(hwnd).as_bool()
                || (wp_ok
                    && (wp.showCmd == SW_SHOWMAXIMIZED.0 as u32
                        || (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0));
            let _ = ShowWindow(
                hwnd,
                if want_max {
                    SW_SHOWMAXIMIZED
                } else {
                    SW_SHOWNORMAL
                },
            );
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
            focus_window_foreground(hwnd);
            return;
        }

        // Case 3: Minimized to taskbar (was_visible && was_iconic)
        // Check WPF_RESTORETOMAXIMIZED so maximized / fullscreen apps return maximized — never un-maximize!
        if was_iconic {
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let restore_max = GetWindowPlacement(hwnd, &mut wp).is_ok()
                && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0;
            if restore_max {
                let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            } else {
                let _ = SendMessageTimeoutW(
                    hwnd,
                    WM_SYSCOMMAND,
                    WPARAM(SC_RESTORE as usize),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    150,
                    None,
                );
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
            focus_window_foreground(target);
            return;
        }

        // Case 4: Already visible & behind other windows (Normal, Maximized, or Fullscreen)
        // Do NOT call ShowWindow(SW_RESTORE/SW_SHOW) so maximized & fullscreen geometry stay 100% untouched!
        focus_window_foreground(target);
    }
}

pub fn activate_or_launch(item: &DockItem) {
    if item.running {
        let target_exe = if !item.running_program.is_empty() {
            item.running_program.clone()
        } else {
            resolve_shortcut_target(&item.path)
        };

        // 1. Prefer cached valid window (visible window first, then hidden-in-tray main window)
        let valid_windows: Vec<HWND> = std::iter::once(item.front_window)
            .chain(item.windows.iter().copied())
            .filter(|&raw| raw != 0)
            .map(|raw| HWND(raw as *mut c_void))
            .filter(|&h| unsafe { IsWindow(h).as_bool() })
            .collect();
        let cached = valid_windows
            .iter()
            .copied()
            .find(|&h| unsafe { IsWindowVisible(h).as_bool() })
            .or_else(|| valid_windows.first().copied());
        if let Some(hwnd) = cached {
            bring_window_to_front(hwnd, &target_exe, &item.name, true);
            return;
        }

        // 2. Live re-scan by running executable path (never spawn a duplicate instance when running!)
        if let Some(hwnd) = find_best_window_for_exe(&target_exe) {
            bring_window_to_front(hwnd, &target_exe, &item.name, true);
            return;
        }

        // 3. Running background app without a cached window (e.g. Electron/Qt tray app whose UI
        //    window is destroyed when closed to tray): invoke its native system tray icon first,
        //    and if no tray icon matched, fall through to open_path so single-instance apps focus.
        let own_pid = unsafe { GetCurrentProcessId() };
        let key = path_key(&target_exe);
        if !key.is_empty() && is_exe_running(&key, own_pid) {
            if invoke_tray_icon_for_app(&target_exe, &item.name, "") {
                return;
            }
        }
    }
    if !item.path.is_empty() {
        open_path(&item.path);
    }
}

fn is_exe_running(target_key: &str, own_pid: u32) -> bool {
    let mut pids = vec![0u32; 2048];
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
        .is_ok()
    };
    if !ok {
        return false;
    }
    let count = (bytes_returned as usize) / std::mem::size_of::<u32>();
    for &pid in &pids[..count.min(pids.len())] {
        if pid == 0 || pid == own_pid {
            continue;
        }
        if let Some(img) = process_image_path(pid).and_then(|p| normalize_local_path(&p)) {
            let pk = path_key(&img);
            if pk == target_key || is_install_subfolder(target_key, &pk) {
                return true;
            }
        }
    }
    false
}

pub fn close_item_windows(item: &DockItem) {
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut window_pids = std::collections::HashSet::new();
    let mut sent_close = false;
    for &raw in &item.windows {
        let hwnd = HWND(raw as *mut c_void);
        unsafe {
            if IsWindow(hwnd).as_bool() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != 0 && pid != own_pid {
                    window_pids.insert(pid);
                }
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                sent_close = true;
            }
        }
    }

    let resolved = resolve_shortcut_target(&item.path);
    let target_key = path_key(&resolved);
    let running_key = path_key(&item.running_program);
    let fname = target_key.rsplit('\\').next().unwrap_or("");
    // Never kill Windows Explorer shell process itself (only close its folder windows above)
    if fname.eq_ignore_ascii_case("explorer.exe") || (target_key.is_empty() && running_key.is_empty()) {
        return;
    }

    // Give graceful WM_CLOSE a brief moment to save state before forcing remaining background processes to exit
    if sent_close {
        std::thread::sleep(std::time::Duration::from_millis(160));
    }

    let mut pids = vec![0u32; 2048];
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
        .is_ok()
    };
    if !ok {
        return;
    }
    let count = (bytes_returned as usize) / std::mem::size_of::<u32>();
    for &pid in &pids[..count.min(pids.len())] {
        if pid == 0 || pid == own_pid {
            continue;
        }
        let matches = window_pids.contains(&pid)
            || process_image_path(pid)
                .and_then(|p| normalize_local_path(&p))
                .map(|p| {
                    let pk = path_key(&p);
                    (!target_key.is_empty()
                        && (pk == target_key || is_install_subfolder(&target_key, &pk)))
                        || (!running_key.is_empty() && pk == running_key)
                })
                .unwrap_or(false);
        if matches {
            unsafe {
                if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                    let _ = TerminateProcess(h, 0);
                    let _ = windows::Win32::Foundation::CloseHandle(h);
                }
            }
        }
    }
}

pub fn open_path(path: &str) {
    let file = to_wide(path);
    let verb = to_wide("open");
    let dir = Path::new(path)
        .parent()
        .and_then(|p| p.to_str())
        .map(to_wide);
    let dir_ptr = dir
        .as_ref()
        .map(|d| PCWSTR(d.as_ptr()))
        .unwrap_or(PCWSTR::null());
    unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            dir_ptr,
            SW_SHOWNORMAL,
        );
    }
}

pub fn reveal_in_explorer(path: &str) {
    let wide = to_wide(path);
    unsafe {
        let pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
        if !pidl.is_null() {
            let _ = SHOpenFolderAndSelectItems(pidl, None, 0);
            ILFree(Some(pidl));
        }
    }
}

pub fn recycle_path(path: &Path) -> bool {
    let Some(s) = path.to_str() else {
        return false;
    };
    let mut double_null: Vec<u16> = s.encode_utf16().collect();
    double_null.push(0);
    double_null.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(double_null.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        fAnyOperationsAborted: BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

pub fn pick_paths(owner: HWND, folders: bool, title: &str) -> Vec<String> {
    let mut result = Vec::new();
    unsafe {
        let Ok(dialog) =
            CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
        else {
            return result;
        };
        if let Ok(mut opts) = dialog.GetOptions() {
            opts |= FOS_FORCEFILESYSTEM | FOS_ALLOWMULTISELECT | FOS_PATHMUSTEXIST;
            if folders {
                opts |= FOS_PICKFOLDERS;
            } else {
                opts |= FOS_FILEMUSTEXIST;
            }
            let _ = dialog.SetOptions(opts);
        }
        let title_w = to_wide(title);
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        if dialog.Show(owner).is_ok() {
            if let Ok(items) = dialog.GetResults() {
                if let Ok(count) = items.GetCount() {
                    for i in 0..count {
                        if let Ok(item) = items.GetItemAt(i) {
                            if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                                if !pwstr.0.is_null() {
                                    let len = (0..32768)
                                        .take_while(|&k| *pwstr.0.add(k) != 0)
                                        .count();
                                    let s = String::from_utf16_lossy(std::slice::from_raw_parts(
                                        pwstr.0, len,
                                    ));
                                    if let Some(norm) = normalize_local_path(&s) {
                                        result.push(norm);
                                    }
                                    CoTaskMemFree(Some(pwstr.0.cast::<c_void>()));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    result
}

pub fn pick_single_folder(owner: HWND, title: &str) -> Option<String> {
    unsafe {
        let dialog =
            CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                .ok()?;
        if let Ok(mut opts) = dialog.GetOptions() {
            opts |= FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_PICKFOLDERS;
            let _ = dialog.SetOptions(opts);
        }
        let title_w = to_wide(title);
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        if pwstr.0.is_null() {
            return None;
        }
        let len = (0..32768).take_while(|&k| *pwstr.0.add(k) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pwstr.0, len));
        CoTaskMemFree(Some(pwstr.0.cast::<c_void>()));
        normalize_local_path(&s)
    }
}

pub fn pick_wallpaper_files(owner: HWND) -> Vec<String> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    let mut result = Vec::new();
    unsafe {
        let Ok(dialog) =
            CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
        else {
            return result;
        };
        if let Ok(mut opts) = dialog.GetOptions() {
            opts |= FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_ALLOWMULTISELECT;
            let _ = dialog.SetOptions(opts);
        }
        let title_w = to_wide("导入本地壁纸");
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        let n_all = to_wide("壁纸视频和图片");
        let s_all = to_wide("*.mp4;*.webm;*.mkv;*.mov;*.avi;*.wmv;*.m4v;*.jpg;*.jpeg;*.png;*.webp;*.bmp");
        let filters = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(n_all.as_ptr()),
            pszSpec: PCWSTR(s_all.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filters);
        if dialog.Show(owner).is_ok() {
            if let Ok(items) = dialog.GetResults() {
                if let Ok(count) = items.GetCount() {
                    for i in 0..count.min(32) {
                        if let Ok(item) = items.GetItemAt(i) {
                            if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                                if !pwstr.0.is_null() {
                                    let len = (0..32768)
                                        .take_while(|&k| *pwstr.0.add(k) != 0)
                                        .count();
                                    let s = String::from_utf16_lossy(std::slice::from_raw_parts(
                                        pwstr.0, len,
                                    ));
                                    if let Some(norm) = normalize_local_path(&s) {
                                        result.push(norm);
                                    }
                                    CoTaskMemFree(Some(pwstr.0.cast::<c_void>()));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    result
}

pub fn load_image_dimensions(path: &str) -> Option<(u32, u32)> {
    let wide = to_wide(path);
    let wic = shared_wic_factory()?;
    unsafe {
        let decoder = wic
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnLoad,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut w = 0u32;
        let mut h = 0u32;
        frame.GetSize(&mut w, &mut h).ok()?;
        if w > 0 && h > 0 {
            Some((w, h))
        } else {
            None
        }
    }
}

const RUN_REG_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE_NAME: &str = "eniu";

pub fn is_auto_start_enabled() -> bool {
    is_auto_start_enabled_for_name(AUTOSTART_VALUE_NAME)
}

pub fn set_auto_start_enabled(enabled: bool) -> bool {
    set_auto_start_enabled_for_name(AUTOSTART_VALUE_NAME, enabled)
}

pub(crate) fn is_auto_start_enabled_for_name(value_name: &str) -> bool {
    let subkey = to_wide(RUN_REG_SUBKEY);
    let name = to_wide(value_name);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut typ = REG_VALUE_TYPE(0);
        let mut size = 0u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut typ),
            None,
            Some(&mut size),
        )
        .is_ok()
            && size > 2;
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub(crate) fn set_auto_start_enabled_for_name(value_name: &str, enabled: bool) -> bool {
    let subkey = to_wide(RUN_REG_SUBKEY);
    let name = to_wide(value_name);
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .is_err()
        {
            return false;
        }
        let ok = if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let raw = exe.to_string_lossy();
                let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
                let cmd = format!("\"{clean}\"");
                let wide = to_wide(&cmd);
                let bytes =
                    std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                RegSetValueExW(hkey, PCWSTR(name.as_ptr()), 0, REG_SZ, Some(bytes)).is_ok()
            } else {
                false
            }
        } else {
            let res = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
            res.is_ok() || res == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}

const RECYCLE_BIN_CLSID_LOWER: &str = "645ff040-5081-101b-9f08-00aa002f954e";

/// Detects whether a Dock shortcut points to the Windows Recycle Bin
/// (either via CLSID path, `.lnk` Shell PIDL target, or Recycle Bin shortcut name).
pub fn is_recycle_bin_path(path: &str, target: &str) -> bool {
    let lp = path.to_ascii_lowercase();
    let lt = target.to_ascii_lowercase();
    if lp.contains(RECYCLE_BIN_CLSID_LOWER) || lt.contains(RECYCLE_BIN_CLSID_LOWER) {
        return true;
    }
    if lp.ends_with(".lnk") {
        if let Some(pidl_name) = shortcut_pidl_parsing_name(path) {
            if pidl_name.to_ascii_lowercase().contains(RECYCLE_BIN_CLSID_LOWER) {
                return true;
            }
        }
    }
    let stem = entry_name(path).trim().to_ascii_lowercase();
    stem == "回收站" || stem == "recycle bin"
}

fn shortcut_pidl_parsing_name(lnk_path: &str) -> Option<String> {
    unsafe {
        let link = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file = link.cast::<IPersistFile>().ok()?;
        let wide = to_wide(lnk_path);
        file.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        let pidl = link.GetIDList().ok()?;
        if pidl.is_null() {
            return None;
        }
        let name = SHGetNameFromIDList(pidl, SIGDN_DESKTOPABSOLUTEPARSING)
            .ok()
            .and_then(|pw| {
                let s = pw.to_string().ok();
                CoTaskMemFree(Some(pw.0 as *const c_void));
                s
            });
        CoTaskMemFree(Some(pidl as *const c_void));
        name
    }
}

/// Queries total item count currently inside the Windows Recycle Bin across all drives.
pub fn recycle_bin_item_count() -> i64 {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    unsafe {
        if SHQueryRecycleBinW(PCWSTR::null(), &mut info).is_ok() {
            info.i64NumItems
        } else {
            0
        }
    }
}

/// Invokes the native Windows Empty Recycle Bin flow (native confirmation dialog, progress & sound).
pub fn empty_recycle_bin(owner: HWND) -> bool {
    unsafe { SHEmptyRecycleBinW(owner, PCWSTR::null(), 0).is_ok() }
}

/// Adds an application/shortcut/folder into the Dock shortcuts directory:
/// - `.lnk` / `.url` files are copied directly into `dir`
/// - executables / folders / other files get a native Windows `.lnk` shortcut created inside `dir`
pub fn add_shortcut_to_dir(source_path: &str, dir: &Path) -> Option<std::path::PathBuf> {
    let _ = std::fs::create_dir_all(dir);
    let src = Path::new(source_path);
    if let (Ok(cs), Ok(cd)) = (std::fs::canonicalize(src), std::fs::canonicalize(dir)) {
        if cs.parent() == Some(cd.as_path()) {
            return Some(src.to_path_buf());
        }
    }
    let lower = source_path.to_ascii_lowercase();
    if lower.ends_with(".lnk") || lower.ends_with(".url") {
        let fname = src.file_name()?;
        let dest = unique_shortcut_dest(dir, fname);
        std::fs::copy(src, &dest).ok()?;
        return Some(dest);
    }

    let base_name = if lower.ends_with(".exe") {
        app_display_name(source_path)
    } else {
        entry_name(source_path)
    };
    let clean_name = sanitize_filename(&base_name);
    let lnk_name = format!("{}.lnk", if clean_name.is_empty() { "应用" } else { &clean_name });
    let dest = unique_shortcut_dest(dir, std::ffi::OsStr::new(&lnk_name));

    unsafe {
        let link = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let target_w = to_wide(source_path);
        link.SetPath(PCWSTR(target_w.as_ptr())).ok()?;
        if let Some(parent) = src.parent().and_then(|p| p.to_str()) {
            let work_w = to_wide(parent);
            let _ = link.SetWorkingDirectory(PCWSTR(work_w.as_ptr()));
        }
        let persist = link.cast::<IPersistFile>().ok()?;
        let dest_w = to_wide(dest.to_str()?);
        persist.Save(PCWSTR(dest_w.as_ptr()), true).ok()?;
    }
    Some(dest)
}

fn sanitize_filename(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .trim_end_matches('.')
        .to_string()
}

fn unique_shortcut_dest(dir: &Path, file_name: &std::ffi::OsStr) -> std::path::PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let name_str = file_name.to_string_lossy();
    let (stem, ext) = match name_str.rfind('.') {
        Some(pos) if pos > 0 => (&name_str[..pos], Some(&name_str[pos..])),
        _ => (name_str.as_ref(), None),
    };
    for i in 2..1000 {
        let next = match ext {
            Some(e) => dir.join(format!("{} ({}){}", stem, i, e)),
            None => dir.join(format!("{} ({})", stem, i)),
        };
        if !next.exists() {
            return next;
        }
    }
    candidate
}

// ---------------------------------------------------------------------------
// Sleek borderless dark-glass modal rename prompt matching eniu's aesthetic
// ---------------------------------------------------------------------------

const RENAME_DLG_CLASS: &str = "EniuRenameDialogV2";
const ID_RENAME_EDIT: usize = 3001;
const ID_RENAME_OK: usize = 3002;
const ID_RENAME_CANCEL: usize = 3003;
const EM_SETSEL_MSG: u32 = 0x00B1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RenameBtnHover {
    None,
    Close,
    Cancel,
    Ok,
}

struct RenameDialogState {
    edit_hwnd: HWND,
    done: bool,
    accepted: bool,
    result: String,
    scale: f32,
    opened_at: std::time::Instant,
    hover: RenameBtnHover,
    edit_box_rc: RECT,
    close_rc: RECT,
    cancel_rc: RECT,
    ok_rc: RECT,
    bg_brush: HBRUSH,
    edit_brush: HBRUSH,
    title_font: HFONT,
    btn_font: HFONT,
}

fn pt_in_rect(rc: RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x <= rc.right && y >= rc.top && y <= rc.bottom
}

fn rename_hit(st: &RenameDialogState, x: i32, y: i32) -> RenameBtnHover {
    if pt_in_rect(st.ok_rc, x, y) {
        RenameBtnHover::Ok
    } else if pt_in_rect(st.cancel_rc, x, y) {
        RenameBtnHover::Cancel
    } else if pt_in_rect(st.close_rc, x, y) {
        RenameBtnHover::Close
    } else {
        RenameBtnHover::None
    }
}

unsafe fn paint_rename_dialog(hwnd: HWND, st: &RenameDialogState) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let _ = FillRect(hdc, &rc, st.bg_brush);

    let s = st.scale;
    let r_box = (8.0 * s).round() as i32;
    let r_btn = (8.0 * s).round() as i32;

    // Title "重命名"
    let _ = SetBkMode(hdc, TRANSPARENT);
    let _ = SetTextColor(hdc, COLORREF(0x00FA_F5F0));
    let old_font = SelectObject(hdc, st.title_font);
    let mut title_rc = RECT {
        left: (18.0 * s).round() as i32,
        top: (14.0 * s).round() as i32,
        right: st.close_rc.left - (8.0 * s).round() as i32,
        bottom: (38.0 * s).round() as i32,
    };
    let mut title_w: Vec<u16> = "重命名".encode_utf16().collect();
    let _ = DrawTextW(hdc, &mut title_w, &mut title_rc, DT_SINGLELINE | DT_VCENTER);

    // Subtle close "×" button at top-right
    if st.hover == RenameBtnHover::Close {
        let br = CreateSolidBrush(COLORREF(0x0040_3328));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(0x0040_3328));
        let ob = SelectObject(hdc, br);
        let op = SelectObject(hdc, pen);
        let _ = RoundRect(
            hdc,
            st.close_rc.left,
            st.close_rc.top,
            st.close_rc.right,
            st.close_rc.bottom,
            r_btn,
            r_btn,
        );
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(br);
        let _ = DeleteObject(pen);
    }
    let _ = SetTextColor(
        hdc,
        if st.hover == RenameBtnHover::Close {
            COLORREF(0x00FF_FFFF)
        } else {
            COLORREF(0x00B8_A394)
        },
    );
    let mut x_rc = st.close_rc;
    let mut x_w: Vec<u16> = "×".encode_utf16().collect();
    let _ = DrawTextW(
        hdc,
        &mut x_w,
        &mut x_rc,
        DT_SINGLELINE | DT_CENTER | DT_VCENTER,
    );

    // Rounded dark input frame with blue focus border around EDIT control
    {
        let pen = CreatePen(PS_SOLID, (1.5 * s).round().max(1.0) as i32, COLORREF(0x00F6_823B));
        let ob = SelectObject(hdc, st.edit_brush);
        let op = SelectObject(hdc, pen);
        let _ = RoundRect(
            hdc,
            st.edit_box_rc.left,
            st.edit_box_rc.top,
            st.edit_box_rc.right,
            st.edit_box_rc.bottom,
            r_box,
            r_box,
        );
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(pen);
    }

    // Helper for rounded pill buttons
    let draw_pill = |hdc: HDC, brc: RECT, fill: COLORREF, border: COLORREF, txt_col: COLORREF, label: &str| {
        let br = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, border);
        let ob = SelectObject(hdc, br);
        let op = SelectObject(hdc, pen);
        let _ = RoundRect(hdc, brc.left, brc.top, brc.right, brc.bottom, r_btn, r_btn);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(br);
        let _ = DeleteObject(pen);

        let _ = SetTextColor(hdc, txt_col);
        let mut tr = brc;
        let mut w: Vec<u16> = label.encode_utf16().collect();
        let _ = DrawTextW(hdc, &mut w, &mut tr, DT_SINGLELINE | DT_CENTER | DT_VCENTER);
    };

    SelectObject(hdc, st.btn_font);
    // Cancel pill (dark glass)
    let (cancel_bg, cancel_bd) = if st.hover == RenameBtnHover::Cancel {
        (COLORREF(0x0052_4134), COLORREF(0x006B_5848))
    } else {
        (COLORREF(0x003E_3126), COLORREF(0x0054_4437))
    };
    draw_pill(
        hdc,
        st.cancel_rc,
        cancel_bg,
        cancel_bd,
        COLORREF(0x00F0_E8E2),
        "取消",
    );

    // OK pill (vibrant blue primary)
    let ok_bg = if st.hover == RenameBtnHover::Ok {
        COLORREF(0x00FA_A560)
    } else {
        COLORREF(0x00F6_823B)
    };
    draw_pill(
        hdc,
        st.ok_rc,
        ok_bg,
        ok_bg,
        COLORREF(0x00FF_FFFF),
        "确定",
    );

    SelectObject(hdc, old_font);
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn rename_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameDialogState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_ERASEBKGND => return windows::Win32::Foundation::LRESULT(1),
        WM_PAINT => {
            paint_rename_dialog(hwnd, st);
            return windows::Win32::Foundation::LRESULT(0);
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let _ = SetTextColor(hdc, COLORREF(0x00FC_FAF8));
            let _ = SetBkColor(hdc, COLORREF(0x0020_1510));
            return windows::Win32::Foundation::LRESULT(st.edit_brush.0 as isize);
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let next = rename_hit(st, x, y);
            if next != st.hover {
                st.hover = next;
                let _ = InvalidateRect(hwnd, None, false);
            }
            return windows::Win32::Foundation::LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            match rename_hit(st, x, y) {
                RenameBtnHover::Ok => {
                    let _ = SendMessageW(hwnd, WM_COMMAND, WPARAM(ID_RENAME_OK), LPARAM(0));
                }
                RenameBtnHover::Cancel | RenameBtnHover::Close => {
                    let _ = SendMessageW(hwnd, WM_COMMAND, WPARAM(ID_RENAME_CANCEL), LPARAM(0));
                }
                RenameBtnHover::None => {}
            }
            return windows::Win32::Foundation::LRESULT(0);
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            if !active && st.opened_at.elapsed().as_millis() >= 180 {
                st.accepted = false;
                st.done = true;
            }
            return windows::Win32::Foundation::LRESULT(0);
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            if id == ID_RENAME_OK || id == 1 {
                let len = GetWindowTextLengthW(st.edit_hwnd);
                if len > 0 {
                    let mut buf = vec![0u16; (len + 1) as usize];
                    GetWindowTextW(st.edit_hwnd, &mut buf);
                    st.result = from_wide_slice(&buf).trim().to_string();
                }
                st.accepted = true;
                st.done = true;
                return windows::Win32::Foundation::LRESULT(0);
            } else if id == ID_RENAME_CANCEL || id == 2 {
                st.accepted = false;
                st.done = true;
                return windows::Win32::Foundation::LRESULT(0);
            }
        }
        WM_CLOSE => {
            st.accepted = false;
            st.done = true;
            return windows::Win32::Foundation::LRESULT(0);
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn prompt_rename_dialog(owner: HWND, current_name: &str, is_dir: bool) -> Option<String> {
    let cls = to_wide(RENAME_DLG_CLASS);
    let hinst = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()? };
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(rename_dlg_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }

    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(owner) };
    let scale = if dpi >= 72 { dpi as f32 / 96.0 } else { 1.0 };
    let w = (368.0 * scale).round() as i32;
    let h = (150.0 * scale).round() as i32;

    let mut owner_rc = RECT::default();
    let (x, y) = if unsafe { GetWindowRect(owner, &mut owner_rc).is_ok() } {
        (
            owner_rc.left + ((owner_rc.right - owner_rc.left) - w) / 2,
            owner_rc.top + ((owner_rc.bottom - owner_rc.top) - h) / 2,
        )
    } else {
        (400, 300)
    };

    let bg_brush = unsafe { CreateSolidBrush(COLORREF(0x002E_211B)) }; // #1B212E
    let edit_brush = unsafe { CreateSolidBrush(COLORREF(0x0020_1510)) }; // #101520
    let font_name = to_wide("Microsoft YaHei UI");
    let make_font = |pt: f32, weight: i32| unsafe {
        CreateFontW(
            -((pt * scale).round() as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(font_name.as_ptr()),
        )
    };
    let title_font = make_font(15.0, FW_SEMIBOLD.0 as i32);
    let edit_font = make_font(14.0, FW_NORMAL.0 as i32);
    let btn_font = make_font(13.0, FW_MEDIUM.0 as i32);

    let pad = (18.0 * scale).round() as i32;
    let edit_top = (48.0 * scale).round() as i32;
    let edit_h = (36.0 * scale).round() as i32;
    let edit_box_rc = RECT {
        left: pad,
        top: edit_top,
        right: w - pad,
        bottom: edit_top + edit_h,
    };
    let close_sz = (24.0 * scale).round() as i32;
    let close_rc = RECT {
        left: w - pad - close_sz,
        top: (13.0 * scale).round() as i32,
        right: w - pad,
        bottom: (13.0 * scale).round() as i32 + close_sz,
    };
    let btn_w = (76.0 * scale).round() as i32;
    let btn_h = (32.0 * scale).round() as i32;
    let btn_gap = (10.0 * scale).round() as i32;
    let btn_top = edit_box_rc.bottom + (16.0 * scale).round() as i32;
    let ok_rc = RECT {
        left: w - pad - btn_w,
        top: btn_top,
        right: w - pad,
        bottom: btn_top + btn_h,
    };
    let cancel_rc = RECT {
        left: ok_rc.left - btn_gap - btn_w,
        top: btn_top,
        right: ok_rc.left - btn_gap,
        bottom: btn_top + btn_h,
    };

    let mut state = Box::new(RenameDialogState {
        edit_hwnd: HWND::default(),
        done: false,
        accepted: false,
        result: String::new(),
        scale,
        opened_at: std::time::Instant::now(),
        hover: RenameBtnHover::None,
        edit_box_rc,
        close_rc,
        cancel_rc,
        ok_rc,
        bg_brush,
        edit_brush,
        title_font,
        btn_font,
    });

    let Ok(dlg) = (unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            owner,
            None,
            hinst,
            Some((&mut *state as *mut RenameDialogState).cast::<c_void>()),
        )
    }) else {
        unsafe {
            let _ = DeleteObject(bg_brush);
            let _ = DeleteObject(edit_brush);
            let _ = DeleteObject(title_font);
            let _ = DeleteObject(edit_font);
            let _ = DeleteObject(btn_font);
        }
        return None;
    };

    let dark: i32 = 1;
    let corner: u32 = DWMWCP_ROUND.0 as u32;
    let border_col: u32 = 0x004F_4236;
    unsafe {
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_BORDER_COLOR,
            (&border_col as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
    }

    let edit_cls = to_wide("EDIT");
    let init_text = to_wide(current_name);
    let in_pad_x = (10.0 * scale).round() as i32;
    let in_pad_y = (8.0 * scale).round() as i32;
    let edit_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(init_text.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            edit_box_rc.left + in_pad_x,
            edit_box_rc.top + in_pad_y,
            (edit_box_rc.right - edit_box_rc.left) - in_pad_x * 2,
            (edit_box_rc.bottom - edit_box_rc.top) - in_pad_y * 2,
            dlg,
            HMENU(ID_RENAME_EDIT as *mut c_void),
            hinst,
            None,
        )
        .unwrap_or_default()
    };
    state.edit_hwnd = edit_hwnd;

    unsafe {
        if !edit_hwnd.is_invalid() {
            let _ = SendMessageW(
                edit_hwnd,
                WM_SETFONT,
                WPARAM(edit_font.0 as usize),
                LPARAM(1),
            );
        }
        let sel_end = if !is_dir {
            current_name
                .rfind('.')
                .filter(|&p| p > 0)
                .map(|p| current_name[..p].encode_utf16().count())
                .unwrap_or_else(|| current_name.encode_utf16().count())
        } else {
            current_name.encode_utf16().count()
        };
        let _ = EnableWindow(owner, false);
        let _ = SetWindowPos(
            dlg,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetForegroundWindow(dlg);
        let _ = SetFocus(edit_hwnd);
        let _ = SendMessageW(edit_hwnd, EM_SETSEL_MSG, WPARAM(0), LPARAM(sel_end as isize));

        let mut msg = MSG::default();
        while !state.done {
            let ok = GetMessageW(&mut msg, HWND::default(), 0, 0);
            if ok.0 <= 0 {
                break;
            }
            if msg.message == WM_KEYDOWN {
                let vk = (msg.wParam.0 & 0xFFFF) as u16;
                if vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 {
                    let _ = SendMessageW(dlg, WM_COMMAND, WPARAM(ID_RENAME_OK), LPARAM(0));
                    continue;
                } else if vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE.0 {
                    let _ = SendMessageW(dlg, WM_COMMAND, WPARAM(ID_RENAME_CANCEL), LPARAM(0));
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(dlg);
        let _ = DeleteObject(bg_brush);
        let _ = DeleteObject(edit_brush);
        let _ = DeleteObject(title_font);
        let _ = DeleteObject(edit_font);
        let _ = DeleteObject(btn_font);
        let _ = SetForegroundWindow(owner);
    }

    if state.accepted && !state.result.is_empty() && state.result != current_name {
        Some(state.result.clone())
    } else {
        None
    }
}

#[cfg(test)]
mod tray_host_tests {
    use super::{is_tray_host_window, is_user_installed_app};

    #[test]
    fn recognizes_universal_framework_tray_hosts_and_rejects_shell() {
        assert!(is_tray_host_window("Electron_NotifyIconHostWindow", ""));
        assert!(is_tray_host_window(
            "Qt624TrayIconMessageWindowClass",
            "QTrayIconMessageWindow"
        ));
        assert!(is_tray_host_window("tray_icon_app", ""));
        assert!(is_tray_host_window("Chrome_StatusTrayWindow", ""));
        assert!(is_tray_host_window("WindowsForms10.Window.8", "MyNotifyIcon"));
        assert!(!is_tray_host_window("Shell_TrayWnd", ""));
        assert!(!is_tray_host_window("Shell_SecondaryTrayWnd", ""));
        assert!(!is_tray_host_window("Base_PowerMessageWindow", ""));
        assert!(!is_tray_host_window("Chrome_WidgetWin_0", ""));
    }

    #[test]
    fn filters_wsl_os_bridge_from_user_installed_apps() {
        assert!(!is_user_installed_app(r"C:\Program Files\WSL\msrdc.exe"));
        assert!(is_user_installed_app(
            r"C:\Users\Me\AppData\Local\Programs\SomeApp\frontend\SomeApp.exe"
        ));
        assert!(is_user_installed_app(r"E:\app\AnyTool\AnyTool.exe"));
    }
}
