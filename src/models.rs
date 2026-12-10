use crate::i18n;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::ptr;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};

#[derive(Clone, Debug)]
pub struct UsageBucket {
    pub group_key: String,
    pub short_label: String,
    pub title: String,
    pub utilization_pct: f64,
    pub resets_at_utc: Option<DateTime<Utc>>,
    pub window_total_hours: f64,
    pub detail_text: Option<String>,
    pub is_available: bool,
}

impl UsageBucket {
    pub fn remaining_pct(&self) -> f64 {
        (100.0 - self.utilization_pct).clamp(0.0, 100.0)
    }

    pub fn remaining_time_fraction(&self) -> Option<f64> {
        let reset = self.resets_at_utc?;
        if self.window_total_hours <= 0.0 {
            return None;
        }
        let rem_secs = (reset - Utc::now()).num_seconds() as f64;
        if rem_secs <= 0.0 {
            return Some(0.0);
        }
        Some((rem_secs / (self.window_total_hours * 3600.0)).clamp(0.0, 1.0))
    }

    /// True when the current burn rate empties the bucket before it resets.
    pub fn is_ahead_of_pace(&self) -> bool {
        self.early_depletion_hours().is_some()
    }

    pub fn format_pace_warning(&self) -> Option<String> {
        let hours_until_empty = self.early_depletion_hours()?;
        let secs = (hours_until_empty * 3600.0) as i64;
        let dur = i18n::format_duration_secs(secs);
        let clock = i18n::format_clock(Utc::now() + chrono::Duration::seconds(secs));
        if i18n::is_tr() {
            Some(format!("bu hızla {} içinde biter · {}", dur, clock))
        } else {
            Some(format!("runs out in {} at this pace · {}", dur, clock))
        }
    }

    /// Hours until empty at the current burn rate, only when that comes before the reset.
    fn early_depletion_hours(&self) -> Option<f64> {
        if !self.is_available || self.window_total_hours <= 0.0 {
            return None;
        }
        let reset = self.resets_at_utc?;
        let rem_pct = self.remaining_pct();
        if self.utilization_pct < 8.0 || rem_pct <= 0.5 {
            return None;
        }
        let rem_secs = (reset - Utc::now()).num_seconds() as f64;
        if rem_secs <= 300.0 {
            return None;
        }
        let rem_hours = rem_secs / 3600.0;
        let elapsed_hours = self.window_total_hours - rem_hours;
        // Early in a window the burn rate is just a few minutes of usage extrapolated; wait until
        // 15% of the window has passed (45 min of a 5h window) before projecting depletion.
        if elapsed_hours < (self.window_total_hours * 0.15).max(0.15) {
            return None;
        }
        let burn_per_hour = self.utilization_pct / elapsed_hours;
        if burn_per_hour <= 0.01 {
            return None;
        }
        let hours_until_empty = rem_pct / burn_per_hour;
        (hours_until_empty < rem_hours * 0.92).then_some(hours_until_empty)
    }

    pub fn format_reset_countdown(&self, include_clock: bool) -> String {
        let Some(reset) = self.resets_at_utc else {
            return String::new();
        };
        let diff = (reset - Utc::now()).num_seconds();
        if diff <= 0 {
            return i18n::pick("reset", "yenilendi").to_string();
        }
        let dur = i18n::format_duration_secs(diff);
        let base = if i18n::is_tr() {
            format!("{} sonra yenilenir", dur)
        } else {
            format!("resets in {}", dur)
        };
        if include_clock {
            format!("{} · {}", base, i18n::format_clock(reset))
        } else {
            base
        }
    }

    pub fn format_short_countdown(&self) -> String {
        let Some(reset) = self.resets_at_utc else {
            return "--".to_string();
        };
        let diff = (reset - Utc::now()).num_seconds();
        i18n::format_duration_secs(diff)
    }
}

#[derive(Clone, Debug)]
pub struct DailyStat {
    pub date_local: NaiveDate,
    pub tokens: u64,
    pub cost_usd: f64,
    pub events: u32,
}

#[derive(Clone, Debug)]
pub struct ModelBreakdown {
    pub model_name: String,
    pub tokens: u64,
    pub cost_usd: f64,
}

#[derive(Clone, Debug, Default)]
pub struct LocalUsageStats {
    pub has_data: bool,
    pub is_token_based: bool,
    pub cost_is_estimate: bool,
    pub today_tokens: u64,
    pub today_cost_usd: f64,
    pub week_tokens: u64,
    pub week_cost_usd: f64,
    pub today_events: u32,
    pub week_events: u32,
    pub last_7_days: Vec<DailyStat>,
    pub top_models: Vec<ModelBreakdown>,
}

impl LocalUsageStats {
    pub fn format_tokens(t: u64) -> String {
        if t >= 1_000_000_000 {
            format!("{:.2}B", t as f64 / 1e9)
        } else if t >= 1_000_000 {
            format!("{:.2}M", t as f64 / 1e6)
        } else if t >= 1_000 {
            format!("{:.1}K", t as f64 / 1e3)
        } else {
            t.to_string()
        }
    }

    pub fn format_usd(u: f64) -> String {
        if u >= 100.0 {
            format!("${:.1}", u)
        } else {
            format!("${:.2}", u)
        }
    }

    pub fn format_usd_maybe_est(u: f64, is_estimate: bool) -> String {
        let base = Self::format_usd(u);
        if is_estimate {
            format!("≈{}", base)
        } else {
            base
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProviderUsage {
    pub provider_id: String,
    pub provider_name: String,
    pub plan_tag: Option<String>,
    pub is_detected_locally: bool,
    pub is_connected: bool,
    pub status_code: String,
    pub source_label: String,
    pub account_label: Option<String>,
    pub extra_summary: Option<String>,
    pub error_message: Option<String>,
    pub last_updated_utc: Option<DateTime<Utc>>,
    pub buckets: Vec<UsageBucket>,
    pub local_stats: Option<LocalUsageStats>,
}

impl ProviderUsage {
    pub fn primary_bucket(&self) -> Option<&UsageBucket> {
        self.buckets.iter().find(|b| b.is_available)
    }

    pub fn most_critical_remaining(&self) -> Option<f64> {
        let mut min: Option<f64> = None;
        for b in &self.buckets {
            if b.is_available {
                let r = b.remaining_pct();
                min = Some(match min {
                    Some(m) => m.min(r),
                    None => r,
                });
            }
        }
        min
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ProviderConfig {
    pub id: String,
    pub enabled: bool,
    #[serde(default)]
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct AppSettings {
    pub language: String,
    pub refresh_interval_minutes: u32,
    pub show_used_instead_of_remaining: bool,
    pub compact_mode: bool,
    pub show_pace_markers: bool,
    pub show_pace_warnings: bool,
    pub show_local_stats: bool,
    pub auto_update_pricing: bool,
    pub show_clock_in_reset: bool,
    pub start_with_windows: bool,
    pub enable_global_hotkey: bool,
    pub theme_mode: String,

    pub notify_low_limit: bool,
    pub low_limit_threshold_percent: u32,
    pub notify_on_reset: bool,
    pub tray_icon_mode: String,

    pub providers: Vec<ProviderConfig>,

    pub antigravity_show_gemini: bool,
    pub antigravity_show_claude_gpt: bool,
    pub antigravity_has_manual_data: bool,
    pub antigravity_five_hour_remaining: f64,
    pub antigravity_five_hour_reset_iso: String,
    pub antigravity_weekly_remaining: f64,
    pub antigravity_weekly_reset_iso: String,
    pub antigravity_last_synced_iso: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: "en".to_string(),
            refresh_interval_minutes: 5,
            show_used_instead_of_remaining: false,
            compact_mode: false,
            show_pace_markers: true,
            show_pace_warnings: true,
            show_local_stats: true,
            auto_update_pricing: true,
            show_clock_in_reset: true,
            start_with_windows: false,
            enable_global_hotkey: true,
            theme_mode: "charcoal".to_string(),
            notify_low_limit: true,
            low_limit_threshold_percent: 15,
            notify_on_reset: false,
            tray_icon_mode: "lowest".to_string(),
            providers: Vec::new(),
            antigravity_show_gemini: true,
            antigravity_show_claude_gpt: true,
            antigravity_has_manual_data: false,
            antigravity_five_hour_remaining: 100.0,
            antigravity_five_hour_reset_iso: String::new(),
            antigravity_weekly_remaining: 100.0,
            antigravity_weekly_reset_iso: String::new(),
            antigravity_last_synced_iso: String::new(),
        }
    }
}

impl AppSettings {
    pub fn ensure_default_providers(&mut self) {
        let all_ids = [
            "claude",
            "antigravity",
            "codex",
            "gemini",
            "copilot",
            "cursor",
            "openrouter",
        ];
        let first_setup = self.providers.is_empty();
        for id in all_ids {
            if !self.providers.iter().any(|p| p.id.eq_ignore_ascii_case(id)) {
                let enabled = if first_setup {
                    id == "claude" || id == "antigravity"
                } else {
                    false
                };
                self.providers.push(ProviderConfig {
                    id: id.to_string(),
                    enabled,
                    token: String::new(),
                });
            }
        }
    }

    pub fn token_for(&self, id: &str) -> String {
        self.providers
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(id))
            .map(|p| p.token.trim().to_string())
            .unwrap_or_default()
    }

    pub fn set_token(&mut self, id: &str, token: String) {
        self.ensure_default_providers();
        if let Some(p) = self.providers.iter_mut().find(|p| p.id.eq_ignore_ascii_case(id)) {
            p.token = token;
        }
    }
}

pub fn user_home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(user_home)
}

pub fn app_data_roaming() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(user_home)
}

pub fn settings_dir() -> PathBuf {
    local_app_data().join("AIUsageTray")
}

pub fn settings_file_path() -> PathBuf {
    settings_dir().join("settings.json")
}

pub fn load_settings() -> AppSettings {
    let mut s = fs::read_to_string(settings_file_path())
        .ok()
        .and_then(|txt| serde_json::from_str::<AppSettings>(&txt).ok())
        .unwrap_or_default();

    if s.language.is_empty() {
        s.language = "en".to_string();
    }
    if s.refresh_interval_minutes < 1 {
        s.refresh_interval_minutes = 5;
    }
    if s.low_limit_threshold_percent < 5 || s.low_limit_threshold_percent > 50 {
        s.low_limit_threshold_percent = 15;
    }
    if s.tray_icon_mode.is_empty() {
        s.tray_icon_mode = "lowest".to_string();
    }
    if s.theme_mode.is_empty() {
        s.theme_mode = "charcoal".to_string();
    }
    s.start_with_windows = is_startup_enabled();
    s.ensure_default_providers();
    for p in &mut s.providers {
        if !p.token.is_empty() {
            p.token = unprotect_string(&p.token);
        }
    }
    i18n::set_language(&s.language);
    s
}

pub fn save_settings(settings: &AppSettings) -> io::Result<()> {
    fs::create_dir_all(settings_dir())?;
    write_settings(&settings_file_path(), settings, protect_string)?;
    set_startup_enabled(settings.start_with_windows);
    Ok(())
}

fn write_settings(
    path: &Path,
    settings: &AppSettings,
    protect: impl Fn(&str) -> io::Result<String>,
) -> io::Result<()> {
    let mut to_save = settings.clone();
    for p in &mut to_save.providers {
        if !p.token.is_empty() {
            p.token = protect(&p.token)?;
        }
    }
    let bytes = serde_json::to_vec_pretty(&to_save)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_extension(format!("{}.{}.tmp", std::process::id(), seq));
        match fs::File::create_new(&temp) {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let written = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_startup_enabled() -> bool {
    unsafe {
        let sub = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let name = to_wide("AIUsageTray");
        let mut hkey: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut size: u32 = 0;
        let res = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size,
        );
        RegCloseKey(hkey);
        res == 0 && size > 2
    }
}

pub fn set_startup_enabled(enable: bool) {
    unsafe {
        let sub = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let name = to_wide("AIUsageTray");
        let mut hkey: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) != 0 {
            return;
        }
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let val = format!("\"{}\"", exe.to_string_lossy());
                let wide = to_wide(&val);
                let _ = RegSetValueExW(
                    hkey,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr() as *const u8,
                    (wide.len() * 2) as u32,
                );
            }
        } else {
            let _ = RegDeleteValueW(hkey, name.as_ptr());
        }
        RegCloseKey(hkey);
    }
}

fn protect_string(plain: &str) -> io::Result<String> {
    let bytes = plain.as_bytes();
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    unsafe {
        if CryptProtectData(
            &mut in_blob,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            0,
            &mut out_blob,
        ) != 0
        {
            let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
            let encoded = base64_encode(slice);
            LocalFree(out_blob.pbData as _);
            return Ok(format!("dpapi:{}", encoded));
        }
    }
    Err(io::Error::last_os_error())
}

fn unprotect_string(stored: &str) -> String {
    let Some(b64) = stored.strip_prefix("dpapi:") else {
        return stored.to_string();
    };
    let Some(raw) = base64_decode(b64) else {
        return String::new();
    };
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: raw.len() as u32,
        pbData: raw.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    unsafe {
        if CryptUnprotectData(
            &mut in_blob,
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            0,
            &mut out_blob,
        ) != 0
        {
            let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
            let s = String::from_utf8_lossy(slice).to_string();
            LocalFree(out_blob.pbData as _);
            return s;
        }
    }
    String::new()
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => continue,
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let n0 = (chunk[0] as u32) << 18;
        let n1 = (chunk[1] as u32) << 12;
        let n2 = if chunk.len() > 2 { (chunk[2] as u32) << 6 } else { 0 };
        let n3 = if chunk.len() > 3 { chunk[3] as u32 } else { 0 };
        let n = n0 | n1 | n2 | n3;
        out.push(((n >> 16) & 0xFF) as u8);
        if chunk.len() > 2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if chunk.len() > 3 {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_protects_even_prefixed_input() {
        let token = "dpapi:sample-test-key";
        let protected = protect_string(token).unwrap();
        assert!(protected.starts_with("dpapi:"));
        assert!(!protected.contains(token));
        assert_eq!(unprotect_string(&protected), token);
    }

    #[test]
    fn encryption_failure_preserves_previous_settings() {
        let path = std::env::temp_dir().join(format!("ai-tray-save-{}.json", std::process::id()));
        let mut settings = AppSettings::default();
        write_settings(&path, &settings, protect_string).unwrap();
        let previous = fs::read(&path).unwrap();
        settings.set_token("codex", "test-secret".into());
        let result = write_settings(&path, &settings, |_| Err(io::Error::other("unavailable")));
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), previous);

        settings.compact_mode = true;
        write_settings(&path, &settings, |_| Ok("protected-value".into())).unwrap();
        let saved: AppSettings = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved.compact_mode);
        assert_eq!(saved.token_for("codex"), "protected-value");
        fs::remove_file(path).unwrap();
    }
}
