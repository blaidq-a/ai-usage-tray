use crate::gfx::{
    apply_win11_rounded_corners, dpi_scale, is_valid_hwnd, read_clipboard, rgb, status_color,
    to_wide, with_alpha, Align, Canvas, ThemeColors,
};
use crate::i18n;
use crate::models::{save_settings, AppSettings, ProviderUsage};
use crate::providers;
use std::collections::HashMap;
use std::ptr;
use std::sync::{Mutex, OnceLock};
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
    CreateWindowExW, DefWindowProcW, GetClientRect, GetCursorPos, LoadCursorW, LoadIconW,
    PostMessageW, RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowPos,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, HTCAPTION, IDC_ARROW, IDC_HAND, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCLBUTTONDOWN,
    WM_PAINT, WNDCLASSW, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

pub const WM_APP_SETTINGS_CHANGED: u32 = 0x8000 + 21;
const WM_TEST_DONE: u32 = 0x8000 + 22;

const WIN_W: f32 = 572.0;
const WIN_H: f32 = 576.0;
const HEADER_H: f32 = 48.0;
const TABS_H: f32 = 40.0;
const FOOTER_H: f32 = 48.0;

#[derive(Clone)]
enum SAction {
    DragHeader,
    Close,
    Tab(usize),
    SetLang(String),
    SetTheme(String),
    SetRefresh(u32),
    SetShowUsed(bool),
    ToggleCompact,
    TogglePaceMarkers,
    TogglePaceWarnings,
    ToggleLocalStats,
    ToggleAutoUpdatePricing,
    ToggleClockReset,
    ToggleHotkey,
    ToggleStartup,
    ToggleProvider(String),
    MoveProviderUp(usize),
    MoveProviderDown(usize),
    ToggleAgGemini,
    ToggleAgClaude,
    LoginProvider(String),
    TestProvider(String),
    PasteToken(String),
    ClearToken(String),
    SetTrayMode(String),
    ToggleNotifyLow,
    SetThreshold(u32),
    ToggleNotifyReset,
}

#[derive(Clone)]
struct Hit {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    action: SAction,
}

struct SettingsState {
    hwnd: usize,
    main_hwnd: usize,
    settings: AppSettings,
    active_tab: usize,
    hover_idx: Option<usize>,
    hits: Vec<Hit>,
    test_status: HashMap<String, (String, String)>,
}

static SSTATE: OnceLock<Mutex<SettingsState>> = OnceLock::new();

fn sstate() -> &'static Mutex<SettingsState> {
    SSTATE.get_or_init(|| {
        Mutex::new(SettingsState {
            hwnd: 0,
            main_hwnd: 0,
            settings: AppSettings::default(),
            active_tab: 0,
            hover_idx: None,
            hits: Vec::new(),
            test_status: HashMap::new(),
        })
    })
}

fn provider_status(result: &ProviderUsage) -> String {
    result.error_message.clone().unwrap_or_else(|| i18n::status_display(&result.status_code))
}

pub fn sync_from_main(settings: &AppSettings, results: &[ProviderUsage]) {
    sstate().lock().unwrap_or_else(|e| e.into_inner()).settings = settings.clone();
    sync_results_from_main(results);
}

pub fn sync_results_from_main(results: &[ProviderUsage]) {
    let hwnd = {
        let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
        for r in results {
            st.test_status.insert(
                r.provider_id.clone(),
                (r.status_code.clone(), provider_status(r)),
            );
        }
        st.hwnd as HWND
    };
    if is_valid_hwnd(hwnd) {
        unsafe {
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub fn open_settings(
    main_hwnd: HWND,
    settings: &AppSettings,
    results: &[ProviderUsage],
    tab: usize,
) {
    let existing = {
        let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
        st.main_hwnd = main_hwnd as usize;
        st.settings = settings.clone();
        st.active_tab = tab.min(3);
        for r in results {
            st.test_status.insert(
                r.provider_id.clone(),
                (r.status_code.clone(), provider_status(r)),
            );
        }
        st.hwnd as HWND
    };

    unsafe {
        if is_valid_hwnd(existing) {
            let th = ThemeColors::for_mode(&settings.theme_mode);
            apply_win11_rounded_corners(existing, th.border_ref);
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
            InvalidateRect(existing, ptr::null(), 0);
            return;
        }

        let hinst = GetModuleHandleW(ptr::null());
        let cls = to_wide("AIUsageTray_SettingsClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: LoadIconW(hinst, 1usize as *const u16),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            to_wide("AI Usage Settings").as_ptr(),
            WS_POPUP,
            0,
            0,
            WIN_W as i32,
            WIN_H as i32,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );

        let scale = dpi_scale(hwnd);
        let pw = (WIN_W * scale).round() as i32;
        let ph = (WIN_H * scale).round() as i32;

        // Center on the active monitor where the cursor is
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(hmon, &mut mi);
        let wa = mi.rcWork;
        let x = wa.left + ((wa.right - wa.left) - pw) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - ph) / 2;
        SetWindowPos(hwnd, ptr::null_mut(), x, y, pw, ph, SWP_NOZORDER);

        let th = ThemeColors::for_mode(&settings.theme_mode);
        apply_win11_rounded_corners(hwnd, th.border_ref);

        {
            let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
            st.hwnd = hwnd as usize;
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

fn draw_segmented(
    c: &Canvas,
    hits: &mut Vec<Hit>,
    hov: Option<usize>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    items: &[(&str, bool, SAction)],
    th: &ThemeColors,
) {
    c.fill_round_rect(x, y, w, h, 8.0, th.card);
    c.stroke_round_rect(x, y, w, h, 8.0, th.border, 1.0);
    let sw = w / items.len() as f32;
    for (i, (lbl, active, act)) in items.iter().enumerate() {
        let bx = x + i as f32 * sw + 2.5;
        let bw = sw - 5.0;
        let idx = hits.len();
        let is_hov = hov == Some(idx);
        if *active {
            c.fill_round_rect(bx, y + 2.5, bw, h - 5.0, 6.0, th.surface_hover);
            c.stroke_round_rect(bx, y + 2.5, bw, h - 5.0, 6.0, th.border, 1.0);
        } else if is_hov {
            c.fill_round_rect(bx, y + 2.5, bw, h - 5.0, 6.0, th.surface);
        }
        c.draw_text(
            lbl,
            bx,
            y,
            bw,
            h,
            11.2,
            *active,
            if *active || is_hov { th.text } else { th.muted },
            Align::Center,
        );
        hits.push(Hit {
            x: bx,
            y,
            w: bw,
            h,
            action: act.clone(),
        });
    }
}

fn draw_toggle_row(
    c: &Canvas,
    hits: &mut Vec<Hit>,
    hov: Option<usize>,
    y: f32,
    w: f32,
    label: &str,
    checked: bool,
    act: SAction,
    th: &ThemeColors,
) {
    let idx = hits.len();
    let is_hov = hov == Some(idx);
    if is_hov {
        c.fill_round_rect(14.0, y - 1.0, w - 28.0, 30.0, 7.0, with_alpha(th.surface, 130));
    }
    c.draw_text(
        label,
        24.0,
        y,
        w - 94.0,
        28.0,
        12.0,
        false,
        th.text,
        Align::Left,
    );
    let tx = w - 62.0;
    c.draw_toggle(tx, y + 3.5, checked, is_hov, th);
    hits.push(Hit {
        x: 14.0,
        y: y - 1.0,
        w: w - 28.0,
        h: 30.0,
        action: act,
    });
}

fn draw_button(
    c: &Canvas,
    hits: &mut Vec<Hit>,
    hov: Option<usize>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    text_col: u32,
    accent_fill: bool,
    act: SAction,
    th: &ThemeColors,
) {
    let idx = hits.len();
    let is_hov = hov == Some(idx);
    if accent_fill {
        let bg = if is_hov { rgb(255, 132, 42) } else { th.accent };
        c.fill_round_rect(x, y, w, h, 7.0, bg);
    } else {
        c.fill_round_rect(
            x,
            y,
            w,
            h,
            7.0,
            if is_hov { th.surface_hover } else { th.surface },
        );
        c.stroke_round_rect(x, y, w, h, 7.0, th.border, 1.0);
    }
    c.draw_text(
        label,
        x,
        y,
        w,
        h,
        11.0,
        accent_fill,
        if is_hov && !accent_fill { th.text } else { text_col },
        Align::Center,
    );
    hits.push(Hit {
        x,
        y,
        w,
        h,
        action: act,
    });
}

fn paint_settings(hwnd: HWND) {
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
        let wf = pw as f32 / scale;
        let hf = ph as f32 / scale;

        let mem_dc = CreateCompatibleDC(hdc);
        let mem_bmp = CreateCompatibleBitmap(hdc, pw, ph);
        let old_bmp = SelectObject(mem_dc, mem_bmp);

        if let Some(c) = Canvas::from_hdc(mem_dc) {
            c.set_scale(scale);
            draw_settings_on_canvas(&c, wf, hf);
        }

        BitBlt(hdc, 0, 0, pw, ph, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(mem_bmp);
        DeleteDC(mem_dc);
        EndPaint(hwnd, &ps);
    }
}

pub fn render_demo_settings(settings: &AppSettings, tab: usize, path: &str) {
    {
        let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
        st.settings = settings.clone();
        st.active_tab = tab;
        st.hover_idx = None;
    }
    crate::gfx::render_canvas_to_bmp(WIN_W, WIN_H, 2.0, path, |c| {
        draw_settings_on_canvas(c, WIN_W, WIN_H);
    });
}

fn draw_settings_on_canvas(c: &Canvas, wf: f32, hf: f32) {
            let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
            let s = st.settings.clone();
            let tab = st.active_tab;
            let hov = st.hover_idx;
            let test_map = st.test_status.clone();
            let th = ThemeColors::for_mode(&s.theme_mode);
            let mut hits: Vec<Hit> = Vec::new();

            c.clear(th.bg);

            // Header
            c.draw_icon("app", 18.0, 13.0, 22.0);
            c.draw_text(
                i18n::pick("AI Usage — Settings", "AI Usage — Ayarlar"),
                48.0,
                0.0,
                320.0,
                HEADER_H,
                14.0,
                true,
                th.text,
                Align::Left,
            );
            hits.push(Hit {
                x: 0.0,
                y: 0.0,
                w: wf - 50.0,
                h: HEADER_H,
                action: SAction::DragHeader,
            });

            let close_i = hits.len();
            let close_hov = hov == Some(close_i);
            if close_hov {
                c.fill_round_rect(wf - 42.0, 10.0, 28.0, 28.0, 7.0, with_alpha(th.red, 36));
            }
            c.draw_icon_close(wf - 28.0, 24.0, if close_hov { th.red } else { th.muted });
            hits.push(Hit {
                x: wf - 42.0,
                y: 10.0,
                w: 28.0,
                h: 28.0,
                action: SAction::Close,
            });
            c.draw_line(0.0, HEADER_H - 0.5, wf, HEADER_H - 0.5, th.border_subtle, 1.0);

            // Tabs
            let tab_names = [
                i18n::pick("General", "Genel"),
                i18n::pick("Providers", "Sağlayıcılar"),
                i18n::pick("Connections", "Bağlantılar"),
                i18n::pick("Alerts & Icon", "Uyarılar & İkon"),
            ];
            let tw = (wf - 36.0) / 4.0;
            for (i, tname) in tab_names.iter().enumerate() {
                let tx = 18.0 + i as f32 * tw;
                let ty = HEADER_H;
                let active = tab == i;
                let idx = hits.len();
                let is_hov = hov == Some(idx);
                if is_hov && !active {
                    c.fill_round_rect(tx + 4.0, ty + 6.0, tw - 8.0, TABS_H - 12.0, 6.0, th.surface);
                }
                c.draw_text(
                    tname,
                    tx,
                    ty,
                    tw,
                    TABS_H,
                    12.0,
                    active,
                    if active || is_hov { th.text } else { th.muted },
                    Align::Center,
                );
                if active {
                    c.fill_round_rect(tx + 16.0, ty + TABS_H - 2.5, tw - 32.0, 2.5, 1.2, th.accent);
                }
                hits.push(Hit {
                    x: tx,
                    y: ty,
                    w: tw,
                    h: TABS_H,
                    action: SAction::Tab(i),
                });
            }
            let body_top = HEADER_H + TABS_H;
            c.draw_line(0.0, body_top, wf, body_top, th.border_subtle, 1.0);

            let mut y = body_top + 16.0;

            match tab {
                0 => {
                    // GENERAL
                    c.draw_text(i18n::pick("Language", "Dil"), 24.0, y, 160.0, 30.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        hov,
                        220.0,
                        y,
                        wf - 244.0,
                        30.0,
                        &[
                            ("English", !s.language.eq_ignore_ascii_case("tr"), SAction::SetLang("en".into())),
                            ("Türkçe", s.language.eq_ignore_ascii_case("tr"), SAction::SetLang("tr".into())),
                        ],
                        &th,
                    );
                    y += 40.0;

                    c.draw_text(i18n::pick("Theme", "Tema"), 24.0, y, 160.0, 30.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        hov,
                        220.0,
                        y,
                        wf - 244.0,
                        30.0,
                        &[
                            ("Charcoal", s.theme_mode == "charcoal", SAction::SetTheme("charcoal".into())),
                            ("OLED", s.theme_mode == "oled", SAction::SetTheme("oled".into())),
                            ("Glass", s.theme_mode == "glass", SAction::SetTheme("glass".into())),
                        ],
                        &th,
                    );
                    y += 40.0;

                    c.draw_text(i18n::pick("Auto-refresh", "Otomatik yenileme"), 24.0, y, 160.0, 30.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        hov,
                        220.0,
                        y,
                        wf - 244.0,
                        30.0,
                        &[
                            ("2m", s.refresh_interval_minutes == 2, SAction::SetRefresh(2)),
                            ("5m", s.refresh_interval_minutes == 5, SAction::SetRefresh(5)),
                            ("10m", s.refresh_interval_minutes == 10, SAction::SetRefresh(10)),
                            ("15m", s.refresh_interval_minutes == 15, SAction::SetRefresh(15)),
                        ],
                        &th,
                    );
                    y += 40.0;

                    c.draw_text(i18n::pick("Quota display", "Kota gösterimi"), 24.0, y, 160.0, 30.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        hov,
                        220.0,
                        y,
                        wf - 244.0,
                        30.0,
                        &[
                            (i18n::pick("Remaining", "Kalan"), !s.show_used_instead_of_remaining, SAction::SetShowUsed(false)),
                            (i18n::pick("Used", "Kullanılan"), s.show_used_instead_of_remaining, SAction::SetShowUsed(true)),
                        ],
                        &th,
                    );
                    y += 44.0;

                    c.draw_line(24.0, y - 6.0, wf - 24.0, y - 6.0, th.border_subtle, 1.0);
                    y += 2.0;

                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Compact flyout mode", "Kompakt panel modu"), s.compact_mode, SAction::ToggleCompact, &th);
                    y += 31.0;
                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Show pace markers on bars", "Çubuklarda hız işaretçisi göster"), s.show_pace_markers, SAction::TogglePaceMarkers, &th);
                    y += 31.0;
                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Show burn-rate warnings", "Erken tükenme uyarısı göster"), s.show_pace_warnings, SAction::TogglePaceWarnings, &th);
                    y += 31.0;
                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Show 7-day local usage stats", "7 günlük yerel kullanım grafiği"), s.show_local_stats, SAction::ToggleLocalStats, &th);
                    y += 31.0;
                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Auto-update model prices", "Fiyatları otomatik güncelle"), s.auto_update_pricing, SAction::ToggleAutoUpdatePricing, &th);
                    y += 31.0;
                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Show clock time in reset countdown", "Yenilenme saatini göster"), s.show_clock_in_reset, SAction::ToggleClockReset, &th);
                    y += 31.0;
                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Global hotkey (Ctrl+Alt+U)", "Global kısayol (Ctrl+Alt+U)"), s.enable_global_hotkey, SAction::ToggleHotkey, &th);
                    y += 31.0;
                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Start with Windows", "Windows ile başlat"), s.start_with_windows, SAction::ToggleStartup, &th);
                }
                1 => {
                    // PROVIDERS
                    for (idx, p) in s.providers.iter().enumerate() {
                        c.fill_round_rect(18.0, y, wf - 36.0, 42.0, 9.0, th.card);
                        c.stroke_round_rect(18.0, y, wf - 36.0, 42.0, 9.0, th.border_subtle, 1.0);
                        c.draw_icon(&p.id, 28.0, y + 11.0, 20.0);
                        c.draw_text(
                            providers::provider_display_name(&p.id),
                            56.0,
                            y + 4.0,
                            180.0,
                            18.0,
                            12.2,
                            true,
                            th.text,
                            Align::Left,
                        );
                        c.draw_text(
                            &providers::provider_auth_hint(&p.id),
                            56.0,
                            y + 22.0,
                            310.0,
                            15.0,
                            10.2,
                            false,
                            th.dim,
                            Align::Left,
                        );

                        // Up arrow button
                        let ux = wf - 126.0;
                        let u_idx = hits.len();
                        let u_hov = idx > 0 && hov == Some(u_idx);
                        if u_hov {
                            c.fill_round_rect(ux, y + 9.0, 24.0, 24.0, 6.0, th.surface);
                        }
                        c.draw_icon_arrow(
                            ux + 12.0,
                            y + 21.0,
                            true,
                            if idx > 0 {
                                if u_hov { th.text } else { th.muted }
                            } else {
                                th.border
                            },
                        );
                        if idx > 0 {
                            hits.push(Hit {
                                x: ux,
                                y: y + 9.0,
                                w: 24.0,
                                h: 24.0,
                                action: SAction::MoveProviderUp(idx),
                            });
                        }

                        // Down arrow button
                        let dx = wf - 98.0;
                        let d_idx = hits.len();
                        let d_hov = idx + 1 < s.providers.len() && hov == Some(d_idx);
                        if d_hov {
                            c.fill_round_rect(dx, y + 9.0, 24.0, 24.0, 6.0, th.surface);
                        }
                        c.draw_icon_arrow(
                            dx + 12.0,
                            y + 21.0,
                            false,
                            if idx + 1 < s.providers.len() {
                                if d_hov { th.text } else { th.muted }
                            } else {
                                th.border
                            },
                        );
                        if idx + 1 < s.providers.len() {
                            hits.push(Hit {
                                x: dx,
                                y: y + 9.0,
                                w: 24.0,
                                h: 24.0,
                                action: SAction::MoveProviderDown(idx),
                            });
                        }

                        let t_idx = hits.len();
                        c.draw_toggle(wf - 66.0, y + 10.5, p.enabled, hov == Some(t_idx), &th);
                        hits.push(Hit {
                            x: wf - 70.0,
                            y: y + 7.0,
                            w: 46.0,
                            h: 28.0,
                            action: SAction::ToggleProvider(p.id.clone()),
                        });
                        y += 47.0;
                    }

                    // Antigravity model groups card
                    y += 4.0;
                    c.fill_round_rect(18.0, y, wf - 36.0, 68.0, 9.0, th.card);
                    c.stroke_round_rect(18.0, y, wf - 36.0, 68.0, 9.0, th.border_subtle, 1.0);
                    c.draw_text(
                        i18n::pick("Antigravity Model Groups", "Antigravity Model Grupları"),
                        28.0,
                        y + 7.0,
                        260.0,
                        20.0,
                        11.5,
                        true,
                        th.muted,
                        Align::Left,
                    );
                    c.fill_circle(32.0, y + 46.0, 3.2, th.blue);
                    c.draw_text(i18n::pick("Gemini models", "Gemini modelleri"), 42.0, y + 34.0, 125.0, 24.0, 11.5, false, th.text, Align::Left);
                    let g_idx = hits.len();
                    c.draw_toggle(172.0, y + 35.5, s.antigravity_show_gemini, hov == Some(g_idx), &th);
                    hits.push(Hit { x: 168.0, y: y + 32.0, w: 46.0, h: 28.0, action: SAction::ToggleAgGemini });

                    c.fill_circle(254.0, y + 46.0, 3.2, th.accent);
                    c.draw_text(i18n::pick("Claude & GPT models", "Claude & GPT modelleri"), 264.0, y + 34.0, 158.0, 24.0, 11.5, false, th.text, Align::Left);
                    let c_idx = hits.len();
                    c.draw_toggle(428.0, y + 35.5, s.antigravity_show_claude_gpt, hov == Some(c_idx), &th);
                    hits.push(Hit { x: 424.0, y: y + 32.0, w: 46.0, h: 28.0, action: SAction::ToggleAgClaude });
                }
                2 => {
                    // CONNECTIONS
                    for p in &s.providers {
                        c.fill_round_rect(18.0, y, wf - 36.0, 50.0, 9.0, th.card);
                        c.stroke_round_rect(18.0, y, wf - 36.0, 50.0, 9.0, th.border_subtle, 1.0);
                        c.draw_icon(&p.id, 28.0, y + 15.0, 20.0);
                        c.draw_text(
                            providers::provider_display_name(&p.id),
                            56.0,
                            y + 7.0,
                            140.0,
                            18.0,
                            12.2,
                            true,
                            th.text,
                            Align::Left,
                        );

                        let (scode, slbl) = test_map
                            .get(&p.id)
                            .cloned()
                            .unwrap_or_else(|| ("idle".into(), providers::provider_auth_hint(&p.id)));
                        let scol = if scode == "idle" { th.dim } else { status_color(&scode, &th) };
                        c.draw_text(&slbl, 56.0, y + 26.0, 224.0, 16.0, 10.2, false, scol, Align::Left);

                        let mut rx = wf - 28.0;

                        rx -= 56.0;
                        draw_button(
                            &c,
                            &mut hits,
                            hov,
                            rx,
                            y + 12.0,
                            56.0,
                            26.0,
                            i18n::pick("Test", "Test"),
                            th.text,
                            false,
                            SAction::TestProvider(p.id.clone()),
                            &th,
                        );

                        rx -= 78.0;
                        draw_button(
                            &c,
                            &mut hits,
                            hov,
                            rx,
                            y + 12.0,
                            72.0,
                            26.0,
                            i18n::pick("Sign in", "Giriş yap"),
                            th.muted,
                            false,
                            SAction::LoginProvider(p.id.clone()),
                            &th,
                        );

                        if providers::provider_needs_manual_token(&p.id) {
                            let has_tok = !p.token.trim().is_empty();
                            rx -= 88.0;
                            if has_tok {
                                draw_button(
                                    &c,
                                    &mut hits,
                                    hov,
                                    rx,
                                    y + 12.0,
                                    82.0,
                                    26.0,
                                    i18n::pick("Clear key", "Sil"),
                                    th.red,
                                    false,
                                    SAction::ClearToken(p.id.clone()),
                                    &th,
                                );
                            } else {
                                draw_button(
                                    &c,
                                    &mut hits,
                                    hov,
                                    rx,
                                    y + 12.0,
                                    82.0,
                                    26.0,
                                    i18n::pick("Paste key", "Yapıştır"),
                                    th.accent,
                                    false,
                                    SAction::PasteToken(p.id.clone()),
                                    &th,
                                );
                            }
                        }

                        y += 56.0;
                    }
                }
                _ => {
                    // ALERTS & ICON
                    c.draw_text(i18n::pick("Tray icon style", "Tepsi ikonu stili"), 24.0, y, 160.0, 30.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        hov,
                        204.0,
                        y,
                        wf - 228.0,
                        30.0,
                        &[
                            (i18n::pick("Lowest %", "En düşük %"), s.tray_icon_mode == "lowest", SAction::SetTrayMode("lowest".into())),
                            (i18n::pick("Dual", "İkili"), s.tray_icon_mode == "dual", SAction::SetTrayMode("dual".into())),
                            ("Claude", s.tray_icon_mode == "claude", SAction::SetTrayMode("claude".into())),
                            (i18n::pick("Dot", "Nokta"), s.tray_icon_mode == "dot", SAction::SetTrayMode("dot".into())),
                        ],
                        &th,
                    );
                    y += 50.0;

                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Notify when quota is low", "Kota azalınca bildirim gönder"), s.notify_low_limit, SAction::ToggleNotifyLow, &th);
                    y += 40.0;

                    c.draw_text(i18n::pick("Low quota threshold", "Düşük kota eşiği"), 24.0, y, 160.0, 30.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        hov,
                        204.0,
                        y,
                        wf - 228.0,
                        30.0,
                        &[
                            ("10%", s.low_limit_threshold_percent == 10, SAction::SetThreshold(10)),
                            ("15%", s.low_limit_threshold_percent == 15, SAction::SetThreshold(15)),
                            ("20%", s.low_limit_threshold_percent == 20, SAction::SetThreshold(20)),
                            ("30%", s.low_limit_threshold_percent == 30, SAction::SetThreshold(30)),
                        ],
                        &th,
                    );
                    y += 46.0;

                    draw_toggle_row(&c, &mut hits, hov, y, wf, i18n::pick("Notify when quota resets", "Kota yenilenince bildirim gönder"), s.notify_on_reset, SAction::ToggleNotifyReset, &th);
                }
            }

            // Footer
            let fy = hf - FOOTER_H;
            c.fill_rect(0.0, fy, wf, FOOTER_H, th.bg);
            c.draw_line(0.0, fy + 0.5, wf, fy + 0.5, th.border_subtle, 1.0);
            c.draw_text(
                i18n::pick("Changes save automatically", "Değişiklikler otomatik kaydedilir"),
                24.0,
                fy,
                280.0,
                FOOTER_H,
                11.0,
                false,
                th.dim,
                Align::Left,
            );
            draw_button(
                &c,
                &mut hits,
                hov,
                wf - 108.0,
                fy + 10.0,
                88.0,
                28.0,
                i18n::pick("Done", "Tamam"),
                rgb(255, 255, 255),
                true,
                SAction::Close,
                &th,
            );

            st.hits = hits;
}

fn hit_test(hits: &[Hit], x: f32, y: f32) -> Option<usize> {
    for (i, h) in hits.iter().enumerate().rev() {
        if x >= h.x && x <= h.x + h.w && y >= h.y && y <= h.y + h.h {
            return Some(i);
        }
    }
    None
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_settings(hwnd);
            0
        }
        WM_DPICHANGED => {
            // Per-Monitor V2 does not resize top-level windows for us: apply the suggested
            // rect so the content (drawn at the new scale) isn't clipped on mixed-DPI setups.
            let r = &*(lparam as *const RECT);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_KEYDOWN => {
            if wparam == 0x1B {
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_TEST_DONE => {
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_MOUSELEAVE => {
            let changed = {
                let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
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
            let (ch, is_btn) = {
                let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
                let h = hit_test(&st.hits, x, y);
                let b = h
                    .and_then(|i| st.hits.get(i))
                    .map(|hb| !matches!(hb.action, SAction::DragHeader))
                    .unwrap_or(false);
                let changed = st.hover_idx != h;
                st.hover_idx = h;
                (changed, b)
            };
            SetCursor(LoadCursorW(ptr::null_mut(), if is_btn { IDC_HAND } else { IDC_ARROW }));
            if ch {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let scale = dpi_scale(hwnd);
            let x = (lparam & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32 / scale;
            let action = {
                let st = sstate().lock().unwrap_or_else(|e| e.into_inner());
                hit_test(&st.hits, x, y).map(|i| st.hits[i].action.clone())
            };
            let Some(act) = action else {
                return 0;
            };

            let mut changed = false;
            let mut need_refresh = false;
            let mut main_hwnd: HWND = ptr::null_mut();

            match act {
                SAction::DragHeader => {
                    ReleaseCapture();
                    SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                }
                SAction::Close => {
                    ShowWindow(hwnd, SW_HIDE);
                }
                SAction::Tab(t) => {
                    sstate().lock().unwrap_or_else(|e| e.into_inner()).active_tab = t;
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                SAction::LoginProvider(id) => {
                    providers::launch_cli_login(&id);
                }
                SAction::TestProvider(id) => {
                    let s_clone = {
                        let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
                        st.test_status.insert(
                            id.clone(),
                            ("idle".into(), i18n::pick("Testing...", "Test ediliyor...").into()),
                        );
                        st.settings.clone()
                    };
                    InvalidateRect(hwnd, ptr::null(), 0);
                    let hwnd_num = hwnd as usize;
                    std::thread::spawn(move || {
                        let res = providers::fetch_single(&id, &s_clone);
                        let label = if res.error_message.is_some() {
                            provider_status(&res)
                        } else if let Some(b) = res.primary_bucket() {
                            format!(
                                "{} ({:.0}%)",
                                i18n::status_display(&res.status_code),
                                b.remaining_pct()
                            )
                        } else {
                            i18n::status_display(&res.status_code)
                        };
                        {
                            let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
                            st.test_status.insert(id, (res.status_code, label));
                        }
                        PostMessageW(hwnd_num as HWND, WM_TEST_DONE, 0, 0);
                    });
                }
                other => {
                    let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
                    main_hwnd = st.main_hwnd as HWND;
                    let previous = st.settings.clone();
                    match other {
                        SAction::SetLang(l) => {
                            st.settings.language = l.clone();
                            changed = true;
                        }
                        SAction::SetTheme(t) => {
                            st.settings.theme_mode = t;
                            changed = true;
                        }
                        SAction::SetRefresh(m) => {
                            st.settings.refresh_interval_minutes = m;
                            changed = true;
                        }
                        SAction::SetShowUsed(u) => {
                            st.settings.show_used_instead_of_remaining = u;
                            changed = true;
                        }
                        SAction::ToggleCompact => {
                            st.settings.compact_mode = !st.settings.compact_mode;
                            changed = true;
                        }
                        SAction::TogglePaceMarkers => {
                            st.settings.show_pace_markers = !st.settings.show_pace_markers;
                            changed = true;
                        }
                        SAction::TogglePaceWarnings => {
                            st.settings.show_pace_warnings = !st.settings.show_pace_warnings;
                            changed = true;
                        }
                        SAction::ToggleLocalStats => {
                            st.settings.show_local_stats = !st.settings.show_local_stats;
                            changed = true;
                            need_refresh = true;
                        }
                        SAction::ToggleAutoUpdatePricing => {
                            st.settings.auto_update_pricing = !st.settings.auto_update_pricing;
                            changed = true;
                            need_refresh = st.settings.auto_update_pricing;
                        }
                        SAction::ToggleClockReset => {
                            st.settings.show_clock_in_reset = !st.settings.show_clock_in_reset;
                            changed = true;
                        }
                        SAction::ToggleHotkey => {
                            st.settings.enable_global_hotkey = !st.settings.enable_global_hotkey;
                            changed = true;
                        }
                        SAction::ToggleStartup => {
                            st.settings.start_with_windows = !st.settings.start_with_windows;
                            changed = true;
                        }
                        SAction::ToggleProvider(id) => {
                            if let Some(p) = st.settings.providers.iter_mut().find(|p| p.id == id) {
                                p.enabled = !p.enabled;
                                changed = true;
                                need_refresh = true;
                            }
                        }
                        SAction::MoveProviderUp(idx) => {
                            if idx > 0 && idx < st.settings.providers.len() {
                                st.settings.providers.swap(idx, idx - 1);
                                changed = true;
                                need_refresh = true;
                            }
                        }
                        SAction::MoveProviderDown(idx) => {
                            if idx + 1 < st.settings.providers.len() {
                                st.settings.providers.swap(idx, idx + 1);
                                changed = true;
                                need_refresh = true;
                            }
                        }
                        SAction::ToggleAgGemini => {
                            st.settings.antigravity_show_gemini =
                                !st.settings.antigravity_show_gemini;
                            if !st.settings.antigravity_show_gemini
                                && !st.settings.antigravity_show_claude_gpt
                            {
                                st.settings.antigravity_show_claude_gpt = true;
                            }
                            changed = true;
                            need_refresh = true;
                        }
                        SAction::ToggleAgClaude => {
                            st.settings.antigravity_show_claude_gpt =
                                !st.settings.antigravity_show_claude_gpt;
                            if !st.settings.antigravity_show_gemini
                                && !st.settings.antigravity_show_claude_gpt
                            {
                                st.settings.antigravity_show_gemini = true;
                            }
                            changed = true;
                            need_refresh = true;
                        }
                        SAction::PasteToken(id) => {
                            let clip = read_clipboard().trim().to_string();
                            if !clip.is_empty() {
                                st.settings.set_token(&id, clip);
                                changed = true;
                                need_refresh = true;
                            }
                        }
                        SAction::ClearToken(id) => {
                            st.settings.set_token(&id, String::new());
                            changed = true;
                            need_refresh = true;
                        }
                        SAction::SetTrayMode(m) => {
                            st.settings.tray_icon_mode = m;
                            changed = true;
                        }
                        SAction::ToggleNotifyLow => {
                            st.settings.notify_low_limit = !st.settings.notify_low_limit;
                            changed = true;
                        }
                        SAction::SetThreshold(t) => {
                            st.settings.low_limit_threshold_percent = t;
                            changed = true;
                        }
                        SAction::ToggleNotifyReset => {
                            st.settings.notify_on_reset = !st.settings.notify_on_reset;
                            changed = true;
                        }
                        _ => {}
                    }
                    if changed {
                        if let Err(err) = save_settings(&st.settings) {
                            st.settings = previous;
                            drop(st);
                            crate::show_save_error(hwnd, &err);
                            return 0;
                        }
                        if previous.language != st.settings.language {
                            i18n::set_language(&st.settings.language);
                        }
                        if previous.theme_mode != st.settings.theme_mode {
                            let th = ThemeColors::for_mode(&st.settings.theme_mode);
                            apply_win11_rounded_corners(hwnd, th.border_ref);
                        }
                    }
                }
            }

            if changed {
                InvalidateRect(hwnd, ptr::null(), 0);
                if is_valid_hwnd(main_hwnd) {
                    PostMessageW(
                        main_hwnd,
                        WM_APP_SETTINGS_CHANGED,
                        if need_refresh { 1 } else { 0 },
                        0,
                    );
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
