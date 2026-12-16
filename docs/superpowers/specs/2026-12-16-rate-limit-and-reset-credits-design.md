# Rate limit koruması, sıfırlama hakları ve siyah pencere — tasarım

Tarih: 2026-12-16 · Durum: kullanıcı onayladı

## Amaç
- Claude kartı sürekli "Hız sınırı" gösteriyor; bütün sağlayıcılar 429'a karşı korunmalı.
- Uygulama açıkken ekranda siyah bir konsol (Windows Terminal) penceresi çıkıyor.
- Sağlayıcının verdiği sıfırlama hakları (rate-limit reset credits) uygulamadan kullanılabilmeli.

Kapsam dışı: hak sistemi olmayan sağlayıcılara sahte düğme, hak satın alma, T3'ün oturum içi canlı limit akışı.

## Bulgular
- Claude isteği `AIUsageTray/2.0` kimliğiyle gidiyordu; T3 `claude-code/2.1.273` kullanıyor. 429'da sabit 180 sn bekleniyor, Retry-After okunmuyor; Claude Code credentials dosyasını her yazdığında fazladan sorgu atılıyor.
- Antigravity `agy -p /usage` ile sorgulanıyor; bu her yenilemede kullanıcının MCP sunucularını (node) başlatıyor. `agy usage --json` aynı tabloyu (`response` alanı, sekmeyle ayrılmış satırlar) MCP başlatmadan veriyor. Siyah pencerenin en olası kaynağı budur (konsol, varsayılan terminal devri ile gizli masaüstünden kaçıyor).
- Sıfırlama hakları (T3 kaynağından):
  - Claude: `GET api.anthropic.com/api/oauth/usage?cedar_ember=1&skip_spend=1` → `cedar_ember` {`eligible`, `grants`[], `next_grant_id`}. Kullanma: `POST /api/organizations/{orgUuid}/reset_rate_limits` gövde `{program:"cedar_ember", grant_id, request_id}` → `result` ∈ reset, already_used, not_limited, cooldown, ineligible, unavailable. orgUuid `~/.claude.json` → `oauthAccount.organizationUuid`.
  - Codex: liste `GET chatgpt.com/backend-api/wham/rate-limit-reset-credits` → `credits[]` (`reset_type=="codex_rate_limits"`, `status=="available"`, `expires_at`). Kullanma: `codex app-server` JSON-RPC `account/rateLimitResetCredit/consume` {`idempotencyKey`} → `outcome` ∈ reset, nothing_to_reset, no_credit, already_redeemed.
  - Antigravity, Gemini, Copilot, Cursor, OpenRouter: hak sistemi bulunamadı.

## Yaklaşımlar
1. **Sağlayıcı başına ortak bekleme koruması (seçildi):** tek bir `RateGuard` (sağlayıcı kimliğine göre durum) tüm sağlayıcılarda aynı kuralı uygular.
2. Her sağlayıcıya ayrı ayrı Claude'daki kodu kopyalamak: hızlı ama tutarsızlaşır.
3. Yalnız yenileme aralığını büyütmek: 429'u azaltır ama tazeliği öldürür ve Retry-After'a uymaz.

## Tasarım
**Bekleme koruması** (`src/rate_guard.rs`, yeni): sağlayıcı kimliği başına `{failures, retry_at, last_attempt, last_good}`.
- 429 (veya CLI çıktısında rate limit/quota exceeded kalıbı): Retry-After (saniye veya HTTP tarihi) varsa ona uy; yoksa 3→6→12→24→30 dk; sınır 1–60 dk. Başarıda sıfırla.
- En az 120 sn aralık; aralık içindeyse ve son iyi sonuç 120 sn'den tazeyse onu canlı göster.
- Beklerken son iyi değerler gri (`with_cached_quota` davranışı) ve "N dk sonra tekrar denenecek".
- Claude'daki mevcut `ClaudeBackoffCache` bu yapıya taşınır (hesap değişince sıfırlama korunur).

**Antigravity:** `agy usage --json`; `response` metni mevcut satır ayrıştırıcısına verilir.

**Sıfırlama hakları:** `ProviderUsage`'a `reset_credits: Option<ResetCredits {available, next_expires_utc, next_id}>`.
- Claude ve Codex kota sorgusunda doldurulur (Codex listesi ayrı istek; başarısızsa sessizce yok sayılır).
- Kartta: "N sıfırlama hakkı · en yakını X sonra bitiyor" + **Sıfırla** düğmesi (yalnız N>0).
- Tıklayınca her seferinde onay: "Bir hak kullanılacak ve mevcut limit pencereleri sıfırlanacak. Geri alınamaz."
- Onayda arka planda kullan → sonuç mesajı (Sıfırlandı / Hak kalmadı / Şu an sıfırlanacak bir şey yok / Bekleme süresinde / Kullanılamadı) → ilgili sağlayıcıyı zorla yenile (bekleme korumasını atlar).
- Codex kullanma: `codex app-server` gizli masaüstünde, stdin/stdout borusuyla `initialize` + `account/rateLimitResetCredit/consume`, 20 sn zaman aşımı.

## Kabul ölçütleri
- `cargo test --release` geçer; bekleme hesabı, Retry-After ayrıştırma, agy JSON ayrıştırma, hak ayrıştırma için birim testleri.
- 10 dk izlemede uygulama kaynaklı yeni görünür pencere yok; `agy` çocuk süreç olarak `node` başlatmıyor.
- Hak yoksa düğme görünmez; onay olmadan istek gitmez.

## Yapıcıya kalanlar
Kart içi yerleşim ve renkler mevcut flyout stiline uyar; onay penceresi Win32 `MessageBoxW` (MB_OKCANCEL | MB_ICONWARNING) olabilir.
