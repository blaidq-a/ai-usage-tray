use crate::gfx::{
    apply_win11_rounded_corners, bar_color_for_remaining, copy_to_clipboard, is_valid_hwnd,
    status_color, to_wide, Align, Canvas, ThemeColors,
};
use crate::i18n;
use crate::models::{AppSettings, LocalUsageStats, ProviderUsage};
use chrono::Utc;
use std::collections::HashSet;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, SelectObject, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetCursorPos, GetWindowRect, IsWindowVisible,
    LoadCursorW, MoveWindow, PostMessageW, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, KillTimer, CS_HREDRAW, CS_VREDRAW, HTCAPTION,
    HWND_TOPMOST, IDC_ARROW, IDC_HAND, SWP_NOACTIVATE, SW_HIDE, SW_SHOW,
    WA_INACTIVE, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_APP_ACTION: u32 = 0x8000 + 20;
pub const ACT_REFRESH: usize = 1;
pub const ACT_OPEN_SETTINGS: usize = 2;
pub const ACT_OPEN_PROVIDERS: usize = 3;
pub const ACT_TOGGLE_COMPACT: usize = 4;
pub const ACT_TOGGLE_AG_GEMINI: usize = 5;
pub const ACT_TOGGLE_AG_CLAUDE: usize = 6;
pub const ACT_QUIT: usize = 7;

const FLYOUT_W: i32 = 340;
const MAX_FLYOUT_H: i32 = 620;
const HEADER_H: i32 = 44;
const FOOTER_H: i32 = 36;
const TIMER_SHIMMER: usize = 201;
const TIMER_COPIED: usize = 202;

#[derive(Clone)]
enum HitAction {
    Refresh,
    Pin,
    Compact,
    Settings,
    Providers,
    Quit,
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
    scroll_y: i32,
    content_h: i32,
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
            scroll_y: 0,
            content_h: 200,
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
            -2000,
            -2000,
            FLYOUT_W,
            240,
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
        st.is_refreshing = is_refreshing;
        if !is_refreshing && !results.is_empty() {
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
                SetTimer(hwnd, TIMER_SHIMMER, 35, None);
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

fn measure_content_height(st: &FlyoutState) -> i32 {
    if st.results.is_empty() {
        return 110;
    }
    let mut y = 8;
    for (idx, p) in st.results.iter().enumerate() {
        if idx > 0 {
            y += 10; // divider + gap
        }
        y += 30; // provider header row

        if p.buckets.is_empty() {
            y += 26;
        } else {
            let mut last_group = String::new();
            for b in &p.buckets {
                if !b.group_key.is_empty() && b.group_key != last_group {
                    last_group = b.group_key.clone();
                    y += 22;
                }
                y += 24; // bar row
                if !st.settings.compact_mode {
                    let has_reset = b.resets_at_utc.is_some();
                    let has_warn = st.settings.show_pace_warnings && b.format_pace_warning().is_some();
                    if has_reset || b.detail_text.is_some() {
                        y += 16;
                    }
                    if has_warn {
                        y += 17;
                    }
                }
            }
        }

        if let Some(err) = &p.error_message {
            if !err.is_empty() {
                y += 20;
            }
        }
        if let Some(extra) = &p.extra_summary {
            if !extra.is_empty() && !st.settings.compact_mode {
                y += 18;
            }
        }

        if st.expanded.contains(&p.provider_id) {
            y += 10;
            if p.provider_id == "antigravity" {
                y += 32; // filter chips
            }
            if let Some(ls) = &p.local_stats {
                if ls.has_data && st.settings.show_local_stats {
                    y += 24; // today/week summary
                    y += 66; // 7-day bar chart
                    if !ls.top_models.is_empty() {
                        y += 18;
                    }
                }
            }
            y += 30; // copy / settings row
        }
    }
    y + 10
}

unsafe fn resize_to_fit(hwnd: HWND, reposition_at_cursor: bool) {
    let (content_h, win_h, pinned) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let ch = measure_content_height(&st);
        st.content_h = ch;
        let max_body = MAX_FLYOUT_H - HEADER_H - FOOTER_H;
        let clamped_body = ch.clamp(80, max_body);
        if ch <= max_body {
            st.scroll_y = 0;
        } else {
            st.scroll_y = st.scroll_y.clamp(0, ch - max_body);
        }
        (ch, HEADER_H + clamped_body + FOOTER_H, st.pinned)
    };
    let _ = content_h;

    if reposition_at_cursor && !pinned {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(hmon, &mut mi);
        let wa = mi.rcWork;

        let margin = 12;
        let mut x = pt.x - FLYOUT_W / 2;
        let mut y = wa.bottom - win_h - margin;

        // If cursor is near top taskbar, anchor below top
        if pt.y < wa.top + 80 {
            y = wa.top + margin;
        }

        x = x.clamp(wa.left + margin, (wa.right - FLYOUT_W - margin).max(wa.left + margin));
        y = y.clamp(wa.top + margin, (wa.bottom - win_h - margin).max(wa.top + margin));

        SetWindowPos(hwnd, HWND_TOPMOST, x, y, FLYOUT_W, win_h, SWP_NOACTIVATE);
    } else {
        let mut rc: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut rc);
        let old_bottom = rc.bottom;
        let new_top = if pinned {
            rc.top
        } else {
            (old_bottom - win_h).max(12)
        };
        MoveWindow(hwnd, rc.left, new_top, FLYOUT_W, win_h, 1);
    }
}

fn build_copy_summary(p: &ProviderUsage, settings: &AppSettings) -> String {
    let mut lines = Vec::new();
    let title = match &p.plan_tag {
        Some(tag) => format!("{} ({}) — {}", p.provider_name, tag, i18n::status_display(&p.status_code)),
        None => format!("{} — {}", p.provider_name, i18n::status_display(&p.status_code)),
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
                LocalUsageStats::format_usd(ls.today_cost_usd),
                LocalUsageStats::format_tokens(ls.week_tokens),
                LocalUsageStats::format_usd(ls.week_cost_usd),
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
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 0 || h <= 0 {
            EndPaint(hwnd, &ps);
            return;
        }

        let mem_dc = CreateCompatibleDC(hdc);
        let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp = SelectObject(mem_dc, mem_bmp);

        if let Some(c) = Canvas::from_hdc(mem_dc) {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            let th = ThemeColors::for_mode(&st.settings.theme_mode);
            let mut hits: Vec<HitBox> = Vec::new();
            let hover_idx = st.hover_idx;

            c.clear(th.bg);

            // ---------------- BODY (scrolled area) ----------------
            let body_top = HEADER_H as f32;
            let body_bottom = (h - FOOTER_H) as f32;
            let mut y = body_top + 8.0 - st.scroll_y as f32;

            if st.results.is_empty() {
                c.draw_text(
                    i18n::pick("Loading usage data...", "Kullanım verileri yükleniyor..."),
                    16.0,
                    body_top + 28.0,
                    (w - 32) as f32,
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
                        y += 4.0;
                        if y >= body_top - 4.0 && y <= body_bottom + 4.0 {
                            c.draw_line(14.0, y, (w - 14) as f32, y, th.border, 1.0);
                        }
                        y += 6.0;
                    }

                    // Provider header row (clickable to expand/collapse)
                    let hdr_y = y;
                    let hdr_h = 28.0;
                    if hdr_y + hdr_h >= body_top && hdr_y <= body_bottom {
                        let hit_i = hits.len();
                        let is_hov = hover_idx == Some(hit_i);
                        if is_hov {
                            c.fill_round_rect(8.0, hdr_y, (w - 16) as f32, hdr_h, 6.0, th.surface);
                        }
                        hits.push(HitBox {
                            x: 8.0,
                            y: hdr_y,
                            w: (w - 16) as f32,
                            h: hdr_h,
                            action: HitAction::ToggleExpand(p.provider_id.clone()),
                        });

                        c.draw_icon(&p.provider_id, 14, (hdr_y + 5.0) as i32, 18);
                        c.draw_text(
                            &p.provider_name,
                            38.0,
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
                            let px = 38.0 + nw + 6.0;
                            let tw = c.measure_text_width(tag, 10.0, true) + 12.0;
                            c.fill_round_rect(px, hdr_y + 5.0, tw, 18.0, 4.0, th.surface);
                            c.stroke_round_rect(px, hdr_y + 5.0, tw, 18.0, 4.0, th.border, 1.0);
                            c.draw_text(
                                tag,
                                px,
                                hdr_y + 5.0,
                                tw,
                                18.0,
                                10.0,
                                true,
                                th.muted,
                                Align::Center,
                            );
                        }

                        // Status dot + label + chevron on right
                        let scol = status_color(&p.status_code, &th);
                        let stxt = i18n::status_display(&p.status_code);
                        let sw = c.measure_text_width(&stxt, 11.0, false);
                        let chev = if expanded_clone.contains(&p.provider_id) {
                            "▴"
                        } else {
                            "▾"
                        };
                        c.draw_text(
                            chev,
                            (w - 26) as f32,
                            hdr_y,
                            14.0,
                            hdr_h,
                            10.0,
                            false,
                            th.dim,
                            Align::Center,
                        );
                        c.draw_text(
                            &stxt,
                            (w - 30) as f32 - sw - 4.0,
                            hdr_y,
                            sw + 4.0,
                            hdr_h,
                            11.0,
                            false,
                            scol,
                            Align::Right,
                        );
                        c.fill_circle(
                            (w - 30) as f32 - sw - 10.0,
                            hdr_y + hdr_h / 2.0,
                            3.0,
                            scol,
                        );
                    }
                    y += 30.0;

                    // Buckets
                    if p.buckets.is_empty() {
                        if y + 24.0 >= body_top && y <= body_bottom {
                            let msg = p
                                .error_message
                                .as_deref()
                                .unwrap_or(i18n::pick("No quota data", "Kota verisi yok"));
                            c.draw_text(
                                msg,
                                16.0,
                                y,
                                (w - 32) as f32,
                                22.0,
                                11.0,
                                false,
                                th.muted,
                                Align::Left,
                            );
                        }
                        y += 26.0;
                    } else {
                        let mut last_group = String::new();
                        for b in &p.buckets {
                            if !b.group_key.is_empty() && b.group_key != last_group {
                                last_group = b.group_key.clone();
                                if y + 20.0 >= body_top && y <= body_bottom {
                                    let gcol = if b.group_key.to_lowercase().contains("gemini") {
                                        th.blue
                                    } else {
                                        th.accent
                                    };
                                    let glbl = i18n::group_display(&b.group_key);
                                    c.fill_circle(19.0, y + 10.0, 3.0, gcol);
                                    c.draw_text(
                                        &glbl,
                                        28.0,
                                        y,
                                        180.0,
                                        20.0,
                                        11.0,
                                        false,
                                        th.muted,
                                        Align::Left,
                                    );
                                    let gw = c.measure_text_width(&glbl, 11.0, false);
                                    let lx = (28.0 + gw + 8.0).min((w - 20) as f32);
                                    c.draw_line(lx, y + 10.0, (w - 14) as f32, y + 10.0, th.border, 1.0);
                                }
                                y += 22.0;
                            }

                            // Bar row
                            if y + 24.0 >= body_top && y <= body_bottom {
                                let rem = b.remaining_pct();
                                let show_used = settings_clone.show_used_instead_of_remaining;
                                let display_pct = if show_used { b.utilization_pct } else { rem };
                                let fill_frac = (display_pct / 100.0) as f32;
                                let bcol = bar_color_for_remaining(rem, &th);
                                let pace = if settings_clone.show_pace_markers {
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
                                    16.0,
                                    y,
                                    32.0,
                                    22.0,
                                    11.5,
                                    true,
                                    th.muted,
                                    Align::Left,
                                );

                                let bar_x = 52.0;
                                let bar_w = (w - 52 - 96) as f32;
                                c.draw_progress_bar(
                                    bar_x,
                                    y + 8.0,
                                    bar_w,
                                    6.0,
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
                                let pct_col = if rem <= 10.0 {
                                    th.red
                                } else if rem <= 25.0 {
                                    th.amber
                                } else {
                                    th.text
                                };
                                c.draw_text(
                                    &pct_str,
                                    (w - 92) as f32,
                                    y,
                                    44.0,
                                    22.0,
                                    12.5,
                                    true,
                                    pct_col,
                                    Align::Right,
                                );
                                c.draw_text(
                                    unit,
                                    (w - 46) as f32,
                                    y + 1.0,
                                    32.0,
                                    20.0,
                                    10.5,
                                    false,
                                    th.dim,
                                    Align::Left,
                                );
                            }
                            y += 24.0;

                            if !settings_clone.compact_mode {
                                let reset_txt = b.format_reset_countdown(settings_clone.show_clock_in_reset);
                                let sub = if !reset_txt.is_empty() {
                                    reset_txt
                                } else {
                                    b.detail_text.clone().unwrap_or_default()
                                };
                                if !sub.is_empty() {
                                    if y + 16.0 >= body_top && y <= body_bottom {
                                        c.draw_text(
                                            &sub,
                                            52.0,
                                            y - 2.0,
                                            (w - 68) as f32,
                                            16.0,
                                            10.0,
                                            false,
                                            th.dim,
                                            Align::Left,
                                        );
                                    }
                                    y += 16.0;
                                }
                                if settings_clone.show_pace_warnings {
                                    if let Some(warn) = b.format_pace_warning() {
                                        if y + 17.0 >= body_top && y <= body_bottom {
                                            c.draw_text(
                                                &format!("▲ {}", warn),
                                                52.0,
                                                y - 2.0,
                                                (w - 68) as f32,
                                                16.0,
                                                10.0,
                                                false,
                                                th.amber,
                                                Align::Left,
                                            );
                                        }
                                        y += 17.0;
                                    }
                                }
                            }
                        }

                        if let Some(err) = &p.error_message {
                            if !err.is_empty() {
                                if y + 20.0 >= body_top && y <= body_bottom {
                                    c.draw_text(
                                        &format!("▲ {}", err),
                                        16.0,
                                        y,
                                        (w - 32) as f32,
                                        18.0,
                                        10.5,
                                        false,
                                        th.amber,
                                        Align::Left,
                                    );
                                }
                                y += 20.0;
                            }
                        }
                    }

                    if let Some(extra) = &p.extra_summary {
                        if !extra.is_empty() && !settings_clone.compact_mode {
                            if y + 18.0 >= body_top && y <= body_bottom {
                                c.draw_text(
                                    extra,
                                    16.0,
                                    y,
                                    (w - 32) as f32,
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

                    // Expandable drawer
                    if expanded_clone.contains(&p.provider_id) {
                        y += 6.0;
                        let drawer_start = y;
                        let mut drawer_h = 34.0;
                        if p.provider_id == "antigravity" {
                            drawer_h += 32.0;
                        }
                        if let Some(ls) = &p.local_stats {
                            if ls.has_data && settings_clone.show_local_stats {
                                drawer_h += 90.0;
                                if !ls.top_models.is_empty() {
                                    drawer_h += 18.0;
                                }
                            }
                        }
                        if drawer_start + drawer_h >= body_top && drawer_start <= body_bottom {
                            c.fill_round_rect(
                                12.0,
                                drawer_start,
                                (w - 24) as f32,
                                drawer_h,
                                8.0,
                                th.card,
                            );
                            c.stroke_round_rect(
                                12.0,
                                drawer_start,
                                (w - 24) as f32,
                                drawer_h,
                                8.0,
                                th.border,
                                1.0,
                            );
                        }

                        y += 6.0;

                        if p.provider_id == "antigravity" {
                            if y + 26.0 >= body_top && y <= body_bottom {
                                let chips = [
                                    (
                                        i18n::pick("Gemini", "Gemini"),
                                        settings_clone.antigravity_show_gemini,
                                        th.blue,
                                        HitAction::ToggleAgGemini,
                                        20.0_f32,
                                        84.0_f32,
                                    ),
                                    (
                                        i18n::pick("Claude & GPT", "Claude & GPT"),
                                        settings_clone.antigravity_show_claude_gpt,
                                        th.accent,
                                        HitAction::ToggleAgClaude,
                                        110.0_f32,
                                        112.0_f32,
                                    ),
                                ];
                                for (lbl, active, dot_col, act, cx, cw) in chips {
                                    let bg = if active { th.surface_hover } else { th.bg };
                                    let brd = if active { dot_col } else { th.border };
                                    c.fill_round_rect(cx, y, cw, 24.0, 6.0, bg);
                                    c.stroke_round_rect(cx, y, cw, 24.0, 6.0, brd, 1.0);
                                    c.fill_circle(
                                        cx + 11.0,
                                        y + 12.0,
                                        3.0,
                                        if active { dot_col } else { th.dim },
                                    );
                                    c.draw_text(
                                        lbl,
                                        cx + 18.0,
                                        y,
                                        cw - 22.0,
                                        24.0,
                                        10.5,
                                        active,
                                        if active { th.text } else { th.dim },
                                        Align::Left,
                                    );
                                    hits.push(HitBox {
                                        x: cx,
                                        y,
                                        w: cw,
                                        h: 24.0,
                                        action: act,
                                    });
                                }
                            }
                            y += 32.0;
                        }

                        if let Some(ls) = &p.local_stats {
                            if ls.has_data && settings_clone.show_local_stats {
                                if y + 22.0 >= body_top && y <= body_bottom {
                                    let left_txt = if ls.is_token_based {
                                        format!(
                                            "{}: {} ({})",
                                            i18n::pick("Today", "Bugün"),
                                            LocalUsageStats::format_tokens(ls.today_tokens),
                                            LocalUsageStats::format_usd(ls.today_cost_usd)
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
                                            LocalUsageStats::format_usd(ls.week_cost_usd)
                                        )
                                    } else {
                                        format!(
                                            "7d: {} {}",
                                            ls.week_events,
                                            i18n::pick("runs", "işlem")
                                        )
                                    };
                                    c.draw_text(&left_txt, 20.0, y, 160.0, 20.0, 10.5, true, th.text, Align::Left);
                                    c.draw_text(
                                        &right_txt,
                                        170.0,
                                        y,
                                        (w - 190) as f32,
                                        20.0,
                                        10.5,
                                        false,
                                        th.muted,
                                        Align::Right,
                                    );
                                }
                                y += 24.0;

                                if y + 60.0 >= body_top && y <= body_bottom {
                                    c.draw_7day_chart(20.0, y, (w - 40) as f32, 60.0, ls, &th);
                                }
                                y += 66.0;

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
                                            20.0,
                                            y,
                                            (w - 40) as f32,
                                            16.0,
                                            9.5,
                                            false,
                                            th.dim,
                                            Align::Left,
                                        );
                                    }
                                    y += 18.0;
                                }
                            }
                        }

                        // Copy & Settings row
                        if y + 24.0 >= body_top && y <= body_bottom {
                            let is_copied = copied_clone.as_deref() == Some(&p.provider_id);
                            let copy_lbl = if is_copied {
                                i18n::pick("✓ Copied", "✓ Kopyalandı")
                            } else {
                                i18n::pick("Copy summary", "Özeti kopyala")
                            };
                            let copy_idx = hits.len();
                            c.fill_round_rect(
                                20.0,
                                y,
                                108.0,
                                22.0,
                                5.0,
                                if hover_idx == Some(copy_idx) {
                                    th.surface_hover
                                } else {
                                    th.surface
                                },
                            );
                            c.draw_text(
                                copy_lbl,
                                20.0,
                                y,
                                108.0,
                                22.0,
                                10.5,
                                false,
                                if is_copied { th.green } else { th.text },
                                Align::Center,
                            );
                            hits.push(HitBox {
                                x: 20.0,
                                y,
                                w: 108.0,
                                h: 22.0,
                                action: HitAction::CopySummary(p.provider_id.clone()),
                            });

                            let set_idx = hits.len();
                            c.draw_text(
                                i18n::pick("Configure →", "Ayarla →"),
                                (w - 110) as f32,
                                y,
                                90.0,
                                22.0,
                                10.5,
                                false,
                                if hover_idx == Some(set_idx) {
                                    th.text
                                } else {
                                    th.muted
                                },
                                Align::Right,
                            );
                            hits.push(HitBox {
                                x: (w - 110) as f32,
                                y,
                                w: 90.0,
                                h: 22.0,
                                action: HitAction::Settings,
                            });
                        }
                        y += 28.0;
                    }
                }
            }

            // ---------------- HEADER (painted over scrolled body) ----------------
            c.fill_rect(0.0, 0.0, w as f32, HEADER_H as f32, th.bg);
            c.draw_line(0.0, (HEADER_H - 1) as f32, w as f32, (HEADER_H - 1) as f32, th.border, 1.0);

            if st.is_refreshing {
                let bar_w = 84.0;
                let bx = (st.shimmer_phase * (w as f32 + bar_w)) - bar_w;
                c.fill_rect(bx, (HEADER_H - 2) as f32, bar_w, 2.0, th.accent);
            }

            c.draw_icon("app", 14, 12, 20);
            c.draw_text("AI Usage", 40.0, 0.0, 90.0, HEADER_H as f32, 13.5, true, th.text, Align::Left);

            // Drag header region (for pinned HUD mode)
            hits.push(HitBox {
                x: 0.0,
                y: 0.0,
                w: 180.0,
                h: HEADER_H as f32,
                action: HitAction::DragHeader,
            });

            let ago = format_ago(st.last_updated_utc);
            c.draw_text(&ago, 132.0, 0.0, 74.0, HEADER_H as f32, 10.5, false, th.dim, Align::Right);

            // 4 header icon buttons: Refresh, Pin, Compact, Settings
            let btns = [
                ("↻", HitAction::Refresh, false),
                ("📌", HitAction::Pin, st.pinned),
                ("☰", HitAction::Compact, st.settings.compact_mode),
                ("⚙", HitAction::Settings, false),
            ];
            let mut bx = (w - 14 - 4 * 28) as f32;
            for (sym, act, active) in btns {
                let idx = hits.len();
                let hov = hover_idx == Some(idx);
                if hov || active {
                    c.fill_round_rect(
                        bx,
                        9.0,
                        26.0,
                        26.0,
                        6.0,
                        if active { th.surface_hover } else { th.surface },
                    );
                }
                c.draw_text(
                    sym,
                    bx,
                    9.0,
                    26.0,
                    26.0,
                    12.5,
                    false,
                    if active { th.accent } else if hov { th.text } else { th.muted },
                    Align::Center,
                );
                hits.push(HitBox {
                    x: bx,
                    y: 9.0,
                    w: 26.0,
                    h: 26.0,
                    action: act,
                });
                bx += 28.0;
            }

            // ---------------- FOOTER (painted over scrolled body) ----------------
            let fy = (h - FOOTER_H) as f32;
            c.fill_rect(0.0, fy, w as f32, FOOTER_H as f32, th.bg);
            c.draw_line(0.0, fy, w as f32, fy, th.border, 1.0);

            let enabled_cnt = st.settings.providers.iter().filter(|p| p.enabled).count();
            let meta = if i18n::is_tr() {
                format!("{}dk oto · {} servis", st.settings.refresh_interval_minutes, enabled_cnt)
            } else {
                format!("{}m auto · {} services", st.settings.refresh_interval_minutes, enabled_cnt)
            };
            c.draw_text(&meta, 14.0, fy, 155.0, FOOTER_H as f32, 10.5, false, th.dim, Align::Left);

            let prov_idx = hits.len();
            let prov_lbl = i18n::pick("+ Providers", "+ Sağlayıcılar");
            c.draw_text(
                prov_lbl,
                (w - 148) as f32,
                fy,
                88.0,
                FOOTER_H as f32,
                11.0,
                false,
                if hover_idx == Some(prov_idx) { th.text } else { th.muted },
                Align::Right,
            );
            hits.push(HitBox {
                x: (w - 148) as f32,
                y: fy,
                w: 88.0,
                h: FOOTER_H as f32,
                action: HitAction::Providers,
            });

            let quit_idx = hits.len();
            let quit_lbl = i18n::pick("Quit", "Çıkış");
            c.draw_text(
                quit_lbl,
                (w - 54) as f32,
                fy,
                40.0,
                FOOTER_H as f32,
                11.0,
                false,
                if hover_idx == Some(quit_idx) { th.red } else { th.dim },
                Align::Right,
            );
            hits.push(HitBox {
                x: (w - 54) as f32,
                y: fy,
                w: 40.0,
                h: FOOTER_H as f32,
                action: HitAction::Quit,
            });

            st.hitboxes = hits;
        }

        BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(mem_bmp);
        DeleteDC(mem_dc);
        EndPaint(hwnd, &ps);
    }
}

fn hit_test(hits: &[HitBox], x: f32, y: f32) -> Option<usize> {
    // Reverse order so header/footer buttons take priority over body items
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
        WM_ACTIVATE => {
            let low = (wparam & 0xFFFF) as u32;
            if low == WA_INACTIVE {
                let pinned = state().lock().unwrap_or_else(|e| e.into_inner()).pinned;
                if !pinned {
                    ShowWindow(hwnd, SW_HIDE);
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wparam == 0x1B {
                // ESC
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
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
            windows_sys::Win32::UI::WindowsAndMessaging::SetCursor(cur);
            if changed {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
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
                    st.scroll_y = (st.scroll_y - (delta as i32 / 4)).clamp(0, max_scroll);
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
            } else if wparam == TIMER_COPIED {
                KillTimer(hwnd, TIMER_COPIED);
                let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                st.copied_provider = None;
                drop(st);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
