using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Text;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace AIUsageTray
{
    public static class HttpHelper
    {
        public static readonly HttpClient Shared = Create();

        private static HttpClient Create()
        {
            try { ServicePointManager.SecurityProtocol |= SecurityProtocolType.Tls12; } catch { }
            HttpClient c = new HttpClient();
            c.Timeout = TimeSpan.FromSeconds(14);
            return c;
        }

        public static string Str(Dictionary<string, object> dict, string key)
        {
            if (dict == null) return null;
            object val;
            if (dict.TryGetValue(key, out val) && val != null) return val.ToString();
            return null;
        }

        public static double? Num(Dictionary<string, object> dict, string key)
        {
            if (dict == null) return null;
            object val;
            if (dict.TryGetValue(key, out val) && val != null)
            {
                double d;
                if (double.TryParse(Convert.ToString(val, CultureInfo.InvariantCulture), NumberStyles.Any, CultureInfo.InvariantCulture, out d))
                {
                    return d;
                }
            }
            return null;
        }

        public static Dictionary<string, object> Dict(Dictionary<string, object> dict, string key)
        {
            if (dict == null) return null;
            object val;
            if (dict.TryGetValue(key, out val)) return val as Dictionary<string, object>;
            return null;
        }

        public static string TitleCase(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return null;
            string t = raw.Trim();
            if (t.Length == 1) return t.ToUpperInvariant();
            return char.ToUpperInvariant(t[0]) + t.Substring(1).ToLowerInvariant();
        }
    }

    // 1. OpenAI Codex (~/.codex/auth.json + chatgpt.com/backend-api/wham/usage)
    public class CodexUsageService : IUsageProvider
    {
        public string Id { get { return "codex"; } }
        public string DisplayName { get { return "Codex"; } }
        public string Description { get { return L.Pick("5H & weekly limits, credit balance, and local token stats via OpenAI Codex CLI (~/.codex/auth.json).", "OpenAI Codex CLI (~/.codex/auth.json) ile 5 saatlik, haftalık limitler, kredi bakiyesi ve yerel token istatistikleri."); } }
        public string TokenHint { get { return L.Pick("Optional — reads ~/.codex/auth.json automatically if left empty", "Opsiyonel — boşsa ~/.codex/auth.json otomatik okunur"); } }
        public bool SupportsAutoDetect { get { return true; } }
        public bool IsDetectedLocally() { return LocalDetection.HasCodex(); }

        public async Task<ProviderUsage> FetchUsageAsync(AppSettings settings)
        {
            ProviderUsage usage = new ProviderUsage();
            usage.ProviderId = Id;
            usage.ProviderName = DisplayName;
            usage.IsDetectedLocally = IsDetectedLocally();
            usage.LocalStats = await Task.Run(delegate { return LocalUsageScanner.ScanCodex(); });

            string accountId;
            string source;
            string token = ResolveToken(settings, out accountId, out source);
            usage.SourceLabel = source;

            if (string.IsNullOrEmpty(token))
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Oturum Yok";
                usage.ErrorMessage = "~/.codex/auth.json bulunamadı. 'codex login' yap veya Bağlantılar'dan OAuth token gir.";
                return usage;
            }

            try
            {
                using (HttpRequestMessage req = new HttpRequestMessage(HttpMethod.Get, "https://chatgpt.com/backend-api/wham/usage"))
                {
                    req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
                    req.Headers.Add("User-Agent", "AIUsageTray/2.0");
                    if (!string.IsNullOrEmpty(accountId))
                    {
                        req.Headers.Add("ChatGPT-Account-Id", accountId);
                    }

                    using (HttpResponseMessage resp = await HttpHelper.Shared.SendAsync(req))
                    {
                        string body = await resp.Content.ReadAsStringAsync();
                        if (resp.StatusCode == HttpStatusCode.Unauthorized || resp.StatusCode == HttpStatusCode.Forbidden)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "Yetki Doldu";
                            usage.ErrorMessage = "Codex token süresi dolmuş. 'codex login' ile yenile.";
                            return usage;
                        }
                        if (!resp.IsSuccessStatusCode)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "HTTP " + (int)resp.StatusCode;
                            usage.ErrorMessage = "Codex API hatası: " + resp.ReasonPhrase;
                            return usage;
                        }

                        JavaScriptSerializer ser = new JavaScriptSerializer();
                        Dictionary<string, object> root = ser.Deserialize<Dictionary<string, object>>(body);
                        if (root != null)
                        {
                            usage.PlanTag = HttpHelper.TitleCase(HttpHelper.Str(root, "plan_type"));
                            usage.AccountLabel = HttpHelper.Str(root, "email");

                            Dictionary<string, object> rl = HttpHelper.Dict(root, "rate_limit");
                            if (rl != null)
                            {
                                AddCodexWindow(usage, HttpHelper.Dict(rl, "primary_window"), "5H", "5 Saatlik Pencere", 5.0);
                                AddCodexWindow(usage, HttpHelper.Dict(rl, "secondary_window"), "WK", "Haftalık Limit", 168.0);
                            }

                            Dictionary<string, object> credits = HttpHelper.Dict(root, "credits");
                            if (credits != null)
                            {
                                string bal = HttpHelper.Str(credits, "balance");
                                if (!string.IsNullOrEmpty(bal))
                                {
                                    usage.ExtraSummary = "Kredi bakiyesi: $" + bal;
                                }
                            }
                        }

                        usage.IsConnected = true;
                        usage.StatusBadge = "Canlı";
                        usage.LastUpdatedUtc = DateTime.UtcNow;
                        return usage;
                    }
                }
            }
            catch (Exception ex)
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Hata";
                usage.ErrorMessage = ex.Message;
                return usage;
            }
        }

        private void AddCodexWindow(ProviderUsage usage, Dictionary<string, object> w, string shortLabel, string title, double defaultHours)
        {
            if (w == null) return;
            double? used = HttpHelper.Num(w, "used_percent");
            if (!used.HasValue) return;

            double? winSec = HttpHelper.Num(w, "limit_window_seconds");
            double? resetUnix = HttpHelper.Num(w, "reset_at");
            double? resetAfter = HttpHelper.Num(w, "reset_after_seconds");

            DateTime? resetUtc = null;
            if (resetUnix.HasValue && resetUnix.Value > 1000000000)
            {
                resetUtc = new DateTime(1970, 1, 1, 0, 0, 0, DateTimeKind.Utc).AddSeconds(resetUnix.Value);
            }
            else if (resetAfter.HasValue && resetAfter.Value > 0)
            {
                resetUtc = DateTime.UtcNow.AddSeconds(resetAfter.Value);
            }

            usage.Buckets.Add(new UsageBucket
            {
                ShortLabel = shortLabel,
                Title = title,
                UtilizationPercent = Math.Max(0.0, Math.Min(100.0, used.Value)),
                WindowTotalHours = (winSec.HasValue && winSec.Value > 0) ? (winSec.Value / 3600.0) : defaultHours,
                ResetsAtUtc = resetUtc,
                IsAvailable = true
            });
        }

        private string ResolveToken(AppSettings settings, out string accountId, out string source)
        {
            accountId = null;
            ProviderConfig cfg = settings != null ? settings.GetProviderConfig(Id) : null;
            if (cfg != null && !string.IsNullOrWhiteSpace(cfg.Token))
            {
                source = "Manuel Token";
                return cfg.Token.Trim();
            }

            string path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".codex", "auth.json");
            try
            {
                if (File.Exists(path))
                {
                    JavaScriptSerializer s = new JavaScriptSerializer();
                    Dictionary<string, object> root = s.Deserialize<Dictionary<string, object>>(File.ReadAllText(path, Encoding.UTF8));
                    Dictionary<string, object> tokens = HttpHelper.Dict(root, "tokens");
                    if (tokens != null)
                    {
                        accountId = HttpHelper.Str(tokens, "account_id");
                        string tok = HttpHelper.Str(tokens, "access_token");
                        if (!string.IsNullOrEmpty(tok))
                        {
                            source = "~/.codex/auth.json";
                            return tok;
                        }
                    }
                    string direct = HttpHelper.Str(root, "access_token") ?? HttpHelper.Str(root, "OPENAI_API_KEY");
                    if (!string.IsNullOrEmpty(direct))
                    {
                        source = "~/.codex/auth.json";
                        return direct;
                    }
                }
            }
            catch { }

            source = "Bulunamadı";
            return null;
        }
    }

    // 2. Gemini CLI / Cloud Code Assist (~/.gemini/oauth_creds.json)
    public class GeminiCliUsageService : IUsageProvider
    {
        public string Id { get { return "gemini"; } }
        public string DisplayName { get { return "Gemini CLI"; } }
        public string Description { get { return L.Pick("Legacy Gemini CLI for Workspace/enterprise accounts. Individual Gemini quotas live in the Antigravity card.", "Eski Gemini CLI. Bireysel hesaplarda Google girişi kapattı; Gemini kotaları Antigravity kartında. Sadece Workspace/kurumsal hesaplar için."); } }
        public string TokenHint { get { return L.Pick("Optional — reads ~/.gemini/oauth_creds.json if left empty", "Opsiyonel — boşsa ~/.gemini/oauth_creds.json otomatik okunur"); } }
        public bool SupportsAutoDetect { get { return true; } }
        public bool IsDetectedLocally() { return LocalDetection.HasGeminiCli(); }

        public async Task<ProviderUsage> FetchUsageAsync(AppSettings settings)
        {
            ProviderUsage usage = new ProviderUsage();
            usage.ProviderId = Id;
            usage.ProviderName = DisplayName;
            usage.IsDetectedLocally = IsDetectedLocally();

            string source;
            string token = ResolveToken(settings, out source);
            usage.SourceLabel = source;

            if (string.IsNullOrEmpty(token))
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Oturum Yok";
                usage.ErrorMessage = "~/.gemini/oauth_creds.json bulunamadı. Gemini CLI ile giriş yap veya OAuth token gir.";
                return usage;
            }

            try
            {
                using (HttpRequestMessage req = new HttpRequestMessage(HttpMethod.Post, "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota"))
                {
                    req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
                    req.Headers.Add("User-Agent", "AIUsageTray/2.0");
                    req.Content = new StringContent("{}", Encoding.UTF8, "application/json");

                    using (HttpResponseMessage resp = await HttpHelper.Shared.SendAsync(req))
                    {
                        string body = await resp.Content.ReadAsStringAsync();
                        if (resp.StatusCode == HttpStatusCode.Unauthorized || resp.StatusCode == HttpStatusCode.Forbidden)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "Yetki Doldu";
                            usage.ErrorMessage = "Gemini OAuth token süresi dolmuş. Gemini CLI oturumunu yenile.";
                            return usage;
                        }
                        if (!resp.IsSuccessStatusCode)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "HTTP " + (int)resp.StatusCode;
                            usage.ErrorMessage = "Gemini kota API yanıt vermedi.";
                            return usage;
                        }

                        JavaScriptSerializer ser = new JavaScriptSerializer();
                        Dictionary<string, object> root = ser.Deserialize<Dictionary<string, object>>(body);
                        object bucketsObj;
                        if (root != null && root.TryGetValue("buckets", out bucketsObj) && bucketsObj is IEnumerable)
                        {
                            double? proMinRem = null;
                            DateTime? proReset = null;
                            double? flashMinRem = null;
                            DateTime? flashReset = null;

                            foreach (object item in (IEnumerable)bucketsObj)
                            {
                                Dictionary<string, object> b = item as Dictionary<string, object>;
                                if (b == null) continue;
                                double? remFrac = HttpHelper.Num(b, "remainingFraction");
                                if (!remFrac.HasValue) continue;
                                double remPct = Math.Max(0.0, Math.Min(100.0, remFrac.Value * 100.0));
                                string modelId = (HttpHelper.Str(b, "modelId") ?? "").ToLowerInvariant();

                                DateTime? resetUtc = null;
                                string rStr = HttpHelper.Str(b, "resetTime");
                                DateTime dt;
                                if (!string.IsNullOrEmpty(rStr) && DateTime.TryParse(rStr, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out dt))
                                {
                                    resetUtc = dt.ToUniversalTime();
                                }

                                if (modelId.Contains("flash"))
                                {
                                    if (!flashMinRem.HasValue || remPct < flashMinRem.Value) { flashMinRem = remPct; flashReset = resetUtc; }
                                }
                                else
                                {
                                    if (!proMinRem.HasValue || remPct < proMinRem.Value) { proMinRem = remPct; proReset = resetUtc; }
                                }
                            }

                            if (proMinRem.HasValue)
                            {
                                usage.Buckets.Add(new UsageBucket
                                {
                                    ShortLabel = "Pro",
                                    Title = "Gemini Pro",
                                    UtilizationPercent = 100.0 - proMinRem.Value,
                                    ResetsAtUtc = proReset,
                                    WindowTotalHours = 24.0,
                                    IsAvailable = true
                                });
                            }
                            if (flashMinRem.HasValue)
                            {
                                usage.Buckets.Add(new UsageBucket
                                {
                                    ShortLabel = "Fls",
                                    Title = "Gemini Flash",
                                    UtilizationPercent = 100.0 - flashMinRem.Value,
                                    ResetsAtUtc = flashReset,
                                    WindowTotalHours = 24.0,
                                    IsAvailable = true
                                });
                            }
                        }

                        usage.IsConnected = usage.Buckets.Count > 0;
                        usage.StatusBadge = usage.IsConnected ? "Canlı" : "Veri Yok";
                        usage.LastUpdatedUtc = DateTime.UtcNow;
                        return usage;
                    }
                }
            }
            catch (Exception ex)
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Hata";
                usage.ErrorMessage = ex.Message;
                return usage;
            }
        }

        private string ResolveToken(AppSettings settings, out string source)
        {
            ProviderConfig cfg = settings != null ? settings.GetProviderConfig(Id) : null;
            if (cfg != null && !string.IsNullOrWhiteSpace(cfg.Token))
            {
                source = "Manuel Token";
                return cfg.Token.Trim();
            }

            string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            string[] paths = new string[]
            {
                Path.Combine(home, ".gemini", "oauth_creds.json"),
                Path.Combine(home, ".gemini", "gemini-oauth.json")
            };
            foreach (string p in paths)
            {
                try
                {
                    if (!File.Exists(p)) continue;
                    JavaScriptSerializer s = new JavaScriptSerializer();
                    Dictionary<string, object> root = s.Deserialize<Dictionary<string, object>>(File.ReadAllText(p, Encoding.UTF8));
                    string tok = HttpHelper.Str(root, "access_token") ?? HttpHelper.Str(root, "accessToken");
                    if (!string.IsNullOrEmpty(tok))
                    {
                        source = "~/.gemini/oauth_creds.json";
                        return tok;
                    }
                }
                catch { }
            }
            source = "Bulunamadı";
            return null;
        }
    }

    // 3. GitHub Copilot (auto via `gh auth token` or manual GitHub token)
    public class CopilotUsageService : IUsageProvider
    {
        public string Id { get { return "copilot"; } }
        public string DisplayName { get { return "GitHub Copilot"; } }
        public string Description { get { return L.Pick("Monthly Premium Requests, Chat, and Completions quotas via GitHub CLI (gh auth token) or PAT.", "GitHub CLI (gh auth token) veya PAT ile aylık Premium İstek, Chat ve Completions kotası."); } }
        public string TokenHint { get { return L.Pick("Optional — tries 'gh auth token' automatically if left empty", "Opsiyonel — boşsa 'gh auth token' otomatik denenir"); } }
        public bool SupportsAutoDetect { get { return true; } }
        public bool IsDetectedLocally() { return LocalDetection.HasGitHubCli(); }

        public async Task<ProviderUsage> FetchUsageAsync(AppSettings settings)
        {
            ProviderUsage usage = new ProviderUsage();
            usage.ProviderId = Id;
            usage.ProviderName = DisplayName;
            usage.IsDetectedLocally = IsDetectedLocally();

            string source;
            string token = await ResolveTokenAsync(settings);
            source = (settings != null && !string.IsNullOrWhiteSpace(settings.GetProviderConfig(Id).Token))
                ? "Manuel GitHub Token"
                : "GitHub CLI (gh)";
            usage.SourceLabel = source;

            if (string.IsNullOrEmpty(token))
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Oturum Yok";
                usage.ErrorMessage = "GitHub oturumu alınamadı. 'gh auth login' yap veya Bağlantılar'dan GitHub token gir.";
                return usage;
            }

            try
            {
                using (HttpRequestMessage req = new HttpRequestMessage(HttpMethod.Get, "https://api.github.com/copilot_internal/user"))
                {
                    req.Headers.Authorization = new AuthenticationHeaderValue("token", token);
                    req.Headers.Add("User-Agent", "AIUsageTray/2.0");
                    req.Headers.Add("Accept", "application/json");
                    req.Headers.Add("Editor-Version", "vscode/1.96.0");

                    using (HttpResponseMessage resp = await HttpHelper.Shared.SendAsync(req))
                    {
                        string body = await resp.Content.ReadAsStringAsync();
                        if (resp.StatusCode == HttpStatusCode.Unauthorized || resp.StatusCode == HttpStatusCode.Forbidden || resp.StatusCode == HttpStatusCode.NotFound)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "Copilot Yok";
                            usage.ErrorMessage = "Bu GitHub hesabında aktif Copilot aboneliği veya gerekli yetki bulunamadı.";
                            return usage;
                        }
                        if (!resp.IsSuccessStatusCode)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "HTTP " + (int)resp.StatusCode;
                            usage.ErrorMessage = "GitHub Copilot API yanıt vermedi.";
                            return usage;
                        }

                        JavaScriptSerializer ser = new JavaScriptSerializer();
                        Dictionary<string, object> root = ser.Deserialize<Dictionary<string, object>>(body);
                        if (root != null)
                        {
                            usage.PlanTag = FormatCopilotPlan(HttpHelper.Str(root, "copilot_plan"));

                            DateTime? resetUtc = null;
                            string rStr = HttpHelper.Str(root, "quota_reset_date_utc") ?? HttpHelper.Str(root, "quota_reset_date");
                            DateTime dt;
                            if (!string.IsNullOrEmpty(rStr) && DateTime.TryParse(rStr, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out dt))
                            {
                                resetUtc = dt.ToUniversalTime();
                            }

                            Dictionary<string, object> snaps = HttpHelper.Dict(root, "quota_snapshots");
                            if (snaps != null)
                            {
                                AddCopilotSnap(usage, HttpHelper.Dict(snaps, "premium_interactions"), "Prem", "Premium İstekler", resetUtc);
                                AddCopilotSnap(usage, HttpHelper.Dict(snaps, "chat"), "Chat", "Copilot Chat", resetUtc);
                                AddCopilotSnap(usage, HttpHelper.Dict(snaps, "completions"), "Comp", "Kod Tamamlama", resetUtc);
                            }
                        }

                        usage.IsConnected = true;
                        usage.StatusBadge = "Canlı";
                        usage.LastUpdatedUtc = DateTime.UtcNow;
                        return usage;
                    }
                }
            }
            catch (Exception ex)
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Hata";
                usage.ErrorMessage = ex.Message;
                return usage;
            }
        }

        private void AddCopilotSnap(ProviderUsage usage, Dictionary<string, object> snap, string shortLabel, string title, DateTime? resetUtc)
        {
            if (snap == null) return;
            object unlimObj;
            if (snap.TryGetValue("unlimited", out unlimObj) && unlimObj is bool && (bool)unlimObj)
            {
                return; // Skip unlimited buckets to keep panel crisp
            }

            double? pctRem = HttpHelper.Num(snap, "percent_remaining");
            double? remCount = HttpHelper.Num(snap, "remaining");
            double? entCount = HttpHelper.Num(snap, "entitlement");

            double util;
            if (pctRem.HasValue) util = 100.0 - pctRem.Value;
            else if (remCount.HasValue && entCount.HasValue && entCount.Value > 0) util = (1.0 - (remCount.Value / entCount.Value)) * 100.0;
            else return;

            string detail = (remCount.HasValue && entCount.HasValue)
                ? string.Format("{0} / {1} kaldı", (int)remCount.Value, (int)entCount.Value)
                : null;

            usage.Buckets.Add(new UsageBucket
            {
                ShortLabel = shortLabel,
                Title = title,
                UtilizationPercent = Math.Max(0.0, Math.Min(100.0, util)),
                ResetsAtUtc = resetUtc,
                WindowTotalHours = 720.0,
                DetailText = detail,
                IsAvailable = true
            });
        }

        private string FormatCopilotPlan(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return null;
            string low = raw.ToLowerInvariant();
            if (low.Contains("enterprise")) return "Enterprise";
            if (low.Contains("business")) return "Business";
            if (low.Contains("pro_plus") || low.Contains("pro+")) return "Pro+";
            if (low.Contains("pro") || low.Contains("individual")) return "Pro";
            if (low.Contains("free")) return "Free";
            return HttpHelper.TitleCase(raw);
        }

        private Task<string> ResolveTokenAsync(AppSettings settings)
        {
            ProviderConfig cfg = settings != null ? settings.GetProviderConfig(Id) : null;
            if (cfg != null && !string.IsNullOrWhiteSpace(cfg.Token))
            {
                return Task.FromResult(cfg.Token.Trim());
            }

            return Task.Run(delegate
            {
                try
                {
                    string err;
                    string outStr = HiddenProcessRunner.RunSilent("gh", "auth token", 4000, out err);
                    if (!string.IsNullOrWhiteSpace(outStr))
                    {
                        string tok = outStr.Trim().Split(new char[] { '\n', '\r' }, StringSplitOptions.RemoveEmptyEntries)[0].Trim();
                        if (!string.IsNullOrEmpty(tok) && !tok.Contains(" ")) return tok;
                    }
                }
                catch { }
                return (string)null;
            });
        }
    }

    // 4. Cursor (Session Cookie: WorkosCursorSessionToken)
    public class CursorUsageService : IUsageProvider
    {
        public string Id { get { return "cursor"; } }
        public string DisplayName { get { return "Cursor"; } }
        public string Description { get { return L.Pick("Monthly Fast / Premium request quota via your Cursor session cookie (WorkosCursorSessionToken).", "Cursor web oturum çerezi (WorkosCursorSessionToken) ile aylık Premium / Fast istek kotası."); } }
        public string TokenHint { get { return L.Pick("Paste your cursor.com WorkosCursorSessionToken cookie", "cursor.com WorkosCursorSessionToken çerez değerini gir"); } }
        public bool SupportsAutoDetect { get { return true; } }
        public bool IsDetectedLocally() { return LocalDetection.HasCursor(); }

        public async Task<ProviderUsage> FetchUsageAsync(AppSettings settings)
        {
            ProviderUsage usage = new ProviderUsage();
            usage.ProviderId = Id;
            usage.ProviderName = DisplayName;
            usage.IsDetectedLocally = IsDetectedLocally();
            usage.SourceLabel = "cursor.com API";

            ProviderConfig cfg = settings != null ? settings.GetProviderConfig(Id) : null;
            string cookieVal = cfg != null ? (cfg.Token ?? "").Trim() : "";

            if (string.IsNullOrEmpty(cookieVal))
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Çerez Gerekli";
                usage.ErrorMessage = "Bağlantılar sekmesinden cursor.com WorkosCursorSessionToken değerini gir.";
                return usage;
            }

            string userId = "";
            string decoded = Uri.UnescapeDataString(cookieVal);
            int sep = decoded.IndexOf("::", StringComparison.Ordinal);
            if (sep > 0) userId = decoded.Substring(0, sep);

            try
            {
                string url = "https://cursor.com/api/usage" + (string.IsNullOrEmpty(userId) ? "" : ("?user=" + Uri.EscapeDataString(userId)));
                using (HttpRequestMessage req = new HttpRequestMessage(HttpMethod.Get, url))
                {
                    req.Headers.Add("Cookie", "WorkosCursorSessionToken=" + cookieVal);
                    req.Headers.Add("User-Agent", "AIUsageTray/2.0");

                    using (HttpResponseMessage resp = await HttpHelper.Shared.SendAsync(req))
                    {
                        string body = await resp.Content.ReadAsStringAsync();
                        if (!resp.IsSuccessStatusCode)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "HTTP " + (int)resp.StatusCode;
                            usage.ErrorMessage = "Cursor oturum çerezi geçersiz veya süresi dolmuş.";
                            return usage;
                        }

                        JavaScriptSerializer ser = new JavaScriptSerializer();
                        Dictionary<string, object> root = ser.Deserialize<Dictionary<string, object>>(body);
                        if (root != null)
                        {
                            DateTime? resetUtc = null;
                            string startMonth = HttpHelper.Str(root, "startOfMonth");
                            DateTime dt;
                            if (!string.IsNullOrEmpty(startMonth) && DateTime.TryParse(startMonth, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out dt))
                            {
                                resetUtc = dt.ToUniversalTime().AddMonths(1);
                            }

                            Dictionary<string, object> gpt4 = HttpHelper.Dict(root, "gpt-4");
                            if (gpt4 != null)
                            {
                                double? reqs = HttpHelper.Num(gpt4, "numRequests");
                                double? maxReqs = HttpHelper.Num(gpt4, "maxRequestUsage");
                                if (reqs.HasValue && maxReqs.HasValue && maxReqs.Value > 0)
                                {
                                    double util = (reqs.Value / maxReqs.Value) * 100.0;
                                    usage.Buckets.Add(new UsageBucket
                                    {
                                        ShortLabel = "Fast",
                                        Title = "Aylık Hızlı İstek",
                                        UtilizationPercent = Math.Max(0.0, Math.Min(100.0, util)),
                                        ResetsAtUtc = resetUtc,
                                        WindowTotalHours = 720.0,
                                        DetailText = string.Format("{0} / {1} istek", (int)reqs.Value, (int)maxReqs.Value),
                                        IsAvailable = true
                                    });
                                }
                            }
                        }

                        usage.IsConnected = usage.Buckets.Count > 0;
                        usage.StatusBadge = usage.IsConnected ? "Canlı" : "Veri Yok";
                        usage.LastUpdatedUtc = DateTime.UtcNow;
                        return usage;
                    }
                }
            }
            catch (Exception ex)
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Hata";
                usage.ErrorMessage = ex.Message;
                return usage;
            }
        }
    }

    // 5. OpenRouter (API Key -> openrouter.ai/api/v1/auth/key)
    public class OpenRouterUsageService : IUsageProvider
    {
        public string Id { get { return "openrouter"; } }
        public string DisplayName { get { return "OpenRouter"; } }
        public string Description { get { return L.Pick("Live credit limit, remaining balance, and daily/weekly spend via your OpenRouter API key.", "OpenRouter API key ile canlı kredi limiti, kalan bakiye ve günlük/haftalık harcama takibi."); } }
        public string TokenHint { get { return L.Pick("sk-or-v1-... OpenRouter API key", "sk-or-v1-... OpenRouter API anahtarı"); } }
        public bool SupportsAutoDetect { get { return false; } }
        public bool IsDetectedLocally() { return false; }

        public async Task<ProviderUsage> FetchUsageAsync(AppSettings settings)
        {
            ProviderUsage usage = new ProviderUsage();
            usage.ProviderId = Id;
            usage.ProviderName = DisplayName;
            usage.SourceLabel = "openrouter.ai API";

            ProviderConfig cfg = settings != null ? settings.GetProviderConfig(Id) : null;
            string apiKey = cfg != null ? (cfg.Token ?? "").Trim() : "";

            if (string.IsNullOrEmpty(apiKey))
            {
                usage.IsConnected = false;
                usage.StatusBadge = "API Key Gerekli";
                usage.ErrorMessage = "Bağlantılar sekmesinden OpenRouter API anahtarını gir.";
                return usage;
            }

            try
            {
                using (HttpRequestMessage req = new HttpRequestMessage(HttpMethod.Get, "https://openrouter.ai/api/v1/auth/key"))
                {
                    req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", apiKey);
                    req.Headers.Add("User-Agent", "AIUsageTray/2.0");

                    using (HttpResponseMessage resp = await HttpHelper.Shared.SendAsync(req))
                    {
                        string body = await resp.Content.ReadAsStringAsync();
                        if (!resp.IsSuccessStatusCode)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "HTTP " + (int)resp.StatusCode;
                            usage.ErrorMessage = "OpenRouter API anahtarı geçersiz.";
                            return usage;
                        }

                        JavaScriptSerializer ser = new JavaScriptSerializer();
                        Dictionary<string, object> root = ser.Deserialize<Dictionary<string, object>>(body);
                        Dictionary<string, object> data = HttpHelper.Dict(root, "data");
                        if (data != null)
                        {
                            object freeObj;
                            if (data.TryGetValue("is_free_tier", out freeObj) && freeObj is bool)
                            {
                                usage.PlanTag = ((bool)freeObj) ? "Free" : "Paid";
                            }

                            double? limit = HttpHelper.Num(data, "limit");
                            double? limitRem = HttpHelper.Num(data, "limit_remaining");
                            double? usedTotal = HttpHelper.Num(data, "usage");
                            double? usedDaily = HttpHelper.Num(data, "usage_daily");
                            double? usedWeekly = HttpHelper.Num(data, "usage_weekly");

                            if (limit.HasValue && limit.Value > 0 && limitRem.HasValue)
                            {
                                double util = (1.0 - (limitRem.Value / limit.Value)) * 100.0;
                                usage.Buckets.Add(new UsageBucket
                                {
                                    ShortLabel = "Lim",
                                    Title = "Kredi Limiti",
                                    UtilizationPercent = Math.Max(0.0, Math.Min(100.0, util)),
                                    DetailText = string.Format(CultureInfo.InvariantCulture, "${0:0.00} / ${1:0.00} kaldı", limitRem.Value, limit.Value),
                                    IsAvailable = true
                                });
                            }

                            List<string> parts = new List<string>();
                            if (usedDaily.HasValue) parts.Add(string.Format(CultureInfo.InvariantCulture, "Bugün: ${0:0.00}", usedDaily.Value));
                            if (usedWeekly.HasValue) parts.Add(string.Format(CultureInfo.InvariantCulture, "Hafta: ${0:0.00}", usedWeekly.Value));
                            if (usedTotal.HasValue && parts.Count == 0) parts.Add(string.Format(CultureInfo.InvariantCulture, "Toplam: ${0:0.00}", usedTotal.Value));
                            usage.ExtraSummary = string.Join(" · ", parts.ToArray());
                        }

                        usage.IsConnected = true;
                        usage.StatusBadge = "Canlı";
                        usage.LastUpdatedUtc = DateTime.UtcNow;
                        return usage;
                    }
                }
            }
            catch (Exception ex)
            {
                usage.IsConnected = false;
                usage.StatusBadge = "Hata";
                usage.ErrorMessage = ex.Message;
                return usage;
            }
        }
    }
}
