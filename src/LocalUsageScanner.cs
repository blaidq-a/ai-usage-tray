using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;

namespace AIUsageTray
{
    /// <summary>
    /// Ultra-low-memory local session log scanner.
    /// - Caches parsed per-file summaries keyed by (Path, FileLength, LastWriteTimeUtc) so unchanged
    ///   files are NEVER re-read (0 bytes allocated).
    /// - Streams changed JSONL files using a fixed 32 KB byte buffer instead of StreamReader.ReadLine(),
    ///   avoiding multi-megabyte string allocations on the Large Object Heap (LOH) when lines contain
    ///   embedded base64 images or huge tool outputs.
    /// </summary>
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

        private static readonly Regex RxCodexIn = new Regex("\"input_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);
        private static readonly Regex RxCodexCached = new Regex("\"cached_input_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);
        private static readonly Regex RxCodexOut = new Regex("\"output_tokens\"\\s*:\\s*(\\d+)", RegexOptions.Compiled);

        private static readonly object CacheLock = new object();
        private static readonly Dictionary<string, CachedClaudeFile> ClaudeFileCache = new Dictionary<string, CachedClaudeFile>(StringComparer.OrdinalIgnoreCase);
        private static readonly Dictionary<string, CachedCodexFile> CodexFileCache = new Dictionary<string, CachedCodexFile>(StringComparer.OrdinalIgnoreCase);
        private static bool _diskCacheLoaded = false;

        private const int MaxLineInspectBytes = 24 * 1024; // Keep well below 85 KB LOH threshold!

        private static string DiskCachePath
        {
            get { return Path.Combine(SettingsStore.SettingsDir, "scan_cache_v1.json"); }
        }

        private static void EnsureDiskCacheLoaded()
        {
            lock (CacheLock)
            {
                if (_diskCacheLoaded) return;
                _diskCacheLoaded = true;
                try
                {
                    if (!File.Exists(DiskCachePath)) return;
                    string json = File.ReadAllText(DiskCachePath, Encoding.UTF8);
                    System.Web.Script.Serialization.JavaScriptSerializer ser = new System.Web.Script.Serialization.JavaScriptSerializer();
                    ser.MaxJsonLength = 8 * 1024 * 1024;
                    List<DiskClaudeSummary> items = ser.Deserialize<List<DiskClaudeSummary>>(json);
                    if (items == null) return;
                    DateTime cutoff = DateTime.Now.Date.AddDays(-8);
                    for (int i = 0; i < items.Count; i++)
                    {
                        DiskClaudeSummary it = items[i];
                        if (it == null || string.IsNullOrEmpty(it.Path)) continue;
                        CachedClaudeFile cf = new CachedClaudeFile
                        {
                            Length = it.Length,
                            LastWriteUtc = new DateTime(it.LastWriteTicks, DateTimeKind.Utc),
                            DayTotals = it.DayTotals ?? new Dictionary<string, DayAgg>(),
                            ModelTotals = it.ModelTotals ?? new Dictionary<string, ModelAgg>()
                        };
                        if (cf.LastWriteUtc.ToLocalTime().Date >= cutoff)
                        {
                            ClaudeFileCache[it.Path] = cf;
                        }
                    }
                }
                catch { }
            }
        }

        private static void SaveDiskCache()
        {
            try
            {
                List<DiskClaudeSummary> list = new List<DiskClaudeSummary>();
                lock (CacheLock)
                {
                    foreach (KeyValuePair<string, CachedClaudeFile> kv in ClaudeFileCache)
                    {
                        list.Add(new DiskClaudeSummary
                        {
                            Path = kv.Key,
                            Length = kv.Value.Length,
                            LastWriteTicks = kv.Value.LastWriteUtc.Ticks,
                            DayTotals = kv.Value.DayTotals,
                            ModelTotals = kv.Value.ModelTotals
                        });
                    }
                }
                if (!Directory.Exists(SettingsStore.SettingsDir)) Directory.CreateDirectory(SettingsStore.SettingsDir);
                System.Web.Script.Serialization.JavaScriptSerializer ser = new System.Web.Script.Serialization.JavaScriptSerializer();
                ser.MaxJsonLength = 8 * 1024 * 1024;
                File.WriteAllText(DiskCachePath, ser.Serialize(list), Encoding.UTF8);
            }
            catch { }
        }

        public static LocalUsageStats ScanClaude()
        {
            EnsureDiskCacheLoaded();
            LocalUsageStats stats = Init7DayStats(true);
            string projectsDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".claude", "projects");
            if (!Directory.Exists(projectsDir)) return stats;

            DateTime todayLocal = DateTime.Now.Date;
            DateTime cutoffLocal = todayLocal.AddDays(-6);
            DateTime cutoffUtc = cutoffLocal.ToUniversalTime().AddHours(-12);

            HashSet<string> activePaths = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            bool anyCacheChanged = false;
            Dictionary<string, ModelBreakdown> modelMap = new Dictionary<string, ModelBreakdown>();

            try
            {
                string[] files = Directory.GetFiles(projectsDir, "*.jsonl", SearchOption.AllDirectories);
                for (int i = 0; i < files.Length; i++)
                {
                    string path = files[i];
                    FileInfo fi;
                    try { fi = new FileInfo(path); } catch { continue; }
                    if (fi.LastWriteTimeUtc < cutoffUtc) continue;

                    activePaths.Add(path);
                    long len = fi.Length;
                    DateTime mtime = fi.LastWriteTimeUtc;

                    CachedClaudeFile cached = null;
                    lock (CacheLock)
                    {
                        CachedClaudeFile hit;
                        if (ClaudeFileCache.TryGetValue(path, out hit) && hit.Length == len && hit.LastWriteUtc == mtime)
                        {
                            cached = hit;
                        }
                    }

                    if (cached == null)
                    {
                        cached = ParseClaudeFileStreaming(path, fi.LastWriteTime.Date, len, mtime, cutoffLocal, todayLocal);
                        lock (CacheLock) { ClaudeFileCache[path] = cached; }
                        anyCacheChanged = true;
                    }

                    // Aggregate compact per-file day & model totals (tiny memory footprint!)
                    if (cached.DayTotals != null)
                    {
                        foreach (KeyValuePair<string, DayAgg> kv in cached.DayTotals)
                        {
                            DateTime d;
                            if (!DateTime.TryParseExact(kv.Key, "yyyy-MM-dd", CultureInfo.InvariantCulture, DateTimeStyles.None, out d)) continue;
                            if (d < cutoffLocal || d > todayLocal) continue;

                            stats.HasData = true;
                            stats.WeekTokens += kv.Value.Tokens;
                            stats.WeekCostUsd += kv.Value.CostUsd;
                            stats.WeekEvents += kv.Value.Events;
                            if (d == todayLocal)
                            {
                                stats.TodayTokens += kv.Value.Tokens;
                                stats.TodayCostUsd += kv.Value.CostUsd;
                                stats.TodayEvents += kv.Value.Events;
                            }
                            AddToDayBucket(stats, d, kv.Value.Tokens, kv.Value.CostUsd, kv.Value.Events);
                        }
                    }

                    if (cached.ModelTotals != null)
                    {
                        foreach (KeyValuePair<string, ModelAgg> kv in cached.ModelTotals)
                        {
                            ModelBreakdown mb;
                            if (!modelMap.TryGetValue(kv.Key, out mb))
                            {
                                mb = new ModelBreakdown { ModelName = kv.Key };
                                modelMap[kv.Key] = mb;
                            }
                            mb.Tokens += kv.Value.Tokens;
                            mb.CostUsd += kv.Value.CostUsd;
                        }
                    }
                }

                // Evict stale entries
                lock (CacheLock)
                {
                    if (ClaudeFileCache.Count > activePaths.Count + 8)
                    {
                        List<string> stale = new List<string>();
                        foreach (string k in ClaudeFileCache.Keys)
                        {
                            if (!activePaths.Contains(k)) stale.Add(k);
                        }
                        for (int i = 0; i < stale.Count; i++) ClaudeFileCache.Remove(stale[i]);
                        anyCacheChanged = true;
                    }
                }

                if (anyCacheChanged)
                {
                    SaveDiskCache();
                }
            }
            catch { }

            List<ModelBreakdown> sorted = new List<ModelBreakdown>(modelMap.Values);
            sorted.Sort(delegate(ModelBreakdown a, ModelBreakdown b) { return b.Tokens.CompareTo(a.Tokens); });
            if (sorted.Count > 3) sorted = sorted.GetRange(0, 3);
            stats.TopModels = sorted;

            return stats;
        }

        private static CachedClaudeFile ParseClaudeFileStreaming(
            string path,
            DateTime fallbackLocalDate,
            long fileLen,
            DateTime lastWriteUtc,
            DateTime cutoffLocal,
            DateTime todayLocal)
        {
            Dictionary<string, ClaudeMsgRecord> dedup = new Dictionary<string, ClaudeMsgRecord>();
            int anonCounter = 0;

            byte[] readBuf = new byte[65536];
            byte[] headBuf = new byte[2048];
            byte[] tailBuf = new byte[4096];
            byte[] fullSmallBuf = new byte[MaxLineInspectBytes];

            int lineLen = 0;
            int headLen = 0;
            int tailPos = 0;
            int tailTotal = 0;
            bool overflow = false;

            try
            {
                using (FileStream fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite, 65536, FileOptions.SequentialScan))
                {
                    int n;
                    while ((n = fs.Read(readBuf, 0, readBuf.Length)) > 0)
                    {
                        int pos = 0;
                        while (pos < n)
                        {
                            int nl = Array.IndexOf(readBuf, (byte)'\n', pos, n - pos);
                            int segEnd = (nl >= 0) ? nl : n;
                            int segLen = segEnd - pos;

                            if (segLen > 0)
                            {
                                if (!overflow)
                                {
                                    if (lineLen + segLen <= MaxLineInspectBytes)
                                    {
                                        Buffer.BlockCopy(readBuf, pos, fullSmallBuf, lineLen, segLen);
                                        lineLen += segLen;
                                    }
                                    else
                                    {
                                        // Transition to overflow mode: save head + tail only (0 LOH!)
                                        overflow = true;
                                        headLen = Math.Min(headBuf.Length, lineLen);
                                        if (headLen > 0) Buffer.BlockCopy(fullSmallBuf, 0, headBuf, 0, headLen);
                                        if (headLen < headBuf.Length)
                                        {
                                            int need = Math.Min(headBuf.Length - headLen, segLen);
                                            Buffer.BlockCopy(readBuf, pos, headBuf, headLen, need);
                                            headLen += need;
                                        }
                                        // Copy last tailBuf.Length bytes of this segment into tailBuf
                                        int take = Math.Min(tailBuf.Length, segLen);
                                        Buffer.BlockCopy(readBuf, segEnd - take, tailBuf, 0, take);
                                        tailPos = take % tailBuf.Length;
                                        tailTotal = take;
                                        lineLen += segLen;
                                    }
                                }
                                else
                                {
                                    // Fast chunk copy into tail ring buffer
                                    if (segLen >= tailBuf.Length)
                                    {
                                        Buffer.BlockCopy(readBuf, segEnd - tailBuf.Length, tailBuf, 0, tailBuf.Length);
                                        tailPos = 0;
                                        tailTotal = tailBuf.Length;
                                    }
                                    else
                                    {
                                        int first = Math.Min(segLen, tailBuf.Length - tailPos);
                                        Buffer.BlockCopy(readBuf, pos, tailBuf, tailPos, first);
                                        if (segLen > first)
                                        {
                                            Buffer.BlockCopy(readBuf, pos + first, tailBuf, 0, segLen - first);
                                        }
                                        tailPos = (tailPos + segLen) % tailBuf.Length;
                                        tailTotal = Math.Min(tailBuf.Length, tailTotal + segLen);
                                    }
                                    lineLen += segLen;
                                }
                            }

                            if (nl >= 0)
                            {
                                if (lineLen > 20)
                                {
                                    ProcessClaudeLineBuffers(
                                        fullSmallBuf, lineLen, overflow,
                                        headBuf, headLen,
                                        tailBuf, tailPos, tailTotal,
                                        fallbackLocalDate, cutoffLocal, todayLocal,
                                        dedup, ref anonCounter);
                                }
                                lineLen = 0;
                                headLen = 0;
                                tailPos = 0;
                                tailTotal = 0;
                                overflow = false;
                                pos = nl + 1;
                            }
                            else
                            {
                                pos = n;
                            }
                        }
                    }

                    if (lineLen > 20)
                    {
                        ProcessClaudeLineBuffers(
                            fullSmallBuf, lineLen, overflow,
                            headBuf, headLen,
                            tailBuf, tailPos, tailTotal,
                            fallbackLocalDate, cutoffLocal, todayLocal,
                            dedup, ref anonCounter);
                    }
                }
            }
            catch { }

            // Collapse per-message dictionary into tiny per-day & per-model aggregates so cache holds <1 KB per file!
            CachedClaudeFile summary = new CachedClaudeFile
            {
                Length = fileLen,
                LastWriteUtc = lastWriteUtc,
                DayTotals = new Dictionary<string, DayAgg>(),
                ModelTotals = new Dictionary<string, ModelAgg>()
            };

            foreach (ClaudeMsgRecord rec in dedup.Values)
            {
                string dayKey = rec.DateLocal.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
                DayAgg da;
                if (!summary.DayTotals.TryGetValue(dayKey, out da))
                {
                    da = new DayAgg();
                    summary.DayTotals[dayKey] = da;
                }
                da.Tokens += rec.TotalTokens;
                da.CostUsd += rec.CostUsd;
                da.Events += 1;

                ModelAgg ma;
                if (!summary.ModelTotals.TryGetValue(rec.Model, out ma))
                {
                    ma = new ModelAgg();
                    summary.ModelTotals[rec.Model] = ma;
                }
                ma.Tokens += rec.TotalTokens;
                ma.CostUsd += rec.CostUsd;
            }

            return summary;
        }

        private static void ProcessClaudeLineBuffers(
            byte[] smallBuf, int lineLen, bool overflow,
            byte[] headBuf, int headLen,
            byte[] tailBuf, int tailPos, int tailTotal,
            DateTime fallbackLocalDate, DateTime cutoffLocal, DateTime todayLocal,
            Dictionary<string, ClaudeMsgRecord> dedup, ref int anonCounter)
        {
            string inspect;
            if (!overflow)
            {
                inspect = Encoding.UTF8.GetString(smallBuf, 0, lineLen);
            }
            else
            {
                // Reconstruct only the first 2 KB + last 4 KB (total <= 6 KB, NEVER hits LOH!)
                string headStr = Encoding.UTF8.GetString(headBuf, 0, headLen);
                byte[] linearTail = new byte[tailTotal];
                int start = (tailPos - tailTotal + tailBuf.Length) % tailBuf.Length;
                int firstChunk = Math.Min(tailTotal, tailBuf.Length - start);
                Buffer.BlockCopy(tailBuf, start, linearTail, 0, firstChunk);
                if (tailTotal > firstChunk)
                {
                    Buffer.BlockCopy(tailBuf, 0, linearTail, firstChunk, tailTotal - firstChunk);
                }
                string tailStr = Encoding.UTF8.GetString(linearTail, 0, tailTotal);
                inspect = headStr + " " + tailStr;
            }

            if (inspect.IndexOf("\"usage\"", StringComparison.Ordinal) < 0) return;
            if (!RxTypeAssistant.IsMatch(inspect)) return;

            DateTime localDate = fallbackLocalDate;
            Match mTs = RxTimestamp.Match(inspect);
            if (mTs.Success)
            {
                DateTime dt;
                if (DateTime.TryParse(mTs.Groups[1].Value, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out dt))
                {
                    localDate = dt.ToLocalTime().Date;
                }
            }
            if (localDate < cutoffLocal || localDate > todayLocal) return;

            long inTok = MatchLong(RxInputTok, inspect);
            long outTok = MatchLong(RxOutputTok, inspect);
            long cacheRead = MatchLong(RxCacheRead, inspect);
            long cacheCreate = MatchLong(RxCacheCreate, inspect);
            long total = inTok + outTok + cacheRead + cacheCreate;
            if (total <= 0) return;

            string model = "claude";
            Match mModel = RxModel.Match(inspect);
            if (mModel.Success) model = mModel.Groups[1].Value;

            double explicitCost = -1.0;
            Match mCost = RxCostUsd.Match(inspect);
            if (mCost.Success)
            {
                double c;
                if (double.TryParse(mCost.Groups[1].Value, NumberStyles.Any, CultureInfo.InvariantCulture, out c))
                {
                    explicitCost = c;
                }
            }

            double cost = explicitCost >= 0 ? explicitCost : EstimateClaudeCost(model, inTok, outTok, cacheRead, cacheCreate);

            Match mReq = RxRequestId.Match(inspect);
            Match mId = RxMsgId.Match(inspect);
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
                    string path = files[i];
                    FileInfo fi;
                    try { fi = new FileInfo(path); } catch { continue; }
                    if (fi.LastWriteTimeUtc < cutoffUtc) continue;

                    CachedCodexFile cached = null;
                    lock (CacheLock)
                    {
                        CachedCodexFile hit;
                        if (CodexFileCache.TryGetValue(path, out hit) && hit.Length == fi.Length && hit.LastWriteUtc == fi.LastWriteTimeUtc)
                        {
                            cached = hit;
                        }
                    }

                    if (cached == null)
                    {
                        cached = ParseCodexFile(path, fi.LastWriteTime.Date, fi.Length, fi.LastWriteTimeUtc);
                        lock (CacheLock) { CodexFileCache[path] = cached; }
                    }

                    if (cached.TotalTokens > 0 && cached.DateLocal >= cutoffLocal && cached.DateLocal <= todayLocal)
                    {
                        stats.HasData = true;
                        stats.WeekTokens += cached.TotalTokens;
                        stats.WeekCostUsd += cached.CostUsd;
                        stats.WeekEvents++;
                        if (cached.DateLocal == todayLocal)
                        {
                            stats.TodayTokens += cached.TotalTokens;
                            stats.TodayCostUsd += cached.CostUsd;
                            stats.TodayEvents++;
                        }
                        AddToDayBucket(stats, cached.DateLocal, cached.TotalTokens, cached.CostUsd, 1);
                    }
                }
            }
            catch { }

            return stats;
        }

        private static CachedCodexFile ParseCodexFile(string path, DateTime localDate, long len, DateTime mtimeUtc)
        {
            long fileMaxTotal = 0;
            long fileIn = 0, fileOut = 0, fileCached = 0;

            try
            {
                using (FileStream fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite, 16384))
                using (StreamReader sr = new StreamReader(fs, Encoding.UTF8))
                {
                    string line;
                    while ((line = sr.ReadLine()) != null)
                    {
                        if (line.Length > 32768) continue; // skip huge binary/tool lines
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

            long uncachedIn = Math.Max(0, fileIn - fileCached);
            double cost = (uncachedIn * 2.50 + fileCached * 0.625 + fileOut * 10.0) / 1000000.0;
            return new CachedCodexFile
            {
                Length = len,
                LastWriteUtc = mtimeUtc,
                DateLocal = localDate,
                TotalTokens = fileMaxTotal,
                CostUsd = cost
            };
        }

        public static LocalUsageStats ScanAntigravityActivity()
        {
            // Lightweight metadata-only scan of Antigravity brain folders (never loads transcripts into RAM!)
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
                        int weight = 1;

                        string logFile = Path.Combine(dirs[i], ".system_generated", "logs", "transcript.jsonl");
                        if (File.Exists(logFile))
                        {
                            FileInfo fi = new FileInfo(logFile);
                            if (fi.LastWriteTime > lastMod) lastMod = fi.LastWriteTime;
                            // Estimate activity weight from file size in KB (0 bytes read!)
                            weight = Math.Max(1, (int)(fi.Length / 4096));
                        }

                        DateTime dLocal = lastMod.Date;
                        if (dLocal >= cutoffLocal && dLocal <= todayLocal)
                        {
                            stats.HasData = true;
                            stats.WeekEvents += 1;
                            stats.WeekTokens += weight;
                            if (dLocal == todayLocal)
                            {
                                stats.TodayEvents += 1;
                                stats.TodayTokens += weight;
                            }
                            AddToDayBucket(stats, dLocal, weight, 0.0, 1);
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

        private class CachedClaudeFile
        {
            public long Length;
            public DateTime LastWriteUtc;
            public Dictionary<string, DayAgg> DayTotals;
            public Dictionary<string, ModelAgg> ModelTotals;
        }

        public class DayAgg
        {
            public long Tokens { get; set; }
            public double CostUsd { get; set; }
            public int Events { get; set; }
        }

        public class ModelAgg
        {
            public long Tokens { get; set; }
            public double CostUsd { get; set; }
        }

        public class DiskClaudeSummary
        {
            public string Path { get; set; }
            public long Length { get; set; }
            public long LastWriteTicks { get; set; }
            public Dictionary<string, DayAgg> DayTotals { get; set; }
            public Dictionary<string, ModelAgg> ModelTotals { get; set; }
        }

        private class CachedCodexFile
        {
            public long Length;
            public DateTime LastWriteUtc;
            public DateTime DateLocal;
            public long TotalTokens;
            public double CostUsd;
        }
    }
}
