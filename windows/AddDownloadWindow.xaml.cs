using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using ErmiyaDesktop.Localization;

namespace ErmiyaDesktop
{
    public sealed partial class AddDownloadWindow : Window
    {
        [DllImport("User32.dll")]
        private static extern uint GetDpiForWindow(IntPtr hwnd);

        [DllImport("User32.dll", SetLastError = true)]
        private static extern bool SetForegroundWindow(IntPtr hWnd);

        [DllImport("User32.dll", SetLastError = true)]
        private static extern bool BringWindowToTop(IntPtr hWnd);

        [DllImport("User32.dll", SetLastError = true)]
        private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

        private static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
        private static readonly IntPtr HWND_NOTOPMOST = new IntPtr(-2);
        private const uint SWP_NOSIZE = 0x0001;
        private const uint SWP_NOMOVE = 0x0002;
        private const uint SWP_SHOWWINDOW = 0x0040;

        private AppSettingsModel _settings = new();
        private bool _isManualPathChange = false;
        private int _probeVersion = 0;
        private CancellationTokenSource? _probeCts;
        private bool _suppressUrlEvents = false;

        private string? _duplicateFilePath;
        private string? _previousVersionFilePath;
        private MultiPartInfo? _multiPartInfo;
        private SeriesInfo? _seriesInfo;

        public AddDownloadWindow(string url, string fileName)
        {
            this.InitializeComponent();

            IntPtr hWnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
            var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(hWnd);
            var appWindow = AppWindow.GetFromWindowId(windowId);

            // Extend content into title bar to remove the legacy black title bar
            this.ExtendsContentIntoTitleBar = true;
            this.SetTitleBar(CustomHeaderGrid);

            if (AppWindowTitleBar.IsCustomizationSupported())
            {
                var titleBar = appWindow.TitleBar;
                titleBar.ExtendsContentIntoTitleBar = true;
                titleBar.ButtonBackgroundColor = Colors.Transparent;
                titleBar.ButtonInactiveBackgroundColor = Colors.Transparent;
                titleBar.ButtonHoverBackgroundColor = ColorHelper.FromArgb(40, 255, 255, 255);
                titleBar.ButtonPressedBackgroundColor = ColorHelper.FromArgb(60, 255, 255, 255);
            }

            // Calculate DPI-aware window dimensions
            uint dpi = GetDpiForWindow(hWnd);
            float scale = dpi > 0 ? (dpi / 96.0f) : 1.0f;
            int windowWidth = (int)(680 * scale);
            int windowHeight = (int)(640 * scale);
            appWindow.Resize(new Windows.Graphics.SizeInt32 { Width = windowWidth, Height = windowHeight });

            // Center window on screen
            var displayArea = DisplayArea.GetFromWindowId(windowId, DisplayAreaFallback.Primary);
            if (displayArea != null)
            {
                int centeredX = (displayArea.WorkArea.Width - windowWidth) / 2;
                int centeredY = (displayArea.WorkArea.Height - windowHeight) / 2;
                appWindow.Move(new Windows.Graphics.PointInt32 { X = Math.Max(0, centeredX), Y = Math.Max(0, centeredY) });
            }

            // Set window icon with verified path
            string iconPath = Path.Combine(AppContext.BaseDirectory, "Assets", "AppIcon.ico");
            if (File.Exists(iconPath))
            {
                appWindow.SetIcon(iconPath);
            }

            try
            {
                string logoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "logo.png");
                if (File.Exists(logoPath) && HeaderLogoImage != null)
                {
                    HeaderLogoImage.Source = new Microsoft.UI.Xaml.Media.Imaging.BitmapImage(new Uri(logoPath));
                }
            }
            catch { }

            // Pin on top by default so it stays above the browser window
            SetAlwaysOnTop(true);

            // Inherit theme from ThemeManager
            ThemeManager.ApplyToElement(this.Content as FrameworkElement);
            LanguageManager.Instance.LanguageChanged += OnLanguageChanged;
            ApplyLanguage();

            _settings = SettingsStorage.LoadFromDisk();

            _suppressUrlEvents = true;
            UrlTextBox.Text = url ?? string.Empty;
            _suppressUrlEvents = false;

            if (string.IsNullOrWhiteSpace(fileName) && !string.IsNullOrWhiteSpace(url))
            {
                try
                {
                    var uri = new Uri(url);
                    fileName = Path.GetFileName(uri.LocalPath);
                    if (!string.IsNullOrEmpty(fileName))
                    {
                        fileName = Uri.UnescapeDataString(fileName);
                    }
                }
                catch { }
            }

            if (string.IsNullOrWhiteSpace(fileName))
            {
                fileName = "downloaded_file";
            }

            FileNameTextBox.Text = fileName;
            AutoSelectCategory(fileName);
            _ = PopulateDynamicQueuesAsync();

            this.Closed += (s, e) =>
            {
                _probeCts?.Cancel();
                _probeCts?.Dispose();
                _probeCts = null;
                LanguageManager.Instance.LanguageChanged -= OnLanguageChanged;
            };

            if (!string.IsNullOrWhiteSpace(url))
            {
                StartProbeForUrl(url, fileName, debounce: false);
            }
            else
            {
                ResetProbeUi();
                if (FileStatusBadge != null)
                {
                    FileStatusBadge.Text = LanguageManager.Instance.Get("Msg_InvalidUrl", "Please enter a valid http:// or https:// URL.");
                }
            }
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
            Title = lm.Get("Add_Title", "Download File Info");
            if (AddTitleText != null) AddTitleText.Text = lm.Get("Add_Title", "Download File Info");
            if (UrlTextBox != null) UrlTextBox.Header = lm.Get("Add_Address", "Address");
            if (FileNameTextBox != null) FileNameTextBox.Header = lm.Get("Add_FileName", "File Name");
            if (CategoryComboBox != null) CategoryComboBox.Header = lm.Get("Add_Category", "Category");
            if (SavePathTextBox != null) SavePathTextBox.Header = lm.Get("Add_SaveTo", "Save to");
            if (QueueComboBox != null) QueueComboBox.Header = lm.Get("Add_Queue", "Queue");
            if (StartNowCheckBox != null) StartNowCheckBox.Content = lm.Get("Add_StartNow", "Start download immediately");
            if (DownloadLaterBtn != null) DownloadLaterBtn.Content = lm.Get("Add_DownloadLater", "Download Later");
            if (StartDownloadBtn != null) StartDownloadBtn.Content = lm.Get("Add_StartDownload", "Start Download");
            if (CancelBtn != null) CancelBtn.Content = lm.Get("Add_Cancel", "Cancel");
        }

        private void ResetProbeUi()
        {
            _duplicateFilePath = null;
            _previousVersionFilePath = null;
            _multiPartInfo = null;
            _seriesInfo = null;

            if (DuplicateCard != null) DuplicateCard.Visibility = Visibility.Collapsed;
            if (PreviousVersionCard != null) PreviousVersionCard.Visibility = Visibility.Collapsed;
            if (MultiPartCard != null) MultiPartCard.Visibility = Visibility.Collapsed;
            if (SeriesCard != null) SeriesCard.Visibility = Visibility.Collapsed;
            if (FileSizeText != null) FileSizeText.Text = "Unknown";
            if (ResumeSupportText != null) ResumeSupportText.Text = "Unknown";
            if (DetectProgressRing != null)
            {
                DetectProgressRing.IsActive = false;
                DetectProgressRing.Visibility = Visibility.Collapsed;
            }
        }

        private void StartProbeForUrl(string url, string fileName, bool debounce)
        {
            _probeCts?.Cancel();
            _probeCts?.Dispose();
            var cts = new CancellationTokenSource();
            _probeCts = cts;
            int version = ++_probeVersion;

            ResetProbeUi();
            if (!Uri.TryCreate(url, UriKind.Absolute, out var parsed) ||
                (parsed.Scheme != Uri.UriSchemeHttp && parsed.Scheme != Uri.UriSchemeHttps))
            {
                if (FileStatusBadge != null) FileStatusBadge.Text = LanguageManager.Instance.Get("Msg_InvalidUrl", "Please enter a valid http:// or https:// URL.");
                return;
            }

            if (DetectProgressRing != null)
            {
                DetectProgressRing.IsActive = true;
                DetectProgressRing.Visibility = Visibility.Visible;
            }
            if (FileStatusBadge != null) FileStatusBadge.Text = "Connecting to server...";

            _ = RunProbePipelineAsync(url, fileName, version, debounce, cts.Token);
        }

        private async Task RunProbePipelineAsync(string url, string fileName, int version, bool debounce, CancellationToken ct)
        {
            try
            {
                if (debounce) await Task.Delay(300, ct);
                if (version != _probeVersion || ct.IsCancellationRequested) return;
                await CheckFileDetailsAsync(url, version, ct);
                if (version != _probeVersion || ct.IsCancellationRequested) return;
                await RunSmartIntelligenceAsync(url, fileName, version, ct);
            }
            catch (OperationCanceledException) { }
        }

        private async Task RunSmartIntelligenceAsync(string url, string fileName, int version, CancellationToken ct)
        {
            try
            {
                List<JobStatus>? existingJobs = null;
                try
                {
                    using var client = new HttpClient { Timeout = TimeSpan.FromSeconds(2) };
                    var res = await client.GetAsync($"{FoxLoaderConfig.BaseUrl}/status", ct);
                    if (res.IsSuccessStatusCode)
                    {
                        var json = await res.Content.ReadAsStringAsync(ct);
                        existingJobs = JsonSerializer.Deserialize<List<JobStatus>>(json, new JsonSerializerOptions { PropertyNameCaseInsensitive = true });
                    }
                }
                catch { }

                if (version != _probeVersion || ct.IsCancellationRequested) return;

                var analysis = await SmartDownloadIntelligence.AnalyzeAsync(url, fileName, existingJobs, ct);
                if (version != _probeVersion || ct.IsCancellationRequested) return;

                if (analysis.Duplicate.IsDuplicate)
                {
                    _duplicateFilePath = analysis.Duplicate.ExistingFilePath;
                    DuplicateDescText.Text = analysis.Duplicate.ExistsOnDisk
                        ? $"You already downloaded this file on {analysis.Duplicate.DownloadedDate} in:\n{analysis.Duplicate.ExistingFilePath}"
                        : $"This file was previously recorded ({analysis.Duplicate.DownloadedDate}), but is no longer present at:\n{analysis.Duplicate.ExistingFilePath}";
                    if (OpenExistingFileBtn != null)
                    {
                        OpenExistingFileBtn.IsEnabled = analysis.Duplicate.ExistsOnDisk;
                        OpenExistingFileBtn.Visibility = analysis.Duplicate.ExistsOnDisk ? Visibility.Visible : Visibility.Collapsed;
                    }
                    if (OpenFolderBtn != null)
                    {
                        var dir = Path.GetDirectoryName(analysis.Duplicate.ExistingFilePath);
                        OpenFolderBtn.IsEnabled = analysis.Duplicate.ExistsOnDisk || (!string.IsNullOrEmpty(dir) && Directory.Exists(dir));
                    }
                    DuplicateCard.Visibility = Visibility.Visible;
                }

                if (analysis.PreviousVersion.HasPreviousVersion)
                {
                    _previousVersionFilePath = analysis.PreviousVersion.PreviousFilePath;
                    PrevVerTitleText.Text = $"Previous Version Found ({analysis.PreviousVersion.AppName})";
                    PrevVerDescText.Text = $"Found older version ({analysis.PreviousVersion.PreviousVersion}) from {analysis.PreviousVersion.DownloadedDate} in:\n{analysis.PreviousVersion.PreviousFilePath}\nThis download will be {analysis.PreviousVersion.CurrentVersion}.";
                    if (OpenOldVerFolderBtn != null)
                    {
                        var oldDir = Path.GetDirectoryName(analysis.PreviousVersion.PreviousFilePath);
                        OpenOldVerFolderBtn.IsEnabled = analysis.PreviousVersion.ExistsOnDisk || (!string.IsNullOrEmpty(oldDir) && Directory.Exists(oldDir));
                    }
                    PreviousVersionCard.Visibility = Visibility.Visible;
                }

                if (analysis.MultiPart.IsMultiPart && analysis.MultiPart.AvailableParts.Count > 0)
                {
                    _multiPartInfo = analysis.MultiPart;
                    MultiPartTitleText.Text = $"Multi-Part Archive ({analysis.MultiPart.AvailableParts.Count} Parts Found)";
                    var missingText = analysis.MultiPart.MissingPartNumbers.Count > 0
                        ? $" • Missing: {string.Join(", ", analysis.MultiPart.MissingPartNumbers.Select(n => $"#{n}"))}"
                        : string.Empty;
                    var capText = analysis.MultiPart.HasMorePossible ? " • Discovery capped; more parts may exist" : string.Empty;
                    MultiPartDescText.Text = $"Detected part {analysis.MultiPart.CurrentPart} • Found {analysis.MultiPart.AvailableParts.Count} part(s){missingText}{capText}";
                    PartsListView.ItemsSource = analysis.MultiPart.AvailableParts;
                    MultiPartCard.Visibility = Visibility.Visible;
                }

                if (analysis.Series.IsSeries)
                {
                    _seriesInfo = analysis.Series;
                    SeriesTitleText.Text = $"TV Series: {analysis.Series.SeriesTitle} - Season {analysis.Series.Season:D2}, Episode {analysis.Series.Episode:D2}";
                    SeriesSubtitleText.Text = $"Quality: {analysis.Series.Quality} • Codec: {analysis.Series.Codec}";

                    if (!_isManualPathChange)
                    {
                        CategoryComboBox.SelectedIndex = 5;
                        SavePathTextBox.Text = analysis.Series.SuggestedFolder;
                    }

                    SeriesStartEpBox.Value = 1;
                    SeriesEndEpBox.Value = Math.Max(10, analysis.Series.Episode);
                    SeriesCard.Visibility = Visibility.Visible;
                }
            }
            catch (OperationCanceledException) { }
            catch (Exception ex)
            {
                Debug.WriteLine($"Intelligence error: {ex}");
            }
        }

        #region Smart Intelligence Handlers

        private void OpenExistingFileBtn_Click(object sender, RoutedEventArgs e)
        {
            if (!string.IsNullOrEmpty(_duplicateFilePath) && File.Exists(_duplicateFilePath))
            {
                try
                {
                    Process.Start(new ProcessStartInfo(_duplicateFilePath) { UseShellExecute = true });
                    this.Close();
                }
                catch { }
            }
        }

        private void OpenFolderBtn_Click(object sender, RoutedEventArgs e)
        {
            if (!string.IsNullOrEmpty(_duplicateFilePath))
            {
                try
                {
                    if (File.Exists(_duplicateFilePath))
                    {
                        Process.Start("explorer.exe", $"/select,\"{_duplicateFilePath}\"");
                    }
                    else
                    {
                        var dir = Path.GetDirectoryName(_duplicateFilePath);
                        if (Directory.Exists(dir))
                        {
                            Process.Start("explorer.exe", $"\"{dir}\"");
                        }
                    }
                }
                catch { }
            }
        }

        private void DismissDuplicateBtn_Click(object sender, RoutedEventArgs e)
        {
            DuplicateCard.Visibility = Visibility.Collapsed;
        }

        private void OpenOldVerFolderBtn_Click(object sender, RoutedEventArgs e)
        {
            if (!string.IsNullOrEmpty(_previousVersionFilePath))
            {
                try
                {
                    if (File.Exists(_previousVersionFilePath))
                    {
                        Process.Start("explorer.exe", $"/select,\"{_previousVersionFilePath}\"");
                    }
                    else
                    {
                        var dir = Path.GetDirectoryName(_previousVersionFilePath);
                        if (Directory.Exists(dir))
                        {
                            Process.Start("explorer.exe", $"\"{dir}\"");
                        }
                    }
                }
                catch { }
            }
        }

        private void DismissPrevVerBtn_Click(object sender, RoutedEventArgs e)
        {
            PreviousVersionCard.Visibility = Visibility.Collapsed;
        }

        private async void DownloadAllPartsBtn_Click(object sender, RoutedEventArgs e)
        {
            if (_multiPartInfo != null && _multiPartInfo.AvailableParts.Count > 0)
            {
                await SubmitBatchPartsAsync(_multiPartInfo.AvailableParts);
            }
        }

        private async void DownloadSelectedPartsBtn_Click(object sender, RoutedEventArgs e)
        {
            if (_multiPartInfo != null && _multiPartInfo.AvailableParts.Count > 0)
            {
                var selected = _multiPartInfo.AvailableParts.Where(p => p.IsSelected).ToList();
                if (selected.Count > 0)
                {
                    await SubmitBatchPartsAsync(selected);
                }
            }
        }

        private async Task SubmitBatchPartsAsync(List<PartItem> parts)
        {
            try
            {
                using var client = new HttpClient { Timeout = TimeSpan.FromSeconds(5) };
                string savePath = PathResolver.ResolveDownloadDirectory(_settings, SavePathTextBox?.Text, null, FileNameTextBox?.Text);
                string queue = QueueComboBox?.SelectedItem is ComboBoxItem cbi
                    ? (cbi.Tag as string ?? cbi.Content?.ToString() ?? "main")
                    : "main";

                var items = parts.Select(p => new
                {
                    url = p.Url,
                    file_name = p.FileName,
                    save_path = savePath,
                    start_immediately = StartNowCheckBox?.IsChecked ?? true,
                    queue = queue
                }).ToList();

                var content = new StringContent(JsonSerializer.Serialize(new { items }), Encoding.UTF8, "application/json");
                var res = await client.PostAsync($"{FoxLoaderConfig.BaseUrl}/batch_add", content);
                if (!res.IsSuccessStatusCode)
                {
                    if (FileStatusBadge != null) FileStatusBadge.Text = $"Failed to add parts (HTTP {(int)res.StatusCode}).";
                    return;
                }
                this.Close();
            }
            catch (Exception ex)
            {
                if (FileStatusBadge != null) FileStatusBadge.Text = $"Failed to add parts: {ex.Message}";
            }
        }

        private async void DownloadSeriesEpisodesBtn_Click(object sender, RoutedEventArgs e)
        {
            if (_seriesInfo == null) return;

            int start = (int)SeriesStartEpBox.Value;
            int end = (int)SeriesEndEpBox.Value;
            var episodes = SmartDownloadIntelligence.GenerateEpisodeBatch(_seriesInfo, start, end);
            if (episodes.Count == 0) return;

            try
            {
                using var client = new HttpClient { Timeout = TimeSpan.FromSeconds(5) };
                string savePath = PathResolver.ResolveDownloadDirectory(_settings, SavePathTextBox?.Text, "Video", null);
                string queue = QueueComboBox?.SelectedItem is ComboBoxItem cbi
                    ? (cbi.Tag as string ?? cbi.Content?.ToString() ?? "main")
                    : "main";

                var items = episodes.Select(ep => new
                {
                    url = ep.Url,
                    file_name = ep.FileName,
                    save_path = savePath,
                    start_immediately = StartNowCheckBox?.IsChecked ?? true,
                    queue = queue
                }).ToList();

                var content = new StringContent(JsonSerializer.Serialize(new { items }), Encoding.UTF8, "application/json");
                var res = await client.PostAsync($"{FoxLoaderConfig.BaseUrl}/batch_add", content);
                if (!res.IsSuccessStatusCode)
                {
                    if (FileStatusBadge != null) FileStatusBadge.Text = $"Failed to add episodes (HTTP {(int)res.StatusCode}).";
                    return;
                }
                this.Close();
            }
            catch (Exception ex)
            {
                if (FileStatusBadge != null) FileStatusBadge.Text = $"Failed to add episodes: {ex.Message}";
            }
        }

        #endregion

        private void SetAlwaysOnTop(bool onTop)
        {
            var hWnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
            var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(hWnd);
            var appWindow = AppWindow.GetFromWindowId(windowId);

            if (appWindow.Presenter is OverlappedPresenter presenter)
            {
                presenter.IsAlwaysOnTop = onTop;
            }

            // Enforce via Win32 API to pin window above Chrome / Edge
            SetWindowPos(hWnd, onTop ? HWND_TOPMOST : HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);

            if (onTop)
            {
                BringWindowToTop(hWnd);
                SetForegroundWindow(hWnd);
            }
        }

        private void PinOnTopButton_Click(object sender, RoutedEventArgs e)
        {
            bool isPinned = PinOnTopButton.IsChecked ?? false;
            SetAlwaysOnTop(isPinned);
        }

        private void AutoSelectCategory(string fileName)
        {
            if (CategoryComboBox == null) return;

            var ext = Path.GetExtension(fileName).ToLowerInvariant();
            int selectedIndex = 0; // General

            if (ext == ".zip" || ext == ".rar" || ext == ".7z" || ext == ".tar" || ext == ".gz" || ext == ".iso")
                selectedIndex = 1; // Compressed
            else if (ext == ".pdf" || ext == ".doc" || ext == ".docx" || ext == ".txt" || ext == ".epub" || ext == ".xlsx")
                selectedIndex = 2; // Documents
            else if (ext == ".mp3" || ext == ".wav" || ext == ".flac" || ext == ".m4a" || ext == ".aac")
                selectedIndex = 3; // Music
            else if (ext == ".exe" || ext == ".msi" || ext == ".apk" || ext == ".deb")
                selectedIndex = 4; // Programs
            else if (ext == ".mp4" || ext == ".mkv" || ext == ".avi" || ext == ".mov" || ext == ".webm")
                selectedIndex = 5; // Video

            CategoryComboBox.SelectedIndex = selectedIndex;
            UpdateSavePathFromCategory();
        }

        private void UpdateSavePathFromCategory()
        {
            if (_isManualPathChange || SavePathTextBox == null || CategoryComboBox == null) return;

            string category = (CategoryComboBox.SelectedItem as ComboBoxItem)?.Content?.ToString() ?? "General";
            SavePathTextBox.Text = PathResolver.ResolveCategoryFolder(_settings, category);
        }

        private void CategoryComboBox_SelectionChanged(object sender, SelectionChangedEventArgs e)
        {
            UpdateSavePathFromCategory();
        }

        private void UrlTextBox_TextChanged(object sender, TextChangedEventArgs e)
        {
            if (_suppressUrlEvents || UrlTextBox == null || FileNameTextBox == null) return;

            string nextUrl = UrlTextBox.Text?.Trim() ?? string.Empty;
            string inferredName = FileNameTextBox.Text;
            if (Uri.TryCreate(nextUrl, UriKind.Absolute, out var uri))
            {
                var fn = Path.GetFileName(uri.LocalPath);
                if (!string.IsNullOrWhiteSpace(fn))
                {
                    inferredName = Uri.UnescapeDataString(fn);
                    FileNameTextBox.Text = inferredName;
                    AutoSelectCategory(inferredName);
                }
            }

            StartProbeForUrl(nextUrl, inferredName, debounce: true);
        }

        private async Task CheckFileDetailsAsync(string url, int version, CancellationToken ct)
        {
            try
            {
                using var handler = new HttpClientHandler { AllowAutoRedirect = true };
                using var client = new HttpClient(handler);
                client.Timeout = TimeSpan.FromSeconds(5);
                client.DefaultRequestHeaders.UserAgent.ParseAdd("Mozilla/5.0 (Windows NT 10.0; Win64; x64) FoxLoader/1.0");

                using var req = new HttpRequestMessage(HttpMethod.Head, url);
                var resp = await client.SendAsync(req, ct);
                if (version != _probeVersion || ct.IsCancellationRequested) return;

                if (DetectProgressRing != null)
                {
                    DetectProgressRing.IsActive = false;
                    DetectProgressRing.Visibility = Visibility.Collapsed;
                }

                if (resp.IsSuccessStatusCode)
                {
                    if (resp.Content.Headers.ContentLength.HasValue)
                    {
                        long bytes = resp.Content.Headers.ContentLength.Value;
                        string sizeStr = PathResolver.FormatBytes((ulong)Math.Max(0, bytes));
                        if (FileSizeText != null) FileSizeText.Text = sizeStr;
                        if (FileStatusBadge != null) FileStatusBadge.Text = $"Ready to download ({sizeStr})";
                    }
                    else
                    {
                        if (FileSizeText != null) FileSizeText.Text = "Unknown (Dynamic stream)";
                        if (FileStatusBadge != null) FileStatusBadge.Text = "Ready to download";
                    }

                    bool canResume = resp.Headers.AcceptRanges.Contains("bytes");
                    if (ResumeSupportText != null)
                    {
                        ResumeSupportText.Text = canResume ? "Yes (Multi-threaded)" : "No (Single stream)";
                    }

                    if (resp.Content.Headers.ContentDisposition?.FileName != null)
                    {
                        var serverFileName = resp.Content.Headers.ContentDisposition.FileName.Trim('\"', '\'');
                        if (!string.IsNullOrWhiteSpace(serverFileName))
                        {
                            if (FileNameTextBox != null) FileNameTextBox.Text = serverFileName;
                            AutoSelectCategory(serverFileName);
                        }
                    }
                }
                else
                {
                    if (FileSizeText != null) FileSizeText.Text = "Unavailable";
                    if (ResumeSupportText != null) ResumeSupportText.Text = "Unknown";
                    if (FileStatusBadge != null) FileStatusBadge.Text = $"Server status: {(int)resp.StatusCode}";
                }
            }
            catch (OperationCanceledException) { }
            catch (Exception)
            {
                if (version != _probeVersion || ct.IsCancellationRequested) return;
                if (DetectProgressRing != null)
                {
                    DetectProgressRing.IsActive = false;
                    DetectProgressRing.Visibility = Visibility.Collapsed;
                }
                if (FileSizeText != null) FileSizeText.Text = "Unavailable";
                if (ResumeSupportText != null) ResumeSupportText.Text = "Unknown";
                if (FileStatusBadge != null) FileStatusBadge.Text = "Ready (Preview skipped)";
            }
        }

        private static string FormatBytes(long bytes)
        {
            if (bytes < 1024) return $"{bytes} B";
            if (bytes < 1024 * 1024) return $"{bytes / 1024.0:F1} KB";
            if (bytes < 1024 * 1024 * 1024) return $"{bytes / (1024.0 * 1024.0):F2} MB";
            return $"{bytes / (1024.0 * 1024.0 * 1024.0):F2} GB";
        }

        private async void BrowseButton_Click(object sender, RoutedEventArgs e)
        {
            var folderPicker = new Windows.Storage.Pickers.FolderPicker();
            WinRT.Interop.InitializeWithWindow.Initialize(folderPicker, WinRT.Interop.WindowNative.GetWindowHandle(this));
            folderPicker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Downloads;
            folderPicker.FileTypeFilter.Add("*");

            var folder = await folderPicker.PickSingleFolderAsync();
            if (folder != null)
            {
                _isManualPathChange = true;
                if (SavePathTextBox != null)
                {
                    SavePathTextBox.Text = folder.Path;
                }
            }
        }

        private async void DownloadLaterButton_Click(object sender, RoutedEventArgs e)
        {
            await SubmitDownloadAsync(false);
        }

        private async void StartButton_Click(object sender, RoutedEventArgs e)
        {
            await SubmitDownloadAsync(StartNowCheckBox?.IsChecked ?? true);
        }

        private async Task PopulateDynamicQueuesAsync()
        {
            if (QueueComboBox == null) return;
            List<QueueConfigModel>? queues = null;
            try
            {
                using var client = new HttpClient { Timeout = TimeSpan.FromMilliseconds(1500) };
                var res = await client.GetAsync($"{FoxLoaderConfig.BaseUrl}/queues");
                if (res.IsSuccessStatusCode)
                {
                    var json = await res.Content.ReadAsStringAsync();
                    queues = JsonSerializer.Deserialize<List<QueueConfigModel>>(json, new JsonSerializerOptions
                    {
                        PropertyNameCaseInsensitive = true
                    });
                }
            }
            catch { }

            queues ??= SettingsStorage.LoadFromDisk().Queues;
            if (queues == null || queues.Count == 0) return;

            QueueComboBox.Items.Clear();
            foreach (var q in queues)
            {
                QueueComboBox.Items.Add(new ComboBoxItem
                {
                    Content = string.IsNullOrWhiteSpace(q.Name) ? q.Id : q.Name,
                    Tag = q.Id
                });
            }
            QueueComboBox.SelectedIndex = 0;
        }

        private async Task SubmitDownloadAsync(bool startImmediately)
        {
            var url = UrlTextBox?.Text?.Trim() ?? string.Empty;
            var fileName = FileNameTextBox?.Text?.Trim() ?? string.Empty;
            if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) ||
                (uri.Scheme != Uri.UriSchemeHttp && uri.Scheme != Uri.UriSchemeHttps))
            {
                if (FileStatusBadge != null) FileStatusBadge.Text = LanguageManager.Instance.Get("Msg_InvalidUrl", "Please enter a valid http:// or https:// URL.");
                return;
            }
            if (string.IsNullOrWhiteSpace(fileName))
            {
                if (FileStatusBadge != null) FileStatusBadge.Text = LanguageManager.Instance.Get("Msg_EmptyFileName", "File name cannot be empty.");
                return;
            }

            try
            {
                using var client = new HttpClient { Timeout = TimeSpan.FromSeconds(5) };
                string queueId = QueueComboBox?.SelectedItem is ComboBoxItem cbi
                    ? (cbi.Tag as string ?? cbi.Content?.ToString() ?? "main")
                    : "main";
                string category = (CategoryComboBox?.SelectedItem as ComboBoxItem)?.Content?.ToString() ?? "General";
                string savePath = PathResolver.ResolveDownloadDirectory(_settings, SavePathTextBox?.Text, category, fileName);

                var payload = new
                {
                    url = url,
                    file_name = fileName,
                    save_path = savePath,
                    start_immediately = startImmediately,
                    queue = queueId
                };

                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var res = await client.PostAsync($"{FoxLoaderConfig.BaseUrl}/add", content);
                if (!res.IsSuccessStatusCode)
                {
                    if (FileStatusBadge != null) FileStatusBadge.Text = $"Download rejected by core (HTTP {(int)res.StatusCode}).";
                    return;
                }

                this.Close();
            }
            catch (Exception ex)
            {
                if (FileStatusBadge != null) FileStatusBadge.Text = $"Could not reach FoxLoader core: {ex.Message}";
            }
        }

        private void CancelButton_Click(object sender, RoutedEventArgs e)
        {
            this.Close();
        }
    }
}
