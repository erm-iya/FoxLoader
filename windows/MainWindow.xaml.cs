using System;
using System.IO;
using System.Net.Http;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;

namespace ErmiyaDesktop;

/// <summary>
/// The application window. Hosts MainPage and manages tray persistence and lifecycle.
/// </summary>
public sealed partial class MainWindow : Window
{
    private const int WM_SETICON = 0x0080;
    private const int ICON_SMALL = 0;
    private const int ICON_BIG = 1;

    private const uint IMAGE_ICON = 1;
    private const uint LR_LOADFROMFILE = 0x00000010;

    private const int SW_RESTORE = 9;

    [DllImport("shell32.dll", SetLastError = true)]
    private static extern void SetCurrentProcessExplicitAppUserModelID([MarshalAs(UnmanagedType.LPWStr)] string AppID);

    [DllImport("user32.dll", CharSet = CharSet.Auto)]
    private static extern IntPtr SendMessage(IntPtr hWnd, int Msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr LoadImage(IntPtr hInst, string name, uint type, int cx, int cy, uint fuLoad);

    [DllImport("user32.dll")]
    private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

    [DllImport("user32.dll")]
    private static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern bool BringWindowToTop(IntPtr hWnd);

    private readonly IntPtr _hwnd;
    private readonly HttpClient _http = new() { Timeout = TimeSpan.FromSeconds(3) };
    private TrayManager? _trayManager;
    private bool _isExplicitExit = false;

    public MainWindow()
    {
        InitializeComponent();

        _hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);

        try
        {
            SetCurrentProcessExplicitAppUserModelID("FoxLoader.App");
        }
        catch { }

        ExtendsContentIntoTitleBar = true;
        SetTitleBar(AppTitleBar);

        SetupIcons();
        SetupTray();

        AppWindow.Closing += AppWindow_Closing;
        AppWindow.Changed += AppWindow_Changed;

        RootFrame.Navigate(typeof(MainPage));
    }

    private void SetupIcons()
    {
        string iconPath = Path.Combine(AppContext.BaseDirectory, "Assets", "AppIcon.ico");
        if (!File.Exists(iconPath))
        {
            iconPath = Path.Combine(AppContext.BaseDirectory, "Assets", "logo.ico");
        }

        if (File.Exists(iconPath))
        {
            try { AppWindow.SetIcon(iconPath); } catch { }

            try
            {
                IntPtr hIconBig = LoadImage(IntPtr.Zero, iconPath, IMAGE_ICON, 32, 32, LR_LOADFROMFILE);
                IntPtr hIconSmall = LoadImage(IntPtr.Zero, iconPath, IMAGE_ICON, 16, 16, LR_LOADFROMFILE);

                if (hIconBig != IntPtr.Zero) SendMessage(_hwnd, WM_SETICON, (IntPtr)ICON_BIG, hIconBig);
                if (hIconSmall != IntPtr.Zero) SendMessage(_hwnd, WM_SETICON, (IntPtr)ICON_SMALL, hIconSmall);
            }
            catch { }
        }
    }

    private void SetupTray()
    {
        try
        {
            _trayManager = new TrayManager(
                _hwnd,
                onOpen: RestoreAndActivate,
                onAdd: OpenAddDownloadDialog,
                onSettings: OpenSettingsPage,
                onToggleSpeedLimiter: ToggleSpeedLimiter,
                onExit: ExitApplication
            );
        }
        catch { }
    }

    public void OpenAddDownloadDialog()
    {
        RestoreAndActivate();
        if (RootFrame.Content is MainPage mainPage)
        {
            mainPage.AddDownloadBtn_Click(this, new RoutedEventArgs());
        }
    }

    public void OpenSettingsPage()
    {
        RestoreAndActivate();
        if (RootFrame.Content is MainPage mainPage)
        {
            mainPage.OpenSettings();
        }
    }

    public async void ToggleSpeedLimiter()
    {
        try
        {
            var settings = SettingsStorage.LoadFromDisk();
            settings.SpeedLimiter ??= new();
            settings.SpeedLimiter.Enabled = !settings.SpeedLimiter.Enabled;
            SettingsStorage.SaveToDisk(settings);

            var content = new StringContent(JsonSerializer.Serialize(settings), Encoding.UTF8, "application/json");
            await _http.PostAsync($"{FoxLoaderConfig.BaseUrl}/settings", content);
        }
        catch { }
    }

    private void AppWindow_Changed(AppWindow sender, AppWindowChangedEventArgs args)
    {
        if (!args.DidPresenterChange || _isExplicitExit) return;
        if (_trayManager == null || !_trayManager.IsCreated) return;

        if (sender.Presenter is OverlappedPresenter presenter && presenter.State == OverlappedPresenterState.Minimized)
        {
            bool minimizeToTray = false;
            try
            {
                minimizeToTray = SettingsStorage.LoadFromDisk()?.Ui?.MinimizeToTray ?? true;
            }
            catch { }

            if (minimizeToTray)
            {
                AppWindow.Hide();
            }
        }
    }

    private void AppWindow_Closing(AppWindow sender, AppWindowClosingEventArgs args)
    {
        if (_isExplicitExit) return;

        // Never hide the window if the tray icon failed to register, otherwise the app becomes unreachable (S07).
        if (_trayManager == null || !_trayManager.IsCreated)
        {
            CleanupBeforeNaturalClose();
            return;
        }

        bool closeToTray = true;
        try
        {
            closeToTray = SettingsStorage.LoadFromDisk()?.Ui?.CloseToTray ?? true;
        }
        catch { }

        if (closeToTray)
        {
            args.Cancel = true;
            AppWindow.Hide();
        }
        else
        {
            CleanupBeforeNaturalClose();
        }
    }

    private void CleanupBeforeNaturalClose()
    {
        _isExplicitExit = true;

        if (_trayManager != null)
        {
            _trayManager.Dispose();
            _trayManager = null;
        }

        if (Application.Current is App app)
        {
            app.StopCoreProcess();
        }

        // Defer Application.Exit until after WM_CLOSE/AppWindow.Closing unwinds to avoid WinUI 3 AV.
        DispatcherQueue.TryEnqueue(() =>
        {
            try { Application.Current?.Exit(); } catch { }
        });
    }

    public void RestoreAndActivate()
    {
        AppWindow.Show();
        ShowWindow(_hwnd, SW_RESTORE);
        BringWindowToTop(_hwnd);
        SetForegroundWindow(_hwnd);
        this.Activate();
    }

    public void ExitApplication()
    {
        CleanupBeforeNaturalClose();
        try { this.Close(); } catch { }
    }
}
