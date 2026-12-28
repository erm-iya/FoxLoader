using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;

namespace ErmiyaDesktop
{
    public class DuplicateCheckResult
    {
        public bool IsDuplicate { get; set; }
        public string ExistingFilePath { get; set; } = string.Empty;
        public string DownloadedDate { get; set; } = string.Empty;
        public bool ExistsOnDisk { get; set; }
    }

    public class PreviousVersionResult
    {
        public bool HasPreviousVersion { get; set; }
        public string AppName { get; set; } = string.Empty;
        public string CurrentVersion { get; set; } = string.Empty;
        public string PreviousVersion { get; set; } = string.Empty;
        public string PreviousFilePath { get; set; } = string.Empty;
        public string DownloadedDate { get; set; } = string.Empty;
        public bool ExistsOnDisk { get; set; }
    }

    public class MultiPartInfo
    {
        public bool IsMultiPart { get; set; }
        public string BaseName { get; set; } = string.Empty;
        public int CurrentPart { get; set; }
        public int FirstPartNumber { get; set; } = 1;
        public int HighestFoundPart { get; set; }
        public string Extension { get; set; } = string.Empty;
        public List<PartItem> AvailableParts { get; set; } = new();
        public List<int> MissingPartNumbers { get; set; } = new();
        public bool HasMorePossible { get; set; }
    }

    public class PartItem
    {
        public int PartNumber { get; set; }
        public string FileName { get; set; } = string.Empty;
        public string Url { get; set; } = string.Empty;
        public long? SizeBytes { get; set; }
        public string FormattedSize { get; set; } = "Checking...";
        public bool IsSelected { get; set; } = true;
    }

    public class SeriesInfo
    {
        public bool IsSeries { get; set; }
        public string SeriesTitle { get; set; } = string.Empty;
        public int Season { get; set; }
        public int Episode { get; set; }
        public int EpisodePadWidth { get; set; } = 2;
        public bool IsXFormat { get; set; }
        public int FileNameEpisodeIndex { get; set; } = -1;
        public int FileNameEpisodeLength { get; set; }
        public int UrlPathEpisodeIndex { get; set; } = -1;
        public int UrlPathEpisodeLength { get; set; }
        public string Quality { get; set; } = string.Empty;
        public string Codec { get; set; } = string.Empty;
        public string SuggestedFolder { get; set; } = string.Empty;
        public string OriginalUrl { get; set; } = string.Empty;
        public string OriginalFileName { get; set; } = string.Empty;
    }

    public class SmartAnalysisResult
    {
        public DuplicateCheckResult Duplicate { get; set; } = new();
        public PreviousVersionResult PreviousVersion { get; set; } = new();
        public MultiPartInfo MultiPart { get; set; } = new();
        public SeriesInfo Series { get; set; } = new();
    }

    public static class SmartDownloadIntelligence
    {
        private static readonly HttpClient _httpClient = new(new HttpClientHandler { AllowAutoRedirect = true })
        {
            Timeout = TimeSpan.FromSeconds(4)
        };

        // Ephemeral auth/tracking parameters stripped when comparing URL identity;
        // resource identity parameters such as id, file, item, v, doc are preserved (W14).
        private static readonly HashSet<string> EphemeralQueryKeys = new(StringComparer.OrdinalIgnoreCase)
        {
            "token", "sig", "signature", "expires", "exp", "auth", "hash",
            "fbclid", "gclid", "mc_cid", "mc_eid", "ref", "ts", "timestamp", "_"
        };

        private static readonly Regex SeriesTokenRegex = new(
            @"(?i)(?:(?<season_s>S(?<snum>\d{1,2})E(?<enum_s>\d{1,3}))|(?<xseason>(?<xnum>\d{1,2})x(?<enum_x>\d{1,3})))",
            RegexOptions.Compiled);

        static SmartDownloadIntelligence()
        {
            _httpClient.DefaultRequestHeaders.UserAgent.ParseAdd("Mozilla/5.0 (Windows NT 10.0; Win64; x64) FoxLoader/1.3");
        }

        public static string SanitizeUrl(string url)
        {
            if (string.IsNullOrWhiteSpace(url)) return string.Empty;
            if (!Uri.TryCreate(url.Trim(), UriKind.Absolute, out var uri))
            {
                return url.Trim();
            }

            var basePart = $"{uri.Scheme.ToLowerInvariant()}://{uri.Authority.ToLowerInvariant()}{uri.AbsolutePath}";
            if (string.IsNullOrEmpty(uri.Query) || uri.Query == "?")
            {
                return basePart;
            }

            var kept = new List<(string Key, string Pair)>();
            foreach (var rawParam in uri.Query.TrimStart('?').Split('&', StringSplitOptions.RemoveEmptyEntries))
            {
                int eq = rawParam.IndexOf('=');
                string key = eq >= 0 ? rawParam[..eq] : rawParam;
                string normKey = Uri.UnescapeDataString(key).Trim();
                if (normKey.StartsWith("utm_", StringComparison.OrdinalIgnoreCase) || EphemeralQueryKeys.Contains(normKey))
                {
                    continue;
                }
                kept.Add((normKey.ToLowerInvariant(), rawParam));
            }

            if (kept.Count == 0) return basePart;
            kept.Sort((a, b) => string.CompareOrdinal(a.Key, b.Key));
            return $"{basePart}?{string.Join("&", kept.Select(k => k.Pair))}";
        }

        /// <summary>
        /// Numeric-aware version comparator (e.g. 10.0 > 2.0 > 1.0, and 1.0 > 1.0-beta) (W14).
        /// </summary>
        public static int CompareVersions(string? a, string? b)
        {
            if (string.Equals(a, b, StringComparison.OrdinalIgnoreCase)) return 0;
            if (string.IsNullOrWhiteSpace(a)) return -1;
            if (string.IsNullOrWhiteSpace(b)) return 1;

            var (numsA, preA) = ParseVersionParts(a);
            var (numsB, preB) = ParseVersionParts(b);
            int maxLen = Math.Max(numsA.Count, numsB.Count);

            for (int i = 0; i < maxLen; i++)
            {
                long va = i < numsA.Count ? numsA[i] : 0;
                long vb = i < numsB.Count ? numsB[i] : 0;
                if (va != vb) return va.CompareTo(vb);
            }

            if (string.IsNullOrEmpty(preA) && !string.IsNullOrEmpty(preB)) return 1;
            if (!string.IsNullOrEmpty(preA) && string.IsNullOrEmpty(preB)) return -1;
            return string.Compare(preA, preB, StringComparison.OrdinalIgnoreCase);
        }

        private static (List<long> Numbers, string PreRelease) ParseVersionParts(string raw)
        {
            var trimmed = raw.Trim().TrimStart('v', 'V');
            var m = Regex.Match(trimmed, @"^(?<nums>\d+(?:\.\d+)*)(?:[._ -]?(?<pre>[a-zA-Z][a-zA-Z0-9._-]*))?");
            var nums = new List<long>();
            if (m.Success)
            {
                foreach (var seg in m.Groups["nums"].Value.Split('.'))
                {
                    if (long.TryParse(seg, out var val)) nums.Add(val);
                }
                return (nums, m.Groups["pre"].Success ? m.Groups["pre"].Value : string.Empty);
            }
            return (nums, trimmed);
        }

        public static async Task<SmartAnalysisResult> AnalyzeAsync(
            string url,
            string fileName,
            List<JobStatus>? existingJobs,
            CancellationToken ct = default,
            bool probeOnlineParts = true,
            int maxParts = 100)
        {
            var result = new SmartAnalysisResult();
            if (string.IsNullOrWhiteSpace(url)) return result;

            string cleanUrl = SanitizeUrl(url);
            string baseFileName = !string.IsNullOrWhiteSpace(fileName)
                ? fileName
                : ExtractFileNameFromUrl(url);

            if (existingJobs != null && existingJobs.Count > 0)
            {
                CheckDuplicatesAndVersions(cleanUrl, baseFileName, existingJobs, result);
            }

            if (probeOnlineParts)
            {
                result.MultiPart = await DetectMultiPartArchiveAsync(url, baseFileName, maxParts, ct);
            }

            result.Series = DetectSeries(url, baseFileName);
            return result;
        }

        private static string ExtractFileNameFromUrl(string url)
        {
            if (Uri.TryCreate(url, UriKind.Absolute, out var uri))
            {
                return Path.GetFileName(uri.AbsolutePath);
            }
            return Path.GetFileName(SanitizeUrl(url));
        }

        private static void CheckDuplicatesAndVersions(string cleanUrl, string fileName, List<JobStatus> existingJobs, SmartAnalysisResult result)
        {
            var (appName, appVer) = ExtractAppNameAndVersion(fileName);
            string? bestOlderVer = null;

            foreach (var job in existingJobs)
            {
                string jobCleanUrl = SanitizeUrl(job.Url);
                string jobFileName = job.FileName ?? string.Empty;
                string jobSavePath = job.SavePath ?? string.Empty;
                string fullPath = string.IsNullOrWhiteSpace(jobSavePath) ? jobFileName : Path.Combine(jobSavePath, jobFileName);
                bool fileExists = !string.IsNullOrEmpty(fullPath) && File.Exists(fullPath);

                bool sameUrl = !string.IsNullOrEmpty(cleanUrl) && string.Equals(cleanUrl, jobCleanUrl, StringComparison.OrdinalIgnoreCase);
                bool sameFileOnDisk = !string.IsNullOrEmpty(fileName)
                    && string.Equals(fileName, jobFileName, StringComparison.OrdinalIgnoreCase)
                    && fileExists;

                if (sameUrl || sameFileOnDisk)
                {
                    result.Duplicate.IsDuplicate = true;
                    result.Duplicate.ExistingFilePath = fullPath;
                    result.Duplicate.ExistsOnDisk = fileExists;
                    result.Duplicate.DownloadedDate = fileExists
                        ? File.GetLastWriteTime(fullPath).ToString("yyyy-MM-dd HH:mm")
                        : "Previous download (file missing on disk)";
                    return;
                }

                // Only report a previous version when existing version is strictly older numerically (W14).
                if (!string.IsNullOrEmpty(appName) && !string.IsNullOrEmpty(appVer))
                {
                    var (pastName, pastVer) = ExtractAppNameAndVersion(jobFileName);
                    if (!string.IsNullOrEmpty(pastName)
                        && !string.IsNullOrEmpty(pastVer)
                        && string.Equals(appName, pastName, StringComparison.OrdinalIgnoreCase)
                        && CompareVersions(appVer, pastVer) > 0)
                    {
                        if (bestOlderVer == null || CompareVersions(pastVer, bestOlderVer) > 0)
                        {
                            bestOlderVer = pastVer;
                            result.PreviousVersion.HasPreviousVersion = true;
                            result.PreviousVersion.AppName = appName;
                            result.PreviousVersion.CurrentVersion = appVer;
                            result.PreviousVersion.PreviousVersion = pastVer;
                            result.PreviousVersion.PreviousFilePath = fullPath;
                            result.PreviousVersion.ExistsOnDisk = fileExists;
                            result.PreviousVersion.DownloadedDate = fileExists
                                ? File.GetLastWriteTime(fullPath).ToString("yyyy-MM-dd")
                                : "Earlier download (file missing on disk)";
                        }
                    }
                }
            }
        }

        public static (string Name, string Version) ExtractAppNameAndVersion(string fileName)
        {
            if (string.IsNullOrWhiteSpace(fileName)) return (string.Empty, string.Empty);

            string nameWithoutExt = Regex.Replace(fileName, @"(?i)(\.part\d+|\.z\d+|\.r\d+|\.\d{3})?\.(rar|zip|7z|exe|msi|tar|gz|apk)$", "");
            var verMatch = Regex.Match(nameWithoutExt, @"(?i)[._ -]v?(?<ver>\d+(?:\.\d+){1,4}(?:[._ -]?(?:beta|alpha|rc\d*|\d+))?)");
            if (verMatch.Success)
            {
                string ver = verMatch.Groups["ver"].Value;
                string appName = nameWithoutExt[..verMatch.Index]
                    .Replace('.', ' ')
                    .Replace('_', ' ')
                    .Trim();

                return (appName, ver);
            }

            return (string.Empty, string.Empty);
        }

        private enum MultiPartPatternKind
        {
            PartWithExt,
            LetterNumberSuffix,
            NumericVolumeSuffix
        }

        private record MultiPartPattern(
            MultiPartPatternKind Kind,
            string BaseName,
            string Extension,
            string TypeLetter,
            int CurrentPart,
            int PadLength,
            int StartIndex,
            int MatchIndex,
            int MatchLength,
            string Separator);

        private static MultiPartPattern? ParseMultiPartPattern(string fileName)
        {
            // Match: archive.part02.rar / archive_part2.zip
            var m1 = Regex.Match(fileName, @"(?i)(?<prefix>.+?)(?<sep>[._ -])part(?<num>\d+)(?<ext>\.(?:rar|zip|7z|tar|gz))$");
            if (m1.Success && int.TryParse(m1.Groups["num"].Value, out int p1))
            {
                return new MultiPartPattern(
                    MultiPartPatternKind.PartWithExt,
                    m1.Groups["prefix"].Value,
                    m1.Groups["ext"].Value,
                    string.Empty,
                    p1,
                    m1.Groups["num"].Value.Length,
                    p1 == 0 ? 0 : 1,
                    m1.Groups["sep"].Index,
                    fileName.Length - m1.Groups["sep"].Index,
                    m1.Groups["sep"].Value);
            }

            // Match: archive.r00 / archive.r01 / archive.z01
            var m2 = Regex.Match(fileName, @"(?i)(?<prefix>.+?)\.(?<type>[rz])(?<num>\d{2,3})$");
            if (m2.Success && int.TryParse(m2.Groups["num"].Value, out int p2))
            {
                string letter = m2.Groups["type"].Value;
                int start = (letter.Equals("r", StringComparison.OrdinalIgnoreCase) || p2 == 0) ? 0 : 1;
                return new MultiPartPattern(
                    MultiPartPatternKind.LetterNumberSuffix,
                    m2.Groups["prefix"].Value,
                    letter.Equals("z", StringComparison.OrdinalIgnoreCase) ? ".zip" : ".rar",
                    letter,
                    p2,
                    m2.Groups["num"].Value.Length,
                    start,
                    m2.Groups["prefix"].Length,
                    fileName.Length - m2.Groups["prefix"].Length,
                    ".");
            }

            // Match: archive.7z.001 / archive.zip.002 / archive.001
            var m3 = Regex.Match(fileName, @"(?i)(?<prefix>.+?)\.(?<num>\d{3})$");
            if (m3.Success && int.TryParse(m3.Groups["num"].Value, out int p3))
            {
                return new MultiPartPattern(
                    MultiPartPatternKind.NumericVolumeSuffix,
                    m3.Groups["prefix"].Value,
                    ".001",
                    string.Empty,
                    p3,
                    m3.Groups["num"].Value.Length,
                    p3 == 0 ? 0 : 1,
                    m3.Groups["prefix"].Length,
                    fileName.Length - m3.Groups["prefix"].Length,
                    ".");
            }

            return null;
        }

        private static string FormatPartSuffix(MultiPartPattern pat, int partNum)
        {
            string numStr = partNum.ToString().PadLeft(pat.PadLength, '0');
            return pat.Kind switch
            {
                MultiPartPatternKind.PartWithExt => $"{pat.Separator}part{numStr}{pat.Extension}",
                MultiPartPatternKind.LetterNumberSuffix => $".{pat.TypeLetter}{numStr}",
                MultiPartPatternKind.NumericVolumeSuffix => $".{numStr}",
                _ => string.Empty
            };
        }

        private static (string Url, string FileName) BuildPartTarget(string originalUrl, string originalFileName, MultiPartPattern pat, int partNum)
        {
            string newSuffix = FormatPartSuffix(pat, partNum);
            string oldSuffix = originalFileName.Substring(pat.MatchIndex, pat.MatchLength);
            string targetFileName = originalFileName.Substring(0, pat.MatchIndex) + newSuffix;

            if (Uri.TryCreate(originalUrl, UriKind.Absolute, out var uri))
            {
                string path = uri.AbsolutePath;
                int lastSlash = path.LastIndexOf('/');
                string dirPart = lastSlash >= 0 ? path[..(lastSlash + 1)] : "/";
                string urlFile = lastSlash >= 0 ? path[(lastSlash + 1)..] : path;
                string unescapedUrlFile = Uri.UnescapeDataString(urlFile);

                string replacedUrlFile;
                if (unescapedUrlFile.EndsWith(oldSuffix, StringComparison.OrdinalIgnoreCase))
                {
                    replacedUrlFile = unescapedUrlFile[..^oldSuffix.Length] + newSuffix;
                }
                else
                {
                    replacedUrlFile = targetFileName;
                }

                string targetUrl = $"{uri.Scheme}://{uri.Authority}{dirPart}{Uri.EscapeDataString(replacedUrlFile)}{uri.Query}";
                return (targetUrl, targetFileName);
            }

            return (originalUrl, targetFileName);
        }

        public static async Task<MultiPartInfo> DetectMultiPartArchiveAsync(
            string url,
            string fileName,
            int maxParts = 100,
            CancellationToken ct = default)
        {
            var info = new MultiPartInfo();
            var pat = ParseMultiPartPattern(fileName);
            if (pat == null) return info;

            info.IsMultiPart = true;
            info.BaseName = pat.BaseName;
            info.Extension = pat.Extension;
            info.CurrentPart = pat.CurrentPart;
            info.FirstPartNumber = pat.StartIndex;

            int cap = Math.Max(pat.StartIndex + 1, Math.Min(maxParts, 200));
            const int pageSize = 20;
            using var gate = new SemaphoreSlim(4, 4);

            var foundByNumber = new SortedDictionary<int, PartItem>();
            int cursor = pat.StartIndex;
            int highestFound = -1;
            int consecutiveMissesAfterHighest = 0;

            while (cursor <= cap && !ct.IsCancellationRequested)
            {
                int pageEnd = Math.Min(cap, cursor + pageSize - 1);
                var pageNumbers = Enumerable.Range(cursor, pageEnd - cursor + 1).ToList();

                var tasks = pageNumbers.Select(async partNum =>
                {
                    await gate.WaitAsync(ct);
                    try
                    {
                        return await ProbePartAsync(url, fileName, pat, partNum, ct);
                    }
                    finally
                    {
                        gate.Release();
                    }
                }).ToList();

                var pageResults = await Task.WhenAll(tasks);
                foreach (var (partNum, partItem) in pageNumbers.Zip(pageResults))
                {
                    if (partItem != null)
                    {
                        foundByNumber[partNum] = partItem;
                        if (partNum > highestFound) highestFound = partNum;
                        consecutiveMissesAfterHighest = 0;
                    }
                    else if (partNum > pat.CurrentPart && partNum > highestFound)
                    {
                        consecutiveMissesAfterHighest++;
                    }
                }

                cursor = pageEnd + 1;
                if (pageEnd >= pat.CurrentPart && consecutiveMissesAfterHighest >= 4)
                {
                    break;
                }
            }

            foreach (var item in foundByNumber.Values)
            {
                info.AvailableParts.Add(item);
            }

            if (highestFound >= pat.StartIndex)
            {
                info.HighestFoundPart = highestFound;
                for (int p = pat.StartIndex; p <= highestFound; p++)
                {
                    if (!foundByNumber.ContainsKey(p))
                    {
                        info.MissingPartNumbers.Add(p);
                    }
                }
                if (highestFound >= cap)
                {
                    info.HasMorePossible = true;
                }
            }

            return info;
        }

        private static async Task<PartItem?> ProbePartAsync(
            string originalUrl,
            string originalFileName,
            MultiPartPattern pat,
            int partNum,
            CancellationToken ct)
        {
            var (targetUrl, targetFileName) = BuildPartTarget(originalUrl, originalFileName, pat, partNum);
            try
            {
                using var req = new HttpRequestMessage(HttpMethod.Head, targetUrl);
                using var resp = await _httpClient.SendAsync(req, ct);
                if (resp.IsSuccessStatusCode)
                {
                    long? size = resp.Content.Headers.ContentLength;
                    return new PartItem
                    {
                        PartNumber = partNum,
                        FileName = targetFileName,
                        Url = targetUrl,
                        SizeBytes = size,
                        FormattedSize = size.HasValue ? FormatBytes(size.Value) : "Available",
                        IsSelected = true
                    };
                }
            }
            catch { }

            return null;
        }

        public static SeriesInfo DetectSeries(string url, string fileName)
        {
            var info = new SeriesInfo { OriginalUrl = url, OriginalFileName = fileName };

            var fnMatch = SeriesTokenRegex.Match(fileName ?? string.Empty);
            if (!fnMatch.Success)
            {
                // Fallback to matching season/episode in the URL path only (ignoring host and query).
                string urlPath = (Uri.TryCreate(url, UriKind.Absolute, out var parsed) ? parsed.AbsolutePath : url) ?? string.Empty;
                var pathMatch = SeriesTokenRegex.Match(urlPath);
                if (!pathMatch.Success) return info;
                PopulateSeriesMatch(info, urlPath, pathMatch, fromFileName: false);
            }
            else
            {
                PopulateSeriesMatch(info, fileName!, fnMatch, fromFileName: true);

                // Also locate the matching token inside the URL path so GenerateEpisodeBatch edits ONLY that token (W15).
                if (Uri.TryCreate(url, UriKind.Absolute, out var parsed))
                {
                    var pathMatches = SeriesTokenRegex.Matches(parsed.AbsolutePath);
                    foreach (Match pm in pathMatches)
                    {
                        if (string.Equals(pm.Value, fnMatch.Value, StringComparison.OrdinalIgnoreCase))
                        {
                            var epGroup = pm.Groups["enum_s"].Success ? pm.Groups["enum_s"] : pm.Groups["enum_x"];
                            info.UrlPathEpisodeIndex = epGroup.Index;
                            info.UrlPathEpisodeLength = epGroup.Length;
                            break;
                        }
                    }
                }
            }

            var qMatch = Regex.Match((fileName ?? "") + " " + (url ?? ""), @"(?i)(2160p|4k|1080p|720p|480p)");
            info.Quality = qMatch.Success ? qMatch.Value.ToUpperInvariant() : "HD";

            var codecMatch = Regex.Match(fileName ?? "", @"(?i)(WEB-DL|BluRay|HDTV|x264|x265|HEVC|10bit)");
            info.Codec = codecMatch.Success ? codecMatch.Value : "WEB-DL";

            var videoRoot = PathResolver.ResolveCategoryFolder(SettingsStorage.LoadFromDisk(), "Video");
            info.SuggestedFolder = Path.Combine(videoRoot, info.SeriesTitle, $"S{info.Season:D2}");
            return info;
        }

        private static void PopulateSeriesMatch(SeriesInfo info, string sourceText, Match match, bool fromFileName)
        {
            info.IsSeries = true;
            bool isSFormat = match.Groups["snum"].Success;
            info.IsXFormat = !isSFormat;

            var seasonGroup = isSFormat ? match.Groups["snum"] : match.Groups["xnum"];
            var epGroup = isSFormat ? match.Groups["enum_s"] : match.Groups["enum_x"];

            int.TryParse(seasonGroup.Value, out int season);
            int.TryParse(epGroup.Value, out int episode);
            info.Season = season > 0 ? season : 1;
            info.Episode = episode >= 0 ? episode : 1;
            info.EpisodePadWidth = Math.Max(2, epGroup.Value.Length);

            if (fromFileName)
            {
                info.FileNameEpisodeIndex = epGroup.Index;
                info.FileNameEpisodeLength = epGroup.Length;
                string prefix = sourceText[..match.Index].TrimEnd('.', '_', ' ', '-');
                info.SeriesTitle = string.IsNullOrWhiteSpace(prefix)
                    ? "Series"
                    : prefix.Replace('.', ' ').Replace('_', ' ').Trim();
            }
            else
            {
                info.UrlPathEpisodeIndex = epGroup.Index;
                info.UrlPathEpisodeLength = epGroup.Length;
                string seg = Path.GetFileName(sourceText[..match.Index].TrimEnd('/'));
                info.SeriesTitle = string.IsNullOrWhiteSpace(seg)
                    ? "Series"
                    : seg.Replace('.', ' ').Replace('_', ' ').Trim();
            }
        }

        public static List<(string Url, string FileName)> GenerateEpisodeBatch(SeriesInfo series, int startEp, int endEp)
        {
            var list = new List<(string Url, string FileName)>();
            if (!series.IsSeries || startEp < 0 || startEp > endEp) return list;

            var seenUrls = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            bool hasParsedUri = Uri.TryCreate(series.OriginalUrl, UriKind.Absolute, out var uri);

            for (int ep = startEp; ep <= endEp; ep++)
            {
                string epDigits = ep.ToString().PadLeft(series.EpisodePadWidth, '0');

                string targetFileName = series.OriginalFileName;
                if (series.FileNameEpisodeIndex >= 0 &&
                    series.FileNameEpisodeIndex + series.FileNameEpisodeLength <= targetFileName.Length)
                {
                    targetFileName = targetFileName.Substring(0, series.FileNameEpisodeIndex)
                        + epDigits
                        + targetFileName.Substring(series.FileNameEpisodeIndex + series.FileNameEpisodeLength);
                }

                string targetUrl = series.OriginalUrl;
                if (hasParsedUri && uri != null &&
                    series.UrlPathEpisodeIndex >= 0 &&
                    series.UrlPathEpisodeIndex + series.UrlPathEpisodeLength <= uri.AbsolutePath.Length)
                {
                    string path = uri.AbsolutePath;
                    string newPath = path.Substring(0, series.UrlPathEpisodeIndex)
                        + epDigits
                        + path.Substring(series.UrlPathEpisodeIndex + series.UrlPathEpisodeLength);
                    // Preserve scheme, authority, and query parameters untouched (W15).
                    targetUrl = $"{uri.Scheme}://{uri.Authority}{newPath}{uri.Query}";
                }

                if (seenUrls.Add(targetUrl))
                {
                    list.Add((targetUrl, targetFileName));
                }
            }

            return list;
        }

        public static string FormatBytes(long bytes)
        {
            if (bytes < 1024) return $"{bytes} B";
            if (bytes < 1024 * 1024) return $"{bytes / 1024.0:F1} KB";
            if (bytes < 1024 * 1024 * 1024) return $"{bytes / (1024.0 * 1024.0):F2} MB";
            return $"{bytes / (1024.0 * 1024.0 * 1024.0):F2} GB";
        }
    }
}
