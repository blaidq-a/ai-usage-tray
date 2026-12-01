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
    /// date YYYY-MM-DD -> (model_name -> (tokens, cost_usd))
    #[serde(default)]
    day_models: HashMap<String, HashMap<String, (u64, f64)>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct ScanCache {
    files: HashMap<String, CachedFileEntry>,
}

static CACHE: OnceLock<Mutex<ScanCache>> = OnceLock::new();

fn cache_path() -> PathBuf {
    settings_dir().join("scan_cache_v3.json")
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
        // Write to a temp file then rename, so a crash/power loss mid-write can't leave a
        // truncated cache (which would force a full rescan on next start).
        let path = cache_path();
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() && fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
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

fn collect_recent_files(root: &Path, ext: &str, cutoff_secs: i64, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(ft) = entry.file_type() {
            if ft.is_dir() {
                collect_recent_files(&path, ext, cutoff_secs, out);
            } else if ft.is_file() {
                if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case(ext))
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
            let digits_end = val.bytes().take_while(|b| b.is_ascii_digit()).count();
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
    // Accurate Anthropic API pricing per 1M tokens: (input, output, cache_create, cache_read)
    let (in_p, out_p, cc_p, cr_p) = if low.contains("opus") {
        let is_legacy_opus = low.contains("opus-3")
            || low.contains("opus-4-2025")
            || low.contains("opus-4-0")
            || low.contains("opus-4-1");
        if is_legacy_opus {
            (15.0, 75.0, 18.75, 1.50)
        } else {
            // Opus 4.5+ / 5.x
            (5.0, 25.0, 6.25, 0.50)
        }
    } else if low.contains("haiku") {
        if low.contains("3-5") || low.contains("3.5") {
            (0.80, 4.0, 1.0, 0.08)
        } else {
            (1.0, 5.0, 1.25, 0.10)
        }
    } else {
        // Sonnet (3.5 / 3.7 / 4 / 4.5 / 5.x)
        (3.0, 15.0, 3.75, 0.30)
    };
    (input as f64 * in_p
        + output as f64 * out_p
        + cache_create as f64 * cc_p
        + cache_read as f64 * cr_p)
        / 1_000_000.0
}

fn estimate_codex_cost(model: &str, input: u64, cached_input: u64, output: u64) -> f64 {
    let low = model.to_lowercase();
    let uncached = input.saturating_sub(cached_input);
    let (in_p, cached_p, out_p) = if low.contains("mini") || low.contains("nano") {
        (0.25, 0.025, 2.0)
    } else if low.contains("o3") || low.contains("4.1") {
        (2.0, 0.50, 8.0)
    } else {
        // GPT-5 / Codex default
        (1.25, 0.125, 10.0)
    };
    (uncached as f64 * in_p + cached_input as f64 * cached_p + output as f64 * out_p) / 1_000_000.0
}

fn estimate_gemini_cost(model: &str, input: u64, cached: u64, output_and_thoughts: u64) -> f64 {
    let low = model.to_lowercase();
    let uncached = input.saturating_sub(cached);
    let (in_p, cached_p, out_p) = if low.contains("flash") {
        (0.30, 0.075, 2.50)
    } else {
        // Gemini Pro
        (1.25, 0.3125, 10.0)
    };
    (uncached as f64 * in_p + cached as f64 * cached_p + output_and_thoughts as f64 * out_p)
        / 1_000_000.0
}

fn is_claude_assistant_line(head: &str, tail: &str) -> bool {
    const PATTERNS: [&str; 2] = ["\"type\":\"assistant\"", "\"type\": \"assistant\""];
    PATTERNS.iter().any(|p| head.contains(p) || tail.contains(p))
}

fn short_model_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(stripped) = s.strip_prefix("claude-") {
        s = stripped.to_string();
    }
    // Strip a trailing "-YYYYMMDD" date suffix. Use checked slicing: model names
    // are untrusted and a multi-byte char would make a raw byte slice panic (panic = abort).
    if let Some(tail) = s.len().checked_sub(9).filter(|&i| i > 0).and_then(|i| s.get(i..)) {
        if tail.starts_with('-') && tail[1..].bytes().all(|b| b.is_ascii_digit()) {
            let new_len = s.len() - 9;
            s.truncate(new_len);
        }
    }
    if s.len() > 24 {
        let mut cut = 24;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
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
        // Only count real assistant message events — ignore user/attachment/api-request-blob lines.
        // The top-level `"type":"assistant"` comes AFTER the nested `message` object (which has its
        // own `"type":"message"` / content `"type":"text"`), so a first-match key lookup is wrong.
        // Inside JSON string values the quotes are escaped, so this unescaped pattern only matches keys.
        if !is_claude_assistant_line(head, tail) {
            return;
        }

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
        let total = input
            .saturating_add(output)
            .saturating_add(cache_create)
            .saturating_add(cache_read);
        if total == 0 {
            return;
        }

        // Dedup by requestId or msg_ id
        let req_id = extract_json_str(head, "requestId")
            .or_else(|| extract_json_str(tail, "requestId"))
            .or_else(|| extract_json_str(head, "id").filter(|id| id.starts_with("msg_")))
            .or_else(|| extract_json_str(tail, "id").filter(|id| id.starts_with("msg_")));
        if let Some(id) = req_id {
            if !seen_ids.insert(id.to_string()) {
                return;
            }
        }

        let ts_str =
            extract_json_str(head, "timestamp").or_else(|| extract_json_str(tail, "timestamp"));
        let Some(day_key) = ts_str
            .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
        else {
            return;
        };

        let model_raw = extract_json_str(head, "model")
            .or_else(|| extract_json_str(tail, "model"))
            .unwrap_or("claude-sonnet");
        let cost = estimate_claude_cost(model_raw, input, output, cache_create, cache_read);

        let d = entry.day_totals.entry(day_key.clone()).or_insert((0, 0.0, 0));
        d.0 = d.0.saturating_add(total);
        d.1 += cost;
        d.2 = d.2.saturating_add(1);

        let m_name = short_model_name(model_raw);
        let m = entry
            .day_models
            .entry(day_key)
            .or_default()
            .entry(m_name)
            .or_insert((0, 0.0));
        m.0 = m.0.saturating_add(total);
        m.1 += cost;
    });

    entry
}

fn parse_codex_file(path: &Path) -> CachedFileEntry {
    let mut entry = CachedFileEntry::default();
    let mut last_in: u64 = 0;
    let mut last_cached: u64 = 0;
    let mut last_out: u64 = 0;
    let mut current_model = "codex".to_string();

    stream_lines_bounded(path, |head, tail| {
        if let Some(m) = extract_json_str(head, "model").or_else(|| extract_json_str(tail, "model"))
        {
            if !m.is_empty() {
                current_model = short_model_name(m);
            }
        }

        let src = if tail.contains("total_tokens") {
            tail
        } else if head.contains("total_tokens") {
            head
        } else {
            return;
        };

        let cur_in = extract_json_u64(src, "input_tokens").unwrap_or(0);
        let cur_cached = extract_json_u64(src, "cached_input_tokens").unwrap_or(0);
        let cur_out = extract_json_u64(src, "output_tokens").unwrap_or(0);
        let cur_tot = extract_json_u64(src, "total_tokens")
            .unwrap_or_else(|| cur_in.saturating_add(cur_out));

        if cur_tot == 0 || (cur_in <= last_in && cur_out <= last_out) {
            return;
        }
        let d_in = cur_in.saturating_sub(last_in);
        let d_cached = cur_cached.saturating_sub(last_cached);
        let d_out = cur_out.saturating_sub(last_out);
        let delta = d_in.saturating_add(d_out);
        if delta == 0 {
            return;
        }
        last_in = cur_in;
        last_cached = cur_cached;
        last_out = cur_out;

        let ts_str =
            extract_json_str(head, "timestamp").or_else(|| extract_json_str(tail, "timestamp"));
        let day_key = ts_str
            .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());

        let cost = estimate_codex_cost(&current_model, d_in, d_cached, d_out);
        let d = entry.day_totals.entry(day_key.clone()).or_insert((0, 0.0, 0));
        d.0 = d.0.saturating_add(delta);
        d.1 += cost;
        d.2 = d.2.saturating_add(1);

        let m = entry
            .day_models
            .entry(day_key)
            .or_default()
            .entry(current_model.clone())
            .or_insert((0, 0.0));
        m.0 = m.0.saturating_add(delta);
        m.1 += cost;
    });

    entry
}

fn parse_gemini_session_file(path: &Path) -> CachedFileEntry {
    let mut entry = CachedFileEntry::default();
    let Ok(raw) = fs::read_to_string(path) else {
        return entry;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return entry;
    };
    let Some(msgs) = val.get("messages").and_then(|m| m.as_array()) else {
        return entry;
    };
    for msg in msgs {
        let Some(toks) = msg.get("tokens") else {
            continue;
        };
        let input = toks.get("input").and_then(|x| x.as_u64()).unwrap_or(0);
        let output = toks.get("output").and_then(|x| x.as_u64()).unwrap_or(0);
        let cached = toks.get("cached").and_then(|x| x.as_u64()).unwrap_or(0);
        let thoughts = toks.get("thoughts").and_then(|x| x.as_u64()).unwrap_or(0);
        let total = input.saturating_add(output).saturating_add(thoughts);
        if total == 0 {
            continue;
        }
        let day_key = msg
            .get("timestamp")
            .and_then(|x| x.as_str())
            .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());
        let model_raw = msg
            .get("model")
            .and_then(|x| x.as_str())
            .unwrap_or("gemini-2.5-pro");
        let cost = estimate_gemini_cost(model_raw, input, cached, output + thoughts);

        let d = entry.day_totals.entry(day_key.clone()).or_insert((0, 0.0, 0));
        d.0 = d.0.saturating_add(total);
        d.1 += cost;
        d.2 = d.2.saturating_add(1);

        let m_name = short_model_name(model_raw);
        let m = entry
            .day_models
            .entry(day_key)
            .or_default()
            .entry(m_name)
            .or_insert((0, 0.0));
        m.0 = m.0.saturating_add(total);
        m.1 += cost;
    }
    entry
}

#[derive(Clone, Copy)]
enum ScannerKind {
    Claude,
    Codex,
    Gemini,
}

fn aggregate_cached_files(files: &[PathBuf], kind: ScannerKind, days: i64) -> LocalUsageStats {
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
                    let mut parsed = match kind {
                        ScannerKind::Claude => parse_claude_file(path),
                        ScannerKind::Codex => parse_codex_file(path),
                        ScannerKind::Gemini => parse_gemini_session_file(path),
                    };
                    parsed.length = len;
                    parsed.modified_secs = mtime;
                    cache.files.insert(key, parsed.clone());
                    dirty = true;
                    parsed
                }
            };

            for (d_str, (tok, cost, ev)) in &entry.day_totals {
                if let Ok(d) = NaiveDate::parse_from_str(d_str, "%Y-%m-%d") {
                    if d >= start_day && d <= today {
                        let agg = day_map.entry(d).or_insert((0, 0.0, 0));
                        agg.0 = agg.0.saturating_add(*tok);
                        agg.1 += *cost;
                        agg.2 = agg.2.saturating_add(*ev);

                        if let Some(dm) = entry.day_models.get(d_str) {
                            for (m_name, (mtok, mcost)) in dm {
                                let magg = model_map.entry(m_name.clone()).or_insert((0, 0.0));
                                magg.0 = magg.0.saturating_add(*mtok);
                                magg.1 += *mcost;
                            }
                        }
                    }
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
            collect_recent_files(&root, "jsonl", cutoff, &mut files);
        }
    }
    if files.is_empty() {
        return LocalUsageStats::default();
    }
    aggregate_cached_files(&files, ScannerKind::Claude, days)
}

pub fn scan_codex_usage(days: i64) -> LocalUsageStats {
    let home = user_home();
    let cutoff = (Utc::now() - Duration::days(days + 2)).timestamp();
    let mut files = Vec::new();
    let root = home.join(".codex").join("sessions");
    if root.exists() {
        collect_recent_files(&root, "jsonl", cutoff, &mut files);
    }
    if files.is_empty() {
        return LocalUsageStats::default();
    }
    aggregate_cached_files(&files, ScannerKind::Codex, days)
}

pub fn scan_gemini_usage(days: i64) -> LocalUsageStats {
    let home = user_home();
    let cutoff = (Utc::now() - Duration::days(days + 2)).timestamp();
    let mut files = Vec::new();
    let root = home.join(".gemini").join("tmp");
    if root.exists() {
        collect_recent_files(&root, "json", cutoff, &mut files);
        files.retain(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("session-"))
                .unwrap_or(false)
        });
    }
    if files.is_empty() {
        return LocalUsageStats::default();
    }
    aggregate_cached_files(&files, ScannerKind::Gemini, days)
}

fn walk_mtimes(
    root: &Path,
    start_day: NaiveDate,
    today: NaiveDate,
    counts: &mut HashMap<NaiveDate, u32>,
) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn codex_daily_totals_count_only_increases() {
        let path = std::env::temp_dir().join(format!("ai-tray-codex-{}.jsonl", std::process::id()));
        let mut lines = String::new();
        for (date, input, output) in [("2026-02-01", 100, 20), ("2026-02-01", 100, 20),
                                      ("2026-02-02", 130, 25)] {
            let time = Local.from_local_datetime(
                &NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap().and_hms_opt(12, 0, 0).unwrap()
            ).single().unwrap();
            let line = serde_json::json!({
                "timestamp": time.to_rfc3339(),
                "payload": {"type": "token_count", "info": {"total_token_usage": {
                    "input_tokens": input, "output_tokens": output, "total_tokens": input + output
                }}}
            });
            lines.push_str(&line.to_string());
            lines.push('\n');
        }
        fs::write(&path, lines).unwrap();
        let usage = parse_codex_file(&path);
        fs::remove_file(path).unwrap();
        assert_eq!(usage.day_totals["2026-02-01"].0, 120);
        assert_eq!(usage.day_totals["2026-02-01"].2, 1);
        assert_eq!(usage.day_totals["2026-02-02"].0, 35);
    }

    #[test]
    fn short_model_name_is_utf8_safe() {
        assert_eq!(short_model_name("claude-sonnet-4-5-20250929"), "sonnet-4-5");
        // 9th byte from the end falls inside a multi-byte char: must not panic.
        let _ = short_model_name("modelı12345678");
        let _ = short_model_name("ğğğğğğğğğğğğğğğğğğğğ");
        assert!(short_model_name("ğğğğğğğğğğğğğğğğğğğğ").len() <= 24);
        // Exactly "-YYYYMMDD" is not stripped to an empty name.
        assert_eq!(short_model_name("-20250929"), "-20250929");
    }

    #[test]
    fn claude_assistant_detected_when_message_type_comes_first() {
        // Real Claude Code order: nested `message` (with its own "type") precedes top-level type.
        let path = std::env::temp_dir().join(format!("ai-tray-claude-{}.jsonl", std::process::id()));
        let line = r#"{"parentUuid":"x","message":{"id":"msg_1","type":"message","role":"assistant","model":"claude-sonnet-4-5-20250929","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":10,"output_tokens":5,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}},"requestId":"req_1","type":"assistant","timestamp":"2026-02-01T12:00:00Z"}"#;
        let user = r#"{"message":{"role":"user","content":"\"type\":\"assistant\""},"type":"user","timestamp":"2026-02-01T12:00:00Z"}"#;
        fs::write(&path, format!("{line}\n{line}\n{user}\n")).unwrap();
        let usage = parse_claude_file(&path);
        fs::remove_file(path).unwrap();
        let day: u64 = usage.day_totals.values().map(|d| d.0).sum();
        let count: u64 = usage.day_totals.values().map(|d| d.2 as u64).sum();
        assert_eq!(day, 15);
        assert_eq!(count, 1, "duplicate requestId and user lines must not be counted");
    }

    #[test]
    fn huge_token_counts_do_not_overflow() {
        let path = std::env::temp_dir().join(format!("ai-tray-codex-ovf-{}.jsonl", std::process::id()));
        let line = serde_json::json!({
            "timestamp": "2026-02-01T12:00:00Z",
            "payload": {"type": "token_count", "info": {"total_token_usage": {
                "input_tokens": u64::MAX, "output_tokens": 1, "total_tokens": 1
            }}}
        });
        fs::write(&path, format!("{line}\n")).unwrap();
        let usage = parse_codex_file(&path);
        fs::remove_file(path).unwrap();
        assert_eq!(usage.day_totals.values().next().map(|d| d.0), Some(u64::MAX));
    }
}
