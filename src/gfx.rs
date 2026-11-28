use crate::i18n;
use crate::models::{AppSettings, LocalUsageStats, ProviderUsage};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{BOOL, HWND};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    FontStyleBold, FontStyleRegular, GdipAddPathArc, GdipClosePathFigure,
    GdipCreateBitmapFromScan0, GdipCreateBitmapFromStream, GdipCreateFont,
    GdipCreateFontFamilyFromName, GdipCreateFromHDC, GdipCreateHICONFromBitmap, GdipCreatePath,
    GdipCreatePen1, GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
    GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDeleteStringFormat, GdipDisposeImage, GdipDrawImageRectI, GdipDrawLine, GdipDrawPath,
    GdipDrawString, GdipFillEllipse, GdipFillPath, GdipFillRectangle, GdipGetImageGraphicsContext,
    GdipGraphicsClear, GdipMeasureString, GdipSetInterpolationMode, GdipSetSmoothingMode,
    GdipSetStringFormatAlign, GdipSetStringFormatLineAlign, GdipSetTextRenderingHint,
    GdiplusShutdown, GdiplusStartup, GdiplusStartupInput, GpBitmap, GpBrush, GpFont,
    GpFontFamily, GpGraphics, GpImage, GpPath, GpPen, GpStringFormat,
    InterpolationModeHighQualityBicubic, RectF, SmoothingModeAntiAlias, StringAlignmentCenter,
    StringAlignmentFar, StringAlignmentNear, TextRenderingHintClearTypeGridFit, UnitPixel,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

const CF_UNICODETEXT: u32 = 13;

#[link(name = "shlwapi")]
extern "system" {
    fn SHCreateMemStream(pinit: *const u8, cbinit: u32) -> *mut c_void;
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

pub fn rgb(r: u8, g: u8, b: u8) -> u32 {
    argb(255, r, g, b)
}

pub fn colorref(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[derive(Clone, Copy)]
pub struct ThemeColors {
    pub bg: u32,
    pub bg_ref: u32,
    pub card: u32,
    pub surface: u32,
    pub surface_hover: u32,
    pub border: u32,
    pub border_ref: u32,
    pub text: u32,
    pub muted: u32,
    pub dim: u32,
    pub accent: u32,
    pub green: u32,
    pub amber: u32,
    pub red: u32,
    pub blue: u32,
    pub track: u32,
    pub bar_fill: u32,
}

impl ThemeColors {
    pub fn for_mode(mode: &str) -> Self {
        match mode {
            "oled" => Self {
                bg: rgb(9, 9, 11),
                bg_ref: colorref(9, 9, 11),
                card: rgb(15, 16, 20),
                surface: rgb(22, 24, 31),
                surface_hover: rgb(32, 35, 45),
                border: rgb(35, 38, 47),
                border_ref: colorref(38, 41, 52),
                text: rgb(245, 247, 250),
                muted: rgb(138, 146, 162),
                dim: rgb(90, 98, 112),
                accent: rgb(249, 115, 22),
                green: rgb(52, 211, 153),
                amber: rgb(251, 191, 36),
                red: rgb(248, 113, 113),
                blue: rgb(96, 165, 250),
                track: rgb(34, 37, 46),
                bar_fill: rgb(232, 236, 242),
            },
            "glass" => Self {
                bg: rgb(21, 23, 29),
                bg_ref: colorref(21, 23, 29),
                card: rgb(27, 30, 38),
                surface: rgb(35, 39, 50),
                surface_hover: rgb(46, 51, 65),
                border: rgb(48, 53, 68),
                border_ref: colorref(54, 60, 76),
                text: rgb(243, 245, 248),
                muted: rgb(146, 154, 169),
                dim: rgb(100, 109, 126),
                accent: rgb(249, 115, 22),
                green: rgb(52, 211, 153),
                amber: rgb(251, 191, 36),
                red: rgb(248, 113, 113),
                blue: rgb(96, 165, 250),
                track: rgb(44, 48, 60),
                bar_fill: rgb(232, 236, 242),
            },
            _ => Self {
                // charcoal (default)
                bg: rgb(19, 20, 24),
                bg_ref: colorref(19, 20, 24),
                card: rgb(24, 26, 32),
                surface: rgb(31, 34, 42),
                surface_hover: rgb(42, 46, 57),
                border: rgb(40, 44, 54),
                border_ref: colorref(44, 48, 60),
                text: rgb(241, 243, 245),
                muted: rgb(139, 147, 163),
                dim: rgb(93, 101, 117),
                accent: rgb(249, 115, 22),
                green: rgb(52, 211, 153),
                amber: rgb(251, 191, 36),
                red: rgb(248, 113, 113),
                blue: rgb(96, 165, 250),
                track: rgb(40, 44, 54),
                bar_fill: rgb(230, 234, 240),
            },
        }
    }
}

pub fn bar_color_for_remaining(rem_pct: f64, th: &ThemeColors) -> u32 {
    if rem_pct <= 10.0 {
        th.red
    } else if rem_pct <= 25.0 {
        th.amber
    } else {
        th.bar_fill
    }
}

pub fn status_color(code: &str, th: &ThemeColors) -> u32 {
    match code {
        "live" => th.green,
        "cache" | "ratelimit" | "manual" => th.amber,
        "expired" | "error" => th.red,
        _ => th.muted,
    }
}

struct GdiState {
    token: usize,
    icons: HashMap<&'static str, usize>,
    font_family: usize,
}

unsafe impl Send for GdiState {}
unsafe impl Sync for GdiState {}

static GDI: OnceLock<GdiState> = OnceLock::new();

pub fn init_gdiplus() {
    GDI.get_or_init(|| unsafe {
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        GdiplusStartup(&mut token, &input, ptr::null_mut());

        let mut icons = HashMap::new();
        let pairs: [(&'static str, &[u8]); 8] = [
            ("app", include_bytes!("../assets/icons/app.png")),
            ("claude", include_bytes!("../assets/icons/claude.png")),
            ("antigravity", include_bytes!("../assets/icons/antigravity.png")),
            ("codex", include_bytes!("../assets/icons/codex.png")),
            ("gemini", include_bytes!("../assets/icons/gemini.png")),
            ("copilot", include_bytes!("../assets/icons/copilot.png")),
            ("cursor", include_bytes!("../assets/icons/cursor.png")),
            ("openrouter", include_bytes!("../assets/icons/openrouter.png")),
        ];
        for (name, bytes) in pairs {
            if let Some(bmp) = load_png_from_bytes(bytes) {
                icons.insert(name, bmp as usize);
            }
        }

        let mut family: *mut GpFontFamily = ptr::null_mut();
        let fam_name = to_wide("Segoe UI");
        GdipCreateFontFamilyFromName(fam_name.as_ptr(), ptr::null_mut(), &mut family);

        GdiState {
            token,
            icons,
            font_family: family as usize,
        }
    });
}

pub fn shutdown_gdiplus() {
    if let Some(state) = GDI.get() {
        unsafe {
            for &img in state.icons.values() {
                if img != 0 {
                    GdipDisposeImage(img as *mut GpImage);
                }
            }
            if state.font_family != 0 {
                GdipDeleteFontFamily(state.font_family as *mut GpFontFamily);
            }
            GdiplusShutdown(state.token);
        }
    }
}

unsafe fn load_png_from_bytes(bytes: &[u8]) -> Option<*mut GpBitmap> {
    let stream = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
    if stream.is_null() {
        return None;
    }
    let mut bmp: *mut GpBitmap = ptr::null_mut();
    let status = GdipCreateBitmapFromStream(stream as _, &mut bmp);
    // Release IStream via COM vtable index 2 (Release)
    let vtbl = *(stream as *const *const extern "system" fn(*mut c_void) -> u32);
    let release = *vtbl.add(2);
    release(stream);

    if status == 0 && !bmp.is_null() {
        Some(bmp)
    } else {
        None
    }
}

pub fn icon_bitmap(name: &str) -> *mut GpImage {
    GDI.get()
        .and_then(|g| g.icons.get(name))
        .map(|&p| p as *mut GpImage)
        .unwrap_or(ptr::null_mut())
}

fn font_family() -> *mut GpFontFamily {
    GDI.get()
        .map(|g| g.font_family as *mut GpFontFamily)
        .unwrap_or(ptr::null_mut())
}

pub fn apply_win11_rounded_corners(hwnd: HWND, border_colorref: u32) {
    unsafe {
        let pref: u32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            &border_colorref as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[derive(Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Canvas {
    g: *mut GpGraphics,
}

impl Canvas {
    pub unsafe fn from_hdc(hdc: windows_sys::Win32::Graphics::Gdi::HDC) -> Option<Self> {
        let mut g: *mut GpGraphics = ptr::null_mut();
        if GdipCreateFromHDC(hdc, &mut g) != 0 || g.is_null() {
            return None;
        }
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        GdipSetTextRenderingHint(g, TextRenderingHintClearTypeGridFit);
        GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
        Some(Self { g })
    }

    pub fn clear(&self, color: u32) {
        unsafe {
            GdipGraphicsClear(self.g, color);
        }
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        unsafe {
            let mut brush: *mut GpBrush = ptr::null_mut();
            if GdipCreateSolidFill(color, &mut brush as *mut _ as *mut _) == 0 {
                GdipFillRectangle(self.g, brush, x, y, w, h);
                GdipDeleteBrush(brush);
            }
        }
    }

    unsafe fn rounded_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> *mut GpPath {
        let mut path: *mut GpPath = ptr::null_mut();
        GdipCreatePath(0, &mut path);
        let d = (r * 2.0).min(w).min(h).max(0.5);
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        path
    }

    pub fn fill_round_rect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let path = Self::rounded_path(x, y, w, h, r);
            let mut brush: *mut GpBrush = ptr::null_mut();
            if GdipCreateSolidFill(color, &mut brush as *mut _ as *mut _) == 0 {
                GdipFillPath(self.g, brush, path);
                GdipDeleteBrush(brush);
            }
            GdipDeletePath(path);
        }
    }

    pub fn stroke_round_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        color: u32,
        width: f32,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let path = Self::rounded_path(x, y, w, h, r);
            let mut pen: *mut GpPen = ptr::null_mut();
            if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 {
                GdipDrawPath(self.g, pen, path);
                GdipDeletePen(pen);
            }
            GdipDeletePath(path);
        }
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, color: u32, width: f32) {
        unsafe {
            let mut pen: *mut GpPen = ptr::null_mut();
            if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 {
                GdipDrawLine(self.g, pen, x1, y1, x2, y2);
                GdipDeletePen(pen);
            }
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, color: u32) {
        unsafe {
            let mut brush: *mut GpBrush = ptr::null_mut();
            if GdipCreateSolidFill(color, &mut brush as *mut _ as *mut _) == 0 {
                GdipFillEllipse(
                    self.g,
                    brush,
                    cx - radius,
                    cy - radius,
                    radius * 2.0,
                    radius * 2.0,
                );
                GdipDeleteBrush(brush);
            }
        }
    }

    pub fn draw_icon(&self, name: &str, x: i32, y: i32, size: i32) {
        let img = icon_bitmap(name);
        if !img.is_null() {
            unsafe {
                GdipDrawImageRectI(self.g, img, x, y, size, size);
            }
        }
    }

    pub fn draw_text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        bold: bool,
        color: u32,
        align: Align,
    ) {
        if text.is_empty() {
            return;
        }
        unsafe {
            let fam = font_family();
            if fam.is_null() {
                return;
            }
            let style = if bold { FontStyleBold } else { FontStyleRegular };
            let mut font: *mut GpFont = ptr::null_mut();
            if GdipCreateFont(fam, size, style, UnitPixel, &mut font) != 0 {
                return;
            }
            let mut fmt: *mut GpStringFormat = ptr::null_mut();
            GdipCreateStringFormat(0, 0, &mut fmt);
            let h_align = match align {
                Align::Left => StringAlignmentNear,
                Align::Center => StringAlignmentCenter,
                Align::Right => StringAlignmentFar,
            };
            GdipSetStringFormatAlign(fmt, h_align);
            GdipSetStringFormatLineAlign(fmt, StringAlignmentCenter);

            let mut brush: *mut GpBrush = ptr::null_mut();
            if GdipCreateSolidFill(color, &mut brush as *mut _ as *mut _) == 0 {
                let wide: Vec<u16> = text.encode_utf16().collect();
                let rect = RectF {
                    X: x,
                    Y: y,
                    Width: w,
                    Height: h,
                };
                GdipDrawString(
                    self.g,
                    wide.as_ptr(),
                    wide.len() as i32,
                    font,
                    &rect,
                    fmt,
                    brush,
                );
                GdipDeleteBrush(brush);
            }
            GdipDeleteStringFormat(fmt);
            GdipDeleteFont(font);
        }
    }

    pub fn measure_text_width(&self, text: &str, size: f32, bold: bool) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        unsafe {
            let fam = font_family();
            if fam.is_null() {
                return text.len() as f32 * size * 0.55;
            }
            let style = if bold { FontStyleBold } else { FontStyleRegular };
            let mut font: *mut GpFont = ptr::null_mut();
            if GdipCreateFont(fam, size, style, UnitPixel, &mut font) != 0 {
                return text.len() as f32 * size * 0.55;
            }
            let mut fmt: *mut GpStringFormat = ptr::null_mut();
            GdipCreateStringFormat(0, 0, &mut fmt);
            let wide: Vec<u16> = text.encode_utf16().collect();
            let layout = RectF {
                X: 0.0,
                Y: 0.0,
                Width: 1000.0,
                Height: 100.0,
            };
            let mut bounds = RectF {
                X: 0.0,
                Y: 0.0,
                Width: 0.0,
                Height: 0.0,
            };
            GdipMeasureString(
                self.g,
                wide.as_ptr(),
                wide.len() as i32,
                font,
                &layout,
                fmt,
                &mut bounds,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            GdipDeleteStringFormat(fmt);
            GdipDeleteFont(font);
            bounds.Width
        }
    }

    pub fn draw_progress_bar(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        fill_fraction: f32,
        fill_color: u32,
        track_color: u32,
        pace_fraction: Option<f32>,
    ) {
        let r = h / 2.0;
        self.fill_round_rect(x, y, w, h, r, track_color);
        let fw = (w * fill_fraction.clamp(0.0, 1.0)).max(if fill_fraction > 0.005 { h } else { 0.0 });
        if fw > 0.0 {
            self.fill_round_rect(x, y, fw, h, r, fill_color);
        }
        if let Some(pf) = pace_fraction {
            let px = x + w * pf.clamp(0.02, 0.98);
            self.draw_line(px, y - 2.0, px, y + h + 2.0, rgb(14, 16, 22), 3.0);
            self.draw_line(px, y - 1.5, px, y + h + 1.5, rgb(255, 255, 255), 1.4);
        }
    }

    pub fn draw_7day_chart(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        stats: &LocalUsageStats,
        th: &ThemeColors,
    ) {
        let count = stats.last_7_days.len();
        if count == 0 {
            return;
        }
        let max_val: f64 = stats
            .last_7_days
            .iter()
            .map(|d| {
                if stats.is_token_based {
                    d.tokens as f64
                } else {
                    d.events as f64
                }
            })
            .fold(1.0_f64, f64::max);

        let bar_area_h = h - 16.0;
        let slot_w = w / count as f32;
        let bar_w = (slot_w - 8.0).clamp(8.0, 22.0);

        for (i, day) in stats.last_7_days.iter().enumerate() {
            let val = if stats.is_token_based {
                day.tokens as f64
            } else {
                day.events as f64
            };
            let frac = (val / max_val) as f32;
            let bh = (bar_area_h * frac).max(if val > 0.0 { 4.0 } else { 2.0 });
            let bx = x + i as f32 * slot_w + (slot_w - bar_w) / 2.0;
            let by = y + bar_area_h - bh;
            let col = if i + 1 == count {
                th.accent
            } else if val > 0.0 {
                rgb(110, 118, 134)
            } else {
                th.track
            };
            self.fill_round_rect(bx, by, bar_w, bh, 2.5, col);
            let lbl = i18n::format_short_day(day.date_local);
            self.draw_text(
                lbl,
                x + i as f32 * slot_w,
                y + bar_area_h + 2.0,
                slot_w,
                14.0,
                9.5,
                i + 1 == count,
                if i + 1 == count { th.text } else { th.dim },
                Align::Center,
            );
        }
    }

    pub fn draw_toggle(&self, x: f32, y: f32, checked: bool, th: &ThemeColors) {
        let w = 36.0;
        let h = 20.0;
        let bg = if checked { th.accent } else { rgb(52, 56, 68) };
        self.fill_round_rect(x, y, w, h, 10.0, bg);
        let cx = if checked { x + w - 10.0 } else { x + 10.0 };
        self.fill_circle(cx, y + h / 2.0, 7.0, rgb(255, 255, 255));
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.g);
        }
    }
}

/// Generates a dynamic 32x32 Win32 HICON for the system tray based on live usage & icon mode.
pub fn create_tray_icon(results: &[ProviderUsage], settings: &AppSettings) -> HICON {
    unsafe {
        let size = 32i32;
        let mut bmp: *mut GpBitmap = ptr::null_mut();
        // PixelFormat32bppARGB = 0x0026200A
        if GdipCreateBitmapFromScan0(size, size, 0, 0x0026200A, ptr::null_mut(), &mut bmp) != 0
            || bmp.is_null()
        {
            return ptr::null_mut();
        }
        let mut g: *mut GpGraphics = ptr::null_mut();
        if GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut g) == 0 && !g.is_null() {
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetTextRenderingHint(g, TextRenderingHintClearTypeGridFit);
            let c = Canvas { g };
            c.clear(0);

            let th = ThemeColors::for_mode(&settings.theme_mode);
            let lowest_rem = results
                .iter()
                .filter_map(|p| p.most_critical_remaining())
                .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.min(v))));

            let claude_rem = results
                .iter()
                .find(|p| p.provider_id == "claude")
                .and_then(|p| p.most_critical_remaining());

            let active_rem = match settings.tray_icon_mode.as_str() {
                "claude" => claude_rem.or(lowest_rem),
                _ => lowest_rem,
            };

            let status_col = match active_rem {
                Some(r) if r <= 10.0 => th.red,
                Some(r) if r <= 25.0 => th.amber,
                Some(_) => th.green,
                None => th.muted,
            };

            // Obsidian squircle base
            c.fill_round_rect(1.0, 1.0, 30.0, 30.0, 7.0, rgb(20, 22, 28));
            c.stroke_round_rect(1.5, 1.5, 29.0, 29.0, 6.5, status_col, 1.6);

            match settings.tray_icon_mode.as_str() {
                "dual" => {
                    let bars: Vec<f64> = results
                        .iter()
                        .filter_map(|p| p.most_critical_remaining())
                        .take(2)
                        .collect();
                    let b0 = bars.first().copied().unwrap_or(100.0);
                    let b1 = bars.get(1).copied().unwrap_or(b0);
                    let h0 = ((b0 / 100.0) * 18.0).clamp(3.0, 18.0) as f32;
                    let h1 = ((b1 / 100.0) * 18.0).clamp(3.0, 18.0) as f32;
                    c.fill_round_rect(7.0, 7.0, 7.0, 18.0, 2.0, rgb(42, 46, 58));
                    c.fill_round_rect(
                        7.0,
                        25.0 - h0,
                        7.0,
                        h0,
                        2.0,
                        bar_color_for_remaining(b0, &th),
                    );
                    c.fill_round_rect(18.0, 7.0, 7.0, 18.0, 2.0, rgb(42, 46, 58));
                    c.fill_round_rect(
                        18.0,
                        25.0 - h1,
                        7.0,
                        h1,
                        2.0,
                        bar_color_for_remaining(b1, &th),
                    );
                }
                "dot" => {
                    c.draw_icon("app", 3, 3, 26);
                    c.fill_circle(25.0, 25.0, 5.5, rgb(18, 20, 26));
                    c.fill_circle(25.0, 25.0, 4.0, status_col);
                }
                _ => {
                    // lowest or claude: crisp percentage inside obsidian tile
                    let txt = match active_rem {
                        Some(r) => {
                            let val = if settings.show_used_instead_of_remaining {
                                (100.0 - r).round() as i32
                            } else {
                                r.round() as i32
                            };
                            if val >= 100 {
                                "99".to_string()
                            } else {
                                format!("{}", val.clamp(0, 99))
                            }
                        }
                        None => "--".to_string(),
                    };
                    c.draw_text(
                        &txt,
                        0.0,
                        1.0,
                        32.0,
                        30.0,
                        13.5,
                        true,
                        rgb(245, 247, 250),
                        Align::Center,
                    );
                }
            }
            // Canvas drop releases GpGraphics
        }

        let mut hicon: HICON = ptr::null_mut();
        GdipCreateHICONFromBitmap(bmp, &mut hicon);
        GdipDisposeImage(bmp as *mut GpImage);
        hicon
    }
}

pub fn copy_to_clipboard(text: &str) {
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return;
        }
        EmptyClipboard();
        let wide = to_wide(text);
        let bytes = wide.len() * 2;
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !hmem.is_null() {
            let dst = GlobalLock(hmem) as *mut u16;
            if !dst.is_null() {
                ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                GlobalUnlock(hmem);
                SetClipboardData(CF_UNICODETEXT, hmem);
            }
        }
        CloseClipboard();
    }
}

pub fn read_clipboard() -> String {
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return String::new();
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        let mut out = String::new();
        if !h.is_null() {
            let ptr = GlobalLock(h) as *const u16;
            if !ptr.is_null() {
                let mut len = 0;
                while *ptr.add(len) != 0 && len < 8192 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                out = String::from_utf16_lossy(slice);
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        out
    }
}

pub fn is_valid_hwnd(hwnd: HWND) -> bool {
    !hwnd.is_null() && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd) != 0 }
}

pub fn bool_to_win(b: bool) -> BOOL {
    if b { 1 } else { 0 }
}
