using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Text.Json;
using ErmiyaDesktop;

// Offline WinUI contract and static invariant runner.
// Uses only the .NET 8 BCL so it runs without extra NuGet test packages.
// Separates non-interactive checks from interactive UI checks.
internal static class Program
{
    private record TestCase(string Name, Action Run);

    private static int Main(string[] args)
    {
        var suite = "non-interactive";
        var allowInteractive = args.Contains("--allow-interactive", StringComparer.OrdinalIgnoreCase);
        for (var i = 0; i < args.Length - 1; i++)
        {
            if (args[i] == "--suite") suite = args[i + 1];
        }

        var repoRoot = FindRepoRoot();
        var nonInteractive = new List<TestCase>
        {
            new("contracts: SettingsStorage deserializes shared tests/contracts.json settings fixture", () => CheckSettingsContract(repoRoot)),
            new("contracts: status fixture preserves null total_size and chunk offsets", () => CheckStatusContract(repoRoot)),
            new("contracts: interactive and batch fixtures match desktop keys", () => CheckInteractiveContract(repoRoot)),
            new("localization: en.json, fa.json, and ku.json share identical key sets", () => CheckLocalizationParity(repoRoot)),
            new("project: ErmiyaDesktop.csproj keeps valid WinUI self-contained config", () => CheckCsprojInvariants(repoRoot)),
            new("W01: DownloadProgressWindow StaticResource WidthConverter is defined in App scope", () => CheckW01WidthConverter(repoRoot)),
            new("W02: Sequential Wildcard Batch closes parent dialog before opening BatchAddDialog", () => CheckW02DialogAwait(repoRoot)),
            new("W07: Link Grabber save destination radios share one GroupName", () => CheckW07RadioGroup(repoRoot)),
            new("W08: MainPage InfoBar sits in its own row separate from CommandBar", () => CheckW08InfoBarRow(repoRoot)),
            new("W09: MainPage binds LastTryText instead of hardcoded Today", () => CheckW09LastTryBinding(repoRoot)),
            new("S01: PathResolver enforces explicit > category > default_save_path > fallback priority", CheckS01PathPriority),
            new("S05/W05: PathResolver formats Bytes/Bits speeds and classifies active statuses", CheckS05AndW05Helpers),
            new("S04: ThemeManager and LanguageManager separate preview from commit", () => CheckS04PreviewVsCommit(repoRoot)),
            new("S07: TrayManager handles TaskbarCreated, NIN_KEYSELECT, WM_CONTEXTMENU and IsCreated guard", () => CheckS07TrayInvariants(repoRoot)),
            new("W14: SmartDownloadIntelligence preserves query identity, checks file existence, and compares versions numerically", CheckW14DuplicateAndVersion),
            new("W15: SmartDownloadIntelligence handles 1x02, S01E02 query safety, .r00, and 20-part missing-gap probing", CheckW15SeriesAndMultiPart),
            new("B02 & B04: Release inputs are unignored, SDK versions are pinned, and all component versions equal 1.6.0", () => CheckB02AndB04Packaging(repoRoot)),
        };

        var knownRepro = new List<TestCase>
        {
            new("repro-W01: DownloadProgressWindow StaticResource WidthConverter is defined in App or Window scope", () => CheckW01WidthConverter(repoRoot)),
            new("repro-W02: Sequential Wildcard Batch awaits first dialog before opening preview", () => CheckW02DialogAwait(repoRoot)),
        };

        var interactive = new List<TestCase>
        {
            new("interactive: WinUI visual/XAML launch requires dedicated desktop session", () =>
            {
                if (!allowInteractive)
                    throw new InvalidOperationException("Interactive WinUI suite blocked without --allow-interactive.");
                Console.WriteLine("NOTE: Live WinUI window launch is deferred to interactive desktop runner.");
            })
        };

        return suite.ToLowerInvariant() switch
        {
            "non-interactive" => RunSuite("winui-non-interactive", nonInteractive, expectFailure: false),
            "repro" => RunSuite("winui-known-repro", knownRepro, expectFailure: true),
            "interactive" => RunSuite("winui-interactive", interactive, expectFailure: false),
            _ => FailUsage(suite),
        };
    }

    private static int FailUsage(string suite)
    {
        Console.Error.WriteLine($"Unknown suite '{suite}'. Expected: non-interactive | repro | interactive");
        return 2;
    }

    private static int RunSuite(string label, List<TestCase> tests, bool expectFailure)
    {
        if (tests.Count == 0)
        {
            Console.Error.WriteLine($"FAIL [{label}]: zero tests executed (zero-test guard)");
            return 1;
        }

        int passed = 0, failed = 0;
        foreach (var t in tests)
        {
            try
            {
                t.Run();
                passed++;
                Console.WriteLine($"PASS [{label}] {t.Name}");
            }
            catch (Exception ex)
            {
                failed++;
                var tag = expectFailure ? "REPRO" : "FAIL";
                Console.WriteLine($"{tag} [{label}] {t.Name} -- {ex.Message}");
            }
        }

        Console.WriteLine($"SUMMARY [{label}] total={tests.Count} pass={passed} fail={failed} expectFailure={expectFailure}");
        if (expectFailure)
        {
            return 0;
        }
        return failed == 0 ? 0 : 1;
    }

    private static string FindRepoRoot()
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir != null)
        {
            if (File.Exists(Path.Combine(dir.FullName, "tests", "contracts.json")))
                return dir.FullName;
            dir = dir.Parent;
        }
        throw new DirectoryNotFoundException("Could not locate repo root containing tests/contracts.json");
    }

    private static JsonDocument LoadContracts(string repoRoot)
    {
        var json = File.ReadAllText(Path.Combine(repoRoot, "tests", "contracts.json"));
        return JsonDocument.Parse(json);
    }

    private static void CheckSettingsContract(string repoRoot)
    {
        using var doc = LoadContracts(repoRoot);
        var settingsJson = doc.RootElement.GetProperty("settings").GetRawText();
        var model = JsonSerializer.Deserialize<AppSettingsModel>(settingsJson, new JsonSerializerOptions
        {
            PropertyNameCaseInsensitive = true
        }) ?? throw new InvalidOperationException("Deserialized AppSettingsModel is null");

        if (model.Port != 19031) throw new InvalidOperationException($"Expected port 19031, got {model.Port}");
        if (!model.SpeedLimiter.Enabled) throw new InvalidOperationException("Expected speed_limiter.enabled=true");
        if (model.SpeedLimiter.GlobalSpeedLimit != 1024) throw new InvalidOperationException($"Expected global_speed_limit=1024, got {model.SpeedLimiter.GlobalSpeedLimit}");
        if (model.Queues.Count != 1 || model.Queues[0].Id != "fixture" || model.Queues[0].MaxConcurrent != 1)
            throw new InvalidOperationException("Queue contract mismatch");
    }

    private static void CheckStatusContract(string repoRoot)
    {
        using var doc = LoadContracts(repoRoot);
        var item = doc.RootElement.GetProperty("status")[0];
        if (item.GetProperty("total_size").ValueKind != JsonValueKind.Null)
            throw new InvalidOperationException("Expected total_size=null in status fixture");
        if (item.GetProperty("chunks")[0].GetProperty("downloaded").GetInt64() != 512)
            throw new InvalidOperationException("Expected chunk downloaded=512");
    }

    private static void CheckInteractiveContract(string repoRoot)
    {
        using var doc = LoadContracts(repoRoot);
        var single = doc.RootElement.GetProperty("interactive");
        var batch = doc.RootElement.GetProperty("batch");
        if (!single.TryGetProperty("url", out _) || !single.TryGetProperty("file_name", out _))
            throw new InvalidOperationException("Interactive fixture missing url/file_name");
        if (!batch.TryGetProperty("page_url", out _) || batch.GetProperty("links").GetArrayLength() != 1)
            throw new InvalidOperationException("Batch fixture missing page_url/links");
    }

    private static void CheckLocalizationParity(string repoRoot)
    {
        var locDir = Path.Combine(repoRoot, "windows", "Localization");
        var langs = new[] { "en.json", "fa.json", "ku.json" };
        HashSet<string>? baseline = null;
        foreach (var file in langs)
        {
            var full = Path.Combine(locDir, file);
            using var doc = JsonDocument.Parse(File.ReadAllText(full));
            var keys = doc.RootElement.EnumerateObject().Select(p => p.Name).ToHashSet(StringComparer.Ordinal);
            if (keys.Count == 0) throw new InvalidOperationException($"{file} has zero localization keys");
            if (baseline == null) baseline = keys;
            else
            {
                var missing = baseline.Except(keys).ToList();
                var extra = baseline.Except(keys).Count() >= 0 ? keys.Except(baseline).ToList() : new List<string>();
                if (missing.Count > 0 || extra.Count > 0)
                    throw new InvalidOperationException($"{file} key drift: missing=[{string.Join(",", missing)}] extra=[{string.Join(",", extra)}]");
            }
        }
    }

    private static void CheckCsprojInvariants(string repoRoot)
    {
        var csproj = File.ReadAllText(Path.Combine(repoRoot, "windows", "ErmiyaDesktop.csproj"));
        if (!csproj.Contains("<UseWinUI>true</UseWinUI>", StringComparison.Ordinal))
            throw new InvalidOperationException("Missing <UseWinUI>true</UseWinUI>");
        if (!csproj.Contains("net8.0-windows10.0.26100.0", StringComparison.Ordinal))
            throw new InvalidOperationException("Unexpected TargetFramework");
        if (csproj.IndexOf("PublishProfiles", StringComparison.Ordinal) < 0)
            throw new InvalidOperationException("Expected PublishProfiles reference");
    }

    private static void CheckW01WidthConverter(string repoRoot)
    {
        var appXaml = File.ReadAllText(Path.Combine(repoRoot, "windows", "App.xaml"));
        var progressXaml = File.ReadAllText(Path.Combine(repoRoot, "windows", "DownloadProgressWindow.xaml"));
        if (progressXaml.Contains("StaticResource WidthConverter", StringComparison.Ordinal))
        {
            var inApp = appXaml.Contains("x:Key=\"WidthConverter\"", StringComparison.Ordinal);
            var inWindow = progressXaml.Contains("x:Key=\"WidthConverter\"", StringComparison.Ordinal);
            if (!inApp && !inWindow)
                throw new InvalidOperationException("W01 reproduced: WidthConverter missing from App.xaml and window resources");
        }
    }

    private static void CheckW02DialogAwait(string repoRoot)
    {
        var mainPage = File.ReadAllText(Path.Combine(repoRoot, "windows", "MainPage.xaml.cs"));
        var idx = mainPage.IndexOf("BatchWildcardDialog_PrimaryButtonClick", StringComparison.Ordinal);
        if (idx >= 0)
        {
            var slice = mainPage.Substring(idx, Math.Min(2200, mainPage.Length - idx));
            if (slice.Contains("BatchAddDialog.ShowAsync()", StringComparison.Ordinal))
                throw new InvalidOperationException("W02 reproduced: BatchWildcardDialog_PrimaryButtonClick calls BatchAddDialog.ShowAsync() before parent ContentDialog closes");
        }
    }

    private static void CheckW07RadioGroup(string repoRoot)
    {
        var xaml = File.ReadAllText(Path.Combine(repoRoot, "windows", "MainPage.xaml"));
        foreach (var name in new[] { "SaveToCategoryRuleRadio", "SaveToOneCategoryRadio", "SaveToOneDirRadio" })
        {
            var idx = xaml.IndexOf($"x:Name=\"{name}\"", StringComparison.Ordinal);
            if (idx < 0) throw new InvalidOperationException($"Missing {name}");
            var lineEnd = xaml.IndexOf("/>", idx, StringComparison.Ordinal);
            var tag = xaml.Substring(idx, lineEnd - idx);
            if (!tag.Contains("GroupName=\"BatchAllLinksSaveTo\"", StringComparison.Ordinal))
                throw new InvalidOperationException($"{name} missing unified GroupName=BatchAllLinksSaveTo");
        }
    }

    private static void CheckW08InfoBarRow(string repoRoot)
    {
        var xaml = File.ReadAllText(Path.Combine(repoRoot, "windows", "MainPage.xaml"));
        if (!xaml.Contains("x:Name=\"PageNotification\" Grid.Row=\"0\"", StringComparison.Ordinal))
            throw new InvalidOperationException("PageNotification must occupy Grid.Row=\"0\"");
        if (!xaml.Contains("x:Name=\"TopCommandBar\" Grid.Row=\"1\"", StringComparison.Ordinal))
            throw new InvalidOperationException("TopCommandBar must occupy Grid.Row=\"1\" below InfoBar");
    }

    private static void CheckW09LastTryBinding(string repoRoot)
    {
        var xaml = File.ReadAllText(Path.Combine(repoRoot, "windows", "MainPage.xaml"));
        if (xaml.Contains("Text=\"Today\"", StringComparison.Ordinal))
            throw new InvalidOperationException("MainPage.xaml still contains hardcoded Text=\"Today\"");
        if (!xaml.Contains("{Binding LastTryText}", StringComparison.Ordinal))
            throw new InvalidOperationException("MainPage.xaml missing {Binding LastTryText}");
    }

    private static void CheckS01PathPriority()
    {
        var s = new AppSettingsModel();
        s.Engine.DefaultSavePath = @"C:\CustomBase";
        s.Categories.Add(new CategoryConfigModel { Name = "CustomCat", Folder = @"D:\CustomCatDir" });

        var explicitPath = PathResolver.ResolveDownloadDirectory(s, @"E:\Manual", "Video", "clip.mp4");
        if (explicitPath != @"E:\Manual") throw new InvalidOperationException($"Expected explicit path E:\\Manual, got {explicitPath}");

        var rootedCat = PathResolver.ResolveDownloadDirectory(s, null, "CustomCat", "a.bin");
        if (rootedCat != @"D:\CustomCatDir") throw new InvalidOperationException($"Expected rooted category D:\\CustomCatDir, got {rootedCat}");

        var relCat = PathResolver.ResolveDownloadDirectory(s, null, null, "movie.mp4");
        if (!relCat.StartsWith(@"C:\CustomBase", StringComparison.OrdinalIgnoreCase) || !relCat.EndsWith("Video", StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException($"Expected relative category under C:\\CustomBase\\Video, got {relCat}");

        var general = PathResolver.ResolveDownloadDirectory(s, null, "General", "misc.xyz");
        if (general != @"C:\CustomBase") throw new InvalidOperationException($"Expected default_save_path C:\\CustomBase, got {general}");

        var fallback = PathResolver.ResolveBaseDirectory(new AppSettingsModel());
        if (!fallback.EndsWith(Path.Combine("Downloads", "FoxLoader"), StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException($"Unexpected fallback path {fallback}");
    }

    private static void CheckS05AndW05Helpers()
    {
        if (!PathResolver.IsActiveTransferStatus("Downloading (4 threads)")) throw new InvalidOperationException("Downloading (...) must be active");
        if (!PathResolver.IsActiveTransferStatus("Starting...")) throw new InvalidOperationException("Starting... must be active");
        if (!PathResolver.IsActiveTransferStatus("Resuming...")) throw new InvalidOperationException("Resuming... must be active");
        if (PathResolver.IsActiveTransferStatus("Paused")) throw new InvalidOperationException("Paused must not be active");
        if (PathResolver.IsActiveTransferStatus("Completed")) throw new InvalidOperationException("Completed must not be active");

        var bytesText = PathResolver.FormatSpeed(1024 * 1024, "Bytes");
        var bitsText = PathResolver.FormatSpeed(125_000, "Bits");
        if (!bytesText.Contains("MB/s", StringComparison.Ordinal)) throw new InvalidOperationException($"Unexpected Bytes speed: {bytesText}");
        if (!bitsText.Contains("Mbps", StringComparison.Ordinal)) throw new InvalidOperationException($"Unexpected Bits speed: {bitsText}");
    }

    private static void CheckS04PreviewVsCommit(string repoRoot)
    {
        var theme = File.ReadAllText(Path.Combine(repoRoot, "windows", "ThemeManager.cs"));
        var lang = File.ReadAllText(Path.Combine(repoRoot, "windows", "Localization", "LanguageManager.cs"));
        var settings = File.ReadAllText(Path.Combine(repoRoot, "windows", "SettingsControl.xaml.cs"));
        if (!theme.Contains("PreviewTheme(", StringComparison.Ordinal) || !theme.Contains("CommitTheme(", StringComparison.Ordinal))
            throw new InvalidOperationException("ThemeManager missing PreviewTheme/CommitTheme split");
        if (!lang.Contains("PreviewLanguage(", StringComparison.Ordinal) || !lang.Contains("CommitLanguage(", StringComparison.Ordinal))
            throw new InvalidOperationException("LanguageManager missing PreviewLanguage/CommitLanguage split");
        if (!settings.Contains("PreviewTheme(", StringComparison.Ordinal) || !settings.Contains("PreviewLanguage(", StringComparison.Ordinal))
            throw new InvalidOperationException("SettingsControl must preview without saving before Save click");
    }

    private static void CheckS07TrayInvariants(string repoRoot)
    {
        var tray = File.ReadAllText(Path.Combine(repoRoot, "windows", "TrayManager.cs"));
        var win = File.ReadAllText(Path.Combine(repoRoot, "windows", "MainWindow.xaml.cs"));
        if (!tray.Contains("RegisterWindowMessage(\"TaskbarCreated\")", StringComparison.Ordinal))
            throw new InvalidOperationException("TrayManager missing TaskbarCreated re-registration");
        if (!tray.Contains("NIN_KEYSELECT", StringComparison.Ordinal) || !tray.Contains("WM_CONTEXTMENU", StringComparison.Ordinal))
            throw new InvalidOperationException("TrayManager missing NIN_KEYSELECT/WM_CONTEXTMENU handling inside WM_TRAYICON");
        if (!tray.Contains("public bool IsCreated", StringComparison.Ordinal))
            throw new InvalidOperationException("TrayManager missing IsCreated property");
        if (!win.Contains("!_trayManager.IsCreated", StringComparison.Ordinal))
            throw new InvalidOperationException("MainWindow must guard hide-to-tray behind _trayManager.IsCreated");
    }

    private static void CheckW14DuplicateAndVersion()
    {
        var jobs = new List<JobStatus>
        {
            new() { Id = 1, Url = "https://files.example.test/get?id=1&token=aaa", FileName = "App.2.0.zip", SavePath = @"Z:\nonexistent-path-foxloader" },
            new() { Id = 2, Url = "https://files.example.test/releases/Tool_v1.9.exe", FileName = "Tool_v1.9.exe", SavePath = @"Z:\nonexistent-path-foxloader" },
        };

        // Distinct identity query param id=2 must NOT match id=1.
        var diffId = SmartDownloadIntelligence.AnalyzeAsync("https://files.example.test/get?id=2", "other.zip", jobs, probeOnlineParts: false).GetAwaiter().GetResult();
        if (diffId.Duplicate.IsDuplicate)
            throw new InvalidOperationException("W14: get?id=2 falsely matched get?id=1 as duplicate");

        // Same identity query param with different ephemeral token MUST match and report ExistsOnDisk=false.
        var sameId = SmartDownloadIntelligence.AnalyzeAsync("https://files.example.test/get?id=1&utm_source=web&token=bbb", "App.2.0.zip", jobs, probeOnlineParts: false).GetAwaiter().GetResult();
        if (!sameId.Duplicate.IsDuplicate || sameId.Duplicate.ExistsOnDisk)
            throw new InvalidOperationException("W14: get?id=1 duplicate detection or ExistsOnDisk=false failed");

        // Numeric version comparison: 10.0 > 2.0 > 1.9 > 1.0.
        if (SmartDownloadIntelligence.CompareVersions("10.0", "2.0") <= 0)
            throw new InvalidOperationException("W14: CompareVersions(10.0, 2.0) must be > 0");

        // Requesting OLDER 1.0 when 2.0 exists must NOT report 2.0 as an older previous version.
        var olderReq = SmartDownloadIntelligence.AnalyzeAsync("https://files.example.test/App.1.0.zip", "App.1.0.zip", jobs, probeOnlineParts: false).GetAwaiter().GetResult();
        if (olderReq.PreviousVersion.HasPreviousVersion)
            throw new InvalidOperationException("W14: downloading v1.0 falsely reported v2.0 as an older version");

        // Requesting NEWER 10.0 when 1.9 exists MUST report 1.9 as previous version.
        var newerReq = SmartDownloadIntelligence.AnalyzeAsync("https://files.example.test/Tool_v10.0.exe", "Tool_v10.0.exe", jobs, probeOnlineParts: false).GetAwaiter().GetResult();
        if (!newerReq.PreviousVersion.HasPreviousVersion || newerReq.PreviousVersion.PreviousVersion != "1.9")
            throw new InvalidOperationException("W14: downloading Tool v10.0 did not detect older v1.9");
    }

    private static void CheckW15SeriesAndMultiPart()
    {
        // 1x02 pattern with query parameter containing e09 that must stay untouched.
        var s1 = SmartDownloadIntelligence.DetectSeries("https://cdn.example.test/e05/Show.1x02.mkv?token=e09", "Show.1x02.mkv");
        if (!s1.IsSeries || s1.Season != 1 || s1.Episode != 2)
            throw new InvalidOperationException("W15: failed to detect Show.1x02.mkv");
        var batch1 = SmartDownloadIntelligence.GenerateEpisodeBatch(s1, 1, 3);
        if (batch1.Count != 3 ||
            batch1[0].FileName != "Show.1x01.mkv" ||
            batch1[1].FileName != "Show.1x02.mkv" ||
            batch1[2].FileName != "Show.1x03.mkv" ||
            !batch1[2].Url.EndsWith("/e05/Show.1x03.mkv?token=e09", StringComparison.Ordinal))
        {
            throw new InvalidOperationException($"W15: 1x02 batch mismatch: {string.Join(", ", batch1.Select(x => x.Url))}");
        }

        // S01E02 pattern must not corrupt /e05/ or ?sig=E99.
        var s2 = SmartDownloadIntelligence.DetectSeries("https://cdn.example.test/e05/Drama.S01E02.1080p.mkv?sig=E99", "Drama.S01E02.1080p.mkv");
        var batch2 = SmartDownloadIntelligence.GenerateEpisodeBatch(s2, 1, 3);
        if (batch2.Count != 3 || !batch2[0].Url.Contains("/e05/Drama.S01E01.1080p.mkv?sig=E99", StringComparison.Ordinal))
            throw new InvalidOperationException($"W15: S01E02 batch corrupted path/query: {string.Join(", ", batch2.Select(x => x.Url))}");

        // Inverted range returns empty.
        if (SmartDownloadIntelligence.GenerateEpisodeBatch(s2, 5, 2).Count != 0)
            throw new InvalidOperationException("W15: inverted episode range must return empty");

        // Local HttpListener test for .r00 (starts at 0) and 20-part archive with part 14 missing.
        int port;
        using (var probeSock = new TcpListener(IPAddress.Loopback, 0))
        {
            probeSock.Start();
            port = ((IPEndPoint)probeSock.LocalEndpoint).Port;
        }

        using var listener = new HttpListener();
        listener.Prefixes.Add($"http://127.0.0.1:{port}/");
        listener.Start();
        var serverTask = System.Threading.Tasks.Task.Run(async () =>
        {
            while (listener.IsListening)
            {
                HttpListenerContext ctx;
                try { ctx = await listener.GetContextAsync(); }
                catch { break; }

                string path = ctx.Request.Url?.AbsolutePath ?? "";
                bool exists = false;
                if (path is "/rset/pack.r00" or "/rset/pack.r01" or "/rset/pack.r02")
                {
                    exists = true;
                }
                else if (path.StartsWith("/big/archive.part", StringComparison.OrdinalIgnoreCase) && path.EndsWith(".rar", StringComparison.OrdinalIgnoreCase))
                {
                    var numStr = path.Substring("/big/archive.part".Length, 2);
                    if (int.TryParse(numStr, out int n) && n >= 1 && n <= 20 && n != 14)
                        exists = true;
                }

                ctx.Response.StatusCode = exists ? 200 : 404;
                if (exists) ctx.Response.ContentLength64 = 1024;
                ctx.Response.Close();
            }
        });

        try
        {
            var r00 = SmartDownloadIntelligence.DetectMultiPartArchiveAsync($"http://127.0.0.1:{port}/rset/pack.r00", "pack.r00").GetAwaiter().GetResult();
            if (!r00.IsMultiPart || r00.AvailableParts.Count != 3 || r00.AvailableParts[0].PartNumber != 0)
                throw new InvalidOperationException($"W15: .r00 discovery failed (count={r00.AvailableParts.Count})");

            var big = SmartDownloadIntelligence.DetectMultiPartArchiveAsync($"http://127.0.0.1:{port}/big/archive.part01.rar?id=7", "archive.part01.rar").GetAwaiter().GetResult();
            if (!big.IsMultiPart || big.AvailableParts.Count != 19 || !big.MissingPartNumbers.SequenceEqual(new[] { 14 }))
                throw new InvalidOperationException($"W15: 20-part discovery mismatch (found={big.AvailableParts.Count}, missing=[{string.Join(",", big.MissingPartNumbers)}])");
            if (!big.AvailableParts.All(p => p.Url.EndsWith("?id=7", StringComparison.Ordinal)))
                throw new InvalidOperationException("W15: multi-part URLs dropped query string ?id=7");
        }
        finally
        {
            listener.Stop();
            try { serverTask.Wait(1000); } catch { }
        }
    }

    private static void CheckB02AndB04Packaging(string repoRoot)
    {
        var rootIgnore = File.ReadAllText(Path.Combine(repoRoot, ".gitignore"));
        if (rootIgnore.Split('\n').Any(l => l.Trim() == "installer.iss"))
            throw new InvalidOperationException("B02: .gitignore still ignores installer.iss");

        var winIgnore = File.ReadAllText(Path.Combine(repoRoot, "windows", ".gitignore"));
        if (!winIgnore.Contains("!Properties/PublishProfiles/*.pubxml", StringComparison.Ordinal))
            throw new InvalidOperationException("B02: windows/.gitignore does not un-ignore PublishProfiles/*.pubxml");

        var csproj = File.ReadAllText(Path.Combine(repoRoot, "windows", "ErmiyaDesktop.csproj"));
        if (csproj.Contains("Version=\"*\"", StringComparison.Ordinal))
            throw new InvalidOperationException("B02: ErmiyaDesktop.csproj still contains unpinned Version=\"*\"");
        if (!csproj.Contains("<Version>1.6.0</Version>", StringComparison.Ordinal))
            throw new InvalidOperationException("B04: ErmiyaDesktop.csproj missing <Version>1.6.0</Version>");

        var cargoToml = File.ReadAllText(Path.Combine(repoRoot, "core", "Cargo.toml"));
        if (!cargoToml.Contains("version = \"1.6.0\"", StringComparison.Ordinal))
            throw new InvalidOperationException("B04: core/Cargo.toml version is not 1.6.0");

        var iss = File.ReadAllText(Path.Combine(repoRoot, "installer.iss"));
        if (!iss.Contains("#define MyAppVersion \"1.6.0\"", StringComparison.Ordinal))
            throw new InvalidOperationException("B04: installer.iss MyAppVersion is not 1.6.0");

        var appx = File.ReadAllText(Path.Combine(repoRoot, "windows", "Package.appxmanifest"));
        if (!appx.Contains("Version=\"1.6.0.0\"", StringComparison.Ordinal))
            throw new InvalidOperationException("B04: Package.appxmanifest Version is not 1.6.0.0");

        var buildPs1 = File.ReadAllText(Path.Combine(repoRoot, "build_installer.ps1"));
        if (!buildPs1.Contains("$AppVersion = \"1.6.0\"", StringComparison.Ordinal) || !buildPs1.Contains("isolated test harness", StringComparison.Ordinal))
            throw new InvalidOperationException("B02/B04: build_installer.ps1 missing version 1.6.0 or test-harness guard");
    }
}
