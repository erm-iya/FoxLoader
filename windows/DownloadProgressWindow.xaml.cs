using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using ErmiyaDesktop.Localization;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace ErmiyaDesktop
{
    public sealed partial class DownloadProgressWindow : Window
    {
        private readonly DownloadItemViewModel _item;
        private readonly HttpClient _http = new() { Timeout = TimeSpan.FromSeconds(5) };
        private bool _completedHandled = false;
        private bool _hideWarned = false;

        public DownloadProgressWindow(DownloadItemViewModel item)
        {
            this.InitializeComponent();
            _item = item;

            ExtendsContentIntoTitleBar = true;
            SetTitleBar(AppTitleBar);
            AppWindow.SetIcon("Assets/AppIcon.ico");

            try
            {
                if (this.Content is FrameworkElement root)
                {
                    ThemeManager.ApplyToElement(root);
                }
            }
            catch { }

            ApplyDpiAndCenter(620, 480);

            LanguageManager.Instance.LanguageChanged += OnLanguageChanged;
            ApplyLanguage();

            HeaderFileNameText.Text = _item.FileName;
            HeaderUrlText.Text = _item.Url;
            SaveToValText.Text = Path.Combine(_item.SavePath, _item.FileName);
            ChunksItemsControl.ItemsSource = _item.Chunks;

            // Subscribe to shared MainPage status updates instead of polling /status per window (W16).
            _item.PropertyChanged += OnItemPropertyChanged;
            UpdateUIFromItem();

            this.Closed += (s, e) =>
            {
                _item.PropertyChanged -= OnItemPropertyChanged;
                LanguageManager.Instance.LanguageChanged -= OnLanguageChanged;
            };
        }

        private void OnLanguageChanged(object? sender, EventArgs e)
        {
            DispatcherQueue.TryEnqueue(ApplyLanguage);
        }

        private void ApplyLanguage()
        {
            var lm = LanguageManager.Instance;
            if (this.Content is FrameworkElement root)
            {
                root.FlowDirection = lm.CurrentFlowDirection;
            }
            AppTitleBar.Title = lm.Get("Progress_Title", "Download Status");
            TabStatusItem.Header = lm.Get("Progress_TabStatus", "Download status");
            TabSpeedItem.Header = lm.Get("Progress_TabSpeed", "Speed limiter");
            TabCompletionItem.Header = lm.Get("Progress_TabCompletion", "Options on completion");
            StatusLabelText.Text = lm.Get("Progress_Status", "Status:");
            FileSizeLabelText.Text = lm.Get("Progress_FileSize", "File size:");
            DownloadedLabelText.Text = lm.Get("Progress_Downloaded", "Downloaded:");
            TransferRateLabelText.Text = lm.Get("Progress_TransferRate", "Transfer rate:");
            TimeLeftLabelText.Text = lm.Get("Progress_TimeLeft", "Time left:");
            ResumeCapLabelText.Text = lm.Get("Progress_ResumeCap", "Resume capability:");
            SaveToLabelText.Text = lm.Get("Progress_SaveTo", "Save to:");
            OpenFileBtn.Content = lm.Get("Progress_OpenFile", "Open File");
            OpenFolderBtn.Content = lm.Get("Progress_OpenFolder", "Open Folder");
            CancelBtn.Content = lm.Get("Progress_Cancel", "Cancel");
            HideBtn.Content = lm.Get("Progress_Hide", "Hide");
            UpdateUIFromItem();
        }

        private void OnItemPropertyChanged(object? sender, PropertyChangedEventArgs e)
        {
            DispatcherQueue.TryEnqueue(UpdateUIFromItem);
        }

        [System.Runtime.InteropServices.DllImport("user32.dll")]
        private static extern uint GetDpiForWindow(IntPtr hWnd);

        private void ApplyDpiAndCenter(int baseWidth, int baseHeight)
        {
            var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
            uint dpi = GetDpiForWindow(hwnd);
            if (dpi == 0) dpi = 96;
            double scale = dpi / 96.0;

            int scaledWidth = (int)(baseWidth * scale);
            int scaledHeight = (int)(baseHeight * scale);

            var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(hwnd);
            var appWindow = AppWindow.GetFromWindowId(windowId);
            if (appWindow != null)
            {
                appWindow.Resize(new Windows.Graphics.SizeInt32(scaledWidth, scaledHeight));

                var displayArea = DisplayArea.GetFromWindowId(windowId, DisplayAreaFallback.Primary);
                if (displayArea != null)
                {
                    var centerPos = new Windows.Graphics.PointInt32(
                        displayArea.WorkArea.X + (displayArea.WorkArea.Width - scaledWidth) / 2,
                        displayArea.WorkArea.Y + (displayArea.WorkArea.Height - scaledHeight) / 2
                    );
                    appWindow.Move(centerPos);
                }
            }
        }

        private void UpdateUIFromItem()
        {
            var lm = LanguageManager.Instance;
            HeaderFileNameText.Text = _item.FileName;
            SaveToValText.Text = Path.Combine(_item.SavePath, _item.FileName);
            StatusValText.Text = _item.Status;
            FileSizeValText.Text = _item.TotalSize.HasValue
                ? PathResolver.FormatBytes(_item.TotalSize.Value)
                : lm.Get("Status_Unknown", "Unknown");
            DownloadedValText.Text = $"{PathResolver.FormatBytes(_item.DownloadedBytes)} ({_item.PercentageText})";
            TransferRateValText.Text = _item.SpeedText;
            TimeLeftValText.Text = _item.RemainingText;
            ResumeCapabilityValText.Text = string.IsNullOrWhiteSpace(_item.ResumeCapabilityText)
                ? lm.Get("Status_Unknown", "Unknown")
                : _item.ResumeCapabilityText;

            OverallProgressBar.Value = Math.Max(0, Math.Min(100, _item.Progress));
            PercentText.Text = _item.PercentageText;
            Title = $"{_item.PercentageText} - {_item.FileName}";

            bool isCompleted = PathResolver.IsCompletedStatus(_item.Status);
            bool isPaused = PathResolver.IsPausedStatus(_item.Status);

            if (isCompleted)
            {
                PauseResumeBtn.Visibility = Visibility.Collapsed;
                CancelBtn.Visibility = Visibility.Collapsed;
                OpenFileBtn.Visibility = Visibility.Visible;
                HandleCompletionOptions();
            }
            else
            {
                OpenFileBtn.Visibility = Visibility.Collapsed;
                PauseResumeBtn.Visibility = Visibility.Visible;
                CancelBtn.Visibility = Visibility.Visible;
                CancelBtn.IsEnabled = true;
                PauseResumeBtn.Content = isPaused
                    ? lm.Get("Progress_ResumeBtn", "Resume")
                    : lm.Get("Progress_Pause", "Pause");
            }
        }

        private void ShowNotice(string message, InfoBarSeverity severity)
        {
            ActionNoticeBar.Message = message;
            ActionNoticeBar.Severity = severity;
            ActionNoticeBar.IsOpen = true;
        }

        private void HandleCompletionOptions()
        {
            if (_completedHandled) return;
            _completedHandled = true;

            var fullPath = Path.Combine(_item.SavePath, _item.FileName);

            if (OptionOpenFileCheck.IsChecked == true && File.Exists(fullPath))
            {
                try { Process.Start(new ProcessStartInfo { FileName = fullPath, UseShellExecute = true }); }
                catch { }
            }

            if (OptionOpenFolderCheck.IsChecked == true)
            {
                try
                {
                    if (File.Exists(fullPath))
                        Process.Start("explorer.exe", $"/select,\"{fullPath}\"");
                    else if (Directory.Exists(_item.SavePath))
                        Process.Start("explorer.exe", $"\"{_item.SavePath}\"");
                }
                catch { }
            }

            if (OptionShutdownCheck.IsChecked == true)
            {
                Process.Start("shutdown.exe", "/s /t 60 /c \"FoxLoader: Download completed. Shutting down in 60 seconds.\"");
            }
            else if (OptionSleepCheck.IsChecked == true)
            {
                Process.Start("rundll32.exe", "powrprof.dll,SetSuspendState 0,1,0");
            }

            if (OptionCloseWindowCheck.IsChecked == true)
            {
                this.Close();
            }
        }

        private async void PauseResumeBtn_Click(object sender, RoutedEventArgs e)
        {
            try
            {
                bool isPaused = PathResolver.IsPausedStatus(_item.Status);
                string endpoint = isPaused ? "/resume" : "/pause";
                var payload = new { id = _item.Id };
                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var res = await _http.PostAsync(FoxLoaderConfig.BaseUrl + endpoint, content);
                if (!res.IsSuccessStatusCode)
                {
                    ShowNotice($"Action rejected (HTTP {(int)res.StatusCode}).", InfoBarSeverity.Error);
                    return;
                }

                _item.Status = isPaused ? "Resuming..." : "Paused";
                UpdateUIFromItem();
            }
            catch (Exception ex)
            {
                ShowNotice($"Core unreachable: {ex.Message}", InfoBarSeverity.Error);
            }
        }

        private async void CancelBtn_Click(object sender, RoutedEventArgs e)
        {
            if (PathResolver.IsCompletedStatus(_item.Status)) return;

            var settings = SettingsStorage.LoadFromDisk();
            bool deleteFiles = settings?.Engine?.DeleteFileOnCancel ?? false;

            var confirm = new ContentDialog
            {
                Title = LanguageManager.Instance.Get("Progress_Cancel", "Cancel Download"),
                Content = deleteFiles
                    ? "Cancel this download and remove its partial file from disk?"
                    : "Cancel this download and remove it from the active list?",
                PrimaryButtonText = LanguageManager.Instance.Get("Common_Delete", "Cancel Download"),
                CloseButtonText = LanguageManager.Instance.Get("Common_Cancel", "Keep Downloading"),
                DefaultButton = ContentDialogButton.Close,
                XamlRoot = (this.Content as FrameworkElement)?.XamlRoot
            };

            var choice = await confirm.ShowAsync();
            if (choice != ContentDialogResult.Primary) return;

            try
            {
                var payload = new { id = _item.Id, delete_from_disk = deleteFiles };
                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var res = await _http.PostAsync(FoxLoaderConfig.BaseUrl + "/delete", content);
                if (!res.IsSuccessStatusCode)
                {
                    ShowNotice($"Cancel failed (HTTP {(int)res.StatusCode}).", InfoBarSeverity.Error);
                    return;
                }
                this.Close();
            }
            catch (Exception ex)
            {
                ShowNotice($"Cancel failed: {ex.Message}", InfoBarSeverity.Error);
            }
        }

        private void HideBtn_Click(object sender, RoutedEventArgs e)
        {
            bool hasPendingAction = !PathResolver.IsCompletedStatus(_item.Status) &&
                (OptionShutdownCheck.IsChecked == true ||
                 OptionSleepCheck.IsChecked == true ||
                 OptionOpenFileCheck.IsChecked == true ||
                 OptionOpenFolderCheck.IsChecked == true);

            if (hasPendingAction && !_hideWarned)
            {
                _hideWarned = true;
                ShowNotice("Completion actions run while this window stays open. Click Hide again to close anyway.", InfoBarSeverity.Warning);
                return;
            }

            this.Close();
        }

        private void OpenFileBtn_Click(object sender, RoutedEventArgs e)
        {
            var fullPath = Path.Combine(_item.SavePath, _item.FileName);
            if (File.Exists(fullPath))
            {
                try { Process.Start(new ProcessStartInfo { FileName = fullPath, UseShellExecute = true }); }
                catch { }
            }
        }

        private void OpenFolderBtn_Click(object sender, RoutedEventArgs e)
        {
            var fullPath = Path.Combine(_item.SavePath, _item.FileName);
            try
            {
                if (File.Exists(fullPath))
                    Process.Start("explorer.exe", $"/select,\"{fullPath}\"");
                else if (Directory.Exists(_item.SavePath))
                    Process.Start("explorer.exe", $"\"{_item.SavePath}\"");
            }
            catch { }
        }

        private void JobSpeedLimiterToggle_Toggled(object sender, RoutedEventArgs e)
        {
            JobSpeedLimitBox.IsEnabled = JobSpeedLimiterToggle.IsOn;
        }

        private async void ApplySpeedLimit_Click(object sender, RoutedEventArgs e)
        {
            try
            {
                ulong limitBytes = JobSpeedLimiterToggle.IsOn ? (ulong)Math.Max(0, JobSpeedLimitBox.Value * 1024.0) : 0;
                var payload = new { id = _item.Id, speed_limit = limitBytes };
                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var res = await _http.PostAsync(FoxLoaderConfig.BaseUrl + "/speed_limit", content);
                if (!res.IsSuccessStatusCode)
                {
                    ShowNotice($"Speed limit rejected (HTTP {(int)res.StatusCode}).", InfoBarSeverity.Error);
                }
                else
                {
                    ShowNotice(limitBytes > 0 ? $"Limit applied: {JobSpeedLimitBox.Value:0} KB/s" : "Speed limit cleared.", InfoBarSeverity.Success);
                }
            }
            catch (Exception ex)
            {
                ShowNotice($"Speed limit error: {ex.Message}", InfoBarSeverity.Error);
            }
        }
    }
}
