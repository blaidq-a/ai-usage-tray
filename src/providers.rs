use crate::fsutil::{atomic_write_app_file, atomic_write_if, prepare_app_dir};
use crate::i18n;
use crate::models::{
    local_app_data, settings_dir, user_home, AppSettings, ProviderUsage, UsageBucket, PROVIDER_IDS,
};
use crate::scanner;
use crate::winhttp::https_request;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::ffi::{c_void, OsStr, OsString};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::windows::ffi::OsStrExt;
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
    CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
    PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect, IsWindowVisible, GWL_STYLE,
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
    fn CompareStringOrdinal(
        string1: *const u16,
        count1: i32,
        string2: *const u16,
        count2: i32,
        ignore_case: i32,
    ) -> i32;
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
    fn WriteFile(
        h_file: HANDLE,
        lp_buffer: *const u8,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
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
}

const CLAUDE_CODE_USER_AGENT: &str = "claude-code/2.1.273";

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
        if !matches!(usage.status_code.as_str(), "expired" | "ratelimit") {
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
        let _ = atomic_write_app_file(&claude_last_good_path(), json.as_bytes());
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

/// A 429 from a quota endpoint; the rate guard reads the hint and owns the wait.
fn mark_rate_limited(u: &mut ProviderUsage, r: &crate::winhttp::HttpResponse) {
    u.status_code = "ratelimit".to_string();
    u.retry_after_hint = r.retry_after.clone();
    u.error_message = Some(i18n::pick("Rate limited (429).", "Hız sınırı (429).").to_string());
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
    launch_login("claude", &["auth", "login"])
}

pub fn launch_cli_login(id: &str) {
    match id {
        "claude" => {
            let _ = launch_claude_login();
        }
        "antigravity" => {
            if launch_login("agy", &["login"]).is_err() {
                open_https_url("https://antigravity.google");
            }
        }
        "codex" => {
            let _ = launch_login("codex", &["login"]);
        }
        "copilot" => {
            let _ = launch_login("gh", &["auth", "login"]);
        }
        "gemini" => {
            let _ = launch_login("gemini", &[]);
        }
        "cursor" => open_https_url("https://cursor.com/settings"),
        "openrouter" => open_https_url("https://openrouter.ai/settings/keys"),
        _ => {}
    }
}

fn resolve_cli(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".into());
    let app = std::env::current_exe().ok()?;
    let current = std::env::current_dir().ok()?;
    let excluded = [app.parent()?.canonicalize().ok()?, current.canonicalize().ok()?];
    // Known per-user install locations win over PATH, so a shim planted in a writable
    // PATH directory cannot shadow the real CLI during automatic quota refreshes.
    resolve_installed_cli(name, &user_home(), &local_app_data(), &excluded)
        .or_else(|| resolve_on_path(name, &path, &extensions, &excluded))
}

fn resolve_installed_cli(name: &str, home: &Path, local: &Path, excluded: &[PathBuf]) -> Option<PathBuf> {
    let locations: &[(&Path, &str)] = match name {
        "agy" => &[
            (local, r"agy\bin\agy.exe"),
            (home, r".local\bin\agy.exe"),
            (home, r".agy\bin\agy.exe"),
        ],
        "claude" => &[
            (home, r".local\bin\claude.exe"),
            (local, r"Programs\claude\claude.exe"),
        ],
        _ => return None,
    };
    locations.iter().map(|(dir, suffix)| dir.join(suffix))
        .find(|candidate| valid_cli_candidate(candidate, excluded))
}

fn is_excluded_cli_dir(dir: &Path, excluded: &[PathBuf]) -> bool {
    excluded.iter().any(|skip| dir.to_string_lossy().eq_ignore_ascii_case(&skip.to_string_lossy()))
}

fn valid_cli_candidate(path: &Path, excluded: &[PathBuf]) -> bool {
    path.is_absolute() && path.canonicalize().is_ok_and(|target| {
        target.parent().is_some_and(|dir| !is_excluded_cli_dir(dir, excluded)) && target.is_file()
    })
}

fn resolve_on_path(name: &str, path: &OsStr, extensions: &str, excluded: &[PathBuf]) -> Option<PathBuf> {
    let extensions: Vec<_> = extensions.split(';').filter_map(|ext| {
        [".exe", ".cmd", ".bat"].into_iter().find(|supported| supported.eq_ignore_ascii_case(ext))
    }).collect();
    for dir in std::env::split_paths(path).filter(|dir| dir.is_absolute()) {
        let Ok(resolved) = dir.canonicalize() else { continue };
        if is_excluded_cli_dir(&resolved, excluded) {
            continue;
        }
        for ext in &extensions {
            let candidate = dir.join(format!("{name}{ext}"));
            if valid_cli_candidate(&candidate, excluded) {
                // cmd.exe and batch shims need the original Win32 path. Canonicalization may add a verbatim prefix.
                return Some(candidate);
            }
        }
    }
    None
}

const SHIM_ENV: &str = "AIUT_SHIM";
const NO_CWD_SEARCH_ENV: &str = "NoDefaultCurrentDirectoryInExePath";

fn cli_invocation(path: &Path, args: &[&str]) -> io::Result<(PathBuf, Option<String>)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "unsafe CLI command");
    if !path.is_absolute() {
        return Err(invalid());
    }
    let extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
    if extension.eq_ignore_ascii_case("exe") {
        return Ok((path.to_path_buf(), None));
    }
    if !["cmd", "bat"].iter().any(|ext| extension.eq_ignore_ascii_case(ext)) {
        return Err(invalid());
    }
    let system_root = std::env::var_os("SystemRoot").map(PathBuf::from).ok_or_else(invalid)?;
    if !system_root.is_absolute() {
        return Err(invalid());
    }
    // All callers pass constant CLI arguments. Only the script path comes from PATH.
    if path.as_os_str().encode_wide().any(|unit| matches!(unit, 0 | 10 | 13 | 34))
        || args.iter().any(|arg| arg.is_empty() || !arg.bytes().all(|b| {
            b.is_ascii_alphanumeric() || b"-_./:".contains(&b)
        }))
    {
        return Err(invalid());
    }
    let mut command = format!("/d /s /v:off /c \"\"%{SHIM_ENV}%\"");
    for arg in args {
        command.push(' ');
        command.push_str(arg);
    }
    command.push('"');
    Ok((system_root.join("System32").join("cmd.exe"), Some(command)))
}

fn cli_environment(shim_path: Option<&Path>) -> Vec<u16> {
    let mut vars: Vec<_> = std::env::vars_os().filter(|(key, _)| {
        let key = key.to_string_lossy();
        !key.eq_ignore_ascii_case(NO_CWD_SEARCH_ENV)
            && !(shim_path.is_some() && key.eq_ignore_ascii_case(SHIM_ENV))
    }).collect();
    vars.push((NO_CWD_SEARCH_ENV.into(), "1".into()));
    if let Some(path) = shim_path {
        vars.push((SHIM_ENV.into(), path.as_os_str().to_owned()));
    }
    // Windows requires the block sorted case-insensitively by ordinal (CompareStringOrdinal with
    // ignore-case), which differs from Rust's Unicode to_uppercase for characters such as 'ß'.
    let mut keyed: Vec<(Vec<u16>, (std::ffi::OsString, std::ffi::OsString))> = vars
        .into_iter()
        .map(|var| (var.0.encode_wide().collect(), var))
        .collect();
    keyed.sort_by(|(a, _), (b, _)| env_key_order(a, b));
    let vars = keyed.into_iter().map(|(_, var)| var);
    let mut block = Vec::new();
    for (key, value) in vars {
        block.extend(key.encode_wide().chain([b'=' as u16]).chain(value.encode_wide()).chain([0]));
    }
    block.push(0);
    block
}

fn env_key_order(a: &[u16], b: &[u16]) -> std::cmp::Ordering {
    let result = unsafe {
        CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1)
    };
    match result {
        1 => std::cmp::Ordering::Less,
        3 => std::cmp::Ordering::Greater,
        2 => std::cmp::Ordering::Equal,
        _ => a.cmp(b),
    }
}

fn launch_login(name: &str, args: &[&str]) -> io::Result<Child> {
    let path = resolve_cli(name).ok_or(io::ErrorKind::NotFound)?;
    let (application, shim) = cli_invocation(&path, args)?;
    let mut command = Command::new(application);
    if let Some(shim) = shim {
        command.env(SHIM_ENV, &path).raw_arg(shim);
    } else {
        command.args(args);
    }
    command
        .env(NO_CWD_SEARCH_ENV, "1")
        .current_dir(prepare_app_dir(&settings_dir(), &local_app_data())?)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
}

/// Runs a CLI binary on an isolated invisible Win32 desktop + Job Object so neither the binary
/// nor ANY of its child/grandchild processes (like `agy --bg-updater` -> `conhost.exe`) can EVER
/// flash a black console window or disrupt fullscreen games.
fn run_silent_cli(exe: &Path, args: &[&str], timeout_secs: u64) -> Result<(i32, String, String), String> {
    let cwd = prepare_app_dir(&settings_dir(), &local_app_data()).map_err(|e| e.to_string())?;
    run_silent_cli_in(exe, args, timeout_secs, &cwd)
}

fn run_silent_cli_in(exe: &Path, args: &[&str], timeout_secs: u64, cwd: &Path) -> Result<(i32, String, String), String> {
    run_silent_cli_session(exe, args, timeout_secs, cwd, None, None)
}

/// Like `run_silent_cli_in`, for a CLI that talks over stdin/stdout (`codex app-server`): writes
/// `input` and keeps stdin open, then stops the whole process tree as soon as `done(stdout)`
/// holds. Still on the hidden desktop inside the job.
fn run_silent_cli_session(
    exe: &Path,
    args: &[&str],
    timeout_secs: u64,
    cwd: &Path,
    input: Option<&[u8]>,
    done: Option<fn(&str) -> bool>,
) -> Result<(i32, String, String), String> {
    let (application, shim) = cli_invocation(exe, args).map_err(|e| e.to_string())?;

    let mut command = OsString::from("\"");
    command.push(&application);
    command.push("\"");
    let environment = cli_environment(shim.as_ref().map(|_| exe));
    if let Some(shim) = shim {
        command.push(" ");
        command.push(shim);
    } else {
        for arg in args {
            command.push(" ");
            command.push(quote_win_arg(arg));
        }
    }
    let app_w: Vec<_> = application.as_os_str().encode_wide().chain([0]).collect();
    let mut cmd_w: Vec<_> = command.encode_wide().chain([0]).collect();
    let cwd_w: Vec<_> = cwd.as_os_str().encode_wide().chain([0]).collect();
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
        let mut in_rd: HANDLE = ptr::null_mut();
        let mut in_wr: HANDLE = ptr::null_mut();
        if input.is_some() {
            if CreatePipe(&mut in_rd, &mut in_wr, &sa, 0) == 0 {
                CloseHandle(out_rd);
                CloseHandle(out_wr);
                CloseHandle(err_rd);
                CloseHandle(err_wr);
                return Err("CreatePipe stdin failed".to_string());
            }
            SetHandleInformation(in_wr, HANDLE_FLAG_INHERIT, 0);
        }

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
        si.hStdInput = if !in_rd.is_null() {
            in_rd
        } else if nul_h != INVALID_HANDLE_VALUE {
            nul_h
        } else {
            ptr::null_mut()
        };
        si.hStdOutput = out_wr;
        si.hStdError = err_wr;
        if use_hidden_desk {
            si.lpDesktop = desk_w.as_mut_ptr();
        }

        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let created = CreateProcessW(
            app_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1, // bInheritHandles = TRUE
            CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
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
        if !in_rd.is_null() {
            CloseHandle(in_rd);
        }
        drop(spawn_guard);

        if created == 0 {
            CloseHandle(out_rd);
            CloseHandle(err_rd);
            if !in_wr.is_null() {
                CloseHandle(in_wr);
            }
            return Err("CreateProcessW failed".to_string());
        }

        // A shim needs child processes. Keep the whole process tree bounded and in the job.
        let h_job = CreateJobObjectW(ptr::null(), ptr::null());
        let mut info: JobExtendedLimitInfo = std::mem::zeroed();
        info.basic.limit_flags = 0x2000 | 0x0008; // KILL_ON_JOB_CLOSE | ACTIVE_PROCESS
        info.basic.active_process_limit = 16;
        if h_job.is_null()
            || SetInformationJobObject(
                h_job,
                9, // JobObjectExtendedLimitInformation
                &info as *const _ as *const c_void,
                std::mem::size_of::<JobExtendedLimitInfo>() as u32,
            ) == 0
            || AssignProcessToJobObject(h_job, pi.hProcess) == 0
        {
            let err = io::Error::last_os_error();
            TerminateProcess(pi.hProcess, 1);
            if !h_job.is_null() {
                CloseHandle(h_job);
            }
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            CloseHandle(out_rd);
            CloseHandle(err_rd);
            if !in_wr.is_null() {
                CloseHandle(in_wr);
            }
            return Err(format!("Could not configure CLI job: {err}"));
        }

        ResumeThread(pi.hThread);
        CloseHandle(pi.hThread);

        if let Some(input) = input {
            let mut written: u32 = 0;
            WriteFile(in_wr, input.as_ptr(), input.len() as u32, &mut written, ptr::null_mut());
        }

        let out_rd_num = out_rd as usize;
        let err_rd_num = err_rd as usize;
        let job_num = h_job as usize;
        let read_all = move |h_num: usize, done: Option<fn(&str) -> bool>| -> String {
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
                if done.is_some_and(|done| done(&String::from_utf8_lossy(&data))) {
                    // The answer is in; end the server instead of waiting for it to exit.
                    TerminateJobObject(job_num as HANDLE, 0);
                    break;
                }
            }
            CloseHandle(h);
            String::from_utf8_lossy(&data).to_string()
        };

        let out_t = std::thread::spawn(move || read_all(out_rd_num, done));
        let err_t = std::thread::spawn(move || read_all(err_rd_num, None));

        let wait_res = WaitForSingleObject(pi.hProcess, (timeout_secs * 1000) as u32);
        let mut exit_code: u32 = 1;
        let timed_out = wait_res != 0; // WAIT_OBJECT_0 == 0
        if timed_out {
            TerminateJobObject(h_job, 1);
        } else {
            GetExitCodeProcess(pi.hProcess, &mut exit_code);
            // Lingering children (agy --bg-updater, conhost) may hold the pipe write ends; end
            // them so the readers reach EOF. The job handle stays open until the reader is done.
            TerminateJobObject(h_job, 0);
        }

        // Join the stdout reader before closing the job: it may still call TerminateJobObject.
        let stdout = out_t.join().unwrap_or_default();
        if !in_wr.is_null() {
            CloseHandle(in_wr);
        }
        // Closing h_job cleanly terminates any lingering bg-updater child processes
        CloseHandle(h_job);
        CloseHandle(pi.hProcess);

        let stderr = err_t.join().unwrap_or_default();
        if timed_out {
            Err("Timeout".to_string())
        } else {
            Ok((exit_code as i32, stdout, stderr))
        }
    }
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

struct ClaudeCredentials {
    token: String,
    refresh_token: Option<String>,
    expires_at_ms: Option<i64>,
    account: u64,
    plan: Option<String>,
    organization: Option<String>,
}

const MAX_CREDENTIALS_BYTES: u64 = 1024 * 1024;

/// Reads a credentials file, refusing anything larger than `MAX_CREDENTIALS_BYTES`.
fn read_credentials_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(MAX_CREDENTIALS_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CREDENTIALS_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "credentials file too large"));
    }
    Ok(bytes)
}

impl ClaudeCredentials {
    fn read(path: &Path) -> std::io::Result<Option<Self>> {
        let json: Value = serde_json::from_slice(&read_credentials_file(path)?)?;
        Ok(Self::from_document(&json))
    }

    fn from_document(json: &Value) -> Option<Self> {
        let oauth = json.get("claudeAiOauth").unwrap_or(json);
        let field = |key| oauth.get(key).and_then(Value::as_str).unwrap_or("").trim();
        let token = field("accessToken");
        if token.is_empty() {
            return None;
        }
        let refresh = field("refreshToken");
        let account = field("accountUuid");
        let mut hasher = DefaultHasher::new();
        if account.is_empty() {
            token.hash(&mut hasher);
        } else {
            (account, field("organizationUuid")).hash(&mut hasher);
        }
        Some(Self {
            token: token.to_string(),
            refresh_token: if refresh.is_empty() { None } else { Some(refresh.to_string()) },
            expires_at_ms: oauth.get("expiresAt").and_then(Value::as_i64).filter(|ms| *ms > 0),
            account: hasher.finish(),
            plan: parse_claude_plan(field("subscriptionType"), field("rateLimitTier")),
            organization: Some(field("organizationUuid").to_string()).filter(|o| !o.is_empty()),
        })
    }

    fn same_refresh(&self, other: &Self) -> bool {
        self.account == other.account && self.refresh_token == other.refresh_token
            && self.token == other.token && self.expires_at_ms == other.expires_at_ms
    }

    /// Silently refreshes an expired Claude OAuth accessToken without requiring `claude login`.
    /// Tries official `claude auth status` first (if installed), then falls back to OAuth
    /// `refresh_token` grant and preserves all other fields in `~/.claude/.credentials.json`.
    fn refresh_and_save(&self, path: &Path) -> Option<Self> {
        if !is_fullscreen_game_active() {
            if let Some(claude_exe) = resolve_cli("claude") {
                let _ = run_silent_cli(&claude_exe, &["auth", "status"], 10);
                if let Ok(Some(fresh)) = Self::read(path) {
                    if !self.same_refresh(&fresh) {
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
        let new_expires_ms = Utc::now().timestamp_millis().saturating_add(expires_in.saturating_mul(1000));
        self.save_refreshed(path, new_access, new_refresh, new_expires_ms)
    }

    fn save_refreshed(&self, path: &Path, access: &str, refresh: Option<&str>, expires_ms: i64) -> Option<Self> {
        let original = read_credentials_file(path).ok()?;
        let mut doc: Value = serde_json::from_slice(&original).ok()?;
        let current = Self::from_document(&doc)?;
        if !self.same_refresh(&current) {
            return Some(current);
        }
        let target = if doc.get("claudeAiOauth").and_then(Value::as_object).is_some() {
            doc.get_mut("claudeAiOauth").and_then(Value::as_object_mut)?
        } else {
            doc.as_object_mut()?
        };
        target.insert("accessToken".to_string(), Value::String(access.to_string()));
        target.insert("expiresAt".to_string(), Value::Number(expires_ms.into()));
        if let Some(refresh) = refresh {
            target.insert("refreshToken".to_string(), Value::String(refresh.to_string()));
        }

        let serialized = serde_json::to_string_pretty(&doc).ok()?;
        // Recheck the exact document after syncing the temp file, immediately before replacement.
        // An external process can still replace the file between this read and the Win32 rename.
        atomic_write_if(path, serialized.as_bytes(), || Ok(read_credentials_file(path)? == original)).ok()?;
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
            "/api/oauth/usage?cedar_ember=1",
            &[
                ("Authorization", &auth_header),
                ("anthropic-beta", "oauth-2025-04-20"),
                ("Accept", "application/json"),
                // Same identity Claude Code itself uses; the generic app agent gets 429s far sooner.
                ("User-Agent", CLAUDE_CODE_USER_AGENT),
            ],
            None,
            12000,
        ).map(Some)
    }
}

fn fetch_claude(settings: &AppSettings) -> ProviderUsage {
    let local_stats = settings.show_local_stats.then(|| scanner::scan_claude_usage(7));
    let mut usage = fetch_claude_quota();
    usage.local_stats = local_stats;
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

    let mut resp = credentials.quota();
    if resp.as_ref().is_ok_and(|r| r.as_ref().is_none_or(|r| matches!(r.status, 401 | 403))) {
        let mut updated = false;
        if let Ok(Some(new)) = read_credentials() {
            if !credentials.same_refresh(&new) {
                credentials = new;
                updated = true;
            }
        }
        if !updated {
            let refreshed = credentials.refresh_and_save(&cred_path).or_else(|| {
                read_credentials().ok().flatten().filter(|new| !credentials.same_refresh(new))
            });
            if let Some(refreshed) = refreshed {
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
                if u.buckets.is_empty() {
                    u.status_code = "nodata".to_string();
                    u.error_message = Some(i18n::pick("Claude did not return quota data.", "Claude kota verisi göndermedi.").to_string());
                } else {
                    u.is_connected = true;
                    u.status_code = "live".to_string();
                    u.last_updated_utc = Some(Utc::now());
                    u.reset_credits = crate::reset_credits::parse_claude(&v, Utc::now());
                    cache.last_good = Some(u.clone());
                    save_claude_last_good(cache.account, &u);
                }
            } else {
                u.status_code = "error".to_string();
                u.error_message = Some("Invalid JSON response".to_string());
            }
        }
        Ok(Some(r)) if r.status == 429 => mark_rate_limited(&mut u, &r),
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

/// The tab-separated quota table inside `agy usage --json`'s `response` field.
fn parse_agy_usage_json(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout.trim()).ok()?;
    v.get("response").and_then(Value::as_str).map(str::to_string)
}

fn fetch_antigravity(settings: &AppSettings) -> ProviderUsage {
    let mut u = ProviderUsage {
        provider_id: "antigravity".to_string(),
        provider_name: "Antigravity".to_string(),
        source_label: "agy usage".to_string(),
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

    let Some(agy_path) = resolve_cli("agy") else {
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

    // `agy usage --json` answers locally; `agy -p /usage` started a whole agent session, MCP
    // servers included, on every refresh.
    match run_silent_cli(&agy_path, &["usage", "--json"], 20) {
        Ok((_code, stdout, stderr)) => {
            let combined = format!("{}\n{}", stdout, stderr);
            let table = parse_agy_usage_json(&stdout).unwrap_or_else(|| stdout.clone());
            let mut parsed_buckets: Vec<UsageBucket> = Vec::new();

            let show_gem = settings.antigravity_show_gemini
                || (!settings.antigravity_show_gemini && !settings.antigravity_show_claude_gpt);
            let show_cg = settings.antigravity_show_claude_gpt;

            for line in table.lines() {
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
            if ["rate limit", "ratelimit", "rate_limit", "429", "resource_exhausted", "resource exhausted"]
                .iter()
                .any(|k| low_err.contains(k))
            {
                u.status_code = "ratelimit".to_string();
                u.error_message = Some(i18n::pick("Rate limited.", "Hız sınırı.").to_string());
            } else if low_err.contains("login") || low_err.contains("auth") || low_err.contains("sign in") {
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
                        "No quota data returned by agy usage.",
                        "agy usage kota verisi döndürmedi.",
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

/// Codex reset credits, asked at most every 15 minutes (they rarely change) unless a redeem
/// cleared the cache. A failed request keeps the last answer.
fn codex_reset_credits(auth_header: &str, account_id: &str) -> Option<crate::models::ResetCredits> {
    let mut cache = CODEX_CREDITS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Utc::now();
    if let Some((at, key, credits)) = cache.as_ref() {
        if key == account_id && (now - *at).num_minutes() < 15 {
            return credits.clone();
        }
    }
    let mut headers = vec![("Authorization", auth_header), ("Accept", "application/json")];
    if !account_id.is_empty() {
        headers.push(("Chatgpt-Account-Id", account_id));
    }
    let fresh = https_request("GET", "chatgpt.com", "/backend-api/wham/rate-limit-reset-credits", &headers, None, 8000)
        .ok()
        .filter(|r| r.status == 200)
        .and_then(|r| serde_json::from_str::<Value>(&r.body).ok())
        .map(|v| crate::reset_credits::parse_codex(&v, now));
    let credits = match fresh {
        Some(credits) => credits,
        None => cache.as_ref().filter(|(_, key, _)| key == account_id).and_then(|(_, _, c)| c.clone()),
    };
    *cache = Some((now, account_id.to_string(), credits.clone()));
    credits
}

static CODEX_CREDITS: Mutex<Option<(DateTime<Utc>, String, Option<crate::models::ResetCredits>)>> = Mutex::new(None);

/// Redeems a Claude reset grant. The caller has the user's confirmation.
pub fn redeem_claude_credit(grant_id: &str, request_id: &str) -> crate::reset_credits::RedeemOutcome {
    use crate::reset_credits::{claude_outcome, RedeemOutcome};
    let signed_out = || RedeemOutcome::Failed(i18n::pick("Claude session missing", "Claude oturumu yok").into());
    let Ok(Some(creds)) = ClaudeCredentials::read(&claude_credentials_path()) else { return signed_out() };
    let org = creds.organization.clone().or_else(|| {
        // Claude Code's account file grows with history; refuse anything absurdly large.
        use std::io::Read;
        let mut raw = Vec::new();
        fs::File::open(user_home().join(".claude.json")).ok()?.take(16 * 1024 * 1024 + 1).read_to_end(&mut raw).ok()?;
        if raw.len() > 16 * 1024 * 1024 {
            return None;
        }
        let v: Value = serde_json::from_slice(&raw).ok()?;
        v.pointer("/oauthAccount/organizationUuid").and_then(Value::as_str).map(str::to_string)
    });
    let Some(org) = org.filter(|o| o.chars().all(|c| c.is_ascii_hexdigit() || c == '-') && !o.is_empty()) else {
        return signed_out();
    };
    let auth = format!("Bearer {}", creds.token);
    let body = serde_json::json!({"program": "cedar_ember", "grant_id": grant_id, "request_id": request_id}).to_string();
    let path = format!("/api/organizations/{org}/reset_rate_limits");
    let resp = https_request(
        "POST",
        "api.anthropic.com",
        &path,
        &[
            ("Authorization", &auth),
            ("anthropic-beta", "oauth-2025-04-20"),
            ("User-Agent", CLAUDE_CODE_USER_AGENT),
            ("Content-Type", "application/json"),
            ("Accept", "application/json"),
        ],
        Some(&body),
        25000,
    );
    match resp {
        Ok(r) if r.status == 200 => serde_json::from_str::<Value>(&r.body)
            .ok()
            .and_then(|v| v.get("result").and_then(Value::as_str).map(claude_outcome))
            .unwrap_or(RedeemOutcome::Unavailable),
        Ok(r) if r.status == 429 => RedeemOutcome::Failed(i18n::pick("rate limited", "hız sınırı").into()),
        Ok(r) if matches!(r.status, 401 | 403) => signed_out(),
        Ok(r) => RedeemOutcome::Failed(format!("HTTP {}", r.status)),
        Err(e) => RedeemOutcome::Failed(e),
    }
}

/// Redeems a Codex reset credit through `codex app-server`, hidden like every other CLI call.
pub fn redeem_codex_credit(idempotency_key: &str) -> crate::reset_credits::RedeemOutcome {
    use crate::reset_credits::RedeemOutcome;
    let Some(codex) = resolve_cli("codex") else {
        return RedeemOutcome::Failed(i18n::pick("Codex CLI not found", "Codex CLI bulunamadı").into());
    };
    let input = [
        serde_json::json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "ai-usage-tray", "version": env!("CARGO_PKG_VERSION")}}}),
        serde_json::json!({"method": "initialized"}),
        serde_json::json!({"id": 2, "method": "account/rateLimitResetCredit/consume", "params": {"idempotencyKey": idempotency_key}}),
    ]
    .iter()
    .map(|m| m.to_string() + "\n")
    .collect::<String>();
    let cwd = match prepare_app_dir(&settings_dir(), &local_app_data()) {
        Ok(cwd) => cwd,
        Err(e) => return RedeemOutcome::Failed(e.to_string()),
    };
    let result = run_silent_cli_session(&codex, &["app-server"], 20, &cwd, Some(input.as_bytes()), Some(codex_answer_line_ready));
    *CODEX_CREDITS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    match result {
        Ok((_, stdout, _)) => codex_consume_outcome(&stdout),
        Err(e) => RedeemOutcome::Failed(e),
    }
}

fn codex_answer_line(stdout: &str) -> Option<Value> {
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .find(|v| v.get("id").and_then(Value::as_i64) == Some(2))
}

fn codex_answer_line_ready(stdout: &str) -> bool {
    codex_answer_line(stdout).is_some()
}

fn codex_consume_outcome(stdout: &str) -> crate::reset_credits::RedeemOutcome {
    use crate::reset_credits::{codex_outcome, RedeemOutcome};
    match codex_answer_line(stdout) {
        Some(v) => match v.pointer("/result/outcome").and_then(Value::as_str) {
            Some(outcome) => codex_outcome(outcome),
            None => RedeemOutcome::Failed(
                v.pointer("/error/message").and_then(Value::as_str).unwrap_or("no outcome").to_string(),
            ),
        },
        None => RedeemOutcome::Failed(i18n::pick("Codex did not answer", "Codex yanıt vermedi").into()),
    }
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
    let account_id = json.pointer("/tokens/account_id").and_then(Value::as_str).unwrap_or("").trim().to_string();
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
                u.reset_credits = codex_reset_credits(&auth_header, &account_id);
            }
        }
        Ok(r) if r.status == 429 => mark_rate_limited(&mut u, &r),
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
        Ok(r) if r.status == 429 => mark_rate_limited(&mut u, &r),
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
        if let Some((0, stdout, _)) = resolve_cli("gh")
            .and_then(|gh| run_silent_cli(&gh, &["auth", "token"], 8).ok())
        {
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
        Ok(r) if r.status == 429 => mark_rate_limited(&mut u, &r),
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
        Ok(r) if r.status == 429 => mark_rate_limited(&mut u, &r),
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
        Ok(r) if r.status == 429 => mark_rate_limited(&mut u, &r),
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
    crate::rate_guard::guarded(id, guard_account(id), false, || fetch_single_checked(id, settings))
}

/// Skips the rate guard's wait and gap; used right after redeeming a reset credit.
pub fn fetch_single_forced(id: &str, settings: &AppSettings) -> ProviderUsage {
    crate::rate_guard::guarded(id, guard_account(id), true, || fetch_single_checked(id, settings))
}

/// Cheap, network-free identity of the signed-in account, so a switch drops the old wait.
fn guard_account(id: &str) -> Option<u64> {
    match id {
        "claude" => ClaudeCredentials::read(&claude_credentials_path()).ok().flatten().map(|c| c.account),
        "codex" => {
            let raw = fs::read(user_home().join(".codex").join("auth.json")).ok()?;
            let v: Value = serde_json::from_slice(&raw).ok()?;
            let account = v.pointer("/tokens/account_id").and_then(Value::as_str)?;
            let mut hasher = DefaultHasher::new();
            account.hash(&mut hasher);
            Some(hasher.finish())
        }
        _ => None,
    }
}

fn fetch_single_checked(id: &str, settings: &AppSettings) -> ProviderUsage {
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

fn enabled_provider_ids(settings: &AppSettings) -> Vec<&'static str> {
    let mut ids = Vec::new();
    for provider in settings.providers.iter().filter(|p| p.enabled) {
        if let Some(id) = PROVIDER_IDS.into_iter().find(|id| id.eq_ignore_ascii_case(&provider.id)) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

pub fn fetch_all_enabled(settings: &AppSettings) -> Vec<ProviderUsage> {
    let ids = enabled_provider_ids(settings);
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
    fn codex_consume_reads_the_matching_answer() {
        use crate::reset_credits::RedeemOutcome;
        let out = "{\"id\":1,\"result\":{}}\n{\"method\":\"x\"}\n{\"id\":2,\"result\":{\"outcome\":\"reset\"}}\n";
        assert_eq!(codex_consume_outcome(out), RedeemOutcome::Reset);
        let err = "{\"id\":2,\"error\":{\"code\":-1,\"message\":\"nope\"}}\n";
        assert_eq!(codex_consume_outcome(err), RedeemOutcome::Failed("nope".into()));
        assert!(matches!(codex_consume_outcome("{\"id\":1}"), RedeemOutcome::Failed(_)));
        assert!(!codex_answer_line_ready("{\"id\":1}\n{\"id\":2"));
    }

    #[test]
    fn agy_usage_json_extracts_response_text() {
        let out = r#"{"conversation_id":"","status":"SUCCESS","response":"Gemini Models\tWeekly Limit Remaining\t0%\t2026-12-20T10:47:22Z\nClaude and GPT models\tFive Hour Limit Remaining\t100%\t\n","command":{"name":"usage"}}"#;
        let table = parse_agy_usage_json(out).unwrap();
        assert!(table.starts_with("Gemini Models\tWeekly Limit Remaining\t0%\t2026-12-20T10:47:22Z\n"));
        assert_eq!(table.lines().count(), 2);
        assert_eq!(parse_agy_usage_json("Gemini Models\tWeekly\t5%"), None);
    }

    #[test]
    fn env_block_uses_windows_ordinal_ignore_case_order() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(env_key_order(&w("path"), &w("PATH")), std::cmp::Ordering::Equal);
        assert_eq!(env_key_order(&w("APPDATA"), &w("path")), std::cmp::Ordering::Less);
        // Rust's to_uppercase turns 'ß' into "SS" (before 'Z'); Windows ordinal order puts it after.
        assert_eq!(env_key_order(&w("Z"), &w("\u{df}")), std::cmp::Ordering::Less);
    }

    #[test]
    fn claude_refresh_keeps_newer_tokens_and_accounts_from_disk() {
        let path = std::env::temp_dir().join(format!("ai-tray-refresh-cas-{}.json", std::process::id()));
        let document = |account: &str, access: &str, refresh: &str| serde_json::json!({
            "claudeAiOauth": {
                "accountUuid": account, "accessToken": access, "refreshToken": refresh,
            },
            "unrelated": "preserved",
        }).to_string();
        fs::write(&path, document("first", "start", "initial")).unwrap();
        let start = ClaudeCredentials::read(&path).unwrap().unwrap();
        for (account, access, refresh) in [
            ("first", "rotated", "changed"),
            ("second", "other-account", "initial"),
            ("first", "access-only", "initial"),
        ] {
            let newer = document(account, access, refresh);
            fs::write(&path, &newer).unwrap();
            let result = start.save_refreshed(&path, "stale", Some("stale"), 1000).unwrap();
            assert_eq!(result.token, access);
            assert_eq!(fs::read_to_string(&path).unwrap(), newer);
        }
        fs::write(&path, document("first", "start", "initial")).unwrap();
        let saved = start.save_refreshed(&path, "renewed", Some("fresh"), 12345).unwrap();
        assert_eq!(saved.token, "renewed");
        assert_eq!(saved.refresh_token.as_deref(), Some("fresh"));
        assert_eq!(saved.expires_at_ms, Some(12345));
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap()["unrelated"], "preserved");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn provider_refresh_filters_unknown_and_disabled_ids_and_deduplicates() {
        let settings = AppSettings {
            providers: [("codex", false), ("unknown", true), ("CLAUDE", true), ("claude", true),
                ("codex", true), ("gemini", false), ("antigravity", true), ("CODEX", true)]
                .into_iter().map(|(id, enabled)| crate::models::ProviderConfig {
                    id: id.into(), enabled, token: String::new(),
                }).collect(),
            ..Default::default()
        };
        assert_eq!(enabled_provider_ids(&settings), ["claude", "codex", "antigravity"]);
    }

    #[test]
    fn resolver_uses_only_allowed_path_directories_and_extensions() {
        let root = std::env::temp_dir().join(format!("ai-tray-path-{}", std::process::id()));
        let [app, current, allowed] = ["app", "current", "path"].map(|name| root.join(name));
        for (dir, files) in [
            (&app, &["agy.exe"][..]), (&current, &["agy.exe"][..]),
            (&allowed, &["agy.exe", "agy.cmd", "agy.com"][..]),
        ] {
            fs::create_dir_all(dir).unwrap();
            for file in files {
                fs::write(dir.join(file), b"").unwrap();
            }
        }
        let path = std::env::join_paths([Path::new(""), Path::new("."), &app, &current, &allowed]).unwrap();
        let safe = [app.canonicalize().unwrap(), current.canonicalize().unwrap()];
        assert_eq!(resolve_on_path("agy", &path, ".COM;.CMD;.EXE", &safe), Some(allowed.join("agy.cmd")));
        assert_eq!(resolve_on_path("agy", &path, ".EXE;.CMD", &safe), Some(allowed.join("agy.exe")));
        assert_eq!(resolve_on_path("agy", &path, ".COM", &safe), None);
        fs::create_dir(allowed.join("directory.exe")).unwrap();
        assert_eq!(resolve_on_path("directory", &path, ".EXE", &safe), None);

        // Windows permits unprivileged file symlinks when Developer Mode is enabled.
        let linked = allowed.join("linked.exe");
        match std::os::windows::fs::symlink_file(current.join("agy.exe"), &linked) {
            Ok(()) => {
                assert!(linked.is_file());
                assert_eq!(resolve_on_path("linked", &path, ".EXE", &safe), None);
            }
            Err(e) if e.raw_os_error() == Some(1314) => {
                eprintln!("File symlink test skipped: {e}");
            }
            Err(e) => panic!("could not create a file symlink: {e}"),
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn fixed_cli_locations_preserve_order_and_skip_excluded_candidates() {
        let root = std::env::temp_dir().join(format!("ai-tray-cli-locations-{}", std::process::id()));
        let home = root.join("home");
        let local = root.join("local");
        let agy = [
            local.join(r"agy\bin\agy.exe"),
            home.join(r".local\bin\agy.exe"),
            home.join(r".agy\bin\agy.exe"),
        ];
        let claude = [home.join(r".local\bin\claude.exe"), local.join(r"Programs\claude\claude.exe")];
        for file in agy.iter().chain(&claude) {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"").unwrap();
        }
        for (name, candidates) in [("agy", agy.as_slice()), ("claude", claude.as_slice())] {
            let mut excluded = Vec::new();
            for candidate in candidates {
                assert_eq!(resolve_installed_cli(name, &home, &local, &excluded).as_ref(), Some(candidate));
                excluded.push(candidate.parent().unwrap().canonicalize().unwrap());
            }
            assert_eq!(resolve_installed_cli(name, &home, &local, &excluded), None);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn silent_shim_uses_path_for_bare_helpers_even_when_cwd_has_one() {
        let root = std::env::temp_dir().join(format!("ai-tray-shim-search-{}", std::process::id()));
        let cwd = prepare_app_dir(&root.join("settings"), &root).unwrap();
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        let shim = bin.join("cli.cmd");
        fs::write(cwd.join("aiut-test-helper.cmd"), b"@echo from-cwd\r\n").unwrap();
        fs::write(bin.join("aiut-test-helper.cmd"), b"@echo from-path\r\n").unwrap();
        fs::write(&shim, concat!(
            "@echo off\r\n",
            "if not exist .\\aiut-test-helper.cmd exit /b 90\r\n",
            "set \"PATH=%~dp0\"\r\n",
            "set \"PATHEXT=.CMD\"\r\n",
            "aiut-test-helper\r\n",
        )).unwrap();
        let (code, stdout, stderr) = run_silent_cli_in(&shim, &[], 10, &cwd).unwrap();
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout.trim(), "from-path", "{stderr}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn silent_shim_passes_static_arguments_to_a_child_from_a_percent_path() {
        let root = std::env::temp_dir().join(format!("ai tray & %PATH% ! (shim) {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let shim = root.join("cli.cmd");
        fs::write(root.join("args.txt"), b"wrong\r\nauth login\r\n").unwrap();
        fs::write(&shim, concat!(
            "@echo off\r\n",
            "\"%SystemRoot%\\System32\\findstr.exe\" /x /c:\"%*\" \"%~dp0args.txt\"\r\n",
        )).unwrap();
        let (code, stdout, stderr) = run_silent_cli(&shim, &["auth", "login"], 10).unwrap();
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout.trim(), "auth login", "{stderr}");

        for args in [
            &["auth", "login"][..], &["login"], &[], &["auth", "status"],
            &["usage", "--json"], &["auth", "token"],
        ] {
            assert!(cli_invocation(&shim, args).is_ok());
        }
        for arg in ["a&b", "a|b", "a<b", "a>b", "a^b", "%PATH%", "!PATH!", "a b", "(a)", "\"a\""] {
            assert!(cli_invocation(&shim, &[arg]).is_err(), "accepted {arg:?}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn silent_session_echoes_stdin_and_stops_when_done() {
        let root = std::env::temp_dir().join(format!("ai-tray-shim-session-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let shim = root.join("cli.bat");
        // Echoes stdin line by line and never exits on its own while stdin stays open.
        fs::write(&shim, concat!(
            "@echo off\r\n",
            "\"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" -NoProfile -Command ",
            "\"while ($true) { $l = [Console]::In.ReadLine(); if ($l -ne $null) { [Console]::Out.WriteLine('got ' + $l); [Console]::Out.Flush() } }\"\r\n",
        )).unwrap();
        let started = std::time::Instant::now();
        let (_, stdout, _) = run_silent_cli_session(
            &shim, &[], 20, &root, Some(b"ping\n"), Some(|out: &str| out.contains("got ping")),
        ).unwrap();
        assert!(stdout.contains("got ping"), "{stdout}");
        assert!(started.elapsed().as_secs() < 15, "did not stop early");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn silent_shim_timeout_terminates_the_child() {
        use windows_sys::Win32::System::Threading::OpenProcess;

        let root = std::env::temp_dir().join(format!("ai-tray-shim-timeout-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let shim = root.join("cli.bat");
        fs::write(&shim, concat!(
            "@echo off\r\n",
            "\"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" -NoProfile -Command ",
            "\"[IO.File]::WriteAllText($env:AIUT_SHIM + '.pid', $PID); Start-Sleep -Seconds 15\"\r\n",
        )).unwrap();
        assert_eq!(run_silent_cli(&shim, &[], 3), Err("Timeout".into()));
        let pid = fs::read_to_string(root.join("cli.bat.pid")).unwrap().parse().unwrap();
        // A terminated process may still have a handle, but it must be signaled.
        let child = unsafe { OpenProcess(0x0010_0000, 0, pid) }; // SYNCHRONIZE
        if !child.is_null() {
            let state = unsafe { WaitForSingleObject(child, 1000) };
            unsafe { CloseHandle(child) };
            assert_eq!(state, 0, "shim child survived its timeout");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn expired_access_token_does_not_request_live_quota() {
        let credentials = ClaudeCredentials {
            token: "unused-test-token".to_string(),
            refresh_token: None,
            expires_at_ms: Some(Utc::now().timestamp_millis() - 1000),
            account: 1,
            plan: None,
            organization: None,
        };
        assert!(matches!(credentials.quota(), Ok(None)));
    }

    #[test]
    fn cached_quota_is_visible_but_inactive_and_cleared_on_account_change() {
        let reset = Utc::now() + chrono::Duration::hours(1);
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
