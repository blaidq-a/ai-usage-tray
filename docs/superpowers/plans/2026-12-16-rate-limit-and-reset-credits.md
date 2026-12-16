# Rate Limit Guard, Reset Credits and Hidden agy Usage — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stop 429 loops for every provider, stop the black console window, and let the user redeem Claude/Codex rate-limit reset credits from the flyout.

**Architecture:** A new `rate_guard` module wraps `providers::fetch_single` so every provider shares one backoff/throttle rule keyed by provider id. A new `reset_credits` module lists and redeems credits for Claude (HTTPS) and Codex (list over HTTPS, redeem over `codex app-server` JSON-RPC). The flyout shows a credits line with a confirm-guarded "Sıfırla" button.

**Tech Stack:** Rust 2021, windows-sys Win32, WinHTTP (`src/winhttp.rs`), serde_json, chrono. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-16-rate-limit-and-reset-credits-design.md`

## Global Constraints
- No new dependencies; Windows only; all child processes go through the hidden-desktop + job path (`run_silent_cli_in` or a sibling that reuses it) — never a visible console.
- Backoff: Retry-After (seconds or HTTP date) else 180·2^failures s capped 1800; always clamped 60–3600 s. Min gap between requests per provider: 120 s.
- Claude User-Agent: `claude-code/2.1.273`.
- Every user-visible string goes through `i18n::pick(en, tr)`.
- Redeem never runs without the user confirming the dialog: "Bir hak kullanılacak ve mevcut limit pencereleri sıfırlanacak. Geri alınamaz." / "This uses one credit and clears the current limit windows. It cannot be undone."
- Don't edit the same file from two agents at once; tasks touching `src/providers.rs` run in sequence.

## Review Focus
- Account switch during backoff (Claude/Codex): guard state must reset when the account changes, not keep the other account's wait or values.
- Forced refresh after redeem must bypass both the backoff and the 120 s throttle.
- A provider that never had a good result and gets 429: show "ratelimit" with countdown and no bars, no panic.
- Codex `app-server` hanging or missing: redeem times out at 20 s with a clear message; no orphan process (job object kills the tree).
- Double-click on "Sıfırla": only one redeem request in flight per provider.

---

### Task 1: Shared rate guard (Assigned: Claude — core logic, ~150 lines)

**Files:** Create `src/rate_guard.rs`; Modify `src/main.rs` (mod line), `src/models.rs` (`ProviderUsage.retry_after_hint`), `src/providers.rs` (`fetch_single`, 429 mapping in Codex/Copilot/Cursor/OpenRouter/Gemini, agy rate-limit text, move Claude backoff into the guard).

**Interfaces — Produces:**
- `models::ProviderUsage { #[serde(skip)] pub retry_after_hint: Option<String>, … }`
- `rate_guard::backoff(retry_after: Option<&str>, failures: u32, now: DateTime<Utc>) -> Duration` (moved from `claude_backoff`)
- `rate_guard::guarded(id: &str, force: bool, fetch: impl FnOnce() -> ProviderUsage) -> ProviderUsage`
- `providers::fetch_single_forced(id: &str, settings: &AppSettings) -> ProviderUsage` (force = true)

- [ ] Step 1: Tests in `rate_guard::tests`: `backoff_*` (existing Claude cases), `ratelimit_result_sets_retry_and_returns_greyed_last_good`, `call_within_min_gap_returns_fresh_last_good_without_fetching`, `force_bypasses_backoff_and_gap`, `success_resets_failures`, `first_ever_429_has_no_bars_and_countdown_message`. Use an injectable clock: `guarded_at(id, force, now, fetch)`.
- [ ] Step 2: `cargo test --release rate_guard` → FAIL (module missing).
- [ ] Step 3: Implement. State: `Mutex<HashMap<String, GuardState{failures, retry_at, last_attempt, last_good}>>`. Greyed copy = buckets with `is_available=false`, `resets_at_utc=None`, status `"cache"`→ kept `"ratelimit"` while waiting, message "N dk sonra tekrar denenecek". Account change: providers call `rate_guard::reset(id)` (Claude in `select_account` when account differs; Codex when token account id differs).
- [ ] Step 4: Map 429 in each HTTP provider to `status_code="ratelimit"` + `retry_after_hint = r.retry_after`. agy: stdout/stderr matching `(?i)rate.?limit|429|resource.?exhausted` (plain `contains` on lowercase) → `"ratelimit"`.
- [ ] Step 5: `cargo test --release` all PASS; commit `Add shared per-provider rate guard`.

### Task 2: agy via `usage --json` (Assigned: Codex, after Task 1)

**Files:** Modify `src/providers.rs` (`fetch_antigravity`).
**Interfaces — Produces:** `fn parse_agy_usage_json(stdout: &str) -> Option<String>` returning the `response` text fed to the existing tab parser.

- [ ] Step 1: Test `agy_usage_json_extracts_response_text` with the real sample (`{"status":"SUCCESS","response":"Gemini Models\tWeekly Limit Remaining\t0%\t2026-12-20T10:47:22Z\n…"}`) → returns the response; non-JSON → `None`.
- [ ] Step 2: Run → FAIL. Step 3: implement; call `run_silent_cli(&agy_path, &["usage", "--json"], 20)`; on `None` fall back to raw stdout. Step 4: run → PASS. Step 5: commit `Query Antigravity with agy usage --json`.

### Task 3: Reset credit model and requests (Assigned: Claude for Claude HTTPS + parsing; Codex worker for the app-server JSON-RPC helper)

**Files:** Create `src/reset_credits.rs`; Modify `src/models.rs`, `src/providers.rs` (fill credits in Claude/Codex fetch), `src/main.rs` (mod).

**Interfaces — Produces:**
- `models::ResetCredits { pub available: u32, pub next_id: Option<String>, pub next_expires_utc: Option<DateTime<Utc>> }`; `ProviderUsage.reset_credits: Option<ResetCredits>`
- `reset_credits::parse_claude(v: &Value) -> Option<ResetCredits>` (from `cedar_ember`: `eligible`, `grants`, `next_grant_id`; available = grants.len())
- `reset_credits::parse_codex(v: &Value, now) -> Option<ResetCredits>` (`credits[]` filter `reset_type=="codex_rate_limits"`, `status=="available"`, `expires_at>now`, sort by expiry)
- `enum RedeemOutcome { Reset, NothingToReset, NoCredit, AlreadyUsed, Cooldown, Unavailable, Failed(String) }`
- `reset_credits::redeem(provider_id: &str, credit_id: &str) -> RedeemOutcome`
- Claude redeem: `POST api.anthropic.com/api/organizations/{org}/reset_rate_limits`, headers as quota + UA, body `{"program":"cedar_ember","grant_id":id,"request_id":<uuid v4>}`; org from credentials `organizationUuid`, else `~/.claude.json` `oauthAccount.organizationUuid`.
- Codex redeem (worker): `fn codex_app_server_request(method: &str, params: Value, timeout_secs: u64) -> Result<Value, String>` — spawns `codex app-server` on the hidden desktop in a job with stdin/stdout pipes, sends `initialize` (clientInfo name `ai-usage-tray`), `initialized` notification, then the request; reads newline-delimited JSON until the matching id. Method `account/rateLimitResetCredit/consume`, params `{"idempotencyKey": <uuid v4>}`; outcome strings `reset|nothing_to_reset|no_credit|already_redeemed`.
- Quota calls: Claude adds query `?cedar_ember=1&skip_spend=1`; Codex additionally GETs `/backend-api/wham/rate-limit-reset-credits` (failure ignored).

- [ ] Step 1: Tests: `claude_credits_parse_grants`, `claude_credits_absent_when_not_eligible`, `codex_credits_filter_and_sort`, `claude_outcome_mapping` (`reset`, `already_used`, `not_limited`, `cooldown`, `ineligible`, `unavailable`), `codex_outcome_mapping`, worker: `app_server_request_times_out` with a shim that never answers.
- [ ] Step 2: Run → FAIL. Step 3: implement. Step 4: `cargo test --release` → PASS. Step 5: commit `Add reset credit listing and redeem`.

### Task 4: Flyout credits line and button (Assigned: Codex worker)

**Files:** Modify `src/flyout.rs`, `src/i18n.rs` if needed.
**Interfaces — Consumes:** `ProviderUsage.reset_credits`, `reset_credits::redeem`, `providers::fetch_single_forced`. **Produces:** `HitAction::RedeemReset(String)`, flyout state `redeem_running: HashSet<String>`, `redeem_message: Option<(String, String, Instant)>`.

- [ ] Step 1: Render under the provider's bars when `available > 0`: "N sıfırlama hakkı · en yakını {kısa süre} sonra bitiyor" + right-aligned "Sıfırla" button (same style as Claude login button). Hidden when 0 or `None`.
- [ ] Step 2: Click → `MessageBoxW(MB_OKCANCEL | MB_ICONWARNING)` with the Global Constraints text; on OK and not already running, spawn thread: `redeem` → `fetch_single_forced` → post `WM_APP` message to update results and show outcome text for 4 s. Outcome texts: Reset "Sıfırlandı", NoCredit "Hak kalmadı", NothingToReset "Şu an sıfırlanacak bir şey yok", Cooldown "Bekleme süresinde, sonra dene", AlreadyUsed "Bu hak zaten kullanılmış", Unavailable/Failed "Sıfırlama yapılamadı".
- [ ] Step 3: `cargo build --release` clean (no new warnings); `cargo test --release` PASS; commit `Show reset credits with confirm-guarded redeem`.

### Task 5: Verification (Assigned: Antigravity for live run; Claude for final review)

- [ ] Build release; start the new exe (stop the old one with the user's OK), watch new visible windows and processes for 11 min with the scratchpad watcher: no window from AIUsageTray or its descendants; `agy` has no `node` child.
- [ ] Flyout screenshot shows credits line when credits exist; Cancel in the dialog sends nothing.
- [ ] Claude reviews the whole diff, updates README/CLAUDE_NOTLAR.md; no push or release without the user's approval.
