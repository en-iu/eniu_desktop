use crate::shell::{to_wide, IconBitmap};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, LoadImageW,
    SetForegroundWindow, TrackPopupMenuEx, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, WM_APP,
};

pub const WM_TRAY_ICON: u32 = WM_APP + 0x201;
const TRAY_ID: u32 = 1;

pub const TRAY_CMD_SETTINGS: u32 = 4001;
pub const TRAY_CMD_SUMMON_DOCK: u32 = 4002;
pub const TRAY_CMD_OPEN_GRID: u32 = 4003;
pub const TRAY_CMD_TOGGLE_TASKBAR: u32 = 4004;
pub const TRAY_CMD_TOGGLE_VIDEO_PAUSE: u32 = 4008;
pub const TRAY_CMD_EXIT: u32 = 4005;

const ENIU_LOGO_PNG: &[u8] = include_bytes!("../assets/eniu_64.png");

/// Loads the embedded HuTao app icon (`ID = 1`) from eniu.exe's PE resources at the requested pixel size.
pub fn load_app_hicon(size_px: i32) -> HICON {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else {
            return HICON::default();
        };
        let handle = LoadImageW(
            hinst,
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            size_px,
            size_px,
            LR_DEFAULTCOLOR,
        );
        match handle {
            Ok(h) => HICON(h.0),
            Err(_) => HICON::default(),
        }
    }
}

/// Decodes the embedded 64x64 HuTao PNG into a premultiplied BGRA bitmap for Direct2D UI drawing.
pub fn load_app_logo_bitmap() -> Option<IconBitmap> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(ENIU_LOGO_PNG).ok()?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut w = 0u32;
        let mut h = 0u32;
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let src: IWICBitmapSource = frame.cast().ok()?;
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(
            &src,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut pixels).ok()?;
        Some(IconBitmap {
            width: w,
            height: h,
            pixels,
        })
    }
}

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        let icon = load_app_hicon(32);
        let mut tray = Self {
            hwnd,
            icon,
            added: false,
        };
        tray.add();
        tray
    }

    pub fn add(&mut self) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip = to_wide("eniu");
        let n = tip.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        unsafe {
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn remove(&mut self) {
        if !self.added {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.added = false;
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
        unsafe {
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

pub fn show_tray_menu(
    hwnd: HWND,
    taskbar_hidden: bool,
    dock_hotkey: &str,
    taskbar_hotkey: &str,
    video_active: bool,
    video_paused: bool,
) -> u32 {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
        let Ok(menu) = CreatePopupMenu() else {
            return 0;
        };
        let l_settings = to_wide("打开 eniu 设置...");
        let l_dock = to_wide(&format!("呼出 / 收起 Dock  ({})", dock_hotkey));
        let l_grid = to_wide("打开文件格");
        let l_wp_pause = to_wide(if video_paused {
            "继续播放动态壁纸"
        } else {
            "暂停动态壁纸"
        });
        let l_tb = to_wide(&format!("完全隐藏任务栏  ({})", taskbar_hotkey));
        let l_exit = to_wide("退出 eniu");

        let _ = AppendMenuW(
            menu,
            MF_STRING,
            TRAY_CMD_SETTINGS as usize,
            PCWSTR(l_settings.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            TRAY_CMD_SUMMON_DOCK as usize,
            PCWSTR(l_dock.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            TRAY_CMD_OPEN_GRID as usize,
            PCWSTR(l_grid.as_ptr()),
        );
        if video_active {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                TRAY_CMD_TOGGLE_VIDEO_PAUSE as usize,
                PCWSTR(l_wp_pause.as_ptr()),
            );
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING | if taskbar_hidden { MF_CHECKED } else { MF_UNCHECKED },
            TRAY_CMD_TOGGLE_TASKBAR as usize,
            PCWSTR(l_tb.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            TRAY_CMD_EXIT as usize,
            PCWSTR(l_exit.as_ptr()),
        );

        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            menu,
            (TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        cmd.0 as u32
    }
}
