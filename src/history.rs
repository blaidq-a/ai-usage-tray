use crate::gfx::to_wide;
use crate::models::{settings_dir, ProviderUsage, UsageBucket};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const MIN_INTERVAL_SECS: i64 = 15 * 60;
const MIN_DELTA_PCT: f32 = 1.0;
const RETENTION_SECS: i64 = 8 * 24 * 3600;
const MAX_SAMPLES: usize = 20_000;

#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(
        lp_existing_file_name: *const u16,
        lp_new_file_name: *const u16,
        dw_flags: u32,
    ) -> i32;
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Sample {
    pub ts: i64,
    pub provider_id: String,
    #[serde(default)]
    pub account: String,
    pub group_key: String,
    pub short_label: String,
    #[serde(default)]
    pub title: String,
    pub used_pct: f32,
}

impl Sample {
    fn matches_bucket(&self, p: &ProviderUsage, b: &UsageBucket, allow_legacy: bool) -> bool {
        self.provider_id == p.provider_id
            && self.group_key == b.group_key
            && self.short_label == b.short_label
            && if self.title.is_empty() {
                allow_legacy
            } else {
                self.account == p.account_label.as_deref().unwrap_or_default()
                    && self.title == b.title
            }
    }
}

fn can_match_legacy_sample(provider: &ProviderUsage, bucket: &UsageBucket) -> bool {
    provider
        .buckets
        .iter()
        .filter(|other| other.group_key == bucket.group_key && other.short_label == bucket.short_label)
        .take(2)
        .count()
        == 1
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct HistoryStore {
    #[serde(default)]
    samples: Vec<Sample>,
}

static STORE: OnceLock<Mutex<HistoryStore>> = OnceLock::new();
static WRITE_LOCK: Mutex<()> = Mutex::new(());
static WRITE_GENERATION: AtomicU64 = AtomicU64::new(0);

fn history_path() -> PathBuf {
    settings_dir().join("usage_history_v1.json")
}

fn parse_store(raw: &str) -> HistoryStore {
    let cleaned = raw.trim_start_matches('\u{feff}');
    serde_json::from_str::<HistoryStore>(cleaned).unwrap_or_default()
}

fn get_store() -> &'static Mutex<HistoryStore> {
    STORE.get_or_init(|| {
        let loaded = fs::read_to_string(history_path())
            .ok()
            .map(|s| parse_store(&s))
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

fn atomic_write_file(path: &Path, content: &str) -> bool {
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("usage_history_v1.json");
    let tmp = path.with_file_name(format!("{}.tmp", fname));
    if fs::write(&tmp, content).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    let tmp_w = to_wide(&tmp.to_string_lossy());
    let dst_w = to_wide(&path.to_string_lossy());
    // MOVEFILE_REPLACE_EXISTING (0x1) | MOVEFILE_WRITE_THROUGH (0x8)
    let ok = unsafe { MoveFileExW(tmp_w.as_ptr(), dst_w.as_ptr(), 0x0000_0001 | 0x0000_0008) };
    if ok == 0 {
        let _ = fs::remove_file(&tmp);
        false
    } else {
        true
    }
}

fn record_into(store: &mut HistoryStore, results: &[ProviderUsage], now: i64) -> bool {
    let cutoff = now - RETENTION_SECS;
    let before_len = store.samples.len();
    store
        .samples
        .retain(|s| (cutoff..=now + 60).contains(&s.ts));
    let mut changed = store.samples.len() != before_len;

    for p in results {
        if p.status_code != "live"
            || p.last_updated_utc
                .is_some_and(|t| now - t.timestamp() > 120)
        {
            continue;
        }
        for b in &p.buckets {
            if !b.is_available || !b.utilization_pct.is_finite() {
                continue;
            }
            let used_pct = b.utilization_pct.clamp(0.0, 100.0) as f32;
            let allow_legacy = can_match_legacy_sample(p, b);
            let should_append = match store
                .samples
                .iter()
                .filter(|s| s.ts <= now && s.matches_bucket(p, b, allow_legacy))
                .max_by_key(|s| s.ts)
            {
                None => true,
                Some(last) => {
                    (now - last.ts) >= MIN_INTERVAL_SECS
                        || (used_pct - last.used_pct).abs() >= MIN_DELTA_PCT
                }
            };
            if should_append {
                store.samples.push(Sample {
                    ts: now,
                    provider_id: p.provider_id.clone(),
                    account: p.account_label.clone().unwrap_or_default(),
                    group_key: b.group_key.clone(),
                    short_label: b.short_label.clone(),
                    title: b.title.clone(),
                    used_pct,
                });
                changed = true;
            }
        }
    }

    if store.samples.len() > MAX_SAMPLES {
        store.samples.sort_by_key(|sample| sample.ts);
        store.samples.drain(..store.samples.len() - MAX_SAMPLES);
        changed = true;
    }

    changed
}

fn series_from(
    store: &HistoryStore,
    p: &ProviderUsage,
    b: &UsageBucket,
    since_ts: i64,
    now: i64,
) -> Vec<(i64, f32)> {
    let allow_legacy = can_match_legacy_sample(p, b);
    let mut pts: Vec<(i64, f32)> = store
        .samples
        .iter()
        .filter(|s| (since_ts..=now).contains(&s.ts) && s.matches_bucket(p, b, allow_legacy))
        .map(|s| (s.ts, s.used_pct))
        .collect();
    pts.sort_by_key(|&(ts, _)| ts);
    pts
}

pub fn record(results: &[ProviderUsage]) {
    let (json, generation) = {
        let mut store = get_store().lock().unwrap_or_else(|e| e.into_inner());
        if !record_into(&mut store, results, Utc::now().timestamp()) {
            return;
        }
        let Ok(json) = serde_json::to_string(&*store) else {
            return;
        };
        let generation = WRITE_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        (json, generation)
    };
    std::thread::spawn(move || {
        let _write = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if generation == WRITE_GENERATION.load(Ordering::Relaxed) {
            let _ = fs::create_dir_all(settings_dir());
            let _ = atomic_write_file(&history_path(), &json);
        }
    });
}

pub fn series(p: &ProviderUsage, b: &UsageBucket, since: DateTime<Utc>) -> Vec<(i64, f32)> {
    let store = get_store().lock().unwrap_or_else(|e| e.into_inner());
    series_from(&store, p, b, since.timestamp(), Utc::now().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bucket(group: &str, short: &str, used: f64, avail: bool) -> UsageBucket {
        UsageBucket {
            group_key: group.to_string(),
            short_label: short.to_string(),
            title: short.to_string(),
            utilization_pct: used,
            resets_at_utc: None,
            window_total_hours: 168.0,
            detail_text: None,
            is_available: avail,
        }
    }

    fn make_provider(id: &str, status: &str, buckets: Vec<UsageBucket>) -> ProviderUsage {
        ProviderUsage {
            provider_id: id.to_string(),
            status_code: status.to_string(),
            buckets,
            ..Default::default()
        }
    }

    fn weekly_sample(ts: i64, used_pct: f32) -> Sample {
        Sample {
            ts,
            provider_id: "claude".into(),
            account: String::new(),
            group_key: String::new(),
            short_label: "WK".into(),
            title: "WK".into(),
            used_pct,
        }
    }

    #[test]
    fn throttle_respects_interval_and_delta() {
        let mut store = HistoryStore::default();
        let t0 = 1_700_000_000_i64;

        // Non-live provider and unavailable bucket must be ignored.
        let ignored = vec![
            make_provider("claude", "cache", vec![make_bucket("", "WK", 20.0, true)]),
            make_provider("codex", "live", vec![make_bucket("", "WK", 30.0, false)]),
        ];
        assert!(!record_into(&mut store, &ignored, t0));
        assert!(store.samples.is_empty());

        // First live sample is always recorded.
        let p0 = vec![make_provider(
            "claude",
            "live",
            vec![make_bucket("", "WK", 20.0, true)],
        )];
        assert!(record_into(&mut store, &p0, t0));
        assert_eq!(store.samples.len(), 1);

        // Within 15 min and < 1.0 pct change -> throttled.
        let p1 = vec![make_provider(
            "claude",
            "live",
            vec![make_bucket("", "WK", 20.9, true)],
        )];
        assert!(!record_into(&mut store, &p1, t0 + 300));
        assert_eq!(store.samples.len(), 1);

        // Within 15 min but >= 1.0 pct change -> appended.
        let p2 = vec![make_provider(
            "claude",
            "live",
            vec![make_bucket("", "WK", 21.0, true)],
        )];
        assert!(record_into(&mut store, &p2, t0 + 300));
        assert_eq!(store.samples.len(), 2);

        // 14 min after t0+300 and < 1.0 pct change -> throttled.
        let p3 = vec![make_provider(
            "claude",
            "live",
            vec![make_bucket("", "WK", 21.3, true)],
        )];
        assert!(!record_into(&mut store, &p3, t0 + 300 + 14 * 60));
        assert_eq!(store.samples.len(), 2);

        // Exactly 15 min after t0+300 even with < 1.0 pct change -> appended.
        assert!(record_into(&mut store, &p3, t0 + 300 + 15 * 60));
        assert_eq!(store.samples.len(), 3);
        assert_eq!(store.samples[2].ts, t0 + 300 + 15 * 60);

        // Distinct key (different group_key / short_label) records independently.
        let p4 = vec![make_provider(
            "claude",
            "live",
            vec![make_bucket("", "SN", 5.0, true)],
        )];
        assert!(record_into(&mut store, &p4, t0 + 300 + 15 * 60));
        assert_eq!(store.samples.len(), 4);
    }

    #[test]
    fn prunes_samples_older_than_8_days() {
        let now = 1_700_000_000_i64;
        let mut store = HistoryStore {
            samples: vec![
                weekly_sample(now - RETENTION_SECS - 3600, 10.0),
                weekly_sample(now - RETENTION_SECS - 1, 15.0),
                weekly_sample(now - RETENTION_SECS, 20.0),
                weekly_sample(now - 3600, 40.0),
            ],
        };

        assert!(record_into(&mut store, &[], now));
        assert_eq!(store.samples.len(), 2);
        assert_eq!(store.samples[0].ts, now - RETENTION_SECS);
        assert_eq!(store.samples[1].ts, now - 3600);
    }

    #[test]
    fn series_filters_by_key_and_time_and_sorts() {
        let store = HistoryStore {
            samples: vec![
                weekly_sample(1000, 10.0),
                weekly_sample(3000, 45.0),
                weekly_sample(2000, 25.0),
                Sample {
                    provider_id: "codex".into(),
                    ..weekly_sample(2500, 80.0)
                },
                Sample {
                    group_key: "Gemini".into(),
                    ..weekly_sample(2600, 90.0)
                },
            ],
        };

        let p = make_provider("claude", "live", vec![make_bucket("", "WK", 0.0, true)]);
        let pts = series_from(&store, &p, &p.buckets[0], 2000, 3000);
        assert_eq!(pts, vec![(2000, 25.0), (3000, 45.0)]);
    }

    #[test]
    fn skips_stale_live_provider() {
        let now = 1_700_000_000;
        let mut store = HistoryStore::default();
        let mut p = make_provider(
            "antigravity",
            "live",
            vec![make_bucket("", "PRO", 20.0, true)],
        );

        p.last_updated_utc = DateTime::from_timestamp(now - 121, 0);
        assert!(!record_into(&mut store, std::slice::from_ref(&p), now));
        assert!(store.samples.is_empty());

        p.last_updated_utc = DateTime::from_timestamp(now - 120, 0);
        assert!(record_into(&mut store, &[p], now));
    }

    #[test]
    fn series_are_separate_by_account_and_title() {
        let now = 1_700_000_000;
        let mut store = HistoryStore::default();
        let mut claude = make_provider("claude", "live", vec![make_bucket("", "WK", 20.0, true)]);
        claude.account_label = Some("first".into());
        assert!(record_into(&mut store, std::slice::from_ref(&claude), now));

        let mut other_account = claude.clone();
        other_account.account_label = Some("second".into());
        assert!(record_into(
            &mut store,
            std::slice::from_ref(&other_account),
            now + 1
        ));

        let mut gemini_a = make_bucket("", "PRO", 20.0, true);
        gemini_a.title = "Gemini Pro A".into();
        let mut gemini_b = gemini_a.clone();
        gemini_b.title = "Gemini Pro B".into();
        let mut agy = make_provider("antigravity", "live", vec![gemini_a, gemini_b]);
        assert!(record_into(&mut store, std::slice::from_ref(&agy), now));
        agy.buckets[1].utilization_pct = 21.0;
        assert!(record_into(&mut store, std::slice::from_ref(&agy), now + 1));

        let points = |p, b| series_from(&store, p, b, now, now + 1);
        assert_eq!(points(&claude, &claude.buckets[0]), vec![(now, 20.0)]);
        assert_eq!(
            points(&other_account, &other_account.buckets[0]),
            vec![(now + 1, 20.0)]
        );
        assert_eq!(points(&agy, &agy.buckets[0]), vec![(now, 20.0)]);
        assert_eq!(
            points(&agy, &agy.buckets[1]),
            vec![(now, 20.0), (now + 1, 21.0)]
        );
    }

    #[test]
    fn future_samples_are_pruned_or_hidden() {
        let now = 1_700_000_000;
        let mut store = HistoryStore {
            samples: vec![
                weekly_sample(now - MIN_INTERVAL_SECS, 20.0),
                weekly_sample(now + 60, 20.0),
                weekly_sample(now + 61, 20.0),
            ],
        };
        let p = make_provider("claude", "live", vec![make_bucket("", "WK", 20.0, true)]);
        let since = now - MIN_INTERVAL_SECS;

        assert!(record_into(&mut store, std::slice::from_ref(&p), now));
        assert_eq!(
            store.samples.iter().map(|s| s.ts).collect::<Vec<_>>(),
            vec![since, now + 60, now]
        );
        assert_eq!(
            series_from(&store, &p, &p.buckets[0], since, now),
            vec![(since, 20.0), (now, 20.0)]
        );
    }

    #[test]
    fn cap_drops_oldest_samples_by_timestamp() {
        let now = 1_700_000_000;
        let mut store = HistoryStore {
            samples: (0..MAX_SAMPLES as i64 + 5)
                .map(|age| weekly_sample(now - age, 20.0))
                .collect(),
        };
        assert!(record_into(&mut store, &[], now));
        assert_eq!(store.samples.len(), MAX_SAMPLES);
        assert_eq!(
            store.samples.first().unwrap().ts,
            now - MAX_SAMPLES as i64 + 1
        );
        assert_eq!(store.samples.last().unwrap().ts, now);
    }

    #[test]
    fn loads_legacy_samples_without_account_or_title() {
        let store = parse_store(
            r#"{"samples":[{"ts":1000,"provider_id":"claude","group_key":"","short_label":"WK","used_pct":20.0}]}"#,
        );
        assert_eq!(
            store.samples,
            vec![Sample {
                title: String::new(),
                ..weekly_sample(1000, 20.0)
            }]
        );

        // Legacy samples stay visible in the series of the matching bucket.
        let p = make_provider("claude", "live", vec![make_bucket("", "WK", 20.0, true)]);
        assert_eq!(series_from(&store, &p, &p.buckets[0], 0, 2000), vec![(1000, 20.0)]);
    }

    #[test]
    fn ambiguous_legacy_sample_does_not_show_or_throttle_buckets() {
        let now = 1_700_000_000;
        let mut store = HistoryStore {
            samples: vec![Sample {
                provider_id: "gemini".into(),
                short_label: "FLS".into(),
                title: String::new(),
                ..weekly_sample(now - 1, 20.0)
            }],
        };
        let mut flash = make_bucket("", "FLS", 20.0, true);
        flash.title = "Gemini Flash".into();
        let mut flash_lite = flash.clone();
        flash_lite.title = "Gemini Flash Lite".into();
        let provider = make_provider("gemini", "live", vec![flash, flash_lite]);

        for bucket in &provider.buckets {
            assert!(series_from(&store, &provider, bucket, now - 1, now).is_empty());
        }
        assert!(record_into(&mut store, std::slice::from_ref(&provider), now));
        for bucket in &provider.buckets {
            assert_eq!(series_from(&store, &provider, bucket, now - 1, now), vec![(now, 20.0)]);
        }
        assert_eq!(store.samples.len(), 3);
    }

    #[test]
    fn corrupt_json_yields_empty_store() {
        for raw in ["", "{broken", "[]", "null", r#"{"samples": "nope"}"#] {
            assert!(parse_store(raw).samples.is_empty());
        }
    }
}
