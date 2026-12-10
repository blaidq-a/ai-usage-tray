use crate::i18n;
use crate::models::{
    local_app_data, settings_dir, user_home, AppSettings, ProviderUsage, UsageBucket,
};
use crate::scanner;
use crate::winhttp::https_request;
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use std::ffi::c_void;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{
    CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, RECT,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
    CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_INFORMATION, STARTF_USESHOWWINDOW,
    STARTF_USESTDHANDLES, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect, IsWindowVisible, GWL_STYLE,
};

const DETACHED_PROCESS: u32 = 0x0000_0008;

#[repr(C)]
struct SecAttr {
    n_length: u32,
    lp_security_descriptor: *mut c_void,
    b_inherit_handle: i32,
}

#[repr(C)]
struct JobBasicLimitInfo {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
struct JobExtendedLimitInfo {
    basic: JobBasicLimitInfo,
    io_info: [u64; 6],
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[link(name = "user32")]
extern "system" {
    fn CreateDesktopW(
        lpsz_desktop: *const u16,
        lpsz_device: *const u16,
        p_devmode: *mut c_void,
        dw_flags: u32,
        dw_desired_access: u32,
        lpsa: *const c_void,
    ) -> *mut c_void;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreatePipe(
        h_read_pipe: *mut HANDLE,
        h_write_pipe: *mut HANDLE,
        lp_pipe_attributes: *const SecAttr,
        n_size: u32,
    ) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const SecAttr,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: HANDLE,
    ) -> HANDLE;
    fn ReadFile(
        h_file: HANDLE,
        lp_buffer: *mut u8,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn CreateJobObjectW(lp_job_attributes: *const c_void, lp_name: *const u16) -> HANDLE;
    fn SetInformationJobObject(
        h_job: HANDLE,
        job_object_info_class: u32,
        lp_job_object_info: *const c_void,
        cb_job_object_info_length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(h_job: HANDLE, h_process: HANDLE) -> i32;
    fn TerminateJobObject(h_job: HANDLE, u_exit_code: u32) -> i32;
    fn MoveFileExW(
        lp_existing_file_name: *const u16,
        lp_new_file_name: *const u16,
        dw_flags: u32,
    ) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHQueryUserNotificationState(pquns: *mut i32) -> i32;
}

static HIDDEN_DESKTOP: OnceLock<usize> = OnceLock::new();
static AGY_CACHE: OnceLock<Mutex<Option<ProviderUsage>>> = OnceLock::new();

fn agy_cache() -> &'static Mutex<Option<ProviderUsage>> {
    AGY_CACHE.get_or_init(|| Mutex::new(None))
}

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ensures a persistent invisible Win32 desktop exists so spawned CLIs AND ALL their
/// child/grandchild processes (e.g. agy --bg-updater -> agy --version -> conhost.exe)
/// can NEVER create a visible window or steal focus on the user's Default desktop.
fn ensure_hidden_desktop() -> bool {
    let h = *HIDDEN_DESKTOP.get_or_init(|| unsafe {
        let name = to_wide_z("AIUsageTray_HiddenDesk");
        // DESKTOP_ALL_ACCESS = 0x001F01FF
        let hdesk = CreateDesktopW(
            name.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            0,
            0x001F_01FF,
            ptr::null(),
        );
        hdesk as usize
    });
    h != 0
}

/// Returns true when the user is in an exclusive Direct3D fullscreen OR borderless-windowed
/// fullscreen game/app, so background CLI polling never interrupts gameplay.
pub fn is_fullscreen_game_active() -> bool {
    unsafe {
        let mut state: i32 = 0;
        if SHQueryUserNotificationState(&mut state) == 0 && (state == 2 || state == 3) {
            return true;
        }
        let fg = GetForegroundWindow();
        if fg.is_null() || IsWindowVisible(fg) == 0 {
            return false;
        }
        let mut cls_buf = [0u16; 64];
        let cls_len = GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
        if cls_len > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            if matches!(
                cls.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
            ) {
                return false;
            }
        }
        // A normal maximized window (has a caption bar) covers the whole monitor when the
        // taskbar is auto-hidden; that is not a fullscreen game. Borderless/exclusive
        // fullscreen windows have no WS_CAPTION.
        const WS_CAPTION: u32 = 0x00C0_0000;
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        if style & WS_CAPTION == WS_CAPTION {
            return false;
        }
        let mut wr: RECT = std::mem::zeroed();
        if GetWindowRect(fg, &mut wr) == 0 {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if hmon.is_null() {
            return false;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) == 0 {
            return false;
        }
        let m = mi.rcMonitor;
        wr.left <= m.left + 2
            && wr.top <= m.top + 2
            && wr.right >= m.right - 2
            && wr.bottom >= m.bottom - 2
    }
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.bytes().any(|b| b == b' ' || b == b'\t' || b == b'"') {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

#[derive(Default)]
struct ClaudeBackoffCache {
    account: Option<u64>,
    last_good: Option<ProviderUsage>,
    retry_after_utc: Option<DateTime<Utc>>,
}

impl ClaudeBackoffCache {
    fn select_account(&mut self, account: Option<u64>) {
        if self.account != account {
            *self = Self { account, ..Self::default() };
        }
    }

    fn with_cached_quota(&self, mut usage: ProviderUsage) -> ProviderUsage {
        let Some(last_good) = &self.last_good else { return usage };
        if last_good.buckets.is_empty() {
            return usage;
        }
        usage.buckets = last_good.buckets.clone();
        for bucket in &mut usage.buckets {
            bucket.is_available = false;
            bucket.resets_at_utc = None;
        }
        usage.plan_tag = usage.plan_tag.or_else(|| last_good.plan_tag.clone());
        usage.last_updated_utc = last_good.last_updated_utc;
        if usage.status_code != "expired" {
            usage.status_code = "cache".to_string();
        }
        if let Some(message) = &mut usage.error_message {
            *message = format!("{} · {message}", i18n::pick("Last known", "Son veri"));
        }
        usage
    }
}

static CLAUDE_CACHE: OnceLock<Mutex<ClaudeBackoffCache>> = OnceLock::new();

fn claude_cache() -> &'static Mutex<ClaudeBackoffCache> {
    CLAUDE_CACHE.get_or_init(|| {
        let mut cache = ClaudeBackoffCache::default();
        if let Some(saved) = fs::read_to_string(claude_last_good_path())
            .ok()
            .and_then(|s| serde_json::from_str::<SavedClaudeQuota>(s.trim_start_matches('\u{feff}')).ok())
        {
            cache.account = saved.account;
            cache.last_good = Some(saved.into_usage());
        }
        Mutex::new(cache)
    })
}

/// Last good Claude quota on disk, so a rate limit right after a restart still shows greyed bars.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedClaudeQuota {
    account: Option<u64>,
    plan_tag: Option<String>,
    last_updated_ts: Option<i64>,
    buckets: Vec<SavedBucket>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedBucket {
    group_key: String,
    short_label: String,
    title: String,
    utilization_pct: f64,
    window_total_hours: f64,
}

impl SavedClaudeQuota {
    fn from_usage(account: Option<u64>, u: &ProviderUsage) -> Self {
        Self {
            account,
            plan_tag: u.plan_tag.clone(),
            last_updated_ts: u.last_updated_utc.map(|t| t.timestamp()),
            buckets: u
                .buckets
                .iter()
                .map(|b| SavedBucket {
                    group_key: b.group_key.clone(),
                    short_label: b.short_label.clone(),
                    title: b.title.clone(),
                    utilization_pct: b.utilization_pct,
                    window_total_hours: b.window_total_hours,
                })
                .collect(),
        }
    }

    fn into_usage(self) -> ProviderUsage {
        ProviderUsage {
            provider_id: "claude".to_string(),
            plan_tag: self.plan_tag,
            last_updated_utc: self.last_updated_ts.and_then(|t| DateTime::from_timestamp(t, 0)),
            buckets: self
                .buckets
                .into_iter()
                .map(|b| UsageBucket {
                    group_key: b.group_key,
                    short_label: b.short_label,
                    title: b.title,
                    utilization_pct: b.utilization_pct,
                    resets_at_utc: None,
                    window_total_hours: b.window_total_hours,
                    detail_text: None,
                    is_available: false,
                })
                .collect(),
            ..Default::default()
        }
    }
}

fn claude_last_good_path() -> PathBuf {
    settings_dir().join("claude_last_quota_v1.json")
}

fn save_claude_last_good(account: Option<u64>, u: &ProviderUsage) {
    if let Ok(json) = serde_json::to_string(&SavedClaudeQuota::from_usage(account, u)) {
        let _ = fs::create_dir_all(settings_dir());
        let _ = atomic_write_file(&claude_last_good_path(), &json);
    }
}

pub fn provider_display_name(id: &str) -> &'static str {
    match id {
        "claude" => "Claude",
        "antigravity" => "Antigravity",
        "codex" => "OpenAI Codex",
        "gemini" => "Gemini CLI",
        "copilot" => "GitHub Copilot",
        "cursor" => "Cursor",
        "openrouter" => "OpenRouter",
        _ => "Provider",
    }
}

pub fn provider_auth_hint(id: &str) -> String {
    match id {
        "claude" => i18n::pick(
            "Auto-reads ~/.claude/.credentials.json",
            "~/.claude/.credentials.json otomatik okunur",
        )
        .to_string(),
        "antigravity" => i18n::pick(
            "Live quota via agy -p \"/usage\"",
            "agy -p \"/usage\" ile canlı kota",
        )
        .to_string(),
        "codex" => i18n::pick(
            "Auto-reads ~/.codex/auth.json",
            "~/.codex/auth.json otomatik okunur",
        )
        .to_string(),
        "gemini" => i18n::pick(
            "Workspace / Enterprise ~/.gemini/oauth_creds.json",
            "Workspace / Kurumsal ~/.gemini/oauth_creds.json",
        )
        .to_string(),
        "copilot" => i18n::pick(
            "Auto-reads GitHub CLI (gh auth token) or PAT",
            "GitHub CLI (gh auth token) veya PAT",
        )
        .to_string(),
        "cursor" => i18n::pick(
            "Paste WorkosCursorSessionToken cookie",
            "WorkosCursorSessionToken çerezini yapıştır",
        )
        .to_string(),
        "openrouter" => i18n::pick(
            "Paste OpenRouter API key (sk-or-...)",
            "OpenRouter API anahtarını yapıştır (sk-or-...)",
        )
        .to_string(),
        _ => String::new(),
    }
}

pub fn provider_needs_manual_token(id: &str) -> bool {
    matches!(id, "copilot" | "cursor" | "openrouter")
}

pub fn open_https_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    let _ = Command::new("cmd")
        .args(["/C", "start", "", url])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

pub fn launch_claude_login() -> std::io::Result<Child> {
    Command::new("cmd.exe")
        .args(["/D", "/C", "claude auth login"])
        .current_dir(user_home())
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
}

pub fn launch_cli_login(id: &str) {
    match id {
        "claude" => {
            let _ = launch_claude_login();
        }
        "antigravity" => {
            if let Some(agy) = find_agy_exe() {
                // raw_arg: std's quoting would turn the inner quotes into \" which cmd.exe
                // doesn't understand, breaking paths with spaces.
                let _ = Command::new("cmd")
                    .arg("/K")
                    .raw_arg(format!("\"\"{}\" login\"", agy.display()))
                    .spawn();
            } else {
                open_https_url("https://antigravity.google");
            }
        }
        "codex" => {
            let _ = Command::new("cmd")
                .args(["/K", "codex login"])
                .spawn();
        }
        "copilot" => {
            let _ = Command::new("cmd")
                .args(["/K", "gh auth login"])
                .spawn();
        }
        "gemini" => {
            let _ = Command::new("cmd")
                .args(["/K", "gemini"])
                .spawn();
        }
        "cursor" => open_https_url("https://cursor.com/settings"),
        "openrouter" => open_https_url("https://openrouter.ai/settings/keys"),
        _ => {}
    }
}

/// Runs a CLI binary on an isolated invisible Win32 desktop + Job Object so neither the binary
/// nor ANY of its child/grandchild processes (like `agy --bg-updater` -> `conhost.exe`) can EVER
/// flash a black console window or disrupt fullscreen games.
fn run_silent_cli(exe: &str, args: &[&str], timeout_secs: u64) -> Result<(i32, String, String), String> {
    let cwd = settings_dir();
    let _ = fs::create_dir_all(&cwd);

    let mut cmd_str = quote_win_arg(exe);
    for a in args {
        cmd_str.push(' ');
        cmd_str.push_str(&quote_win_arg(a));
    }
    let mut cmd_w = to_wide_z(&cmd_str);
    let cwd_w = to_wide_z(&cwd.to_string_lossy());
    let mut desk_w = to_wide_z("WinSta0\\AIUsageTray_HiddenDesk");
    let use_hidden_desk = ensure_hidden_desktop();

    unsafe {
        let sa = SecAttr {
            n_length: std::mem::size_of::<SecAttr>() as u32,
            lp_security_descriptor: ptr::null_mut(),
            b_inherit_handle: 1,
        };

        // Providers are fetched in parallel. Our pipe write ends are inheritable, so without this
        // lock another thread's CreateProcessW (bInheritHandles=TRUE) could leak them into an
        // unrelated child, delaying our EOF until that child exits. Held only until the
        // inheritable handles are closed below — not while waiting for the process.
        static SPAWN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let spawn_guard = SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let mut out_rd: HANDLE = ptr::null_mut();
        let mut out_wr: HANDLE = ptr::null_mut();
        let mut err_rd: HANDLE = ptr::null_mut();
        let mut err_wr: HANDLE = ptr::null_mut();

        if CreatePipe(&mut out_rd, &mut out_wr, &sa, 0) == 0 {
            return Err("CreatePipe stdout failed".to_string());
        }
        if CreatePipe(&mut err_rd, &mut err_wr, &sa, 0) == 0 {
            CloseHandle(out_rd);
            CloseHandle(out_wr);
            return Err("CreatePipe stderr failed".to_string());
        }
        SetHandleInformation(out_rd, HANDLE_FLAG_INHERIT, 0);
        SetHandleInformation(err_rd, HANDLE_FLAG_INHERIT, 0);

        let nul_w = to_wide_z("NUL");
        let nul_h = CreateFileW(
            nul_w.as_ptr(),
            0x8000_0000, // GENERIC_READ
            3,           // FILE_SHARE_READ | FILE_SHARE_WRITE
            &sa,
            3, // OPEN_EXISTING
            0,
            ptr::null_mut(),
        );

        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
        si.wShowWindow = 0; // SW_HIDE
        si.hStdInput = if nul_h != INVALID_HANDLE_VALUE { nul_h } else { ptr::null_mut() };
        si.hStdOutput = out_wr;
        si.hStdError = err_wr;
        if use_hidden_desk {
            si.lpDesktop = desk_w.as_mut_ptr();
        }

        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let created = CreateProcessW(
            ptr::null(),
            cmd_w.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1, // bInheritHandles = TRUE
            DETACHED_PROCESS | CREATE_SUSPENDED,
            ptr::null(),
            cwd_w.as_ptr(),
            &si,
            &mut pi,
        );

        // Close parent ends of child stdio handles immediately
        CloseHandle(out_wr);
        CloseHandle(err_wr);
        if nul_h != INVALID_HANDLE_VALUE && !nul_h.is_null() {
            CloseHandle(nul_h);
        }
        drop(spawn_guard);

        if created == 0 {
            CloseHandle(out_rd);
            CloseHandle(err_rd);
            return Err("CreateProcessW failed".to_string());
        }

        // Attach to a Job Object with KILL_ON_JOB_CLOSE | ACTIVE_PROCESS (limit=1) so the kernel
        // physically blocks agy.exe from spawning ANY child processes (--bg-updater, --version, conhost.exe).
        let h_job = CreateJobObjectW(ptr::null(), ptr::null());
        if !h_job.is_null() {
            let mut info: JobExtendedLimitInfo = std::mem::zeroed();
            info.basic.limit_flags = 0x2000 | 0x0008; // KILL_ON_JOB_CLOSE | ACTIVE_PROCESS
            info.basic.active_process_limit = 1;
            let _ = SetInformationJobObject(
                h_job,
                9, // JobObjectExtendedLimitInformation
                &info as *const _ as *const c_void,
                std::mem::size_of::<JobExtendedLimitInfo>() as u32,
            );
            let _ = AssignProcessToJobObject(h_job, pi.hProcess);
        }

        ResumeThread(pi.hThread);
        CloseHandle(pi.hThread);

        let out_rd_num = out_rd as usize;
        let err_rd_num = err_rd as usize;
        let read_all = |h_num: usize| -> String {
            let h = h_num as HANDLE;
            let mut data = Vec::with_capacity(4096);
            let mut buf = [0u8; 4096];
            loop {
                let mut n: u32 = 0;
                let ok = ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, ptr::null_mut());
                if ok == 0 || n == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n as usize]);
                if data.len() > 256 * 1024 {
                    break;
                }
            }
            CloseHandle(h);
            String::from_utf8_lossy(&data).to_string()
        };

        let out_t = std::thread::spawn(move || read_all(out_rd_num));
        let err_t = std::thread::spawn(move || read_all(err_rd_num));

        let wait_res = WaitForSingleObject(pi.hProcess, (timeout_secs * 1000) as u32);
        let mut exit_code: u32 = 1;
        let timed_out = wait_res != 0; // WAIT_OBJECT_0 == 0
        if timed_out {
            if !h_job.is_null() {
                TerminateJobObject(h_job, 1);
            } else {
                TerminateProcess(pi.hProcess, 1);
            }
        } else {
            GetExitCodeProcess(pi.hProcess, &mut exit_code);
        }

        // Closing h_job cleanly terminates any lingering bg-updater child processes
        if !h_job.is_null() {
            CloseHandle(h_job);
        }
        CloseHandle(pi.hProcess);

        let stdout = out_t.join().unwrap_or_default();
        let stderr = err_t.join().unwrap_or_default();
        if timed_out {
            Err("Timeout".to_string())
        } else {
            Ok((exit_code as i32, stdout, stderr))
        }
    }
}

pub fn find_agy_exe() -> Option<PathBuf> {
    let candidates = [
        local_app_data().join("agy").join("bin").join("agy.exe"),
        user_home().join(".local").join("bin").join("agy.exe"),
        user_home().join(".agy").join("bin").join("agy.exe"),
    ];
    for c in candidates {
        if c.exists() {
            return Some(c);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in path_var.split(';') {
            let p = PathBuf::from(dir).join("agy.exe");
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn parse_iso_utc(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn parse_claude_plan(sub: &str, tier: &str) -> Option<String> {
    let low_t = tier.to_lowercase();
    let low_s = sub.to_lowercase();
    if low_t.contains("20x") {
        Some("Max 20x".to_string())
    } else if low_t.contains("5x") {
        Some("Max 5x".to_string())
    } else if low_s.contains("max") {
        Some("Max".to_string())
    } else if low_s.contains("pro") {
        Some("Pro".to_string())
    } else if low_s.contains("team") {
        Some("Team".to_string())
    } else if low_s.contains("enterprise") {
        Some("Enterprise".to_string())
    } else if !sub.is_empty() {
        let mut c = sub.chars();
        Some(match c.next() {
            None => String::new(),
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        })
    } else {
        None
    }
}

fn atomic_write_file(path: &Path, content: &str) -> bool {
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("credentials.json");
    let tmp = path.with_file_name(format!("{}.aiusagetray.tmp", fname));
    if fs::write(&tmp, content).is_err() {
        return false;
    }
    let tmp_w = to_wide_z(&tmp.to_string_lossy());
    let dst_w = to_wide_z(&path.to_string_lossy());
    // MOVEFILE_REPLACE_EXISTING (0x1) | MOVEFILE_WRITE_THROUGH (0x8)
    let ok = unsafe { MoveFileExW(tmp_w.as_ptr(), dst_w.as_ptr(), 0x0000_0001 | 0x0000_0008) };
    if ok == 0 {
        let _ = fs::remove_file(&tmp);
        false
    } else {
        true
    }
}

fn find_claude_exe() -> Option<PathBuf> {
    let candidates = [
        user_home().join(".local").join("bin").join("claude.exe"),
        local_app_data().join("Programs").join("claude").join("claude.exe"),
    ];
    for c in candidates {
        if c.exists() {
            return Some(c);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in path_var.split(';') {
            let p = PathBuf::from(dir).join("claude.exe");
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

struct ClaudeCredentials {
    token: String,
    refresh_token: Option<String>,
    expires_at_ms: Option<i64>,
    account: u64,
    plan: Option<String>,
}

impl ClaudeCredentials {
    fn read(path: &Path) -> std::io::Result<Option<Self>> {
        let raw = fs::read_to_string(path)?;
        let json: Value = serde_json::from_str(&raw)?;
        let oauth = json.get("claudeAiOauth").unwrap_or(&json);
        let field = |key| oauth.get(key).and_then(Value::as_str).unwrap_or("").trim();
        let token = field("accessToken");
        if token.is_empty() {
            return Ok(None);
        }
        let refresh = field("refreshToken");
        let account = field("accountUuid");
        let mut hasher = DefaultHasher::new();
        if account.is_empty() {
            token.hash(&mut hasher);
        } else {
            (account, field("organizationUuid")).hash(&mut hasher);
        }
        Ok(Some(Self {
            token: token.to_string(),
            refresh_token: if refresh.is_empty() { None } else { Some(refresh.to_string()) },
            expires_at_ms: oauth.get("expiresAt").and_then(Value::as_i64).filter(|ms| *ms > 0),
            account: hasher.finish(),
            plan: parse_claude_plan(field("subscriptionType"), field("rateLimitTier")),
        }))
    }

    fn is_expired(&self) -> bool {
        self.expires_at_ms
            .is_some_and(|ms| ms <= Utc::now().timestamp_millis() + 60_000)
    }

    /// Silently refreshes an expired Claude OAuth accessToken without requiring `claude login`.
    /// Tries official `claude auth status` first (if installed), then falls back to OAuth
    /// `refresh_token` grant and preserves all other fields in `~/.claude/.credentials.json`.
    fn refresh_and_save(&self, path: &Path) -> Option<Self> {
        if !is_fullscreen_game_active() {
            if let Some(claude_exe) = find_claude_exe() {
                let exe_str = claude_exe.to_string_lossy().to_string();
                let _ = run_silent_cli(&exe_str, &["auth", "status"], 10);
                if let Ok(Some(fresh)) = Self::read(path) {
                    if fresh.token != self.token && !fresh.is_expired() {
                        return Some(fresh);
                    }
                }
            }
        }

        let rt = self.refresh_token.as_deref()?;
        let body = serde_json::json!({
            "grant_type": "refresh_token",
            "refresh_token": rt,
            "client_id": "9d1c250a-e61b-44d9-88ed-5944d1962f5e"
        })
        .to_string();

        let resp = https_request(
            "POST",
            "console.anthropic.com",
            "/v1/oauth/token",
            &[
                ("Content-Type", "application/json"),
                ("Accept", "application/json"),
            ],
            Some(&body),
            12000,
        )
        .ok()?;

        if resp.status != 200 {
            return None;
        }
        let tok_json: Value = serde_json::from_str(&resp.body).ok()?;
        let new_access = tok_json
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let new_refresh = tok_json
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let expires_in = tok_json
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(28800);
        let new_expires_ms = Utc::now().timestamp_millis() + expires_in * 1000;

        // Guard against account switches or concurrent token rotation while the HTTP call was in flight.
        let current = Self::read(path).ok().flatten()?;
        if current.account != self.account || current.refresh_token.as_deref() != Some(rt) {
            return Some(current);
        }

        let raw = fs::read_to_string(path).ok()?;
        let mut doc: Value = serde_json::from_str(&raw).ok()?;
        let target = if doc.get("claudeAiOauth").and_then(Value::as_object).is_some() {
            doc.get_mut("claudeAiOauth").and_then(Value::as_object_mut)?
        } else {
            doc.as_object_mut()?
        };
        target.insert("accessToken".to_string(), Value::String(new_access.to_string()));
        target.insert("expiresAt".to_string(), Value::Number(new_expires_ms.into()));
        if let Some(nr) = new_refresh {
            target.insert("refreshToken".to_string(), Value::String(nr.to_string()));
        }

        let serialized = serde_json::to_string_pretty(&doc).ok()?;
        if !atomic_write_file(path, &serialized) {
            return None;
        }
        Self::read(path).ok().flatten()
    }

    fn quota(&self) -> Result<Option<crate::winhttp::HttpResponse>, String> {
        if self.expires_at_ms.is_some_and(|ms| ms <= Utc::now().timestamp_millis()) {
            return Ok(None);
        }
        let auth_header = format!("Bearer {}", self.token);
        https_request(
            "GET",
            "api.anthropic.com",
            "/api/oauth/usage",
            &[
                ("Authorization", &auth_header),
                ("anthropic-beta", "oauth-2025-04-20"),
                ("Accept", "application/json"),
            ],
            None,
            12000,
        ).map(Some)
    }
}

fn fetch_claude(settings: &AppSettings) -> ProviderUsage {
    let mut usage = fetch_claude_quota();
    if settings.show_local_stats {
        usage.local_stats = Some(scanner::scan_claude_usage(7));
    }
    usage
}

fn claude_credentials_path() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| user_home().join(".claude"))
        .join(".credentials.json")
}

pub fn claude_credentials_modified() -> Option<std::time::SystemTime> {
    fs::metadata(claude_credentials_path()).ok()?.modified().ok()
}

fn fetch_claude_quota() -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "claude".to_string(),
        provider_name: "Claude".to_string(),
        source_label: "OAuth API".to_string(),
        ..Default::default()
    };

    let cred_path = claude_credentials_path();
    // Settings' connection test can run alongside the app-wide refresh.
    let mut cache = claude_cache().lock().unwrap_or_else(|e| e.into_inner());
    let read_credentials = || ClaudeCredentials::read(&cred_path).or_else(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { Ok(None) } else { Err(e) }
    });
    let mut credentials = match read_credentials() {
        Ok(Some(credentials)) => credentials,
        Ok(None) => {
            cache.select_account(None);
            u.status_code = "noauth".to_string();
            u.error_message = Some(i18n::pick("Sign in to see Claude quota.", "Kota için Claude Code'a giriş yap.").to_string());
            return u;
        }
        Err(_) => {
            u.status_code = "error".to_string();
            u.error_message = Some(i18n::pick("Claude session could not be read.", "Claude oturumu okunamadı.").to_string());
            return cache.with_cached_quota(u);
        }
    };
    u.is_detected_locally = true;
    cache.select_account(Some(credentials.account));
    if cache.retry_after_utc.is_some_and(|retry_at| retry_at > Utc::now()) {
        u.plan_tag = credentials.plan;
        u.status_code = "ratelimit".to_string();
        u.error_message = Some(i18n::pick("Rate limited. Waiting to retry.", "Hız sınırı. Tekrar denenecek.").to_string());
        return cache.with_cached_quota(u);
    }

    let mut resp = credentials.quota();
    if resp.as_ref().is_ok_and(|r| r.as_ref().is_none_or(|r| matches!(r.status, 401 | 403))) {
        let mut updated = false;
        if let Ok(Some(new)) = read_credentials() {
            if (new.token != credentials.token || new.expires_at_ms != credentials.expires_at_ms)
                && !new.is_expired()
            {
                credentials = new;
                updated = true;
            }
        }
        if !updated {
            if let Some(refreshed) = credentials.refresh_and_save(&cred_path) {
                credentials = refreshed;
                updated = true;
            }
        }
        if updated {
            cache.select_account(Some(credentials.account));
            resp = credentials.quota();
        }
    }
    u.plan_tag = credentials.plan;

    match resp {
        Ok(Some(r)) if r.status == 200 => {
            if let Ok(v) = serde_json::from_str::<Value>(&r.body) {
                let defs = [
                    ("five_hour", "5H", "5-hour window", 5.0),
                    ("seven_day", "WK", "Weekly limit", 168.0),
                    ("seven_day_sonnet", "SN", "Sonnet weekly", 168.0),
                    ("seven_day_opus", "OP", "Opus weekly", 168.0),
                ];
                for (key, short, title, hrs) in defs {
                    if let Some(obj) = v.get(key) {
                        if obj.is_object() {
                            if let Some(util) = obj.get("utilization").and_then(|x| x.as_f64()) {
                                let reset = obj
                                    .get("resets_at")
                                    .and_then(|x| x.as_str())
                                    .and_then(parse_iso_utc);
                                u.buckets.push(UsageBucket {
                                    group_key: String::new(),
                                    short_label: short.to_string(),
                                    title: title.to_string(),
                                    utilization_pct: util.clamp(0.0, 100.0),
                                    resets_at_utc: reset,
                                    window_total_hours: hrs,
                                    detail_text: None,
                                    is_available: true,
                                });
                            }
                        }
                    }
                }
                if let Some(extra) = v.get("extra_usage") {
                    if extra.get("is_enabled").and_then(|x| x.as_bool()).unwrap_or(false) {
                        let used = extra.get("used_credits").and_then(|x| x.as_f64()).unwrap_or(0.0) / 100.0;
                        let limit = extra.get("monthly_limit").and_then(|x| x.as_f64()).unwrap_or(0.0) / 100.0;
                        if limit > 0.0 {
                            u.extra_summary = Some(format!(
                                "{}: ${:.2} / ${:.0}",
                                i18n::pick("Extra", "Ekstra"),
                                used,
                                limit
                            ));
                        }
                    }
                }
                cache.retry_after_utc = None;
                if u.buckets.is_empty() {
                    u.status_code = "nodata".to_string();
                    u.error_message = Some(i18n::pick("Claude did not return quota data.", "Claude kota verisi göndermedi.").to_string());
                } else {
                    u.is_connected = true;
                    u.status_code = "live".to_string();
                    u.last_updated_utc = Some(Utc::now());
                    cache.last_good = Some(u.clone());
                    save_claude_last_good(cache.account, &u);
                }
            } else {
                u.status_code = "error".to_string();
                u.error_message = Some("Invalid JSON response".to_string());
            }
        }
        Ok(Some(r)) if r.status == 429 => {
            cache.retry_after_utc = Some(Utc::now() + Duration::seconds(180));
            u.status_code = "ratelimit".to_string();
            u.error_message = Some(
                i18n::pick(
                    "Rate limited (429). Retrying in 3 minutes.",
                    "Hız sınırı (429). 3 dakika sonra tekrar denenecek.",
                )
                .to_string(),
            );
        }
        Ok(None) | Ok(Some(crate::winhttp::HttpResponse { status: 401, .. })) => {
            u.status_code = "expired".to_string();
            u.error_message = Some(
                i18n::pick(
                    "Renew the Claude Code session.",
                    "Claude Code oturumunu yenile.",
                )
                .to_string(),
            );
        }
        Ok(Some(r)) if r.status == 403 => {
            u.status_code = "error".to_string();
            u.error_message = Some(i18n::pick("Claude denied quota access (403).", "Claude kota erişimini reddetti (403).").to_string());
        }
        Ok(Some(r)) => {
            u.status_code = "error".to_string();
            u.error_message = Some(format!("HTTP {}", r.status));
        }
        Err(e) => {
            u.status_code = "error".to_string();
            u.error_message = Some(e);
        }
    }

    if u.is_connected {
        u
    } else {
        cache.with_cached_quota(u)
    }
}

fn fetch_antigravity(settings: &AppSettings) -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "antigravity".to_string(),
        provider_name: "Antigravity".to_string(),
        source_label: "agy /usage".to_string(),
        ..Default::default()
    };

    if settings.show_local_stats {
        u.local_stats = Some(scanner::scan_antigravity_activity(7));
    }

    // While a fullscreen Direct3D game is active, return cached live quota instead of spawning CLI.
    if is_fullscreen_game_active() {
        if let Some(mut cached) = agy_cache().lock().unwrap_or_else(|e| e.into_inner()).clone() {
            cached.local_stats = u.local_stats;
            return cached;
        }
    }

    let Some(agy_path) = find_agy_exe() else {
        if settings.antigravity_has_manual_data {
            return apply_antigravity_manual(u, settings);
        }
        u.status_code = "agy_missing".to_string();
        u.error_message = Some(
            i18n::pick(
                "Antigravity CLI (agy.exe) not found.",
                "Antigravity CLI (agy.exe) bulunamadı.",
            )
            .to_string(),
        );
        return u;
    };
    u.is_detected_locally = true;

    let exe_str = agy_path.to_string_lossy().to_string();
    match run_silent_cli(&exe_str, &["-p", "/usage", "--print-timeout", "25s"], 28) {
        Ok((_code, stdout, stderr)) => {
            let combined = format!("{}\n{}", stdout, stderr);
            let mut parsed_buckets: Vec<UsageBucket> = Vec::new();

            let show_gem = settings.antigravity_show_gemini
                || (!settings.antigravity_show_gemini && !settings.antigravity_show_claude_gpt);
            let show_cg = settings.antigravity_show_claude_gpt;

            for line in stdout.lines() {
                let parts: Vec<&str> = line.split('\t').map(|s| s.trim()).collect();
                if parts.len() < 3 {
                    continue;
                }
                let group = parts[0];
                let metric = parts[1];
                let pct_str = parts[2].trim_end_matches('%').trim();
                let Ok(remaining_pct) = pct_str.parse::<f64>() else {
                    continue;
                };
                let reset = parts.get(3).and_then(|s| parse_iso_utc(s));

                let low_g = group.to_lowercase();
                let is_gem = low_g.contains("gemini");
                let is_cg = low_g.contains("claude") || low_g.contains("gpt");
                if is_gem && !show_gem {
                    continue;
                }
                if is_cg && !show_cg {
                    continue;
                }

                let low_m = metric.to_lowercase();
                let (short, hrs) = if low_m.contains("five") || low_m.contains("5") {
                    ("5H", 5.0)
                } else {
                    ("WK", 168.0)
                };

                parsed_buckets.push(UsageBucket {
                    group_key: group.to_string(),
                    short_label: short.to_string(),
                    title: metric.to_string(),
                    utilization_pct: (100.0 - remaining_pct).clamp(0.0, 100.0),
                    resets_at_utc: reset,
                    window_total_hours: hrs,
                    detail_text: None,
                    is_available: true,
                });
            }

            // Sort: Gemini group first, then Claude/GPT, and always 5H before WK within each group.
            parsed_buckets.sort_by_key(|b| {
                let g_ord = if b.group_key.to_lowercase().contains("gemini") {
                    0
                } else {
                    1
                };
                let w_ord = if b.short_label == "5H" { 0 } else { 1 };
                (g_ord, w_ord)
            });

            if !parsed_buckets.is_empty() {
                u.buckets = parsed_buckets;
                u.is_connected = true;
                u.status_code = "live".to_string();
                u.last_updated_utc = Some(Utc::now());
                *agy_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(u.clone());
                return u;
            }

            let low_err = combined.to_lowercase();
            if low_err.contains("login") || low_err.contains("auth") || low_err.contains("sign in") {
                if settings.antigravity_has_manual_data {
                    return apply_antigravity_manual(u, settings);
                }
                u.status_code = "agy_login".to_string();
                u.error_message = Some(
                    i18n::pick(
                        "Run 'agy login' to enable live quota.",
                        "Canlı kota için 'agy login' çalıştır.",
                    )
                    .to_string(),
                );
            } else if settings.antigravity_has_manual_data {
                return apply_antigravity_manual(u, settings);
            } else {
                u.status_code = "nodata".to_string();
                u.error_message = Some(
                    i18n::pick(
                        "No quota data returned by agy /usage.",
                        "agy /usage kota verisi döndürmedi.",
                    )
                    .to_string(),
                );
            }
        }
        Err(e) => {
            if settings.antigravity_has_manual_data {
                return apply_antigravity_manual(u, settings);
            }
            u.status_code = "error".to_string();
            u.error_message = Some(e);
        }
    }
    u
}

fn apply_antigravity_manual(mut u: ProviderUsage, settings: &AppSettings) -> ProviderUsage {
    u.is_connected = true;
    u.status_code = "manual".to_string();
    u.source_label = i18n::pick("Manual Sync", "Manuel Eşitleme").to_string();
    u.buckets.push(UsageBucket {
        group_key: String::new(),
        short_label: "5H".to_string(),
        title: "Five Hour Limit".to_string(),
        utilization_pct: (100.0 - settings.antigravity_five_hour_remaining).clamp(0.0, 100.0),
        resets_at_utc: parse_iso_utc(&settings.antigravity_five_hour_reset_iso),
        window_total_hours: 5.0,
        detail_text: None,
        is_available: true,
    });
    u.buckets.push(UsageBucket {
        group_key: String::new(),
        short_label: "WK".to_string(),
        title: "Weekly Limit".to_string(),
        utilization_pct: (100.0 - settings.antigravity_weekly_remaining).clamp(0.0, 100.0),
        resets_at_utc: parse_iso_utc(&settings.antigravity_weekly_reset_iso),
        window_total_hours: 168.0,
        detail_text: None,
        is_available: true,
    });
    u.last_updated_utc = parse_iso_utc(&settings.antigravity_last_synced_iso);
    u
}

fn fetch_codex(settings: &AppSettings) -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "codex".to_string(),
        provider_name: "OpenAI Codex".to_string(),
        source_label: "Codex CLI".to_string(),
        ..Default::default()
    };

    if settings.show_local_stats {
        u.local_stats = Some(scanner::scan_codex_usage(7));
    }

    let auth_path = user_home().join(".codex").join("auth.json");
    if !auth_path.exists() {
        u.status_code = "noauth".to_string();
        u.error_message = Some(
            i18n::pick(
                "Sign in with 'codex login' to track Codex quota.",
                "Codex kotası için 'codex login' ile giriş yap.",
            )
            .to_string(),
        );
        return u;
    }
    u.is_detected_locally = true;

    let raw = fs::read_to_string(&auth_path).unwrap_or_default();
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let token = json
        .get("tokens")
        .and_then(|t| t.get("access_token"))
        .and_then(|v| v.as_str())
        .or_else(|| json.get("access_token").and_then(|v| v.as_str()))
        .unwrap_or("")
        .trim();

    if token.is_empty() {
        u.status_code = "noauth".to_string();
        return u;
    }

    let auth_header = format!("Bearer {}", token);
    match https_request(
        "GET",
        "chatgpt.com",
        "/backend-api/wham/usage",
        &[
            ("Authorization", &auth_header),
            ("Accept", "application/json"),
        ],
        None,
        12000,
    ) {
        Ok(r) if r.status == 200 => {
            if let Ok(v) = serde_json::from_str::<Value>(&r.body) {
                if let Some(plan) = v.get("plan_type").and_then(|x| x.as_str()) {
                    let mut c = plan.chars();
                    u.plan_tag = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str());
                }
                if let Some(rl) = v.get("rate_limit") {
                    for (key, short, title, default_hrs) in [
                        ("primary_window", "5H", "Primary window", 5.0),
                        ("secondary_window", "WK", "Weekly window", 168.0),
                    ] {
                        if let Some(w) = rl.get(key) {
                            if let Some(used) = w.get("used_percent").and_then(|x| x.as_f64()) {
                                let reset = w
                                    .get("reset_at")
                                    .and_then(|x| x.as_i64())
                                    .and_then(|ts| DateTime::from_timestamp(ts, 0));
                                let hrs = w
                                    .get("limit_window_seconds")
                                    .and_then(|x| x.as_f64())
                                    .map(|s| s / 3600.0)
                                    .unwrap_or(default_hrs);
                                u.buckets.push(UsageBucket {
                                    group_key: String::new(),
                                    short_label: short.to_string(),
                                    title: title.to_string(),
                                    utilization_pct: used.clamp(0.0, 100.0),
                                    resets_at_utc: reset,
                                    window_total_hours: hrs,
                                    detail_text: None,
                                    is_available: true,
                                });
                            }
                        }
                    }
                }
                if let Some(bal) = v
                    .get("credits")
                    .and_then(|c| c.get("balance"))
                    .and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()))
                    .filter(|bal| bal.abs() >= 0.005)
                {
                    u.extra_summary = Some(format!(
                        "{}: ${:.2}",
                        i18n::pick("Credits", "Kredi"),
                        bal
                    ));
                }
                u.is_connected = true;
                u.status_code = "live".to_string();
                u.last_updated_utc = Some(Utc::now());
            }
        }
        Ok(r) if r.status == 401 || r.status == 403 => {
            u.status_code = "expired".to_string();
            u.error_message = Some(
                i18n::pick("Run 'codex login' to refresh.", "Yenilemek için 'codex login' çalıştır.")
                    .to_string(),
            );
        }
        Ok(r) => {
            u.status_code = "error".to_string();
            u.error_message = Some(format!("HTTP {}", r.status));
        }
        Err(e) => {
            u.status_code = "error".to_string();
            u.error_message = Some(e);
        }
    }
    u
}

fn fetch_gemini_cli(settings: &AppSettings) -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "gemini".to_string(),
        provider_name: "Gemini CLI".to_string(),
        source_label: "Cloud Code API".to_string(),
        ..Default::default()
    };

    if settings.show_local_stats {
        u.local_stats = Some(scanner::scan_gemini_usage(7));
    }

    let cred_path = user_home().join(".gemini").join("oauth_creds.json");
    if !cred_path.exists() {
        u.status_code = "noauth".to_string();
        u.error_message = Some(
            i18n::pick(
                "Workspace/Enterprise Gemini CLI credentials not found.",
                "Workspace/Kurumsal Gemini CLI oturumu bulunamadı.",
            )
            .to_string(),
        );
        return u;
    }
    u.is_detected_locally = true;

    let raw = fs::read_to_string(&cred_path).unwrap_or_default();
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let token = json
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if token.is_empty() {
        u.status_code = "noauth".to_string();
        return u;
    }

    let auth_header = format!("Bearer {}", token);
    match https_request(
        "POST",
        "cloudcode-pa.googleapis.com",
        "/v1internal:retrieveUserQuota",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some("{}"),
        12000,
    ) {
        Ok(r) if r.status == 200 => {
            if let Ok(v) = serde_json::from_str::<Value>(&r.body) {
                if let Some(arr) = v.get("buckets").and_then(|b| b.as_array()) {
                    for b in arr.iter().take(4) {
                        let rem = b
                            .get("remainingFraction")
                            .and_then(|x| x.as_f64())
                            .unwrap_or(1.0)
                            * 100.0;
                        let model = b
                            .get("modelId")
                            .and_then(|x| x.as_str())
                            .unwrap_or("Gemini");
                        let reset = b
                            .get("resetTime")
                            .and_then(|x| x.as_str())
                            .and_then(parse_iso_utc);
                        let short = if model.to_lowercase().contains("pro") {
                            "PRO"
                        } else {
                            "FLS"
                        };
                        u.buckets.push(UsageBucket {
                            group_key: String::new(),
                            short_label: short.to_string(),
                            title: model.to_string(),
                            utilization_pct: (100.0 - rem).clamp(0.0, 100.0),
                            resets_at_utc: reset,
                            window_total_hours: 24.0,
                            detail_text: None,
                            is_available: true,
                        });
                    }
                }
                u.is_connected = true;
                u.status_code = "live".to_string();
                u.last_updated_utc = Some(Utc::now());
            }
        }
        Ok(r) if r.status == 401 || r.status == 403 => {
            u.status_code = "expired".to_string();
            u.error_message = Some(
                i18n::pick("Gemini CLI OAuth token expired.", "Gemini CLI OAuth süresi doldu.")
                    .to_string(),
            );
        }
        Ok(r) => {
            u.status_code = "error".to_string();
            u.error_message = Some(format!("HTTP {}", r.status));
        }
        Err(e) => {
            u.status_code = "error".to_string();
            u.error_message = Some(e);
        }
    }
    u
}

fn fetch_copilot(settings: &AppSettings) -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "copilot".to_string(),
        provider_name: "GitHub Copilot".to_string(),
        source_label: "GitHub API".to_string(),
        ..Default::default()
    };

    let mut token = settings.token_for("copilot");
    if token.is_empty() {
        if let Ok((0, stdout, _)) = run_silent_cli("gh", &["auth", "token"], 8) {
            token = stdout.trim().to_string();
        }
    }
    if token.is_empty() {
        u.status_code = "noauth".to_string();
        u.error_message = Some(
            i18n::pick(
                "Sign in with 'gh auth login' or add a GitHub PAT in Settings.",
                "'gh auth login' ile giriş yap veya Ayarlar'dan GitHub PAT ekle.",
            )
            .to_string(),
        );
        return u;
    }
    u.is_detected_locally = true;

    let auth_header = format!("Bearer {}", token);
    match https_request(
        "GET",
        "api.github.com",
        "/copilot_internal/user",
        &[
            ("Authorization", &auth_header),
            ("Accept", "application/json"),
            ("User-Agent", "AIUsageTray/2.0"),
        ],
        None,
        12000,
    ) {
        Ok(r) if r.status == 200 => {
            if let Ok(v) = serde_json::from_str::<Value>(&r.body) {
                if let Some(plan) = v.get("copilot_plan").and_then(|x| x.as_str()) {
                    u.plan_tag = Some(plan.to_string());
                }
                let reset = v
                    .get("quota_reset_date_utc")
                    .and_then(|x| x.as_str())
                    .and_then(parse_iso_utc);
                if let Some(snaps) = v.get("quota_snapshots") {
                    for (key, short, title) in [
                        ("premium_interactions", "PRM", "Premium requests"),
                        ("chat", "CHT", "Chat"),
                        ("completions", "CMP", "Completions"),
                    ] {
                        if let Some(s) = snaps.get(key) {
                            if let Some(pct_rem) = s.get("percent_remaining").and_then(|x| x.as_f64()) {
                                u.buckets.push(UsageBucket {
                                    group_key: String::new(),
                                    short_label: short.to_string(),
                                    title: title.to_string(),
                                    utilization_pct: (100.0 - pct_rem).clamp(0.0, 100.0),
                                    resets_at_utc: reset,
                                    window_total_hours: 720.0,
                                    detail_text: None,
                                    is_available: true,
                                });
                            }
                        }
                    }
                }
                u.is_connected = true;
                u.status_code = "live".to_string();
                u.last_updated_utc = Some(Utc::now());
            }
        }
        Ok(r) if r.status == 404 => {
            u.status_code = "nocopilot".to_string();
            u.error_message = Some(
                i18n::pick("No active Copilot subscription.", "Aktif Copilot aboneliği yok.")
                    .to_string(),
            );
        }
        Ok(r) if r.status == 401 || r.status == 403 => {
            u.status_code = "expired".to_string();
            u.error_message = Some(
                i18n::pick("GitHub token unauthorized.", "GitHub token yetkisiz.").to_string(),
            );
        }
        Ok(r) => {
            u.status_code = "error".to_string();
            u.error_message = Some(format!("HTTP {}", r.status));
        }
        Err(e) => {
            u.status_code = "error".to_string();
            u.error_message = Some(e);
        }
    }
    u
}

fn fetch_cursor(settings: &AppSettings) -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "cursor".to_string(),
        provider_name: "Cursor".to_string(),
        source_label: "Cursor API".to_string(),
        ..Default::default()
    };

    let token = settings.token_for("cursor");
    if token.is_empty() {
        u.status_code = "cookie".to_string();
        u.error_message = Some(
            i18n::pick(
                "Add WorkosCursorSessionToken in Settings → Connections.",
                "Ayarlar → Bağlantılar'dan WorkosCursorSessionToken ekle.",
            )
            .to_string(),
        );
        return u;
    }
    u.is_detected_locally = true;

    let cookie = if token.contains('=') {
        token
    } else {
        format!("WorkosCursorSessionToken={}", token)
    };

    match https_request(
        "GET",
        "cursor.com",
        "/api/usage",
        &[("Cookie", &cookie), ("Accept", "application/json")],
        None,
        12000,
    ) {
        Ok(r) if r.status == 200 => {
            if let Ok(v) = serde_json::from_str::<Value>(&r.body) {
                if let Some(g4) = v.get("gpt-4") {
                    let used = g4.get("numRequests").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    let max = g4
                        .get("maxRequestUsage")
                        .and_then(|x| x.as_f64())
                        .unwrap_or(500.0);
                    let pct = if max > 0.0 {
                        (used / max * 100.0).clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    u.buckets.push(UsageBucket {
                        group_key: String::new(),
                        short_label: "PRO".to_string(),
                        title: "Premium requests".to_string(),
                        utilization_pct: pct,
                        resets_at_utc: None,
                        window_total_hours: 720.0,
                        detail_text: Some(format!("{:.0}/{:.0}", used, max)),
                        is_available: true,
                    });
                }
                u.is_connected = true;
                u.status_code = "live".to_string();
                u.last_updated_utc = Some(Utc::now());
            }
        }
        Ok(r) if r.status == 401 || r.status == 403 => {
            u.status_code = "expired".to_string();
            u.error_message = Some(
                i18n::pick("Cursor session cookie expired.", "Cursor oturum çerezi geçersiz.")
                    .to_string(),
            );
        }
        Ok(r) => {
            u.status_code = "error".to_string();
            u.error_message = Some(format!("HTTP {}", r.status));
        }
        Err(e) => {
            u.status_code = "error".to_string();
            u.error_message = Some(e);
        }
    }
    u
}

fn fetch_openrouter(settings: &AppSettings) -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "openrouter".to_string(),
        provider_name: "OpenRouter".to_string(),
        source_label: "OpenRouter API".to_string(),
        ..Default::default()
    };

    let key = settings.token_for("openrouter");
    if key.is_empty() {
        u.status_code = "apikey".to_string();
        u.error_message = Some(
            i18n::pick(
                "Add OpenRouter API key in Settings → Connections.",
                "Ayarlar → Bağlantılar'dan OpenRouter API anahtarı ekle.",
            )
            .to_string(),
        );
        return u;
    }
    u.is_detected_locally = true;

    let auth = format!("Bearer {}", key);
    match https_request(
        "GET",
        "openrouter.ai",
        "/api/v1/auth/key",
        &[("Authorization", &auth), ("Accept", "application/json")],
        None,
        12000,
    ) {
        Ok(r) if r.status == 200 => {
            if let Ok(v) = serde_json::from_str::<Value>(&r.body) {
                let data = v.get("data").unwrap_or(&v);
                let usage = data.get("usage").and_then(|x| x.as_f64()).unwrap_or(0.0);
                let limit = data.get("limit").and_then(|x| x.as_f64());
                if let Some(lim) = limit.filter(|&l| l > 0.0) {
                    let pct = (usage / lim * 100.0).clamp(0.0, 100.0);
                    u.buckets.push(UsageBucket {
                        group_key: String::new(),
                        short_label: "CRD".to_string(),
                        title: "Credit limit".to_string(),
                        utilization_pct: pct,
                        resets_at_utc: None,
                        window_total_hours: 0.0,
                        detail_text: Some(format!("${:.2}/${:.2}", usage, lim)),
                        is_available: true,
                    });
                } else {
                    u.extra_summary = Some(format!(
                        "{}: ${:.2}",
                        i18n::pick("Spent", "Harcanan"),
                        usage
                    ));
                }
                u.is_connected = true;
                u.status_code = "live".to_string();
                u.last_updated_utc = Some(Utc::now());
            }
        }
        Ok(r) if r.status == 401 || r.status == 403 => {
            u.status_code = "expired".to_string();
            u.error_message = Some(
                i18n::pick("Invalid OpenRouter API key.", "Geçersiz OpenRouter API anahtarı.")
                    .to_string(),
            );
        }
        Ok(r) => {
            u.status_code = "error".to_string();
            u.error_message = Some(format!("HTTP {}", r.status));
        }
        Err(e) => {
            u.status_code = "error".to_string();
            u.error_message = Some(e);
        }
    }
    u
}

pub fn fetch_single(id: &str, settings: &AppSettings) -> ProviderUsage {
    let mut u = fetch_single_raw(id, settings);
    // A 200 response with an unparsable/unexpected body leaves status_code empty, which the
    // UI showed as a misleading "no data". Surface it as an error instead.
    if u.status_code.is_empty() && !u.is_connected && u.buckets.is_empty() {
        u.status_code = "error".to_string();
        if u.error_message.is_none() {
            u.error_message = Some(
                i18n::pick("Unexpected response from server.", "Sunucudan beklenmeyen yanıt.")
                    .to_string(),
            );
        }
    }
    u
}

fn fetch_single_raw(id: &str, settings: &AppSettings) -> ProviderUsage {
    match id {
        "claude" => fetch_claude(settings),
        "antigravity" => fetch_antigravity(settings),
        "codex" => fetch_codex(settings),
        "gemini" => fetch_gemini_cli(settings),
        "copilot" => fetch_copilot(settings),
        "cursor" => fetch_cursor(settings),
        "openrouter" => fetch_openrouter(settings),
        _ => ProviderUsage {
            provider_id: id.to_string(),
            provider_name: id.to_string(),
            status_code: "error".to_string(),
            ..Default::default()
        },
    }
}

pub fn fetch_all_enabled(settings: &AppSettings) -> Vec<ProviderUsage> {
    let ids: Vec<String> = settings
        .providers
        .iter()
        .filter(|p| p.enabled)
        .map(|p| p.id.clone())
        .collect();

    std::thread::scope(|s| {
        let handles: Vec<_> = ids
            .iter()
            .map(|id| s.spawn(move || fetch_single(id, settings)))
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .collect()
    })
}

#[cfg(test)]
mod claude_tests {
    use super::*;

    #[test]
    fn expired_access_token_does_not_request_live_quota() {
        let credentials = ClaudeCredentials {
            token: "unused-test-token".to_string(),
            refresh_token: None,
            expires_at_ms: Some(Utc::now().timestamp_millis() - 1000),
            account: 1,
            plan: None,
        };
        assert!(matches!(credentials.quota(), Ok(None)));
    }

    #[test]
    fn cached_quota_is_visible_but_inactive_and_cleared_on_account_change() {
        let reset = Utc::now() + Duration::hours(1);
        let mut cache = ClaudeBackoffCache {
            account: Some(1),
            last_good: Some(ProviderUsage {
                buckets: vec![UsageBucket {
                    group_key: String::new(),
                    short_label: "5H".to_string(),
                    title: "5-hour window".to_string(),
                    utilization_pct: 42.0,
                    resets_at_utc: Some(reset),
                    window_total_hours: 5.0,
                    detail_text: None,
                    is_available: true,
                }],
                ..Default::default()
            }),
            retry_after_utc: None,
        };
        let error = ProviderUsage { status_code: "expired".to_string(), ..Default::default() };
        let cached = cache.with_cached_quota(error.clone());
        assert_eq!(cached.status_code, "expired");
        assert_eq!(cached.buckets[0].utilization_pct, 42.0);
        assert_eq!(cached.buckets[0].resets_at_utc, None);
        assert_eq!(cached.most_critical_remaining(), None);
        assert_eq!(cache.last_good.as_ref().unwrap().buckets[0].resets_at_utc, Some(reset));
        cache.select_account(Some(2));
        assert!(cache.with_cached_quota(error).buckets.is_empty());
    }

    #[test]
    fn saved_quota_round_trips_as_inactive_cache() {
        let usage = ProviderUsage {
            plan_tag: Some("Pro".to_string()),
            buckets: vec![UsageBucket {
                group_key: String::new(),
                short_label: "WK".to_string(),
                title: "Weekly limit".to_string(),
                utilization_pct: 12.0,
                resets_at_utc: Some(Utc::now()),
                window_total_hours: 168.0,
                detail_text: None,
                is_available: true,
            }],
            ..Default::default()
        };
        let json = serde_json::to_string(&SavedClaudeQuota::from_usage(Some(7), &usage)).unwrap();
        let saved: SavedClaudeQuota = serde_json::from_str(&json).unwrap();
        assert_eq!(saved.account, Some(7));
        let restored = saved.into_usage();
        assert_eq!(restored.plan_tag.as_deref(), Some("Pro"));
        assert_eq!(restored.buckets[0].utilization_pct, 12.0);
        assert!(!restored.buckets[0].is_available);
        assert_eq!(restored.buckets[0].resets_at_utc, None);
    }
}
