using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;

namespace AIUsageTray
{
    public static class LocalUsageScanner
    {
        private static readonly Regex RxTypeAssistant = new Regex("\"type\"\\s*:\\s*\"assistant\"", RegexOptions.Compiled);
        private static readonly Regex RxRequestId = new Regex("\"requestId\"\\s*:\\s*\"([^\"]+)\"", RegexOptions.Compiled);
        private static readonly Regex RxMsgId = new Regex("\"id\"\\s*:\\s*\"(msg_[^\"]+)\"", RegexOptions.Compiled);
        private static readonly Regex RxModel = new Regex("\"model\"\\s*:\\s*\"([^\"]+)\"", RegexOptions.Compiled);
        private static readonly Regex RxTimestamp = new Regex("\"timestamp\"\\s*:\\s*\"([^\"]+)\"", RegexOptions.Compiled);
        private static readonly Regex RxInputTok = new Regex("\"input_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);
        private static readonly Regex RxOutputTok = new Regex("\"output_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);
        private static readonly Regex RxCacheRead = new Regex("\"cache_read_input_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);
        private static readonly Regex RxCacheCreate = new Regex("\"cache_creation_input_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);
        private static readonly Regex RxCostUsd = new Regex("\"costUSD\"\\s*:\\s*([0-9\\.]+)", RegexOptions.Compiled);

        // Codex JSONL patterns
        private static readonly Regex RxCodexIn = new Regex("\"input_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);
        private static readonly Regex RxCodexCached = new Regex("\"cached_input_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);
        private static readonly Regex RxCodexOut = new Regex("\"output_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);

        public static LocalUsageStats ScanClaude()
        {
            LocalUsageStats stats = Init7DayStats(true);
            string projectsDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".claude", "projects");
            if (!Directory.Exists(projectsDir)) return stats;

            DateTime todayLocal = DateTime.Now.Date;
            DateTime cutoffLocal = todayLocal.AddDays(-6);
            DateTime cutoffUtc = cutoffLocal.ToUniversalTime().AddHours(-12);

            Dictionary<string, ClaudeMsgRecord> dedup = new Dictionary<string, ClaudeMsgRecord>();
            int anonCounter = 0;

            try
            {
                string[] files = Directory.GetFiles(projectsDir, "*.jsonl", SearchOption.AllDirectories);
                for (int i = 0; i < files.Length; i++)
                {
                    FileInfo fi = new FileInfo(files[i]);
                    if (fi.LastWriteTimeUtc < cutoffUtc) continue;

                    try
                    {
                        using (FileStream fs = new FileStream(files[i], FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                        using (StreamReader sr = new StreamReader(fs, Encoding.UTF8))
                        {
                            string line;
                            while ((line = sr.ReadLine()) != null)
                            {
                                if (line.IndexOf("\"usage\"", StringComparison.Ordinal) < 0) continue;
                                if (!RxTypeAssistant.IsMatch(line)) continue;

                                DateTime localDate = fi.LastWriteTime.Date;
                                Match mTs = RxTimestamp.Match(line);
                                if (mTs.Success)
                                {
                                    DateTime dt;
                                    if (DateTime.TryParse(mTs.Groups[1].Value, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out dt))
                                    {
                                        localDate = dt.ToLocalTime().Date;
                                    }
                                }
                                if (localDate < cutoffLocal || localDate > todayLocal) continue;

                                long inTok = MatchLong(RxInputTok, line);
                                long outTok = MatchLong(RxOutputTok, line);
                                long cacheRead = MatchLong(RxCacheRead, line);
                                long cacheCreate = MatchLong(RxCacheCreate, line);
                                long total = inTok + outTok + cacheRead + cacheCreate;
                                if (total <= 0) continue;

                                string model = "claude";
                                Match mModel = RxModel.Match(line);
                                if (mModel.Success) model = mModel.Groups[1].Value;

                                double explicitCost = -1.0;
                                Match mCost = RxCostUsd.Match(line);
                                if (mCost.Success)
                                {
                                    double c;
                                    if (double.TryParse(mCost.Groups[1].Value, NumberStyles.Any, CultureInfo.InvariantCulture, out c))
                                    {
                                        explicitCost = c;
                                    }
                                }

                                double cost = explicitCost >= 0 ? explicitCost : EstimateClaudeCost(model, inTok, outTok, cacheRead, cacheCreate);

                                Match mReq = RxRequestId.Match(line);
                                Match mId = RxMsgId.Match(line);
                                string key = mReq.Success
                                    ? ("req:" + mReq.Groups[1].Value)
                                    : (mId.Success ? ("msg:" + mId.Groups[1].Value) : ("anon_" + (++anonCounter)));

                                ClaudeMsgRecord existing;
                                if (!dedup.TryGetValue(key, out existing) || total >= existing.TotalTokens)
                                {
                                    dedup[key] = new ClaudeMsgRecord
                                    {
                                        DateLocal = localDate,
                                        Model = ShortClaudeModel(model),
                                        TotalTokens = total,
                                        CostUsd = cost
                                    };
                                }
                            }
                        }
                    }
                    catch { }
                }
            }
            catch { }

            Dictionary<string, ModelBreakdown> modelMap = new Dictionary<string, ModelBreakdown>();
            foreach (ClaudeMsgRecord rec in dedup.Values)
            {
                stats.HasData = true;
                stats.WeekTokens += rec.TotalTokens;
                stats.WeekCostUsd += rec.CostUsd;
                stats.WeekEvents++;

                if (rec.DateLocal == todayLocal)
                {
                    stats.TodayTokens += rec.TotalTokens;
                    stats.TodayCostUsd += rec.CostUsd;
                    stats.TodayEvents++;
                }

                AddToDayBucket(stats, rec.DateLocal, rec.TotalTokens, rec.CostUsd, 1);

                ModelBreakdown mb;
                if (!modelMap.TryGetValue(rec.Model, out mb))
                {
                    mb = new ModelBreakdown { ModelName = rec.Model };
                    modelMap[rec.Model] = mb;
                }
                mb.Tokens += rec.TotalTokens;
                mb.CostUsd += rec.CostUsd;
            }

            List<ModelBreakdown> sorted = new List<ModelBreakdown>(modelMap.Values);
            sorted.Sort(delegate(ModelBreakdown a, ModelBreakdown b) { return b.Tokens.CompareTo(a.Tokens); });
            if (sorted.Count > 3) sorted = sorted.GetRange(0, 3);
            stats.TopModels = sorted;

            return stats;
        }

        public static LocalUsageStats ScanCodex()
        {
            LocalUsageStats stats = Init7DayStats(true);
            string sessionsDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".codex", "sessions");
            if (!Directory.Exists(sessionsDir)) return stats;

            DateTime todayLocal = DateTime.Now.Date;
            DateTime cutoffLocal = todayLocal.AddDays(-6);
            DateTime cutoffUtc = cutoffLocal.ToUniversalTime().AddHours(-12);

            try
            {
                string[] files = Directory.GetFiles(sessionsDir, "*.jsonl", SearchOption.AllDirectories);
                for (int i = 0; i < files.Length; i++)
                {
                    FileInfo fi = new FileInfo(files[i]);
                    if (fi.LastWriteTimeUtc < cutoffUtc) continue;

                    long fileMaxTotal = 0;
                    long fileIn = 0, fileOut = 0, fileCached = 0;
                    DateTime localDate = fi.LastWriteTime.Date;

                    try
                    {
                        using (FileStream fs = new FileStream(files[i], FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                        using (StreamReader sr = new StreamReader(fs, Encoding.UTF8))
                        {
                            string line;
                            while ((line = sr.ReadLine()) != null)
                            {
                                if (line.IndexOf("token_count", StringComparison.Ordinal) < 0 && line.IndexOf("input_tokens", StringComparison.Ordinal) < 0) continue;
                                long iTok = MatchLong(RxCodexIn, line);
                                long oTok = MatchLong(RxCodexOut, line);
                                long cTok = MatchLong(RxCodexCached, line);
                                long tot = iTok + oTok;
                                if (tot > fileMaxTotal)
                                {
                                    fileMaxTotal = tot;
                                    fileIn = iTok;
                                    fileOut = oTok;
                                    fileCached = cTok;
                                }
                            }
                        }
                    }
                    catch { }

                    if (fileMaxTotal > 0 && localDate >= cutoffLocal && localDate <= todayLocal)
                    {
                        // Approximate OpenAI o3/gpt-5 codex API equivalent
                        long uncachedIn = Math.Max(0, fileIn - fileCached);
                        double cost = (uncachedIn * 2.50 + fileCached * 0.625 + fileOut * 10.0) / 1000000.0;
                        stats.HasData = true;
                        stats.WeekTokens += fileMaxTotal;
                        stats.WeekCostUsd += cost;
                        stats.WeekEvents++;
                        if (localDate == todayLocal)
                        {
                            stats.TodayTokens += fileMaxTotal;
                            stats.TodayCostUsd += cost;
                            stats.TodayEvents++;
                        }
                        AddToDayBucket(stats, localDate, fileMaxTotal, cost, 1);
                    }
                }
            }
            catch { }

            return stats;
        }

        public static LocalUsageStats ScanAntigravityActivity()
        {
            // Scans local Antigravity brain conversation folders to show real local session/turn activity
            LocalUsageStats stats = Init7DayStats(false);
            string brainDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".gemini", "antigravity", "brain");
            if (!Directory.Exists(brainDir)) return stats;

            DateTime todayLocal = DateTime.Now.Date;
            DateTime cutoffLocal = todayLocal.AddDays(-6);

            try
            {
                string[] dirs = Directory.GetDirectories(brainDir);
                for (int i = 0; i < dirs.Length; i++)
                {
                    try
                    {
                        DirectoryInfo di = new DirectoryInfo(dirs[i]);
                        DateTime lastMod = di.LastWriteTime;
                        string logFile = Path.Combine(dirs[i], ".system_generated", "logs", "transcript.jsonl");
                        int turns = 1;

                        if (File.Exists(logFile))
                        {
                            FileInfo fi = new FileInfo(logFile);
                            if (fi.LastWriteTime > lastMod) lastMod = fi.LastWriteTime;
                            if (lastMod.Date >= cutoffLocal && lastMod.Date <= todayLocal)
                            {
                                // Count lines roughly as activity units without heavy parsing
                                int lineCount = 0;
                                using (FileStream fs = new FileStream(logFile, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                                using (StreamReader sr = new StreamReader(fs, Encoding.UTF8))
                                {
                                    while (sr.ReadLine() != null) lineCount++;
                                }
                                turns = Math.Max(1, lineCount / 4);
                            }
                        }

                        DateTime dLocal = lastMod.Date;
                        if (dLocal >= cutoffLocal && dLocal <= todayLocal)
                        {
                            stats.HasData = true;
                            stats.WeekEvents += 1;
                            stats.WeekTokens += turns; // Activity units for chart height
                            if (dLocal == todayLocal)
                            {
                                stats.TodayEvents += 1;
                                stats.TodayTokens += turns;
                            }
                            AddToDayBucket(stats, dLocal, turns, 0.0, 1);
                        }
                    }
                    catch { }
                }
            }
            catch { }

            return stats;
        }

        private static LocalUsageStats Init7DayStats(bool tokenBased)
        {
            LocalUsageStats stats = new LocalUsageStats();
            stats.IsTokenBased = tokenBased;
            DateTime today = DateTime.Now.Date;
            for (int i = 6; i >= 0; i--)
            {
                stats.Last7Days.Add(new DailyStat { DateLocal = today.AddDays(-i) });
            }
            return stats;
        }

        private static void AddToDayBucket(LocalUsageStats stats, DateTime dateLocal, long tokens, double cost, int events)
        {
            for (int i = 0; i < stats.Last7Days.Count; i++)
            {
                if (stats.Last7Days[i].DateLocal == dateLocal)
                {
                    stats.Last7Days[i].Tokens += tokens;
                    stats.Last7Days[i].CostUsd += cost;
                    stats.Last7Days[i].Events += events;
                    return;
                }
            }
        }

        private static long MatchLong(Regex rx, string text)
        {
            Match m = rx.Match(text);
            if (!m.Success) return 0;
            long val;
            return long.TryParse(m.Groups[1].Value, out val) ? val : 0;
        }

        private static string ShortClaudeModel(string raw)
        {
            string lower = (raw ?? "").ToLowerInvariant();
            if (lower.Contains("opus")) return "Claude Opus";
            if (lower.Contains("sonnet")) return "Claude Sonnet";
            if (lower.Contains("haiku")) return "Claude Haiku";
            return "Claude";
        }

        private static double EstimateClaudeCost(string model, long inTok, long outTok, long cacheRead, long cacheCreate)
        {
            string lower = (model ?? "").ToLowerInvariant();
            double inRate = 3.0;
            double outRate = 15.0;
            double cacheReadRate = 0.30;
            double cacheWriteRate = 3.75;

            if (lower.Contains("opus"))
            {
                inRate = 15.0;
                outRate = 75.0;
                cacheReadRate = 1.50;
                cacheWriteRate = 18.75;
            }
            else if (lower.Contains("haiku"))
            {
                inRate = 0.80;
                outRate = 4.0;
                cacheReadRate = 0.08;
                cacheWriteRate = 1.0;
            }

            return (inTok * inRate + outTok * outRate + cacheRead * cacheReadRate + cacheCreate * cacheWriteRate) / 1000000.0;
        }

        private class ClaudeMsgRecord
        {
            public DateTime DateLocal;
            public string Model;
            public long TotalTokens;
            public double CostUsd;
        }
    }
}
