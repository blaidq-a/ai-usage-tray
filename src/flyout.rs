use crate::gfx::{
    apply_win11_rounded_corners, bar_color_for_remaining, copy_to_clipboard, dpi_scale,
    is_valid_hwnd, status_color, to_wide, with_alpha, Align, Canvas, ThemeColors,
};
use crate::i18n;
use crate::models::{AppSettings, LocalUsageStats, ProviderUsage};
use crate::providers;
use crate::reactions;
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, SelectObject, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, MessageBoxW, IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, FindWindowExW, FindWindowW, GetClientRect, GetCursorPos,
    GetWindowRect, IsWindowVisible, KillTimer, LoadCursorW, MoveWindow, PostMessageW,
    RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, HTCAPTION, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
    SWP_NOACTIVATE, SW_HIDE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_PAINT,
    WM_SHOWWINDOW, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

pub const WM_APP_ACTION: u32 = 0x8000 + 20;
pub const ACT_REFRESH: usize = 1;
pub const ACT_OPEN_SETTINGS: usize = 2;
pub const ACT_OPEN_PROVIDERS: usize = 3;
pub const ACT_TOGGLE_COMPACT: usize = 4;
pub const ACT_TOGGLE_AG_GEMINI: usize = 5;
pub const ACT_TOGGLE_AG_CLAUDE: usize = 6;
pub const ACT_QUIT: usize = 7;
pub const ACT_RECHECK_AUTH: usize = 8;
const WM_CLAUDE_LOGIN_DONE: u32 = 0x8000 + 23;
const WM_REDEEM_DONE: u32 = 0x8000 + 24;

const FLYOUT_W: f32 = 356.0;
const MAX_FLYOUT_H: f32 = 640.0;
const HEADER_H: f32 = 46.0;
const FOOTER_H: f32 = 40.0;
const SPARKLINE_LABEL_H: f32 = 15.0;
const SPARKLINE_H: f32 = 34.0;
const SPARKLINE_GAP: f32 = 7.0;
const SPARKLINE_ROW_H: f32 = SPARKLINE_LABEL_H + SPARKLINE_H + SPARKLINE_GAP;
const DRAWER_GAP: f32 = 6.0;
const DRAWER_TOP_PADDING: f32 = 8.0;
const DRAWER_ACTION_ROW_H: f32 = 30.0;
const ANTIGRAVITY_FILTER_ROW_H: f32 = 34.0;
const TIMER_SHIMMER: usize = 201;
const TIMER_COPIED: usize = 202;
const TIMER_REACTION: usize = 203;
const TIMER_REDEEM_MSG: usize = 204;
const REDEEM_MSG_SECS: u64 = 6;
const SHAKE_MS: u64 = 420;
const REACTION_MS: u64 = 2400;

#[derive(Clone)]
enum HitAction {
    Refresh,
    Pin,
    Compact,
    Settings,
    Providers,
    Quit,
    React(String),
    ClaudeLogin,
    RedeemReset(String),
    ToggleExpand(String),
    ToggleAgGemini,
    ToggleAgClaude,
    CopySummary(String),
    DragHeader,
}

#[derive(Clone)]
struct HitBox {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    action: HitAction,
}

struct Reaction {
    provider_id: String,
    line_index: usize,
    started: Instant,
}

impl Reaction {
    fn offset(&self) -> (f32, f32) {
        let progress = (self.started.elapsed().as_secs_f32() * 1000.0 / SHAKE_MS as f32).min(1.0);
        let phase = progress * std::f32::consts::TAU * 3.0;
        let decay = 1.0 - progress;
        (5.0 * phase.sin() * decay, -3.0 * phase.sin().abs() * decay)
    }
}

struct FlyoutState {
    hwnd: usize,
    main_hwnd: usize,
    settings: AppSettings,
    results: Vec<ProviderUsage>,
    expanded: HashSet<String>,
    pinned: bool,
    is_refreshing: bool,
    shimmer_phase: f32,
    copied_provider: Option<String>,
    reaction: Option<Reaction>,
    next_reaction: HashMap<String, usize>,
    claude_login_running: bool,
    claude_login_failed: bool,
    redeem_running: HashSet<String>,
    /// (provider id, outcome text, when) shown in the credits row for a few seconds.
    redeem_message: Option<(String, String, Instant)>,
    /// A confirm dialog is open; losing focus to it must not hide the flyout.
    modal_open: bool,
    scroll_y: f32,
    content_h: f32,
    hover_idx: Option<usize>,
    hitboxes: Vec<HitBox>,
    last_updated_utc: Option<chrono::DateTime<Utc>>,
}

static STATE: OnceLock<Mutex<FlyoutState>> = OnceLock::new();

fn state() -> &'static Mutex<FlyoutState> {
    STATE.get_or_init(|| {
        Mutex::new(FlyoutState {
            hwnd: 0,
            main_hwnd: 0,
            settings: AppSettings::default(),
            results: Vec::new(),
            expanded: HashSet::new(),
            pinned: false,
            is_refreshing: false,
            shimmer_phase: 0.0,
            copied_provider: None,
            reaction: None,
            next_reaction: HashMap::new(),
            claude_login_running: false,
            claude_login_failed: false,
            redeem_running: HashSet::new(),
            redeem_message: None,
            modal_open: false,
            scroll_y: 0.0,
            content_h: 220.0,
            hover_idx: None,
            hitboxes: Vec::new(),
            last_updated_utc: None,
        })
    })
}

pub fn init_flyout(main_hwnd: HWND, settings: &AppSettings) {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.main_hwnd = main_hwnd as usize;
    st.settings = settings.clone();
    drop(st);

    unsafe {
        let hinst = GetModuleHandleW(ptr::null());
        let class_name = to_wide("AIUsageTray_FlyoutClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(flyout_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name.as_ptr(),
            to_wide("AI Usage").as_ptr(),
            WS_POPUP,
            -3000,
            -3000,
            FLYOUT_W as i32,
            260,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );

        let th = ThemeColors::for_mode(&settings.theme_mode);
        apply_win11_rounded_corners(hwnd, th.border_ref);

        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.hwnd = hwnd as usize;
    }
}

pub fn update_data(settings: &AppSettings, results: &[ProviderUsage], is_refreshing: bool) {
    let hwnd = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let theme_changed = st.settings.theme_mode != settings.theme_mode;
        st.settings = settings.clone();
        st.results = results.to_vec();
        if results.iter().any(|p| p.provider_id == "claude" && p.status_code == "live") {
            st.claude_login_failed = false;
        }
        // Only stamp the time when a refresh actually finishes (refreshing -> idle),
        // not on every periodic tick / settings change, otherwise it never ages.
        let refresh_finished = st.is_refreshing && !is_refreshing;
        st.is_refreshing = is_refreshing;
        if !is_refreshing
            && !results.is_empty()
            && (refresh_finished || st.last_updated_utc.is_none())
        {
            st.last_updated_utc = Some(Utc::now());
        }
        let h = st.hwnd as HWND;
        if theme_changed && is_valid_hwnd(h) {
            let th = ThemeColors::for_mode(&settings.theme_mode);
            apply_win11_rounded_corners(h, th.border_ref);
        }
        h
    };
    if is_valid_hwnd(hwnd) {
        unsafe {
            if is_refreshing {
                SetTimer(hwnd, TIMER_SHIMMER, 32, None);
            } else {
                KillTimer(hwnd, TIMER_SHIMMER);
            }
            if IsWindowVisible(hwnd) != 0 {
                resize_to_fit(hwnd, false);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
        }
    }
}

pub fn toggle_flyout() {
    let hwnd = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.hwnd as HWND
    };
    if !is_valid_hwnd(hwnd) {
        return;
    }
    unsafe {
        if IsWindowVisible(hwnd) != 0 {
            ShowWindow(hwnd, SW_HIDE);
        } else {
            show_flyout_at_cursor(hwnd);
        }
    }
}

pub fn show_flyout_at_cursor(hwnd: HWND) {
    unsafe {
        resize_to_fit(hwnd, true);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

fn sparkline_buckets(p: &ProviderUsage) -> impl Iterator<Item = &crate::models::UsageBucket> {
    p.buckets.iter().filter(|b| b.window_total_hours >= 24.0)
}

fn sparkline_section_height(p: &ProviderUsage) -> f32 {
    sparkline_buckets(p).count() as f32 * SPARKLINE_ROW_H
}

const CREDITS_ROW_H: f32 = 26.0;

fn redeem_message_for<'a>(st: &'a FlyoutState, id: &str) -> Option<&'a str> {
    st.redeem_message
        .as_ref()
        .filter(|(pid, _, at)| pid == id && at.elapsed().as_secs() < REDEEM_MSG_SECS)
        .map(|(_, text, _)| text.as_str())
}

fn credits_row_visible(st: &FlyoutState, p: &ProviderUsage) -> bool {
    p.reset_credits.as_ref().is_some_and(|c| c.available > 0 && c.next_id.is_some())
        || st.redeem_running.contains(&p.provider_id)
        || redeem_message_for(st, &p.provider_id).is_some()
}

fn credits_text(p: &ProviderUsage) -> String {
    let Some(c) = &p.reset_credits else { return String::new() };
    let mut text = format!("{} {}", c.available, i18n::pick("reset credits", "sıfırlama hakkı"));
    if let Some(at) = c.next_expires_utc {
        let left = i18n::format_duration_secs((at - Utc::now()).num_seconds());
        text.push_str(&format!(
            " · {} {left} {}",
            i18n::pick("next expires in", "en yakını"),
            i18n::pick("", "sonra bitiyor"),
        ));
    }
    text.trim_end().to_string()
}

fn measure_content_height(st: &FlyoutState) -> f32 {
    if st.results.is_empty() {
        return 112.0;
    }
    let mut y = 10.0;
    for (idx, p) in st.results.iter().enumerate() {
        if idx > 0 {
            y += 14.0;
        }
        y += 32.0; // provider header

        if p.buckets.is_empty() {
            y += 28.0;
        } else {
            let mut last_group = String::new();
            for b in &p.buckets {
                if !b.group_key.is_empty() && b.group_key != last_group {
                    last_group = b.group_key.clone();
                    y += 24.0;
                }
                y += 25.0; // progress bar row
                if !st.settings.compact_mode {
                    let has_reset = b.resets_at_utc.is_some();
                    let has_warn = b.is_available
                        && st.settings.show_pace_warnings && b.format_pace_warning().is_some();
                    if has_reset || b.detail_text.is_some() {
                        y += 16.0;
                    }
                    if has_warn {
                        y += 18.0;
                    }
                }
            }
        }

        if !p.buckets.is_empty() && p.error_message.as_ref().is_some_and(|msg| !msg.is_empty()) {
            y += 22.0;
        }
        if let Some(extra) = &p.extra_summary {
            if !extra.is_empty() && !st.settings.compact_mode {
                y += 18.0;
            }
        }
        if credits_row_visible(st, p) {
            y += CREDITS_ROW_H;
        }

        if st.expanded.contains(&p.provider_id) {
            y += DRAWER_GAP + DRAWER_TOP_PADDING;
            if p.provider_id == "antigravity" {
                y += ANTIGRAVITY_FILTER_ROW_H;
            }
            y += sparkline_section_height(p);
            if let Some(ls) = &p.local_stats {
                if ls.has_data && st.settings.show_local_stats {
                    y += 26.0;
                    y += 68.0;
                    if !ls.top_models.is_empty() {
                        y += 18.0;
                    }
                }
            }
            y += DRAWER_ACTION_ROW_H;
        }
    }
    y + 10.0
}

/// Computes the true safe work area on the monitor containing `pt`, explicitly subtracting any
/// visible Windows primary or secondary taskbar (`Shell_TrayWnd` / `Shell_SecondaryTrayWnd`)
/// even when `rcWork` reports the full monitor rect (auto-hide, custom taskbar, borderless video).
unsafe fn safe_work_area_for_point(pt: POINT, scale: f32) -> (RECT, RECT) {
    let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(hmon, &mut mi);

    let mon = mi.rcMonitor;
    let mut wa = mi.rcWork;

    let mut subtract_taskbar = |tb: HWND| {
        if tb.is_null() || IsWindowVisible(tb) == 0 {
            return;
        }
        let mut tr: RECT = std::mem::zeroed();
        if GetWindowRect(tb, &mut tr) == 0 {
            return;
        }
        let tw = tr.right - tr.left;
        let th = tr.bottom - tr.top;
        if tw <= 0 || th <= 0 {
            return;
        }
        let cx = (tr.left + tr.right) / 2;
        let cy = (tr.top + tr.bottom) / 2;
        // Must belong to this monitor
        if cx < mon.left || cx > mon.right || cy < mon.top || cy > mon.bottom {
            return;
        }
        let max_bar = (120.0 * scale) as i32;
        // Bottom taskbar
        if th <= max_bar && tr.bottom >= mon.bottom - 16 && tr.top > mon.top + 200 {
            wa.bottom = wa.bottom.min(tr.top);
        }
        // Top taskbar
        else if th <= max_bar && tr.top <= mon.top + 16 && tr.bottom < mon.bottom - 200 {
            wa.top = wa.top.max(tr.bottom);
        }
        // Left taskbar
        else if tw <= (160.0 * scale) as i32 && tr.left <= mon.left + 16 {
            wa.left = wa.left.max(tr.right);
        }
        // Right taskbar
        else if tw <= (160.0 * scale) as i32 && tr.right >= mon.right - 16 {
            wa.right = wa.right.min(tr.left);
        }
    };

    let primary_cls = to_wide("Shell_TrayWnd");
    let primary_tb = FindWindowW(primary_cls.as_ptr(), ptr::null());
    subtract_taskbar(primary_tb);

    let sec_cls = to_wide("Shell_SecondaryTrayWnd");
    let mut sec_tb = FindWindowExW(ptr::null_mut(), ptr::null_mut(), sec_cls.as_ptr(), ptr::null());
    while !sec_tb.is_null() {
        subtract_taskbar(sec_tb);
        sec_tb = FindWindowExW(ptr::null_mut(), sec_tb, sec_cls.as_ptr(), ptr::null());
    }

    // Extra safety net: if cursor was clicked inside the bottom taskbar band and work area
    // still reached the monitor bottom, reserve taskbar height explicitly.
    let min_tb = (52.0 * scale) as i32;
    if pt.y >= mon.bottom - (76.0 * scale) as i32 && wa.bottom > mon.bottom - (32.0 * scale) as i32 {
        wa.bottom = (mon.bottom - min_tb).min(pt.y - (10.0 * scale) as i32);
    }

    (wa, mon)
}

unsafe fn resize_to_fit(hwnd: HWND, reposition_at_cursor: bool) {
    let scale = dpi_scale(hwnd);
    let (win_w_px, win_h_px, pinned) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let ch = measure_content_height(&st);
        st.content_h = ch;
        let max_body = MAX_FLYOUT_H - HEADER_H - FOOTER_H;
        let clamped_body = ch.clamp(84.0, max_body);
        if ch <= max_body {
            st.scroll_y = 0.0;
        } else {
            st.scroll_y = st.scroll_y.clamp(0.0, ch - max_body);
        }
        let logical_h = HEADER_H + clamped_body + FOOTER_H;
        (
            (FLYOUT_W * scale).round() as i32,
            (logical_h * scale).round() as i32,
            st.pinned,
        )
    };

    let margin = (12.0 * scale).round() as i32;

    if reposition_at_cursor && !pinned {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let (wa, _mon) = safe_work_area_for_point(pt, scale);

        let mut x = pt.x - win_w_px / 2;
        let mut y = wa.bottom - win_h_px - margin;

        // If taskbar is at the top and cursor clicked up there, anchor just below top work area
        if pt.y < wa.top + (64.0 * scale) as i32 {
            y = wa.top + margin;
        }

        let max_x = (wa.right - win_w_px - margin).max(wa.left + margin);
        let max_y = (wa.bottom - win_h_px - margin).max(wa.top + margin);
        x = x.clamp(wa.left + margin, max_x);
        y = y.clamp(wa.top + margin, max_y);

        SetWindowPos(hwnd, HWND_TOPMOST, x, y, win_w_px, win_h_px, SWP_NOACTIVATE);
    } else {
        let mut rc: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut rc);
        let center_pt = POINT {
            x: (rc.left + rc.right) / 2,
            y: (rc.top + rc.bottom) / 2,
        };
        let (wa, _mon) = safe_work_area_for_point(center_pt, scale);
        let max_y = (wa.bottom - win_h_px - margin).max(wa.top + margin);
        let new_top = if pinned {
            rc.top.clamp(wa.top + margin, max_y)
        } else {
            (rc.bottom - win_h_px).clamp(wa.top + margin, max_y)
        };
        let max_x = (wa.right - win_w_px - margin).max(wa.left + margin);
        let new_left = rc.left.clamp(wa.left + margin, max_x);
        MoveWindow(hwnd, new_left, new_top, win_w_px, win_h_px, 1);
    }
}

fn build_copy_summary(p: &ProviderUsage, settings: &AppSettings) -> String {
    let mut lines = Vec::new();
    let title = match &p.plan_tag {
        Some(tag) => format!(
            "{} ({}) — {}",
            p.provider_name,
            tag,
            i18n::status_display(&p.status_code)
        ),
        None => format!(
            "{} — {}",
            p.provider_name,
            i18n::status_display(&p.status_code)
        ),
    };
    lines.push(title);
    for b in &p.buckets {
        let pct = if settings.show_used_instead_of_remaining {
            format!("{:.0}% {}", b.utilization_pct, i18n::pick("used", "kull."))
        } else {
            format!("{:.0}% {}", b.remaining_pct(), i18n::pick("left", "kaldı"))
        };
        let reset = b.format_reset_countdown(false);
        let grp = if b.group_key.is_empty() {
            String::new()
        } else {
            format!("[{}] ", i18n::group_display(&b.group_key))
        };
        if reset.is_empty() {
            lines.push(format!("  {}{}: {}", grp, b.short_label, pct));
        } else {
            lines.push(format!("  {}{}: {} ({})", grp, b.short_label, pct, reset));
        }
    }
    if let Some(ls) = &p.local_stats {
        if ls.has_data && ls.is_token_based {
            lines.push(format!(
                "  Today: {} ({}) | 7d: {} ({})",
                LocalUsageStats::format_tokens(ls.today_tokens),
                LocalUsageStats::format_usd_maybe_est(ls.today_cost_usd, ls.cost_is_estimate),
                LocalUsageStats::format_tokens(ls.week_tokens),
                LocalUsageStats::format_usd_maybe_est(ls.week_cost_usd, ls.cost_is_estimate),
            ));
        }
    }
    lines.join("\r\n")
}

fn format_ago(utc: Option<chrono::DateTime<Utc>>) -> String {
    let Some(t) = utc else {
        return String::new();
    };
    let secs = (Utc::now() - t).num_seconds().max(0);
    if secs < 45 {
        i18n::pick("just now", "az önce").to_string()
    } else if secs < 3600 {
        let m = secs / 60;
        if i18n::is_tr() {
            format!("{}dk önce", m)
        } else {
            format!("{}m ago", m)
        }
    } else {
        let h = secs / 3600;
        if i18n::is_tr() {
            format!("{}s önce", h)
        } else {
            format!("{}h ago", h)
        }
    }
}

fn paint_flyout(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let pw = rc.right - rc.left;
        let ph = rc.bottom - rc.top;
        if pw <= 0 || ph <= 0 {
            EndPaint(hwnd, &ps);
            return;
        }

        let scale = dpi_scale(hwnd);
        let w = pw as f32 / scale;
        let h = ph as f32 / scale;

        let mem_dc = CreateCompatibleDC(hdc);
        let mem_bmp = CreateCompatibleBitmap(hdc, pw, ph);
        let old_bmp = SelectObject(mem_dc, mem_bmp);

        if let Some(c) = Canvas::from_hdc(mem_dc) {
            c.set_scale(scale);
            draw_flyout_on_canvas(&c, w, h);
        }

        BitBlt(hdc, 0, 0, pw, ph, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(mem_bmp);
        DeleteDC(mem_dc);
        EndPaint(hwnd, &ps);
    }
}

pub fn render_demo_flyout(
    settings: &AppSettings,
    results: &[ProviderUsage],
    expanded_id: Option<&str>,
    path: &str,
) {
    let h = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.settings = settings.clone();
        st.results = results.to_vec();
        st.expanded.clear();
        if let Some(id) = expanded_id {
            st.expanded.insert(id.to_string());
        }
        st.scroll_y = 0.0;
        st.hover_idx = None;
        st.last_updated_utc = Some(Utc::now());
        let ch = measure_content_height(&st);
        HEADER_H + ch.clamp(84.0, MAX_FLYOUT_H - HEADER_H - FOOTER_H) + FOOTER_H
    };
    crate::gfx::render_canvas_to_bmp(FLYOUT_W, h, 2.0, path, |c| {
        draw_flyout_on_canvas(c, FLYOUT_W, h);
    });
}

fn draw_flyout_on_canvas(c: &Canvas, w: f32, h: f32) {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            let th = ThemeColors::for_mode(&st.settings.theme_mode);
            let mut hits: Vec<HitBox> = Vec::new();
            let hover_idx = st.hover_idx;

            c.clear(th.bg);

            // ---------------- BODY (scrolled area) ----------------
            let body_top = HEADER_H;
            let body_bottom = h - FOOTER_H;
            let mut y = body_top + 10.0 - st.scroll_y;
            let mut reaction_bubble = None;

            if st.results.is_empty() {
                c.draw_text(
                    i18n::pick("Loading usage data...", "Kullanım verileri yükleniyor..."),
                    16.0,
                    body_top + 30.0,
                    w - 32.0,
                    30.0,
                    12.5,
                    false,
                    th.muted,
                    Align::Center,
                );
            } else {
                let results_clone = st.results.clone();
                let settings_clone = st.settings.clone();
                let expanded_clone = st.expanded.clone();
                let copied_clone = st.copied_provider.clone();

                for (p_idx, p) in results_clone.iter().enumerate() {
                    if p_idx > 0 {
                        y += 6.0;
                        if y >= body_top - 4.0 && y <= body_bottom + 4.0 {
                            c.draw_line(16.0, y, w - 16.0, y, th.border_subtle, 1.0);
                        }
                        y += 8.0;
                    }

                    // The provider reacts on click. Its chevron controls the details.
                    let hdr_y = y;
                    let hdr_h = 30.0;
                    if hdr_y + hdr_h >= body_top && hdr_y <= body_bottom {
                        let hit_i = hits.len();
                        let row_hovered = hover_idx == Some(hit_i);
                        let chevron_hovered = hover_idx == Some(hit_i + 1);
                        if row_hovered || chevron_hovered {
                            c.fill_round_rect(10.0, hdr_y, w - 20.0, hdr_h, 7.0, th.surface);
                        }
                        let hit_top = hdr_y.max(body_top);
                        let hit_h = (hdr_y + hdr_h).min(body_bottom) - hit_top;
                        hits.push(HitBox {
                            x: 10.0,
                            y: hit_top,
                            w: w - 44.0,
                            h: hit_h,
                            action: HitAction::React(p.provider_id.clone()),
                        });
                        hits.push(HitBox {
                            x: w - 34.0,
                            y: hit_top,
                            w: 24.0,
                            h: hit_h,
                            action: HitAction::ToggleExpand(p.provider_id.clone()),
                        });

                        let mut offset = (0.0, 0.0);
                        if let Some(reaction) = st.reaction.as_ref().filter(|r| {
                            r.provider_id == p.provider_id
                                && r.started.elapsed() < Duration::from_millis(REACTION_MS)
                        }) {
                            offset = reaction.offset();
                            reaction_bubble = Some((
                                reactions::line(&p.provider_id, reaction.line_index),
                                hdr_y,
                            ));
                        }
                        c.draw_icon(&p.provider_id, 16.0 + offset.0, hdr_y + 5.0 + offset.1, 20.0);
                        c.draw_text(
                            &p.provider_name,
                            43.0,
                            hdr_y,
                            135.0,
                            hdr_h,
                            13.5,
                            true,
                            th.text,
                            Align::Left,
                        );

                        if let Some(tag) = &p.plan_tag {
                            let nw = c.measure_text_width(&p.provider_name, 13.5, true);
                            let px = 43.0 + nw + 7.0;
                            let tw = c.measure_text_width(tag, 10.0, true) + 14.0;
                            c.fill_round_rect(px, hdr_y + 6.0, tw, 18.0, 5.0, th.surface);
                            c.stroke_round_rect(px, hdr_y + 6.0, tw, 18.0, 5.0, th.border, 1.0);
                            c.draw_text(
                                tag,
                                px,
                                hdr_y + 6.0,
                                tw,
                                18.0,
                                10.0,
                                true,
                                th.muted,
                                Align::Center,
                            );
                        }

                        // Live is the normal state: a quiet dot. Anything else gets a labelled pill.
                        let scol = status_color(&p.status_code, &th);
                        if p.status_code == "live" {
                            c.fill_circle(w - 40.0, hdr_y + hdr_h / 2.0, 3.0, scol);
                        } else {
                        let stxt = i18n::status_display(&p.status_code);
                        let sw = c.measure_text_width(&stxt, 10.5, true);
                        let pill_w = sw + 22.0;
                        let pill_x = w - 34.0 - pill_w;
                        c.fill_round_rect(
                            pill_x,
                            hdr_y + 5.0,
                            pill_w,
                            20.0,
                            10.0,
                            with_alpha(scol, 26),
                        );
                        c.fill_circle(pill_x + 9.0, hdr_y + 15.0, 2.8, scol);
                        c.draw_text(
                            &stxt,
                            pill_x + 14.0,
                            hdr_y + 5.0,
                            sw + 4.0,
                            20.0,
                            10.5,
                            true,
                            scol,
                            Align::Left,
                        );
                        }

                        c.draw_icon_chevron(
                            w - 22.0,
                            hdr_y + hdr_h / 2.0,
                            expanded_clone.contains(&p.provider_id),
                            if chevron_hovered { th.text } else { th.dim },
                        );
                    }
                    y += 32.0;

                    // Buckets
                    if !p.buckets.is_empty() {
                        let mut last_group = String::new();
                        for b in &p.buckets {
                            if !b.group_key.is_empty() && b.group_key != last_group {
                                last_group = b.group_key.clone();
                                if y + 22.0 >= body_top && y <= body_bottom {
                                    let gcol = if b.group_key.to_lowercase().contains("gemini") {
                                        th.blue
                                    } else {
                                        th.accent
                                    };
                                    let glbl = i18n::group_display(&b.group_key);
                                    c.fill_circle(21.0, y + 11.0, 3.0, gcol);
                                    c.draw_text(
                                        &glbl,
                                        30.0,
                                        y,
                                        180.0,
                                        22.0,
                                        11.0,
                                        false,
                                        th.muted,
                                        Align::Left,
                                    );
                                    let gw = c.measure_text_width(&glbl, 11.0, false);
                                    let lx = (30.0 + gw + 8.0).min(w - 22.0);
                                    c.draw_line(lx, y + 11.0, w - 16.0, y + 11.0, th.border_subtle, 1.0);
                                }
                                y += 24.0;
                            }

                            // Bar row
                            if y + 24.0 >= body_top && y <= body_bottom {
                                let rem = b.remaining_pct();
                                let show_used = settings_clone.show_used_instead_of_remaining;
                                let display_pct = if show_used { b.utilization_pct } else { rem };
                                let fill_frac = (display_pct / 100.0) as f32;
                                let ahead = b.is_available && b.is_ahead_of_pace();
                                let bcol = bar_color_for_remaining(rem, ahead, &th);
                                let pace = if b.is_available && settings_clone.show_pace_markers {
                                    b.remaining_time_fraction().map(|f| {
                                        if show_used {
                                            (1.0 - f) as f32
                                        } else {
                                            f as f32
                                        }
                                    })
                                } else {
                                    None
                                };

                                c.draw_text(
                                    &b.short_label,
                                    18.0,
                                    y,
                                    32.0,
                                    23.0,
                                    11.5,
                                    true,
                                    th.muted,
                                    Align::Left,
                                );

                                let bar_x = 54.0;
                                let bar_w = w - 54.0 - 102.0;
                                c.draw_progress_bar(
                                    bar_x,
                                    y + 8.0,
                                    bar_w,
                                    7.0,
                                    fill_frac,
                                    bcol,
                                    th.track,
                                    pace,
                                );

                                let pct_str = format!("{:.0}%", display_pct);
                                let unit = if show_used {
                                    i18n::pick("used", "kull.")
                                } else {
                                    i18n::pick("left", "kaldı")
                                };
                                let pct_col = if rem <= 25.0 || ahead { bcol } else { th.text };
                                c.draw_text(
                                    &pct_str,
                                    w - 98.0,
                                    y,
                                    46.0,
                                    23.0,
                                    12.5,
                                    true,
                                    pct_col,
                                    Align::Right,
                                );
                                c.draw_text(
                                    unit,
                                    w - 49.0,
                                    y + 0.5,
                                    34.0,
                                    22.0,
                                    10.5,
                                    false,
                                    th.dim,
                                    Align::Left,
                                );
                            }
                            y += 25.0;

                            if !settings_clone.compact_mode {
                                let reset_txt =
                                    b.format_reset_countdown(settings_clone.show_clock_in_reset);
                                let sub = if !reset_txt.is_empty() {
                                    reset_txt
                                } else {
                                    b.detail_text.clone().unwrap_or_default()
                                };
                                if !sub.is_empty() {
                                    if y + 16.0 >= body_top && y <= body_bottom {
                                        c.draw_text(
                                            &sub,
                                            54.0,
                                            y - 2.0,
                                            w - 72.0,
                                            16.0,
                                            10.2,
                                            false,
                                            th.dim,
                                            Align::Left,
                                        );
                                    }
                                    y += 16.0;
                                }
                                if b.is_available && settings_clone.show_pace_warnings {
                                    if let Some(warn) = b.format_pace_warning() {
                                        if y + 18.0 >= body_top && y <= body_bottom {
                                            c.draw_icon_warning(60.0, y + 6.0, th.amber);
                                            c.draw_text(
                                                &warn,
                                                70.0,
                                                y - 2.0,
                                                w - 86.0,
                                                17.0,
                                                10.2,
                                                false,
                                                th.amber,
                                                Align::Left,
                                            );
                                        }
                                        y += 18.0;
                                    }
                                }
                            }
                        }

                    }

                    let no_quota = p.buckets.is_empty();
                    let message = p.error_message.as_deref().filter(|msg| !msg.is_empty())
                        .or_else(|| no_quota.then(|| i18n::pick("No quota data", "Kota verisi yok")));
                    if let Some(mut message) = message {
                        if y + 20.0 > body_top && y < body_bottom {
                            let mut text_right = w - 16.0;
                            if p.provider_id == "claude" && matches!(p.status_code.as_str(), "expired" | "noauth") {
                                let label = if st.claude_login_running {
                                    i18n::pick("Signing in…", "Giriş bekleniyor…")
                                } else {
                                    i18n::pick("Sign in", "Giriş yap")
                                };
                                if st.claude_login_failed {
                                    message = i18n::pick("Claude Code sign-in did not complete.", "Claude Code girişi tamamlanmadı.");
                                }
                                let button_w = c.measure_text_width(label, 10.5, true) + 14.0;
                                let button_x = w - 16.0 - button_w;
                                let hover = !st.claude_login_running && hover_idx == Some(hits.len());
                                c.fill_round_rect(button_x, y, button_w, 20.0, 6.0, if hover { th.surface_hover } else { th.surface });
                                c.draw_text(label, button_x, y, button_w, 20.0, 10.5, true, th.text, Align::Center);
                                if !st.claude_login_running {
                                    let hit_top = y.max(body_top);
                                    hits.push(HitBox {
                                        x: button_x,
                                        y: hit_top,
                                        w: button_w,
                                        h: (y + 20.0).min(body_bottom) - hit_top,
                                        action: HitAction::ClaudeLogin,
                                    });
                                }
                                text_right = button_x - 8.0;
                            }
                            let (text_x, color) = if no_quota {
                                (18.0, th.muted)
                            } else {
                                c.draw_icon_warning(24.0, y + 9.0, th.amber);
                                (34.0, th.amber)
                            };
                            c.draw_text(message, text_x, y, text_right - text_x, 20.0, 10.5, false, color, Align::Left);
                        }
                        y += if no_quota { 28.0 } else { 22.0 };
                    }

                    if let Some(extra) = &p.extra_summary {
                        if !extra.is_empty() && !settings_clone.compact_mode {
                            if y + 18.0 >= body_top && y <= body_bottom {
                                c.draw_text(
                                    extra,
                                    18.0,
                                    y,
                                    w - 36.0,
                                    16.0,
                                    10.5,
                                    false,
                                    th.muted,
                                    Align::Left,
                                );
                            }
                            y += 18.0;
                        }
                    }

                    if credits_row_visible(&st, p) {
                        if y + CREDITS_ROW_H > body_top && y < body_bottom {
                            let running = st.redeem_running.contains(&p.provider_id);
                            let can_redeem = !running
                                && p.reset_credits.as_ref().is_some_and(|c| c.available > 0 && c.next_id.is_some());
                            let mut text_right = w - 16.0;
                            if running || can_redeem {
                                let label = if running {
                                    i18n::pick("Resetting…", "Sıfırlanıyor…")
                                } else {
                                    i18n::pick("Reset", "Sıfırla")
                                };
                                let button_w = c.measure_text_width(label, 10.5, true) + 14.0;
                                let button_x = w - 16.0 - button_w;
                                let hover = can_redeem && hover_idx == Some(hits.len());
                                c.fill_round_rect(button_x, y, button_w, 20.0, 6.0, if hover { th.surface_hover } else { th.surface });
                                c.draw_text(label, button_x, y, button_w, 20.0, 10.5, true, th.text, Align::Center);
                                if can_redeem {
                                    let hit_top = y.max(body_top);
                                    hits.push(HitBox {
                                        x: button_x,
                                        y: hit_top,
                                        w: button_w,
                                        h: (y + 20.0).min(body_bottom) - hit_top,
                                        action: HitAction::RedeemReset(p.provider_id.clone()),
                                    });
                                }
                                text_right = button_x - 8.0;
                            }
                            let (text, color) = match redeem_message_for(&st, &p.provider_id) {
                                Some(msg) => (msg.to_string(), th.text),
                                None => (credits_text(p), th.muted),
                            };
                            c.draw_text(&text, 18.0, y, text_right - 18.0, 20.0, 10.5, false, color, Align::Left);
                        }
                        y += CREDITS_ROW_H;
                    }

                    // Expandable drawer
                    if expanded_clone.contains(&p.provider_id) {
                        y += DRAWER_GAP;
                        let drawer_start = y;
                        let spark_h = sparkline_section_height(p);
                        let mut drawer_h = 36.0 + spark_h;
                        if p.provider_id == "antigravity" {
                            drawer_h += ANTIGRAVITY_FILTER_ROW_H;
                        }
                        if let Some(ls) = &p.local_stats {
                            if ls.has_data && settings_clone.show_local_stats {
                                drawer_h += 94.0;
                                if !ls.top_models.is_empty() {
                                    drawer_h += 18.0;
                                }
                            }
                        }
                        if drawer_start + drawer_h >= body_top && drawer_start <= body_bottom {
                            c.fill_round_rect(14.0, drawer_start, w - 28.0, drawer_h, 9.0, th.card);
                            c.stroke_round_rect(
                                14.0,
                                drawer_start,
                                w - 28.0,
                                drawer_h,
                                9.0,
                                th.border_subtle,
                                1.0,
                            );
                        }

                        y += DRAWER_TOP_PADDING;

                        if p.provider_id == "antigravity" {
                            if y + 26.0 >= body_top && y <= body_bottom {
                                let chips = [
                                    (
                                        i18n::pick("Gemini", "Gemini"),
                                        settings_clone.antigravity_show_gemini,
                                        th.blue,
                                        HitAction::ToggleAgGemini,
                                        22.0_f32,
                                        88.0_f32,
                                    ),
                                    (
                                        i18n::pick("Claude & GPT", "Claude & GPT"),
                                        settings_clone.antigravity_show_claude_gpt,
                                        th.accent,
                                        HitAction::ToggleAgClaude,
                                        118.0_f32,
                                        116.0_f32,
                                    ),
                                ];
                                for (lbl, active, dot_col, act, cx, cw) in chips {
                                    let idx = hits.len();
                                    let is_hov = hover_idx == Some(idx);
                                    let bg = if active {
                                        with_alpha(dot_col, 28)
                                    } else if is_hov {
                                        th.surface
                                    } else {
                                        th.bg
                                    };
                                    let brd = if active { dot_col } else { th.border };
                                    c.fill_round_rect(cx, y, cw, 26.0, 7.0, bg);
                                    c.stroke_round_rect(cx, y, cw, 26.0, 7.0, brd, 1.0);
                                    c.fill_circle(
                                        cx + 12.0,
                                        y + 13.0,
                                        3.0,
                                        if active { dot_col } else { th.dim },
                                    );
                                    c.draw_text(
                                        lbl,
                                        cx + 20.0,
                                        y,
                                        cw - 24.0,
                                        26.0,
                                        10.8,
                                        active,
                                        if active { th.text } else { th.dim },
                                        Align::Left,
                                    );
                                    hits.push(HitBox {
                                        x: cx,
                                        y,
                                        w: cw,
                                        h: 26.0,
                                        action: act,
                                    });
                                }
                            }
                            y += ANTIGRAVITY_FILTER_ROW_H;
                        }

                        if spark_h > 0.0 {
                            let now_dt = Utc::now();
                            let window_secs = 7 * 24 * 3600_i64;
                            let since_dt = now_dt - chrono::Duration::seconds(window_secs);
                            let since_ts = since_dt.timestamp();
                            let span = window_secs as f32;

                            for b in sparkline_buckets(p) {
                                if y + SPARKLINE_LABEL_H + SPARKLINE_H >= body_top
                                    && y <= body_bottom
                                {
                                    let lbl = if b.group_key.is_empty() {
                                        format!(
                                            "{} · {}",
                                            b.short_label,
                                            i18n::pick("7 days", "7 gün")
                                        )
                                    } else {
                                        format!(
                                            "{} · {} · {}",
                                            b.short_label,
                                            b.group_key,
                                            i18n::pick("7 days", "7 gün")
                                        )
                                    };
                                    c.draw_text(
                                        &lbl,
                                        22.0,
                                        y,
                                        w - 44.0,
                                        SPARKLINE_LABEL_H,
                                        9.8,
                                        false,
                                        th.dim,
                                        Align::Left,
                                    );
                                    let raw = crate::history::series(p, b, since_dt);
                                    if raw.len() >= 2 {
                                        let pts: Vec<(f32, f32)> = raw
                                            .iter()
                                            .map(|&(ts, used_pct)| {
                                                let nx = ((ts - since_ts) as f32 / span)
                                                    .clamp(0.0, 1.0);
                                                let ny = (used_pct / 100.0).clamp(0.0, 1.0);
                                                (nx, ny)
                                            })
                                            .collect();
                                        let scol = if b.is_ahead_of_pace() {
                                            th.amber
                                        } else {
                                            th.accent
                                        };
                                        c.draw_sparkline(
                                            22.0,
                                            y + SPARKLINE_LABEL_H,
                                            w - 44.0,
                                            SPARKLINE_H,
                                            &pts,
                                            scol,
                                            &th,
                                        );
                                    } else {
                                        c.draw_text(
                                            i18n::pick(
                                                "Collecting history…",
                                                "Geçmiş toplanıyor…",
                                            ),
                                            22.0,
                                            y + SPARKLINE_LABEL_H,
                                            w - 44.0,
                                            SPARKLINE_H,
                                            10.0,
                                            false,
                                            th.dim,
                                            Align::Left,
                                        );
                                    }
                                }
                                y += SPARKLINE_ROW_H;
                            }
                        }

                        if let Some(ls) = &p.local_stats {
                            if ls.has_data && settings_clone.show_local_stats {
                                if y + 22.0 >= body_top && y <= body_bottom {
                                    let left_txt = if ls.is_token_based {
                                        format!(
                                            "{}: {} ({})",
                                            i18n::pick("Today", "Bugün"),
                                            LocalUsageStats::format_tokens(ls.today_tokens),
                                            LocalUsageStats::format_usd_maybe_est(
                                                ls.today_cost_usd,
                                                ls.cost_is_estimate
                                            )
                                        )
                                    } else {
                                        format!(
                                            "{}: {} {}",
                                            i18n::pick("Today", "Bugün"),
                                            ls.today_events,
                                            i18n::pick("runs", "işlem")
                                        )
                                    };
                                    let right_txt = if ls.is_token_based {
                                        format!(
                                            "7d: {} ({})",
                                            LocalUsageStats::format_tokens(ls.week_tokens),
                                            LocalUsageStats::format_usd_maybe_est(
                                                ls.week_cost_usd,
                                                ls.cost_is_estimate
                                            )
                                        )
                                    } else {
                                        format!(
                                            "7d: {} {}",
                                            ls.week_events,
                                            i18n::pick("runs", "işlem")
                                        )
                                    };
                                    c.draw_text(
                                        &left_txt,
                                        22.0,
                                        y,
                                        165.0,
                                        20.0,
                                        10.8,
                                        true,
                                        th.text,
                                        Align::Left,
                                    );
                                    c.draw_text(
                                        &right_txt,
                                        180.0,
                                        y,
                                        w - 202.0,
                                        20.0,
                                        10.5,
                                        false,
                                        th.muted,
                                        Align::Right,
                                    );
                                }
                                y += 26.0;

                                if y + 60.0 >= body_top && y <= body_bottom {
                                    c.draw_7day_chart(22.0, y, w - 44.0, 62.0, ls, &th);
                                }
                                y += 68.0;

                                if !ls.top_models.is_empty() {
                                    if y + 16.0 >= body_top && y <= body_bottom {
                                        let m_str: Vec<String> = ls
                                            .top_models
                                            .iter()
                                            .map(|m| {
                                                format!(
                                                    "{} {}",
                                                    m.model_name,
                                                    LocalUsageStats::format_tokens(m.tokens)
                                                )
                                            })
                                            .collect();
                                        c.draw_text(
                                            &m_str.join(" · "),
                                            22.0,
                                            y,
                                            w - 44.0,
                                            16.0,
                                            9.8,
                                            false,
                                            th.dim,
                                            Align::Left,
                                        );
                                    }
                                    y += 18.0;
                                }
                            }
                        }

                        // Copy & Configure row
                        if y + 24.0 >= body_top && y <= body_bottom {
                            let is_copied = copied_clone.as_deref() == Some(&p.provider_id);
                            let copy_lbl = if is_copied {
                                i18n::pick("Copied", "Kopyalandı")
                            } else {
                                i18n::pick("Copy summary", "Özeti kopyala")
                            };
                            let copy_idx = hits.len();
                            let copy_hov = hover_idx == Some(copy_idx);
                            c.fill_round_rect(
                                22.0,
                                y,
                                118.0,
                                24.0,
                                6.0,
                                if copy_hov { th.surface_hover } else { th.surface },
                            );
                            c.stroke_round_rect(22.0, y, 118.0, 24.0, 6.0, th.border, 1.0);
                            if is_copied {
                                c.draw_icon_check(34.0, y + 12.0, th.green);
                            } else {
                                c.draw_icon_copy(34.0, y + 12.0, th.muted);
                            }
                            c.draw_text(
                                copy_lbl,
                                44.0,
                                y,
                                92.0,
                                24.0,
                                10.5,
                                false,
                                if is_copied { th.green } else { th.text },
                                Align::Left,
                            );
                            hits.push(HitBox {
                                x: 22.0,
                                y,
                                w: 118.0,
                                h: 24.0,
                                action: HitAction::CopySummary(p.provider_id.clone()),
                            });

                            let set_idx = hits.len();
                            let set_hov = hover_idx == Some(set_idx);
                            if set_hov {
                                c.fill_round_rect(w - 104.0, y, 82.0, 24.0, 6.0, th.surface);
                            }
                            c.draw_text(
                                i18n::pick("Configure", "Ayarla"),
                                w - 104.0,
                                y,
                                82.0,
                                24.0,
                                10.5,
                                false,
                                if set_hov { th.text } else { th.muted },
                                Align::Center,
                            );
                            hits.push(HitBox {
                                x: w - 104.0,
                                y,
                                w: 82.0,
                                h: 24.0,
                                action: HitAction::Settings,
                            });
                        }
                        y += DRAWER_ACTION_ROW_H;
                    }
                }
            }

            if let Some((line, header_y)) = reaction_bubble {
                let bubble_w = (c.measure_text_width(line, 12.0, true) + 28.0).min(w - 32.0);
                let bubble_h = 28.0;
                let below = header_y + 31.0;
                let bubble_y = if below + bubble_h <= body_bottom - 4.0 {
                    below.max(body_top + 4.0)
                } else {
                    (header_y - bubble_h - 2.0).max(body_top + 4.0)
                };
                c.fill_round_rect(16.0, bubble_y, bubble_w, bubble_h, 7.0, th.surface_hover);
                c.stroke_round_rect(16.0, bubble_y, bubble_w, bubble_h, 7.0, th.accent, 1.0);
                c.draw_text(line, 30.0, bubble_y, bubble_w - 28.0, bubble_h, 12.0, true, th.text, Align::Left);
            }

            // ---------------- HEADER (painted over scrolled body) ----------------
            c.fill_rect(0.0, 0.0, w, HEADER_H, th.bg);
            c.draw_line(0.0, HEADER_H - 0.5, w, HEADER_H - 0.5, th.border_subtle, 1.0);

            if st.is_refreshing {
                let bar_w = 92.0;
                let bx = (st.shimmer_phase * (w + bar_w)) - bar_w;
                c.fill_rect(bx, HEADER_H - 2.0, bar_w, 2.0, th.accent);
            }

            c.draw_icon("app", 16.0, 12.0, 22.0);
            c.draw_text(
                "AI Usage",
                44.0,
                0.0,
                94.0,
                HEADER_H,
                14.0,
                true,
                th.text,
                Align::Left,
            );

            // Drag header region (for pinned HUD mode)
            hits.push(HitBox {
                x: 0.0,
                y: 0.0,
                w: 190.0,
                h: HEADER_H,
                action: HitAction::DragHeader,
            });

            // Fraction of the auto-refresh interval already elapsed, drawn as a ring on Refresh.
            let interval_secs = st.settings.refresh_interval_minutes.clamp(1, 60) as f32 * 60.0;
            let refresh_progress = st.last_updated_utc.filter(|_| !st.is_refreshing).map(|t| {
                ((Utc::now() - t).num_seconds().max(0) as f32 / interval_secs).min(1.0)
            });

            // 4 crisp vector icon buttons: Refresh, Pin, Compact, Settings
            let btn_size = 28.0;
            let btn_gap = 4.0;
            let mut bx = w - 14.0 - 4.0 * btn_size - 3.0 * btn_gap;
            let by = (HEADER_H - btn_size) / 2.0;

            for (kind, act, active) in [
                (0u8, HitAction::Refresh, false),
                (1u8, HitAction::Pin, st.pinned),
                (2u8, HitAction::Compact, st.settings.compact_mode),
                (3u8, HitAction::Settings, false),
            ] {
                let idx = hits.len();
                let hov = hover_idx == Some(idx);
                if active {
                    c.fill_round_rect(bx, by, btn_size, btn_size, 7.0, with_alpha(th.accent, 32));
                    c.stroke_round_rect(bx, by, btn_size, btn_size, 7.0, with_alpha(th.accent, 110), 1.0);
                } else if hov {
                    c.fill_round_rect(bx, by, btn_size, btn_size, 7.0, th.surface);
                    c.stroke_round_rect(bx, by, btn_size, btn_size, 7.0, th.border, 1.0);
                }
                let icol = if active {
                    th.accent
                } else if hov {
                    th.text
                } else {
                    th.muted
                };
                let cx = bx + btn_size / 2.0;
                let cy = by + btn_size / 2.0;
                match kind {
                    0 => {
                        if let Some(frac) = refresh_progress {
                            c.draw_arc(cx, cy, 11.0, -90.0, 360.0, th.border_subtle, 1.6);
                            if frac > 0.0 {
                                c.draw_arc(cx, cy, 11.0, -90.0, 360.0 * frac, with_alpha(th.accent, 170), 1.6);
                            }
                        }
                        c.draw_icon_refresh(cx, cy, icol)
                    }
                    1 => c.draw_icon_pin(cx, cy, st.pinned, icol),
                    2 => c.draw_icon_compact(cx, cy, st.settings.compact_mode, icol),
                    _ => c.draw_icon_settings(cx, cy, icol),
                }
                hits.push(HitBox {
                    x: bx,
                    y: by,
                    w: btn_size,
                    h: btn_size,
                    action: act,
                });
                bx += btn_size + btn_gap;
            }

            // ---------------- FOOTER (painted over scrolled body) ----------------
            let fy = h - FOOTER_H;
            c.fill_rect(0.0, fy, w, FOOTER_H, th.bg);
            c.draw_line(0.0, fy + 0.5, w, fy + 0.5, th.border_subtle, 1.0);

            let enabled_cnt = st.settings.providers.iter().filter(|p| p.enabled).count();
            let ago = format_ago(st.last_updated_utc);
            let meta = if ago.is_empty() {
                i18n::pick(&format!("{} services", enabled_cnt), &format!("{} servis", enabled_cnt))
                    .to_string()
            } else if i18n::is_tr() {
                format!("{} güncellendi · {} servis", ago, enabled_cnt)
            } else {
                format!("Updated {} · {} services", ago, enabled_cnt)
            };
            c.draw_text(&meta, 16.0, fy, 155.0, FOOTER_H, 10.5, false, th.dim, Align::Left);

            // "+ Providers" pill button
            let prov_lbl = i18n::pick("+ Providers", "+ Sağlayıcılar");
            let prov_w = c.measure_text_width(prov_lbl, 11.0, false) + 18.0;
            let quit_lbl = i18n::pick("Quit", "Çıkış");
            let quit_w = c.measure_text_width(quit_lbl, 11.0, false) + 16.0;

            let quit_x = w - 14.0 - quit_w;
            let prov_x = quit_x - 6.0 - prov_w;
            let fbtn_y = fy + 8.0;
            let fbtn_h = 24.0;

            let prov_idx = hits.len();
            let prov_hov = hover_idx == Some(prov_idx);
            if prov_hov {
                c.fill_round_rect(prov_x, fbtn_y, prov_w, fbtn_h, 6.0, th.surface);
                c.stroke_round_rect(prov_x, fbtn_y, prov_w, fbtn_h, 6.0, th.border, 1.0);
            }
            c.draw_text(
                prov_lbl,
                prov_x,
                fbtn_y,
                prov_w,
                fbtn_h,
                11.0,
                false,
                if prov_hov { th.text } else { th.muted },
                Align::Center,
            );
            hits.push(HitBox {
                x: prov_x,
                y: fbtn_y,
                w: prov_w,
                h: fbtn_h,
                action: HitAction::Providers,
            });

            let quit_idx = hits.len();
            let quit_hov = hover_idx == Some(quit_idx);
            if quit_hov {
                c.fill_round_rect(quit_x, fbtn_y, quit_w, fbtn_h, 6.0, with_alpha(th.red, 28));
            }
            c.draw_text(
                quit_lbl,
                quit_x,
                fbtn_y,
                quit_w,
                fbtn_h,
                11.0,
                false,
                if quit_hov { th.red } else { th.dim },
                Align::Center,
            );
            hits.push(HitBox {
                x: quit_x,
                y: fbtn_y,
                w: quit_w,
                h: fbtn_h,
                action: HitAction::Quit,
            });

            st.hitboxes = hits;
}

fn hit_test(hits: &[HitBox], x: f32, y: f32) -> Option<usize> {
    for (i, hb) in hits.iter().enumerate().rev() {
        if x >= hb.x && x <= hb.x + hb.w && y >= hb.y && y <= hb.y + hb.h {
            return Some(i);
        }
    }
    None
}

unsafe extern "system" fn flyout_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_flyout(hwnd);
            0
        }
        WM_SHOWWINDOW if wparam == 0 => {
            KillTimer(hwnd, TIMER_REACTION);
            state().lock().unwrap_or_else(|e| e.into_inner()).reaction = None;
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_REDEEM_DONE => {
            let main_hwnd = state().lock().unwrap_or_else(|e| e.into_inner()).main_hwnd as HWND;
            // The forced fetch left a fresh result in the rate guard; the app-wide refresh picks it up.
            PostMessageW(main_hwnd, WM_APP_ACTION, ACT_RECHECK_AUTH, 0);
            SetTimer(hwnd, TIMER_REDEEM_MSG, (REDEEM_MSG_SECS * 1000) as u32, None);
            if IsWindowVisible(hwnd) != 0 {
                resize_to_fit(hwnd, false);
            }
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_CLAUDE_LOGIN_DONE => {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.claude_login_running = false;
            st.claude_login_failed = wparam == 0;
            let main_hwnd = st.main_hwnd as HWND;
            drop(st);
            PostMessageW(main_hwnd, WM_APP_ACTION, ACT_RECHECK_AUTH, 0);
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_ACTIVATE => {
            let low = (wparam & 0xFFFF) as u32;
            if low == WA_INACTIVE {
                let st = state().lock().unwrap_or_else(|e| e.into_inner());
                let keep = st.pinned || st.modal_open;
                drop(st);
                if !keep {
                    ShowWindow(hwnd, SW_HIDE);
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wparam == 0x1B {
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_MOUSELEAVE => {
            let changed = {
                let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                let ch = st.hover_idx.is_some();
                st.hover_idx = None;
                ch
            };
            if changed {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);

            let scale = dpi_scale(hwnd);
            let x = (lparam & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32 / scale;
            let (changed, is_btn) = {
                let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                let hit = hit_test(&st.hitboxes, x, y);
                let is_b = hit
                    .and_then(|i| st.hitboxes.get(i))
                    .map(|hb| !matches!(hb.action, HitAction::DragHeader))
                    .unwrap_or(false);
                let ch = st.hover_idx != hit;
                st.hover_idx = hit;
                (ch, is_b)
            };
            let cur = LoadCursorW(ptr::null_mut(), if is_btn { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            if changed {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let scale = dpi_scale(hwnd);
            let x = (lparam & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32 / scale;
            let (action, main_hwnd, pinned) = {
                let st = state().lock().unwrap_or_else(|e| e.into_inner());
                let act = hit_test(&st.hitboxes, x, y).map(|i| st.hitboxes[i].action.clone());
                (act, st.main_hwnd as HWND, st.pinned)
            };
            if let Some(act) = action {
                match act {
                    HitAction::DragHeader => {
                        if pinned {
                            ReleaseCapture();
                            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                        }
                    }
                    HitAction::Refresh => {
                        PostMessageW(main_hwnd, WM_APP_ACTION, ACT_REFRESH, 0);
                    }
                    HitAction::Pin => {
                        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                        st.pinned = !st.pinned;
                        drop(st);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    HitAction::Compact => {
                        PostMessageW(main_hwnd, WM_APP_ACTION, ACT_TOGGLE_COMPACT, 0);
                    }
                    HitAction::Settings => {
                        if !pinned {
                            ShowWindow(hwnd, SW_HIDE);
                        }
                        PostMessageW(main_hwnd, WM_APP_ACTION, ACT_OPEN_SETTINGS, 0);
                    }
                    HitAction::Providers => {
                        if !pinned {
                            ShowWindow(hwnd, SW_HIDE);
                        }
                        PostMessageW(main_hwnd, WM_APP_ACTION, ACT_OPEN_PROVIDERS, 0);
                    }
                    HitAction::Quit => {
                        PostMessageW(main_hwnd, WM_APP_ACTION, ACT_QUIT, 0);
                    }
                    HitAction::React(pid) => {
                        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                        let next = st.next_reaction.entry(pid.clone()).or_default();
                        let line_index = *next;
                        *next = (line_index + 1) % reactions::COUNT;
                        st.reaction = Some(Reaction {
                            provider_id: pid,
                            line_index,
                            started: Instant::now(),
                        });
                        drop(st);
                        SetTimer(hwnd, TIMER_REACTION, 16, None);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    HitAction::ClaudeLogin => {
                        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                        if !st.claude_login_running {
                            st.claude_login_running = true;
                            st.claude_login_failed = false;
                            let window = hwnd as usize;
                            std::thread::spawn(move || {
                                let signed_in = providers::launch_claude_login()
                                    .and_then(|mut child| child.wait())
                                    .is_ok_and(|status| status.success());
                                PostMessageW(window as HWND, WM_CLAUDE_LOGIN_DONE, signed_in as WPARAM, 0);
                            });
                        }
                        drop(st);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    HitAction::RedeemReset(pid) => {
                        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                        let credit = st.results.iter()
                            .find(|p| p.provider_id == pid)
                            .and_then(|p| p.reset_credits.as_ref())
                            .and_then(|c| c.next_id.clone());
                        if st.redeem_running.contains(&pid) || st.modal_open {
                            return 0;
                        }
                        let Some(credit) = credit else { return 0 };
                        let settings = st.settings.clone();
                        st.modal_open = true;
                        drop(st);
                        let body = crate::gfx::to_wide(i18n::pick(
                            "This uses one credit and clears the current limit windows. It cannot be undone.",
                            "Bir hak kullanılacak ve mevcut limit pencereleri sıfırlanacak. Geri alınamaz.",
                        ));
                        let title = crate::gfx::to_wide(i18n::pick("Use a reset credit?", "Sıfırlama hakkı kullanılsın mı?"));
                        let answer = MessageBoxW(hwnd, body.as_ptr(), title.as_ptr(), MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2);
                        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                        st.modal_open = false;
                        // A refresh may have changed the next credit while the dialog was open;
                        // only send the one the user confirmed.
                        let still_next = st.results.iter()
                            .find(|p| p.provider_id == pid)
                            .and_then(|p| p.reset_credits.as_ref())
                            .and_then(|c| c.next_id.as_deref())
                            == Some(credit.as_str());
                        if answer != IDOK || !still_next || !st.redeem_running.insert(pid.clone()) {
                            return 0;
                        }
                        drop(st);
                        if IsWindowVisible(hwnd) != 0 {
                            resize_to_fit(hwnd, false);
                        }
                        let window = hwnd as usize;
                        std::thread::spawn(move || {
                            let outcome = crate::reset_credits::redeem(&pid, &credit);
                            let fresh = providers::fetch_single_forced(&pid, &settings);
                            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                            st.redeem_running.remove(&pid);
                            st.redeem_message = Some((pid.clone(), outcome.message(), Instant::now()));
                            if let Some(slot) = st.results.iter_mut().find(|p| p.provider_id == pid) {
                                *slot = fresh;
                            }
                            drop(st);
                            PostMessageW(window as HWND, WM_REDEEM_DONE, 0, 0);
                        });
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    HitAction::ToggleExpand(pid) => {
                        {
                            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                            if !st.expanded.remove(&pid) {
                                st.expanded.insert(pid);
                            }
                        }
                        resize_to_fit(hwnd, false);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    HitAction::ToggleAgGemini => {
                        PostMessageW(main_hwnd, WM_APP_ACTION, ACT_TOGGLE_AG_GEMINI, 0);
                    }
                    HitAction::ToggleAgClaude => {
                        PostMessageW(main_hwnd, WM_APP_ACTION, ACT_TOGGLE_AG_CLAUDE, 0);
                    }
                    HitAction::CopySummary(pid) => {
                        let summary = {
                            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                            let txt = st
                                .results
                                .iter()
                                .find(|r| r.provider_id == pid)
                                .map(|p| build_copy_summary(p, &st.settings))
                                .unwrap_or_default();
                            st.copied_provider = Some(pid);
                            txt
                        };
                        if !summary.is_empty() {
                            copy_to_clipboard(&summary);
                            SetTimer(hwnd, TIMER_COPIED, 1400, None);
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            {
                let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                let max_body = MAX_FLYOUT_H - HEADER_H - FOOTER_H;
                if st.content_h > max_body {
                    let max_scroll = st.content_h - max_body;
                    st.scroll_y = (st.scroll_y - (delta as f32 / 4.0)).clamp(0.0, max_scroll);
                }
            }
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_SHIMMER {
                let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                st.shimmer_phase = (st.shimmer_phase + 0.045) % 1.0;
                drop(st);
                InvalidateRect(hwnd, ptr::null(), 0);
            } else if wparam == TIMER_REDEEM_MSG {
                KillTimer(hwnd, TIMER_REDEEM_MSG);
                if IsWindowVisible(hwnd) != 0 {
                    resize_to_fit(hwnd, false); // the message row is gone
                }
                InvalidateRect(hwnd, ptr::null(), 0);
            } else if wparam == TIMER_COPIED {
                KillTimer(hwnd, TIMER_COPIED);
                let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                st.copied_provider = None;
                drop(st);
                InvalidateRect(hwnd, ptr::null(), 0);
            } else if wparam == TIMER_REACTION {
                let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                let elapsed = st.reaction.as_ref().map_or(REACTION_MS, |r| {
                    r.started.elapsed().as_millis().min(REACTION_MS as u128) as u64
                });
                if elapsed == REACTION_MS {
                    KillTimer(hwnd, TIMER_REACTION);
                    st.reaction = None;
                } else if elapsed >= SHAKE_MS {
                    SetTimer(hwnd, TIMER_REACTION, (REACTION_MS - elapsed) as u32, None);
                }
                drop(st);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
