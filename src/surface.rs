use crate::config::DockMaterial;
use crate::shell::{to_wide, IconBitmap};
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1RenderTarget, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
    WICBitmapCacheOnDemand, WICBitmapLockRead, WICRect,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

pub struct GraphicsEngine {
    pub d2d: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub wic: IWICImagingFactory,
}

impl GraphicsEngine {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            Ok(Self { d2d, dwrite, wic })
        }
    }

    pub fn text_format(
        &self,
        size_dip: f32,
        bold: bool,
        center: bool,
        wrap: bool,
    ) -> windows::core::Result<IDWriteTextFormat> {
        let family = to_wide("Microsoft YaHei UI");
        let locale = to_wide("zh-CN");
        unsafe {
            let fmt = self.dwrite.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                if bold {
                    DWRITE_FONT_WEIGHT_SEMI_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                },
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size_dip,
                PCWSTR(locale.as_ptr()),
            )?;
            let _ = fmt.SetTextAlignment(if center {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            });
            let _ = fmt.SetParagraphAlignment(if wrap {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            });
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            let ellipsis = self.dwrite.CreateEllipsisTrimmingSign(&fmt).ok();
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trimming, ellipsis.as_ref());
            Ok(fmt)
        }
    }

    pub fn text_format_medium(&self, size_dip: f32, center: bool) -> windows::core::Result<IDWriteTextFormat> {
        let family = to_wide("Microsoft YaHei UI");
        let locale = to_wide("zh-CN");
        unsafe {
            let fmt = self.dwrite.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size_dip,
                PCWSTR(locale.as_ptr()),
            )?;
            let _ = fmt.SetTextAlignment(if center {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            });
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let ellipsis = self.dwrite.CreateEllipsisTrimmingSign(&fmt).ok();
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trimming, ellipsis.as_ref());
            Ok(fmt)
        }
    }
}

/// Reusable offscreen WIC + Direct2D + GDI DIBSection surface for zero-flicker
/// per-pixel alpha Win32 layered windows (`UpdateLayeredWindow`).
pub struct LayeredSurface {
    width: u32,
    height: u32,
    dpi: f32,
    wic_bitmap: Option<IWICBitmap>,
    render_target: Option<ID2D1RenderTarget>,
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    dib_bits: *mut u8,
}

impl LayeredSurface {
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            dpi: 96.0,
            wic_bitmap: None,
            render_target: None,
            hdc: HDC::default(),
            hbmp: HBITMAP::default(),
            old_obj: HGDIOBJ::default(),
            dib_bits: std::ptr::null_mut(),
        }
    }

    pub fn release(&mut self) {
        self.render_target = None;
        self.wic_bitmap = None;
        unsafe {
            if !self.hdc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    SelectObject(self.hdc, self.old_obj);
                    self.old_obj = HGDIOBJ::default();
                }
                let _ = DeleteDC(self.hdc);
                self.hdc = HDC::default();
            }
            if !self.hbmp.is_invalid() {
                let _ = DeleteObject(self.hbmp);
                self.hbmp = HBITMAP::default();
            }
        }
        self.dib_bits = std::ptr::null_mut();
        self.width = 0;
        self.height = 0;
    }

    pub fn ensure_size(
        &mut self,
        gfx: &GraphicsEngine,
        width: u32,
        height: u32,
        dpi: f32,
    ) -> windows::core::Result<&ID2D1RenderTarget> {
        let width = width.max(1);
        let height = height.max(1);
        let dpi = dpi.max(72.0);
        if self.width == width
            && self.height == height
            && (self.dpi - dpi).abs() < 0.1
            && self.render_target.is_some()
        {
            return Ok(self.render_target.as_ref().unwrap());
        }
        self.release();

        unsafe {
            let wic_bmp = gfx.wic.CreateBitmap(
                width,
                height,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnDemand,
            )?;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let rt = gfx.d2d.CreateWicBitmapRenderTarget(&wic_bmp, &props)?;

            let hdc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old_obj = SelectObject(hdc, hbmp);

            self.width = width;
            self.height = height;
            self.dpi = dpi;
            self.wic_bitmap = Some(wic_bmp);
            self.render_target = Some(rt);
            self.hdc = hdc;
            self.hbmp = hbmp;
            self.old_obj = old_obj;
            self.dib_bits = bits as *mut u8;
            Ok(self.render_target.as_ref().unwrap())
        }
    }

    pub fn present(&self, hwnd: HWND, screen_pos: POINT) -> bool {
        let (Some(wic_bmp), false) = (&self.wic_bitmap, self.dib_bits.is_null()) else {
            return false;
        };
        unsafe {
            let rect = WICRect {
                X: 0,
                Y: 0,
                Width: self.width as i32,
                Height: self.height as i32,
            };
            let Ok(lock) = wic_bmp.Lock(&rect, WICBitmapLockRead.0 as u32) else {
                return false;
            };
            let stride = lock.GetStride().unwrap_or(self.width * 4);
            let mut buf_size = 0u32;
            let mut src_ptr: *mut u8 = std::ptr::null_mut();
            if lock.GetDataPointer(&mut buf_size, &mut src_ptr).is_ok() && !src_ptr.is_null() {
                let row_bytes = (self.width as usize) * 4;
                let src_stride = stride as usize;
                for y in 0..(self.height as usize) {
                    std::ptr::copy_nonoverlapping(
                        src_ptr.add(y * src_stride),
                        self.dib_bits.add(y * row_bytes),
                        row_bytes,
                    );
                }
            }
            drop(lock);

            let size = SIZE {
                cx: self.width as i32,
                cy: self.height as i32,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&screen_pos),
                Some(&size),
                self.hdc,
                Some(&src_pt),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .is_ok()
        }
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        self.release();
    }
}

#[inline]
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub fn fill_rounded_rect(
    rt: &ID2D1RenderTarget,
    rect: D2D_RECT_F,
    radius: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: radius,
                radiusY: radius,
            };
            rt.FillRoundedRectangle(&rr, &brush);
        }
    }
}

pub fn stroke_rounded_rect(
    rt: &ID2D1RenderTarget,
    rect: D2D_RECT_F,
    radius: f32,
    color: D2D1_COLOR_F,
    width: f32,
) {
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: radius,
                radiusY: radius,
            };
            rt.DrawRoundedRectangle(&rr, &brush, width, None);
        }
    }
}

pub fn fill_ellipse(
    rt: &ID2D1RenderTarget,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            let el = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            };
            rt.FillEllipse(&el, &brush);
        }
    }
}

/// Draws a sleek Lume-inspired glass capsule/panel background with soft shadow,
/// frosted translucent body, inner top sheen, and crisp glass rim border.
pub fn draw_glass_panel(
    rt: &ID2D1RenderTarget,
    rect: D2D_RECT_F,
    radius: f32,
    material: DockMaterial,
) {
    if material == DockMaterial::Transparent {
        // Nearly invisible hit-testable tint (alpha 1/255) so mouse hover still works smoothly
        fill_rounded_rect(rt, rect, radius, rgba(255, 255, 255, 0.008));
        return;
    }

    // Soft outer ambient shadow (2 subtle layers)
    let shadow1 = D2D_RECT_F {
        left: rect.left - 1.5,
        top: rect.top + 2.0,
        right: rect.right + 1.5,
        bottom: rect.bottom + 4.5,
    };
    fill_rounded_rect(rt, shadow1, radius + 2.0, rgba(0, 0, 0, 0.22));
    let shadow2 = D2D_RECT_F {
        left: rect.left - 0.5,
        top: rect.top + 1.0,
        right: rect.right + 0.5,
        bottom: rect.bottom + 2.0,
    };
    fill_rounded_rect(rt, shadow2, radius + 1.0, rgba(0, 0, 0, 0.16));

    // Main glass body
    let (body_col, border_col, inner_col) = match material {
        DockMaterial::Frosted => (
            rgba(26, 30, 38, 0.62),
            rgba(255, 255, 255, 0.30),
            rgba(255, 255, 255, 0.09),
        ),
        DockMaterial::Acrylic => (
            rgba(18, 22, 30, 0.78),
            rgba(255, 255, 255, 0.22),
            rgba(255, 255, 255, 0.06),
        ),
        DockMaterial::Transparent => unreachable!(),
    };

    fill_rounded_rect(rt, rect, radius, body_col);

    // Subtle specular sheen inside the top edge
    let inner = D2D_RECT_F {
        left: rect.left + 1.0,
        top: rect.top + 1.0,
        right: rect.right - 1.0,
        bottom: rect.bottom - 1.0,
    };
    stroke_rounded_rect(rt, inner, (radius - 1.0).max(0.0), inner_col, 1.5);

    // Crisp outer glass edge
    let border = D2D_RECT_F {
        left: rect.left + 0.5,
        top: rect.top + 0.5,
        right: rect.right - 0.5,
        bottom: rect.bottom - 0.5,
    };
    stroke_rounded_rect(rt, border, radius, border_col, 1.0);
}

pub fn draw_icon_bitmap(rt: &ID2D1RenderTarget, bmp: &IconBitmap, dest: D2D_RECT_F, opacity: f32) {
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
            width: bmp.width,
            height: bmp.height,
        };
        if let Ok(d2d_bmp) = rt.CreateBitmap(
            size,
            Some(bmp.pixels.as_ptr().cast::<c_void>()),
            bmp.width * 4,
            &props,
        ) {
            rt.DrawBitmap(
                &d2d_bmp,
                Some(&dest),
                opacity,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
            let _: ID2D1Bitmap = d2d_bmp;
        }
    }
}

/// Draws the right-end "文件格" (File Grid) vector icon on the Dock:
/// a sleek rounded frosted tile with a 2x2 glowing folder/grid glyph.
pub fn draw_file_grid_glyph(rt: &ID2D1RenderTarget, rect: D2D_RECT_F, active: bool) {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    let radius = w * 0.24;

    // Rounded glass badge tile
    fill_rounded_rect(
        rt,
        rect,
        radius,
        if active {
            rgba(92, 180, 255, 0.38)
        } else {
            rgba(255, 255, 255, 0.16)
        },
    );
    stroke_rounded_rect(
        rt,
        D2D_RECT_F {
            left: rect.left + 0.5,
            top: rect.top + 0.5,
            right: rect.right - 0.5,
            bottom: rect.bottom - 0.5,
        },
        radius,
        if active {
            rgba(160, 220, 255, 0.65)
        } else {
            rgba(255, 255, 255, 0.34)
        },
        1.0,
    );

    // Crisp 2x2 grid inside
    let pad = w * 0.22;
    let gap = w * 0.08;
    let cell = (w - pad * 2.0 - gap) / 2.0;
    let cell_r = cell * 0.28;
    let colors = [
        rgba(120, 206, 255, 0.96),
        rgba(255, 255, 255, 0.92),
        rgba(255, 255, 255, 0.92),
        rgba(165, 224, 255, 0.94),
    ];
    for row in 0..2 {
        for col in 0..2 {
            let x = rect.left + pad + col as f32 * (cell + gap);
            let y = rect.top + pad + row as f32 * (cell + gap);
            fill_rounded_rect(
                rt,
                D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + cell,
                    bottom: y + cell,
                },
                cell_r,
                colors[row * 2 + col],
            );
        }
    }
    let _ = h;
}

pub fn draw_text(
    rt: &ID2D1RenderTarget,
    text: &str,
    fmt: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    if text.is_empty() {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            rt.DrawText(
                &wide,
                fmt,
                &rect,
                &brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

pub fn measure_text_width(gfx: &GraphicsEngine, text: &str, fmt: &IDWriteTextFormat) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let Ok(layout): windows::core::Result<IDWriteTextLayout> =
            gfx.dwrite.CreateTextLayout(&wide, fmt, 2000.0, 64.0)
        else {
            return (text.len() as f32) * 8.0;
        };
        let mut metrics = Default::default();
        if layout.GetMetrics(&mut metrics).is_ok() {
            metrics.widthIncludingTrailingWhitespace
        } else {
            (text.len() as f32) * 8.0
        }
    }
}
