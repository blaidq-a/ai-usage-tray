use crate::fsutil::atomic_write_app_file;
use crate::models::{settings_dir, user_home, DailyStat, LocalUsageStats, ModelBreakdown};
use crate::pricing;
use chrono::{DateTime, Duration, Local, NaiveDate, Utc};
use serde::de::{value::MapAccessDeserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs::{self, File, OpenOptions, ReadDir};
use std::io::{self, BufReader, Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileType, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_TRAVERSE, FILE_TYPE_DISK,
};

const MAX_ID_CHARS: usize = 128;
const MAX_MODELS_PER_DAY: usize = 64;
const MAX_DAYS_PER_FILE: usize = 32;
const MAX_SUMMARY_MODELS: usize = 4_096;
const MAX_SEEN_CLAUDE_IDS: usize = 200_000;
const MAX_CACHE_FILES: usize = 5_000;
const MAX_CACHE_BYTES: usize = 8 * 1024 * 1024;
const CACHE_FORMAT: u8 = 2;
const MAX_WALK_DEPTH: usize = 8;
const MAX_WALK_FILES: usize = 20_000;
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_GEMINI_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SCAN_ENTRIES: usize = 200_000;
const MAX_SCAN_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_SCAN_TIME: std::time::Duration = std::time::Duration::from_secs(20);

struct ScanBudget {
    entries_left: usize,
    bytes_left: u64,
    deadline: Instant,
}

impl Default for ScanBudget {
    fn default() -> Self {
        Self {
            entries_left: MAX_SCAN_ENTRIES,
            bytes_left: MAX_SCAN_BYTES,
            deadline: Instant::now() + MAX_SCAN_TIME,
        }
    }
}

impl ScanBudget {
    fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

struct ScanReader<'a> {
    file: &'a File,
    budget: &'a mut ScanBudget,
    bytes_read: u64,
}

impl Read for ScanReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // The deadline is checked between synchronous filesystem operations.
        if self.budget.expired() {
            return Err(io::Error::other("scan deadline reached"));
        }
        let limit = self.budget.bytes_left.min(buf.len() as u64) as usize;
        if limit == 0 {
            // Allow EOF when the last file ended exactly at the total byte limit.
            return if self.file.metadata()?.len() <= self.bytes_read {
                Ok(0)
            } else {
                Err(io::Error::other("scan byte limit reached"))
            };
        }
        let read = self.file.read(&mut buf[..limit])?;
        self.budget.bytes_left -= read as u64;
        self.bytes_read += read as u64;
        Ok(read)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct ModelTokens {
    input: u64,
    output: u64,
    cache_read: u64,
    #[serde(default)]
    cache_write_5m: u64,
    #[serde(default)]
    cache_write_1h: u64,
    total: u64,
}

impl ModelTokens {
    fn add_assign(&mut self, other: &ModelTokens) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write_5m = self.cache_write_5m.saturating_add(other.cache_write_5m);
        self.cache_write_1h = self.cache_write_1h.saturating_add(other.cache_write_1h);
        self.total = self.total.saturating_add(other.total);
    }

    fn cost_usd(&self, price: &pricing::ModelPrice) -> f64 {
        (self.input as f64 * price.input
            + self.output as f64 * price.output
            + self.cache_read as f64 * price.cache_read
            + self.cache_write_5m as f64 * price.cache_write_5m
            + self.cache_write_1h as f64 * price.cache_write_1h)
            / 1_000_000.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct CachedFileEntry {
    length: u64,
    modified_secs: i64,
    #[serde(skip)]
    generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_future_day: Option<String>,
    /// date YYYY-MM-DD -> event count
    #[serde(default)]
    day_events: HashMap<String, u32>,
    /// date YYYY-MM-DD -> (normalized_model_id -> ModelTokens)
    #[serde(default)]
    day_models: HashMap<String, HashMap<String, ModelTokens>>,
}

impl CachedFileEntry {
    fn add_usage(&mut self, day: String, model: String, tokens: &ModelTokens, today: &str) {
        if day.as_str() > today {
            // Revisit this file when the earliest skipped date becomes eligible.
            if self.next_future_day.as_ref().is_none_or(|next| day < *next) {
                self.next_future_day = Some(day);
            }
            return;
        }
        if !self.day_models.contains_key(&day) && self.day_models.len() == MAX_DAYS_PER_FILE {
            let oldest = self.day_models.keys().min().unwrap();
            if day.as_str() < oldest.as_str() {
                return;
            }
            self.day_events.remove(oldest);
            let oldest = oldest.clone();
            self.day_models.remove(&oldest);
        }

        let events = self.day_events.entry(day.clone()).or_default();
        *events = events.saturating_add(1);
        let models = self.day_models.entry(day).or_default();
        let distinct = models.len() - usize::from(models.contains_key("other"));
        let bucket = if distinct < MAX_MODELS_PER_DAY || models.contains_key(&model) {
            model
        } else {
            "other".to_string()
        };
        models.entry(bucket).or_default().add_assign(tokens);
    }

    fn cache_weight(&self, path: &str) -> usize {
        // Charge for keys, counters and hash-table storage as well as the file entry itself.
        128 + path.len()
            + self.day_events.keys().map(|day| 48 + day.len()).sum::<usize>()
            + self.day_models.iter().map(|(day, models)| {
                96 + day.len() + models.keys().map(|model| 96 + model.len()).sum::<usize>()
            }).sum::<usize>()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct ScanCache {
    #[serde(default)]
    bounded_format: u8,
    files: HashMap<String, CachedFileEntry>,
    #[serde(skip)]
    weight: usize,
    #[serde(skip)]
    evicted_floor: u64,
}

impl ScanCache {
    fn merge(&mut self, key: String, entry: CachedFileEntry) -> bool {
        let floor = self.files.get(&key).map_or(self.evicted_floor, |stored| stored.generation);
        if entry.generation <= floor {
            return false;
        }
        self.insert(key, entry);
        true
    }

    fn insert(&mut self, key: String, entry: CachedFileEntry) {
        if let Some(previous) = self.files.remove(&key) {
            self.weight -= previous.cache_weight(&key);
        }
        let weight = entry.cache_weight(&key);
        if weight > MAX_CACHE_BYTES {
            return;
        }
        while self.files.len() >= MAX_CACHE_FILES || self.weight + weight > MAX_CACHE_BYTES {
            let (oldest_key, oldest) = self.files.iter()
                .min_by_key(|(_, entry)| entry.modified_secs).unwrap();
            if entry.modified_secs < oldest.modified_secs {
                return;
            }
            self.weight -= oldest.cache_weight(oldest_key);
            self.evicted_floor = self.evicted_floor.max(oldest.generation);
            let oldest_key = oldest_key.clone();
            self.files.remove(&oldest_key);
        }
        self.weight += weight;
        self.files.insert(key, entry);
    }
}

static CACHE: OnceLock<Mutex<ScanCache>> = OnceLock::new();
static NEXT_SCAN_GENERATION: AtomicU64 = AtomicU64::new(1);

fn cache_path() -> PathBuf {
    settings_dir().join("scan_cache_v5.json")
}

fn get_cache() -> &'static Mutex<ScanCache> {
    CACHE.get_or_init(|| {
        let loaded = read_cache()
            .ok()
            .filter(|cache| cache.bounded_format == CACHE_FORMAT)
            .unwrap_or_else(|| ScanCache {
                bounded_format: CACHE_FORMAT,
                ..ScanCache::default()
            });
        Mutex::new(loaded)
    })
}

fn read_cache() -> io::Result<ScanCache> {
    let mut bytes = Vec::new();
    File::open(cache_path())?
        .take((MAX_CACHE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CACHE_BYTES {
        return Err(io::Error::other("scan cache exceeds size limit"));
    }
    let mut cache: ScanCache = serde_json::from_slice(&bytes)?;
    if cache.bounded_format == CACHE_FORMAT {
        let mut entries: Vec<_> = std::mem::take(&mut cache.files).into_iter().collect();
        entries.sort_unstable_by_key(|(_, entry)| std::cmp::Reverse(entry.modified_secs));
        for (key, entry) in entries.into_iter().take(MAX_CACHE_FILES) {
            cache.insert(key, entry);
        }
    }
    Ok(cache)
}

#[derive(Default)]
struct CacheJson(Vec<u8>);

impl Write for CacheJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_CACHE_BYTES - self.0.len() {
            return Err(io::Error::other("scan cache exceeds size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn save_cache(cache: &Mutex<ScanCache>) -> io::Result<()> {
    static SAVE: Mutex<()> = Mutex::new(());
    let _save = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let json = {
        let mut json = CacheJson::default();
        let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::to_writer(&mut json, &*cache)?;
        json
    };
    atomic_write_app_file(&cache_path(), &json.0)
}

fn file_meta_key(meta: &fs::Metadata) -> Option<(u64, i64)> {
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some((len, mtime))
}

fn plain_directory(meta: &fs::Metadata) -> bool {
    meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

fn open_scan_directory(path: &Path) -> Option<File> {
    let directory = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    plain_directory(&directory.metadata().ok()?).then_some(directory)
}

fn open_scan_directories(home: &Path, directory: &Path) -> Option<Vec<File>> {
    let relative = directory.strip_prefix(home).ok()?;
    let mut path = home.to_path_buf();
    let mut handles = Vec::new();
    for part in relative.components() {
        if !matches!(part, Component::Normal(_)) {
            return None;
        }
        path.push(part);
        handles.push(open_scan_directory(&path)?);
    }
    Some(handles)
}

fn open_scan_file(home: &Path, path: &Path, max_bytes: u64) -> Option<(File, fs::Metadata)> {
    let _directories = open_scan_directories(home, path.parent()?)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file()
        && meta.len() <= max_bytes
        && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
        && unsafe { GetFileType(file.as_raw_handle()) } == FILE_TYPE_DISK)
        .then_some((file, meta))
}

fn read_scan_directory(path: &Path) -> Option<(ReadDir, File)> {
    let handle = open_scan_directory(path)?;
    // Keep the checked directory open without delete sharing. std::fs still
    // enumerates by path, so a change to reparse data in place can race the listing.
    Some((fs::read_dir(path).ok()?, handle))
}

fn newest_scan_files(
    home: &Path,
    roots: &[PathBuf],
    max_files: usize,
    max_bytes: u64,
    budget: &mut ScanBudget,
    accepts: impl Fn(&Path) -> bool,
) -> impl Iterator<Item = (SystemTime, PathBuf)> {
    // Keep only the newest matching files across all roots, with the oldest at the heap top.
    let mut candidates = BinaryHeap::new();
    'roots: for root in roots {
        if budget.entries_left == 0 || budget.expired() {
            break;
        }
        let Some(_ancestors) = open_scan_directories(home, root) else {
            continue;
        };
        let Some(entries) = read_scan_directory(root) else { continue };
        let mut stack = vec![entries];
        while let Some((entries, _)) = stack.last_mut() {
            if budget.entries_left == 0 || budget.expired() {
                break 'roots;
            }
            let Some(entry) = entries.next() else {
                stack.pop();
                continue;
            };
            budget.entries_left -= 1;
            let Ok(entry) = entry else { continue };
            let Ok(meta) = entry.metadata() else { continue };
            if stack.len() <= MAX_WALK_DEPTH && plain_directory(&meta) {
                if let Some(children) = read_scan_directory(&entry.path()) {
                    stack.push(children);
                }
            } else if meta.is_file()
                && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
                && meta.len() <= max_bytes
            {
                let path = entry.path();
                if !accepts(&path) {
                    continue;
                }
                let Ok(mtime) = meta.modified() else { continue };
                // Future-dated files would otherwise win the newest-first budget forever.
                if mtime > SystemTime::now() + std::time::Duration::from_secs(86_400) {
                    continue;
                }
                let candidate = Reverse((mtime, path));
                if candidates.len() < max_files {
                    candidates.push(candidate);
                } else if let Some(mut oldest) = candidates.peek_mut() {
                    if candidate < *oldest {
                        *oldest = candidate;
                    }
                }
            }
        }
    }
    candidates.into_sorted_vec().into_iter().map(|Reverse(candidate)| candidate)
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

fn decode_json_str(raw: &str) -> Cow<'_, str> {
    if raw.contains('\\') {
        if let Ok(decoded) = serde_json::from_str::<String>(&format!("\"{raw}\"")) {
            return Cow::Owned(decoded);
        }
    }
    Cow::Borrowed(raw)
}

fn bounded_model_key(model: &str) -> String {
    if model.chars().take(MAX_ID_CHARS + 1).count() > MAX_ID_CHARS {
        return "unknown".to_string();
    }
    let clean: String = model.chars().filter(|c| !c.is_control()).collect();
    let key = pricing::model_bucket_key(&clean);
    if key.is_empty() || key.chars().take(MAX_ID_CHARS + 1).count() > MAX_ID_CHARS {
        "unknown".to_string()
    } else {
        key
    }
}

#[derive(Default)]
struct RecentClaudeIds {
    ids: HashSet<Arc<str>>,
    order: VecDeque<Arc<str>>,
}

impl RecentClaudeIds {
    fn is_duplicate(&mut self, raw_id: &str) -> bool {
        let id = decode_json_str(raw_id);
        if id.chars().take(MAX_ID_CHARS + 1).count() > MAX_ID_CHARS {
            return false;
        }
        if self.ids.contains(id.as_ref()) {
            return true;
        }
        if self.ids.len() == MAX_SEEN_CLAUDE_IDS {
            if let Some(oldest) = self.order.pop_front() {
                self.ids.remove(&oldest);
            }
        }
        let id: Arc<str> = Arc::from(id.as_ref());
        self.ids.insert(Arc::clone(&id));
        self.order.push_back(id);
        false
    }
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

/// Splits Claude `cache_creation_input_tokens` into `(5m_tokens, 1h_tokens)` when the
/// JSONL usage object provides `cache_creation.ephemeral_5m_input_tokens` /
/// `ephemeral_1h_input_tokens`. Falls back to pricing all cache creation at the 5-minute tier.
fn split_claude_cache_creation(usage_src: &str, cache_create: u64) -> (u64, u64) {
    let one_hour = extract_json_u64(usage_src, "ephemeral_1h_input_tokens")
        .unwrap_or(0)
        .min(cache_create);
    // Everything outside the explicit 1-hour tier is billed at the 5-minute rate.
    (cache_create - one_hour, one_hour)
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
fn stream_lines_bounded<F: FnMut(&str, &str)>(reader: impl Read, mut on_line: F) -> bool {
    let mut file = reader.take(MAX_FILE_BYTES + 1);
    const CHUNK: usize = 64 * 1024;
    const MAX_HEAD: usize = 2048;
    const MAX_TAIL: usize = 4096;

    let mut buf = vec![0u8; CHUNK];
    let mut head: Vec<u8> = Vec::with_capacity(MAX_HEAD);
    let mut tail: Vec<u8> = Vec::with_capacity(MAX_TAIL * 2);
    let mut overflow = false;

    loop {
        let Ok(n) = file.read(&mut buf) else {
            // Complete lines already reached the caller. Drop the unfinished line.
            return false;
        };
        if n == 0 {
            break;
        }
        if file.limit() == 0 {
            return false;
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
    true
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

fn parse_claude_file(reader: impl Read) -> (CachedFileEntry, bool) {
    let mut entry = CachedFileEntry::default();
    let mut seen_ids = RecentClaudeIds::default();
    let today = Local::now().format("%Y-%m-%d").to_string();

    let complete = stream_lines_bounded(reader, |head, tail| {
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
        if req_id.is_some_and(|id| seen_ids.is_duplicate(id)) {
            return;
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
        let (cw_5m, cw_1h) = split_claude_cache_creation(usage_src, cache_create);
        let tok = ModelTokens {
            input,
            output,
            cache_read,
            cache_write_5m: cw_5m,
            cache_write_1h: cw_1h,
            total,
        };

        let model_key = bounded_model_key(&decode_json_str(model_raw));
        entry.add_usage(day_key, model_key, &tok, &today);
    });

    (entry, complete)
}

fn parse_codex_file(reader: impl Read) -> (CachedFileEntry, bool) {
    let mut entry = CachedFileEntry::default();
    let mut last_in: u64 = 0;
    let mut last_cached: u64 = 0;
    let mut last_out: u64 = 0;
    let mut current_model = "codex".to_string();
    let today = Local::now().format("%Y-%m-%d").to_string();

    let complete = stream_lines_bounded(reader, |head, tail| {
        if let Some(m) = extract_json_str(head, "model").or_else(|| extract_json_str(tail, "model"))
        {
            if !m.is_empty() {
                current_model = bounded_model_key(&decode_json_str(m));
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
            .unwrap_or_else(|| today.clone());

        let tok = ModelTokens {
            input: d_in.saturating_sub(d_cached),
            output: d_out,
            cache_read: d_cached,
            cache_write_5m: 0,
            cache_write_1h: 0,
            total: delta,
        };

        entry.add_usage(day_key, current_model.clone(), &tok, &today);
    });

    (entry, complete)
}

#[derive(Deserialize)]
struct GeminiSession {
    #[serde(default, deserialize_with = "deserialize_gemini_messages")]
    messages: CachedFileEntry,
}

#[derive(Deserialize)]
struct GeminiMessage {
    #[serde(default)]
    timestamp: Value,
    #[serde(default)]
    model: Value,
    tokens: Option<GeminiObject<GeminiTokens>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct GeminiTokens {
    #[serde(deserialize_with = "deserialize_gemini_token_count")]
    input: u64,
    #[serde(deserialize_with = "deserialize_gemini_token_count")]
    output: u64,
    #[serde(deserialize_with = "deserialize_gemini_token_count")]
    cached: u64,
    #[serde(deserialize_with = "deserialize_gemini_token_count")]
    thoughts: u64,
}

fn deserialize_gemini_token_count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let count = match Value::deserialize(deserializer)? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|n| n as u64)),
        Value::String(s) => s.trim().parse().ok().or_else(|| {
            s.trim().parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| n as u64)
        }),
        _ => None,
    };
    Ok(count.unwrap_or(0))
}

// Consume other JSON shapes without buffering a whole message or its content.
struct GeminiObject<T>(Option<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for GeminiObject<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(GeminiObject(None))
    }
}

impl<'de, T: Deserialize<'de>> Visitor<'de> for GeminiObject<T> {
    type Value = GeminiObject<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a Gemini message or token object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        T::deserialize(MapAccessDeserializer::new(map)).map(|value| GeminiObject(Some(value)))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(self)
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(self) }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(self) }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(self) }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(self) }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(self) }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(self) }
}

fn deserialize_gemini_messages<'de, D: Deserializer<'de>>(deserializer: D) -> Result<CachedFileEntry, D::Error> {
    struct Messages;
    impl<'de> Visitor<'de> for Messages {
        type Value = CachedFileEntry;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of Gemini messages")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut messages: A) -> Result<Self::Value, A::Error> {
            let mut entry = CachedFileEntry::default();
            let today = Local::now().format("%Y-%m-%d").to_string();
            while let Some(GeminiObject(message)) = messages.next_element::<GeminiObject<GeminiMessage>>()? {
                let Some(GeminiMessage { timestamp, model, tokens: Some(GeminiObject(Some(tokens))) }) = message else { continue };
                let GeminiTokens { input, output, cached, thoughts } = tokens;
                let total = input.saturating_add(output).saturating_add(thoughts);
                if total == 0 {
                    continue;
                }
                let day = timestamp.as_str()
                    .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
                    .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
                    .unwrap_or_else(|| today.clone());
                let model = bounded_model_key(model.as_str().unwrap_or("gemini-2.5-pro"));
                entry.add_usage(day, model, &ModelTokens {
                    input: input.saturating_sub(cached),
                    output: output.saturating_add(thoughts),
                    cache_read: cached,
                    total,
                    ..Default::default()
                }, &today);
            }
            Ok(entry)
        }
    }
    deserializer.deserialize_seq(Messages)
}

fn parse_gemini_session_file(reader: impl Read) -> Option<CachedFileEntry> {
    let mut limited = reader.take(MAX_GEMINI_FILE_BYTES + 1);
    let session: GeminiSession = serde_json::from_reader(BufReader::new(&mut limited)).ok()?;
    // Detect a file that grew past the limit between the metadata check and the read.
    (limited.limit() > 0).then_some(session.messages)
}

#[derive(Clone, Copy)]
enum ScannerKind {
    Claude,
    Codex,
    Gemini,
}

fn aggregate_cached_files(home: &Path, roots: &[PathBuf], kind: ScannerKind, days: i64) -> LocalUsageStats {
    let mut budget = ScanBudget::default();
    let cache = get_cache();
    let (stats, dirty) = aggregate_with_budget(home, roots, kind, days, cache, &mut budget);
    if dirty {
        let _ = save_cache(cache);
    }
    stats
}

fn aggregate_with_budget(
    home: &Path,
    roots: &[PathBuf],
    kind: ScannerKind,
    days: i64,
    cache: &Mutex<ScanCache>,
    budget: &mut ScanBudget,
) -> (LocalUsageStats, bool) {
    let mut stats = LocalUsageStats {
        is_token_based: true,
        ..Default::default()
    };

    let today = Local::now().date_naive();
    let today_key = today.format("%Y-%m-%d").to_string();
    let start_day = today - Duration::days(days - 1);
    let cutoff = (Utc::now() - Duration::days(days + 2)).timestamp();
    let gemini = matches!(kind, ScannerKind::Gemini);
    let (ext, max_bytes) = if gemini { ("json", MAX_GEMINI_FILE_BYTES) } else { ("jsonl", MAX_FILE_BYTES) };
    let mut day_map: HashMap<NaiveDate, (u64, f64, u32)> = HashMap::new();
    let mut model_map: HashMap<String, (u64, f64)> = HashMap::new();
    let mut any_estimate = false;

    let mut dirty = false;
    let mut had_files = false;
    {
        let accepts = |path: &Path| {
            path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(ext))
                && (!gemini || path.file_name().and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("session-")))
        };
        let mut visit = |path: &Path, budget: &mut ScanBudget| {
            let generation = NEXT_SCAN_GENERATION.fetch_add(1, Ordering::Relaxed);
            let Some((file, meta)) = open_scan_file(home, path, max_bytes) else { return };
            let Some((len, mtime)) = file_meta_key(&meta) else { return };
            if mtime < cutoff {
                return;
            }
            had_files = true;
            let key = path.to_string_lossy().to_lowercase();
            let cached = cache.lock().unwrap_or_else(|e| e.into_inner()).files.get(&key)
                .filter(|entry| entry.length == len && entry.modified_secs == mtime
                    && entry.next_future_day.as_ref().is_none_or(|next| next > &today_key))
                .cloned();
            let (entry, cacheable) = match cached {
                Some(entry) => (entry, false),
                None => {
                    let reader = ScanReader { file: &file, budget, bytes_read: 0 };
                    let (mut parsed, complete) = match kind {
                        ScannerKind::Claude => parse_claude_file(reader),
                        ScannerKind::Codex => parse_codex_file(reader),
                        ScannerKind::Gemini => {
                            let Some(entry) = parse_gemini_session_file(reader) else { return };
                            (entry, true)
                        }
                    };
                    parsed.length = len;
                    parsed.modified_secs = mtime;
                    parsed.generation = generation;
                    let after = file.metadata().ok();
                    if after.as_ref().is_some_and(|meta| meta.len() > max_bytes) {
                        return;
                    }
                    (parsed, complete && after.as_ref().and_then(file_meta_key) == Some((len, mtime)))
                }
            };

            for (d_str, dm) in &entry.day_models {
                if let Ok(d) = NaiveDate::parse_from_str(d_str, "%Y-%m-%d") {
                    if d >= start_day && d <= today {
                        let ev = entry.day_events.get(d_str).copied().unwrap_or(0);
                        let agg = day_map.entry(d).or_insert((0, 0.0, 0));
                        agg.2 = agg.2.saturating_add(ev);

                        for (model_id, toks) in dm {
                            let (price, exact) = match model_id.as_str() {
                                "other" | "unknown" => (pricing::unknown_model_price(), false),
                                _ => pricing::lookup(model_id),
                            };
                            if toks.total > 0 && !exact {
                                any_estimate = true;
                            }
                            let cost = toks.cost_usd(&price);
                            agg.0 = agg.0.saturating_add(toks.total);
                            agg.1 += cost;

                            let mut m_name = short_model_name(model_id);
                            if model_map.len() >= MAX_SUMMARY_MODELS && !model_map.contains_key(&m_name) {
                                m_name = "other".to_string();
                            }
                            let magg = model_map.entry(m_name).or_insert((0, 0.0));
                            magg.0 = magg.0.saturating_add(toks.total);
                            magg.1 += cost;
                        }
                    }
                }
            }
            if cacheable {
                let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
                dirty |= cache.merge(key, entry);
            }
        };
        for (_, path) in newest_scan_files(home, roots, MAX_WALK_FILES, max_bytes, budget, accepts) {
            if budget.expired() || budget.bytes_left == 0 {
                break;
            }
            visit(&path, budget);
        }
    }

    if !had_files {
        return (LocalUsageStats::default(), dirty);
    }
    stats.cost_is_estimate = any_estimate;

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
    (stats, dirty)
}

pub fn scan_claude_usage(days: i64) -> LocalUsageStats {
    let home = user_home();
    aggregate_cached_files(
        &home,
        &[
            home.join(".claude").join("projects"),
            home.join(".config").join("claude").join("projects"),
        ],
        ScannerKind::Claude,
        days,
    )
}

pub fn scan_codex_usage(days: i64) -> LocalUsageStats {
    let home = user_home();
    let root = home.join(".codex").join("sessions");
    aggregate_cached_files(&home, &[root], ScannerKind::Codex, days)
}

pub fn scan_gemini_usage(days: i64) -> LocalUsageStats {
    let home = user_home();
    let root = home.join(".gemini").join("tmp");
    aggregate_cached_files(&home, &[root], ScannerKind::Gemini, days)
}

pub fn scan_antigravity_activity(days: i64) -> LocalUsageStats {
    let mut budget = ScanBudget::default();
    let mut stats = LocalUsageStats {
        is_token_based: false,
        ..Default::default()
    };
    let home = user_home();
    let root = home.join(".gemini").join("antigravity").join("brain");
    if open_scan_directories(&home, &root).is_none() {
        return stats;
    }
    let today = Local::now().date_naive();
    let start_day = today - Duration::days(days - 1);
    let mut counts: HashMap<NaiveDate, u32> = HashMap::new();
    for (mtime, _) in newest_scan_files(&home, &[root], MAX_WALK_FILES, MAX_FILE_BYTES, &mut budget, |_| true) {
        let date = DateTime::<Local>::from(mtime).date_naive();
        if (start_day..=today).contains(&date) {
            let count = counts.entry(date).or_insert(0);
            *count = count.saturating_add(1);
        }
    }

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

    fn entry_day_tokens(entry: &CachedFileEntry, day: &str) -> u64 {
        entry
            .day_models
            .get(day)
            .map(|m| m.values().fold(0u64, |acc, t| acc.saturating_add(t.total)))
            .unwrap_or(0)
    }

    #[test]
    fn long_model_ids_and_escaped_controls_are_normalized_in_jsonl() {
        let path = std::env::temp_dir().join(format!("ai-tray-model-ids-{}.jsonl", std::process::id()));
        let lines: Vec<_> = [("x".repeat(129), 10), ("gp\nt\u{7f}-4o".to_string(), 30)]
            .into_iter()
            .map(|(model, input)| serde_json::json!({
                "model": model,
                "timestamp": "2026-02-01T12:00:00Z",
                "payload": {"info": {"total_token_usage": {
                    "input_tokens": input, "total_tokens": input
                }}}
            }).to_string())
            .collect();
        fs::write(&path, lines.join("\n")).unwrap();
        let (entry, complete) = parse_codex_file(File::open(&path).unwrap());
        assert!(complete);
        fs::remove_file(path).unwrap();
        let models = entry.day_models.values().next().unwrap();
        assert_eq!(models["unknown"].total, 10);
        assert_eq!(models["gpt-4o"].total, 20);
        assert_eq!(bounded_model_key(&"é".repeat(128)).chars().count(), 128);
    }

    #[test]
    fn distinct_model_cap_keeps_existing_models_and_buckets_overflow_per_day() {
        let mut entry = CachedFileEntry::default();
        let day = "2026-02-01";
        let tokens = ModelTokens { total: 1, ..Default::default() };
        for i in 0..MAX_MODELS_PER_DAY + 3 {
            entry.add_usage(day.into(), format!("model-{i}"), &tokens, "2026-02-02");
        }
        entry.add_usage(day.into(), "model-0".into(), &tokens, "2026-02-02");
        entry.add_usage("2026-02-02".into(), "model-64".into(), &tokens, "2026-02-02");
        assert_eq!(entry.day_models[day].len(), MAX_MODELS_PER_DAY + 1);
        assert_eq!(entry.day_models[day]["other"].total, 3);
        assert_eq!(entry.day_models[day]["model-0"].total, 2);
        assert_eq!(entry.day_models["2026-02-02"]["model-64"].total, 1);
    }

    #[test]
    fn claude_dedup_ignores_long_ids_and_evicts_only_oldest_at_limit() {
        let mut seen = RecentClaudeIds::default();
        let long_id = "x".repeat(MAX_ID_CHARS + 1);
        assert!(!seen.is_duplicate(&long_id));
        assert!(!seen.is_duplicate(&long_id));
        assert!(seen.ids.is_empty());
        assert!(!seen.is_duplicate("first"));
        assert!(seen.is_duplicate("first"));
        for i in 1..MAX_SEEN_CLAUDE_IDS {
            assert!(!seen.is_duplicate(&i.to_string()));
        }
        assert!(!seen.is_duplicate("newest"));
        assert!(seen.is_duplicate("newest"));
        assert!(seen.is_duplicate("1"));
        assert!(!seen.is_duplicate("first"));
        assert!(seen.is_duplicate("first"));
        assert!(!seen.is_duplicate("1"));
        assert_eq!(seen.ids.len(), MAX_SEEN_CLAUDE_IDS);
        assert_eq!(seen.order.len(), MAX_SEEN_CLAUDE_IDS);
    }

    #[test]
    fn gemini_aggregates_typed_messages() {
        let path = std::env::temp_dir().join(format!("ai-tray-gemini-{}.json", std::process::id()));
        let raw = br#"{"messages":[null,{"content":"user input"},{"content":{"unused":[1,2]},
            "tokens":{"input":20,"output":3,"cached":4,"thoughts":2,"total":999}},
            {"model":"gemini-2.5-flash","timestamp":"invalid","tokens":{"output":10}}]}"#;
        fs::write(&path, raw).unwrap();
        let entry = parse_gemini_session_file(File::open(&path).unwrap()).unwrap();
        let today = Local::now().format("%Y-%m-%d").to_string();
        let models = &entry.day_models[&today];
        let pro = &models["gemini-2.5-pro"];
        assert_eq!((pro.input, pro.output, pro.cache_read, pro.total), (16, 5, 4, 25));
        assert_eq!(models["gemini-2.5-flash"].total, 10);
        assert_eq!(entry.day_events[&today], 2);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn gemini_accepts_32_mib_and_rejects_one_more_byte() {
        let path = std::env::temp_dir().join(format!("ai-tray-gemini-limit-{}.json", std::process::id()));
        let json = br#"{"messages":[]}"#;
        let limit = 32 * 1024 * 1024;
        let mut file = File::create(&path).unwrap();
        file.write_all(json).unwrap();
        io::copy(&mut io::repeat(b' ').take(limit - json.len() as u64), &mut file).unwrap();
        drop(file);
        assert!(parse_gemini_session_file(File::open(&path).unwrap()).is_some());
        File::options().append(true).open(&path).unwrap().write_all(b" ").unwrap();
        assert!(parse_gemini_session_file(File::open(&path).unwrap()).is_none());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn gemini_keeps_messages_with_mistyped_fields() {
        let raw = br#"{"messages":[false,[],{"tokens":"invalid"},
            {"model":false,"timestamp":[],"tokens":{"input":"20","output":3.5,"cached":"4.5","thoughts":{}}},
            {"model":"gemini-2.5-flash","tokens":{"input":false,"output":10,"cached":null,"thoughts":"invalid"}}]}"#;
        let session: GeminiSession = serde_json::from_slice(raw).unwrap();
        let today = Local::now().format("%Y-%m-%d").to_string();
        let models = &session.messages.day_models[&today];
        let pro = &models["gemini-2.5-pro"];
        assert_eq!((pro.input, pro.output, pro.cache_read, pro.total), (16, 3, 4, 23));
        assert_eq!(models["gemini-2.5-flash"].total, 10);
        assert_eq!(session.messages.day_events[&today], 2);
    }

    #[test]
    fn directory_walk_skips_large_files_and_junctions() {
        let base = std::env::temp_dir().join(format!("ai-tray-walk-{}", std::process::id()));
        let root = base.join("root");
        let target = base.join("target");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(root.join("normal.jsonl"), b"record\n").unwrap();
        fs::write(target.join("outside.jsonl"), b"record\n").unwrap();
        let large = root.join("large.jsonl");
        File::create(&large).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(open_scan_file(&base, &large, MAX_FILE_BYTES).is_none());

        let link = root.join("junction");
        crate::fsutil::test_support::create_junction(&link, &target);
        let found: Vec<_> = newest_scan_files(&base, &[root.clone()], MAX_WALK_FILES, MAX_FILE_BYTES, &mut ScanBudget::default(), |_| true)
            .map(|(_, path)| path).collect();
        assert_eq!(found, [root.join("normal.jsonl")]);
        fs::create_dir(target.join("nested")).unwrap();
        fs::write(target.join("nested").join("outside.jsonl"), b"record\n").unwrap();
        assert!(newest_scan_files(&base, &[link.clone(), link.join("nested")], MAX_WALK_FILES, MAX_FILE_BYTES, &mut ScanBudget::default(), |_| true)
            .next().is_none());
        fs::remove_dir(&link).unwrap();
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn opening_scan_files_rejects_reparse_points() {
        use std::os::windows::fs::symlink_file;
        use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;

        let base = std::env::temp_dir().join(format!("ai-tray-reparse-{}", std::process::id()));
        let target = base.join("target");
        fs::create_dir_all(&target).unwrap();
        let file = target.join("usage.jsonl");
        fs::write(&file, b"record\n").unwrap();
        let junction = base.join("junction");
        crate::fsutil::test_support::create_junction(&junction, &target);
        let through_junction = junction.join("usage.jsonl");
        let direct_allowed = open_scan_file(&base, &file, MAX_FILE_BYTES).is_some();
        let junction_skipped = open_scan_directory(&junction).is_none()
            && through_junction.is_file()
            && open_scan_file(&base, &through_junction, MAX_FILE_BYTES).is_none();
        let link = base.join("link.jsonl");
        let symlink_skipped = match symlink_file(&file, &link) {
            Ok(()) => {
                let skipped = link.is_file() && open_scan_file(&base, &link, MAX_FILE_BYTES).is_none();
                fs::remove_file(&link).unwrap();
                Ok(skipped)
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32) => Ok(true),
            Err(e) => Err(e),
        };
        fs::remove_dir(&junction).unwrap();
        fs::remove_dir_all(base).unwrap();
        assert!(direct_allowed);
        assert!(junction_skipped);
        assert!(symlink_skipped.unwrap());
    }

    #[test]
    fn scan_limits_return_partial_usage_and_do_not_cache_truncated_files() {
        let home = std::env::temp_dir().join(format!("ai-tray-partial-{}", std::process::id()));
        let roots = [home.join("first"), home.join("second")];
        for root in &roots {
            fs::create_dir_all(root).unwrap();
        }
        let timestamp = Local::now().to_rfc3339();
        let record = |tokens| {
            let line = serde_json::json!({
                "timestamp": timestamp,
                "payload": {"info": {"total_token_usage": {
                    "input_tokens": tokens, "total_tokens": tokens
                }}}
            });
            format!("{line}\n")
        };
        let first = roots[0].join("usage.jsonl");
        let second = roots[1].join("usage.jsonl");
        let first_record = record(7);
        let second_record = record(11);
        fs::write(&first, &first_record).unwrap();
        let mut file = File::create(&second).unwrap();
        write!(file, "{}{}", second_record, record(16)).unwrap();
        let older = SystemTime::now() - std::time::Duration::from_secs(60);
        file.set_times(fs::FileTimes::new().set_modified(older)).unwrap();
        drop(file);

        let scan = |budget: &mut ScanBudget, cache: &Mutex<ScanCache>| {
            aggregate_with_budget(&home, &roots, ScannerKind::Codex, 7, cache, budget).0
        };
        let mut entry_limited = ScanBudget { entries_left: 1, ..ScanBudget::default() };
        let entries = scan(&mut entry_limited, &Mutex::default());
        let mut byte_limited = ScanBudget {
            bytes_left: (first_record.len() + second_record.len() + 2) as u64,
            ..ScanBudget::default()
        };
        let cache = Mutex::new(ScanCache::default());
        let bytes = scan(&mut byte_limited, &cache);
        let mut expired = ScanBudget { deadline: Instant::now(), ..ScanBudget::default() };
        let timed = scan(&mut expired, &Mutex::default());

        let file = File::open(&first).unwrap();
        let mut budget = ScanBudget::default();
        let mut reader = ScanReader { file: &file, budget: &mut budget, bytes_read: 0 };
        assert_eq!(reader.read(&mut [0; 1]).unwrap(), 1);
        reader.budget.deadline = Instant::now();
        let expired_read = reader.read(&mut [0; 1]);
        drop(file);
        fs::remove_dir_all(home).unwrap();

        assert_eq!(entries.week_tokens, 7);
        assert_eq!(entry_limited.entries_left, 0);
        assert_eq!(bytes.week_tokens, 18);
        assert_eq!(byte_limited.bytes_left, 0);
        let cached = cache.into_inner().unwrap();
        assert_eq!(cached.files.len(), 1);
        assert!(cached.files.contains_key(&first.to_string_lossy().to_lowercase()));
        assert_eq!(timed.week_tokens, 0);
        assert_eq!(expired.entries_left, MAX_SCAN_ENTRIES);
        assert!(expired_read.is_err());
    }

    #[test]
    fn cache_rejects_older_and_equal_generations() {
        let mut cache = ScanCache::default();
        let key = "session".to_string();
        let entry = |generation, modified_secs| CachedFileEntry {
            generation, modified_secs, ..Default::default()
        };
        assert!(cache.merge(key.clone(), entry(2, 10)));
        assert!(!cache.merge(key.clone(), entry(1, 20)));
        assert!(!cache.merge(key.clone(), entry(2, 20)));
        assert_eq!(cache.files[&key].modified_secs, 10);
        assert!(cache.merge(key.clone(), entry(3, 10)));
        assert_eq!(cache.files[&key].generation, 3);
    }

    #[test]
    fn cache_rejects_stale_generations_after_capacity_eviction() {
        let mut cache = ScanCache::default();
        let entry = |generation, modified_secs| CachedFileEntry {
            generation, modified_secs, ..Default::default()
        };
        cache.insert("first".into(), entry(12, 0));
        cache.insert("second".into(), entry(5, 1));
        for i in 2..MAX_CACHE_FILES {
            cache.insert(i.to_string(), entry(1, i as i64));
        }
        assert!(cache.merge("newer".into(), entry(30, MAX_CACHE_FILES as i64)));
        assert!(cache.merge("newest".into(), entry(31, MAX_CACHE_FILES as i64 + 1)));
        assert!(!cache.files.contains_key("first"));
        assert!(!cache.files.contains_key("second"));
        assert!(!cache.merge("first".into(), entry(11, i64::MAX)));
        assert!(!cache.merge("first".into(), entry(12, i64::MAX)));
        assert!(cache.merge("2".into(), entry(2, 2)));
        assert!(cache.merge("first".into(), entry(13, i64::MAX)));
    }

    #[test]
    fn scan_budget_keeps_newest_matching_files_across_roots() {
        let home = std::env::temp_dir().join(format!("ai-tray-scan-budget-{}", std::process::id()));
        let first = home.join("first");
        let second = home.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let recent = first.join("recent.jsonl");
        let newest = second.join("newest.jsonl");
        for (path, seconds) in [(&first.join("old.jsonl"), 1), (&recent, 2), (&newest, 3), (&second.join("ignored.txt"), 4)] {
            let mtime = UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            File::create(path).unwrap().set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
        }
        let (_, paths): (Vec<_>, Vec<_>) = newest_scan_files(&home, &[first, second], 2, MAX_FILE_BYTES, &mut ScanBudget::default(), |path| {
            path.extension().is_some_and(|ext| ext == "jsonl")
        }).unzip();
        assert_eq!(paths, [newest, recent]);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn directory_walk_only_descends_eight_levels() {
        let root = std::env::temp_dir().join(format!("ai-tray-depth-{}", std::process::id()));
        let mut dir = root.clone();
        for depth in 0..=MAX_WALK_DEPTH + 1 {
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join(format!("{depth}.jsonl")), b"").unwrap();
            dir.push("child");
        }
        let found: Vec<_> = newest_scan_files(root.parent().unwrap(), &[root.clone()], MAX_WALK_FILES, MAX_FILE_BYTES, &mut ScanBudget::default(), |_| true)
            .map(|(_, path)| path.file_name().unwrap().to_owned()).collect();
        assert_eq!(found.len(), MAX_WALK_DEPTH + 1);
        assert!(found.contains(&"8.jsonl".into()));
        assert!(!found.contains(&"9.jsonl".into()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cache_evicts_by_mtime_and_refuses_oversize_json() {
        let mut cache = ScanCache::default();
        for i in 0..MAX_CACHE_FILES {
            cache.insert(i.to_string(), CachedFileEntry {
                modified_secs: i as i64,
                ..Default::default()
            });
        }
        cache.insert("older".into(), CachedFileEntry { modified_secs: -1, ..Default::default() });
        assert!(!cache.files.contains_key("older"));
        cache.insert("newer".into(), CachedFileEntry {
            modified_secs: MAX_CACHE_FILES as i64,
            ..Default::default()
        });
        assert_eq!(cache.files.len(), MAX_CACHE_FILES);
        assert!(!cache.files.contains_key("0"));
        assert!(cache.files.contains_key("newer"));

        let mut json = CacheJson::default();
        json.write_all(&vec![0; MAX_CACHE_BYTES]).unwrap();
        assert!(json.write_all(b"x").is_err());
        assert_eq!(json.0.len(), MAX_CACHE_BYTES);
    }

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
        let (usage, _) = parse_codex_file(File::open(&path).unwrap());
        fs::remove_file(path).unwrap();
        assert_eq!(entry_day_tokens(&usage, "2026-02-01"), 120);
        assert_eq!(usage.day_events["2026-02-01"], 1);
        assert_eq!(entry_day_tokens(&usage, "2026-02-02"), 35);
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
        let (usage, _) = parse_claude_file(File::open(&path).unwrap());
        fs::remove_file(path).unwrap();
        let day: u64 = usage
            .day_models
            .values()
            .flat_map(|m| m.values())
            .map(|t| t.total)
            .sum();
        let count: u64 = usage.day_events.values().map(|&c| c as u64).sum();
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
        let (usage, _) = parse_codex_file(File::open(&path).unwrap());
        fs::remove_file(path).unwrap();
        let first = usage
            .day_models
            .values()
            .next()
            .and_then(|m| m.values().next())
            .map(|t| t.total);
        assert_eq!(first, Some(u64::MAX));
    }

    #[test]
    fn claude_1h_vs_5m_cache_write_split() {
        let path = std::env::temp_dir().join(format!(
            "ai-tray-claude-cache-split-{}.jsonl",
            std::process::id()
        ));
        // Event 1: 1M 1h cache write + 1M 5m cache write on claude-opus-5-5 ($4 in -> $8 1h, $5 5m)
        let split_line = r#"{"message":{"id":"msg_1","role":"assistant","model":"claude-opus-5-5","usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":2000000,"cache_read_input_tokens":0,"cache_creation":{"ephemeral_1h_input_tokens":1000000,"ephemeral_5m_input_tokens":1000000}}},"requestId":"req_1","type":"assistant","timestamp":"2026-02-01T12:00:00Z"}"#;
        // Event 2: legacy format without cache_creation breakdown -> 1M billed at 5m tier ($5)
        let legacy_line = r#"{"message":{"id":"msg_2","role":"assistant","model":"claude-opus-5-5","usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":1000000,"cache_read_input_tokens":0}},"requestId":"req_2","type":"assistant","timestamp":"2026-02-01T13:00:00Z"}"#;
        fs::write(&path, format!("{split_line}\n{legacy_line}\n")).unwrap();
        let (usage, _) = parse_claude_file(File::open(&path).unwrap());
        fs::remove_file(path).unwrap();

        let toks = usage
            .day_models
            .values()
            .next()
            .and_then(|m| m.get("claude-opus-5-5"))
            .expect("claude-opus-5-5 tokens should be present");
        assert_eq!(toks.cache_write_1h, 1_000_000);
        assert_eq!(toks.cache_write_5m, 2_000_000);

        let price = pricing::ModelPrice {
            input: 4.0,
            output: 20.0,
            cache_read: 0.20,
            cache_write_5m: 5.0,
            cache_write_1h: 8.0,
        };
        // 1M * $8 (1h) + 2M * $5 (5m) = $18.00
        let cost = toks.cost_usd(&price);
        assert!((cost - 18.0).abs() < 1e-6, "expected $18.00, got ${cost}");
    }

    #[test]
    fn claude_cache_split_always_prices_exactly_the_reported_total() {
        for (five_minutes, one_hour, total, expected) in [
            (80, 60, 100, (40, 60)),
            (20, 30, 100, (70, 30)),
            (30, 120, 100, (0, 100)),
            (150, 0, 100, (100, 0)),
            (u64::MAX, u64::MAX, 0, (0, 0)),
        ] {
            let usage = format!(
                r#"{{"cache_creation":{{"ephemeral_5m_input_tokens":{five_minutes},"ephemeral_1h_input_tokens":{one_hour}}}}}"#
            );
            assert_eq!(split_claude_cache_creation(&usage, total), expected);
        }
    }

    #[test]
    fn keeps_separate_token_buckets_for_dated_models() {
        let path = std::env::temp_dir().join(format!(
            "ai-tray-codex-dated-{}.jsonl",
            std::process::id()
        ));
        let lines: Vec<_> = [("OPENAI/GPT-4O-2024-05-13", 10), ("gpt-4o-2024-08-06", 30)]
            .into_iter()
            .map(|(model, input)| serde_json::json!({
                "model": model,
                "timestamp": "2026-02-01T12:00:00Z",
                "payload": {"type": "token_count", "info": {"total_token_usage": {
                    "input_tokens": input, "total_tokens": input
                }}}
            }).to_string())
            .collect();
        fs::write(&path, lines.join("\n")).unwrap();
        let (usage, _) = parse_codex_file(File::open(&path).unwrap());
        fs::remove_file(path).unwrap();
        let models = usage.day_models.values().next().unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models["gpt-4o-2024-05-13"].input, 10);
        assert_eq!(models["gpt-4o-2024-08-06"].input, 20);
    }
}
