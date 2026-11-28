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
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{
    CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
    CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_INFORMATION, STARTF_USESHOWWINDOW,
    STARTF_USESTDHANDLES, STARTUPINFOW,
};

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

/// Returns true when the user is in an exclusive Direct3D fullscreen game (QUNS_RUNNING_D3D_FULL_SCREEN = 3).
pub fn is_fullscreen_game_active() -> bool {
    unsafe {
        let mut state: i32 = 0;
        SHQueryUserNotificationState(&mut state) == 0 && state == 3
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

struct ClaudeBackoffCache {
    last_good: Option<ProviderUsage>,
    retry_after_utc: Option<DateTime<Utc>>,
}

static CLAUDE_CACHE: OnceLock<Mutex<ClaudeBackoffCache>> = OnceLock::new();

fn claude_cache() -> &'static Mutex<ClaudeBackoffCache> {
    CLAUDE_CACHE.get_or_init(|| {
        Mutex::new(ClaudeBackoffCache {
            last_good: None,
            retry_after_utc: None,
        })
    })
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

pub fn launch_cli_login(id: &str) {
    match id {
        "claude" => {
            let _ = Command::new("cmd")
                .args(["/K", "claude login"])
                .spawn();
        }
        "antigravity" => {
            if let Some(agy) = find_agy_exe() {
                let _ = Command::new("cmd")
                    .args(["/K", &format!("\"{}\" login", agy.display())])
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
            CREATE_NO_WINDOW | CREATE_SUSPENDED,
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

        if created == 0 {
            CloseHandle(out_rd);
            CloseHandle(err_rd);
            return Err("CreateProcessW failed".to_string());
        }

        // Attach to a Job Object with KILL_ON_JOB_CLOSE so bg-updater children cannot outlive the call
        let h_job = CreateJobObjectW(ptr::null(), ptr::null());
        if !h_job.is_null() {
            let mut info: JobExtendedLimitInfo = std::mem::zeroed();
            info.basic.limit_flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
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

fn fetch_claude(settings: &AppSettings) -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "claude".to_string(),
        provider_name: "Claude".to_string(),
        source_label: "OAuth API".to_string(),
        ..Default::default()
    };

    let cred_path = user_home().join(".claude").join(".credentials.json");
    if !cred_path.exists() {
        u.status_code = "noauth".to_string();
        u.error_message = Some(
            i18n::pick(
                "Sign in with 'claude login' to track Claude quota.",
                "Claude kotasını görmek için 'claude login' ile giriş yap.",
            )
            .to_string(),
        );
        return u;
    }
    u.is_detected_locally = true;

    let raw = match fs::read_to_string(&cred_path) {
        Ok(s) => s,
        Err(_) => {
            u.status_code = "error".to_string();
            return u;
        }
    };
    let json: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => {
            u.status_code = "error".to_string();
            return u;
        }
    };

    let oauth = json.get("claudeAiOauth").unwrap_or(&json);
    let token = oauth
        .get("accessToken")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if token.is_empty() {
        u.status_code = "noauth".to_string();
        return u;
    }

    let sub = oauth
        .get("subscriptionType")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let tier = oauth
        .get("rateLimitTier")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    u.plan_tag = parse_claude_plan(sub, tier);

    // Check 429 backoff window
    {
        let cache = claude_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(retry_at) = cache.retry_after_utc {
            let rem_secs = (retry_at - Utc::now()).num_seconds();
            if rem_secs > 0 {
                if let Some(mut cached) = cache.last_good.clone() {
                    cached.status_code = "cache".to_string();
                    cached.error_message = Some(if i18n::is_tr() {
                        format!("Hız sınırı — {}sn sonra tekrar denenecek.", rem_secs)
                    } else {
                        format!("Rate limited — retrying in {}s.", rem_secs)
                    });
                    if settings.show_local_stats {
                        cached.local_stats = Some(scanner::scan_claude_usage(7));
                    }
                    return cached;
                }
            }
        }
    }

    let auth_header = format!("Bearer {}", token);
    let resp = https_request(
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
    );

    match resp {
        Ok(r) if r.status == 200 => {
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
                u.is_connected = true;
                u.status_code = "live".to_string();
                u.last_updated_utc = Some(Utc::now());
                let mut cache = claude_cache().lock().unwrap_or_else(|e| e.into_inner());
                cache.last_good = Some(u.clone());
                cache.retry_after_utc = None;
            } else {
                u.status_code = "error".to_string();
                u.error_message = Some("Invalid JSON response".to_string());
            }
        }
        Ok(r) if r.status == 429 => {
            let mut cache = claude_cache().lock().unwrap_or_else(|e| e.into_inner());
            cache.retry_after_utc = Some(Utc::now() + Duration::seconds(180));
            if let Some(mut cached) = cache.last_good.clone() {
                cached.status_code = "cache".to_string();
                cached.error_message = Some(
                    i18n::pick(
                        "Rate limited — retrying in 3m.",
                        "Hız sınırı — 3dk sonra tekrar denenecek.",
                    )
                    .to_string(),
                );
                if settings.show_local_stats {
                    cached.local_stats = Some(scanner::scan_claude_usage(7));
                }
                return cached;
            }
            u.status_code = "ratelimit".to_string();
            u.error_message = Some(
                i18n::pick(
                    "Rate limited (429). Retrying in 3 minutes.",
                    "Hız sınırı (429). 3 dakika sonra tekrar denenecek.",
                )
                .to_string(),
            );
        }
        Ok(r) if r.status == 401 || r.status == 403 => {
            u.status_code = "expired".to_string();
            u.error_message = Some(
                i18n::pick(
                    "Session expired. Run 'claude login' to refresh.",
                    "Oturum süresi doldu. Yenilemek için 'claude login' çalıştır.",
                )
                .to_string(),
            );
        }
        Ok(r) => {
            u.status_code = "error".to_string();
            u.error_message = Some(format!("HTTP {}", r.status));
        }
        Err(e) => {
            let cache = claude_cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut cached) = cache.last_good.clone() {
                cached.status_code = "cache".to_string();
                if settings.show_local_stats {
                    cached.local_stats = Some(scanner::scan_claude_usage(7));
                }
                return cached;
            }
            u.status_code = "error".to_string();
            u.error_message = Some(e);
        }
    }

    if settings.show_local_stats {
        u.local_stats = Some(scanner::scan_claude_usage(7));
    }
    u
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

fn fetch_gemini_cli() -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "gemini".to_string(),
        provider_name: "Gemini CLI".to_string(),
        source_label: "Cloud Code API".to_string(),
        ..Default::default()
    };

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
    match id {
        "claude" => fetch_claude(settings),
        "antigravity" => fetch_antigravity(settings),
        "codex" => fetch_codex(settings),
        "gemini" => fetch_gemini_cli(),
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
