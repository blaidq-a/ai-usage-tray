use crate::models::{settings_dir, user_home, DailyStat, LocalUsageStats, ModelBreakdown};
use chrono::{DateTime, Duration, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct CachedFileEntry {
    length: u64,
    modified_secs: i64,
    /// date YYYY-MM-DD -> (tokens, cost_usd, events)
    day_totals: HashMap<String, (u64, f64, u32)>,
    /// model_name -> (tokens, cost_usd)
    model_totals: HashMap<String, (u64, f64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct ScanCache {
    files: HashMap<String, CachedFileEntry>,
}

static CACHE: OnceLock<Mutex<ScanCache>> = OnceLock::new();

fn cache_path() -> PathBuf {
    settings_dir().join("scan_cache_v1.json")
}

fn get_cache() -> &'static Mutex<ScanCache> {
    CACHE.get_or_init(|| {
        let loaded = fs::read_to_string(cache_path())
            .ok()
            .and_then(|s| serde_json::from_str::<ScanCache>(&s).ok())
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

fn save_cache(cache: &ScanCache) {
    let dir = settings_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string(cache) {
        let _ = fs::write(cache_path(), json);
    }
}

fn file_meta_key(path: &Path) -> Option<(u64, i64)> {
    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some((len, mtime))
}

fn collect_recent_jsonl(root: &Path, cutoff_secs: i64, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(ft) = entry.file_type() {
            if ft.is_dir() {
                collect_recent_jsonl(&path, cutoff_secs, out);
            } else if ft.is_file() {
                if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("jsonl"))
                    .unwrap_or(false)
                {
                    if let Some((_, mtime)) = file_meta_key(&path) {
                        if mtime >= cutoff_secs {
                            out.push(path);
                        }
                    }
                }
            }
        }
    }
}

/// Fast zero-copy JSON string extractor: finds `"key":"value"` or `"key": "value"`.
fn extract_json_str<'a>(haystack: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{}\"", key);
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(&needle) {
        let after_key = start + pos + needle.len();
        let rest = haystack[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val = after_colon.trim_start();
            if let Some(inner) = val.strip_prefix('"') {
                let bytes = inner.as_bytes();
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        return Some(&inner[..i]);
                    }
                    i += 1;
                }
            }
        }
        start = after_key;
    }
    None
}

/// Fast zero-copy JSON unsigned int extractor: finds `"key":12345`.
fn extract_json_u64(haystack: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{}\"", key);
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(&needle) {
        let after_key = start + pos + needle.len();
        let rest = haystack[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val = after_colon.trim_start();
            let digits_end = val
                .bytes()
                .take_while(|b| b.is_ascii_digit())
                .count();
            if digits_end > 0 {
                if let Ok(n) = val[..digits_end].parse::<u64>() {
                    return Some(n);
                }
            }
        }
        start = after_key;
    }
    None
}

fn estimate_claude_cost(
    model: &str,
    input: u64,
    output: u64,
    cache_create: u64,
    cache_read: u64,
) -> f64 {
    let low = model.to_lowercase();
    // Pricing per 1M tokens (input, output, cache_create, cache_read)
    let (in_p, out_p, cc_p, cr_p) = if low.contains("opus") {
        (15.0, 75.0, 18.75, 1.50)
    } else if low.contains("haiku") {
        (0.80, 4.0, 1.0, 0.08)
    } else {
        // Sonnet / default
        (3.0, 15.0, 3.75, 0.30)
    };
    (input as f64 * in_p
        + output as f64 * out_p
        + cache_create as f64 * cc_p
        + cache_read as f64 * cr_p)
        / 1_000_000.0
}

fn short_model_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(stripped) = s.strip_prefix("claude-") {
        s = stripped.to_string();
    }
    // Strip trailing -YYYYMMDD date suffix if present
    if s.len() > 9 {
        let tail = &s[s.len() - 9..];
        if tail.starts_with('-') && tail[1..].bytes().all(|b| b.is_ascii_digit()) {
            s.truncate(s.len() - 9);
        }
    }
    if s.len() > 24 {
        s.truncate(24);
    }
    s
}

/// Streams a single JSONL file with bounded memory (never buffers huge base64 lines).
fn stream_lines_bounded<F: FnMut(&str, &str)>(path: &Path, mut on_line: F) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    const CHUNK: usize = 64 * 1024;
    const MAX_HEAD: usize = 2048;
    const MAX_TAIL: usize = 4096;

    let mut buf = vec![0u8; CHUNK];
    let mut head: Vec<u8> = Vec::with_capacity(MAX_HEAD);
    let mut tail: Vec<u8> = Vec::with_capacity(MAX_TAIL * 2);
    let mut overflow = false;

    loop {
        let Ok(n) = file.read(&mut buf) else {
            break;
        };
        if n == 0 {
            break;
        }
        let mut start = 0;
        for i in 0..n {
            if buf[i] == b'\n' {
                let seg = &buf[start..i];
                if !overflow {
                    if head.len() + seg.len() <= MAX_HEAD {
                        head.extend_from_slice(seg);
                    } else {
                        let rem = MAX_HEAD.saturating_sub(head.len());
                        head.extend_from_slice(&seg[..rem]);
                        overflow = true;
                        let tail_part = &seg[rem..];
                        if tail_part.len() >= MAX_TAIL {
                            tail.clear();
                            tail.extend_from_slice(&tail_part[tail_part.len() - MAX_TAIL..]);
                        } else {
                            tail.extend_from_slice(tail_part);
                        }
                    }
                } else {
                    append_tail(&mut tail, seg, MAX_TAIL);
                }

                if !head.is_empty() || !tail.is_empty() {
                    let h_str = String::from_utf8_lossy(&head);
                    let t_str = if overflow {
                        String::from_utf8_lossy(&tail)
                    } else {
                        std::borrow::Cow::Borrowed("")
                    };
                    on_line(&h_str, &t_str);
                }
                head.clear();
                tail.clear();
                overflow = false;
                start = i + 1;
            }
        }
        if start < n {
            let seg = &buf[start..n];
            if !overflow {
                if head.len() + seg.len() <= MAX_HEAD {
                    head.extend_from_slice(seg);
                } else {
                    let rem = MAX_HEAD.saturating_sub(head.len());
                    head.extend_from_slice(&seg[..rem]);
                    overflow = true;
                    append_tail(&mut tail, &seg[rem..], MAX_TAIL);
                }
            } else {
                append_tail(&mut tail, seg, MAX_TAIL);
            }
        }
    }

    if !head.is_empty() || !tail.is_empty() {
        let h_str = String::from_utf8_lossy(&head);
        let t_str = if overflow {
            String::from_utf8_lossy(&tail)
        } else {
            std::borrow::Cow::Borrowed("")
        };
        on_line(&h_str, &t_str);
    }
}

fn append_tail(tail: &mut Vec<u8>, seg: &[u8], max_tail: usize) {
    if seg.len() >= max_tail {
        tail.clear();
        tail.extend_from_slice(&seg[seg.len() - max_tail..]);
    } else {
        tail.extend_from_slice(seg);
        if tail.len() > max_tail * 2 {
            let drain_len = tail.len() - max_tail;
            tail.drain(..drain_len);
        }
    }
}

fn parse_claude_file(path: &Path) -> CachedFileEntry {
    let mut entry = CachedFileEntry::default();
    let mut seen_ids: HashSet<String> = HashSet::new();

    stream_lines_bounded(path, |head, tail| {
        let has_usage = head.contains("\"usage\"") || tail.contains("\"usage\"");
        if !has_usage {
            return;
        }
        // Locate usage block in tail first (usually at end of assistant message), else head.
        let usage_src = if let Some(idx) = tail.rfind("\"usage\"") {
            &tail[idx..]
        } else if let Some(idx) = head.rfind("\"usage\"") {
            &head[idx..]
        } else {
            return;
        };

        let input = extract_json_u64(usage_src, "input_tokens").unwrap_or(0);
        let output = extract_json_u64(usage_src, "output_tokens").unwrap_or(0);
        let cache_create = extract_json_u64(usage_src, "cache_creation_input_tokens").unwrap_or(0);
        let cache_read = extract_json_u64(usage_src, "cache_read_input_tokens").unwrap_or(0);
        let total = input + output + cache_create + cache_read;
        if total == 0 {
            return;
        }

        // Dedup by requestId or msg_ id
        let req_id = extract_json_str(head, "requestId")
            .or_else(|| extract_json_str(tail, "requestId"))
            .or_else(|| {
                extract_json_str(head, "id")
                    .filter(|id| id.starts_with("msg_"))
            });
        if let Some(id) = req_id {
            if !seen_ids.insert(id.to_string()) {
                return;
            }
        }

        let ts_str = extract_json_str(head, "timestamp")
            .or_else(|| extract_json_str(tail, "timestamp"));
        let date_str = if let Some(ts) = ts_str {
            DateTime::parse_from_rfc3339(ts)
                .ok()
                .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
        } else {
            None
        };
        let Some(day_key) = date_str else {
            return;
        };

        let model_raw = extract_json_str(head, "model")
            .or_else(|| extract_json_str(tail, "model"))
            .unwrap_or("claude-sonnet");
        let cost = estimate_claude_cost(model_raw, input, output, cache_create, cache_read);

        let d = entry.day_totals.entry(day_key).or_insert((0, 0.0, 0));
        d.0 = d.0.saturating_add(total);
        d.1 += cost;
        d.2 = d.2.saturating_add(1);

        let m_name = short_model_name(model_raw);
        let m = entry.model_totals.entry(m_name).or_insert((0, 0.0));
        m.0 = m.0.saturating_add(total);
        m.1 += cost;
    });

    entry
}

fn parse_codex_file(path: &Path) -> CachedFileEntry {
    let mut entry = CachedFileEntry::default();
    let mut last_total: u64 = 0;

    stream_lines_bounded(path, |head, tail| {
        let src = if tail.contains("total_tokens") {
            tail
        } else if head.contains("total_tokens") {
            head
        } else {
            return;
        };

        let total = extract_json_u64(src, "total_tokens").unwrap_or(0);
        if total == 0 || total <= last_total {
            return;
        }
        let delta = total - last_total;
        last_total = total;

        let ts_str = extract_json_str(head, "timestamp")
            .or_else(|| extract_json_str(tail, "timestamp"));
        let day_key = ts_str
            .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());

        let cost = (delta as f64) * 3.0 / 1_000_000.0;
        let d = entry.day_totals.entry(day_key).or_insert((0, 0.0, 0));
        d.0 = d.0.saturating_add(delta);
        d.1 += cost;
        d.2 = d.2.saturating_add(1);

        let m = entry
            .model_totals
            .entry("codex".to_string())
            .or_insert((0, 0.0));
        m.0 = m.0.saturating_add(delta);
        m.1 += cost;
    });

    entry
}

fn aggregate_cached_files(files: &[PathBuf], is_claude: bool, days: i64) -> LocalUsageStats {
    let mut stats = LocalUsageStats {
        is_token_based: true,
        ..Default::default()
    };

    let today = Local::now().date_naive();
    let start_day = today - Duration::days(days - 1);
    let mut day_map: HashMap<NaiveDate, (u64, f64, u32)> = HashMap::new();
    let mut model_map: HashMap<String, (u64, f64)> = HashMap::new();

    let mut dirty = false;
    {
        let mut cache = get_cache().lock().unwrap_or_else(|e| e.into_inner());
        for path in files {
            let Some((len, mtime)) = file_meta_key(path) else {
                continue;
            };
            let key = path.to_string_lossy().to_lowercase();
            let entry = match cache.files.get(&key) {
                Some(existing) if existing.length == len && existing.modified_secs == mtime => {
                    existing.clone()
                }
                _ => {
                    let mut parsed = if is_claude {
                        parse_claude_file(path)
                    } else {
                        parse_codex_file(path)
                    };
                    parsed.length = len;
                    parsed.modified_secs = mtime;
                    cache.files.insert(key, parsed.clone());
                    dirty = true;
                    parsed
                }
            };

            let mut file_has_recent_day = false;
            for (d_str, (tok, cost, ev)) in &entry.day_totals {
                if let Ok(d) = NaiveDate::parse_from_str(d_str, "%Y-%m-%d") {
                    if d >= start_day && d <= today {
                        file_has_recent_day = true;
                        let agg = day_map.entry(d).or_insert((0, 0.0, 0));
                        agg.0 = agg.0.saturating_add(*tok);
                        agg.1 += *cost;
                        agg.2 = agg.2.saturating_add(*ev);
                    }
                }
            }
            if file_has_recent_day {
                for (m_name, (tok, cost)) in &entry.model_totals {
                    let agg = model_map.entry(m_name.clone()).or_insert((0, 0.0));
                    agg.0 = agg.0.saturating_add(*tok);
                    agg.1 += *cost;
                }
            }
        }
        if dirty {
            save_cache(&cache);
        }
    }

    for i in 0..days {
        let d = start_day + Duration::days(i);
        let (tok, cost, ev) = day_map.get(&d).copied().unwrap_or((0, 0.0, 0));
        stats.last_7_days.push(DailyStat {
            date_local: d,
            tokens: tok,
            cost_usd: cost,
            events: ev,
        });
        stats.week_tokens = stats.week_tokens.saturating_add(tok);
        stats.week_cost_usd += cost;
        stats.week_events = stats.week_events.saturating_add(ev);
        if d == today {
            stats.today_tokens = tok;
            stats.today_cost_usd = cost;
            stats.today_events = ev;
        }
    }

    let mut models: Vec<ModelBreakdown> = model_map
        .into_iter()
        .map(|(model_name, (tokens, cost_usd))| ModelBreakdown {
            model_name,
            tokens,
            cost_usd,
        })
        .collect();
    models.sort_by(|a, b| b.tokens.cmp(&a.tokens));
    models.truncate(3);
    stats.top_models = models;
    stats.has_data = stats.week_tokens > 0 || stats.week_events > 0;
    stats
}

pub fn scan_claude_usage(days: i64) -> LocalUsageStats {
    let home = user_home();
    let cutoff = (Utc::now() - Duration::days(days + 2)).timestamp();
    let mut files = Vec::new();
    for root in [
        home.join(".claude").join("projects"),
        home.join(".config").join("claude").join("projects"),
    ] {
        if root.exists() {
            collect_recent_jsonl(&root, cutoff, &mut files);
        }
    }
    if files.is_empty() {
        return LocalUsageStats::default();
    }
    aggregate_cached_files(&files, true, days)
}

pub fn scan_codex_usage(days: i64) -> LocalUsageStats {
    let home = user_home();
    let cutoff = (Utc::now() - Duration::days(days + 2)).timestamp();
    let mut files = Vec::new();
    let root = home.join(".codex").join("sessions");
    if root.exists() {
        collect_recent_jsonl(&root, cutoff, &mut files);
    }
    if files.is_empty() {
        return LocalUsageStats::default();
    }
    aggregate_cached_files(&files, false, days)
}

fn walk_mtimes(root: &Path, start_day: NaiveDate, today: NaiveDate, counts: &mut HashMap<NaiveDate, u32>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(ft) = entry.file_type() {
            if ft.is_dir() {
                walk_mtimes(&path, start_day, today, counts);
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    if let Ok(mtime) = meta.modified() {
                        let dt: DateTime<Local> = mtime.into();
                        let d = dt.date_naive();
                        if d >= start_day && d <= today {
                            *counts.entry(d).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }
}

pub fn scan_antigravity_activity(days: i64) -> LocalUsageStats {
    let mut stats = LocalUsageStats {
        is_token_based: false,
        ..Default::default()
    };
    let root = user_home().join(".gemini").join("antigravity").join("brain");
    if !root.exists() {
        return stats;
    }
    let today = Local::now().date_naive();
    let start_day = today - Duration::days(days - 1);
    let mut counts: HashMap<NaiveDate, u32> = HashMap::new();
    walk_mtimes(&root, start_day, today, &mut counts);

    for i in 0..days {
        let d = start_day + Duration::days(i);
        let ev = counts.get(&d).copied().unwrap_or(0);
        stats.last_7_days.push(DailyStat {
            date_local: d,
            tokens: 0,
            cost_usd: 0.0,
            events: ev,
        });
        stats.week_events = stats.week_events.saturating_add(ev);
        if d == today {
            stats.today_events = ev;
        }
    }
    stats.has_data = stats.week_events > 0;
    stats
}
