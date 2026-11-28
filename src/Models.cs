using System;
using System.Collections.Generic;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Web.Script.Serialization;
using Microsoft.Win32;

namespace AIUsageTray
{
    public class UsageBucket
    {
        public string GroupLabel { get; set; }
        public string ShortLabel { get; set; }
        public string Title { get; set; }
        public double UtilizationPercent { get; set; }
        public DateTime? ResetsAtUtc { get; set; }
        public double WindowTotalHours { get; set; }
        public string DetailText { get; set; }
        public bool IsAvailable { get; set; }

        public double RemainingPercent
        {
            get
            {
                double rem = 100.0 - UtilizationPercent;
                if (rem < 0.0) return 0.0;
                if (rem > 100.0) return 100.0;
                return rem;
            }
        }

        public double? RemainingTimeFraction()
        {
            if (!ResetsAtUtc.HasValue || WindowTotalHours <= 0) return null;
            TimeSpan rem = ResetsAtUtc.Value - DateTime.UtcNow;
            if (rem.TotalHours <= 0) return 0.0;
            double frac = rem.TotalHours / WindowTotalHours;
            if (frac < 0.0) frac = 0.0;
            if (frac > 1.0) frac = 1.0;
            return frac;
        }

        public string FormatPaceWarning()
        {
            if (!IsAvailable || !ResetsAtUtc.HasValue || WindowTotalHours <= 0) return null;
            if (UtilizationPercent < 8.0 || RemainingPercent <= 0.5) return null;

            TimeSpan remTime = ResetsAtUtc.Value - DateTime.UtcNow;
            if (remTime.TotalMinutes <= 5) return null;

            double elapsedHours = WindowTotalHours - remTime.TotalHours;
            if (elapsedHours < 0.15) return null;

            double burnPerHour = UtilizationPercent / elapsedHours;
            if (burnPerHour <= 0.01) return null;

            double hoursUntilEmpty = RemainingPercent / burnPerHour;
            if (hoursUntilEmpty < remTime.TotalHours * 0.92)
            {
                TimeSpan eta = TimeSpan.FromHours(hoursUntilEmpty);
                string dur = L.FormatDuration(eta);
                return L.IsTr
                    ? ("bu hızla " + dur + " içinde biter")
                    : ("runs out in " + dur + " at this pace");
            }
            return null;
        }

        public string FormatResetCountdown(bool includeClock)
        {
            if (!ResetsAtUtc.HasValue) return "";
            TimeSpan diff = ResetsAtUtc.Value - DateTime.UtcNow;
            if (diff.TotalSeconds <= 0) return L.Pick("reset", "yenilendi");

            string dur = L.IsTr
                ? (L.FormatDuration(diff) + " sonra yenilenir")
                : ("resets in " + L.FormatDuration(diff));
            if (!includeClock) return dur;

            string clock = L.FormatClock(ResetsAtUtc.Value.ToLocalTime());
            return dur + " · " + clock;
        }

        public string FormatShortCountdown()
        {
            if (!ResetsAtUtc.HasValue) return "--";
            TimeSpan diff = ResetsAtUtc.Value - DateTime.UtcNow;
            if (diff.TotalSeconds <= 0) return L.Pick("0m", "0dk");
            return L.FormatDuration(diff);
        }

        public static string FormatDuration(TimeSpan diff)
        {
            return L.FormatDuration(diff);
        }
    }

    public class DailyStat
    {
        public DateTime DateLocal { get; set; }
        public long Tokens { get; set; }
        public double CostUsd { get; set; }
        public int Events { get; set; }
    }

    public class ModelBreakdown
    {
        public string ModelName { get; set; }
        public long Tokens { get; set; }
        public double CostUsd { get; set; }
    }

    public class LocalUsageStats
    {
        public bool HasData { get; set; }
        public bool IsTokenBased { get; set; }
        public long TodayTokens { get; set; }
        public double TodayCostUsd { get; set; }
        public long WeekTokens { get; set; }
        public double WeekCostUsd { get; set; }
        public int TodayEvents { get; set; }
        public int WeekEvents { get; set; }
        public List<DailyStat> Last7Days { get; set; }
        public List<ModelBreakdown> TopModels { get; set; }

        public LocalUsageStats()
        {
            Last7Days = new List<DailyStat>();
            TopModels = new List<ModelBreakdown>();
        }

        public static string FormatTokens(long tokens)
        {
            if (tokens >= 1000000000L) return string.Format(System.Globalization.CultureInfo.InvariantCulture, "{0:0.00}B", tokens / 1000000000.0);
            if (tokens >= 1000000L) return string.Format(System.Globalization.CultureInfo.InvariantCulture, "{0:0.00}M", tokens / 1000000.0);
            if (tokens >= 1000L) return string.Format(System.Globalization.CultureInfo.InvariantCulture, "{0:0.#}K", tokens / 1000.0);
            return tokens.ToString();
        }

        public static string FormatUsd(double usd)
        {
            if (usd >= 100.0) return string.Format(System.Globalization.CultureInfo.InvariantCulture, "${0:0.0}", usd);
            return string.Format(System.Globalization.CultureInfo.InvariantCulture, "${0:0.00}", usd);
        }
    }

    public class ProviderUsage
    {
        public string ProviderId { get; set; }
        public string ProviderName { get; set; }
        // Only populated when genuinely detected from API or credentials (never hardcoded!)
        public string PlanTag { get; set; }
        public bool IsDetectedLocally { get; set; }
        public bool IsConnected { get; set; }
        public string StatusBadge { get; set; }
        public string SourceLabel { get; set; }
        public string AccountLabel { get; set; }
        public string ExtraSummary { get; set; }
        public string ErrorMessage { get; set; }
        public DateTime? LastUpdatedUtc { get; set; }
        public List<UsageBucket> Buckets { get; set; }
        public LocalUsageStats LocalStats { get; set; }

        public ProviderUsage()
        {
            Buckets = new List<UsageBucket>();
        }

        public UsageBucket PrimaryBucket()
        {
            if (Buckets == null) return null;
            for (int i = 0; i < Buckets.Count; i++)
            {
                if (Buckets[i] != null && Buckets[i].IsAvailable)
                {
                    return Buckets[i];
                }
            }
            return null;
        }

        public double? MostCriticalRemainingPercent()
        {
            if (Buckets == null) return null;
            double? min = null;
            for (int i = 0; i < Buckets.Count; i++)
            {
                UsageBucket b = Buckets[i];
                if (b != null && b.IsAvailable)
                {
                    if (!min.HasValue || b.RemainingPercent < min.Value)
                    {
                        min = b.RemainingPercent;
                    }
                }
            }
            return min;
        }
    }

    public class ProviderConfig
    {
        public string Id { get; set; }
        public bool Enabled { get; set; }
        public string Token { get; set; }

        public ProviderConfig()
        {
            Id = "";
            Enabled = false;
            Token = "";
        }
    }

    public class AppSettings
    {
        // "en" (default) | "tr"
        public string Language { get; set; }
        public int RefreshIntervalMinutes { get; set; }
        public bool ShowUsedInsteadOfRemaining { get; set; }
        public bool CompactMode { get; set; }
        public bool ShowPaceMarkers { get; set; }
        public bool ShowPaceWarnings { get; set; }
        public bool ShowLocalStats { get; set; }
        public bool ShowClockInReset { get; set; }
        public bool StartWithWindows { get; set; }
        public bool EnableGlobalHotkey { get; set; }
        // "charcoal" | "oled" | "glass"
        public string ThemeMode { get; set; }

        // Notifications & Tray Icon
        public bool NotifyLowLimit { get; set; }
        public int LowLimitThresholdPercent { get; set; }
        public bool NotifyOnReset { get; set; }
        // "lowest" | "claude" | "dual" | "dot"
        public string TrayIconMode { get; set; }

        // Provider list in display order
        public List<ProviderConfig> Providers { get; set; }

        // Antigravity model group visibility toggles
        public bool AntigravityShowGemini { get; set; }
        public bool AntigravityShowClaudeGpt { get; set; }

        // Antigravity manual/hybrid fallback state
        public bool AntigravityHasManualData { get; set; }
        public double AntigravityFiveHourRemaining { get; set; }
        public string AntigravityFiveHourResetIso { get; set; }
        public double AntigravityWeeklyRemaining { get; set; }
        public string AntigravityWeeklyResetIso { get; set; }
        public string AntigravityLastSyncedIso { get; set; }

        // Legacy fields kept for smooth migration from v1/v2
        public string ManualClaudeToken { get; set; }
        public string AntigravityOAuthToken { get; set; }

        public AppSettings()
        {
            Language = "en";
            RefreshIntervalMinutes = 5;
            ShowUsedInsteadOfRemaining = false;
            CompactMode = false;
            ShowPaceMarkers = true;
            ShowPaceWarnings = true;
            ShowLocalStats = true;
            ShowClockInReset = true;
            StartWithWindows = false;
            EnableGlobalHotkey = true;
            ThemeMode = "charcoal";

            NotifyLowLimit = true;
            LowLimitThresholdPercent = 15;
            NotifyOnReset = false;
            TrayIconMode = "lowest";

            Providers = new List<ProviderConfig>();
            AntigravityShowGemini = true;
            AntigravityShowClaudeGpt = true;
            AntigravityHasManualData = false;
            AntigravityFiveHourRemaining = 100.0;
            AntigravityFiveHourResetIso = "";
            AntigravityWeeklyRemaining = 100.0;
            AntigravityWeeklyResetIso = "";
            AntigravityLastSyncedIso = "";
        }

        public ProviderConfig GetProviderConfig(string id)
        {
            EnsureDefaultProviders();
            for (int i = 0; i < Providers.Count; i++)
            {
                if (string.Equals(Providers[i].Id, id, StringComparison.OrdinalIgnoreCase))
                {
                    return Providers[i];
                }
            }
            ProviderConfig created = new ProviderConfig { Id = id, Enabled = false, Token = "" };
            Providers.Add(created);
            return created;
        }

        public void EnsureDefaultProviders()
        {
            if (Providers == null) Providers = new List<ProviderConfig>();

            string[] allIds = new string[] { "claude", "antigravity", "codex", "gemini", "copilot", "cursor", "openrouter" };
            bool isFirstSetup = Providers.Count == 0;

            for (int i = 0; i < allIds.Length; i++)
            {
                string id = allIds[i];
                bool exists = false;
                for (int j = 0; j < Providers.Count; j++)
                {
                    if (string.Equals(Providers[j].Id, id, StringComparison.OrdinalIgnoreCase))
                    {
                        exists = true;
                        break;
                    }
                }
                if (!exists)
                {
                    bool enableByDefault = false;
                    if (isFirstSetup)
                    {
                        if (id == "claude" || id == "antigravity") enableByDefault = true;
                        else if (id == "codex" && LocalDetection.HasCodex()) enableByDefault = true;
                        else if (id == "gemini" && LocalDetection.HasGeminiCli()) enableByDefault = true;
                        else if (id == "copilot" && LocalDetection.HasGitHubCli()) enableByDefault = true;
                        else if (id == "cursor" && LocalDetection.HasCursor()) enableByDefault = true;
                    }
                    Providers.Add(new ProviderConfig { Id = id, Enabled = enableByDefault, Token = "" });
                }
            }

            // Migrate legacy tokens if present
            if (!string.IsNullOrWhiteSpace(ManualClaudeToken))
            {
                ProviderConfig c = FindConfig("claude");
                if (c != null && string.IsNullOrWhiteSpace(c.Token)) c.Token = ManualClaudeToken.Trim();
                ManualClaudeToken = "";
            }
            if (!string.IsNullOrWhiteSpace(AntigravityOAuthToken))
            {
                ProviderConfig a = FindConfig("antigravity");
                if (a != null && string.IsNullOrWhiteSpace(a.Token)) a.Token = AntigravityOAuthToken.Trim();
                AntigravityOAuthToken = "";
            }
        }

        private ProviderConfig FindConfig(string id)
        {
            for (int i = 0; i < Providers.Count; i++)
            {
                if (string.Equals(Providers[i].Id, id, StringComparison.OrdinalIgnoreCase))
                {
                    return Providers[i];
                }
            }
            return null;
        }
    }

    public static class LocalDetection
    {
        private static string Home { get { return Environment.GetFolderPath(Environment.SpecialFolder.UserProfile); } }
        private static string AppData { get { return Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData); } }

        public static bool HasClaude()
        {
            return File.Exists(Path.Combine(Home, ".claude", ".credentials.json"))
                || File.Exists(Path.Combine(Home, ".claude", "credentials.json"))
                || Directory.Exists(Path.Combine(Home, ".claude"));
        }

        public static bool HasAntigravity()
        {
            return Directory.Exists(Path.Combine(Home, ".gemini", "antigravity"))
                || Directory.Exists(Path.Combine(AppData, "Antigravity"));
        }

        public static bool HasCodex()
        {
            return File.Exists(Path.Combine(Home, ".codex", "auth.json"))
                || Directory.Exists(Path.Combine(Home, ".codex"));
        }

        public static bool HasGeminiCli()
        {
            return File.Exists(Path.Combine(Home, ".gemini", "oauth_creds.json"))
                || File.Exists(Path.Combine(Home, ".gemini", "gemini-oauth.json"));
        }

        public static bool HasGitHubCli()
        {
            if (File.Exists(Path.Combine(AppData, "GitHub CLI", "hosts.yml"))) return true;
            string pathEnv = Environment.GetEnvironmentVariable("PATH") ?? "";
            string[] dirs = pathEnv.Split(';');
            for (int i = 0; i < dirs.Length; i++)
            {
                try
                {
                    if (!string.IsNullOrWhiteSpace(dirs[i]) && File.Exists(Path.Combine(dirs[i].Trim(), "gh.exe")))
                    {
                        return true;
                    }
                }
                catch { }
            }
            return false;
        }

        public static bool HasCursor()
        {
            return Directory.Exists(Path.Combine(AppData, "Cursor"));
        }

        public static bool IsDetected(string providerId)
        {
            switch ((providerId ?? "").ToLowerInvariant())
            {
                case "claude": return HasClaude();
                case "antigravity": return HasAntigravity();
                case "codex": return HasCodex();
                case "gemini": return HasGeminiCli();
                case "copilot": return HasGitHubCli();
                case "cursor": return HasCursor();
                default: return false;
            }
        }
    }

    public static class SettingsStore
    {
        private const string RunRegistryPath = @"Software\Microsoft\Windows\CurrentVersion\Run";
        private const string AppRegistryName = "AIUsageTray";

        public static string SettingsDir
        {
            get
            {
                string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                return Path.Combine(localAppData, "AIUsageTray");
            }
        }

        public static string SettingsFilePath
        {
            get { return Path.Combine(SettingsDir, "settings.json"); }
        }

        public static AppSettings Load()
        {
            AppSettings result = null;
            try
            {
                if (File.Exists(SettingsFilePath))
                {
                    string json = File.ReadAllText(SettingsFilePath, Encoding.UTF8);
                    JavaScriptSerializer serializer = new JavaScriptSerializer();
                    result = serializer.Deserialize<AppSettings>(json);
                }
            }
            catch
            {
            }

            if (result == null)
            {
                result = new AppSettings();
            }

            if (string.IsNullOrEmpty(result.Language)) result.Language = "en";
            L.CurrentLanguage = result.Language;
            if (result.RefreshIntervalMinutes < 1) result.RefreshIntervalMinutes = 5;
            if (result.LowLimitThresholdPercent < 5 || result.LowLimitThresholdPercent > 50) result.LowLimitThresholdPercent = 15;
            if (string.IsNullOrEmpty(result.TrayIconMode)) result.TrayIconMode = "lowest";
            if (string.IsNullOrEmpty(result.ThemeMode)) result.ThemeMode = "charcoal";
            result.StartWithWindows = IsStartupEnabled();
            result.EnsureDefaultProviders();
            UnprotectTokens(result);
            return result;
        }

        public static void Save(AppSettings settings)
        {
            try
            {
                if (!Directory.Exists(SettingsDir))
                {
                    Directory.CreateDirectory(SettingsDir);
                }

                // Encrypt user-supplied tokens on disk with Windows DPAPI (CurrentUser scope)
                Dictionary<string, string> plainBackup = new Dictionary<string, string>();
                if (settings.Providers != null)
                {
                    for (int i = 0; i < settings.Providers.Count; i++)
                    {
                        ProviderConfig p = settings.Providers[i];
                        if (p != null && !string.IsNullOrEmpty(p.Token))
                        {
                            plainBackup[p.Id] = p.Token;
                            p.Token = ProtectString(p.Token);
                        }
                    }
                }

                try
                {
                    JavaScriptSerializer serializer = new JavaScriptSerializer();
                    string json = serializer.Serialize(settings);
                    File.WriteAllText(SettingsFilePath, json, Encoding.UTF8);
                }
                finally
                {
                    // Restore plaintext in memory so live sessions keep working seamlessly
                    if (settings.Providers != null)
                    {
                        for (int i = 0; i < settings.Providers.Count; i++)
                        {
                            ProviderConfig p = settings.Providers[i];
                            string orig;
                            if (p != null && plainBackup.TryGetValue(p.Id, out orig))
                            {
                                p.Token = orig;
                            }
                        }
                    }
                }

                SetStartupEnabled(settings.StartWithWindows);
            }
            catch
            {
            }
        }

        private static void UnprotectTokens(AppSettings settings)
        {
            if (settings == null || settings.Providers == null) return;
            for (int i = 0; i < settings.Providers.Count; i++)
            {
                ProviderConfig p = settings.Providers[i];
                if (p != null && !string.IsNullOrEmpty(p.Token))
                {
                    p.Token = UnprotectString(p.Token);
                }
            }
        }

        private static string ProtectString(string plain)
        {
            if (string.IsNullOrEmpty(plain) || plain.StartsWith("dpapi:", StringComparison.Ordinal)) return plain;
            try
            {
                byte[] bytes = Encoding.UTF8.GetBytes(plain);
                byte[] enc = ProtectedData.Protect(bytes, null, DataProtectionScope.CurrentUser);
                return "dpapi:" + Convert.ToBase64String(enc);
            }
            catch
            {
                return plain;
            }
        }

        private static string UnprotectString(string stored)
        {
            if (string.IsNullOrEmpty(stored) || !stored.StartsWith("dpapi:", StringComparison.Ordinal)) return stored;
            try
            {
                byte[] enc = Convert.FromBase64String(stored.Substring(6));
                byte[] dec = ProtectedData.Unprotect(enc, null, DataProtectionScope.CurrentUser);
                return Encoding.UTF8.GetString(dec);
            }
            catch
            {
                return "";
            }
        }

        public static bool IsStartupEnabled()
        {
            try
            {
                using (RegistryKey key = Registry.CurrentUser.OpenSubKey(RunRegistryPath, false))
                {
                    if (key == null) return false;
                    object val = key.GetValue(AppRegistryName);
                    return val != null && !string.IsNullOrEmpty(val.ToString());
                }
            }
            catch
            {
                return false;
            }
        }

        public static void SetStartupEnabled(bool enable)
        {
            try
            {
                using (RegistryKey key = Registry.CurrentUser.OpenSubKey(RunRegistryPath, true))
                {
                    if (key == null) return;
                    if (enable)
                    {
                        string exePath = System.Diagnostics.Process.GetCurrentProcess().MainModule.FileName;
                        key.SetValue(AppRegistryName, "\"" + exePath + "\"");
                    }
                    else
                    {
                        if (key.GetValue(AppRegistryName) != null)
                        {
                            key.DeleteValue(AppRegistryName, false);
                        }
                    }
                }
            }
            catch
            {
            }
        }
    }
}
