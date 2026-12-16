#![windows_subsystem = "windows"]

mod flyout;
mod fsutil;
mod gfx;
mod history;
mod i18n;
mod models;
mod pricing;
mod providers;
mod rate_guard;
mod reset_credits;
mod reactions;
mod scanner;
mod settings_ui;
mod sprite;
mod winhttp;

use crate::flyout::{
    ACT_OPEN_PROVIDERS, ACT_OPEN_SETTINGS, ACT_QUIT, ACT_RECHECK_AUTH, ACT_REFRESH, ACT_TOGGLE_AG_CLAUDE,
    ACT_TOGGLE_AG_GEMINI, ACT_TOGGLE_COMPACT, WM_APP_ACTION,
};
use crate::gfx::to_wide;
use crate::models::{load_settings, save_settings, AppSettings, ProviderUsage};
use crate::settings_ui::WM_APP_SETTINGS_CHANGED;
use std::collections::{HashMap, HashSet};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DispatchMessageW, GetCursorPos, GetMessageW, KillTimer, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage, HICON,
    MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RIGHTBUTTON, WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW,
};

#[link(name = "user32")]
extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
}

const WM_TRAYICON: u32 = 0x8000 + 1;
const WM_REFRESH_DONE: u32 = 0x8000 + 2;

/// Broadcast by Explorer when the taskbar is (re)created; tray icons must be re-added.
static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

const HOTKEY_ID: i32 = 101;
const TIMER_REFRESH: usize = 1;
const TIMER_TICK: usize = 2;

const MENU_OPEN: usize = 1001;
const MENU_REFRESH: usize = 1002;
const MENU_AG_GEMINI: usize = 1003;
const MENU_AG_CLAUDE: usize = 1004;
const MENU_COMPACT: usize = 1005;
const MENU_SETTINGS: usize = 1006;
const MENU_QUIT: usize = 1007;

unsafe fn show_save_error(hwnd: HWND, error: &std::io::Error) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
    let message = format!("{}\n{}", i18n::pick("Settings could not be saved.", "Ayarlar kaydedilemedi."), error);
    MessageBoxW(hwnd, to_wide(&message).as_ptr(), to_wide("AI Usage Tray").as_ptr(), MB_ICONERROR);
}

#[derive(Default)]
struct RefreshState {
    running: bool,
    pending: bool,
}

#[derive(PartialEq)]
enum RefreshTrigger {
    Timer,
    Requested,
    SettingsChanged,
}

impl RefreshState {
    fn request(&mut self, settings_changed: bool) -> bool {
        if self.running {
            self.pending |= settings_changed;
            return false;
        }
        self.running = true;
        true
    }

    fn finish(&mut self) -> bool {
        self.running = false;
        std::mem::take(&mut self.pending)
    }
}

struct AppState {
    hwnd: usize,
    settings: AppSettings,
    results: Vec<ProviderUsage>,
    refresh: RefreshState,
    completed: Option<Vec<ProviderUsage>>,
    claude_credentials_modified: Option<std::time::SystemTime>,
    tray_hicon: usize,
    alerted_low: HashSet<String>,
    last_rem: HashMap<String, f64>,
}

static APP: OnceLock<Mutex<AppState>> = OnceLock::new();

fn app() -> &'static Mutex<AppState> {
    APP.get_or_init(|| {
        Mutex::new(AppState {
            hwnd: 0,
            settings: AppSettings::default(),
            results: Vec::new(),
            refresh: RefreshState::default(),
            completed: None,
            claude_credentials_modified: None,
            tray_hicon: 0,
            alerted_low: HashSet::new(),
            last_rem: HashMap::new(),
        })
    })
}

fn fill_wide_buf<const N: usize>(buf: &mut [u16; N], text: &str) {
    buf.fill(0);
    for (i, ch) in text.encode_utf16().take(N - 1).enumerate() {
        buf[i] = ch;
    }
}

fn build_tray_tooltip(results: &[ProviderUsage], settings: &AppSettings) -> String {
    if results.is_empty() {
        return "AI Usage Tray".to_string();
    }
    let unit = if settings.show_used_instead_of_remaining {
        i18n::pick("used", "kull.")
    } else {
        i18n::pick("left", "kaldı")
    };
    let mut parts = Vec::new();
    for p in results {
        if let Some(rem) = p.most_critical_remaining() {
            let pct = if settings.show_used_instead_of_remaining {
                (100.0 - rem).clamp(0.0, 100.0)
            } else {
                rem
            };
            parts.push(format!("{}: {:.0}% {}", p.provider_name, pct, unit));
        }
    }
    if parts.is_empty() {
        "AI Usage Tray".to_string()
    } else {
        parts.join(" · ")
    }
}

unsafe fn update_tray_icon(hwnd: HWND, add: bool) {
    let (hicon, tip) = {
        let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
        let new_icon = gfx::create_tray_icon(&st.results, &st.settings);
        let old = st.tray_hicon as HICON;
        if !new_icon.is_null() {
            st.tray_hicon = new_icon as usize;
            if !old.is_null() {
                DestroyIcon(old);
            }
        }
        let t = build_tray_tooltip(&st.results, &st.settings);
        (st.tray_hicon as HICON, t)
    };

    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = hicon;
    fill_wide_buf(&mut nid.szTip, &tip);
    Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &nid);
}

unsafe fn show_balloon(hwnd: HWND, title: &str, body: &str) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    fill_wide_buf(&mut nid.szInfoTitle, title);
    fill_wide_buf(&mut nid.szInfo, body);
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn apply_hotkey_and_timer(hwnd: HWND, settings: &AppSettings) {
    UnregisterHotKey(hwnd, HOTKEY_ID);
    if settings.enable_global_hotkey {
        let _ = RegisterHotKey(hwnd, HOTKEY_ID, MOD_CONTROL | MOD_ALT, 0x55); // 'U'
    }
    arm_refresh_timer(hwnd, settings);
}

unsafe fn arm_refresh_timer(hwnd: HWND, settings: &AppSettings) {
    let ms = settings.refresh_interval_minutes.clamp(1, 60) * 60_000;
    SetTimer(hwnd, TIMER_REFRESH, ms, None);
}

fn trigger_refresh(hwnd: HWND, trigger: RefreshTrigger) {
    let (settings_clone, results_clone) = {
        let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
        if !st.refresh.request(trigger == RefreshTrigger::SettingsChanged) {
            return;
        }
        (st.settings.clone(), st.results.clone())
    };
    if trigger != RefreshTrigger::Timer {
        unsafe { arm_refresh_timer(hwnd, &settings_clone) };
    }
    flyout::update_data(&settings_clone, &results_clone, true);

    if settings_clone.auto_update_pricing {
        pricing::refresh_if_stale();
    }
    let hwnd_num = hwnd as usize;
    std::thread::spawn(move || {
        let fresh = providers::fetch_all_enabled(&settings_clone);
        {
            let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
            st.completed = Some(fresh);
        }
        unsafe {
            PostMessageW(hwnd_num as HWND, WM_REFRESH_DONE, 0, 0);
        }
    });
}

fn check_notifications(hwnd: HWND) {
    let alerts: Vec<(String, String)> = {
        let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let notify_low = st.settings.notify_low_limit;
        let thresh = st.settings.low_limit_threshold_percent as f64;
        let notify_reset = st.settings.notify_on_reset;
        let results = st.results.clone();

        for p in &results {
            for b in &p.buckets {
                if !b.is_available {
                    continue;
                }
                // Include the title: several Gemini buckets share the same short_label ("FLS"),
                // which made their values overwrite each other and fire bogus reset alerts.
                let key = format!("{}:{}:{}:{}", p.provider_id, b.group_key, b.short_label, b.title);
                let rem = b.remaining_pct();
                let prev = st.last_rem.insert(key.clone(), rem);

                if notify_low && rem <= thresh {
                    if st.alerted_low.insert(key.clone()) {
                        out.push((
                            format!("{} — {}", p.provider_name, b.short_label),
                            if i18n::is_tr() {
                                format!("Kota azaldı: %{:.0} kaldı.", rem)
                            } else {
                                format!("Low quota: {:.0}% remaining.", rem)
                            },
                        ));
                    }
                } else if rem > thresh + 5.0 {
                    st.alerted_low.remove(&key);
                }

                if notify_reset {
                    if let Some(old_r) = prev {
                        if old_r < 30.0 && rem >= 90.0 {
                            out.push((
                                format!("{} — {}", p.provider_name, b.short_label),
                                i18n::pick("Quota has reset!", "Kota yenilendi!").to_string(),
                            ));
                        }
                    }
                }
            }
        }
        out
    };

    for (title, body) in alerts.into_iter().take(2) {
        unsafe {
            show_balloon(hwnd, &title, &body);
        }
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let s = app().lock().unwrap_or_else(|e| e.into_inner()).settings.clone();
    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }

    AppendMenuW(hmenu, MF_STRING, MENU_OPEN, to_wide(i18n::pick("Open AI Usage (Ctrl+Alt+U)", "AI Usage'ı Aç (Ctrl+Alt+U)")).as_ptr());
    AppendMenuW(hmenu, MF_STRING, MENU_REFRESH, to_wide(i18n::pick("Refresh Now", "Şimdi Yenile")).as_ptr());
    AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(
        hmenu,
        MF_STRING | if s.antigravity_show_gemini { MF_CHECKED } else { MF_UNCHECKED },
        MENU_AG_GEMINI,
        to_wide(i18n::pick("Antigravity: Gemini models", "Antigravity: Gemini modelleri")).as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING | if s.antigravity_show_claude_gpt { MF_CHECKED } else { MF_UNCHECKED },
        MENU_AG_CLAUDE,
        to_wide(i18n::pick("Antigravity: Claude & GPT", "Antigravity: Claude & GPT")).as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING | if s.compact_mode { MF_CHECKED } else { MF_UNCHECKED },
        MENU_COMPACT,
        to_wide(i18n::pick("Compact Mode", "Kompakt Mod")).as_ptr(),
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(hmenu, MF_STRING, MENU_SETTINGS, to_wide(i18n::pick("Settings...", "Ayarlar...")).as_ptr());
    AppendMenuW(hmenu, MF_STRING, MENU_QUIT, to_wide(i18n::pick("Quit", "Çıkış")).as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(hmenu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN, pt.x, pt.y, 0, hwnd, ptr::null());
    DestroyMenu(hmenu);
}

unsafe fn handle_action(hwnd: HWND, act: usize) {
    match act {
        ACT_REFRESH => trigger_refresh(hwnd, RefreshTrigger::Requested),
        ACT_RECHECK_AUTH => {
            app().lock().unwrap_or_else(|e| e.into_inner()).claude_credentials_modified =
                providers::claude_credentials_modified();
            trigger_refresh(hwnd, RefreshTrigger::SettingsChanged);
        }
        ACT_OPEN_SETTINGS => {
            let (s, r) = {
                let st = app().lock().unwrap_or_else(|e| e.into_inner());
                (st.settings.clone(), st.results.clone())
            };
            settings_ui::open_settings(hwnd, &s, &r, 0);
        }
        ACT_OPEN_PROVIDERS => {
            let (s, r) = {
                let st = app().lock().unwrap_or_else(|e| e.into_inner());
                (st.settings.clone(), st.results.clone())
            };
            settings_ui::open_settings(hwnd, &s, &r, 1);
        }
        ACT_TOGGLE_COMPACT | ACT_TOGGLE_AG_GEMINI | ACT_TOGGLE_AG_CLAUDE => {
            let (s, r, refreshing) = {
                let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
                let mut next = st.settings.clone();
                match act {
                    ACT_TOGGLE_COMPACT => next.compact_mode = !next.compact_mode,
                    ACT_TOGGLE_AG_GEMINI => {
                        next.antigravity_show_gemini = !next.antigravity_show_gemini;
                        if !next.antigravity_show_gemini {
                            next.antigravity_show_claude_gpt = true;
                        }
                    }
                    _ => {
                        next.antigravity_show_claude_gpt = !next.antigravity_show_claude_gpt;
                        if !next.antigravity_show_claude_gpt {
                            next.antigravity_show_gemini = true;
                        }
                    }
                }
                if let Err(err) = save_settings(&next) {
                    drop(st);
                    show_save_error(hwnd, &err);
                    return;
                }
                st.settings = next.clone();
                (next, st.results.clone(), st.refresh.running)
            };
            settings_ui::sync_from_main(&s, &r);
            if act == ACT_TOGGLE_COMPACT {
                flyout::update_data(&s, &r, refreshing);
            } else {
                trigger_refresh(hwnd, RefreshTrigger::SettingsChanged);
            }
        }
        ACT_QUIT => {
            PostQuitMessage(0);
        }
        _ => {}
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAYICON => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP {
                flyout::toggle_flyout();
            } else if ev == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            }
            0
        }
        WM_HOTKEY => {
            if wparam as i32 == HOTKEY_ID {
                flyout::toggle_flyout();
            }
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                MENU_OPEN => flyout::toggle_flyout(),
                MENU_REFRESH => handle_action(hwnd, ACT_REFRESH),
                MENU_AG_GEMINI => handle_action(hwnd, ACT_TOGGLE_AG_GEMINI),
                MENU_AG_CLAUDE => handle_action(hwnd, ACT_TOGGLE_AG_CLAUDE),
                MENU_COMPACT => handle_action(hwnd, ACT_TOGGLE_COMPACT),
                MENU_SETTINGS => handle_action(hwnd, ACT_OPEN_SETTINGS),
                MENU_QUIT => handle_action(hwnd, ACT_QUIT),
                _ => {}
            }
            0
        }
        WM_APP_ACTION => {
            handle_action(hwnd, wparam);
            0
        }
        WM_APP_SETTINGS_CHANGED => {
            let fresh = load_settings();
            let (r, refr) = {
                let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
                st.settings = fresh.clone();
                (st.results.clone(), st.refresh.running)
            };
            apply_hotkey_and_timer(hwnd, &fresh);
            update_tray_icon(hwnd, false);
            flyout::update_data(&fresh, &r, refr);
            if wparam != 0 {
                trigger_refresh(hwnd, RefreshTrigger::SettingsChanged);
            }
            0
        }
        WM_REFRESH_DONE => {
            let (s, r) = {
                let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
                let Some(result) = st.completed.take() else { return 0 };
                if st.refresh.finish() {
                    drop(st);
                    trigger_refresh(hwnd, RefreshTrigger::Requested);
                    return 0;
                }
                st.results = result;
                (st.settings.clone(), st.results.clone())
            };
            history::record(&r);
            update_tray_icon(hwnd, false);
            flyout::update_data(&s, &r, false);
            // Results only: the settings window owns its settings and saves them itself. Pushing
            // our copy here could revert a change whose WM_APP_SETTINGS_CHANGED is still queued.
            settings_ui::sync_results_from_main(&r);
            check_notifications(hwnd);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_REFRESH {
                trigger_refresh(hwnd, RefreshTrigger::Timer);
            } else if wparam == TIMER_TICK {
                // Fallback: if the worker's WM_REFRESH_DONE post was lost (e.g. full queue),
                // consume the pending result here so `refresh.running` cannot get stuck.
                let pending_result = app().lock().unwrap_or_else(|e| e.into_inner()).completed.is_some();
                if pending_result {
                    main_wnd_proc(hwnd, WM_REFRESH_DONE, 0, 0);
                }
                let (s, r, refr, claude_changed) = {
                    let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
                    let claude_enabled = st.settings.providers.iter().any(|p| p.id == "claude" && p.enabled);
                    let modified = claude_enabled.then(providers::claude_credentials_modified).flatten();
                    let changed = modified != st.claude_credentials_modified;
                    st.claude_credentials_modified = modified;
                    (st.settings.clone(), st.results.clone(), st.refresh.running, claude_enabled && changed)
                };
                flyout::update_data(&s, &r, refr);
                if claude_changed {
                    trigger_refresh(hwnd, RefreshTrigger::SettingsChanged);
                }
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => {
            let taskbar_created = WM_TASKBAR_CREATED.load(Ordering::Relaxed);
            if taskbar_created != 0 && msg == taskbar_created {
                update_tray_icon(hwnd, true);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

fn main() {
    unsafe {
        // Per-Monitor DPI Aware V2 (-4)
        let _ = SetProcessDpiAwarenessContext(-4isize);

        // Single-instance mutex
        let mtx_name = to_wide("Local\\AIUsageTray_SingleInstance_Mutex");
        let _mtx = CreateMutexW(ptr::null(), 1, mtx_name.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        gfx::init_gdiplus();
        let settings = load_settings();

        let hinst = GetModuleHandleW(ptr::null());
        let cls = to_wide("AIUsageTray_MainClass");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(main_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        WM_TASKBAR_CREATED.store(
            RegisterWindowMessageW(to_wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );

        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            to_wide("AIUsageTray").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );

        {
            let mut st = app().lock().unwrap_or_else(|e| e.into_inner());
            st.hwnd = hwnd as usize;
            st.settings = settings.clone();
            st.claude_credentials_modified = providers::claude_credentials_modified();
        }

        flyout::init_flyout(hwnd, &settings);
        update_tray_icon(hwnd, true);
        apply_hotkey_and_timer(hwnd, &settings);
        SetTimer(hwnd, TIMER_TICK, 30_000, None);
        trigger_refresh(hwnd, RefreshTrigger::Requested);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Cleanup
        UnregisterHotKey(hwnd, HOTKEY_ID);
        KillTimer(hwnd, TIMER_REFRESH);
        KillTimer(hwnd, TIMER_TICK);

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        Shell_NotifyIconW(NIM_DELETE, &nid);

        let old_icon = app().lock().unwrap_or_else(|e| e.into_inner()).tray_hicon as HICON;
        if !old_icon.is_null() {
            DestroyIcon(old_icon);
        }
        gfx::shutdown_gdiplus();
    }
}

#[cfg(test)]
mod tests {
    use super::RefreshState;

    #[test]
    fn provider_changes_during_refresh_require_one_new_fetch() {
        let mut refresh = RefreshState::default();
        assert!(refresh.request(false));
        assert!(!refresh.request(true));
        assert!(!refresh.request(true));
        assert!(!refresh.request(false));
        assert!(refresh.finish());
        assert!(refresh.request(false));
        assert!(!refresh.request(false));
        assert!(!refresh.finish());
    }
}
