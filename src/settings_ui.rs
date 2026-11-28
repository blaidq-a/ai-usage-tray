use crate::gfx::{
    apply_win11_rounded_corners, is_valid_hwnd, read_clipboard, status_color, to_wide, Align,
    Canvas, ThemeColors,
};
use crate::i18n;
use crate::models::{save_settings, AppSettings, ProviderUsage};
use crate::providers;
use std::collections::HashMap;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, InvalidateRect, SelectObject, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetSystemMetrics, LoadCursorW, PostMessageW,
    RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, HTCAPTION, IDC_ARROW, IDC_HAND, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW,
    WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCLBUTTONDOWN, WM_PAINT,
    WNDCLASSW, WS_POPUP,
};

pub const WM_APP_SETTINGS_CHANGED: u32 = 0x8000 + 21;
const WM_TEST_DONE: u32 = 0x8000 + 22;

const WIN_W: i32 = 560;
const WIN_H: i32 = 540;
const HEADER_H: i32 = 46;
const TABS_H: i32 = 38;
const FOOTER_H: i32 = 44;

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
    test_status: HashMap<String, (String, String)>, // id -> (status_code, label)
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

pub fn sync_from_main(settings: &AppSettings, results: &[ProviderUsage]) {
    let hwnd = {
        let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
        st.settings = settings.clone();
        for r in results {
            st.test_status.insert(
                r.provider_id.clone(),
                (r.status_code.clone(), i18n::status_display(&r.status_code)),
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

pub fn open_settings(main_hwnd: HWND, settings: &AppSettings, results: &[ProviderUsage], tab: usize) {
    let existing = {
        let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
        st.main_hwnd = main_hwnd as usize;
        st.settings = settings.clone();
        st.active_tab = tab.min(3);
        for r in results {
            st.test_status.insert(
                r.provider_id.clone(),
                (r.status_code.clone(), i18n::status_display(&r.status_code)),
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
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);

        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let x = (sx - WIN_W) / 2;
        let y = (sy - WIN_H) / 2;

        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            to_wide("AI Usage Settings").as_ptr(),
            WS_POPUP,
            x,
            y,
            WIN_W,
            WIN_H,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );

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
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    items: &[(&str, bool, SAction)],
    th: &ThemeColors,
) {
    c.fill_round_rect(x, y, w, h, 7.0, th.card);
    c.stroke_round_rect(x, y, w, h, 7.0, th.border, 1.0);
    let sw = w / items.len() as f32;
    for (i, (lbl, active, act)) in items.iter().enumerate() {
        let bx = x + i as f32 * sw + 2.0;
        let bw = sw - 4.0;
        if *active {
            c.fill_round_rect(bx, y + 2.0, bw, h - 4.0, 5.0, th.surface_hover);
        }
        c.draw_text(
            lbl,
            bx,
            y,
            bw,
            h,
            11.0,
            *active,
            if *active { th.text } else { th.muted },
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
    y: f32,
    w: f32,
    label: &str,
    checked: bool,
    act: SAction,
    th: &ThemeColors,
) {
    c.draw_text(label, 22.0, y, w - 90.0, 28.0, 12.0, false, th.text, Align::Left);
    let tx = w - 58.0;
    c.draw_toggle(tx, y + 4.0, checked, th);
    hits.push(Hit {
        x: tx - 4.0,
        y,
        w: 44.0,
        h: 28.0,
        action: act,
    });
}

fn paint_settings(hwnd: HWND) {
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
            let mut st = sstate().lock().unwrap_or_else(|e| e.into_inner());
            let s = st.settings.clone();
            let tab = st.active_tab;
            let hov = st.hover_idx;
            let test_map = st.test_status.clone();
            let th = ThemeColors::for_mode(&s.theme_mode);
            let mut hits: Vec<Hit> = Vec::new();

            c.clear(th.bg);

            // Header
            c.draw_icon("app", 18, 12, 22);
            c.draw_text(
                i18n::pick("AI Usage — Settings", "AI Usage — Ayarlar"),
                48.0,
                0.0,
                320.0,
                HEADER_H as f32,
                14.0,
                true,
                th.text,
                Align::Left,
            );
            hits.push(Hit {
                x: 0.0,
                y: 0.0,
                w: (w - 48) as f32,
                h: HEADER_H as f32,
                action: SAction::DragHeader,
            });

            let close_i = hits.len();
            if hov == Some(close_i) {
                c.fill_round_rect((w - 40) as f32, 9.0, 28.0, 28.0, 6.0, th.surface);
            }
            c.draw_text(
                "✕",
                (w - 40) as f32,
                9.0,
                28.0,
                28.0,
                12.5,
                false,
                if hov == Some(close_i) { th.text } else { th.muted },
                Align::Center,
            );
            hits.push(Hit {
                x: (w - 40) as f32,
                y: 9.0,
                w: 28.0,
                h: 28.0,
                action: SAction::Close,
            });
            c.draw_line(0.0, (HEADER_H - 1) as f32, w as f32, (HEADER_H - 1) as f32, th.border, 1.0);

            // Tabs
            let tab_names = [
                i18n::pick("General", "Genel"),
                i18n::pick("Providers", "Sağlayıcılar"),
                i18n::pick("Connections", "Bağlantılar"),
                i18n::pick("Alerts & Icon", "Uyarılar & İkon"),
            ];
            let tw = (w - 36) as f32 / 4.0;
            for (i, tname) in tab_names.iter().enumerate() {
                let tx = 18.0 + i as f32 * tw;
                let ty = HEADER_H as f32;
                let active = tab == i;
                c.draw_text(
                    tname,
                    tx,
                    ty,
                    tw,
                    TABS_H as f32,
                    12.0,
                    active,
                    if active { th.text } else { th.muted },
                    Align::Center,
                );
                if active {
                    c.fill_rect(tx + 12.0, ty + TABS_H as f32 - 2.0, tw - 24.0, 2.0, th.accent);
                }
                hits.push(Hit {
                    x: tx,
                    y: ty,
                    w: tw,
                    h: TABS_H as f32,
                    action: SAction::Tab(i),
                });
            }
            let body_top = (HEADER_H + TABS_H) as f32;
            c.draw_line(0.0, body_top, w as f32, body_top, th.border, 1.0);

            // Body content by tab
            let mut y = body_top + 14.0;
            let wf = w as f32;

            match tab {
                0 => {
                    // GENERAL
                    c.draw_text(i18n::pick("Language", "Dil"), 22.0, y, 160.0, 28.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        220.0,
                        y,
                        wf - 242.0,
                        28.0,
                        &[
                            ("English", !s.language.eq_ignore_ascii_case("tr"), SAction::SetLang("en".into())),
                            ("Türkçe", s.language.eq_ignore_ascii_case("tr"), SAction::SetLang("tr".into())),
                        ],
                        &th,
                    );
                    y += 38.0;

                    c.draw_text(i18n::pick("Theme", "Tema"), 22.0, y, 160.0, 28.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        220.0,
                        y,
                        wf - 242.0,
                        28.0,
                        &[
                            ("Charcoal", s.theme_mode == "charcoal", SAction::SetTheme("charcoal".into())),
                            ("OLED", s.theme_mode == "oled", SAction::SetTheme("oled".into())),
                            ("Glass", s.theme_mode == "glass", SAction::SetTheme("glass".into())),
                        ],
                        &th,
                    );
                    y += 38.0;

                    c.draw_text(i18n::pick("Auto-refresh", "Otomatik yenileme"), 22.0, y, 160.0, 28.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        220.0,
                        y,
                        wf - 242.0,
                        28.0,
                        &[
                            ("2m", s.refresh_interval_minutes == 2, SAction::SetRefresh(2)),
                            ("5m", s.refresh_interval_minutes == 5, SAction::SetRefresh(5)),
                            ("10m", s.refresh_interval_minutes == 10, SAction::SetRefresh(10)),
                            ("15m", s.refresh_interval_minutes == 15, SAction::SetRefresh(15)),
                        ],
                        &th,
                    );
                    y += 38.0;

                    c.draw_text(i18n::pick("Quota display", "Kota gösterimi"), 22.0, y, 160.0, 28.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        220.0,
                        y,
                        wf - 242.0,
                        28.0,
                        &[
                            (i18n::pick("Remaining", "Kalan"), !s.show_used_instead_of_remaining, SAction::SetShowUsed(false)),
                            (i18n::pick("Used", "Kullanılan"), s.show_used_instead_of_remaining, SAction::SetShowUsed(true)),
                        ],
                        &th,
                    );
                    y += 42.0;

                    c.draw_line(22.0, y - 4.0, wf - 22.0, y - 4.0, th.border, 1.0);
                    y += 4.0;

                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Compact flyout mode", "Kompakt panel modu"), s.compact_mode, SAction::ToggleCompact, &th);
                    y += 32.0;
                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Show pace markers on bars", "Çubuklarda hız işaretçisi göster"), s.show_pace_markers, SAction::TogglePaceMarkers, &th);
                    y += 32.0;
                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Show burn-rate warnings", "Erken tükenme uyarısı göster"), s.show_pace_warnings, SAction::TogglePaceWarnings, &th);
                    y += 32.0;
                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Show 7-day local usage stats", "7 günlük yerel kullanım grafiği"), s.show_local_stats, SAction::ToggleLocalStats, &th);
                    y += 32.0;
                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Show clock time in reset countdown", "Yenilenme saatini göster"), s.show_clock_in_reset, SAction::ToggleClockReset, &th);
                    y += 32.0;
                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Global hotkey (Ctrl+Alt+U)", "Global kısayol (Ctrl+Alt+U)"), s.enable_global_hotkey, SAction::ToggleHotkey, &th);
                    y += 32.0;
                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Start with Windows", "Windows ile başlat"), s.start_with_windows, SAction::ToggleStartup, &th);
                }
                1 => {
                    // PROVIDERS
                    for (idx, p) in s.providers.iter().enumerate() {
                        c.fill_round_rect(18.0, y, wf - 36.0, 40.0, 8.0, th.card);
                        c.stroke_round_rect(18.0, y, wf - 36.0, 40.0, 8.0, th.border, 1.0);
                        c.draw_icon(&p.id, 28, (y + 10.0) as i32, 20);
                        c.draw_text(
                            providers::provider_display_name(&p.id),
                            56.0,
                            y + 3.0,
                            180.0,
                            18.0,
                            12.0,
                            true,
                            th.text,
                            Align::Left,
                        );
                        c.draw_text(
                            &providers::provider_auth_hint(&p.id),
                            56.0,
                            y + 20.0,
                            310.0,
                            16.0,
                            10.0,
                            false,
                            th.dim,
                            Align::Left,
                        );

                        // Up / Down arrows
                        let ux = wf - 122.0;
                        c.draw_text("↑", ux, y + 8.0, 22.0, 24.0, 12.0, false, if idx > 0 { th.muted } else { th.border }, Align::Center);
                        if idx > 0 {
                            hits.push(Hit { x: ux, y: y + 6.0, w: 22.0, h: 28.0, action: SAction::MoveProviderUp(idx) });
                        }
                        let dx = wf - 98.0;
                        c.draw_text("↓", dx, y + 8.0, 22.0, 24.0, 12.0, false, if idx + 1 < s.providers.len() { th.muted } else { th.border }, Align::Center);
                        if idx + 1 < s.providers.len() {
                            hits.push(Hit { x: dx, y: y + 6.0, w: 22.0, h: 28.0, action: SAction::MoveProviderDown(idx) });
                        }

                        c.draw_toggle(wf - 66.0, y + 10.0, p.enabled, &th);
                        hits.push(Hit {
                            x: wf - 70.0,
                            y: y + 6.0,
                            w: 44.0,
                            h: 28.0,
                            action: SAction::ToggleProvider(p.id.clone()),
                        });
                        y += 46.0;
                    }

                    // Antigravity model groups card
                    y += 4.0;
                    c.fill_round_rect(18.0, y, wf - 36.0, 68.0, 8.0, th.card);
                    c.stroke_round_rect(18.0, y, wf - 36.0, 68.0, 8.0, th.border, 1.0);
                    c.draw_text(
                        i18n::pick("Antigravity Model Groups", "Antigravity Model Grupları"),
                        28.0,
                        y + 6.0,
                        260.0,
                        20.0,
                        11.5,
                        true,
                        th.muted,
                        Align::Left,
                    );
                    c.draw_text(i18n::pick("Gemini models", "Gemini modelleri"), 28.0, y + 34.0, 130.0, 24.0, 11.5, false, th.text, Align::Left);
                    c.draw_toggle(165.0, y + 36.0, s.antigravity_show_gemini, &th);
                    hits.push(Hit { x: 160.0, y: y + 32.0, w: 46.0, h: 28.0, action: SAction::ToggleAgGemini });

                    c.draw_text(i18n::pick("Claude & GPT models", "Claude & GPT modelleri"), 245.0, y + 34.0, 165.0, 24.0, 11.5, false, th.text, Align::Left);
                    c.draw_toggle(420.0, y + 36.0, s.antigravity_show_claude_gpt, &th);
                    hits.push(Hit { x: 415.0, y: y + 32.0, w: 46.0, h: 28.0, action: SAction::ToggleAgClaude });
                }
                2 => {
                    // CONNECTIONS
                    for p in &s.providers {
                        c.fill_round_rect(18.0, y, wf - 36.0, 48.0, 8.0, th.card);
                        c.stroke_round_rect(18.0, y, wf - 36.0, 48.0, 8.0, th.border, 1.0);
                        c.draw_icon(&p.id, 28, (y + 14.0) as i32, 20);
                        c.draw_text(
                            providers::provider_display_name(&p.id),
                            56.0,
                            y + 6.0,
                            140.0,
                            18.0,
                            12.0,
                            true,
                            th.text,
                            Align::Left,
                        );

                        let (scode, slbl) = test_map
                            .get(&p.id)
                            .cloned()
                            .unwrap_or_else(|| ("idle".into(), providers::provider_auth_hint(&p.id)));
                        let scol = if scode == "idle" { th.dim } else { status_color(&scode, &th) };
                        c.draw_text(&slbl, 56.0, y + 25.0, 220.0, 16.0, 10.0, false, scol, Align::Left);

                        // Right action buttons
                        let mut rx = wf - 28.0;

                        // Test button
                        rx -= 54.0;
                        c.fill_round_rect(rx, y + 11.0, 54.0, 26.0, 6.0, th.surface);
                        c.draw_text(i18n::pick("Test", "Test"), rx, y + 11.0, 54.0, 26.0, 11.0, false, th.text, Align::Center);
                        hits.push(Hit { x: rx, y: y + 11.0, w: 54.0, h: 26.0, action: SAction::TestProvider(p.id.clone()) });

                        // Sign In / Open button
                        rx -= 76.0;
                        c.fill_round_rect(rx, y + 11.0, 70.0, 26.0, 6.0, th.surface);
                        c.draw_text(i18n::pick("Sign in", "Giriş yap"), rx, y + 11.0, 70.0, 26.0, 11.0, false, th.muted, Align::Center);
                        hits.push(Hit { x: rx, y: y + 11.0, w: 70.0, h: 26.0, action: SAction::LoginProvider(p.id.clone()) });

                        // Paste / Clear token for manual-token providers
                        if providers::provider_needs_manual_token(&p.id) {
                            let has_tok = !p.token.trim().is_empty();
                            rx -= 88.0;
                            c.fill_round_rect(rx, y + 11.0, 82.0, 26.0, 6.0, th.surface);
                            if has_tok {
                                c.draw_text(i18n::pick("Clear key", "Sil"), rx, y + 11.0, 82.0, 26.0, 10.5, false, th.red, Align::Center);
                                hits.push(Hit { x: rx, y: y + 11.0, w: 82.0, h: 26.0, action: SAction::ClearToken(p.id.clone()) });
                            } else {
                                c.draw_text(i18n::pick("Paste key", "Yapıştır"), rx, y + 11.0, 82.0, 26.0, 10.5, false, th.accent, Align::Center);
                                hits.push(Hit { x: rx, y: y + 11.0, w: 82.0, h: 26.0, action: SAction::PasteToken(p.id.clone()) });
                            }
                        }

                        y += 54.0;
                    }
                }
                _ => {
                    // ALERTS & ICON
                    c.draw_text(i18n::pick("Tray icon style", "Tepsi ikonu stili"), 22.0, y, 160.0, 28.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        200.0,
                        y,
                        wf - 222.0,
                        28.0,
                        &[
                            (i18n::pick("Lowest %", "En düşük %"), s.tray_icon_mode == "lowest", SAction::SetTrayMode("lowest".into())),
                            (i18n::pick("Dual", "İkili"), s.tray_icon_mode == "dual", SAction::SetTrayMode("dual".into())),
                            ("Claude", s.tray_icon_mode == "claude", SAction::SetTrayMode("claude".into())),
                            (i18n::pick("Dot", "Nokta"), s.tray_icon_mode == "dot", SAction::SetTrayMode("dot".into())),
                        ],
                        &th,
                    );
                    y += 48.0;

                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Notify when quota is low", "Kota azalınca bildirim gönder"), s.notify_low_limit, SAction::ToggleNotifyLow, &th);
                    y += 38.0;

                    c.draw_text(i18n::pick("Low quota threshold", "Düşük kota eşiği"), 22.0, y, 160.0, 28.0, 12.0, false, th.muted, Align::Left);
                    draw_segmented(
                        &c,
                        &mut hits,
                        200.0,
                        y,
                        wf - 222.0,
                        28.0,
                        &[
                            ("10%", s.low_limit_threshold_percent == 10, SAction::SetThreshold(10)),
                            ("15%", s.low_limit_threshold_percent == 15, SAction::SetThreshold(15)),
                            ("20%", s.low_limit_threshold_percent == 20, SAction::SetThreshold(20)),
                            ("30%", s.low_limit_threshold_percent == 30, SAction::SetThreshold(30)),
                        ],
                        &th,
                    );
                    y += 44.0;

                    draw_toggle_row(&c, &mut hits, y, wf, i18n::pick("Notify when quota resets", "Kota yenilenince bildirim gönder"), s.notify_on_reset, SAction::ToggleNotifyReset, &th);
                }
            }

            // Footer
            let fy = (h - FOOTER_H) as f32;
            c.fill_rect(0.0, fy, wf, FOOTER_H as f32, th.bg);
            c.draw_line(0.0, fy, wf, fy, th.border, 1.0);
            c.draw_text(
                i18n::pick("Changes save automatically", "Değişiklikler otomatik kaydedilir"),
                22.0,
                fy,
                280.0,
                FOOTER_H as f32,
                11.0,
                false,
                th.dim,
                Align::Left,
            );
            c.fill_round_rect(wf - 104.0, fy + 8.0, 84.0, 28.0, 6.0, th.accent);
            c.draw_text(
                i18n::pick("Done", "Tamam"),
                wf - 104.0,
                fy + 8.0,
                84.0,
                28.0,
                11.5,
                true,
                crate::gfx::rgb(255, 255, 255),
                Align::Center,
            );
            hits.push(Hit {
                x: wf - 104.0,
                y: fy + 8.0,
                w: 84.0,
                h: 28.0,
                action: SAction::Close,
            });

            st.hits = hits;
        }

        BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(mem_bmp);
        DeleteDC(mem_dc);
        EndPaint(hwnd, &ps);
    }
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
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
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
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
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
                        let label = if let Some(b) = res.primary_bucket() {
                            format!("{} ({:.0}%)", i18n::status_display(&res.status_code), b.remaining_pct())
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
                    match other {
                        SAction::SetLang(l) => {
                            st.settings.language = l.clone();
                            i18n::set_language(&l);
                            changed = true;
                        }
                        SAction::SetTheme(t) => {
                            st.settings.theme_mode = t;
                            let th = ThemeColors::for_mode(&st.settings.theme_mode);
                            apply_win11_rounded_corners(hwnd, th.border_ref);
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
                            st.settings.antigravity_show_gemini = !st.settings.antigravity_show_gemini;
                            if !st.settings.antigravity_show_gemini && !st.settings.antigravity_show_claude_gpt {
                                st.settings.antigravity_show_claude_gpt = true;
                            }
                            changed = true;
                            need_refresh = true;
                        }
                        SAction::ToggleAgClaude => {
                            st.settings.antigravity_show_claude_gpt = !st.settings.antigravity_show_claude_gpt;
                            if !st.settings.antigravity_show_gemini && !st.settings.antigravity_show_claude_gpt {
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
                        save_settings(&st.settings);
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
