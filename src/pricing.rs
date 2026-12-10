use crate::gfx::to_wide;
use crate::models::settings_dir;
use chrono::Utc;
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, WINHTTP_OPTION_RECEIVE_TIMEOUT,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

const LITELLM_HOST: &str = "raw.githubusercontent.com";
const LITELLM_PATH: &str = "/BerriAI/litellm/main/model_prices_and_context_window.json";
const REFRESH_INTERVAL_SECS: i64 = 24 * 3600;
const FAILURE_BACKOFF: Duration = Duration::from_secs(3600);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// LiteLLM's full model_prices_and_context_window.json is currently ~5.3 MiB and growing;
/// streaming directly into serde keeps peak RAM tiny while capping runaway downloads.
const MAX_DOWNLOAD_BYTES: usize = 12 * 1024 * 1024;
const HTTP_TIMEOUT_MS: i32 = 15_000;

#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(
        lp_existing_file_name: *const u16,
        lp_new_file_name: *const u16,
        dw_flags: u32,
    ) -> i32;
}

/// Model token prices in USD per 1M tokens.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write_5m: f64,
    pub cache_write_1h: f64,
}

/// Upper bound for any accepted price, in USD per 1M tokens. Anything above it (or non-finite)
/// from the remote list or the disk cache is treated as corrupt and ignored.
const MAX_PRICE_PER_M: f64 = 1_000.0;
/// Caps on the filtered catalogue so a hostile or bloated list cannot grow memory or the cache.
const MAX_ENTRIES: usize = 5_000;
const MAX_MODEL_ID_LEN: usize = 128;

impl ModelPrice {
    fn is_sane(&self) -> bool {
        [self.input, self.output, self.cache_read, self.cache_write_5m, self.cache_write_1h]
            .iter()
            .all(|v| v.is_finite() && (0.0..=MAX_PRICE_PER_M).contains(v))
    }

    const fn claude(input: f64, output: f64, cache_read: f64) -> Self {
        Self {
            input,
            output,
            cache_read,
            cache_write_5m: input * 1.25,
            cache_write_1h: input * 2.0,
        }
    }

    const fn simple(input: f64, output: f64, cache_read: f64) -> Self {
        Self {
            input,
            output,
            cache_read,
            cache_write_5m: 0.0,
            cache_write_1h: 0.0,
        }
    }

    fn cost_rank(&self) -> f64 {
        self.output + self.input
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PricingCache {
    #[serde(default)]
    fetched_at: i64,
    #[serde(default)]
    models: PriceMap,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct CachedPrice {
    #[serde(flatten)]
    price: ModelPrice,
    // Older caches did not record the provider. Keep their prices as unverified fallbacks.
    #[serde(default)]
    first_party: bool,
}

type PriceMap = HashMap<String, CachedPrice>;

static STORE: OnceLock<RwLock<PricingCache>> = OnceLock::new();
static REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_ATTEMPT: Mutex<Option<Instant>> = Mutex::new(None);

fn cache_path() -> PathBuf {
    settings_dir().join("pricing_cache_v1.json")
}

fn load_cache_from_path(path: &Path) -> PricingCache {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<PricingCache>(s.trim_start_matches('\u{feff}')).ok())
        .map(|mut cache| {
            cache
                .models
                .retain(|id, price| id.len() <= MAX_MODEL_ID_LEN && price.price.is_sane());
            if cache.models.len() > MAX_ENTRIES {
                cache.models.clear();
            }
            cache
        })
        .unwrap_or_default()
}

fn store() -> &'static RwLock<PricingCache> {
    STORE.get_or_init(|| RwLock::new(load_cache_from_path(&cache_path())))
}

fn atomic_write_file(path: &Path, content: &str) -> bool {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pricing_cache_v1.json");
    let tmp = path.with_file_name(format!("{}.{}.tmp", fname, std::process::id()));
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

/// Key for a token bucket, including any date or version suffix.
pub fn model_bucket_key(raw: &str) -> String {
    let mut s = raw.trim().to_lowercase();
    if let Some((_, rest)) = s.rsplit_once('/') {
        s = rest.to_string();
    }
    for reg in ["us.", "eu.", "apac.", "global.", "au.", "jp."] {
        if let Some(rest) = s.strip_prefix(reg) {
            s = rest.to_string();
            break;
        }
    }
    for prov in ["anthropic.", "openai.", "google."] {
        if let Some(rest) = s.strip_prefix(prov) {
            s = rest.to_string();
            break;
        }
    }
    s
}

fn normalize_full_model_id(raw: &str) -> String {
    let mut s = model_bucket_key(raw);
    if let Some((pos, date)) = s.split_once('@').map(|(h, d)| (h.len(), d)) {
        if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) {
            s.replace_range(pos..pos + 1, "-");
        } else {
            s.truncate(pos);
        }
    }
    if let Some((head, _)) = s.split_once(':') {
        s = head.to_string();
        // Strip trailing Bedrock version suffix like "-v1", "-v2".
        if let Some(pos) = s.rfind("-v") {
            let digits = &s[pos + 2..];
            if pos > 0 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                s.truncate(pos);
            }
        }
    }

    // Normalize version dots inside Claude IDs (e.g. "claude-opus-4.5" -> "claude-opus-4-5").
    if s.starts_with("claude-") && s.contains('.') {
        let bytes = s.as_bytes();
        let mut out = String::with_capacity(s.len());
        for (idx, ch) in s.char_indices() {
            if ch == '.'
                && idx > 0
                && idx + 1 < bytes.len()
                && bytes[idx - 1].is_ascii_digit()
                && bytes[idx + 1].is_ascii_digit()
            {
                out.push('-');
            } else {
                out.push(ch);
            }
        }
        s = out;
    }

    s
}

fn strip_date_suffix(s: &str) -> &str {
    // Strip trailing "-YYYY-MM-DD" (11 ASCII bytes)
    if let Some(tail) = s
        .len()
        .checked_sub(11)
        .filter(|&i| i > 0)
        .and_then(|i| s.get(i..))
    {
        let b = tail.as_bytes();
        if b[0] == b'-'
            && b[5] == b'-'
            && b[8] == b'-'
            && b[1..5].iter().all(|c| c.is_ascii_digit())
            && b[6..8].iter().all(|c| c.is_ascii_digit())
            && b[9..11].iter().all(|c| c.is_ascii_digit())
        {
            return &s[..s.len() - 11];
        }
    }
    // Strip trailing "-YYYYMMDD" (9 ASCII bytes)
    if let Some(tail) = s
        .len()
        .checked_sub(9)
        .filter(|&i| i > 0)
        .and_then(|i| s.get(i..))
    {
        let b = tail.as_bytes();
        if b[0] == b'-' && b[1..].iter().all(|c| c.is_ascii_digit()) {
            return &s[..s.len() - 9];
        }
    }
    s
}

fn is_relevant_model(norm: &str) -> bool {
    norm.starts_with("claude-")
        || norm.starts_with("gpt-")
        || norm.starts_with("codex")
        || norm.starts_with("gemini-")
        || norm == "o1"
        || norm.starts_with("o1-")
        || norm == "o3"
        || norm.starts_with("o3-")
        || norm == "o4"
        || norm.starts_with("o4-")
}

/// Built-in fallback price table for Claude models (USD per 1M tokens).
const BUILTIN_CLAUDE: &[(&str, ModelPrice)] = &[
    // Opus 5.5
    ("claude-opus-5-5", ModelPrice::claude(4.0, 20.0, 0.20)),
    // Opus 4.5..5
    ("claude-opus-5", ModelPrice::claude(5.0, 25.0, 0.50)),
    ("claude-opus-4-8", ModelPrice::claude(5.0, 25.0, 0.50)),
    ("claude-opus-4-7", ModelPrice::claude(5.0, 25.0, 0.50)),
    ("claude-opus-4-6", ModelPrice::claude(5.0, 25.0, 0.50)),
    ("claude-opus-4-5", ModelPrice::claude(5.0, 25.0, 0.50)),
    // Legacy Opus (3, 4.0, 4.1)
    ("claude-opus-4-1", ModelPrice::claude(15.0, 75.0, 1.50)),
    ("claude-opus-4-0", ModelPrice::claude(15.0, 75.0, 1.50)),
    ("claude-opus-4", ModelPrice::claude(15.0, 75.0, 1.50)),
    ("claude-opus-3", ModelPrice::claude(15.0, 75.0, 1.50)),
    ("claude-3-opus", ModelPrice::claude(15.0, 75.0, 1.50)),
    // Sonnet
    ("claude-sonnet-5-5", ModelPrice::claude(2.0, 10.0, 0.10)),
    ("claude-sonnet-5", ModelPrice::claude(2.0, 10.0, 0.20)),
    ("claude-sonnet-4-6", ModelPrice::claude(3.0, 15.0, 0.30)),
    ("claude-sonnet-4-5", ModelPrice::claude(3.0, 15.0, 0.30)),
    ("claude-sonnet-4-0", ModelPrice::claude(3.0, 15.0, 0.30)),
    ("claude-sonnet-4", ModelPrice::claude(3.0, 15.0, 0.30)),
    ("claude-3-7-sonnet", ModelPrice::claude(3.0, 15.0, 0.30)),
    ("claude-3-5-sonnet", ModelPrice::claude(3.0, 15.0, 0.30)),
    ("claude-3-sonnet", ModelPrice::claude(3.0, 15.0, 0.30)),
    // Haiku
    ("claude-haiku-5-5", ModelPrice::claude(0.10, 0.50, 0.01)),
    ("claude-haiku-4-5", ModelPrice::claude(1.0, 5.0, 0.10)),
    ("claude-3-5-haiku", ModelPrice::claude(0.80, 4.0, 0.08)),
    ("claude-3-haiku", ModelPrice::claude(0.25, 1.25, 0.03)),
    // Fable / Mythos
    ("claude-fable-5-2", ModelPrice::claude(8.0, 40.0, 0.20)),
    ("claude-mythos-5-2", ModelPrice::claude(8.0, 40.0, 0.20)),
    ("claude-fable-5-1", ModelPrice::claude(10.0, 50.0, 1.00)),
    ("claude-fable-5", ModelPrice::claude(10.0, 50.0, 1.00)),
    ("claude-mythos-5-1", ModelPrice::claude(10.0, 50.0, 1.00)),
    ("claude-mythos-5", ModelPrice::claude(10.0, 50.0, 1.00)),
];

fn builtin_claude_exact(norm: &str) -> Option<ModelPrice> {
    BUILTIN_CLAUDE
        .iter()
        .find(|(k, _)| *k == norm)
        .map(|(_, p)| *p)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProviderKind {
    Claude,
    OpenAi,
    Gemini,
    Unknown,
}

fn detect_provider(norm: &str) -> ProviderKind {
    if norm.starts_with("claude-")
        || norm.contains("opus")
        || norm.contains("sonnet")
        || norm.contains("haiku")
        || norm.contains("fable")
        || norm.contains("mythos")
    {
        ProviderKind::Claude
    } else if norm.starts_with("gpt-")
        || norm.starts_with("codex")
        || norm == "o1"
        || norm.starts_with("o1-")
        || norm == "o3"
        || norm.starts_with("o3-")
        || norm == "o4"
        || norm.starts_with("o4-")
    {
        ProviderKind::OpenAi
    } else if norm.starts_with("gemini-") {
        ProviderKind::Gemini
    } else {
        ProviderKind::Unknown
    }
}

fn claude_family(norm: &str) -> Option<&str> {
    for known in ["opus", "sonnet", "haiku", "fable", "mythos"] {
        if norm.contains(known) {
            return Some(known);
        }
    }
    // Extract custom future family token after "claude-" (e.g. "claude-nova-6" -> "nova").
    if let Some(rest) = norm.strip_prefix("claude-") {
        for part in rest.split('-') {
            if !part.is_empty() && !part.bytes().all(|b| b.is_ascii_digit()) {
                return Some(part);
            }
        }
    }
    None
}

fn openai_family(norm: &str) -> &'static str {
    if norm.contains("codex") {
        if norm.contains("mini") {
            "codex-mini"
        } else {
            "codex"
        }
    } else if norm == "o1"
        || norm.starts_with("o1-")
        || norm == "o3"
        || norm.starts_with("o3-")
        || norm == "o4"
        || norm.starts_with("o4-")
    {
        if norm.contains("pro") {
            "o-pro"
        } else if norm.contains("mini") {
            "o-mini"
        } else {
            "o-series"
        }
    } else if norm.contains("pro") {
        "gpt-pro"
    } else if norm.contains("nano") {
        "gpt-nano"
    } else if norm.contains("mini") {
        "gpt-mini"
    } else if norm.starts_with("gpt-") {
        "gpt"
    } else {
        "openai-unknown"
    }
}

fn gemini_family(norm: &str) -> &'static str {
    if norm.contains("flash-lite") {
        "gemini-flash-lite"
    } else if norm.contains("flash") {
        "gemini-flash"
    } else if norm.contains("pro") {
        "gemini-pro"
    } else {
        "gemini-unknown"
    }
}

/// Skip specialized audio/image/tts/search/robotics variants during generic family fallback
/// unless the queried model itself contains that keyword.
fn is_specialized_variant(candidate: &str, query: &str) -> bool {
    const TAGS: &[&str] = &[
        "audio",
        "tts",
        "image",
        "video",
        "realtime",
        "transcribe",
        "search",
        "robotics",
        "computer-use",
        "deep-research",
        "cyber",
        "think",
    ];
    TAGS.iter()
        .any(|tag| candidate.contains(tag) && !query.contains(tag))
}

/// Extracts up to 3 numeric version components (major, minor, patch) for comparing model versions.
fn parse_version(norm: &str) -> (u32, u32, u32) {
    let mut nums = [0u32; 3];
    let mut count = 0usize;
    for token in norm.split(['-', '.']) {
        if count >= 3 {
            break;
        }
        // Handle "o1", "o3", "o4"
        let digits = if token.len() >= 2
            && token.starts_with('o')
            && token[1..].bytes().all(|b| b.is_ascii_digit())
        {
            &token[1..]
        } else if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
            token
        } else {
            continue;
        };
        if let Ok(v) = digits.parse::<u32>() {
            if v < 1000 {
                nums[count] = v;
                count += 1;
            }
        }
    }
    (nums[0], nums[1], nums[2])
}

fn candidate_preference(name: &str) -> ((u32, u32, u32), u8, usize) {
    let ver = parse_version(name);
    let non_preview = if name.contains("preview") || name.contains("exp") || name.contains("latest")
    {
        0
    } else {
        1
    };
    // Prefer higher version, then non-preview, then shorter canonical name.
    (ver, non_preview, usize::MAX - name.len())
}

fn variant(name: &str) -> Option<&str> {
    let (_, suffix) = strip_date_suffix(name).split_once('-')?;
    suffix
        .rsplit('-')
        .find(|part| !matches!(*part, "preview" | "exp" | "latest"))
        .filter(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphabetic()))
}

fn last_resort_openai(norm: &str) -> ModelPrice {
    if norm.contains("mini") || norm.contains("nano") {
        ModelPrice::simple(0.25, 2.0, 0.025)
    } else if norm.contains("o3") || norm.contains("4.1") {
        ModelPrice::simple(2.0, 8.0, 0.50)
    } else {
        ModelPrice::simple(1.25, 10.0, 0.125)
    }
}

fn last_resort_gemini(norm: &str) -> ModelPrice {
    if norm.contains("flash") {
        ModelPrice::simple(0.30, 2.50, 0.075)
    } else {
        ModelPrice::simple(1.25, 10.0, 0.3125)
    }
}

fn lookup_in_map(cache: &PriceMap, model: &str) -> (ModelPrice, bool) {
    let full = normalize_full_model_id(model);
    let norm = strip_date_suffix(&full);
    let remote_exact = |first_party| {
        [full.as_str(), norm]
            .into_iter()
            .filter_map(|id| cache.get(id))
            .find(|entry| entry.first_party == first_party)
            .map(|entry| entry.price)
    };

    if let Some(price) = remote_exact(true) {
        return (price, true);
    }
    if let Some(price) = builtin_claude_exact(norm) {
        return (price, true);
    }
    if let Some(price) = remote_exact(false) {
        return (price, false);
    }

    let provider = detect_provider(norm);
    let query_variant = variant(norm);
    let candidates = || {
        cache.iter().filter(|(k, _)| {
            strip_date_suffix(k) == k.as_str()
                && detect_provider(k) == provider
                && !is_specialized_variant(k, norm)
        })
    };
    match provider {
        ProviderKind::Claude => {
            let mut all_claude: HashMap<&str, ModelPrice> = HashMap::new();
            for &(k, p) in BUILTIN_CLAUDE {
                all_claude.insert(k, p);
            }
            for (k, entry) in candidates() {
                if entry.first_party {
                    all_claude.insert(k, entry.price);
                } else {
                    all_claude.entry(k).or_insert(entry.price);
                }
            }

            // Try matching the same Claude family and picking its newest version.
            if let Some(target_fam) = claude_family(norm) {
                let best = all_claude
                    .iter()
                    .filter(|(k, _)| {
                        claude_family(k) == Some(target_fam) && !is_specialized_variant(k, norm)
                    })
                    .max_by_key(|(k, _)| candidate_preference(k))
                    .map(|(_, &p)| p);
                if let Some(price) = best {
                    return (price, false);
                }
            }

            // Unknown Claude family: never map to Sonnet/Haiku — pick the most expensive known
            // tier across the newest version of each Claude family.
            let mut newest_by_fam: HashMap<&str, (((u32, u32, u32), u8, usize), ModelPrice)> =
                HashMap::new();
            for (k, &p) in &all_claude {
                if is_specialized_variant(k, norm) {
                    continue;
                }
                if let Some(fam) = claude_family(k) {
                    let pref = candidate_preference(k);
                    let replace = newest_by_fam
                        .get(fam)
                        .map_or(true, |(cur_pref, _)| pref > *cur_pref);
                    if replace {
                        newest_by_fam.insert(fam, (pref, p));
                    }
                }
            }
            let priciest = newest_by_fam
                .values()
                .map(|(_, p)| *p)
                .max_by(|a, b| a.cost_rank().total_cmp(&b.cost_rank()))
                .unwrap_or(ModelPrice::claude(8.0, 40.0, 0.20));
            (priciest, false)
        }
        ProviderKind::OpenAi => {
            let target_fam = openai_family(norm);
            if target_fam != "openai-unknown" {
                let best = candidates()
                    .filter(|(k, _)| {
                        openai_family(k) == target_fam
                            && (query_variant.is_none()
                                || variant(k).is_none()
                                || variant(k) == query_variant)
                    })
                    .max_by_key(|(k, _)| (variant(k) == query_variant, candidate_preference(k)))
                    .map(|(_, entry)| entry.price);
                if let Some(price) = best {
                    return (price, false);
                }
            }
            if query_variant.is_some() {
                return (last_resort_openai(norm), false);
            }
            // Unknown OpenAI family: pick most expensive known OpenAI tier in cache if available.
            let mut newest_by_fam: HashMap<&str, (((u32, u32, u32), u8, usize), ModelPrice)> =
                HashMap::new();
            for (k, entry) in candidates() {
                let fam = openai_family(k);
                let pref = candidate_preference(k);
                let replace = newest_by_fam
                    .get(fam)
                    .map_or(true, |(cur_pref, _)| pref > *cur_pref);
                if replace {
                    newest_by_fam.insert(fam, (pref, entry.price));
                }
            }
            if let Some(priciest) = newest_by_fam
                .values()
                .map(|(_, p)| *p)
                .max_by(|a, b| a.cost_rank().total_cmp(&b.cost_rank()))
            {
                return (priciest, false);
            }
            (last_resort_openai(norm), false)
        }
        ProviderKind::Gemini => {
            if query_variant.is_some() {
                let best = candidates()
                    .filter(|(k, _)| variant(k) == query_variant)
                    .max_by_key(|(k, _)| {
                        (
                            gemini_family(k) == gemini_family(norm),
                            candidate_preference(k),
                        )
                    });
                if let Some((_, entry)) = best {
                    return (entry.price, false);
                }
            }
            let target_fam = gemini_family(norm);
            if target_fam != "gemini-unknown" {
                let best = candidates()
                    .filter(|(k, _)| {
                        gemini_family(k) == target_fam
                            && (query_variant.is_none() || variant(k).is_none())
                    })
                    .max_by_key(|(k, _)| candidate_preference(k))
                    .map(|(_, entry)| entry.price);
                if let Some(price) = best {
                    return (price, false);
                }
            }
            let priciest = candidates()
                .filter(|(k, _)| query_variant.is_none() || variant(k).is_none())
                .map(|(_, entry)| entry.price)
                .max_by(|a, b| a.cost_rank().total_cmp(&b.cost_rank()));
            if let Some(price) = priciest {
                return (price, false);
            }
            (last_resort_gemini(norm), false)
        }
        ProviderKind::Unknown => {
            // Last resort for an unrecognizable model ID: use the most expensive built-in tier.
            let priciest = BUILTIN_CLAUDE
                .iter()
                .map(|(_, p)| *p)
                .filter(|p| p.input <= 10.0)
                .max_by(|a, b| a.cost_rank().total_cmp(&b.cost_rank()))
                .unwrap_or(ModelPrice::claude(8.0, 40.0, 0.20));
            (priciest, false)
        }
    }
}

/// Looks up the price per 1M tokens for `model`, returning `(price, is_exact)`.
pub fn lookup(model: &str) -> (ModelPrice, bool) {
    let guard = store().read().unwrap_or_else(|e| e.into_inner());
    lookup_in_map(&guard.models, model)
}

#[derive(Deserialize, Default)]
struct LiteLlmEntry {
    #[serde(default)]
    input_cost_per_token: Option<f64>,
    #[serde(default)]
    output_cost_per_token: Option<f64>,
    #[serde(default)]
    cache_read_input_token_cost: Option<f64>,
    #[serde(default)]
    cache_creation_input_token_cost: Option<f64>,
    #[serde(default)]
    cache_creation_input_token_cost_above_1hr: Option<f64>,
    #[serde(default)]
    litellm_provider: Option<String>,
    #[serde(default)]
    mode: Option<String>,
}

fn provider_priority(raw_key: &str, prov: Option<&str>) -> u8 {
    let rl = raw_key.to_lowercase();
    let p = prov.unwrap_or_default().to_lowercase();
    let bare = rl.rsplit('/').next().unwrap_or_default();
    let is_regional = ["us.", "eu.", "apac.", "global.", "au.", "jp."]
        .iter()
        .any(|tag| bare.starts_with(tag));
    if matches!(p.as_str(), "anthropic" | "openai" | "gemini") && !is_regional {
        if is_relevant_model(bare) && !rl.contains('/') {
            return 4;
        }
        if rl
            .split_once('/')
            .is_some_and(|(prefix, model)| prefix == p && is_relevant_model(model))
        {
            return 3;
        }
    }
    if (p.starts_with("vertex_ai") || p == "bedrock" || p == "bedrock_converse") && !is_regional {
        return 2;
    }
    if p.starts_with("azure") {
        return 1;
    }
    0
}

fn entry_to_price(norm: &str, e: &LiteLlmEntry) -> Option<ModelPrice> {
    if let Some(mode) = e.mode.as_deref() {
        if !matches!(mode, "chat" | "responses" | "completion") {
            return None;
        }
    }
    let inp_raw = e.input_cost_per_token?;
    let out_raw = e.output_cost_per_token?;
    if !inp_raw.is_finite() || !out_raw.is_finite() || inp_raw < 0.0 || out_raw < 0.0 {
        return None;
    }
    if inp_raw == 0.0 && out_raw == 0.0 {
        return None;
    }

    let input = inp_raw * 1_000_000.0;
    let output = out_raw * 1_000_000.0;
    let is_claude = norm.starts_with("claude-");

    let cache_read = e
        .cache_read_input_token_cost
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v * 1_000_000.0)
        .unwrap_or_else(|| if is_claude { input * 0.1 } else { input });

    let cache_write_5m = e
        .cache_creation_input_token_cost
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v * 1_000_000.0)
        .unwrap_or_else(|| if is_claude { input * 1.25 } else { 0.0 });

    let cache_write_1h = e
        .cache_creation_input_token_cost_above_1hr
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v * 1_000_000.0)
        .unwrap_or_else(|| if is_claude { input * 2.0 } else { 0.0 });

    let price = ModelPrice {
        input,
        output,
        cache_read,
        cache_write_5m,
        cache_write_1h,
    };
    price.is_sane().then_some(price)
}

struct FilteredPriceMap(PriceMap);

impl<'de> Deserialize<'de> for FilteredPriceMap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MapVisitor;

        impl<'de> Visitor<'de> for MapVisitor {
            type Value = FilteredPriceMap;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a LiteLLM model price map")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                // Track (provider_rank, is_undated, date_tag, has_no_slash) so direct 1st-party
                // list prices always beat regional/reseller markups.
                let mut best: HashMap<String, ((u8, u8, String, u8), ModelPrice)> = HashMap::new();

                while let Some(raw_key) = access.next_key::<String>()? {
                    if raw_key.len() > MAX_MODEL_ID_LEN || best.len() >= MAX_ENTRIES {
                        let _ = access.next_value::<IgnoredAny>()?;
                        continue;
                    }
                    let full = normalize_full_model_id(&raw_key);
                    let norm = strip_date_suffix(&full);
                    if !is_relevant_model(norm) {
                        let _ = access.next_value::<IgnoredAny>()?;
                        continue;
                    }
                    let entry = access.next_value::<LiteLlmEntry>()?;
                    let Some(price) = entry_to_price(norm, &entry) else {
                        continue;
                    };
                    let prov_rank = provider_priority(&raw_key, entry.litellm_provider.as_deref());
                    let is_undated = u8::from(full == norm);
                    let date_tag: String = full[norm.len()..]
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect();
                    let no_slash = if raw_key.contains('/') { 0 } else { 1 };
                    let score = (prov_rank, is_undated, date_tag, no_slash);

                    for key in std::iter::once(norm).chain((full != norm).then_some(full.as_str()))
                    {
                        let replace = best
                            .get(key)
                            .is_none_or(|(cur_score, _)| score > *cur_score);
                        if replace {
                            best.insert(key.to_owned(), (score.clone(), price));
                        }
                    }
                }

                let models = best
                    .into_iter()
                    .map(|(k, (score, price))| {
                        (
                            k,
                            CachedPrice {
                                price,
                                first_party: score.0 >= 3,
                            },
                        )
                    })
                    .collect();
                Ok(FilteredPriceMap(models))
            }
        }

        deserializer.deserialize_map(MapVisitor)
    }
}

struct LimitedReader<R> {
    inner: R,
    read_bytes: usize,
    limit: usize,
}

impl<R> LimitedReader<R> {
    fn new(inner: R, limit: usize) -> Self {
        Self {
            inner,
            read_bytes: 0,
            limit,
        }
    }
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read_bytes = self.read_bytes.saturating_add(n);
        if self.read_bytes > self.limit {
            return Err(io::Error::other("response exceeds size limit"));
        }
        Ok(n)
    }
}

fn parse_litellm_reader<R: Read>(
    reader: R,
    max_bytes: usize,
    expected_len: Option<u64>,
) -> Result<PriceMap, String> {
    if expected_len.is_some_and(|n| n > max_bytes as u64) {
        return Err("response exceeds size limit".to_string());
    }
    let mut limited = LimitedReader::new(reader, max_bytes);
    let parsed: FilteredPriceMap = {
        let buf_reader = BufReader::with_capacity(16 * 1024, &mut limited);
        let mut de = serde_json::Deserializer::from_reader(buf_reader);
        let map = FilteredPriceMap::deserialize(&mut de).map_err(|e| e.to_string())?;
        // Ensure no trailing garbage after the root JSON object.
        de.end().map_err(|e: serde_json::Error| e.to_string())?;
        map
    };
    if expected_len.is_some_and(|n| n != limited.read_bytes as u64) {
        return Err("incomplete response".to_string());
    }
    if parsed.0.is_empty() {
        return Err("no relevant models found".to_string());
    }
    Ok(parsed.0)
}

/// Streaming WinHTTP response reader (uses winhttp.dll directly so we never allocate a multi-MB
/// String buffer and stay well within the app's ~5-6 MB private RAM budget).
struct WinHttpStream {
    h_session: *mut std::ffi::c_void,
    h_connect: *mut std::ffi::c_void,
    h_request: *mut std::ffi::c_void,
    expected_len: Option<u64>,
    deadline: Instant,
}

impl Drop for WinHttpStream {
    fn drop(&mut self) {
        unsafe {
            if !self.h_request.is_null() {
                WinHttpCloseHandle(self.h_request);
            }
            if !self.h_connect.is_null() {
                WinHttpCloseHandle(self.h_connect);
            }
            if !self.h_session.is_null() {
                WinHttpCloseHandle(self.h_session);
            }
        }
    }
}

impl WinHttpStream {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pricing download deadline exceeded",
                )
            })
    }

    fn set_timeout(&self, option: u32, cap_ms: u32) -> io::Result<()> {
        let timeout_ms = self.remaining()?.as_millis().clamp(1, cap_ms as u128) as u32;
        let configured = unsafe {
            WinHttpSetOption(
                self.h_request,
                option,
                (&timeout_ms as *const u32).cast(),
                std::mem::size_of_val(&timeout_ms) as u32,
            )
        };
        if configured == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Read for WinHttpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.set_timeout(WINHTTP_OPTION_RECEIVE_TIMEOUT, HTTP_TIMEOUT_MS as u32)?;
        // Read only buffered bytes so a trickle cannot keep a single read filling the buffer.
        let mut available = 0;
        if unsafe { WinHttpQueryDataAvailable(self.h_request, &mut available) } == 0 {
            return Err(io::Error::last_os_error());
        }
        self.remaining()?;
        let mut count: u32 = 0;
        let to_read = buf.len().min(available as usize) as u32;
        if to_read == 0 {
            return Ok(0);
        }
        let ok = unsafe {
            WinHttpReadData(self.h_request, buf.as_mut_ptr().cast(), to_read, &mut count)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        self.remaining()?;
        Ok(count as usize)
    }
}

fn open_litellm_stream() -> Result<WinHttpStream, String> {
    let deadline = Instant::now() + DOWNLOAD_TIMEOUT;
    unsafe {
        let ua = to_wide("AIUsageTray/2.0");
        let h_session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if h_session.is_null() {
            return Err("WinHttpOpen failed".to_string());
        }
        WinHttpSetTimeouts(
            h_session,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
        );

        let w_host = to_wide(LITELLM_HOST);
        let h_connect = WinHttpConnect(h_session, w_host.as_ptr(), 443, 0);
        if h_connect.is_null() {
            WinHttpCloseHandle(h_session);
            return Err("WinHttpConnect failed".to_string());
        }

        let w_method = to_wide("GET");
        let w_path = to_wide(LITELLM_PATH);
        let h_request = WinHttpOpenRequest(
            h_connect,
            w_method.as_ptr(),
            w_path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            WINHTTP_FLAG_SECURE,
        );
        if h_request.is_null() {
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err("WinHttpOpenRequest failed".to_string());
        }
        // Never follow redirects: prices are only accepted from the fixed GitHub raw host.
        let never_redirect: u32 = 0; // WINHTTP_OPTION_REDIRECT_POLICY_NEVER
        WinHttpSetOption(
            h_request,
            88, // WINHTTP_OPTION_REDIRECT_POLICY
            (&never_redirect as *const u32).cast(),
            std::mem::size_of_val(&never_redirect) as u32,
        );

        let mut stream = WinHttpStream {
            h_session,
            h_connect,
            h_request,
            expected_len: None,
            deadline,
        };

        let accept = to_wide("Accept: application/json\r\n");
        let _ = WinHttpAddRequestHeaders(
            h_request,
            accept.as_ptr(),
            (accept.len() - 1) as u32,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );

        if WinHttpSendRequest(h_request, ptr::null(), 0, ptr::null(), 0, 0, 0) == 0 {
            return Err("WinHttpSendRequest failed".to_string());
        }
        stream
            .set_timeout(WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, u32::MAX)
            .map_err(|e| e.to_string())?;
        stream
            .set_timeout(WINHTTP_OPTION_RECEIVE_TIMEOUT, HTTP_TIMEOUT_MS as u32)
            .map_err(|e| e.to_string())?;
        if WinHttpReceiveResponse(h_request, ptr::null_mut()) == 0 {
            return Err("WinHttpReceiveResponse failed".to_string());
        }

        let mut status_code: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            h_request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status_code as *mut u32 as *mut _,
            &mut status_len,
            ptr::null_mut(),
        );
        if status_code != 200 {
            return Err(format!("HTTP {}", status_code));
        }

        let mut length_text = [0u16; 32];
        let mut length_bytes = std::mem::size_of_val(&length_text) as u32;
        if WinHttpQueryHeaders(
            h_request,
            WINHTTP_QUERY_CONTENT_LENGTH,
            ptr::null(),
            length_text.as_mut_ptr().cast(),
            &mut length_bytes,
            ptr::null_mut(),
        ) != 0
        {
            stream.expected_len =
                String::from_utf16_lossy(&length_text[..length_bytes as usize / 2])
                    .trim()
                    .parse()
                    .ok();
        }

        Ok(stream)
    }
}

fn fetch_remote_prices() -> Result<PriceMap, String> {
    let stream = open_litellm_stream()?;
    let expected = stream.expected_len;
    parse_litellm_reader(stream, MAX_DOWNLOAD_BYTES, expected)
}

fn is_fresh(cache: &PricingCache, now: i64) -> bool {
    !cache.models.is_empty()
        && (0..REFRESH_INTERVAL_SECS).contains(&now.saturating_sub(cache.fetched_at))
}

fn save_replacement(
    current_count: usize,
    path: &Path,
    now: i64,
    fetched: Result<PriceMap, String>,
) -> Option<PricingCache> {
    let models = fetched.ok()?;
    // Compare against a capped previous size so one bloated catalogue cannot block later updates.
    if models.len() < 50
        || models.len() > MAX_ENTRIES
        || models.len() < current_count.min(400).div_ceil(2)
        || !["claude-", "gpt-", "gemini-"]
            .iter()
            .all(|prefix| models.keys().any(|id| id.starts_with(prefix)))
    {
        return None;
    }
    let next = PricingCache {
        fetched_at: now,
        models,
    };
    let json = serde_json::to_string(&next).ok()?;
    atomic_write_file(path, &json).then_some(next)
}

fn start_attempt(last_attempt: &mut Option<Instant>, now: Instant) -> bool {
    if last_attempt.is_some_and(|last| now.saturating_duration_since(last) < FAILURE_BACKOFF) {
        return false;
    }
    *last_attempt = Some(now);
    true
}

fn refresh_prices() {
    let current_count = {
        let guard = store().read().unwrap_or_else(|e| e.into_inner());
        if is_fresh(&guard, Utc::now().timestamp()) {
            return;
        }
        guard.models.len()
    };
    if !start_attempt(
        &mut LAST_ATTEMPT.lock().unwrap_or_else(|e| e.into_inner()),
        Instant::now(),
    ) {
        return;
    }
    let fetched = fetch_remote_prices();
    if let Some(next) = save_replacement(
        current_count,
        &cache_path(),
        Utc::now().timestamp(),
        fetched,
    ) {
        *store().write().unwrap_or_else(|e| e.into_inner()) = next;
    }
}

struct RefreshFlight;

impl Drop for RefreshFlight {
    fn drop(&mut self) {
        REFRESH_IN_FLIGHT.store(false, Ordering::Release);
    }
}

/// Schedule a single background pricing refresh. Readers can keep using the current prices.
pub fn refresh_if_stale() {
    if REFRESH_IN_FLIGHT.swap(true, Ordering::Acquire) {
        return;
    }
    let flight = RefreshFlight;
    let _ = std::thread::Builder::new()
        .name("pricing-refresh".into())
        .spawn(move || {
            let _flight = flight;
            refresh_prices();
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_prefixes_and_keeps_date_suffixes() {
        assert_eq!(
            normalize_full_model_id("anthropic/claude-sonnet-4-5-20250929"),
            "claude-sonnet-4-5-20250929"
        );
        assert_eq!(
            normalize_full_model_id("vertex_ai/claude-opus-5-5-20260601"),
            "claude-opus-5-5-20260601"
        );
        assert_eq!(
            normalize_full_model_id("us.anthropic.claude-haiku-4-5-20251001-v1:0"),
            "claude-haiku-4-5-20251001"
        );
        assert_eq!(
            normalize_full_model_id("anthropic.claude-haiku-4-5@20251001"),
            "claude-haiku-4-5-20251001"
        );
        assert_eq!(
            model_bucket_key("OPENAI/GPT-5-2025-08-07"),
            "gpt-5-2025-08-07"
        );
        assert_eq!(
            normalize_full_model_id("gemini/gemini-2.5-pro"),
            "gemini-2.5-pro"
        );
        assert_eq!(
            strip_date_suffix(&normalize_full_model_id("azure/gpt-4.1-2025-04-14")),
            "gpt-4.1"
        );
        // UTF-8 safety: non-ASCII must never panic.
        assert_eq!(
            strip_date_suffix(&normalize_full_model_id("modelğ12345678")),
            "modelğ12345678"
        );
    }

    #[test]
    fn builtin_opus_5_5_price_used_when_no_cache_exists() {
        let empty = HashMap::new();
        let (price, exact) = lookup_in_map(&empty, "claude-opus-5-5");
        assert!(exact);
        assert_eq!(price.input, 4.0);
        assert_eq!(price.output, 20.0);
        assert_eq!(price.cache_read, 0.20);
        assert_eq!(price.cache_write_5m, 5.0);
        assert_eq!(price.cache_write_1h, 8.0);

        // Also works with provider prefix + date suffix.
        let (p2, exact2) = lookup_in_map(&empty, "anthropic/claude-opus-5-5-20260701");
        assert!(exact2);
        assert_eq!(p2, price);
    }

    #[test]
    fn exact_and_family_fallback_including_fable_not_sonnet() {
        let empty = HashMap::new();

        // Exact Fable & Mythos 5.2
        let (fable, exact) = lookup_in_map(&empty, "claude-fable-5-2");
        assert!(exact);
        assert_eq!(fable.input, 8.0);
        assert_eq!(fable.output, 40.0);
        assert_eq!(fable.cache_read, 0.20);

        let (mythos, exact) = lookup_in_map(&empty, "claude-mythos-5-2");
        assert!(exact);
        assert_eq!(mythos, fable);

        // Unknown newer Opus -> newest known Opus (5.5), exact = false
        let (opus6, exact) = lookup_in_map(&empty, "claude-opus-6");
        assert!(!exact);
        assert_eq!(opus6.input, 4.0);
        assert_eq!(opus6.output, 20.0);

        // Unknown newer Fable -> newest known Fable (5.2), never Sonnet
        let (fable6, exact) = lookup_in_map(&empty, "claude-fable-6");
        assert!(!exact);
        assert_eq!(fable6.input, 8.0);
        assert_eq!(fable6.output, 40.0);

        // Unknown Claude family -> most expensive known Claude tier (8/40), never Sonnet (2/10)
        let (sonnet, _) = lookup_in_map(&empty, "claude-sonnet-5-5");
        let (mystery, exact) = lookup_in_map(&empty, "claude-hyperion-1");
        assert!(!exact);
        assert!(mystery.output > sonnet.output);
        assert_eq!(mystery.input, 8.0);
        assert_eq!(mystery.output, 40.0);

        // Legacy Opus stays $15/$75
        let (legacy, exact) = lookup_in_map(&empty, "claude-opus-4-1-20250805");
        assert!(exact);
        assert_eq!(legacy.input, 15.0);
        assert_eq!(legacy.output, 75.0);

        // GPT / Codex & Gemini last-resort fallbacks return exact = false
        let (gpt, exact) = lookup_in_map(&empty, "gpt-5-codex");
        assert!(!exact);
        assert_eq!(gpt.input, 1.25);
        assert_eq!(gpt.output, 10.0);

        let (gem, exact) = lookup_in_map(&empty, "gemini-2.5-flash");
        assert!(!exact);
        assert_eq!(gem.input, 0.30);
        assert_eq!(gem.output, 2.50);
    }

    #[test]
    fn parses_sample_litellm_json_ignoring_unknown_fields_and_markups() {
        let sample = r#"{
            "sample_spec": { "max_tokens": "ignored" },
            "unrelated-llama-3": {
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6,
                "litellm_provider": "together_ai"
            },
            "us.anthropic.claude-opus-5-5": {
                "input_cost_per_token": 4.4e-6,
                "output_cost_per_token": 2.2e-5,
                "cache_read_input_token_cost": 2.2e-7,
                "cache_creation_input_token_cost": 5.5e-6,
                "cache_creation_input_token_cost_above_1hr": 8.8e-6,
                "litellm_provider": "bedrock_converse",
                "mode": "chat",
                "extra_unknown_nested": {"foo": [1, 2, 3]}
            },
            "claude-opus-5-5": {
                "input_cost_per_token": 4e-6,
                "output_cost_per_token": 2e-5,
                "cache_read_input_token_cost": 2e-7,
                "cache_creation_input_token_cost": 5e-6,
                "cache_creation_input_token_cost_above_1hr": 8e-6,
                "litellm_provider": "anthropic",
                "mode": "chat",
                "supports_vision": true
            },
            "gpt-5.3-codex": {
                "input_cost_per_token": 1.75e-6,
                "output_cost_per_token": 1.4e-5,
                "cache_read_input_token_cost": 1.75e-7,
                "litellm_provider": "openai",
                "mode": "responses"
            },
            "gemini/gemini-4-neon": {
                "input_cost_per_token": 3e-6,
                "output_cost_per_token": 1.5e-5,
                "cache_read_input_token_cost": 1.5e-7,
                "litellm_provider": "gemini",
                "mode": "chat"
            }
        }"#;

        let map = parse_litellm_reader(sample.as_bytes(), 64 * 1024, Some(sample.len() as u64))
            .expect("sample should parse");
        assert_eq!(map.len(), 3);
        assert!(!map.contains_key("unrelated-llama-3"));

        let (opus, exact) = lookup_in_map(&map, "claude-opus-5-5");
        assert!(exact);
        assert!((opus.input - 4.0).abs() < 1e-9);
        assert!((opus.output - 20.0).abs() < 1e-9);
        assert!((opus.cache_read - 0.20).abs() < 1e-9);
        assert!((opus.cache_write_5m - 5.0).abs() < 1e-9);
        assert!((opus.cache_write_1h - 8.0).abs() < 1e-9);

        let (codex, exact) = lookup_in_map(&map, "openai/gpt-5.3-codex");
        assert!(exact);
        assert!((codex.input - 1.75).abs() < 1e-9);
        assert!((codex.output - 14.0).abs() < 1e-9);

        let (gem, exact) = lookup_in_map(&map, "gemini-4-neon");
        assert!(exact);
        assert!((gem.input - 3.0).abs() < 1e-9);
        assert!((gem.output - 15.0).abs() < 1e-9);
    }

    #[test]
    fn corrupt_or_oversized_download_keeps_old_cache() {
        let path =
            std::env::temp_dir().join(format!("ai-tray-pricing-test-{}.json", std::process::id()));
        let initial = PricingCache {
            fetched_at: 1000,
            models: complete_fixture(120),
        };
        let initial_json = serde_json::to_string(&initial).unwrap();
        fs::write(&path, &initial_json).unwrap();

        let cache = load_cache_from_path(&path);
        let stale_now = 1000 + REFRESH_INTERVAL_SECS + 10;

        // Corrupt JSON fails and preserves previous cache on disk and in memory.
        let corrupt = parse_litellm_reader("{not valid json".as_bytes(), 1024, None);
        assert!(save_replacement(cache.models.len(), &path, stale_now, corrupt).is_none());
        assert_eq!(cache.fetched_at, 1000);
        assert_eq!(fs::read_to_string(&path).unwrap(), initial_json);

        // Oversized download fails and preserves previous cache.
        let valid_json =
            r#"{"claude-opus-5-5":{"input_cost_per_token":9e-6,"output_cost_per_token":4e-5}}"#;
        let oversized = parse_litellm_reader(valid_json.as_bytes(), 16, None);
        assert!(save_replacement(cache.models.len(), &path, stale_now, oversized).is_none());
        assert_eq!(cache.fetched_at, 1000);
        assert_eq!(fs::read_to_string(&path).unwrap(), initial_json);

        let _ = fs::remove_file(&path);
    }

    fn complete_fixture(count: usize) -> PriceMap {
        let entry = CachedPrice {
            price: ModelPrice::simple(1.0, 2.0, 0.1),
            first_party: true,
        };
        ["claude-test".to_owned(), "gemini-test".to_owned()]
            .into_iter()
            .chain((0..count - 2).map(|n| format!("gpt-{n}")))
            .map(|name| (name, entry))
            .collect()
    }

    #[test]
    fn partial_download_keeps_old_cache() {
        let path = std::env::temp_dir().join(format!(
            "ai-tray-pricing-partial-{}.json",
            std::process::id()
        ));
        let old = PricingCache {
            fetched_at: 1000,
            models: complete_fixture(120),
        };
        let before = serde_json::to_string(&old).unwrap();
        fs::write(&path, &before).unwrap();

        assert!(save_replacement(0, &path, 2000, Ok(complete_fixture(49))).is_none());
        assert!(
            save_replacement(old.models.len(), &path, 2000, Ok(complete_fixture(59))).is_none()
        );
        for prefix in ["claude-", "gpt-", "gemini-"] {
            let mut missing_family = complete_fixture(62);
            missing_family.retain(|id, _| !id.starts_with(prefix));
            // Keep enough records to isolate the missing-family check.
            if prefix == "gpt-" {
                missing_family.extend(complete_fixture(62).into_iter().filter_map(
                    |(key, price)| {
                        key.strip_prefix("gpt-")
                            .map(|suffix| (format!("gemini-{suffix}"), price))
                    },
                ));
            }
            assert!(save_replacement(old.models.len(), &path, 2000, Ok(missing_family)).is_none());
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        let saved =
            save_replacement(old.models.len(), &path, 2000, Ok(complete_fixture(60))).unwrap();
        assert_eq!(saved.models.len(), 60);
        assert_eq!(load_cache_from_path(&path).fetched_at, 2000);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn tries_dated_price_before_undated_alias() {
        let raw = br#"{
            "gpt-4o-2024-05-13":{"input_cost_per_token":5e-6,"output_cost_per_token":15e-6,"litellm_provider":"openai"},
            "gpt-4o-2024-08-06":{"input_cost_per_token":2.5e-6,"output_cost_per_token":10e-6,"litellm_provider":"openai"}
        }"#;
        let map = parse_litellm_reader(&raw[..], 1024, None).unwrap();
        for (id, input) in [
            ("OPENAI/GPT-4O-2024-05-13", 5.0),
            ("gpt-4o-2024-08-06", 2.5),
            ("gpt-4o-2024-11-20", 2.5),
            ("gpt-4o", 2.5),
        ] {
            let (price, exact) = lookup_in_map(&map, id);
            assert!(exact);
            assert_eq!(price.input, input, "{id}");
        }
    }

    #[test]
    fn regional_prices_only_apply_after_first_party() {
        let raw = br#"{
            "us.anthropic.claude-opus-5-5":{"input_cost_per_token":4.4e-6,"output_cost_per_token":22e-6,"litellm_provider":"bedrock"},
            "bedrock/anthropic.claude-future-1":{"input_cost_per_token":9e-6,"output_cost_per_token":45e-6,"litellm_provider":"bedrock"},
            "azure/gpt-7":{"input_cost_per_token":4e-6,"output_cost_per_token":12e-6,"litellm_provider":"azure"},
            "openai/gpt-7":{"input_cost_per_token":3e-6,"output_cost_per_token":10e-6,"litellm_provider":"openai"}
        }"#;
        let map = parse_litellm_reader(&raw[..], 1024, None).unwrap();
        for (id, input, is_exact) in [
            ("claude-opus-5-5", 4.0, true),
            ("claude-future-1", 9.0, false),
            ("gpt-7", 3.0, true),
        ] {
            let (price, exact) = lookup_in_map(&map, id);
            assert!((price.input - input).abs() < 1e-9, "{id}");
            assert_eq!(exact, is_exact, "{id}");
        }
        let old: PricingCache = serde_json::from_str(r#"{"fetched_at":1000,"models":{
            "claude-opus-5-5":{"input":4.4,"output":22.0,"cache_read":0.22,"cache_write_5m":5.5,"cache_write_1h":8.8}
        }}"#).unwrap();
        assert_eq!(lookup_in_map(&old.models, "claude-opus-5-5").0.input, 4.0);
    }

    #[test]
    fn family_fallback_prefers_the_same_variant_before_version() {
        let raw = br#"{
            "gpt-6.1-sol":{"input_cost_per_token":2e-6,"output_cost_per_token":10e-6},
            "gpt-6.0-sol":{"input_cost_per_token":1e-6,"output_cost_per_token":5e-6},
            "gpt-6.2-astra":{"input_cost_per_token":8e-6,"output_cost_per_token":40e-6},
            "gemini-3-neon":{"input_cost_per_token":3e-6,"output_cost_per_token":15e-6},
            "gemini-4-carbon":{"input_cost_per_token":9e-6,"output_cost_per_token":45e-6}
        }"#;
        let map = parse_litellm_reader(&raw[..], 1024, None).unwrap();
        for (id, input) in [("gpt-6.2-sol", 2.0), ("gemini-4-neon", 3.0)] {
            let (price, exact) = lookup_in_map(&map, id);
            assert!(!exact);
            assert_eq!(price.input, input, "{id}");
        }
        assert_eq!(
            lookup_in_map(&map, "gpt-6.2-terra"),
            (last_resort_openai("gpt-6.2-terra"), false)
        );
    }

    #[test]
    fn refresh_backoff_is_independent_of_successful_cache_age() {
        let now = Instant::now();
        let mut last_attempt = None;
        let cache = PricingCache {
            fetched_at: 1000,
            models: complete_fixture(50),
        };
        assert!(start_attempt(&mut last_attempt, now));
        assert!(!start_attempt(
            &mut last_attempt,
            now + FAILURE_BACKOFF - Duration::from_secs(1)
        ));
        assert!(start_attempt(&mut last_attempt, now + FAILURE_BACKOFF));
        assert!(is_fresh(&cache, 1000 + REFRESH_INTERVAL_SECS - 1));
        assert!(!is_fresh(&cache, 1000 + REFRESH_INTERVAL_SECS));
    }

    #[test]
    fn expired_download_does_not_read_from_winhttp() {
        let mut stream = WinHttpStream {
            h_session: ptr::null_mut(),
            h_connect: ptr::null_mut(),
            h_request: ptr::null_mut(),
            expected_len: None,
            deadline: Instant::now(),
        };
        assert_eq!(
            stream.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn absurd_or_non_finite_prices_are_rejected() {
        let entry: LiteLlmEntry = serde_json::from_str(
            r#"{"input_cost_per_token": 1e300, "output_cost_per_token": 0.00002, "mode": "chat"}"#,
        )
        .unwrap();
        assert!(entry_to_price("claude-opus-5-5", &entry).is_none());

        let dir = std::env::temp_dir().join(format!("aiut_price_sane_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("pricing_cache_v1.json");
        fs::write(
            &path,
            r#"{"fetched_at":1,"models":{"gpt-ok":{"input":2.0,"output":10.0,"cache_read":0.1,"cache_write_5m":0.0,"cache_write_1h":0.0},"gpt-bad":{"input":1e9,"output":10.0,"cache_read":0.1,"cache_write_5m":0.0,"cache_write_1h":0.0}}}"#,
        )
        .unwrap();
        let cache = load_cache_from_path(&path);
        assert!(cache.models.contains_key("gpt-ok"));
        assert!(!cache.models.contains_key("gpt-bad"));
        let _ = fs::remove_dir_all(&dir);
    }
}
