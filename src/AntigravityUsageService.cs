using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text.RegularExpressions;
using System.Threading.Tasks;

namespace AIUsageTray
{
    // Antigravity kotası: resmi `agy` CLI'nın belgelenmiş `agy -p "/usage"` komutu
    // görünmez ConPTY üzerinden (sıfır siyah konsol flash'ı) okunur.
    public class AntigravityUsageService : IUsageProvider
    {
        private ProviderUsage _rawLastSuccess;

        public string Id { get { return "antigravity"; } }
        public string DisplayName { get { return "Antigravity"; } }
        public string Description { get { return L.Pick("5H & weekly quotas for Gemini and Claude/GPT model groups via the official agy CLI. No token needed.", "Resmi Antigravity CLI (agy) üzerinden Gemini ve Claude/GPT gruplarının 5 saatlik ve haftalık kotası. Token gerekmez."); } }
        public string TokenHint { get { return L.Pick("Not required — uses your agy CLI session automatically", "Gerekmez — agy CLI oturumu otomatik kullanılır"); } }
        public bool SupportsAutoDetect { get { return true; } }
        public bool IsDetectedLocally() { return LocalDetection.HasAntigravity() || FindAgyPath() != null; }

        public static string FindAgyPath()
        {
            try
            {
                string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                string p = Path.Combine(local, "agy", "bin", "agy.exe");
                if (File.Exists(p)) return p;

                string pathEnv = Environment.GetEnvironmentVariable("PATH") ?? "";
                foreach (string dir in pathEnv.Split(';'))
                {
                    if (string.IsNullOrWhiteSpace(dir)) continue;
                    try
                    {
                        string c = Path.Combine(dir.Trim(), "agy.exe");
                        if (File.Exists(c)) return c;
                    }
                    catch { }
                }
            }
            catch { }
            return null;
        }

        public async Task<ProviderUsage> FetchUsageAsync(AppSettings settings)
        {
            LocalUsageStats activity = await Task.Run(delegate { return LocalUsageScanner.ScanAntigravityActivity(); });

            string agy = FindAgyPath();
            if (agy != null)
            {
                string error;
                string output = await Task.Run(delegate
                {
                    return HiddenProcessRunner.RunSilent(agy, "-p \"/usage\" --print-timeout 25s", 35000, out error);
                });

                ProviderUsage parsed = ParseUsageOutput(output);
                if (parsed != null)
                {
                    parsed.LocalStats = activity;
                    _rawLastSuccess = parsed;
                    return ApplyGroupFilters(parsed, settings);
                }

                if (_rawLastSuccess != null)
                {
                    ProviderUsage cached = ApplyGroupFilters(_rawLastSuccess, settings);
                    cached.LocalStats = activity;
                    cached.StatusBadge = L.StatusDisplay("cache");
                    cached.ErrorMessage = L.Pick("Could not refresh agy /usage. Showing last cached data.", "agy /usage okunamadı. Son başarılı veri gösteriliyor.");
                    return cached;
                }
            }

            ProviderUsage hybrid = BuildHybridUsage(settings, agy != null);
            hybrid.LocalStats = activity;
            return hybrid;
        }

        public ProviderUsage GetLocalUsage(AppSettings settings)
        {
            if (_rawLastSuccess != null)
            {
                return ApplyGroupFilters(_rawLastSuccess, settings);
            }
            return BuildHybridUsage(settings, FindAgyPath() != null);
        }

        private ProviderUsage ApplyGroupFilters(ProviderUsage raw, AppSettings settings)
        {
            ProviderUsage filtered = new ProviderUsage();
            filtered.ProviderId = raw.ProviderId;
            filtered.ProviderName = raw.ProviderName;
            filtered.PlanTag = raw.PlanTag;
            filtered.IsDetectedLocally = raw.IsDetectedLocally;
            filtered.IsConnected = raw.IsConnected;
            filtered.StatusBadge = raw.IsConnected ? L.StatusDisplay("live") : raw.StatusBadge;
            filtered.SourceLabel = raw.SourceLabel;
            filtered.AccountLabel = raw.AccountLabel;
            filtered.ExtraSummary = raw.ExtraSummary;
            filtered.ErrorMessage = raw.ErrorMessage;
            filtered.LastUpdatedUtc = raw.LastUpdatedUtc;
            filtered.LocalStats = raw.LocalStats;

            bool showGemini = settings == null || settings.AntigravityShowGemini;
            bool showClaudeGpt = settings == null || settings.AntigravityShowClaudeGpt;

            for (int i = 0; i < raw.Buckets.Count; i++)
            {
                UsageBucket b = raw.Buckets[i];
                if (b == null) continue;
                string g = (b.GroupLabel ?? "").ToLowerInvariant();
                if (g.Contains("gemini") && !showGemini) continue;
                if ((g.Contains("claude") || g.Contains("gpt")) && !showClaudeGpt) continue;
                filtered.Buckets.Add(new UsageBucket
                {
                    GroupLabel = L.GroupDisplay(b.GroupLabel),
                    ShortLabel = b.ShortLabel,
                    Title = b.Title,
                    UtilizationPercent = b.UtilizationPercent,
                    ResetsAtUtc = b.ResetsAtUtc,
                    WindowTotalHours = b.WindowTotalHours,
                    DetailText = b.DetailText,
                    IsAvailable = b.IsAvailable
                });
            }

            if (filtered.Buckets.Count == 0 && raw.Buckets.Count > 0)
            {
                filtered.ErrorMessage = L.Pick("All Antigravity model groups are hidden. Enable at least one in details (▾) or Settings.", "Tüm Antigravity model grupları gizli. Detaydan (▾) veya Ayarlar'dan en az birini aç.");
            }

            return filtered;
        }

        private ProviderUsage ParseUsageOutput(string output)
        {
            if (string.IsNullOrWhiteSpace(output)) return null;

            ProviderUsage usage = new ProviderUsage();
            usage.ProviderId = Id;
            usage.ProviderName = DisplayName;
            usage.PlanTag = null;
            usage.IsDetectedLocally = true;
            usage.IsConnected = true;
            usage.StatusBadge = L.StatusDisplay("live");
            usage.SourceLabel = "agy CLI (/usage)";
            usage.LastUpdatedUtc = DateTime.UtcNow;

            List<UsageBucket> geminiBuckets = new List<UsageBucket>();
            List<UsageBucket> claudeGptBuckets = new List<UsageBucket>();
            List<UsageBucket> otherBuckets = new List<UsageBucket>();

            string[] lines = output.Split(new char[] { '\n', '\r' }, StringSplitOptions.RemoveEmptyEntries);
            for (int i = 0; i < lines.Length; i++)
            {
                string line = lines[i].Trim();
                if (string.IsNullOrEmpty(line)) continue;

                string[] parts = line.IndexOf('\t') >= 0
                    ? line.Split('\t')
                    : Regex.Split(line, @"\s{2,}");
                if (parts.Length < 3) continue;

                string group = parts[0].Trim();
                string metric = parts[1].Trim();
                string pctStr = parts[2].Trim().Replace("%", "");
                double remaining;
                if (!double.TryParse(pctStr, NumberStyles.Any, CultureInfo.InvariantCulture, out remaining)) continue;
                remaining = Math.Max(0.0, Math.Min(100.0, remaining));

                DateTime? reset = null;
                if (parts.Length >= 4)
                {
                    DateTime dt;
                    if (DateTime.TryParse(parts[3].Trim(), CultureInfo.InvariantCulture,
                        DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out dt))
                    {
                        reset = dt.ToUniversalTime();
                    }
                }

                string lower = metric.ToLowerInvariant();
                bool weekly = lower.Contains("weekly");
                bool fiveHour = lower.Contains("five") || lower.Contains("5 hour") || lower.Contains("5-hour");
                if (!weekly && !fiveHour) continue;

                string friendly = FriendlyGroup(group);
                UsageBucket bucket = new UsageBucket
                {
                    GroupLabel = friendly,
                    ShortLabel = fiveHour ? "5H" : "WK",
                    Title = friendly + (fiveHour ? " · 5 Saatlik" : " · Haftalık"),
                    UtilizationPercent = 100.0 - remaining,
                    ResetsAtUtc = reset,
                    WindowTotalHours = fiveHour ? 5.0 : 168.0,
                    IsAvailable = true
                };

                string gl = group.ToLowerInvariant();
                if (gl.Contains("gemini")) geminiBuckets.Add(bucket);
                else if (gl.Contains("claude") || gl.Contains("gpt")) claudeGptBuckets.Add(bucket);
                else otherBuckets.Add(bucket);
            }

            // Consistent order inside each group: 5H first, WK second (matching Claude card!)
            SortFiveHourFirst(geminiBuckets);
            SortFiveHourFirst(claudeGptBuckets);
            SortFiveHourFirst(otherBuckets);

            usage.Buckets.AddRange(geminiBuckets);
            usage.Buckets.AddRange(claudeGptBuckets);
            usage.Buckets.AddRange(otherBuckets);

            return usage.Buckets.Count > 0 ? usage : null;
        }

        private static void SortFiveHourFirst(List<UsageBucket> list)
        {
            list.Sort(delegate(UsageBucket a, UsageBucket b)
            {
                int ra = a.ShortLabel == "5H" ? 0 : 1;
                int rb = b.ShortLabel == "5H" ? 0 : 1;
                return ra.CompareTo(rb);
            });
        }

        private static string FriendlyGroup(string raw)
        {
            string l = (raw ?? "").ToLowerInvariant();
            if (l.Contains("gemini")) return "Gemini modelleri";
            if (l.Contains("claude") || l.Contains("gpt")) return "Claude ve GPT modelleri";
            return raw;
        }

        private ProviderUsage BuildHybridUsage(AppSettings settings, bool agyInstalled)
        {
            ProviderUsage usage = new ProviderUsage();
            usage.ProviderId = Id;
            usage.ProviderName = DisplayName;
            usage.PlanTag = null;
            usage.IsDetectedLocally = IsDetectedLocally();
            usage.LastUpdatedUtc = DateTime.UtcNow;

            if (settings == null || !settings.AntigravityHasManualData)
            {
                usage.IsConnected = false;
                usage.StatusBadge = agyInstalled ? L.StatusDisplay("agy_login") : L.StatusDisplay("agy_missing");
                usage.SourceLabel = agyInstalled ? L.Pick("agy CLI found", "agy CLI bulundu") : L.Pick("Antigravity CLI required", "Antigravity CLI gerekli");
                usage.ErrorMessage = agyInstalled
                    ? L.Pick("Could not read quota from agy. Run 'agy' in terminal to sign in with Google.", "agy kotayı okuyamadı. Terminalde 'agy' çalıştırıp Google ile giriş yap (Ayarlar > Bağlantılar'da buton var).")
                    : L.Pick("Install Antigravity CLI (agy) to fetch quotas automatically: antigravity.google", "Kotayı otomatik okumak için Antigravity CLI (agy) kurulu olmalı: antigravity.google");
                return usage;
            }

            usage.IsConnected = true;
            usage.StatusBadge = L.StatusDisplay("manual");
            DateTime? syncedAt = ParseUtcIso(settings.AntigravityLastSyncedIso);
            usage.SourceLabel = syncedAt.HasValue
                ? (L.Pick("Manual sync (", "Manuel senkron (") + syncedAt.Value.ToLocalTime().ToString("HH:mm") + ")")
                : L.Pick("Manual sync", "Manuel senkron");

            DateTime? fiveHourReset = ParseUtcIso(settings.AntigravityFiveHourResetIso);
            double fiveHourRem = ClampPercent(settings.AntigravityFiveHourRemaining);
            if (fiveHourReset.HasValue && fiveHourReset.Value <= DateTime.UtcNow)
            {
                fiveHourRem = 100.0;
                settings.AntigravityFiveHourRemaining = 100.0;
                settings.AntigravityFiveHourResetIso = "";
                fiveHourReset = null;
            }
            usage.Buckets.Add(new UsageBucket
            {
                ShortLabel = "5H", Title = "5 Saatlik Pencere",
                UtilizationPercent = 100.0 - fiveHourRem, ResetsAtUtc = fiveHourReset,
                WindowTotalHours = 5.0, IsAvailable = true
            });

            DateTime? weeklyReset = ParseUtcIso(settings.AntigravityWeeklyResetIso);
            double weeklyRem = ClampPercent(settings.AntigravityWeeklyRemaining);
            if (weeklyReset.HasValue && weeklyReset.Value <= DateTime.UtcNow)
            {
                weeklyRem = 100.0;
                settings.AntigravityWeeklyRemaining = 100.0;
                settings.AntigravityWeeklyResetIso = "";
                weeklyReset = null;
            }
            usage.Buckets.Add(new UsageBucket
            {
                ShortLabel = "WK", Title = "Haftalık Limit",
                UtilizationPercent = 100.0 - weeklyRem, ResetsAtUtc = weeklyReset,
                WindowTotalHours = 168.0, IsAvailable = true
            });

            return usage;
        }

        public void UpdateManualRemaining(
            AppSettings settings,
            double fiveHourRemainingPercent,
            int? fiveHourResetInMinutes,
            double weeklyRemainingPercent,
            int? weeklyResetInHours)
        {
            settings.AntigravityHasManualData = true;
            settings.AntigravityFiveHourRemaining = ClampPercent(fiveHourRemainingPercent);
            if (fiveHourResetInMinutes.HasValue)
            {
                settings.AntigravityFiveHourResetIso = fiveHourResetInMinutes.Value <= 0
                    ? "" : DateTime.UtcNow.AddMinutes(fiveHourResetInMinutes.Value).ToString("o", CultureInfo.InvariantCulture);
            }
            settings.AntigravityWeeklyRemaining = ClampPercent(weeklyRemainingPercent);
            if (weeklyResetInHours.HasValue)
            {
                settings.AntigravityWeeklyResetIso = weeklyResetInHours.Value <= 0
                    ? "" : DateTime.UtcNow.AddHours(weeklyResetInHours.Value).ToString("o", CultureInfo.InvariantCulture);
            }
            settings.AntigravityLastSyncedIso = DateTime.UtcNow.ToString("o", CultureInfo.InvariantCulture);
            SettingsStore.Save(settings);
        }

        private DateTime? ParseUtcIso(string iso)
        {
            if (string.IsNullOrWhiteSpace(iso)) return null;
            DateTime dt;
            if (DateTime.TryParse(iso, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out dt))
                return dt.ToUniversalTime();
            return null;
        }

        private double ClampPercent(double val)
        {
            if (val < 0.0) return 0.0;
            if (val > 100.0) return 100.0;
            return val;
        }
    }
}
