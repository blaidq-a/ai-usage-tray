using System;
using System.Collections.Generic;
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
    public interface IUsageProvider
    {
        string Id { get; }
        string DisplayName { get; }
        string Description { get; }
        string TokenHint { get; }
        bool SupportsAutoDetect { get; }
        bool IsDetectedLocally();
        Task<ProviderUsage> FetchUsageAsync(AppSettings settings);
    }

    public class ClaudeUsageService : IUsageProvider
    {
        private static readonly HttpClient Http = CreateHttpClient();
        private ProviderUsage _lastSuccess;
        private DateTime _rateLimitedUntilUtc = DateTime.MinValue;

        public string Id { get { return "claude"; } }
        public string DisplayName { get { return "Claude"; } }
        public string Description { get { return L.Pick("Live 5H, weekly, and model limits via Claude Code (~/.claude) or OAuth token, plus local token cost stats.", "Claude Code (~/.claude) veya OAuth token ile canlı 5 saatlik, haftalık, model bazlı limit ve yerel token maliyeti."); } }
        public string TokenHint { get { return L.Pick("Optional — reads ~/.claude/.credentials.json automatically if left empty", "Opsiyonel — boşsa ~/.claude/.credentials.json otomatik okunur"); } }
        public bool SupportsAutoDetect { get { return true; } }
        public bool IsDetectedLocally() { return LocalDetection.HasClaude(); }

        private static HttpClient CreateHttpClient()
        {
            try { ServicePointManager.SecurityProtocol |= SecurityProtocolType.Tls12; } catch { }
            HttpClient client = new HttpClient();
            client.Timeout = TimeSpan.FromSeconds(15);
            return client;
        }

        public async Task<ProviderUsage> FetchUsageAsync(AppSettings settings)
        {
            ProviderUsage usage = new ProviderUsage();
            usage.ProviderId = Id;
            usage.ProviderName = DisplayName;
            usage.IsDetectedLocally = IsDetectedLocally();
            if (settings == null || settings.ShowLocalStats)
            {
                usage.LocalStats = await Task.Run(delegate { return LocalUsageScanner.ScanClaude(); });
            }

            string sourceLabel;
            string detectedPlan;
            string token = ResolveCredentials(settings, out sourceLabel, out detectedPlan);
            usage.SourceLabel = sourceLabel;
            usage.PlanTag = detectedPlan; // Null if not truly present in credentials!

            if (string.IsNullOrEmpty(token))
            {
                usage.IsConnected = false;
                usage.StatusBadge = L.StatusDisplay("noauth");
                usage.ErrorMessage = L.Pick("No Claude session found. Run 'claude' to sign in or paste an OAuth token in Connections.", "Claude oturumu bulunamadı. Terminalde 'claude' ile giriş yap veya Bağlantılar sekmesinden token gir.");
                return usage;
            }

            if (DateTime.UtcNow < _rateLimitedUntilUtc && _lastSuccess != null)
            {
                ProviderUsage cached = CloneUsage(_lastSuccess);
                cached.LocalStats = usage.LocalStats;
                if (!string.IsNullOrEmpty(detectedPlan)) cached.PlanTag = detectedPlan;
                int waitSec = Math.Max(1, (int)(_rateLimitedUntilUtc - DateTime.UtcNow).TotalSeconds);
                cached.StatusBadge = L.StatusDisplay("cache");
                cached.ErrorMessage = string.Format(L.Pick("Rate limited — retrying in {0}s.", "Hız sınırı — {0}sn sonra tekrar denenecek."), waitSec);
                return cached;
            }

            try
            {
                using (HttpRequestMessage req = new HttpRequestMessage(HttpMethod.Get, "https://api.anthropic.com/api/oauth/usage"))
                {
                    req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
                    req.Headers.Add("anthropic-beta", "oauth-2025-04-20");
                    req.Headers.Add("User-Agent", "AIUsageTray/2.0");
                    req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));

                    using (HttpResponseMessage resp = await Http.SendAsync(req))
                    {
                        string body = await resp.Content.ReadAsStringAsync();

                        if (resp.StatusCode == (HttpStatusCode)429)
                        {
                            _rateLimitedUntilUtc = DateTime.UtcNow.AddMinutes(3);
                            if (_lastSuccess != null)
                            {
                                ProviderUsage cached = CloneUsage(_lastSuccess);
                                cached.LocalStats = usage.LocalStats;
                                cached.StatusBadge = L.StatusDisplay("ratelimit");
                                cached.ErrorMessage = L.Pick("Anthropic returned 429; keeping cached data (retrying in 3m).", "Anthropic 429 döndü, son veri korunuyor (3 dk sonra yenilenecek).");
                                return cached;
                            }
                            usage.IsConnected = false;
                            usage.StatusBadge = L.StatusDisplay("ratelimit");
                            usage.ErrorMessage = L.Pick("Too many requests (429). Will retry automatically shortly.", "Çok sık istek atıldı (429). Birkaç dakika sonra otomatik yenilenecek.");
                            return usage;
                        }

                        if (resp.StatusCode == HttpStatusCode.Unauthorized || resp.StatusCode == HttpStatusCode.Forbidden)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = L.StatusDisplay("expired");
                            usage.ErrorMessage = L.Pick("Token expired. Run 'claude' in terminal to refresh your session.", "Token süresi dolmuş. Terminalde 'claude' çalıştırarak oturumu yenile.");
                            return usage;
                        }

                        if (!resp.IsSuccessStatusCode)
                        {
                            usage.IsConnected = false;
                            usage.StatusBadge = "HTTP " + (int)resp.StatusCode;
                            usage.ErrorMessage = L.Pick("Claude API error: ", "Claude API yanıt vermedi: ") + resp.ReasonPhrase;
                            return usage;
                        }

                        ParseUsagePayload(body, usage);
                        usage.IsConnected = true;
                        usage.StatusBadge = L.StatusDisplay("live");
                        usage.LastUpdatedUtc = DateTime.UtcNow;
                        usage.ErrorMessage = "";
                        _lastSuccess = CloneUsage(usage);
                        return usage;
                    }
                }
            }
            catch (Exception ex)
            {
                if (_lastSuccess != null)
                {
                    ProviderUsage cached = CloneUsage(_lastSuccess);
                    cached.LocalStats = usage.LocalStats;
                    cached.StatusBadge = L.StatusDisplay("cache");
                    cached.ErrorMessage = L.Pick("Network error: ", "Bağlantı hatası: ") + ex.Message;
                    return cached;
                }
                usage.IsConnected = false;
                usage.StatusBadge = L.StatusDisplay("error");
                usage.ErrorMessage = ex.Message;
                return usage;
            }
        }

        private string ResolveCredentials(AppSettings settings, out string sourceLabel, out string planTag)
        {
            planTag = null;
            ProviderConfig cfg = settings != null ? settings.GetProviderConfig(Id) : null;
            if (cfg != null && !string.IsNullOrWhiteSpace(cfg.Token))
            {
                sourceLabel = "Manuel Token";
                planTag = TryReadLocalPlanOnly();
                return cfg.Token.Trim();
            }

            string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            string[] paths = new string[]
            {
                Path.Combine(home, ".claude", ".credentials.json"),
                Path.Combine(home, ".claude", "credentials.json")
            };

            foreach (string path in paths)
            {
                try
                {
                    if (!File.Exists(path)) continue;
                    string json = File.ReadAllText(path, Encoding.UTF8);
                    JavaScriptSerializer serializer = new JavaScriptSerializer();
                    Dictionary<string, object> root = serializer.Deserialize<Dictionary<string, object>>(json);
                    if (root == null) continue;

                    string token = null;
                    string subType = null;
                    string tier = null;

                    object oauthObj;
                    if (root.TryGetValue("claudeAiOauth", out oauthObj))
                    {
                        Dictionary<string, object> oauthDict = oauthObj as Dictionary<string, object>;
                        if (oauthDict != null)
                        {
                            token = TryGetString(oauthDict, "accessToken") ?? TryGetString(oauthDict, "access_token");
                            subType = TryGetString(oauthDict, "subscriptionType");
                            tier = TryGetString(oauthDict, "rateLimitTier");
                        }
                    }

                    if (string.IsNullOrEmpty(token))
                    {
                        token = TryGetString(root, "accessToken") ?? TryGetString(root, "access_token") ?? TryGetString(root, "oauth_token");
                    }

                    planTag = FormatClaudePlan(subType, tier);
                    if (string.IsNullOrEmpty(planTag))
                    {
                        planTag = TryReadPlanFromClaudeJson(home);
                    }

                    if (!string.IsNullOrEmpty(token))
                    {
                        sourceLabel = "~/.claude/.credentials.json";
                        return token;
                    }
                }
                catch { }
            }

            sourceLabel = "Bulunamadı";
            return null;
        }

        private string TryReadLocalPlanOnly()
        {
            string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            string credPath = Path.Combine(home, ".claude", ".credentials.json");
            try
            {
                if (File.Exists(credPath))
                {
                    JavaScriptSerializer s = new JavaScriptSerializer();
                    Dictionary<string, object> root = s.Deserialize<Dictionary<string, object>>(File.ReadAllText(credPath, Encoding.UTF8));
                    object oauthObj;
                    if (root != null && root.TryGetValue("claudeAiOauth", out oauthObj))
                    {
                        Dictionary<string, object> d = oauthObj as Dictionary<string, object>;
                        if (d != null)
                        {
                            string p = FormatClaudePlan(TryGetString(d, "subscriptionType"), TryGetString(d, "rateLimitTier"));
                            if (!string.IsNullOrEmpty(p)) return p;
                        }
                    }
                }
            }
            catch { }
            return TryReadPlanFromClaudeJson(home);
        }

        private string TryReadPlanFromClaudeJson(string home)
        {
            try
            {
                string path = Path.Combine(home, ".claude.json");
                if (!File.Exists(path)) return null;
                JavaScriptSerializer s = new JavaScriptSerializer();
                Dictionary<string, object> root = s.Deserialize<Dictionary<string, object>>(File.ReadAllText(path, Encoding.UTF8));
                object accObj;
                if (root != null && root.TryGetValue("oauthAccount", out accObj))
                {
                    Dictionary<string, object> d = accObj as Dictionary<string, object>;
                    if (d != null)
                    {
                        string orgTier = TryGetString(d, "organizationRateLimitTier");
                        string billing = TryGetString(d, "billingType");
                        return FormatClaudePlan(billing, orgTier);
                    }
                }
            }
            catch { }
            return null;
        }

        private string FormatClaudePlan(string subType, string tier)
        {
            string t = (tier ?? "").ToLowerInvariant();
            string s = (subType ?? "").ToLowerInvariant();

            if (t.Contains("max_20x")) return "Max 20x";
            if (t.Contains("max_5x")) return "Max 5x";
            if (t.Contains("max") || s == "max") return "Max";
            if (t.Contains("pro") || s == "pro") return "Pro";
            if (t.Contains("team") || s == "team") return "Team";
            if (t.Contains("enterprise") || s == "enterprise") return "Enterprise";
            if (s == "free") return "Free";
            return null;
        }

        private void ParseUsagePayload(string json, ProviderUsage usage)
        {
            usage.Buckets.Clear();
            JavaScriptSerializer serializer = new JavaScriptSerializer();
            Dictionary<string, object> root = serializer.Deserialize<Dictionary<string, object>>(json);
            if (root == null) return;

            UsageBucket fiveHour = ParseBucket(root, "five_hour", "5H", "5 Saatlik Oturum", 5.0);
            if (fiveHour != null) usage.Buckets.Add(fiveHour);

            UsageBucket weekly = ParseBucket(root, "seven_day", "WK", "Haftalık Limit", 168.0);
            if (weekly != null) usage.Buckets.Add(weekly);

            UsageBucket sonnet = ParseBucket(root, "seven_day_sonnet", "SN", "Haftalık Sonnet", 168.0);
            if (sonnet != null && sonnet.IsAvailable) usage.Buckets.Add(sonnet);

            UsageBucket opus = ParseBucket(root, "seven_day_opus", "OP", "Haftalık Opus", 168.0);
            if (opus != null && opus.IsAvailable) usage.Buckets.Add(opus);

            // Extra usage (pay-as-you-go overage) if present
            object extraObj;
            if (root.TryGetValue("extra_usage", out extraObj) && extraObj != null)
            {
                Dictionary<string, object> ed = extraObj as Dictionary<string, object>;
                if (ed != null)
                {
                    object isEnabledObj;
                    bool enabled = ed.TryGetValue("is_enabled", out isEnabledObj) && isEnabledObj is bool && (bool)isEnabledObj;
                    if (enabled)
                    {
                        double? usedCredits = TryGetDouble(ed, "used_credits");
                        double? monthlyLimit = TryGetDouble(ed, "monthly_limit");
                        if (usedCredits.HasValue && monthlyLimit.HasValue && monthlyLimit.Value > 0)
                        {
                            double pct = (usedCredits.Value / monthlyLimit.Value) * 100.0;
                            usage.Buckets.Add(new UsageBucket
                            {
                                ShortLabel = "EX",
                                Title = "Ek Kullanım",
                                UtilizationPercent = Math.Max(0.0, Math.Min(100.0, pct)),
                                WindowTotalHours = 720.0,
                                DetailText = string.Format(CultureInfo.InvariantCulture, "${0:0.00} / ${1:0.00}", usedCredits.Value / 100.0, monthlyLimit.Value / 100.0),
                                IsAvailable = true
                            });
                        }
                    }
                }
            }
        }

        private UsageBucket ParseBucket(Dictionary<string, object> root, string key, string shortLabel, string title, double windowHours)
        {
            object obj;
            if (!root.TryGetValue(key, out obj) || obj == null) return null;

            Dictionary<string, object> dict = obj as Dictionary<string, object>;
            if (dict == null) return null;

            double? util = TryGetDouble(dict, "utilization");
            if (!util.HasValue) return null;

            DateTime? resetsAt = null;
            string resetStr = TryGetString(dict, "resets_at");
            if (!string.IsNullOrEmpty(resetStr))
            {
                DateTime dt;
                if (DateTime.TryParse(resetStr, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out dt))
                {
                    resetsAt = dt.ToUniversalTime();
                }
            }

            return new UsageBucket
            {
                ShortLabel = shortLabel,
                Title = title,
                WindowTotalHours = windowHours,
                UtilizationPercent = Math.Max(0.0, Math.Min(100.0, util.Value)),
                ResetsAtUtc = resetsAt,
                IsAvailable = true
            };
        }

        private double? TryGetDouble(Dictionary<string, object> dict, string key)
        {
            object val;
            if (dict.TryGetValue(key, out val) && val != null)
            {
                double parsed;
                if (double.TryParse(Convert.ToString(val, CultureInfo.InvariantCulture), NumberStyles.Any, CultureInfo.InvariantCulture, out parsed))
                {
                    return parsed;
                }
            }
            return null;
        }

        private string TryGetString(Dictionary<string, object> dict, string key)
        {
            object val;
            if (dict.TryGetValue(key, out val) && val != null) return val.ToString();
            return null;
        }

        private ProviderUsage CloneUsage(ProviderUsage src)
        {
            ProviderUsage copy = new ProviderUsage();
            copy.ProviderId = src.ProviderId;
            copy.ProviderName = src.ProviderName;
            copy.PlanTag = src.PlanTag;
            copy.IsDetectedLocally = src.IsDetectedLocally;
            copy.IsConnected = src.IsConnected;
            copy.StatusBadge = src.StatusBadge;
            copy.SourceLabel = src.SourceLabel;
            copy.AccountLabel = src.AccountLabel;
            copy.ExtraSummary = src.ExtraSummary;
            copy.ErrorMessage = src.ErrorMessage;
            copy.LastUpdatedUtc = src.LastUpdatedUtc;
            copy.LocalStats = src.LocalStats;
            for (int i = 0; i < src.Buckets.Count; i++)
            {
                UsageBucket b = src.Buckets[i];
                copy.Buckets.Add(new UsageBucket
                {
                    ShortLabel = b.ShortLabel,
                    Title = b.Title,
                    WindowTotalHours = b.WindowTotalHours,
                    UtilizationPercent = b.UtilizationPercent,
                    ResetsAtUtc = b.ResetsAtUtc,
                    DetailText = b.DetailText,
                    IsAvailable = b.IsAvailable
                });
            }
            return copy;
        }
    }
}
