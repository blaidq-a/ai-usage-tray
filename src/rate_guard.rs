//! One backoff and throttle rule for every provider, keyed by provider id.
//!
//! Quota endpoints rate-limit hard. After a 429 the guard waits for the server's Retry-After, or
//! 3, 6, 12, 24, then 30 minutes, and meanwhile shows the last values greyed out. It also never
//! asks the same provider twice within `MIN_GAP_SECS`, reusing a fresh live result instead.

use crate::i18n;
use crate::models::ProviderUsage;
use chrono::{DateTime, Duration, Utc};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub const MIN_GAP_SECS: i64 = 120;

#[derive(Default)]
struct GuardState {
    account: Option<u64>,
    failures: u32,
    retry_at: Option<DateTime<Utc>>,
    last_attempt: Option<DateTime<Utc>>,
    /// Last result that had bars, live or already greyed.
    last_shown: Option<ProviderUsage>,
}

fn states() -> &'static Mutex<HashMap<String, GuardState>> {
    static STATES: OnceLock<Mutex<HashMap<String, GuardState>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Wait after a 429: Retry-After (seconds or HTTP date) when given, otherwise 180 s doubled per
/// earlier failure up to 1800 s. Always between 60 and 3600 s.
pub fn backoff(retry_after: Option<&str>, failures: u32, now: DateTime<Utc>) -> Duration {
    let from_header = retry_after.map(str::trim).and_then(|v| {
        v.parse::<i64>().ok().or_else(|| {
            DateTime::parse_from_rfc2822(v).ok().map(|at| (at.with_timezone(&Utc) - now).num_seconds())
        })
    });
    let secs = from_header.unwrap_or_else(|| 180_i64.saturating_mul(1 << failures.min(4)).min(1800));
    Duration::seconds(secs.clamp(60, 3600))
}

fn waiting_message(retry_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let mins = ((retry_at - now).num_seconds().max(0) + 59) / 60;
    format!(
        "{} {mins} {}",
        i18n::pick("Rate limited. Retrying in", "Hız sınırı."),
        i18n::pick("min.", "dk sonra tekrar denenecek."),
    )
}

/// The last bars, inactive, with a countdown. Keeps an existing "expired" status.
fn greyed(mut usage: ProviderUsage, last: Option<&ProviderUsage>, retry_at: DateTime<Utc>, now: DateTime<Utc>) -> ProviderUsage {
    if usage.buckets.is_empty() {
        if let Some(last) = last {
            usage.buckets = last.buckets.clone();
            usage.plan_tag = usage.plan_tag.or_else(|| last.plan_tag.clone());
            usage.last_updated_utc = usage.last_updated_utc.or(last.last_updated_utc);
            usage.reset_credits = usage.reset_credits.or_else(|| last.reset_credits.clone());
        }
    }
    for bucket in &mut usage.buckets {
        bucket.is_available = false;
        bucket.resets_at_utc = None;
    }
    usage.is_connected = false;
    usage.status_code = "ratelimit".to_string();
    usage.error_message = Some(waiting_message(retry_at, now));
    usage
}

/// Runs `fetch` unless the provider is backing off or was asked under `MIN_GAP_SECS` ago.
/// `account` identifies the signed-in account; a different one starts from a clean state.
/// `force` (after redeeming a reset credit) skips both the wait and the gap.
pub fn guarded(id: &str, account: Option<u64>, force: bool, fetch: impl FnOnce() -> ProviderUsage) -> ProviderUsage {
    guarded_at(id, account, force, Utc::now, fetch)
}

fn guarded_at(
    id: &str,
    account: Option<u64>,
    force: bool,
    now: impl Fn() -> DateTime<Utc>,
    fetch: impl FnOnce() -> ProviderUsage,
) -> ProviderUsage {
    let start = now();
    {
        let mut map = states().lock().unwrap_or_else(|e| e.into_inner());
        let st = map.entry(id.to_string()).or_default();
        if st.account != account {
            *st = GuardState { account, ..GuardState::default() };
        }
        if !force {
            if let Some(retry_at) = st.retry_at.filter(|at| *at > start) {
                let base = ProviderUsage {
                    provider_id: id.to_string(),
                    provider_name: st.last_shown.as_ref().map(|l| l.provider_name.clone()).unwrap_or_default(),
                    is_detected_locally: true,
                    ..Default::default()
                };
                return greyed(base, st.last_shown.as_ref(), retry_at, start);
            }
            let recent = st.last_attempt.is_some_and(|at| (start - at).num_seconds() < MIN_GAP_SECS);
            if let Some(last) = st.last_shown.as_ref().filter(|l| {
                recent && l.status_code == "live"
                    && l.last_updated_utc.is_some_and(|t| (start - t).num_seconds() < MIN_GAP_SECS)
            }) {
                return last.clone();
            }
        }
        st.last_attempt = Some(start);
    }

    // The fetch runs unlocked: providers are fetched in parallel.
    let result = fetch();
    let done = now();
    let mut map = states().lock().unwrap_or_else(|e| e.into_inner());
    let st = map.entry(id.to_string()).or_default();
    if st.account != account {
        return result;
    }
    if result.status_code == "ratelimit" {
        let retry_at = done + backoff(result.retry_after_hint.as_deref(), st.failures, done);
        st.failures = st.failures.saturating_add(1);
        st.retry_at = Some(retry_at);
        let shown = greyed(result, st.last_shown.as_ref(), retry_at, done);
        if !shown.buckets.is_empty() {
            st.last_shown = Some(shown.clone());
        }
        return shown;
    }
    // Anything but a 429 or a transport error means the provider answered; start the next backoff fresh.
    if result.status_code != "error" {
        st.failures = 0;
        st.retry_at = None;
    }
    if !result.buckets.is_empty() {
        st.last_shown = Some(result.clone());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::UsageBucket;
    use std::cell::Cell;

    fn live(pct: f64, at: DateTime<Utc>) -> ProviderUsage {
        ProviderUsage {
            provider_id: "p".into(),
            status_code: "live".into(),
            is_connected: true,
            last_updated_utc: Some(at),
            buckets: vec![UsageBucket {
                group_key: String::new(),
                short_label: "5H".into(),
                title: "5-hour".into(),
                utilization_pct: pct,
                resets_at_utc: Some(at + Duration::hours(1)),
                window_total_hours: 5.0,
                detail_text: None,
                is_available: true,
            }],
            ..Default::default()
        }
    }

    fn limited(hint: Option<&str>) -> ProviderUsage {
        ProviderUsage { status_code: "ratelimit".into(), retry_after_hint: hint.map(Into::into), ..Default::default() }
    }

    #[test]
    fn backoff_honours_retry_after_and_grows() {
        let now = Utc::now();
        let s = |h: Option<&str>, f| backoff(h, f, now).num_seconds();
        assert_eq!(s(Some("600"), 0), 600);
        assert_eq!(s(Some("5"), 0), 60);
        assert_eq!(s(Some("99999"), 0), 3600);
        let date = (now + Duration::seconds(900)).to_rfc2822();
        assert!((895..=900).contains(&s(Some(&date), 3)));
        assert_eq!(s(None, 0), 180);
        assert_eq!(s(None, 1), 360);
        assert_eq!(s(None, 3), 1440);
        assert_eq!(s(None, 4), 1800);
        assert_eq!(s(None, 40), 1800);
        assert_eq!(s(Some("garbage"), 1), 360);
    }

    #[test]
    fn ratelimit_sets_wait_and_shows_greyed_last_values() {
        let t0 = Utc::now();
        let id = "t_grey";
        guarded_at(id, None, false, || t0, || live(40.0, t0));
        let t1 = t0 + Duration::seconds(300);
        let r = guarded_at(id, None, false, || t1, || limited(Some("600")));
        assert_eq!(r.status_code, "ratelimit");
        assert_eq!(r.buckets[0].utilization_pct, 40.0);
        assert!(!r.buckets[0].is_available);
        assert!(r.error_message.unwrap().contains("10"));
        // Still waiting: no fetch.
        let t2 = t1 + Duration::seconds(400);
        let r = guarded_at(id, None, false, || t2, || panic!("fetched during backoff"));
        assert_eq!(r.status_code, "ratelimit");
        assert_eq!(r.buckets.len(), 1);
    }

    #[test]
    fn call_within_min_gap_reuses_fresh_live_result() {
        let t0 = Utc::now();
        let id = "t_gap";
        guarded_at(id, None, false, || t0, || live(10.0, t0));
        let r = guarded_at(id, None, false, || t0 + Duration::seconds(60), || panic!("fetched within gap"));
        assert_eq!(r.status_code, "live");
        let fetched = Cell::new(false);
        guarded_at(id, None, false, || t0 + Duration::seconds(121), || { fetched.set(true); live(11.0, t0) });
        assert!(fetched.get());
    }

    #[test]
    fn force_bypasses_wait_and_gap() {
        let t0 = Utc::now();
        let id = "t_force";
        guarded_at(id, None, false, || t0, || limited(None));
        let r = guarded_at(id, None, true, || t0 + Duration::seconds(5), || live(0.0, t0));
        assert_eq!(r.status_code, "live");
        let r = guarded_at(id, None, true, || t0 + Duration::seconds(6), || live(1.0, t0));
        assert_eq!(r.buckets[0].utilization_pct, 1.0);
    }

    #[test]
    fn success_resets_failures() {
        let t0 = Utc::now();
        let id = "t_reset";
        guarded_at(id, None, false, || t0, || limited(None));
        let t1 = t0 + Duration::seconds(200);
        guarded_at(id, None, false, || t1, || limited(None)); // second failure: 360 s
        let t2 = t1 + Duration::seconds(400);
        guarded_at(id, None, false, || t2, || live(5.0, t2));
        let t3 = t2 + Duration::seconds(200);
        let r = guarded_at(id, None, false, || t3, || limited(None));
        assert!(r.error_message.unwrap().contains(" 3 "), "back to 3 minutes");
    }

    #[test]
    fn first_ever_ratelimit_has_no_bars_and_a_countdown() {
        let t0 = Utc::now();
        let r = guarded_at("t_first", None, false, || t0, || limited(None));
        assert_eq!(r.status_code, "ratelimit");
        assert!(r.buckets.is_empty());
        assert!(r.error_message.unwrap().contains(" 3 "));
    }

    #[test]
    fn account_change_starts_clean() {
        let t0 = Utc::now();
        let id = "t_account";
        guarded_at(id, Some(1), false, || t0, || live(70.0, t0));
        guarded_at(id, Some(1), false, || t0 + Duration::seconds(200), || limited(Some("1800")));
        let r = guarded_at(id, Some(2), false, || t0 + Duration::seconds(210), || live(3.0, t0));
        assert_eq!(r.status_code, "live");
        assert_eq!(r.buckets[0].utilization_pct, 3.0);
    }
}
