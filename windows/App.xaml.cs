using System;
using System.Collections.Generic;
using System.IO;
using Microsoft.UI.Xaml;

namespace ErmiyaDesktop;

/// <summary>
/// Provides application-specific behavior to supplement the default Application class.
/// </summary>
public partial class App : Application
{
    private Window? _window;
    private System.Diagnostics.Process? _coreProcess;

    public App()
    {
        this.InitializeComponent();

        this.UnhandledException += (s, e) =>
        {
            try
            {
                var msg = $"[UnhandledException Event]\nMessage: {e.Message}\nException: {e.Exception}\nNative HR: 0x{e.Exception?.HResult:X8}\n";
                var logDir = SettingsStorage.ProfileDirectory;
                Directory.CreateDirectory(logDir);
                File.WriteAllText(Path.Combine(logDir, "crash.log"), msg);
            }
            catch { }
            e.Handled = true;
        };

        AppDomain.CurrentDomain.UnhandledException += (s, e) =>
        {
            try
            {
                var msg = e.ExceptionObject?.ToString() ?? "Unknown domain error";
                var logDir = SettingsStorage.ProfileDirectory;
                Directory.CreateDirectory(logDir);
                File.WriteAllText(Path.Combine(logDir, "crash_domain.log"), msg);
            }
            catch { }
        };
    }

    public static MainWindow? MainWindowInstance { get; private set; }
    public static Window? CurrentWindow => MainWindowInstance;

    /// <summary>
    /// Locates the matching build of ermiya-core.exe alongside the desktop binary first (B03).
    /// </summary>
    private static string? FindCoreBinary()
    {
        var candidates = new List<string>
        {
            Path.Combine(AppContext.BaseDirectory, "ermiya-core.exe"),
            Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "target", "release", "ermiya-core.exe")),
            Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "target", "debug", "ermiya-core.exe"))
        };

        foreach (var c in candidates)
        {
            if (File.Exists(c)) return c;
        }
        return null;
    }

    private static bool IsCoreResponsive(string baseUrl)
    {
        try
        {
            using var client = new System.Net.Http.HttpClient();
            client.Timeout = TimeSpan.FromMilliseconds(2500);
            var check = client.GetAsync($"{baseUrl}/status").GetAwaiter().GetResult();
            return check.IsSuccessStatusCode;
        }
        catch
        {
            return false;
        }
    }

    protected override void OnLaunched(Microsoft.UI.Xaml.LaunchActivatedEventArgs args)
    {
        try
        {
            FoxLoaderConfig.LoadConfig();
            if (!IsCoreResponsive(FoxLoaderConfig.BaseUrl))
            {
                // Never kill unrelated ermiya-core processes by image name; rely on single-owner lock (S02).
                var corePath = FindCoreBinary();
                if (corePath != null)
                {
                    var proc = new System.Diagnostics.Process();
                    proc.StartInfo.FileName = corePath;
                    proc.StartInfo.WorkingDirectory = Path.GetDirectoryName(corePath) ?? AppContext.BaseDirectory;
                    proc.StartInfo.UseShellExecute = false;
                    proc.StartInfo.CreateNoWindow = true;
                    proc.Start();
                    _coreProcess = proc;

                    // Brief wait for owner.lock publication so FoxLoaderConfig reflects the bound port.
                    for (int i = 0; i < 10; i++)
                    {
                        System.Threading.Thread.Sleep(150);
                        FoxLoaderConfig.LoadConfig();
                        if (IsCoreResponsive(FoxLoaderConfig.BaseUrl)) break;
                    }
                }
            }
        }
        catch { }

        MainWindowInstance = new MainWindow();
        try
        {
            // Apply persisted theme after MainWindowInstance exists so RequestedTheme updates reliably (S04).
            ThemeManager.Initialize();
        }
        catch { }
        _window = MainWindowInstance;
        _window.Closed += (s, e) => StopCoreProcess();
        _window.Activate();
    }

    public void StopCoreProcess()
    {
        // Only terminate the child process owned by this desktop instance.
        if (_coreProcess != null && !_coreProcess.HasExited)
        {
            try { _coreProcess.Kill(); } catch { }
        }
    }
}
