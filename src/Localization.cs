using System;
using System.Collections.Generic;
using System.Globalization;

namespace AIUsageTray
{
    public static class L
    {
        private static string _lang = "en";

        public static string CurrentLanguage
        {
            get { return _lang; }
            set { _lang = string.Equals(value, "tr", StringComparison.OrdinalIgnoreCase) ? "tr" : "en"; }
        }

        public static bool IsTr { get { return _lang == "tr"; } }

        public static CultureInfo Culture
        {
            get { return IsTr ? CultureInfo.GetCultureInfo("tr-TR") : CultureInfo.InvariantCulture; }
        }

        public static string Pick(string en, string tr)
        {
            return IsTr ? tr : en;
        }

        public static string FormatDuration(TimeSpan diff)
        {
            if (IsTr)
            {
                if (diff.TotalDays >= 1.0) return string.Format("{0}g {1}s", (int)diff.TotalDays, diff.Hours);
                if (diff.TotalHours >= 1.0) return string.Format("{0}s {1}dk", (int)diff.TotalHours, diff.Minutes);
                return string.Format("{0}dk", Math.Max(1, (int)Math.Ceiling(diff.TotalMinutes)));
            }
            else
            {
                if (diff.TotalDays >= 1.0) return string.Format("{0}d {1}h", (int)diff.TotalDays, diff.Hours);
                if (diff.TotalHours >= 1.0) return string.Format("{0}h {1}m", (int)diff.TotalHours, diff.Minutes);
                return string.Format("{0}m", Math.Max(1, (int)Math.Ceiling(diff.TotalMinutes)));
            }
        }

        public static string FormatShortDay(DateTime localDate)
        {
            string s = localDate.ToString("ddd", Culture);
            return s.Length >= 2 ? s.Substring(0, 2) : s;
        }

        public static string FormatClock(DateTime localTime)
        {
            if (localTime.Date == DateTime.Now.Date)
            {
                return localTime.ToString("HH:mm", Culture);
            }
            return localTime.ToString("ddd HH:mm", Culture);
        }

        public static string GroupDisplay(string groupKeyOrLabel)
        {
            string low = (groupKeyOrLabel ?? "").ToLowerInvariant();
            if (low.Contains("gemini")) return Pick("Gemini models", "Gemini modelleri");
            if (low.Contains("claude") || low.Contains("gpt")) return Pick("Claude & GPT models", "Claude ve GPT modelleri");
            return groupKeyOrLabel ?? "";
        }

        public static string StatusDisplay(string statusCode)
        {
            switch (statusCode ?? "")
            {
                case "live": return Pick("Live", "Canlı");
                case "cache": return Pick("Cached", "Önbellek");
                case "ratelimit": return Pick("Rate Limited", "Hız Sınırı");
                case "noauth": return Pick("Not Signed In", "Oturum Yok");
                case "expired": return Pick("Expired", "Yetki Doldu");
                case "manual": return Pick("Manual", "Manuel");
                case "error": return Pick("Error", "Hata");
                case "nodata": return Pick("No Data", "Veri Yok");
                case "agy_login": return Pick("agy Login Needed", "agy Girişi Gerekli");
                case "agy_missing": return Pick("agy Not Installed", "agy Kurulu Değil");
                case "nocopilot": return Pick("No Copilot", "Copilot Yok");
                case "cookie": return Pick("Cookie Needed", "Çerez Gerekli");
                case "apikey": return Pick("API Key Needed", "API Key Gerekli");
                default: return statusCode ?? "--";
            }
        }
    }
}
