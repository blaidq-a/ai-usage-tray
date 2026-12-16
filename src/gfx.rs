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
    CompositingQualityHighQuality, FillModeAlternate, FontStyleBold, FontStyleRegular,
    GdipAddPathArc, GdipClosePathFigure, GdipCreateBitmapFromScan0, GdipCreateBitmapFromStream,
    GdipCreateFont, GdipCreateFontFamilyFromName, GdipCreateFromHDC, GdipCreateHICONFromBitmap,
    GdipCreatePath, GdipCreatePen1, GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush,
    GdipDeleteFont, GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDeleteStringFormat, GdipDisposeImage, GdipDrawArc, GdipDrawEllipse, GdipDrawImageRect,
    GdipDrawLine, GdipDrawLines, GdipDrawPath, GdipDrawString, GdipFillEllipse, GdipFillPath,
    GdipFillPolygon, GdipFillRectangle, GdipGetImageGraphicsContext, GdipGraphicsClear,
    GdipMeasureString, GdipScaleWorldTransform, GdipSetCompositingQuality,
    GdipSetInterpolationMode, GdipSetPenEndCap, GdipSetPenLineJoin, GdipSetPenStartCap,
    GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdipSetStringFormatAlign,
    GdipSetStringFormatLineAlign, GdipSetTextRenderingHint, GdiplusShutdown, GdiplusStartup,
    GdiplusStartupInput, GpBitmap, GpBrush, GpFont, GpFontFamily, GpGraphics, GpImage, GpPath,
    GpPen, GpStringFormat, InterpolationModeHighQualityBicubic, LineCapRound, LineJoinRound,
    MatrixOrderPrepend, PixelOffsetModeHighQuality, PointF, RectF, SmoothingModeHighQuality,
    StringAlignmentCenter, StringAlignmentFar, StringAlignmentNear,
    TextRenderingHintClearTypeGridFit, UnitPixel,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

const CF_UNICODETEXT: u32 = 13;

#[link(name = "shlwapi")]
extern "system" {
    fn SHCreateMemStream(pinit: *const u8, cbinit: u32) -> *mut c_void;
}

#[link(name = "user32")]
extern "system" {
    fn GetDpiForWindow(hwnd: HWND) -> u32;
}

pub fn dpi_scale(hwnd: HWND) -> f32 {
    if hwnd.is_null() {
        return 1.0;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32 / 96.0).clamp(1.0, 3.0)
    }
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

pub fn with_alpha(col: u32, a: u8) -> u32 {
    (col & 0x00FF_FFFF) | ((a as u32) << 24)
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
    pub border_subtle: u32,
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
                bg: rgb(10, 10, 13),
                bg_ref: colorref(10, 10, 13),
                card: rgb(16, 17, 22),
                surface: rgb(24, 26, 33),
                surface_hover: rgb(35, 38, 48),
                border: rgb(38, 41, 52),
                border_subtle: rgb(28, 30, 38),
                border_ref: colorref(42, 46, 58),
                text: rgb(245, 247, 250),
                muted: rgb(146, 154, 170),
                dim: rgb(96, 104, 120),
                accent: rgb(249, 115, 22),
                green: rgb(52, 211, 153),
                amber: rgb(251, 191, 36),
                red: rgb(248, 113, 113),
                blue: rgb(96, 165, 250),
                track: rgb(32, 35, 44),
                bar_fill: rgb(236, 240, 246),
            },
            "glass" => Self {
                bg: rgb(22, 24, 31),
                bg_ref: colorref(22, 24, 31),
                card: rgb(28, 31, 40),
                surface: rgb(37, 41, 53),
                surface_hover: rgb(49, 54, 69),
                border: rgb(52, 58, 74),
                border_subtle: rgb(40, 45, 58),
                border_ref: colorref(58, 64, 82),
                text: rgb(244, 246, 250),
                muted: rgb(152, 160, 176),
                dim: rgb(106, 115, 132),
                accent: rgb(249, 115, 22),
                green: rgb(52, 211, 153),
                amber: rgb(251, 191, 36),
                red: rgb(248, 113, 113),
                blue: rgb(96, 165, 250),
                track: rgb(44, 49, 62),
                bar_fill: rgb(236, 240, 246),
            },
            _ => Self {
                // charcoal (AgentMeter default)
                bg: rgb(18, 19, 24),
                bg_ref: colorref(18, 19, 24),
                card: rgb(24, 26, 33),
                surface: rgb(32, 35, 44),
                surface_hover: rgb(44, 48, 60),
                border: rgb(44, 48, 60),
                border_subtle: rgb(33, 36, 45),
                border_ref: colorref(48, 52, 66),
                text: rgb(242, 244, 248),
                muted: rgb(146, 154, 170),
                dim: rgb(98, 106, 122),
                accent: rgb(249, 115, 22),
                green: rgb(52, 211, 153),
                amber: rgb(251, 191, 36),
                red: rgb(248, 113, 113),
                blue: rgb(96, 165, 250),
                track: rgb(38, 42, 52),
                bar_fill: rgb(234, 238, 244),
            },
        }
    }
}

/// Low remaining is red/amber; a bucket burning faster than its window turns amber early.
pub fn bar_color_for_remaining(rem_pct: f64, ahead_of_pace: bool, th: &ThemeColors) -> u32 {
    if rem_pct <= 10.0 {
        th.red
    } else if rem_pct <= 25.0 || ahead_of_pace {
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
        // Prefer Segoe UI Variable Text on Windows 11, fallback to Segoe UI
        let fam_var = to_wide("Segoe UI Variable Text");
        if GdipCreateFontFamilyFromName(fam_var.as_ptr(), ptr::null_mut(), &mut family) != 0
            || family.is_null()
        {
            let fam_std = to_wide("Segoe UI");
            GdipCreateFontFamilyFromName(fam_std.as_ptr(), ptr::null_mut(), &mut family);
        }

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
        GdipSetSmoothingMode(g, SmoothingModeHighQuality);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
        GdipSetCompositingQuality(g, CompositingQualityHighQuality);
        GdipSetTextRenderingHint(g, TextRenderingHintClearTypeGridFit);
        GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
        Some(Self { g })
    }

    pub fn set_scale(&self, scale: f32) {
        if (scale - 1.0).abs() > 0.01 {
            unsafe {
                GdipScaleWorldTransform(self.g, scale, scale, MatrixOrderPrepend);
            }
        }
    }

    pub fn clear(&self, color: u32) {
        unsafe {
            GdipGraphicsClear(self.g, color);
        }
    }

    unsafe fn make_round_pen(color: u32, width: f32) -> *mut GpPen {
        let mut pen: *mut GpPen = ptr::null_mut();
        if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 && !pen.is_null() {
            GdipSetPenStartCap(pen, LineCapRound);
            GdipSetPenEndCap(pen, LineCapRound);
            GdipSetPenLineJoin(pen, LineJoinRound);
            pen
        } else {
            ptr::null_mut()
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
            let pen = Self::make_round_pen(color, width);
            if !pen.is_null() {
                GdipDrawPath(self.g, pen, path);
                GdipDeletePen(pen);
            }
            GdipDeletePath(path);
        }
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, color: u32, width: f32) {
        unsafe {
            let pen = Self::make_round_pen(color, width);
            if !pen.is_null() {
                GdipDrawLine(self.g, pen, x1, y1, x2, y2);
                GdipDeletePen(pen);
            }
        }
    }

    pub fn draw_polyline(&self, pts: &[(f32, f32)], color: u32, width: f32) {
        if pts.len() < 2 {
            return;
        }
        unsafe {
            let pen = Self::make_round_pen(color, width);
            if !pen.is_null() {
                let gpts: Vec<PointF> = pts.iter().map(|&(x, y)| PointF { X: x, Y: y }).collect();
                GdipDrawLines(self.g, pen, gpts.as_ptr(), gpts.len() as i32);
                GdipDeletePen(pen);
            }
        }
    }

    pub fn fill_polygon(&self, pts: &[(f32, f32)], color: u32) {
        if pts.len() < 3 {
            return;
        }
        unsafe {
            let mut brush: *mut GpBrush = ptr::null_mut();
            if GdipCreateSolidFill(color, &mut brush as *mut _ as *mut _) == 0 {
                let gpts: Vec<PointF> = pts.iter().map(|&(x, y)| PointF { X: x, Y: y }).collect();
                GdipFillPolygon(self.g, brush, gpts.as_ptr(), gpts.len() as i32, FillModeAlternate);
                GdipDeleteBrush(brush);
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

    pub fn stroke_circle(&self, cx: f32, cy: f32, radius: f32, color: u32, width: f32) {
        unsafe {
            let pen = Self::make_round_pen(color, width);
            if !pen.is_null() {
                GdipDrawEllipse(
                    self.g,
                    pen,
                    cx - radius,
                    cy - radius,
                    radius * 2.0,
                    radius * 2.0,
                );
                GdipDeletePen(pen);
            }
        }
    }

    pub fn draw_arc(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        start_deg: f32,
        sweep_deg: f32,
        color: u32,
        width: f32,
    ) {
        unsafe {
            let pen = Self::make_round_pen(color, width);
            if !pen.is_null() {
                GdipDrawArc(
                    self.g,
                    pen,
                    cx - radius,
                    cy - radius,
                    radius * 2.0,
                    radius * 2.0,
                    start_deg,
                    sweep_deg,
                );
                GdipDeletePen(pen);
            }
        }
    }

    pub fn draw_icon(&self, name: &str, x: f32, y: f32, size: f32) {
        let img = icon_bitmap(name);
        if !img.is_null() {
            unsafe {
                GdipDrawImageRect(self.g, img, x, y, size, size);
            }
        }
    }

    // ==================== CRISP VECTOR UI ICONS ====================

    /// Circular refresh arrow (Lucide-style, 13px visual size)
    pub fn draw_icon_refresh(&self, cx: f32, cy: f32, color: u32) {
        let r = 5.2;
        self.draw_arc(cx, cy, r, -55.0, 295.0, color, 1.45);
        // Arrowhead at top-right of arc
        self.draw_polyline(
            &[
                (cx + 2.4, cy - 5.9),
                (cx + 5.6, cy - 5.2),
                (cx + 4.9, cy - 2.0),
            ],
            color,
            1.45,
        );
    }

    /// Crisp thumbtack / pin vector (angled 45°, filled head when pinned)
    pub fn draw_icon_pin(&self, cx: f32, cy: f32, pinned: bool, color: u32) {
        if pinned {
            // Solid tilted pin silhouette
            self.fill_polygon(
                &[
                    (cx + 0.5, cy - 5.8),
                    (cx + 5.8, cy - 0.5),
                    (cx + 4.2, cy + 1.0),
                    (cx + 2.8, cy + 0.3),
                    (cx + 0.2, cy + 2.9),
                    (cx + 0.9, cy + 4.2),
                    (cx - 0.4, cy + 5.2),
                    (cx - 5.2, cy + 0.4),
                    (cx - 4.2, cy - 0.9),
                    (cx - 2.9, cy - 0.2),
                    (cx - 0.3, cy - 2.8),
                    (cx - 1.0, cy - 4.2),
                ],
                color,
            );
            self.draw_line(cx - 2.4, cy + 2.4, cx - 5.5, cy + 5.5, color, 1.55);
        } else {
            // Clean minimal outline pin (vertical thumbtack, super legible at 14px)
            self.draw_line(cx - 3.2, cy - 5.2, cx + 3.2, cy - 5.2, color, 1.45);
            self.draw_polyline(
                &[
                    (cx - 2.2, cy - 5.2),
                    (cx - 2.2, cy - 1.0),
                    (cx - 4.4, cy + 1.4),
                    (cx + 4.4, cy + 1.4),
                    (cx + 2.2, cy - 1.0),
                    (cx + 2.2, cy - 5.2),
                ],
                color,
                1.35,
            );
            self.draw_line(cx, cy + 1.4, cx, cy + 5.6, color, 1.45);
        }
    }

    /// Compact / Detailed view icon (3 crisp rounded bars)
    pub fn draw_icon_compact(&self, cx: f32, cy: f32, compact: bool, color: u32) {
        if compact {
            // 3 dense thin lines
            for dy in [-3.8_f32, 0.0, 3.8] {
                self.draw_line(cx - 5.2, cy + dy, cx + 5.2, cy + dy, color, 1.45);
            }
        } else {
            // 2 spaced card-like bars (detailed view)
            self.stroke_round_rect(cx - 5.4, cy - 4.8, 10.8, 3.6, 1.2, color, 1.3);
            self.stroke_round_rect(cx - 5.4, cy + 1.2, 10.8, 3.6, 1.2, color, 1.3);
        }
    }

    /// Crisp minimal settings sliders icon (2 horizontal rails with knobs — razor sharp at 14px!)
    pub fn draw_icon_settings(&self, cx: f32, cy: f32, color: u32) {
        // Top rail with right knob
        self.draw_line(cx - 5.6, cy - 3.0, cx + 0.2, cy - 3.0, color, 1.4);
        self.draw_line(cx + 4.2, cy - 3.0, cx + 5.6, cy - 3.0, color, 1.4);
        self.stroke_circle(cx + 2.2, cy - 3.0, 2.0, color, 1.35);

        // Bottom rail with left knob
        self.draw_line(cx - 5.6, cy + 3.0, cx - 4.2, cy + 3.0, color, 1.4);
        self.draw_line(cx - 0.2, cy + 3.0, cx + 5.6, cy + 3.0, color, 1.4);
        self.stroke_circle(cx - 2.2, cy + 3.0, 2.0, color, 1.35);
    }

    /// Crisp chevron (down or up)
    pub fn draw_icon_chevron(&self, cx: f32, cy: f32, up: bool, color: u32) {
        if up {
            self.draw_polyline(
                &[(cx - 3.4, cy + 1.6), (cx, cy - 1.8), (cx + 3.4, cy + 1.6)],
                color,
                1.45,
            );
        } else {
            self.draw_polyline(
                &[(cx - 3.4, cy - 1.6), (cx, cy + 1.8), (cx + 3.4, cy - 1.6)],
                color,
                1.45,
            );
        }
    }

    /// Crisp small warning triangle with dot/line
    pub fn draw_icon_warning(&self, cx: f32, cy: f32, color: u32) {
        self.draw_polyline(
            &[
                (cx, cy - 4.4),
                (cx + 4.8, cy + 3.8),
                (cx - 4.8, cy + 3.8),
                (cx, cy - 4.4),
            ],
            color,
            1.25,
        );
        self.draw_line(cx, cy - 1.4, cx, cy + 0.8, color, 1.25);
        self.fill_circle(cx, cy + 2.4, 0.75, color);
    }

    /// Crisp close X vector
    pub fn draw_icon_close(&self, cx: f32, cy: f32, color: u32) {
        self.draw_line(cx - 4.2, cy - 4.2, cx + 4.2, cy + 4.2, color, 1.55);
        self.draw_line(cx + 4.2, cy - 4.2, cx - 4.2, cy + 4.2, color, 1.55);
    }

    /// Crisp up/down arrow for reorder buttons
    pub fn draw_icon_arrow(&self, cx: f32, cy: f32, up: bool, color: u32) {
        self.draw_line(cx, cy - 4.2, cx, cy + 4.2, color, 1.35);
        if up {
            self.draw_polyline(
                &[(cx - 3.0, cy - 1.2), (cx, cy - 4.2), (cx + 3.0, cy - 1.2)],
                color,
                1.35,
            );
        } else {
            self.draw_polyline(
                &[(cx - 3.0, cy + 1.2), (cx, cy + 4.2), (cx + 3.0, cy + 1.2)],
                color,
                1.35,
            );
        }
    }

    /// Crisp copy icon (two overlapping rounded squares)
    pub fn draw_icon_copy(&self, cx: f32, cy: f32, color: u32) {
        self.stroke_round_rect(cx - 1.5, cy - 4.5, 6.2, 7.0, 1.2, color, 1.2);
        self.draw_polyline(
            &[
                (cx - 1.5, cy + 2.5),
                (cx - 4.5, cy + 2.5),
                (cx - 4.5, cy - 2.0),
                (cx - 1.5, cy - 2.0),
            ],
            color,
            1.2,
        );
    }

    /// Crisp checkmark vector
    pub fn draw_icon_check(&self, cx: f32, cy: f32, color: u32) {
        self.draw_polyline(
            &[
                (cx - 4.2, cy + 0.2),
                (cx - 1.2, cy + 3.2),
                (cx + 4.6, cy - 3.2),
            ],
            color,
            1.55,
        );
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
        let fw = (w * fill_fraction.clamp(0.0, 1.0))
            .max(if fill_fraction > 0.005 { h } else { 0.0 });
        if fw > 0.0 {
            self.fill_round_rect(x, y, fw, h, r, fill_color);
        }
        if let Some(pf) = pace_fraction {
            let px = x + w * pf.clamp(0.03, 0.97);
            self.draw_line(px, y - 2.0, px, y + h + 2.0, argb(230, 14, 16, 22), 3.4);
            self.draw_line(px, y - 1.5, px, y + h + 1.5, argb(235, 255, 255, 255), 1.4);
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
        let bar_w = (slot_w - 10.0).clamp(8.0, 22.0);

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
                rgb(104, 114, 132)
            } else {
                th.track
            };
            self.fill_round_rect(bx, by, bar_w, bh, 3.0, col);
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

    pub fn draw_sparkline(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        pts: &[(f32, f32)],
        color: u32,
        th: &ThemeColors,
    ) {
        if pts.len() < 2 || w <= 2.0 || h <= 2.0 {
            return;
        }
        let pad_x = 2.5_f32;
        let pad_top = 3.0_f32;
        let pad_bot = 2.5_f32;
        let px0 = x + pad_x;
        let pw = (w - pad_x * 2.0).max(1.0);
        let py_top = y + pad_top;
        let py_bot = y + h - pad_bot;
        let ph = (py_bot - py_top).max(1.0);

        self.draw_line(x, py_bot, x + w, py_bot, th.border_subtle, 1.0);

        let mut screen: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
        for &(nx, ny) in pts {
            let cx = if nx.is_finite() { nx.clamp(0.0, 1.0) } else { 0.0 };
            let cy = if ny.is_finite() { ny.clamp(0.0, 1.0) } else { 0.0 };
            screen.push((px0 + cx * pw, py_bot - cy * ph));
        }

        let mut poly: Vec<(f32, f32)> = Vec::with_capacity(screen.len() + 2);
        poly.push((screen[0].0, py_bot));
        poly.extend_from_slice(&screen);
        poly.push((screen[screen.len() - 1].0, py_bot));
        self.fill_polygon(&poly, with_alpha(color, 40));

        self.draw_polyline(&screen, color, 1.5);

        if let Some(&(lx, ly)) = screen.last() {
            self.fill_circle(lx, ly, 2.5, color);
        }
    }

    pub fn draw_toggle(&self, x: f32, y: f32, checked: bool, hover: bool, th: &ThemeColors) {
        let w = 38.0;
        let h = 21.0;
        let bg = if checked {
            th.accent
        } else if hover {
            rgb(64, 70, 86)
        } else {
            rgb(50, 55, 68)
        };
        self.fill_round_rect(x, y, w, h, h / 2.0, bg);
        if !checked {
            self.stroke_round_rect(x, y, w, h, h / 2.0, th.border, 1.0);
        }
        let cx = if checked { x + w - 10.5 } else { x + 10.5 };
        self.fill_circle(cx, y + h / 2.0, 7.2, rgb(255, 255, 255));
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
        if GdipCreateBitmapFromScan0(size, size, 0, 0x0026200A, ptr::null_mut(), &mut bmp) != 0
            || bmp.is_null()
        {
            return ptr::null_mut();
        }
        let mut g: *mut GpGraphics = ptr::null_mut();
        if GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut g) == 0 && !g.is_null() {
            GdipSetSmoothingMode(g, SmoothingModeHighQuality);
            GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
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

            c.fill_round_rect(1.0, 1.0, 30.0, 30.0, 7.5, rgb(18, 20, 26));
            c.stroke_round_rect(1.5, 1.5, 29.0, 29.0, 7.0, status_col, 1.7);

            match settings.tray_icon_mode.as_str() {
                "dual" => {
                    let bars: Vec<f64> = results
                        .iter()
                        .filter_map(|p| p.most_critical_remaining())
                        .take(2)
                        .collect();
                    let rem0 = bars.first().copied().unwrap_or(100.0);
                    let rem1 = bars.get(1).copied().unwrap_or(rem0);
                    let show_used = settings.show_used_instead_of_remaining;
                    let pct0 = if show_used { 100.0 - rem0 } else { rem0 }.clamp(0.0, 100.0);
                    let pct1 = if show_used { 100.0 - rem1 } else { rem1 }.clamp(0.0, 100.0);
                    let h0 = if pct0 <= 0.5 {
                        0.0
                    } else {
                        ((pct0 / 100.0) * 18.0).clamp(2.5, 18.0) as f32
                    };
                    let h1 = if pct1 <= 0.5 {
                        0.0
                    } else {
                        ((pct1 / 100.0) * 18.0).clamp(2.5, 18.0) as f32
                    };
                    c.fill_round_rect(7.0, 7.0, 7.0, 18.0, 2.0, rgb(42, 46, 58));
                    if h0 > 0.0 {
                        c.fill_round_rect(
                            7.0,
                            25.0 - h0,
                            7.0,
                            h0,
                            2.0,
                            bar_color_for_remaining(rem0, false, &th),
                        );
                    }
                    c.fill_round_rect(18.0, 7.0, 7.0, 18.0, 2.0, rgb(42, 46, 58));
                    if h1 > 0.0 {
                        c.fill_round_rect(
                            18.0,
                            25.0 - h1,
                            7.0,
                            h1,
                            2.0,
                            bar_color_for_remaining(rem1, false, &th),
                        );
                    }
                }
                "dot" => {
                    c.draw_icon("app", 3.0, 3.0, 26.0);
                    c.fill_circle(25.0, 25.0, 5.5, rgb(18, 20, 26));
                    c.fill_circle(25.0, 25.0, 4.0, status_col);
                }
                _ => {
                    let txt = match active_rem {
                        Some(r) => {
                            let val = if settings.show_used_instead_of_remaining {
                                (100.0 - r).round() as i32
                            } else {
                                r.round() as i32
                            };
                            format!("{}", val.clamp(0, 100))
                        }
                        None => "--".to_string(),
                    };
                    let fsize = if txt.len() >= 3 { 11.0 } else { 13.5 };
                    c.draw_text(
                        &txt,
                        0.0,
                        1.0,
                        32.0,
                        30.0,
                        fsize,
                        true,
                        rgb(245, 247, 250),
                        Align::Center,
                    );
                }
            }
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
            let mut owned_by_clipboard = false;
            if !dst.is_null() {
                ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                GlobalUnlock(hmem);
                owned_by_clipboard = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
            }
            if !owned_by_clipboard {
                // The system only takes ownership on success; otherwise we must free it.
                windows_sys::Win32::Foundation::GlobalFree(hmem);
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
                // Never read past the allocation even if the data isn't NUL-terminated.
                let max = (GlobalSize(h) / 2).min(8192);
                let mut len = 0;
                while len < max && *ptr.add(len) != 0 {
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

#[allow(dead_code)]
pub fn bool_to_win(b: bool) -> BOOL {
    if b { 1 } else { 0 }
}

/// Renders a GDI+ canvas offscreen at `scale` into a 32-bit BGRA BMP file.
#[allow(dead_code)]
pub fn render_canvas_to_bmp<F: FnOnce(&Canvas)>(
    logical_w: f32,
    logical_h: f32,
    scale: f32,
    path: &str,
    draw: F,
) {
    let pw = (logical_w * scale).round() as i32;
    let ph = (logical_h * scale).round() as i32;
    let stride = pw * 4;
    let mut pixels = vec![0u8; (stride * ph) as usize];
    unsafe {
        let mut bmp: *mut GpBitmap = ptr::null_mut();
        if GdipCreateBitmapFromScan0(
            pw,
            ph,
            stride,
            0x0026200A, // PixelFormat32bppARGB
            pixels.as_mut_ptr(),
            &mut bmp,
        ) != 0
            || bmp.is_null()
        {
            return;
        }
        let mut g: *mut GpGraphics = ptr::null_mut();
        if GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut g) == 0 && !g.is_null() {
            GdipSetSmoothingMode(g, SmoothingModeHighQuality);
            GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
            GdipSetCompositingQuality(g, CompositingQualityHighQuality);
            GdipSetTextRenderingHint(g, TextRenderingHintClearTypeGridFit);
            GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
            let c = Canvas { g };
            c.set_scale(scale);
            draw(&c);
        }
        GdipDisposeImage(bmp as *mut GpImage);
    }

    // Write top-down 32-bit BMP (height = -ph)
    let img_bytes = pixels.len() as u32;
    let file_size = 54 + img_bytes;
    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&pw.to_le_bytes());
    out.extend_from_slice(&(-ph).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&img_bytes.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&pixels);
    let _ = std::fs::write(path, out);
}

// ---- Additions for the draggable sprite (src/sprite.rs) -------------------------------------

/// Owns a GDI+ bitmap and disposes it on drop (after the graphics context over it).
struct BitmapGuard(*mut GpBitmap);

impl Drop for BitmapGuard {
    fn drop(&mut self) {
        unsafe {
            GdipDisposeImage(self.0 as *mut GpImage);
        }
    }
}

/// A `Canvas` that draws straight into a caller-owned 32bpp premultiplied-ARGB pixel buffer
/// (e.g. a top-down DIB section for `UpdateLayeredWindow`). Derefs to `Canvas`.
pub struct BufferCanvas {
    // Field order matters: the graphics context must be dropped before the bitmap.
    canvas: Canvas,
    _bmp: BitmapGuard,
}

impl std::ops::Deref for BufferCanvas {
    type Target = Canvas;
    fn deref(&self) -> &Canvas {
        &self.canvas
    }
}

/// Creates a canvas over `bits` (`width * height * 4` bytes, stride `width * 4`, premultiplied
/// ARGB). The buffer must outlive the returned canvas.
pub unsafe fn canvas_over_pargb(width: i32, height: i32, bits: *mut u8) -> Option<BufferCanvas> {
    if width <= 0 || height <= 0 || bits.is_null() {
        return None;
    }
    let mut bmp: *mut GpBitmap = ptr::null_mut();
    // 0x000E200B = PixelFormat32bppPARGB
    if GdipCreateBitmapFromScan0(width, height, width * 4, 0x000E200B, bits, &mut bmp) != 0
        || bmp.is_null()
    {
        return None;
    }
    let guard = BitmapGuard(bmp);
    let mut g: *mut GpGraphics = ptr::null_mut();
    if GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut g) != 0 || g.is_null() {
        return None;
    }
    GdipSetSmoothingMode(g, SmoothingModeHighQuality);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
    GdipSetCompositingQuality(g, CompositingQualityHighQuality);
    // ClearType fringes badly on a per-pixel-alpha surface; use plain anti-aliasing.
    GdipSetTextRenderingHint(g, windows_sys::Win32::Graphics::GdiPlus::TextRenderingHintAntiAlias);
    GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
    Some(BufferCanvas { canvas: Canvas { g }, _bmp: guard })
}

impl Canvas {
    /// Rotates subsequent drawing by `deg` degrees around (`cx`, `cy`). Undo with `reset_transform`.
    pub fn rotate_about(&self, cx: f32, cy: f32, deg: f32) {
        use windows_sys::Win32::Graphics::GdiPlus::{
            GdipRotateWorldTransform, GdipTranslateWorldTransform,
        };
        unsafe {
            GdipTranslateWorldTransform(self.g, cx, cy, MatrixOrderPrepend);
            GdipRotateWorldTransform(self.g, deg, MatrixOrderPrepend);
            GdipTranslateWorldTransform(self.g, -cx, -cy, MatrixOrderPrepend);
        }
    }

    /// Clears any world transform (rotation/scale) set earlier.
    pub fn reset_transform(&self) {
        unsafe {
            windows_sys::Win32::Graphics::GdiPlus::GdipResetWorldTransform(self.g);
        }
    }
}
