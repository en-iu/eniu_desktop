use crate::dock_model::{entry_name, normalize_local_path, path_key, DockItem, RunningApp};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;
use windows::core::{Interface, BSTR, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, MAX_PATH, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetMonitorInfoW, GetObjectW,
    MonitorFromPoint, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    HBITMAP, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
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
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItemImageFactory, IShellLinkW,
    SHCreateItemFromParsingName, SHDefExtractIconW, SHFileOperationW, SHGetFileInfoW,
    SHOpenFolderAndSelectItems, ShellExecuteW, ShellLink, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
    FOF_NOERRORUI, FOF_SILENT, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FO_DELETE, ILCreateFromPathW, ILFree, SHFILEINFOW,
    SHFILEOPSTRUCTW, SHGFI_ICON, SHGFI_LARGEICON, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, DestroyIcon, EnumChildWindows, EnumWindows,
    FindWindowW, GetClassNameW, GetForegroundWindow, GetIconInfo, GetLastActivePopup,
    GetLayeredWindowAttributes, GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, PostMessageW, SendMessageTimeoutW, SetForegroundWindow,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, ASFW_ANY, GWL_EXSTYLE,
    GW_OWNER, HICON, HWND_TOP, ICONINFO, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SC_MINIMIZE,
    SC_RESTORE, SMTO_ABORTIFHUNG, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_HIDE, SW_RESTORE, SW_SHOWMAXIMIZED, SW_SHOWNA, SW_SHOWNORMAL, WINDOWPLACEMENT, WM_CLOSE,
    WM_SYSCOMMAND, WPF_RESTORETOMAXIMIZED, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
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
    entries: HashMap<String, Option<Arc<IconBitmap>>>,
    max_entries: usize,
}

impl IconCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: max_entries.max(32),
        }
    }

    pub fn get(&mut self, path: &str) -> Option<Arc<IconBitmap>> {
        let key = path_key(path);
        if key.is_empty() {
            return None;
        }
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        if self.entries.len() >= self.max_entries {
            self.entries.clear();
        }
        let loaded = extract_icon_bitmap(path).map(Arc::new);
        self.entries.insert(key, loaded.clone());
        loaded
    }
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
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let bmp = wic.CreateBitmapFromHICON(hicon).ok()?;
        let src: IWICBitmapSource = bmp.cast().ok()?;
        wic_source_to_pbgra(&wic, &src, false)
    }
}

fn wic_hbitmap_to_bitmap(hbmp: HBITMAP) -> Option<IconBitmap> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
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
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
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
}

impl RunningTracker {
    pub fn new() -> Self {
        Self {
            first_seen: HashMap::new(),
            next_seq: 1,
            descriptions: HashMap::new(),
        }
    }

    pub fn enumerate(&mut self, show_background: bool) -> Vec<RunningApp> {
        let windows = enumerate_running_windows(show_background);
        let mut seen_idx: HashMap<String, usize> = HashMap::new();
        let mut ordered: Vec<(u64, RunningApp)> = Vec::new();

        for w in windows {
            let key = path_key(&w.exe);
            if key.is_empty() {
                continue;
            }
            if let Some(&idx) = seen_idx.get(&key) {
                let app = &mut ordered[idx].1;
                if w.unread_count > app.unread_count {
                    app.unread_count = w.unread_count;
                }
                if !w.is_background {
                    if app.is_background {
                        app.is_background = false;
                        app.front_window = w.hwnd.0 as isize;
                    }
                    app.windows.push(w.hwnd.0 as isize);
                } else {
                    if app.front_window == 0 {
                        app.front_window = w.hwnd.0 as isize;
                    }
                    app.windows.push(w.hwnd.0 as isize);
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
                    front_window: w.hwnd.0 as isize,
                    windows: vec![w.hwnd.0 as isize],
                    is_background: w.is_background,
                    unread_count: w.unread_count,
                },
            ));
        }

        ordered.sort_by_key(|(seq, _)| *seq);
        ordered.into_iter().map(|(_, app)| app).collect()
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

fn enumerate_running_windows(show_background: bool) -> Vec<EnumeratedWindow> {
    struct Ctx {
        own_pid: u32,
        show_background: bool,
        images: HashMap<u32, Option<String>>,
        visible: Vec<EnumeratedWindow>,
        background: Vec<EnumeratedWindow>,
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
        let unread = parse_unread_count_from_title(&title);
        if !is_tb && !is_bg_main && unread == 0 {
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
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        own_pid: unsafe { GetCurrentProcessId() },
        show_background,
        images: HashMap::new(),
        visible: Vec::new(),
        background: Vec::new(),
        unread_by_exe: HashMap::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut Ctx) as isize));
    }

    // Merge highest unread count seen across all windows of the same executable
    let mut results = ctx.visible;
    results.extend(ctx.background);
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
        if path_key(&norm) != ctx.target_key {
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

        // 3. Running background app without a cached window (e.g. Docker Desktop): invoke its tray icon
        let own_pid = unsafe { GetCurrentProcessId() };
        let key = path_key(&target_exe);
        if !key.is_empty() && is_exe_running(&key, own_pid) {
            let _ = invoke_tray_icon_for_app(&target_exe, &item.name, "");
            return;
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
            if path_key(&img) == target_key {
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
    let fname = target_key.rsplit('\\').next().unwrap_or("");
    // Never kill Windows Explorer shell process itself (only close its folder windows above)
    if fname.eq_ignore_ascii_case("explorer.exe") || target_key.is_empty() {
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
                .map(|p| path_key(&p) == target_key)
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
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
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
