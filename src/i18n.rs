use chrono::{DateTime, Datelike, Local, NaiveDate, Utc};
use std::sync::atomic::{AtomicBool, Ordering};

static IS_TR: AtomicBool = AtomicBool::new(false);

pub fn set_language(lang: &str) {
    IS_TR.store(lang.eq_ignore_ascii_case("tr"), Ordering::Relaxed);
}

pub fn is_tr() -> bool {
    IS_TR.load(Ordering::Relaxed)
}

pub fn pick<'a>(en: &'a str, tr: &'a str) -> &'a str {
    if is_tr() { tr } else { en }
}

pub fn format_duration_secs(total_secs: i64) -> String {
    if total_secs <= 0 {
        return pick("0m", "0dk").to_string();
    }
    let days = total_secs / 86400;
    let hours = (total_secs % 86400) / 3600;
    let mins = ((total_secs % 3600) + 59) / 60;
    if is_tr() {
        if days >= 1 {
            format!("{}g {}s", days, hours)
        } else if hours >= 1 {
            format!("{}s {}dk", hours, (total_secs % 3600) / 60)
        } else {
            format!("{}dk", mins.max(1))
        }
    } else if days >= 1 {
        format!("{}d {}h", days, hours)
    } else if hours >= 1 {
        format!("{}h {}m", hours, (total_secs % 3600) / 60)
    } else {
        format!("{}m", mins.max(1))
    }
}

pub fn format_short_day(date: NaiveDate) -> &'static str {
    let wd = date.weekday().num_days_from_monday() as usize;
    if is_tr() {
        ["Pz", "Sa", "Ça", "Pe", "Cu", "Ct", "Pa"][wd]
    } else {
        ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"][wd]
    }
}

pub fn format_clock(utc: DateTime<Utc>) -> String {
    let local: DateTime<Local> = utc.with_timezone(&Local);
    let today = Local::now().date_naive();
    if local.date_naive() == today {
        local.format("%H:%M").to_string()
    } else {
        let wd = local.date_naive().weekday().num_days_from_monday() as usize;
        let day_name = if is_tr() {
            ["Pzt", "Sal", "Çar", "Per", "Cum", "Cmt", "Paz"][wd]
        } else {
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][wd]
        };
        format!("{} {}", day_name, local.format("%H:%M"))
    }
}

pub fn group_display(raw: &str) -> String {
    let low = raw.to_lowercase();
    if low.contains("gemini") {
        pick("Gemini models", "Gemini modelleri").to_string()
    } else if low.contains("claude") || low.contains("gpt") {
        pick("Claude & GPT models", "Claude ve GPT modelleri").to_string()
    } else {
        raw.to_string()
    }
}

pub fn status_display(code: &str) -> String {
    match code {
        "live" => pick("Live", "Canlı").to_string(),
        "cache" => pick("Cached", "Önbellek").to_string(),
        "ratelimit" => pick("Rate Limited", "Hız Sınırı").to_string(),
        "noauth" => pick("Not Signed In", "Oturum Yok").to_string(),
        "expired" => pick("Expired", "Oturum Doldu").to_string(),
        "manual" => pick("Manual", "Manuel").to_string(),
        "error" => pick("Error", "Hata").to_string(),
        "nodata" => pick("No Data", "Veri Yok").to_string(),
        "agy_login" => pick("agy Login Needed", "agy Girişi Gerekli").to_string(),
        "agy_missing" => pick("agy Not Installed", "agy Kurulu Değil").to_string(),
        "nocopilot" => pick("No Copilot", "Copilot Yok").to_string(),
        "cookie" => pick("Cookie Needed", "Çerez Gerekli").to_string(),
        "apikey" => pick("API Key Needed", "API Key Gerekli").to_string(),
        other => other.to_string(),
    }
}
